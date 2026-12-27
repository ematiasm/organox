//! Expenses data access. SQL lives only here.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::model::{
    Expense, ExpenseCategory, ExpenseCategorySummary, ExpenseDocumentType, ExpensePayment,
    ExpensePaymentTender, ExpenseStatus, ExpensesSummary, MerchandisePurchasesSummary,
    OperatingExpensesSummary, PayrollOutflowsSummary,
};
use crate::auth::ActorRef;
use crate::db::violated_constraint;
use crate::ledger::{
    self, EXPENSES_PAYABLE_ACCOUNT_ID, JournalEntrySource, JournalEntryType, JournalLineKind,
    NewAllocation, NewJournalEntry, NewJournalLine, NewReversal, OPERATING_EXPENSES_ACCOUNT_ID,
    ReversalError,
};
use crate::money::checked_add_amount;
use crate::payments::operational::{
    NewOperationalPayment, NewPaymentTender, OperationalPaymentError, OperationalPaymentKind,
    PaymentDirection, PaymentTextError, insert_operational_payment,
};

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("expense category not found")]
    NotFound,

    #[error("the expense category was not found")]
    CategoryNotFound,

    #[error("the expense category is inactive")]
    CategoryInactive,

    #[error("supplier not found")]
    SupplierNotFound,

    #[error("the payment method is unknown or inactive")]
    PaymentMethodUnavailable,

    #[error("the expense was not found")]
    ExpenseNotFound,

    #[error("the expense is voided and cannot be edited")]
    ExpenseVoided,

    #[error("cannot pay a voided expense")]
    ExpenseVoidedForPayment,

    #[error("expense is already fully paid")]
    ExpenseAlreadyPaid,

    #[error("expense is already voided")]
    ExpenseAlreadyVoided,

    #[error("cannot void an expense with active payments; reverse its payments first")]
    ExpenseHasActivePayments,

    #[error("the payment exceeds the expense's remaining balance")]
    PaymentExceedsOutstanding,

    #[error("the due date cannot be before the expense date")]
    DueDateBeforeExpenseDate,

    #[error("the before_id cursor does not match any expense")]
    UnknownCursor,

    #[error("the expense category name is already in use")]
    NameTaken,

    #[error("this idempotency key was already used with a different expense payload")]
    IdempotencyConflict,

    #[error("this idempotency key was already used with a different payment payload")]
    PaymentIdempotencyConflict,

    #[error("this idempotency key was already used with a different void reason")]
    VoidIdempotencyConflict,

    #[error("idempotency key already taken")]
    IdempotencyKeyTaken,

    #[error(transparent)]
    InvalidPaymentText(#[from] PaymentTextError),

    #[error("invalid expense row data: {0}")]
    InvalidData(String),

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

const EXPENSES_IDEMPOTENCY_KEY_UNIQUE: &str = "expenses_idempotency_key_unique";

fn is_category_name_violation(err: &sqlx::Error) -> bool {
    matches!(
        err,
        sqlx::Error::Database(db)
            if db.code().as_deref() == Some("23505")
                && db.constraint() == Some("expense_categories_name_lower_unique")
    )
}

fn map_payment_lookup_error(err: crate::payments::repository::RepoError) -> RepoError {
    match err {
        crate::payments::repository::RepoError::Database(sql) => RepoError::Database(sql),
        _ => RepoError::PaymentMethodUnavailable,
    }
}

fn map_operational_payment_error(err: OperationalPaymentError) -> RepoError {
    match err {
        OperationalPaymentError::InvalidText(text) => RepoError::InvalidPaymentText(text),
        OperationalPaymentError::Database(sql) => RepoError::Database(sql),
        other => RepoError::InvalidData(other.to_string()),
    }
}

// --- Expense categories -------------------------------------------------

pub async fn list_expense_categories(
    pool: &PgPool,
    include_inactive: bool,
) -> Result<Vec<ExpenseCategory>, RepoError> {
    let rows = sqlx::query_as!(
        ExpenseCategory,
        r#"
        SELECT id, name, is_active, created_at, updated_at
        FROM expense_categories
        WHERE ($1::bool OR is_active)
        ORDER BY lower(btrim(name)) ASC, id ASC
        "#,
        include_inactive
    )
    .fetch_all(pool)
    .await?;

    Ok(rows)
}

pub async fn create_expense_category(
    pool: &PgPool,
    name: &str,
) -> Result<ExpenseCategory, RepoError> {
    let id = Uuid::now_v7();
    let row = sqlx::query_as!(
        ExpenseCategory,
        r#"
        INSERT INTO expense_categories (id, name)
        VALUES ($1, $2)
        RETURNING id, name, is_active, created_at, updated_at
        "#,
        id,
        name
    )
    .fetch_one(pool)
    .await
    .map_err(|err| {
        if is_category_name_violation(&err) {
            RepoError::NameTaken
        } else {
            RepoError::Database(err)
        }
    })?;

    Ok(row)
}

pub struct ExpenseCategoryUpdate<'a> {
    pub name: Option<&'a str>,
    pub is_active: Option<bool>,
}

pub async fn update_expense_category(
    pool: &PgPool,
    id: Uuid,
    update: ExpenseCategoryUpdate<'_>,
) -> Result<ExpenseCategory, RepoError> {
    let row = sqlx::query_as!(
        ExpenseCategory,
        r#"
        UPDATE expense_categories
        SET name      = COALESCE($2, name),
            is_active = COALESCE($3, is_active)
        WHERE id = $1
        RETURNING id, name, is_active, created_at, updated_at
        "#,
        id,
        update.name,
        update.is_active
    )
    .fetch_optional(pool)
    .await
    .map_err(|err| {
        if is_category_name_violation(&err) {
            RepoError::NameTaken
        } else {
            RepoError::Database(err)
        }
    })?;

    row.ok_or(RepoError::NotFound)
}

// --- Expense documents --------------------------------------------------

pub struct NewExpenseTender {
    pub payment_method_id: Uuid,
    pub amount: Decimal,
    pub reference_number: Option<String>,
    pub note: Option<String>,
}

pub struct NewExpense<'a> {
    pub category_id: Uuid,
    pub supplier_id: Option<Uuid>,
    pub payee_name: &'a str,
    pub document_type: ExpenseDocumentType,
    pub external_reference: Option<&'a str>,
    pub description: &'a str,
    pub note: Option<&'a str>,
    pub expense_date: NaiveDate,
    pub due_date: Option<NaiveDate>,
    pub total: Decimal,
    pub idempotency_key: Option<&'a str>,
    pub payments: &'a [NewExpenseTender],
    pub created_by: Uuid,
}

pub struct CreatedExpense {
    pub expense: Expense,
    pub created: bool,
}

pub struct ExpenseMetadataUpdate<'a> {
    pub due_date: Option<Option<NaiveDate>>,
    pub external_reference: Option<Option<&'a str>>,
    pub note: Option<Option<&'a str>>,
}

pub struct ExpenseListFilter {
    pub q_patterns: Option<Vec<String>>,
    pub category_id: Option<Uuid>,
    pub supplier_id: Option<Uuid>,
    pub status: Option<ExpenseStatus>,
    pub overdue: Option<bool>,
    pub date_from: Option<NaiveDate>,
    pub date_to: Option<NaiveDate>,
    pub limit: i64,
    pub before_id: Option<Uuid>,
}

pub struct ExpensePage {
    pub items: Vec<Expense>,
    pub has_more: bool,
    pub next_before_id: Option<Uuid>,
}

#[derive(sqlx::FromRow)]
struct ExpenseHeaderRow {
    id: Uuid,
    doc_number: i64,
    category_id: Uuid,
    category_name: String,
    supplier_id: Option<Uuid>,
    supplier_name: Option<String>,
    payee_name: String,
    document_type: String,
    external_reference: Option<String>,
    description: String,
    note: Option<String>,
    expense_date: NaiveDate,
    due_date: Option<NaiveDate>,
    total: Decimal,
    paid_total: Decimal,
    outstanding_total: Decimal,
    is_voided: bool,
    status: String,
    is_overdue: bool,
    operator_id: Option<Uuid>,
    operator_display_name: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

fn row_to_expense(row: ExpenseHeaderRow) -> Result<Expense, RepoError> {
    let document_type: ExpenseDocumentType =
        row.document_type.parse().map_err(RepoError::InvalidData)?;
    let status: ExpenseStatus = row.status.parse().map_err(RepoError::InvalidData)?;
    Ok(Expense {
        id: row.id,
        doc_number: row.doc_number,
        category_id: row.category_id,
        category_name: row.category_name,
        supplier_id: row.supplier_id,
        supplier_name: row.supplier_name,
        payee_name: row.payee_name,
        document_type,
        external_reference: row.external_reference,
        description: row.description,
        note: row.note,
        expense_date: row.expense_date,
        due_date: row.due_date,
        total: row.total,
        paid_total: row.paid_total,
        outstanding_total: row.outstanding_total,
        is_voided: row.is_voided,
        status,
        is_overdue: row.is_overdue,
        operator: ActorRef::from_optional(row.operator_id, row.operator_display_name),
        created_at: row.created_at,
        updated_at: row.updated_at,
        payments: Vec::new(),
    })
}

async fn fetch_expense_header(
    conn: &mut PgConnection,
    id: Uuid,
) -> Result<Option<Expense>, RepoError> {
    let row = sqlx::query_as::<_, ExpenseHeaderRow>(
        r#"
        SELECT e.id,
               e.doc_number,
               e.category_id,
               ec.name AS category_name,
               e.supplier_id,
               s.name AS supplier_name,
               e.payee_name,
               e.document_type,
               e.external_reference,
               e.description,
               e.note,
               e.expense_date,
               e.due_date,
               e.total,
               b.paid_total,
               b.outstanding_total,
               b.is_voided,
               b.status,
               (e.due_date IS NOT NULL
                    AND e.due_date < CURRENT_DATE
                    AND b.status IN ('pending', 'partial')) AS is_overdue,
               u.id AS operator_id,
               u.display_name AS operator_display_name,
               e.created_at,
               e.updated_at
        FROM expenses e
        JOIN expense_categories ec ON ec.id = e.category_id
        LEFT JOIN suppliers s ON s.id = e.supplier_id
        JOIN ledger_expense_balances b ON b.expense_id = e.id
        LEFT JOIN users u ON u.id = e.created_by
        WHERE e.id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;

    row.map(row_to_expense).transpose()
}

#[derive(sqlx::FromRow)]
struct ExpensePaymentRow {
    id: Uuid,
    doc_number: i64,
    kind: String,
    direction: String,
    total: Decimal,
    journal_entry_id: Uuid,
    note: Option<String>,
    is_reversed: bool,
    reversal_entry_id: Option<Uuid>,
    reversed_at: Option<DateTime<Utc>>,
    reversal_reason: Option<String>,
    operator_id: Option<Uuid>,
    operator_display_name: Option<String>,
    created_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct PaymentTenderRow {
    id: Uuid,
    payment_id: Uuid,
    line_no: i16,
    payment_method_id: Uuid,
    payment_method_name: String,
    wallet_id: Uuid,
    wallet_name: String,
    amount: Decimal,
    reference_number: Option<String>,
    note: Option<String>,
    created_at: DateTime<Utc>,
}

async fn fetch_expense_payments(
    conn: &mut PgConnection,
    expense_id: Uuid,
) -> Result<Vec<ExpensePayment>, RepoError> {
    let rows = sqlx::query_as::<_, ExpensePaymentRow>(
        r#"
        SELECT p.id,
               p.doc_number,
               p.kind,
               p.direction,
               p.total,
               p.journal_entry_id,
               p.note,
               (rev.id IS NOT NULL) AS is_reversed,
               rev.id AS reversal_entry_id,
               rev.posted_at AS reversed_at,
               rev.note AS reversal_reason,
               u.id AS operator_id,
               u.display_name AS operator_display_name,
               p.created_at
        FROM payments p
        LEFT JOIN journal_entries rev ON rev.reverses_entry_id = p.journal_entry_id
        LEFT JOIN users u ON u.id = p.created_by
        WHERE p.expense_id = $1
        ORDER BY p.created_at ASC, p.id ASC
        "#,
    )
    .bind(expense_id)
    .fetch_all(&mut *conn)
    .await?;

    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let payment_ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
    let tender_rows = sqlx::query_as::<_, PaymentTenderRow>(
        r#"
        SELECT pt.id,
               pt.payment_id,
               pt.line_no,
               pt.payment_method_id,
               pm.name AS payment_method_name,
               pt.wallet_id,
               w.name AS wallet_name,
               pt.amount,
               pt.reference_number,
               pt.note,
               pt.created_at
        FROM payment_tenders pt
        JOIN payment_methods pm ON pm.id = pt.payment_method_id
        JOIN wallets w ON w.id = pt.wallet_id
        WHERE pt.payment_id = ANY($1)
        ORDER BY pt.payment_id ASC, pt.line_no ASC
        "#,
    )
    .bind(&payment_ids)
    .fetch_all(&mut *conn)
    .await?;

    let mut grouped: HashMap<Uuid, Vec<ExpensePaymentTender>> = HashMap::new();
    for row in tender_rows {
        grouped
            .entry(row.payment_id)
            .or_default()
            .push(ExpensePaymentTender {
                id: row.id,
                line_no: row.line_no,
                payment_method_id: row.payment_method_id,
                payment_method_name: row.payment_method_name,
                wallet_id: row.wallet_id,
                wallet_name: row.wallet_name,
                amount: row.amount,
                reference_number: row.reference_number,
                note: row.note,
                created_at: row.created_at,
            });
    }

    let mut payments = Vec::with_capacity(rows.len());
    for row in rows {
        let kind: OperationalPaymentKind = row.kind.parse().map_err(
            |err: crate::payments::operational::ParsePaymentEnumError| {
                RepoError::InvalidData(err.to_string())
            },
        )?;
        let direction: PaymentDirection = row.direction.parse().map_err(
            |err: crate::payments::operational::ParsePaymentEnumError| {
                RepoError::InvalidData(err.to_string())
            },
        )?;
        payments.push(ExpensePayment {
            id: row.id,
            doc_number: row.doc_number,
            kind,
            direction,
            total: row.total,
            journal_entry_id: row.journal_entry_id,
            note: row.note,
            is_reversed: row.is_reversed,
            reversal_entry_id: row.reversal_entry_id,
            reversed_at: row.reversed_at,
            reversal_reason: row.reversal_reason,
            operator: ActorRef::from_optional(row.operator_id, row.operator_display_name),
            created_at: row.created_at,
            tenders: grouped.remove(&row.id).unwrap_or_default(),
        });
    }

    Ok(payments)
}

async fn fetch_expense_detail_in(
    conn: &mut PgConnection,
    id: Uuid,
) -> Result<Option<Expense>, RepoError> {
    let Some(mut expense) = fetch_expense_header(&mut *conn, id).await? else {
        return Ok(None);
    };
    expense.payments = fetch_expense_payments(&mut *conn, id).await?;
    Ok(Some(expense))
}

pub async fn get_expense(pool: &PgPool, id: Uuid) -> Result<Option<Expense>, RepoError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let expense = fetch_expense_detail_in(&mut tx, id).await?;
    tx.commit().await?;
    Ok(expense)
}

async fn find_expense_id_by_key(pool: &PgPool, key: &str) -> Result<Option<Uuid>, RepoError> {
    let id = sqlx::query_scalar!(
        r#"
        SELECT id
        FROM expenses
        WHERE idempotency_key = $1
        "#,
        key
    )
    .fetch_optional(pool)
    .await?;
    Ok(id)
}

fn matches_request(expense: &Expense, input: &NewExpense<'_>) -> bool {
    if expense.category_id != input.category_id
        || expense.supplier_id != input.supplier_id
        || expense.payee_name != input.payee_name
        || expense.document_type != input.document_type
        || expense.external_reference.as_deref() != input.external_reference
        || expense.description != input.description
        || expense.note.as_deref() != input.note
        || expense.expense_date != input.expense_date
        || expense.due_date != input.due_date
        || expense.total != input.total
    {
        return false;
    }

    // Only the payment posted in the creation transaction belongs to the
    // create payload; later deferred payments must not break an idempotent
    // recreate after the expense has received additional payments.
    let stored_tenders: Vec<&ExpensePaymentTender> = expense
        .payments
        .iter()
        .filter(|payment| payment.created_at == expense.created_at)
        .flat_map(|payment| payment.tenders.iter())
        .collect();
    if stored_tenders.len() != input.payments.len() {
        return false;
    }
    stored_tenders
        .iter()
        .zip(input.payments.iter())
        .all(|(stored, requested)| {
            stored.payment_method_id == requested.payment_method_id
                && stored.amount == requested.amount
                && stored.reference_number == requested.reference_number
                && stored.note == requested.note
        })
}

async fn replay_existing(
    pool: &PgPool,
    id: Uuid,
    input: &NewExpense<'_>,
) -> Result<CreatedExpense, RepoError> {
    let expense = get_expense(pool, id)
        .await?
        .ok_or(RepoError::ExpenseNotFound)?;
    if matches_request(&expense, input) {
        Ok(CreatedExpense {
            expense,
            created: false,
        })
    } else {
        Err(RepoError::IdempotencyConflict)
    }
}

struct ResolvedTender {
    payment_method_id: Uuid,
    wallet_id: Uuid,
    wallet_account_id: Uuid,
    amount: Decimal,
    reference_number: Option<String>,
    note: Option<String>,
}

pub async fn create_expense(
    pool: &PgPool,
    input: NewExpense<'_>,
) -> Result<CreatedExpense, RepoError> {
    if let Some(key) = input.idempotency_key
        && let Some(existing_id) = find_expense_id_by_key(pool, key).await?
    {
        return replay_existing(pool, existing_id, &input).await;
    }

    match create_expense_inner(pool, &input).await {
        Ok(expense_id) => {
            let expense = get_expense(pool, expense_id)
                .await?
                .ok_or(RepoError::ExpenseNotFound)?;
            Ok(CreatedExpense {
                expense,
                created: true,
            })
        }
        Err(RepoError::IdempotencyKeyTaken) => {
            let key = input
                .idempotency_key
                .ok_or(RepoError::IdempotencyConflict)?;
            let existing_id = find_expense_id_by_key(pool, key)
                .await?
                .ok_or(RepoError::IdempotencyConflict)?;
            replay_existing(pool, existing_id, &input).await
        }
        Err(err) => Err(err),
    }
}

async fn create_expense_inner(pool: &PgPool, input: &NewExpense<'_>) -> Result<Uuid, RepoError> {
    let mut tx = pool.begin().await?;

    let category = sqlx::query!(
        r#"
        SELECT is_active
        FROM expense_categories
        WHERE id = $1
        "#,
        input.category_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::CategoryNotFound)?;
    if !category.is_active {
        return Err(RepoError::CategoryInactive);
    }

    if let Some(supplier_id) = input.supplier_id {
        let supplier_exists = sqlx::query_scalar!(
            r#"
            SELECT EXISTS (
                SELECT 1 FROM suppliers WHERE id = $1
            ) AS "exists!"
            "#,
            supplier_id
        )
        .fetch_one(&mut *tx)
        .await?;
        if !supplier_exists {
            return Err(RepoError::SupplierNotFound);
        }
    }

    let mut resolved = Vec::with_capacity(input.payments.len());
    for payment in input.payments {
        let method = crate::payments::repository::find_method(&mut *tx, payment.payment_method_id)
            .await
            .map_err(map_payment_lookup_error)?
            .ok_or(RepoError::PaymentMethodUnavailable)?;
        if !method.is_active || !method.wallet_is_active {
            return Err(RepoError::PaymentMethodUnavailable);
        }
        resolved.push(ResolvedTender {
            payment_method_id: method.id,
            wallet_id: method.wallet_id,
            wallet_account_id: method.wallet_account_id,
            amount: payment.amount,
            reference_number: payment.reference_number.clone(),
            note: payment.note.clone(),
        });
    }

    // Canonical ascending account-lock order across the payable control
    // account and every wallet account touched by upfront tenders.
    let mut account_ids = Vec::with_capacity(1 + resolved.len());
    account_ids.push(EXPENSES_PAYABLE_ACCOUNT_ID);
    for tender in &resolved {
        account_ids.push(tender.wallet_account_id);
    }
    account_ids.sort();
    account_ids.dedup();
    let mut _locks = Vec::with_capacity(account_ids.len());
    for account_id in account_ids {
        _locks.push(ledger::lock_account(&mut tx, account_id).await?);
    }

    let expense_id = Uuid::now_v7();
    let inserted = sqlx::query!(
        r#"
        INSERT INTO expenses
            (id, doc_number, category_id, supplier_id, payee_name, document_type,
             external_reference, description, note, expense_date, due_date, total,
             idempotency_key, created_by)
        VALUES
            ($1, nextval('public.expenses_doc_number_seq'), $2, $3, $4, $5,
             $6, $7, $8, $9, $10, $11, $12, $13)
        RETURNING doc_number
        "#,
        expense_id,
        input.category_id,
        input.supplier_id,
        input.payee_name,
        input.document_type.as_str(),
        input.external_reference,
        input.description,
        input.note,
        input.expense_date,
        input.due_date,
        input.total,
        input.idempotency_key,
        input.created_by
    )
    .fetch_one(&mut *tx)
    .await;

    let doc_number = match inserted {
        Ok(row) => row.doc_number,
        Err(err) => {
            if violated_constraint(&err) == Some(EXPENSES_IDEMPOTENCY_KEY_UNIQUE) {
                tx.rollback().await?;
                return Err(RepoError::IdempotencyKeyTaken);
            }
            if let sqlx::Error::Database(db) = &err
                && db.code().as_deref() == Some("23503")
            {
                let mapped = match db.constraint() {
                    Some("expenses_supplier_id_fkey") => Some(RepoError::SupplierNotFound),
                    Some("expenses_category_id_fkey") => Some(RepoError::CategoryNotFound),
                    _ => None,
                };
                if let Some(mapped) = mapped {
                    tx.rollback().await?;
                    return Err(mapped);
                }
            }
            return Err(RepoError::Database(err));
        }
    };

    let ledger_note = format!("Expense EXP-{doc_number:06}");
    let accrual_entry_id = Uuid::now_v7();
    let expense_leg = NewJournalLine::debit(
        OPERATING_EXPENSES_ACCOUNT_ID,
        JournalLineKind::ExpenseLeg,
        input.total,
    );
    let charge_line = NewJournalLine::credit(
        EXPENSES_PAYABLE_ACCOUNT_ID,
        JournalLineKind::Charge,
        input.total,
    );
    let charge_line_id = charge_line.id;

    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: accrual_entry_id,
            entry_type: JournalEntryType::Expense,
            source: JournalEntrySource::Expense(expense_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some(&ledger_note),
            created_by: input.created_by,
            lines: vec![expense_leg, charge_line],
        },
    )
    .await?;

    if !resolved.is_empty() {
        let payment_entry_id = Uuid::now_v7();
        let mut lines = Vec::with_capacity(resolved.len() * 2);
        let mut allocations = Vec::with_capacity(resolved.len());
        let mut tenders = Vec::with_capacity(resolved.len());

        for tender in &resolved {
            let cash_line = NewJournalLine::credit(
                tender.wallet_account_id,
                JournalLineKind::CashLeg,
                tender.amount,
            )
            .with_payment_method(Some(tender.payment_method_id));
            let payment_line = NewJournalLine::debit(
                EXPENSES_PAYABLE_ACCOUNT_ID,
                JournalLineKind::Payment,
                tender.amount,
            )
            .with_counterpart(cash_line.id);
            allocations.push(NewAllocation {
                source_line_id: payment_line.id,
                target_line_id: charge_line_id,
                amount: tender.amount,
            });
            tenders.push(NewPaymentTender {
                payment_method_id: tender.payment_method_id,
                wallet_id: tender.wallet_id,
                amount: tender.amount,
                journal_line_id: cash_line.id,
                reference_number: tender.reference_number.clone(),
                note: tender.note.clone(),
            });
            lines.push(cash_line);
            lines.push(payment_line);
        }

        ledger::post_entry(
            &mut tx,
            NewJournalEntry {
                id: payment_entry_id,
                entry_type: JournalEntryType::Payment,
                source: JournalEntrySource::Expense(expense_id),
                reverses_entry_id: None,
                idempotency_scope: None,
                idempotency_key: None,
                idempotency_hash: None,
                note: Some(&ledger_note),
                created_by: input.created_by,
                lines,
            },
        )
        .await?;

        ledger::insert_allocations(&mut tx, &allocations).await?;

        insert_operational_payment(
            &mut tx,
            NewOperationalPayment {
                kind: OperationalPaymentKind::ExpensePayment,
                journal_entry_id: payment_entry_id,
                customer_id: None,
                supplier_id: None,
                sale_id: None,
                purchase_id: None,
                credit_note_id: None,
                purchase_return_id: None,
                expense_id: Some(expense_id),
                payroll_profile_id: None,
                payroll_settlement_id: None,
                note: None,
                created_by: input.created_by,
                tenders,
            },
        )
        .await
        .map_err(map_operational_payment_error)?;
    }

    tx.commit().await?;
    Ok(expense_id)
}

pub struct NewExpensePayment<'a> {
    pub tenders: &'a [NewExpenseTender],
    pub note: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
    pub idempotency_hash: Option<&'a str>,
    pub created_by: Uuid,
}

pub struct ExpensePaymentOutcome {
    pub expense_id: Uuid,
    pub replayed: bool,
}

pub async fn pay_expense(
    pool: &PgPool,
    expense_id: Uuid,
    input: NewExpensePayment<'_>,
) -> Result<ExpensePaymentOutcome, RepoError> {
    match pay_expense_inner(pool, expense_id, &input).await {
        Ok(outcome) => Ok(outcome),
        Err(RepoError::IdempotencyKeyTaken) => {
            let key = input
                .idempotency_key
                .ok_or(RepoError::PaymentIdempotencyConflict)?;
            let mut conn = pool.acquire().await?;
            let existing = ledger::find_idempotent_entry(
                &mut conn,
                expense_id,
                JournalEntryType::Payment,
                key,
            )
            .await?;
            match existing {
                Some(entry) if entry.idempotency_hash.as_deref() == input.idempotency_hash => {
                    Ok(ExpensePaymentOutcome {
                        expense_id,
                        replayed: true,
                    })
                }
                _ => Err(RepoError::PaymentIdempotencyConflict),
            }
        }
        Err(err) => Err(err),
    }
}

async fn pay_expense_inner(
    pool: &PgPool,
    expense_id: Uuid,
    input: &NewExpensePayment<'_>,
) -> Result<ExpensePaymentOutcome, RepoError> {
    let mut tx = pool.begin().await?;

    if let Some(key) = input.idempotency_key
        && let Some(existing) =
            ledger::find_idempotent_entry(&mut tx, expense_id, JournalEntryType::Payment, key)
                .await?
    {
        if existing.idempotency_hash.as_deref() != input.idempotency_hash {
            return Err(RepoError::PaymentIdempotencyConflict);
        }
        tx.commit().await?;
        return Ok(ExpensePaymentOutcome {
            expense_id,
            replayed: true,
        });
    }

    let mut all_available = true;
    let mut resolved = Vec::with_capacity(input.tenders.len());
    for payment in input.tenders {
        let method = crate::payments::repository::find_method(&mut *tx, payment.payment_method_id)
            .await
            .map_err(map_payment_lookup_error)?
            .ok_or(RepoError::PaymentMethodUnavailable)?;
        if !method.is_active || !method.wallet_is_active {
            all_available = false;
        }
        resolved.push(ResolvedTender {
            payment_method_id: method.id,
            wallet_id: method.wallet_id,
            wallet_account_id: method.wallet_account_id,
            amount: payment.amount,
            reference_number: payment.reference_number.clone(),
            note: payment.note.clone(),
        });
    }

    let mut account_ids = Vec::with_capacity(1 + resolved.len());
    account_ids.push(EXPENSES_PAYABLE_ACCOUNT_ID);
    for tender in &resolved {
        account_ids.push(tender.wallet_account_id);
    }
    account_ids.sort();
    account_ids.dedup();
    let mut _locks = Vec::with_capacity(account_ids.len());
    for account_id in account_ids {
        _locks.push(ledger::lock_account(&mut tx, account_id).await?);
    }

    if let Some(key) = input.idempotency_key
        && let Some(existing) =
            ledger::find_idempotent_entry(&mut tx, expense_id, JournalEntryType::Payment, key)
                .await?
    {
        if existing.idempotency_hash.as_deref() != input.idempotency_hash {
            return Err(RepoError::PaymentIdempotencyConflict);
        }
        tx.commit().await?;
        return Ok(ExpensePaymentOutcome {
            expense_id,
            replayed: true,
        });
    }

    if !all_available {
        return Err(RepoError::PaymentMethodUnavailable);
    }

    let row = sqlx::query!(
        r#"
        SELECT e.doc_number,
               b.is_voided AS "is_voided!",
               b.outstanding_total AS "outstanding_total!: Decimal",
               b.charge_line_id
        FROM expenses e
        JOIN ledger_expense_balances b ON b.expense_id = e.id
        WHERE e.id = $1
        FOR UPDATE OF e
        "#,
        expense_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::ExpenseNotFound)?;

    if row.is_voided {
        return Err(RepoError::ExpenseVoidedForPayment);
    }
    if row.outstanding_total <= Decimal::ZERO {
        return Err(RepoError::ExpenseAlreadyPaid);
    }

    let mut total = Decimal::ZERO;
    for tender in &resolved {
        total =
            checked_add_amount(total, tender.amount).ok_or(RepoError::PaymentExceedsOutstanding)?;
    }
    if total > row.outstanding_total {
        return Err(RepoError::PaymentExceedsOutstanding);
    }
    let charge_line_id = row.charge_line_id.ok_or_else(|| {
        RepoError::InvalidData(format!("expense {expense_id} has no accrual charge line"))
    })?;

    let payment_entry_id = Uuid::now_v7();
    let mut lines = Vec::with_capacity(resolved.len() * 2);
    let mut allocations = Vec::with_capacity(resolved.len());
    let mut tenders = Vec::with_capacity(resolved.len());
    for tender in &resolved {
        let cash_line = NewJournalLine::credit(
            tender.wallet_account_id,
            JournalLineKind::CashLeg,
            tender.amount,
        )
        .with_payment_method(Some(tender.payment_method_id));
        let payment_line = NewJournalLine::debit(
            EXPENSES_PAYABLE_ACCOUNT_ID,
            JournalLineKind::Payment,
            tender.amount,
        )
        .with_counterpart(cash_line.id);
        allocations.push(NewAllocation {
            source_line_id: payment_line.id,
            target_line_id: charge_line_id,
            amount: tender.amount,
        });
        tenders.push(NewPaymentTender {
            payment_method_id: tender.payment_method_id,
            wallet_id: tender.wallet_id,
            amount: tender.amount,
            journal_line_id: cash_line.id,
            reference_number: tender.reference_number.clone(),
            note: tender.note.clone(),
        });
        lines.push(cash_line);
        lines.push(payment_line);
    }

    let ledger_note = format!("Expense EXP-{:06}", row.doc_number);
    if let Err(err) = ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: payment_entry_id,
            entry_type: JournalEntryType::Payment,
            source: JournalEntrySource::Expense(expense_id),
            reverses_entry_id: None,
            idempotency_scope: input.idempotency_key.map(|_| expense_id),
            idempotency_key: input.idempotency_key,
            idempotency_hash: input.idempotency_hash,
            note: Some(&ledger_note),
            created_by: input.created_by,
            lines,
        },
    )
    .await
    {
        if violated_constraint(&err) == Some("journal_entries_idempotency_uniq") {
            tx.rollback().await?;
            return Err(RepoError::IdempotencyKeyTaken);
        }
        return Err(RepoError::Database(err));
    }

    ledger::insert_allocations(&mut tx, &allocations).await?;

    insert_operational_payment(
        &mut tx,
        NewOperationalPayment {
            kind: OperationalPaymentKind::ExpensePayment,
            journal_entry_id: payment_entry_id,
            customer_id: None,
            supplier_id: None,
            sale_id: None,
            purchase_id: None,
            credit_note_id: None,
            purchase_return_id: None,
            expense_id: Some(expense_id),
            payroll_profile_id: None,
            payroll_settlement_id: None,
            note: input.note.map(str::to_string),
            created_by: input.created_by,
            tenders,
        },
    )
    .await
    .map_err(map_operational_payment_error)?;

    tx.commit().await?;
    Ok(ExpensePaymentOutcome {
        expense_id,
        replayed: false,
    })
}

pub struct ExpenseVoidOutcome {
    pub expense_id: Uuid,
    pub replayed: bool,
}

fn map_reversal_error(err: ReversalError) -> RepoError {
    match err {
        ReversalError::AlreadyReversed(_) => RepoError::ExpenseAlreadyVoided,
        ReversalError::IdempotencyConflict => RepoError::VoidIdempotencyConflict,
        ReversalError::Database(sql) => {
            if sql
                .to_string()
                .contains("active expense payment allocations")
            {
                RepoError::ExpenseHasActivePayments
            } else {
                RepoError::Database(sql)
            }
        }
        ReversalError::TargetNotFound(_) | ReversalError::TargetIsReversal(_) => {
            RepoError::InvalidData(err.to_string())
        }
    }
}

pub async fn void_expense(
    pool: &PgPool,
    expense_id: Uuid,
    reason: &str,
    idempotency_key: Option<&str>,
    created_by: Uuid,
) -> Result<ExpenseVoidOutcome, RepoError> {
    let mut tx = pool.begin().await?;
    let _lock = ledger::lock_account(&mut tx, EXPENSES_PAYABLE_ACCOUNT_ID).await?;

    let row = sqlx::query!(
        r#"
        SELECT b.accrual_entry_id,
               b.is_voided AS "is_voided!",
               b.paid_total AS "paid_total!: Decimal"
        FROM expenses e
        JOIN ledger_expense_balances b ON b.expense_id = e.id
        WHERE e.id = $1
        FOR UPDATE OF e
        "#,
        expense_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::ExpenseNotFound)?;

    let accrual_entry_id = row.accrual_entry_id.ok_or_else(|| {
        RepoError::InvalidData(format!("expense {expense_id} has no accrual entry"))
    })?;
    let idempotency_hash =
        idempotency_key.map(|_| ledger::reversal_idempotency_hash(accrual_entry_id, reason));

    if let Some(key) = idempotency_key
        && let Some(existing) = ledger::find_idempotent_entry(
            &mut tx,
            accrual_entry_id,
            JournalEntryType::Reversal,
            key,
        )
        .await?
    {
        if existing.idempotency_hash.as_deref() != idempotency_hash.as_deref() {
            return Err(RepoError::VoidIdempotencyConflict);
        }
        tx.commit().await?;
        return Ok(ExpenseVoidOutcome {
            expense_id,
            replayed: true,
        });
    }

    if row.is_voided {
        return Err(RepoError::ExpenseAlreadyVoided);
    }
    if row.paid_total > Decimal::ZERO {
        return Err(RepoError::ExpenseHasActivePayments);
    }

    ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: accrual_entry_id,
            idempotency_scope: idempotency_key.map(|_| accrual_entry_id),
            idempotency_key,
            idempotency_hash: idempotency_hash.as_deref(),
            note: Some(reason),
            created_by,
        },
    )
    .await
    .map_err(map_reversal_error)?;

    tx.commit().await?;
    Ok(ExpenseVoidOutcome {
        expense_id,
        replayed: false,
    })
}

pub async fn list_expenses(
    pool: &PgPool,
    filter: &ExpenseListFilter,
) -> Result<ExpensePage, RepoError> {
    let mut conn = pool.acquire().await?;
    let cursor = match filter.before_id {
        None => None,
        Some(before_id) => {
            let row = sqlx::query!(
                r#"
                SELECT expense_date
                FROM expenses
                WHERE id = $1
                "#,
                before_id
            )
            .fetch_optional(&mut *conn)
            .await?
            .ok_or(RepoError::UnknownCursor)?;
            Some((row.expense_date, before_id))
        }
    };

    let fetch_limit = filter.limit + 1;
    let q_patterns = filter.q_patterns.as_deref();
    let status = filter.status.map(ExpenseStatus::as_str);

    let rows: Vec<ExpenseHeaderRow> = match cursor {
        None => {
            sqlx::query_as!(
                ExpenseHeaderRow,
                r#"
                SELECT e.id,
                       e.doc_number,
                       e.category_id,
                       ec.name AS "category_name!",
                       e.supplier_id,
                       s.name AS "supplier_name?",
                       e.payee_name,
                       e.document_type AS "document_type!",
                       e.external_reference,
                       e.description,
                       e.note,
                       e.expense_date,
                       e.due_date,
                       e.total AS "total!: Decimal",
                       b.paid_total AS "paid_total!: Decimal",
                       b.outstanding_total AS "outstanding_total!: Decimal",
                       b.is_voided AS "is_voided!",
                       b.status AS "status!",
                       (e.due_date IS NOT NULL
                            AND e.due_date < CURRENT_DATE
                            AND b.status IN ('pending', 'partial')) AS "is_overdue!",
                       u.id AS "operator_id?",
                       u.display_name AS "operator_display_name?",
                       e.created_at,
                       e.updated_at
                FROM expenses e
                JOIN expense_categories ec ON ec.id = e.category_id
                LEFT JOIN suppliers s ON s.id = e.supplier_id
                JOIN ledger_expense_balances b ON b.expense_id = e.id
                LEFT JOIN users u ON u.id = e.created_by
                WHERE (
                    $1::text[] IS NULL
                    OR public.search_matches(
                        $1::text[],
                        concat_ws(
                            ' ',
                            'EXP-' || to_char(e.doc_number, 'FM000000'),
                            'EXP-' || e.doc_number::text,
                            e.payee_name,
                            e.description,
                            e.external_reference,
                            e.note,
                            ec.name,
                            s.name
                        )
                    )
                )
                  AND ($2::uuid IS NULL OR e.category_id = $2)
                  AND ($3::uuid IS NULL OR e.supplier_id = $3)
                  AND ($4::text IS NULL OR b.status = $4)
                  AND (
                      $5::bool IS NULL
                      OR (e.due_date IS NOT NULL
                          AND e.due_date < CURRENT_DATE
                          AND b.status IN ('pending', 'partial')) = $5
                  )
                  AND ($6::date IS NULL OR e.expense_date >= $6)
                  AND ($7::date IS NULL OR e.expense_date <= $7)
                ORDER BY e.expense_date DESC, e.id DESC
                LIMIT $8
                "#,
                q_patterns,
                filter.category_id,
                filter.supplier_id,
                status,
                filter.overdue,
                filter.date_from,
                filter.date_to,
                fetch_limit
            )
            .fetch_all(&mut *conn)
            .await?
        }
        Some((cursor_date, cursor_id)) => {
            sqlx::query_as!(
                ExpenseHeaderRow,
                r#"
                SELECT e.id,
                       e.doc_number,
                       e.category_id,
                       ec.name AS "category_name!",
                       e.supplier_id,
                       s.name AS "supplier_name?",
                       e.payee_name,
                       e.document_type AS "document_type!",
                       e.external_reference,
                       e.description,
                       e.note,
                       e.expense_date,
                       e.due_date,
                       e.total AS "total!: Decimal",
                       b.paid_total AS "paid_total!: Decimal",
                       b.outstanding_total AS "outstanding_total!: Decimal",
                       b.is_voided AS "is_voided!",
                       b.status AS "status!",
                       (e.due_date IS NOT NULL
                            AND e.due_date < CURRENT_DATE
                            AND b.status IN ('pending', 'partial')) AS "is_overdue!",
                       u.id AS "operator_id?",
                       u.display_name AS "operator_display_name?",
                       e.created_at,
                       e.updated_at
                FROM expenses e
                JOIN expense_categories ec ON ec.id = e.category_id
                LEFT JOIN suppliers s ON s.id = e.supplier_id
                JOIN ledger_expense_balances b ON b.expense_id = e.id
                LEFT JOIN users u ON u.id = e.created_by
                WHERE (
                    $1::text[] IS NULL
                    OR public.search_matches(
                        $1::text[],
                        concat_ws(
                            ' ',
                            'EXP-' || to_char(e.doc_number, 'FM000000'),
                            'EXP-' || e.doc_number::text,
                            e.payee_name,
                            e.description,
                            e.external_reference,
                            e.note,
                            ec.name,
                            s.name
                        )
                    )
                )
                  AND ($2::uuid IS NULL OR e.category_id = $2)
                  AND ($3::uuid IS NULL OR e.supplier_id = $3)
                  AND ($4::text IS NULL OR b.status = $4)
                  AND (
                      $5::bool IS NULL
                      OR (e.due_date IS NOT NULL
                          AND e.due_date < CURRENT_DATE
                          AND b.status IN ('pending', 'partial')) = $5
                  )
                  AND ($6::date IS NULL OR e.expense_date >= $6)
                  AND ($7::date IS NULL OR e.expense_date <= $7)
                  AND (e.expense_date, e.id) < ($9, $10)
                ORDER BY e.expense_date DESC, e.id DESC
                LIMIT $8
                "#,
                q_patterns,
                filter.category_id,
                filter.supplier_id,
                status,
                filter.overdue,
                filter.date_from,
                filter.date_to,
                fetch_limit,
                cursor_date,
                cursor_id
            )
            .fetch_all(&mut *conn)
            .await?
        }
    };

    let has_more = rows.len() as i64 > filter.limit;
    let mut rows = rows;
    if has_more {
        rows.truncate(filter.limit as usize);
    }
    let next_before_id = if has_more {
        rows.last().map(|row| row.id)
    } else {
        None
    };

    let items = rows
        .into_iter()
        .map(row_to_expense)
        .collect::<Result<Vec<_>, _>>()?;

    Ok(ExpensePage {
        items,
        has_more,
        next_before_id,
    })
}

pub async fn update_expense_metadata(
    pool: &PgPool,
    id: Uuid,
    update: ExpenseMetadataUpdate<'_>,
) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let row = sqlx::query!(
        r#"
        SELECT e.expense_date,
               b.is_voided AS "is_voided!"
        FROM expenses e
        JOIN ledger_expense_balances b ON b.expense_id = e.id
        WHERE e.id = $1
        FOR UPDATE OF e
        "#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::ExpenseNotFound)?;

    if row.is_voided {
        return Err(RepoError::ExpenseVoided);
    }
    if let Some(Some(due_date)) = update.due_date
        && due_date < row.expense_date
    {
        return Err(RepoError::DueDateBeforeExpenseDate);
    }

    let (replace_due_date, due_date) = match update.due_date {
        Some(value) => (true, value),
        None => (false, None),
    };
    let (replace_external_reference, external_reference) = match update.external_reference {
        Some(value) => (true, value),
        None => (false, None),
    };
    let (replace_note, note) = match update.note {
        Some(value) => (true, value),
        None => (false, None),
    };

    sqlx::query!(
        r#"
        UPDATE expenses
        SET due_date = CASE WHEN $2::bool THEN $3::date ELSE due_date END,
            external_reference = CASE WHEN $4::bool THEN $5::text ELSE external_reference END,
            note = CASE WHEN $6::bool THEN $7::text ELSE note END
        WHERE id = $1
        "#,
        id,
        replace_due_date,
        due_date,
        replace_external_reference,
        external_reference,
        replace_note,
        note,
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

#[derive(Debug, sqlx::FromRow)]
struct MerchandisePurchaseTotals {
    purchase_count: i64,
    gross_total: Decimal,
    returns_total: Decimal,
}

#[derive(Debug, sqlx::FromRow)]
struct PayrollOutflowTotals {
    settlement_count: i64,
    accrued_total: Decimal,
    paid_total: Decimal,
    pending_total: Decimal,
    overdue_total: Decimal,
    overdue_count: i64,
}

/// Read the consolidated outflows summary from one repeatable-read snapshot:
/// operating expenses by category (voided excluded), completed merchandise
/// purchases net of non-reversed returns, and non-voided payroll settlements
/// in the requested window plus current unallocated payroll advance credit.
pub async fn get_expenses_summary(
    pool: &PgPool,
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
) -> Result<ExpensesSummary, RepoError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;

    let business_today = crate::settings::repository::business_today(&mut *tx).await?;

    let by_category = sqlx::query_as!(
        ExpenseCategorySummary,
        r#"
        SELECT c.id AS category_id,
               c.name AS category_name,
               c.is_active AS category_is_active,
               COUNT(*) AS "expense_count!: i64",
               COALESCE(SUM(b.total), 0) AS "accrued_total!: Decimal",
               COALESCE(SUM(b.paid_total), 0) AS "paid_total!: Decimal",
               COALESCE(SUM(b.outstanding_total), 0) AS "pending_total!: Decimal",
               COALESCE(SUM(CASE
                   WHEN b.outstanding_total > 0
                    AND e.due_date IS NOT NULL
                    AND e.due_date < $3::date
                   THEN b.outstanding_total
                   ELSE 0
               END), 0) AS "overdue_total!: Decimal",
               COUNT(*) FILTER (
                   WHERE b.outstanding_total > 0
                     AND e.due_date IS NOT NULL
                     AND e.due_date < $3::date
               ) AS "overdue_count!: i64"
        FROM expenses e
        JOIN ledger_expense_balances b ON b.expense_id = e.id
        JOIN expense_categories c ON c.id = e.category_id
        WHERE NOT b.is_voided
          AND ($1::date IS NULL OR e.expense_date >= $1::date)
          AND ($2::date IS NULL OR e.expense_date <= $2::date)
        GROUP BY c.id, c.name, c.is_active
        ORDER BY SUM(b.total) DESC, c.name ASC, c.id ASC
        "#,
        date_from,
        date_to,
        business_today
    )
    .fetch_all(&mut *tx)
    .await?;

    let totals = sqlx::query_as!(
        MerchandisePurchaseTotals,
        r#"
        WITH completed AS (
            SELECT p.id, p.total
            FROM purchases p
            WHERE p.status = 'completed'
              AND ($1::date IS NULL OR p.purchase_date >= $1::date)
              AND ($2::date IS NULL OR p.purchase_date <= $2::date)
        ),
        return_totals AS (
            SELECT pr.purchase_id,
                   SUM(pr.total) AS returns_total
            FROM purchase_returns pr
            JOIN journal_entries pr_je
              ON pr_je.purchase_return_id = pr.id
             AND pr_je.entry_type = 'purchase_return'
            LEFT JOIN journal_entries rev ON rev.reverses_entry_id = pr_je.id
            WHERE rev.id IS NULL
            GROUP BY pr.purchase_id
        )
        SELECT COUNT(c.id)::bigint AS "purchase_count!: i64",
               COALESCE(SUM(c.total), 0) AS "gross_total!: Decimal",
               COALESCE(SUM(rt.returns_total), 0) AS "returns_total!: Decimal"
        FROM completed c
        LEFT JOIN return_totals rt ON rt.purchase_id = c.id
        "#,
        date_from,
        date_to
    )
    .fetch_one(&mut *tx)
    .await?;

    let payroll_totals = sqlx::query_as!(
        PayrollOutflowTotals,
        r#"
        SELECT COUNT(*) AS "settlement_count!: i64",
               COALESCE(SUM(ps.net_total), 0) AS "accrued_total!: Decimal",
               COALESCE(SUM(b.paid_total), 0) AS "paid_total!: Decimal",
               COALESCE(SUM(b.outstanding_total), 0) AS "pending_total!: Decimal",
               COALESCE(SUM(CASE
                   WHEN ps.due_date IS NOT NULL
                    AND ps.due_date < $3::date
                    AND b.outstanding_total > 0
                   THEN b.outstanding_total
                   ELSE 0
               END), 0) AS "overdue_total!: Decimal",
               COUNT(*) FILTER (
                   WHERE ps.due_date IS NOT NULL
                     AND ps.due_date < $3::date
                     AND b.outstanding_total > 0
               ) AS "overdue_count!: i64"
        FROM payroll_settlements ps
        JOIN ledger_payroll_settlement_balances b ON b.settlement_id = ps.id
        WHERE NOT b.is_voided
          AND ($1::date IS NULL OR ps.settlement_date >= $1::date)
          AND ($2::date IS NULL OR ps.settlement_date <= $2::date)
        "#,
        date_from,
        date_to,
        business_today
    )
    .fetch_one(&mut *tx)
    .await?;

    let unallocated_advances_total = sqlx::query_scalar!(
        r#"
        SELECT COALESCE(SUM(advance_credit), 0) AS "unallocated_advances_total!: Decimal"
        FROM ledger_employee_balances
        "#
    )
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    let mut operating_expenses = OperatingExpensesSummary {
        expense_count: 0,
        accrued_total: Decimal::ZERO,
        paid_total: Decimal::ZERO,
        pending_total: Decimal::ZERO,
        overdue_total: Decimal::ZERO,
        overdue_count: 0,
    };
    for row in &by_category {
        operating_expenses.expense_count += row.expense_count;
        operating_expenses.accrued_total += row.accrued_total;
        operating_expenses.paid_total += row.paid_total;
        operating_expenses.pending_total += row.pending_total;
        operating_expenses.overdue_total += row.overdue_total;
        operating_expenses.overdue_count += row.overdue_count;
    }

    Ok(ExpensesSummary {
        operating_expenses,
        by_category,
        merchandise_purchases: MerchandisePurchasesSummary {
            purchase_count: totals.purchase_count,
            gross_total: totals.gross_total,
            returns_total: totals.returns_total,
            net_total: totals.gross_total - totals.returns_total,
        },
        payroll: PayrollOutflowsSummary {
            settlement_count: payroll_totals.settlement_count,
            accrued_total: payroll_totals.accrued_total,
            paid_total: payroll_totals.paid_total,
            pending_total: payroll_totals.pending_total,
            overdue_total: payroll_totals.overdue_total,
            overdue_count: payroll_totals.overdue_count,
            unallocated_advances_total,
        },
    })
}
