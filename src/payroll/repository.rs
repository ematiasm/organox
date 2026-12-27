//! Payroll data access backed by the unified double-entry sub-ledger.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::model::{
    PayFrequency, PayrollLedgerEntry, PayrollProfile, PayrollProfileLedger,
    PayrollProfilePaymentAllocation, PayrollProfilePaymentResult, PayrollSettlement,
    PayrollSettlementAllocation, PayrollSettlementItem, PayrollSettlementItemKind,
    PayrollSettlementListItem, PayrollSettlementPage, PayrollSettlementPayment,
    PayrollSettlementStatus, PayrollSettlementTender,
};
use crate::auth::ActorRef;
use crate::db::violated_constraint;
use crate::ledger::{
    self, JournalEntrySource, JournalEntryType, JournalLineKind, LedgerAccountKind, NewAllocation,
    NewJournalEntry, NewJournalLine, NewReversal, PAYROLL_EXPENSES_ACCOUNT_ID, ReversalError,
};
use crate::money::{MAX_AMOUNT, checked_add_amount, format_money};
use crate::payments::operational::{
    NewOperationalPayment, NewPaymentTender, OperationalPaymentError, OperationalPaymentKind,
    PaymentDirection, PaymentTextError, insert_operational_payment,
};

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("payroll profile not found")]
    NotFound,

    #[error("user not found")]
    UserNotFound,

    #[error("a payroll profile already exists for this user")]
    ProfileAlreadyExists,

    #[error("the before_id cursor does not match any ledger entry")]
    UnknownCursor,

    #[error("the before_id cursor does not match any payroll settlement")]
    UnknownSettlementCursor,

    #[error("the payroll settlement is voided and cannot be edited")]
    SettlementVoided,

    #[error("the payroll profile is inactive")]
    ProfileInactive,

    #[error("the payment method is unknown or inactive")]
    PaymentMethodUnavailable,

    #[error("payroll settlement not found")]
    SettlementNotFound,

    #[error("the due date cannot be before the settlement date")]
    DueDateBeforeSettlementDate,

    #[error("the settlement net total must be greater than zero")]
    NetTotalNotPositive,

    #[error("the settlement totals exceed the allowed maximum")]
    SettlementAmountOutOfRange,

    #[error("the upfront tenders exceed the settlement's remaining balance after applied advances")]
    TendersExceedRemaining,

    #[error("cannot pay a voided payroll settlement")]
    SettlementVoidedForPayment,

    #[error("payroll settlement is already fully paid")]
    SettlementAlreadyPaid,

    #[error("payroll settlement is already voided")]
    SettlementAlreadyVoided,

    #[error("the payment exceeds the settlement's remaining balance")]
    PaymentExceedsRemaining,

    #[error("no available advance credit to apply")]
    NoAdvanceCredit,

    #[error("this idempotency key was already used with a different payment payload")]
    PaymentIdempotencyConflict,

    #[error("this idempotency key was already used with a different void reason")]
    VoidIdempotencyConflict,

    #[error("this idempotency key was already used with a different settlement payload")]
    IdempotencyConflict,

    #[error("idempotency key already taken")]
    IdempotencyKeyTaken,

    #[error("the payroll account is busy, retry")]
    AccountBusy,

    #[error(transparent)]
    InvalidPaymentText(#[from] PaymentTextError),

    #[error("invalid payroll row data: {0}")]
    InvalidData(String),

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

#[derive(Debug, sqlx::FromRow)]
struct PayrollProfileRow {
    id: Uuid,
    user_id: Uuid,
    username: String,
    display_name: String,
    email: Option<String>,
    user_is_active: bool,
    pay_frequency: String,
    base_salary: Decimal,
    hire_date: Option<NaiveDate>,
    is_active: bool,
    note: Option<String>,
    accrued_total: Decimal,
    paid_total: Decimal,
    allocated_total: Decimal,
    payable_balance: Decimal,
    advance_credit: Decimal,
    net_balance: Decimal,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl PayrollProfileRow {
    fn into_profile(self) -> Result<PayrollProfile, RepoError> {
        let pay_frequency: PayFrequency =
            self.pay_frequency.parse().map_err(RepoError::InvalidData)?;
        Ok(PayrollProfile {
            id: self.id,
            user_id: self.user_id,
            username: self.username,
            display_name: self.display_name,
            email: self.email,
            user_is_active: self.user_is_active,
            pay_frequency,
            base_salary: self.base_salary,
            hire_date: self.hire_date,
            is_active: self.is_active,
            note: self.note,
            accrued_total: self.accrued_total,
            paid_total: self.paid_total,
            allocated_total: self.allocated_total,
            payable_balance: self.payable_balance,
            advance_credit: self.advance_credit,
            net_balance: self.net_balance,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

async fn fetch_profile_in(
    conn: &mut PgConnection,
    id: Uuid,
) -> Result<Option<PayrollProfile>, RepoError> {
    let row = sqlx::query_as::<_, PayrollProfileRow>(
        r#"
        SELECT pp.id,
               pp.user_id,
               u.username::text AS username,
               u.display_name,
               u.email::text AS email,
               u.is_active AS user_is_active,
               pp.pay_frequency,
               pp.base_salary,
               pp.hire_date,
               pp.is_active,
               pp.note,
               b.accrued_total,
               b.paid_total,
               b.allocated_total,
               b.payable_balance,
               b.advance_credit,
               b.net_balance,
               pp.created_at,
               pp.updated_at
        FROM payroll_profiles pp
        JOIN users u ON u.id = pp.user_id
        JOIN ledger_employee_balances b ON b.payroll_profile_id = pp.id
        WHERE pp.id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;
    row.map(PayrollProfileRow::into_profile).transpose()
}

/// List payroll profiles ordered active-first, then by normalized display
/// name and id.
pub async fn list_profiles(
    pool: &PgPool,
    include_inactive: bool,
    q_patterns: Option<&[String]>,
) -> Result<Vec<PayrollProfile>, RepoError> {
    let rows = sqlx::query_as::<_, PayrollProfileRow>(
        r#"
        SELECT pp.id,
               pp.user_id,
               u.username::text AS username,
               u.display_name,
               u.email::text AS email,
               u.is_active AS user_is_active,
               pp.pay_frequency,
               pp.base_salary,
               pp.hire_date,
               pp.is_active,
               pp.note,
               b.accrued_total,
               b.paid_total,
               b.allocated_total,
               b.payable_balance,
               b.advance_credit,
               b.net_balance,
               pp.created_at,
               pp.updated_at
        FROM payroll_profiles pp
        JOIN users u ON u.id = pp.user_id
        JOIN ledger_employee_balances b ON b.payroll_profile_id = pp.id
        WHERE ($1::bool OR pp.is_active)
          AND (
              $2::text[] IS NULL
              OR public.search_matches(
                  $2::text[],
                  concat_ws(' ', u.display_name, u.username::text, u.email::text)
              )
          )
        ORDER BY pp.is_active DESC, lower(u.display_name) ASC, pp.id ASC
        "#,
    )
    .bind(include_inactive)
    .bind(q_patterns)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(PayrollProfileRow::into_profile)
        .collect()
}

/// Read one payroll profile inside a repeatable-read read-only snapshot.
pub async fn get_profile(pool: &PgPool, id: Uuid) -> Result<Option<PayrollProfile>, RepoError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let profile = fetch_profile_in(&mut tx, id).await?;
    tx.commit().await?;
    Ok(profile)
}

pub struct NewPayrollProfile {
    pub user_id: Uuid,
    pub pay_frequency: PayFrequency,
    pub base_salary: Decimal,
    pub hire_date: Option<NaiveDate>,
    pub note: Option<String>,
}

fn map_profile_write_error(err: sqlx::Error) -> RepoError {
    if let sqlx::Error::Database(db) = &err {
        let code = db.code();
        let code = code.as_deref();
        let constraint = db.constraint();
        if code == Some("23505") && constraint == Some("payroll_profiles_user_id_key") {
            return RepoError::ProfileAlreadyExists;
        }
        if code == Some("23503") && constraint == Some("payroll_profiles_user_id_fkey") {
            return RepoError::UserNotFound;
        }
    }
    RepoError::Database(err)
}

/// Create a payroll profile and its 1:1 `employee_ap` ledger account atomically.
pub async fn create_profile(
    pool: &PgPool,
    input: NewPayrollProfile,
) -> Result<PayrollProfile, RepoError> {
    let mut tx = pool.begin().await?;

    let user_exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE id = $1)")
        .bind(input.user_id)
        .fetch_one(&mut *tx)
        .await?;
    if !user_exists {
        return Err(RepoError::UserNotFound);
    }

    let ledger_account_id =
        crate::ledger::create_account(&mut tx, LedgerAccountKind::EmployeeAp).await?;

    let id = Uuid::now_v7();
    sqlx::query(
        r#"
        INSERT INTO payroll_profiles
            (id, user_id, ledger_account_id, pay_frequency, base_salary, hire_date, note)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        "#,
    )
    .bind(id)
    .bind(input.user_id)
    .bind(ledger_account_id)
    .bind(input.pay_frequency.as_str())
    .bind(input.base_salary)
    .bind(input.hire_date)
    .bind(input.note.as_deref())
    .execute(&mut *tx)
    .await
    .map_err(map_profile_write_error)?;

    let profile = fetch_profile_in(&mut tx, id)
        .await?
        .ok_or(RepoError::NotFound)?;
    tx.commit().await?;
    Ok(profile)
}

pub struct PayrollProfileUpdate<'a> {
    pub pay_frequency: Option<PayFrequency>,
    pub base_salary: Option<Decimal>,
    pub hire_date: Option<Option<NaiveDate>>,
    pub is_active: Option<bool>,
    pub note: Option<Option<&'a str>>,
}

/// Update a payroll profile, honoring tri-state clears for `hire_date` and
/// `note`.
pub async fn update_profile(
    pool: &PgPool,
    id: Uuid,
    update: PayrollProfileUpdate<'_>,
) -> Result<PayrollProfile, RepoError> {
    let mut tx = pool.begin().await?;

    let (replace_hire_date, hire_date) = match update.hire_date {
        Some(value) => (true, value),
        None => (false, None),
    };
    let (replace_note, note) = match update.note {
        Some(value) => (true, value),
        None => (false, None),
    };

    let result = sqlx::query(
        r#"
        UPDATE payroll_profiles
        SET pay_frequency = COALESCE($2, pay_frequency),
            base_salary = COALESCE($3, base_salary),
            hire_date = CASE WHEN $4::bool THEN $5::date ELSE hire_date END,
            is_active = COALESCE($6, is_active),
            note = CASE WHEN $7::bool THEN $8::text ELSE note END
        WHERE id = $1
        "#,
    )
    .bind(id)
    .bind(update.pay_frequency.map(PayFrequency::as_str))
    .bind(update.base_salary)
    .bind(replace_hire_date)
    .bind(hire_date)
    .bind(update.is_active)
    .bind(replace_note)
    .bind(note)
    .execute(&mut *tx)
    .await
    .map_err(map_profile_write_error)?;

    if result.rows_affected() == 0 {
        return Err(RepoError::NotFound);
    }

    let profile = fetch_profile_in(&mut tx, id)
        .await?
        .ok_or(RepoError::NotFound)?;
    tx.commit().await?;
    Ok(profile)
}

#[derive(Debug, sqlx::FromRow)]
struct LedgerHeaderRow {
    profile_id: Uuid,
    ledger_account_id: Uuid,
    accrued_total: Decimal,
    paid_total: Decimal,
    allocated_total: Decimal,
    payable_balance: Decimal,
    advance_credit: Decimal,
    net_balance: Decimal,
}

#[derive(Debug, sqlx::FromRow)]
struct CursorRow {
    posted_at: DateTime<Utc>,
    entry_id: Uuid,
    line_no: i16,
}

#[derive(Debug, sqlx::FromRow)]
struct LedgerEntryRow {
    journal_line_id: Uuid,
    journal_entry_id: Uuid,
    created_at: DateTime<Utc>,
    entry_type: JournalEntryType,
    line_kind: JournalLineKind,
    debit: Decimal,
    credit: Decimal,
    note: Option<String>,
    payroll_settlement_id: Option<Uuid>,
    payroll_settlement_doc_number: Option<i64>,
    payment_id: Option<Uuid>,
    payment_doc_number: Option<i64>,
    is_reversed: bool,
    reverses_entry_id: Option<Uuid>,
}

/// Read the employee sub-ledger for one payroll profile inside a
/// repeatable-read read-only snapshot, newest first.
pub async fn get_profile_ledger(
    pool: &PgPool,
    profile_id: Uuid,
    limit: i64,
    before_id: Option<Uuid>,
) -> Result<PayrollProfileLedger, RepoError> {
    let limit = limit.clamp(1, 100);
    let fetch_limit = limit.saturating_add(1);

    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;

    let header = sqlx::query_as::<_, LedgerHeaderRow>(
        r#"
        SELECT pp.id AS profile_id,
               pp.ledger_account_id,
               b.accrued_total,
               b.paid_total,
               b.allocated_total,
               b.payable_balance,
               b.advance_credit,
               b.net_balance
        FROM payroll_profiles pp
        JOIN ledger_employee_balances b ON b.payroll_profile_id = pp.id
        WHERE pp.id = $1
        "#,
    )
    .bind(profile_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    let cursor = match before_id {
        None => None,
        Some(before_id) => {
            let cursor = sqlx::query_as::<_, CursorRow>(
                r#"
                SELECT je.posted_at, je.id AS entry_id, jl.line_no
                FROM journal_lines jl
                JOIN journal_entries je ON je.id = jl.entry_id
                WHERE jl.id = $1
                  AND jl.account_id = $2
                "#,
            )
            .bind(before_id)
            .bind(header.ledger_account_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(RepoError::UnknownCursor)?;
            Some(cursor)
        }
    };

    let rows = match cursor {
        None => {
            sqlx::query_as::<_, LedgerEntryRow>(
                r#"
                SELECT jl.id AS journal_line_id,
                       je.id AS journal_entry_id,
                       je.posted_at AS created_at,
                       je.entry_type,
                       jl.line_kind,
                       jl.debit,
                       jl.credit,
                       je.note,
                       COALESCE(je.payroll_settlement_id, rev_orig_je.payroll_settlement_id)
                           AS payroll_settlement_id,
                       ps.doc_number AS payroll_settlement_doc_number,
                       pay.id AS payment_id,
                       pay.doc_number AS payment_doc_number,
                       (rev.id IS NOT NULL) AS is_reversed,
                       je.reverses_entry_id
                FROM journal_lines jl
                JOIN journal_entries je ON je.id = jl.entry_id
                LEFT JOIN journal_entries rev ON rev.reverses_entry_id = je.id
                LEFT JOIN journal_entries rev_orig_je ON rev_orig_je.id = je.reverses_entry_id
                LEFT JOIN payroll_settlements ps
                  ON ps.id = COALESCE(je.payroll_settlement_id, rev_orig_je.payroll_settlement_id)
                LEFT JOIN payments pay
                  ON pay.journal_entry_id = COALESCE(je.reverses_entry_id, je.id)
                WHERE jl.account_id = $1
                ORDER BY je.posted_at DESC, je.id DESC, jl.line_no DESC
                LIMIT $2
                "#,
            )
            .bind(header.ledger_account_id)
            .bind(fetch_limit)
            .fetch_all(&mut *tx)
            .await?
        }
        Some(cursor) => {
            sqlx::query_as::<_, LedgerEntryRow>(
                r#"
                SELECT jl.id AS journal_line_id,
                       je.id AS journal_entry_id,
                       je.posted_at AS created_at,
                       je.entry_type,
                       jl.line_kind,
                       jl.debit,
                       jl.credit,
                       je.note,
                       COALESCE(je.payroll_settlement_id, rev_orig_je.payroll_settlement_id)
                           AS payroll_settlement_id,
                       ps.doc_number AS payroll_settlement_doc_number,
                       pay.id AS payment_id,
                       pay.doc_number AS payment_doc_number,
                       (rev.id IS NOT NULL) AS is_reversed,
                       je.reverses_entry_id
                FROM journal_lines jl
                JOIN journal_entries je ON je.id = jl.entry_id
                LEFT JOIN journal_entries rev ON rev.reverses_entry_id = je.id
                LEFT JOIN journal_entries rev_orig_je ON rev_orig_je.id = je.reverses_entry_id
                LEFT JOIN payroll_settlements ps
                  ON ps.id = COALESCE(je.payroll_settlement_id, rev_orig_je.payroll_settlement_id)
                LEFT JOIN payments pay
                  ON pay.journal_entry_id = COALESCE(je.reverses_entry_id, je.id)
                WHERE jl.account_id = $1
                  AND (je.posted_at, je.id, jl.line_no) < ($2, $3, $4)
                ORDER BY je.posted_at DESC, je.id DESC, jl.line_no DESC
                LIMIT $5
                "#,
            )
            .bind(header.ledger_account_id)
            .bind(cursor.posted_at)
            .bind(cursor.entry_id)
            .bind(cursor.line_no)
            .bind(fetch_limit)
            .fetch_all(&mut *tx)
            .await?
        }
    };

    let has_more = rows.len() as i64 > limit;
    let mut rows = rows;
    if has_more {
        rows.truncate(limit as usize);
    }
    let next_before_id = if has_more {
        rows.last().map(|row| row.journal_line_id)
    } else {
        None
    };

    tx.commit().await?;

    let entries = rows
        .into_iter()
        .map(|row| PayrollLedgerEntry {
            journal_line_id: row.journal_line_id,
            journal_entry_id: row.journal_entry_id,
            created_at: row.created_at,
            entry_type: row.entry_type,
            line_kind: row.line_kind,
            debit: row.debit,
            credit: row.credit,
            note: row.note,
            payroll_settlement_id: row.payroll_settlement_id,
            payroll_settlement_doc_number: row.payroll_settlement_doc_number,
            payment_id: row.payment_id,
            payment_doc_number: row.payment_doc_number,
            is_reversed: row.is_reversed,
            reverses_entry_id: row.reverses_entry_id,
        })
        .collect();

    Ok(PayrollProfileLedger {
        profile_id: header.profile_id,
        accrued_total: header.accrued_total,
        paid_total: header.paid_total,
        allocated_total: header.allocated_total,
        payable_balance: header.payable_balance,
        advance_credit: header.advance_credit,
        net_balance: header.net_balance,
        entries,
        next_before_id,
    })
}

// --- Payroll settlements -------------------------------------------------

pub struct NewPayrollSettlementItem {
    pub kind: PayrollSettlementItemKind,
    pub label: String,
    pub amount: Decimal,
}

pub struct NewPayrollTender {
    pub payment_method_id: Uuid,
    pub amount: Decimal,
    pub reference_number: Option<String>,
    pub note: Option<String>,
}

pub struct NewPayrollSettlement<'a> {
    pub payroll_profile_id: Uuid,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub settlement_date: Option<NaiveDate>,
    pub due_date: Option<NaiveDate>,
    pub base_amount: Option<Decimal>,
    pub items: &'a [NewPayrollSettlementItem],
    pub note: Option<&'a str>,
    pub apply_advances: bool,
    pub tenders: &'a [NewPayrollTender],
    pub idempotency_key: Option<&'a str>,
    pub created_by: Uuid,
}

pub struct CreatedSettlement {
    pub settlement_id: Uuid,
    pub created: bool,
}

fn settlement_idempotency_hash(input: &NewPayrollSettlement<'_>) -> String {
    use sha2::{Digest, Sha256};

    let payload = serde_json::json!({
        "payroll_profile_id": input.payroll_profile_id.to_string(),
        "period_start": input.period_start.to_string(),
        "period_end": input.period_end.to_string(),
        "settlement_date": input.settlement_date.map(|date| date.to_string()),
        "due_date": input.due_date.map(|date| date.to_string()),
        "base_amount": input.base_amount.map(format_money),
        "items": input
            .items
            .iter()
            .map(|item| {
                serde_json::json!({
                    "kind": item.kind.as_str(),
                    "label": item.label.as_str(),
                    "amount": format_money(item.amount),
                })
            })
            .collect::<Vec<_>>(),
        "note": input.note,
        "apply_advances": input.apply_advances,
        "tenders": input
            .tenders
            .iter()
            .map(|tender| {
                serde_json::json!({
                    "payment_method_id": tender.payment_method_id.to_string(),
                    "amount": format_money(tender.amount),
                    "reference_number": tender.reference_number.as_deref(),
                    "note": tender.note.as_deref(),
                })
            })
            .collect::<Vec<_>>(),
    })
    .to_string();
    let digest = Sha256::digest(payload.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

async fn find_settlement_by_key(
    conn: &mut PgConnection,
    key: &str,
) -> Result<Option<(Uuid, Option<String>)>, sqlx::Error> {
    sqlx::query_as::<_, (Uuid, Option<String>)>(
        r#"
        SELECT ps.id, je.idempotency_hash
        FROM payroll_settlements ps
        LEFT JOIN journal_entries je
          ON je.payroll_settlement_id = ps.id
         AND je.entry_type = 'payroll'
        WHERE ps.idempotency_key = $1
        "#,
    )
    .bind(key)
    .fetch_optional(&mut *conn)
    .await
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

fn map_lock_error(err: sqlx::Error) -> RepoError {
    if let sqlx::Error::Database(ref db_err) = err
        && db_err.code().as_deref() == Some("55P03")
    {
        return RepoError::AccountBusy;
    }
    RepoError::Database(err)
}

struct ResolvedTender {
    payment_method_id: Uuid,
    wallet_id: Uuid,
    wallet_account_id: Uuid,
    amount: Decimal,
    reference_number: Option<String>,
    note: Option<String>,
}

async fn resolve_tenders(
    conn: &mut PgConnection,
    tenders: &[NewPayrollTender],
) -> Result<(Vec<ResolvedTender>, bool), RepoError> {
    let mut all_available = true;
    let mut resolved = Vec::with_capacity(tenders.len());
    for tender in tenders {
        let method = crate::payments::repository::find_method(&mut *conn, tender.payment_method_id)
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
            amount: tender.amount,
            reference_number: tender.reference_number.clone(),
            note: tender.note.clone(),
        });
    }
    Ok((resolved, all_available))
}

/// Create one payroll settlement atomically: header + items, payroll accrual,
/// FIFO advance allocations, and optional upfront split tender payment.
pub async fn create_settlement(
    pool: &PgPool,
    input: NewPayrollSettlement<'_>,
) -> Result<CreatedSettlement, RepoError> {
    if let Some(key) = input.idempotency_key {
        let mut conn = pool.acquire().await?;
        if let Some((existing_id, stored_hash)) = find_settlement_by_key(&mut conn, key).await? {
            drop(conn);
            let expected = settlement_idempotency_hash(&input);
            if stored_hash.as_deref() != Some(expected.as_str()) {
                return Err(RepoError::IdempotencyConflict);
            }
            return Ok(CreatedSettlement {
                settlement_id: existing_id,
                created: false,
            });
        }
    }

    match create_settlement_inner(pool, &input).await {
        Ok((settlement_id, created)) => Ok(CreatedSettlement {
            settlement_id,
            created,
        }),
        Err(RepoError::IdempotencyKeyTaken) => {
            let key = input
                .idempotency_key
                .ok_or(RepoError::IdempotencyConflict)?;
            let mut conn = pool.acquire().await?;
            let (existing_id, stored_hash) = find_settlement_by_key(&mut conn, key)
                .await?
                .ok_or(RepoError::IdempotencyConflict)?;
            drop(conn);
            let expected = settlement_idempotency_hash(&input);
            if stored_hash.as_deref() != Some(expected.as_str()) {
                return Err(RepoError::IdempotencyConflict);
            }
            Ok(CreatedSettlement {
                settlement_id: existing_id,
                created: false,
            })
        }
        Err(err) => Err(err),
    }
}

#[derive(Debug, sqlx::FromRow)]
struct SettlementProfileRow {
    id: Uuid,
    ledger_account_id: Uuid,
    base_salary: Decimal,
    is_active: bool,
}

#[derive(Debug, sqlx::FromRow)]
struct AdvanceLineRow {
    source_line_id: Uuid,
    remaining: Decimal,
}

async fn fetch_unallocated_advance_lines(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> Result<Vec<AdvanceLineRow>, sqlx::Error> {
    sqlx::query_as::<_, AdvanceLineRow>(
        r#"
        SELECT jl.id AS source_line_id,
               ((jl.debit + jl.credit) - COALESCE(a.used, 0))::numeric(14,2)
                   AS remaining
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        LEFT JOIN LATERAL (
            SELECT SUM(la.amount) AS used
            FROM ledger_allocations la
            JOIN journal_lines tgt ON tgt.id = la.target_line_id
            WHERE la.source_line_id = jl.id
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = tgt.entry_id
              )
        ) a ON TRUE
        WHERE jl.account_id = $1
          AND jl.line_kind = 'payment'
          AND NOT EXISTS (
              SELECT 1
              FROM journal_entries rev
              WHERE rev.reverses_entry_id = je.id
          )
          AND (jl.debit + jl.credit) - COALESCE(a.used, 0) > 0
        ORDER BY je.posted_at ASC, je.id ASC, jl.line_no ASC
        "#,
    )
    .bind(account_id)
    .fetch_all(&mut *conn)
    .await
}

async fn create_settlement_inner(
    pool: &PgPool,
    input: &NewPayrollSettlement<'_>,
) -> Result<(Uuid, bool), RepoError> {
    let mut tx = pool.begin().await?;

    let profile = sqlx::query_as::<_, SettlementProfileRow>(
        r#"
        SELECT id, ledger_account_id, base_salary, is_active
        FROM payroll_profiles
        WHERE id = $1
        "#,
    )
    .bind(input.payroll_profile_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if !profile.is_active {
        return Err(RepoError::ProfileInactive);
    }

    let settlement_date = match input.settlement_date {
        Some(date) => date,
        None => crate::settings::repository::business_today(&mut *tx).await?,
    };
    if input.due_date.is_some_and(|due| due < settlement_date) {
        return Err(RepoError::DueDateBeforeSettlementDate);
    }

    let base_amount = input.base_amount.unwrap_or(profile.base_salary);
    let mut additions_total = Decimal::ZERO;
    let mut deductions_total = Decimal::ZERO;
    for item in input.items {
        match item.kind {
            PayrollSettlementItemKind::Addition => {
                additions_total = checked_add_amount(additions_total, item.amount)
                    .ok_or(RepoError::SettlementAmountOutOfRange)?;
            }
            PayrollSettlementItemKind::Deduction => {
                deductions_total = checked_add_amount(deductions_total, item.amount)
                    .ok_or(RepoError::SettlementAmountOutOfRange)?;
            }
        }
    }
    let net_total = base_amount
        .checked_add(additions_total)
        .and_then(|value| value.checked_sub(deductions_total))
        .ok_or(RepoError::SettlementAmountOutOfRange)?;
    if net_total <= Decimal::ZERO {
        return Err(RepoError::NetTotalNotPositive);
    }
    if net_total > MAX_AMOUNT || additions_total > MAX_AMOUNT || deductions_total > MAX_AMOUNT {
        return Err(RepoError::SettlementAmountOutOfRange);
    }

    let idempotency_hash = input
        .idempotency_key
        .map(|_| settlement_idempotency_hash(input));

    let (resolved, all_available) = resolve_tenders(&mut tx, input.tenders).await?;
    if !all_available {
        return Err(RepoError::PaymentMethodUnavailable);
    }

    let mut account_ids = Vec::with_capacity(1 + resolved.len());
    account_ids.push(profile.ledger_account_id);
    for tender in &resolved {
        account_ids.push(tender.wallet_account_id);
    }
    account_ids.sort();
    account_ids.dedup();

    sqlx::query("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await?;
    let mut _account_locks = Vec::with_capacity(account_ids.len());
    for account_id in account_ids {
        _account_locks.push(
            ledger::lock_account(&mut tx, account_id)
                .await
                .map_err(map_lock_error)?,
        );
    }

    if let Some(key) = input.idempotency_key
        && let Some((existing_id, stored_hash)) = find_settlement_by_key(&mut tx, key).await?
    {
        if stored_hash.as_deref() != idempotency_hash.as_deref() {
            return Err(RepoError::IdempotencyConflict);
        }
        tx.commit().await?;
        return Ok((existing_id, false));
    }

    let advance_rows = if input.apply_advances {
        fetch_unallocated_advance_lines(&mut tx, profile.ledger_account_id).await?
    } else {
        Vec::new()
    };

    let mut advance_plan = Vec::new();
    let mut remaining_after_advances = net_total;
    for row in advance_rows {
        if remaining_after_advances <= Decimal::ZERO {
            break;
        }
        let applied = row.remaining.min(remaining_after_advances);
        if applied <= Decimal::ZERO {
            continue;
        }
        advance_plan.push((row.source_line_id, applied));
        remaining_after_advances -= applied;
    }

    let mut tender_total = Decimal::ZERO;
    for tender in &resolved {
        tender_total = checked_add_amount(tender_total, tender.amount)
            .ok_or(RepoError::SettlementAmountOutOfRange)?;
    }
    if !resolved.is_empty() && tender_total > remaining_after_advances {
        return Err(RepoError::TendersExceedRemaining);
    }

    let settlement_id = Uuid::now_v7();
    let inserted = sqlx::query!(
        r#"
        INSERT INTO payroll_settlements
            (id, doc_number, payroll_profile_id, period_start, period_end,
             settlement_date, due_date, base_amount, additions_total,
             deductions_total, net_total, note, idempotency_key, created_by)
        VALUES
            ($1, nextval('public.payroll_settlements_doc_number_seq'), $2, $3, $4,
             $5, $6, $7, $8, $9, $10, $11, $12, $13)
        RETURNING doc_number
        "#,
        settlement_id,
        input.payroll_profile_id,
        input.period_start,
        input.period_end,
        settlement_date,
        input.due_date,
        base_amount,
        additions_total,
        deductions_total,
        net_total,
        input.note,
        input.idempotency_key,
        input.created_by,
    )
    .fetch_one(&mut *tx)
    .await;

    let doc_number = match inserted {
        Ok(row) => row.doc_number,
        Err(err) => {
            if violated_constraint(&err) == Some("payroll_settlements_idempotency_key_unique") {
                tx.rollback().await?;
                return Err(RepoError::IdempotencyKeyTaken);
            }
            return Err(RepoError::Database(err));
        }
    };

    for (idx, item) in input.items.iter().enumerate() {
        let position = i32::try_from(idx + 1)
            .map_err(|_| RepoError::InvalidData("too many settlement items".to_string()))?;
        sqlx::query!(
            r#"
            INSERT INTO payroll_settlement_items
                (id, payroll_settlement_id, position, kind, label, amount)
            VALUES ($1, $2, $3, $4, $5, $6)
            "#,
            Uuid::now_v7(),
            settlement_id,
            position,
            item.kind.as_str(),
            item.label.as_str(),
            item.amount,
        )
        .execute(&mut *tx)
        .await?;
    }

    let ledger_note = format!("Payroll settlement PAY-{doc_number:06}");
    let expense_leg = NewJournalLine::debit(
        PAYROLL_EXPENSES_ACCOUNT_ID,
        JournalLineKind::ExpenseLeg,
        net_total,
    );
    let charge_line = NewJournalLine::credit(
        profile.ledger_account_id,
        JournalLineKind::Charge,
        net_total,
    );
    let charge_line_id = charge_line.id;
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::Payroll,
            source: JournalEntrySource::PayrollSettlement(settlement_id),
            reverses_entry_id: None,
            idempotency_scope: input.idempotency_key.map(|_| settlement_id),
            idempotency_key: input.idempotency_key,
            idempotency_hash: idempotency_hash.as_deref(),
            note: Some(&ledger_note),
            created_by: input.created_by,
            lines: vec![expense_leg, charge_line],
        },
    )
    .await?;

    if !advance_plan.is_empty() {
        let allocations: Vec<NewAllocation> = advance_plan
            .into_iter()
            .map(|(source_line_id, amount)| NewAllocation {
                source_line_id,
                target_line_id: charge_line_id,
                amount,
            })
            .collect();
        ledger::insert_allocations(&mut tx, &allocations).await?;
    }

    if !resolved.is_empty() {
        let payment_entry_id = Uuid::now_v7();
        let ledger_note = format!("Payroll settlement PAY-{doc_number:06}");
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
                profile.ledger_account_id,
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
                source: JournalEntrySource::PayrollSettlement(settlement_id),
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
                kind: OperationalPaymentKind::EmployeePayment,
                journal_entry_id: payment_entry_id,
                customer_id: None,
                supplier_id: None,
                sale_id: None,
                purchase_id: None,
                credit_note_id: None,
                purchase_return_id: None,
                expense_id: None,
                payroll_profile_id: Some(profile.id),
                payroll_settlement_id: Some(settlement_id),
                note: None,
                created_by: input.created_by,
                tenders,
            },
        )
        .await
        .map_err(map_operational_payment_error)?;
    }

    tx.commit().await?;
    Ok((settlement_id, true))
}

#[derive(Debug, sqlx::FromRow)]
struct SettlementHeaderRow {
    id: Uuid,
    doc_number: i64,
    payroll_profile_id: Uuid,
    user_id: Uuid,
    username: String,
    display_name: String,
    period_start: NaiveDate,
    period_end: NaiveDate,
    settlement_date: NaiveDate,
    due_date: Option<NaiveDate>,
    base_amount: Decimal,
    additions_total: Decimal,
    deductions_total: Decimal,
    net_total: Decimal,
    paid_total: Decimal,
    outstanding_total: Decimal,
    status: String,
    is_voided: bool,
    voided_at: Option<DateTime<Utc>>,
    void_reason: Option<String>,
    note: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    operator_id: Option<Uuid>,
    operator_display_name: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct SettlementItemRow {
    id: Uuid,
    position: i32,
    kind: String,
    label: String,
    amount: Decimal,
    created_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
struct SettlementAllocationRow {
    id: Uuid,
    source_line_id: Uuid,
    source_journal_entry_id: Uuid,
    payment_id: Option<Uuid>,
    payment_doc_number: Option<i64>,
    amount: Decimal,
    is_reversed: bool,
    reversed_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
struct SettlementPaymentRow {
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

#[derive(Debug, sqlx::FromRow)]
struct SettlementTenderRow {
    payment_id: Uuid,
    id: Uuid,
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

async fn load_settlement_tenders(
    conn: &mut PgConnection,
    payment_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<PayrollSettlementTender>>, RepoError> {
    let mut tenders_by_payment: HashMap<Uuid, Vec<PayrollSettlementTender>> = HashMap::new();
    if payment_ids.is_empty() {
        return Ok(tenders_by_payment);
    }
    let tender_rows = sqlx::query_as::<_, SettlementTenderRow>(
        r#"
        SELECT pt.payment_id,
               pt.id,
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
    .bind(payment_ids)
    .fetch_all(&mut *conn)
    .await?;
    for row in tender_rows {
        tenders_by_payment
            .entry(row.payment_id)
            .or_default()
            .push(PayrollSettlementTender {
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
    Ok(tenders_by_payment)
}

fn build_settlement_payment(
    row: SettlementPaymentRow,
    tenders: Vec<PayrollSettlementTender>,
) -> Result<PayrollSettlementPayment, RepoError> {
    let kind: OperationalPaymentKind =
        row.kind
            .parse()
            .map_err(|err: crate::payments::operational::ParsePaymentEnumError| {
                RepoError::InvalidData(err.to_string())
            })?;
    let direction: PaymentDirection = row.direction.parse().map_err(
        |err: crate::payments::operational::ParsePaymentEnumError| {
            RepoError::InvalidData(err.to_string())
        },
    )?;
    Ok(PayrollSettlementPayment {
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
        tenders,
    })
}

async fn fetch_payment_by_entry_in(
    conn: &mut PgConnection,
    journal_entry_id: Uuid,
) -> Result<Option<PayrollSettlementPayment>, RepoError> {
    let row = sqlx::query_as::<_, SettlementPaymentRow>(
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
               op.id AS operator_id,
               op.display_name AS operator_display_name,
               p.created_at
        FROM payments p
        LEFT JOIN journal_entries rev
          ON rev.reverses_entry_id = p.journal_entry_id
        LEFT JOIN users op ON op.id = p.created_by
        WHERE p.journal_entry_id = $1
        "#,
    )
    .bind(journal_entry_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let tenders = load_settlement_tenders(&mut *conn, &[row.id])
        .await?
        .remove(&row.id)
        .unwrap_or_default();
    Ok(Some(build_settlement_payment(row, tenders)?))
}

async fn fetch_settlement_in(
    conn: &mut PgConnection,
    id: Uuid,
) -> Result<Option<PayrollSettlement>, RepoError> {
    let Some(header) = sqlx::query_as::<_, SettlementHeaderRow>(
        r#"
        SELECT ps.id,
               ps.doc_number,
               ps.payroll_profile_id,
               pp.user_id,
               u.username::text AS username,
               u.display_name,
               ps.period_start,
               ps.period_end,
               ps.settlement_date,
               ps.due_date,
               ps.base_amount,
               ps.additions_total,
               ps.deductions_total,
               ps.net_total,
               b.paid_total,
               b.outstanding_total,
               b.status,
               b.is_voided,
               rev.posted_at AS voided_at,
               rev.note AS void_reason,
               ps.note,
               ps.created_at,
               ps.updated_at,
               op.id AS operator_id,
               op.display_name AS operator_display_name
        FROM payroll_settlements ps
        JOIN payroll_profiles pp ON pp.id = ps.payroll_profile_id
        JOIN users u ON u.id = pp.user_id
        JOIN ledger_payroll_settlement_balances b ON b.settlement_id = ps.id
        LEFT JOIN journal_entries je
          ON je.payroll_settlement_id = ps.id
         AND je.entry_type = 'payroll'
        LEFT JOIN journal_entries rev ON rev.reverses_entry_id = je.id
        LEFT JOIN users op ON op.id = ps.created_by
        WHERE ps.id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };

    let status: PayrollSettlementStatus = header
        .status
        .parse()
        .map_err(|err: String| RepoError::InvalidData(err))?;

    let item_rows = sqlx::query_as::<_, SettlementItemRow>(
        r#"
        SELECT id, position, kind, label, amount, created_at
        FROM payroll_settlement_items
        WHERE payroll_settlement_id = $1
        ORDER BY position ASC
        "#,
    )
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;

    let mut items = Vec::with_capacity(item_rows.len());
    for row in item_rows {
        let kind: PayrollSettlementItemKind = row
            .kind
            .parse()
            .map_err(|err: String| RepoError::InvalidData(err))?;
        items.push(PayrollSettlementItem {
            id: row.id,
            position: row.position,
            kind,
            label: row.label,
            amount: row.amount,
            created_at: row.created_at,
        });
    }

    let charge_line_id = sqlx::query_scalar::<_, Uuid>(
        r#"
        SELECT jl.id
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        WHERE je.payroll_settlement_id = $1
          AND je.entry_type = 'payroll'
          AND jl.line_kind = 'charge'
        LIMIT 1
        "#,
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;

    let allocation_rows = match charge_line_id {
        Some(charge_line_id) => {
            sqlx::query_as::<_, SettlementAllocationRow>(
                r#"
                SELECT a.id,
                       src.id AS source_line_id,
                       src.entry_id AS source_journal_entry_id,
                       pay.id AS payment_id,
                       pay.doc_number AS payment_doc_number,
                       a.amount,
                       (rev.id IS NOT NULL) AS is_reversed,
                       rev.posted_at AS reversed_at,
                       a.created_at
                FROM ledger_allocations a
                JOIN journal_lines src ON src.id = a.source_line_id
                LEFT JOIN payments pay ON pay.journal_entry_id = src.entry_id
                LEFT JOIN journal_entries rev
                  ON rev.reverses_entry_id = src.entry_id
                WHERE a.target_line_id = $1
                ORDER BY a.created_at ASC, a.id ASC
                "#,
            )
            .bind(charge_line_id)
            .fetch_all(&mut *conn)
            .await?
        }
        None => Vec::new(),
    };

    let allocations = allocation_rows
        .into_iter()
        .map(|row| PayrollSettlementAllocation {
            id: row.id,
            source_line_id: row.source_line_id,
            source_journal_entry_id: row.source_journal_entry_id,
            payment_id: row.payment_id,
            payment_doc_number: row.payment_doc_number,
            amount: row.amount,
            is_reversed: row.is_reversed,
            is_active: !row.is_reversed && !header.is_voided,
            reversed_at: row.reversed_at,
            created_at: row.created_at,
        })
        .collect();

    let payment_rows = sqlx::query_as::<_, SettlementPaymentRow>(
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
               op.id AS operator_id,
               op.display_name AS operator_display_name,
               p.created_at
        FROM payments p
        LEFT JOIN journal_entries rev
          ON rev.reverses_entry_id = p.journal_entry_id
        LEFT JOIN users op ON op.id = p.created_by
        WHERE p.payroll_settlement_id = $1
           OR (
               $2::uuid IS NOT NULL
               AND p.journal_entry_id IN (
                   SELECT src.entry_id
                   FROM ledger_allocations a
                   JOIN journal_lines src ON src.id = a.source_line_id
                   WHERE a.target_line_id = $2
               )
           )
        ORDER BY p.created_at ASC, p.id ASC
        "#,
    )
    .bind(id)
    .bind(charge_line_id)
    .fetch_all(&mut *conn)
    .await?;

    let payment_ids: Vec<Uuid> = payment_rows.iter().map(|row| row.id).collect();
    let mut tenders_by_payment = load_settlement_tenders(&mut *conn, &payment_ids).await?;

    let mut payments = Vec::with_capacity(payment_rows.len());
    for row in payment_rows {
        let tenders = tenders_by_payment.remove(&row.id).unwrap_or_default();
        payments.push(build_settlement_payment(row, tenders)?);
    }

    Ok(Some(PayrollSettlement {
        id: header.id,
        doc_number: header.doc_number,
        payroll_profile_id: header.payroll_profile_id,
        user_id: header.user_id,
        username: header.username,
        display_name: header.display_name,
        period_start: header.period_start,
        period_end: header.period_end,
        settlement_date: header.settlement_date,
        due_date: header.due_date,
        base_amount: header.base_amount,
        additions_total: header.additions_total,
        deductions_total: header.deductions_total,
        net_total: header.net_total,
        paid_total: header.paid_total,
        outstanding_total: header.outstanding_total,
        status,
        is_voided: header.is_voided,
        voided_at: header.voided_at,
        void_reason: header.void_reason,
        note: header.note,
        items,
        payments,
        allocations,
        operator: ActorRef::from_optional(header.operator_id, header.operator_display_name),
        created_at: header.created_at,
        updated_at: header.updated_at,
    }))
}

/// Read one payroll settlement detail inside a repeatable-read snapshot.
pub async fn get_settlement(
    pool: &PgPool,
    id: Uuid,
) -> Result<Option<PayrollSettlement>, RepoError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let settlement = fetch_settlement_in(&mut tx, id).await?;
    tx.commit().await?;
    Ok(settlement)
}

pub struct PayrollSettlementFilter {
    pub q_patterns: Option<Vec<String>>,
    pub payroll_profile_id: Option<Uuid>,
    pub status: Option<PayrollSettlementStatus>,
    pub date_from: Option<NaiveDate>,
    pub date_to: Option<NaiveDate>,
    pub overdue_only: bool,
    pub limit: i64,
    pub before_id: Option<Uuid>,
}

#[derive(Debug, sqlx::FromRow)]
struct SettlementListRow {
    id: Uuid,
    doc_number: i64,
    payroll_profile_id: Uuid,
    user_id: Uuid,
    username: String,
    display_name: String,
    period_start: NaiveDate,
    period_end: NaiveDate,
    settlement_date: NaiveDate,
    due_date: Option<NaiveDate>,
    base_amount: Decimal,
    additions_total: Decimal,
    deductions_total: Decimal,
    net_total: Decimal,
    paid_total: Decimal,
    outstanding_total: Decimal,
    is_voided: bool,
    status: String,
    is_overdue: bool,
    note: Option<String>,
    operator_id: Option<Uuid>,
    operator_display_name: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl SettlementListRow {
    fn into_item(self) -> Result<PayrollSettlementListItem, RepoError> {
        let status: PayrollSettlementStatus =
            self.status.parse().map_err(RepoError::InvalidData)?;
        Ok(PayrollSettlementListItem {
            id: self.id,
            doc_number: self.doc_number,
            payroll_profile_id: self.payroll_profile_id,
            user_id: self.user_id,
            username: self.username,
            display_name: self.display_name,
            period_start: self.period_start,
            period_end: self.period_end,
            settlement_date: self.settlement_date,
            due_date: self.due_date,
            base_amount: self.base_amount,
            additions_total: self.additions_total,
            deductions_total: self.deductions_total,
            net_total: self.net_total,
            paid_total: self.paid_total,
            outstanding_total: self.outstanding_total,
            is_voided: self.is_voided,
            status,
            is_overdue: self.is_overdue,
            note: self.note,
            operator: ActorRef::from_optional(self.operator_id, self.operator_display_name),
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

/// List payroll settlements with filters and keyset pagination ordered by
/// `settlement_date DESC, created_at DESC, id DESC`.
pub async fn list_settlements(
    pool: &PgPool,
    filter: &PayrollSettlementFilter,
) -> Result<PayrollSettlementPage, RepoError> {
    let limit = filter.limit.clamp(1, 100);
    let fetch_limit = limit.saturating_add(1);

    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;

    let business_today = crate::settings::repository::business_today(&mut *tx).await?;

    let cursor = match filter.before_id {
        None => None,
        Some(before_id) => {
            let row = sqlx::query_as::<_, (NaiveDate, DateTime<Utc>)>(
                r#"
                SELECT settlement_date, created_at
                FROM payroll_settlements
                WHERE id = $1
                "#,
            )
            .bind(before_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(RepoError::UnknownSettlementCursor)?;
            Some(row)
        }
    };
    let has_cursor = filter.before_id.is_some();
    let (cursor_date, cursor_created_at) = match &cursor {
        Some((date, created_at)) => (Some(*date), Some(*created_at)),
        None => (None, None),
    };

    let q_patterns = filter.q_patterns.as_deref();
    let status = filter.status.map(PayrollSettlementStatus::as_str);

    let rows = sqlx::query_as::<_, SettlementListRow>(
        r#"
        SELECT ps.id,
               ps.doc_number,
               ps.payroll_profile_id,
               pp.user_id,
               u.username::text AS username,
               u.display_name,
               ps.period_start,
               ps.period_end,
               ps.settlement_date,
               ps.due_date,
               ps.base_amount,
               ps.additions_total,
               ps.deductions_total,
               ps.net_total,
               b.paid_total,
               b.outstanding_total,
               b.is_voided,
               b.status,
               (NOT b.is_voided
                    AND b.outstanding_total > 0
                    AND ps.due_date IS NOT NULL
                    AND ps.due_date < $8::date) AS is_overdue,
               ps.note,
               op.id AS operator_id,
               op.display_name AS operator_display_name,
               ps.created_at,
               ps.updated_at
        FROM payroll_settlements ps
        JOIN payroll_profiles pp ON pp.id = ps.payroll_profile_id
        JOIN users u ON u.id = pp.user_id
        JOIN ledger_payroll_settlement_balances b ON b.settlement_id = ps.id
        LEFT JOIN users op ON op.id = ps.created_by
        WHERE (
            $1::text[] IS NULL
            OR public.search_matches(
                $1::text[],
                concat_ws(
                    ' ',
                    'PAY-' || to_char(ps.doc_number, 'FM000000'),
                    'PAY-' || ps.doc_number::text,
                    ps.doc_number::text,
                    u.display_name,
                    u.username::text,
                    ps.note
                )
            )
        )
          AND ($2::uuid IS NULL OR ps.payroll_profile_id = $2)
          AND ($3::text IS NULL OR b.status = $3)
          AND ($4::date IS NULL OR ps.settlement_date >= $4)
          AND ($5::date IS NULL OR ps.settlement_date <= $5)
          AND (
              NOT $6::bool
              OR (NOT b.is_voided
                  AND b.outstanding_total > 0
                  AND ps.due_date IS NOT NULL
                  AND ps.due_date < $8::date)
          )
          AND (
              NOT $7::bool
              OR (ps.settlement_date, ps.created_at, ps.id)
                    < ($9::date, $10::timestamptz, $11::uuid)
          )
        ORDER BY ps.settlement_date DESC, ps.created_at DESC, ps.id DESC
        LIMIT $12
        "#,
    )
    .bind(q_patterns)
    .bind(filter.payroll_profile_id)
    .bind(status)
    .bind(filter.date_from)
    .bind(filter.date_to)
    .bind(filter.overdue_only)
    .bind(has_cursor)
    .bind(business_today)
    .bind(cursor_date)
    .bind(cursor_created_at)
    .bind(filter.before_id)
    .bind(fetch_limit)
    .fetch_all(&mut *tx)
    .await?;

    tx.commit().await?;

    let has_more = rows.len() as i64 > limit;
    let mut rows = rows;
    if has_more {
        rows.truncate(limit as usize);
    }
    let next_before_id = if has_more {
        rows.last().map(|row| row.id)
    } else {
        None
    };
    let items = rows
        .into_iter()
        .map(SettlementListRow::into_item)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(PayrollSettlementPage {
        items,
        has_more,
        next_before_id,
    })
}

pub struct PayrollSettlementUpdate<'a> {
    pub due_date: Option<Option<NaiveDate>>,
    pub note: Option<Option<&'a str>>,
}

/// Update only mutable settlement metadata (`due_date`, `note`), rechecking
/// the voided state atomically under a row lock.
pub async fn update_settlement(
    pool: &PgPool,
    id: Uuid,
    update: PayrollSettlementUpdate<'_>,
) -> Result<PayrollSettlement, RepoError> {
    let mut tx = pool.begin().await?;

    let row = sqlx::query_as::<_, (NaiveDate, bool)>(
        r#"
        SELECT ps.settlement_date, b.is_voided
        FROM payroll_settlements ps
        JOIN ledger_payroll_settlement_balances b ON b.settlement_id = ps.id
        WHERE ps.id = $1
        FOR UPDATE OF ps
        "#,
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::SettlementNotFound)?;

    let (settlement_date, is_voided) = row;
    if is_voided {
        return Err(RepoError::SettlementVoided);
    }
    if let Some(Some(due_date)) = update.due_date
        && due_date < settlement_date
    {
        return Err(RepoError::DueDateBeforeSettlementDate);
    }

    let (replace_due_date, due_date) = match update.due_date {
        Some(value) => (true, value),
        None => (false, None),
    };
    let (replace_note, note) = match update.note {
        Some(value) => (true, value),
        None => (false, None),
    };

    sqlx::query(
        r#"
        UPDATE payroll_settlements
        SET due_date = CASE WHEN $2::bool THEN $3::date ELSE due_date END,
            note = CASE WHEN $4::bool THEN $5::text ELSE note END
        WHERE id = $1
        "#,
    )
    .bind(id)
    .bind(replace_due_date)
    .bind(due_date)
    .bind(replace_note)
    .bind(note)
    .execute(&mut *tx)
    .await?;

    let settlement = fetch_settlement_in(&mut tx, id)
        .await?
        .ok_or(RepoError::SettlementNotFound)?;
    tx.commit().await?;
    Ok(settlement)
}

// --- Profile-level payments (advances / on-account) ---------------------

pub struct NewPayrollProfilePayment<'a> {
    pub payroll_profile_id: Uuid,
    pub tenders: &'a [NewPayrollTender],
    pub apply_to_open_settlements: bool,
    pub note: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
    pub idempotency_hash: Option<&'a str>,
    pub created_by: Uuid,
}

pub struct ProfilePaymentOutcome {
    pub journal_entry_id: Uuid,
    pub replayed: bool,
}

struct TenderPosting {
    lines: Vec<NewJournalLine>,
    payment_lines: Vec<(Uuid, Decimal)>,
    tenders: Vec<NewPaymentTender>,
}

fn build_tender_lines(account_id: Uuid, resolved: &[ResolvedTender]) -> TenderPosting {
    let mut posting = TenderPosting {
        lines: Vec::with_capacity(resolved.len() * 2),
        payment_lines: Vec::with_capacity(resolved.len()),
        tenders: Vec::with_capacity(resolved.len()),
    };
    for tender in resolved {
        let cash_line = NewJournalLine::credit(
            tender.wallet_account_id,
            JournalLineKind::CashLeg,
            tender.amount,
        )
        .with_payment_method(Some(tender.payment_method_id));
        let payment_line =
            NewJournalLine::debit(account_id, JournalLineKind::Payment, tender.amount)
                .with_counterpart(cash_line.id);
        posting.payment_lines.push((payment_line.id, tender.amount));
        posting.tenders.push(NewPaymentTender {
            payment_method_id: tender.payment_method_id,
            wallet_id: tender.wallet_id,
            amount: tender.amount,
            journal_line_id: cash_line.id,
            reference_number: tender.reference_number.clone(),
            note: tender.note.clone(),
        });
        posting.lines.push(cash_line);
        posting.lines.push(payment_line);
    }
    posting
}

#[derive(Debug, sqlx::FromRow)]
struct OpenSettlementChargeRow {
    charge_line_id: Uuid,
    outstanding: Decimal,
}

fn plan_open_settlement_allocations(
    payment_lines: &[(Uuid, Decimal)],
    open_settlements: &[OpenSettlementChargeRow],
) -> Vec<NewAllocation> {
    let mut allocations = Vec::new();
    let mut open_index = 0usize;
    let mut open_remaining: Vec<Decimal> =
        open_settlements.iter().map(|row| row.outstanding).collect();
    for (source_line_id, amount) in payment_lines {
        let mut left = *amount;
        while left > Decimal::ZERO && open_index < open_settlements.len() {
            if open_remaining[open_index] <= Decimal::ZERO {
                open_index += 1;
                continue;
            }
            let take = left.min(open_remaining[open_index]);
            allocations.push(NewAllocation {
                source_line_id: *source_line_id,
                target_line_id: open_settlements[open_index].charge_line_id,
                amount: take,
            });
            open_remaining[open_index] -= take;
            left -= take;
            if open_remaining[open_index] <= Decimal::ZERO {
                open_index += 1;
            }
        }
    }
    allocations
}

/// Record a profile-level `employee_payment` (advance or on-account payment),
/// optionally allocating it FIFO across the profile's open settlements.
pub async fn record_profile_payment(
    pool: &PgPool,
    input: NewPayrollProfilePayment<'_>,
) -> Result<ProfilePaymentOutcome, RepoError> {
    let mut tx = pool.begin().await?;
    let profile = sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT id, ledger_account_id FROM payroll_profiles WHERE id = $1",
    )
    .bind(input.payroll_profile_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    let (resolved, all_available) = resolve_tenders(&mut tx, input.tenders).await?;
    let mut account_ids = vec![profile.1];
    account_ids.extend(resolved.iter().map(|tender| tender.wallet_account_id));
    account_ids.sort();
    account_ids.dedup();
    sqlx::query("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await?;
    let mut _account_locks = Vec::with_capacity(account_ids.len());
    for account_id in account_ids {
        _account_locks.push(
            ledger::lock_account(&mut tx, account_id)
                .await
                .map_err(map_lock_error)?,
        );
    }

    if let Some(key) = input.idempotency_key
        && let Some(existing) =
            ledger::find_idempotent_entry(&mut tx, profile.0, JournalEntryType::Payment, key)
                .await?
    {
        if existing.idempotency_hash.as_deref() != input.idempotency_hash {
            return Err(RepoError::PaymentIdempotencyConflict);
        }
        tx.commit().await?;
        return Ok(ProfilePaymentOutcome {
            journal_entry_id: existing.id,
            replayed: true,
        });
    }
    if !all_available {
        return Err(RepoError::PaymentMethodUnavailable);
    }

    let payment_entry_id = Uuid::now_v7();
    let posting = build_tender_lines(profile.1, &resolved);
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: payment_entry_id,
            entry_type: JournalEntryType::Payment,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: input.idempotency_key.map(|_| profile.0),
            idempotency_key: input.idempotency_key,
            idempotency_hash: input.idempotency_hash,
            note: Some(input.note.unwrap_or("Payroll advance")),
            created_by: input.created_by,
            lines: posting.lines,
        },
    )
    .await
    .map_err(|err| {
        if violated_constraint(&err) == Some("journal_entries_idempotency_uniq") {
            RepoError::PaymentIdempotencyConflict
        } else {
            RepoError::Database(err)
        }
    })?;

    if input.apply_to_open_settlements {
        let open_settlements = sqlx::query_as::<_, OpenSettlementChargeRow>(
            "SELECT charge.charge_line_id, b.outstanding_total AS outstanding
             FROM payroll_settlements ps
             JOIN ledger_payroll_settlement_balances b ON b.settlement_id = ps.id
             JOIN LATERAL (
                 SELECT jl.id AS charge_line_id FROM journal_lines jl
                 JOIN journal_entries je ON je.id = jl.entry_id
                 WHERE je.payroll_settlement_id = ps.id
                   AND je.entry_type = 'payroll' AND jl.line_kind = 'charge'
                 LIMIT 1
             ) charge ON TRUE
             WHERE ps.payroll_profile_id = $1
               AND NOT b.is_voided AND b.outstanding_total > 0
             ORDER BY ps.settlement_date ASC, ps.created_at ASC, ps.id ASC",
        )
        .bind(profile.0)
        .fetch_all(&mut *tx)
        .await?;
        let allocations =
            plan_open_settlement_allocations(&posting.payment_lines, &open_settlements);
        if !allocations.is_empty() {
            ledger::insert_allocations(&mut tx, &allocations).await?;
        }
    }

    insert_operational_payment(
        &mut tx,
        NewOperationalPayment {
            kind: OperationalPaymentKind::EmployeePayment,
            journal_entry_id: payment_entry_id,
            customer_id: None,
            supplier_id: None,
            sale_id: None,
            purchase_id: None,
            credit_note_id: None,
            purchase_return_id: None,
            expense_id: None,
            payroll_profile_id: Some(profile.0),
            payroll_settlement_id: None,
            note: input.note.map(str::to_string),
            created_by: input.created_by,
            tenders: posting.tenders,
        },
    )
    .await
    .map_err(map_operational_payment_error)?;
    tx.commit().await?;
    Ok(ProfilePaymentOutcome {
        journal_entry_id: payment_entry_id,
        replayed: false,
    })
}

#[derive(Debug, sqlx::FromRow)]
struct ProfilePaymentAllocationRow {
    settlement_id: Uuid,
    settlement_doc_number: i64,
    amount: Decimal,
}

/// Read one profile-level payment with its allocations and current profile
/// balances for the API response.
pub async fn get_profile_payment_result(
    pool: &PgPool,
    profile_id: Uuid,
    journal_entry_id: Uuid,
) -> Result<PayrollProfilePaymentResult, RepoError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let profile = fetch_profile_in(&mut tx, profile_id)
        .await?
        .ok_or(RepoError::NotFound)?;
    let payment = fetch_payment_by_entry_in(&mut tx, journal_entry_id)
        .await?
        .ok_or_else(|| {
            RepoError::InvalidData(format!(
                "payroll profile payment entry {journal_entry_id} has no payment row"
            ))
        })?;
    let rows = sqlx::query_as::<_, ProfilePaymentAllocationRow>(
        "SELECT ps.id AS settlement_id, ps.doc_number AS settlement_doc_number, a.amount
         FROM ledger_allocations a
         JOIN journal_lines src ON src.id = a.source_line_id
         JOIN journal_lines tgt ON tgt.id = a.target_line_id
         JOIN journal_entries tgt_je ON tgt_je.id = tgt.entry_id
         JOIN payroll_settlements ps ON ps.id = tgt_je.payroll_settlement_id
         WHERE src.entry_id = $1
           AND NOT EXISTS (
               SELECT 1 FROM journal_entries tgt_rev
               WHERE tgt_rev.reverses_entry_id = tgt.entry_id
           )
         ORDER BY ps.settlement_date ASC, ps.created_at ASC, ps.id ASC,
                  a.created_at ASC, a.id ASC",
    )
    .bind(journal_entry_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    let mut allocations = Vec::with_capacity(rows.len());
    let mut applied_total = Decimal::ZERO;
    for row in rows {
        applied_total = checked_add_amount(applied_total, row.amount)
            .ok_or(RepoError::SettlementAmountOutOfRange)?;
        allocations.push(PayrollProfilePaymentAllocation {
            settlement_id: row.settlement_id,
            settlement_doc_number: row.settlement_doc_number,
            amount: row.amount,
        });
    }
    let unallocated_total = payment.total - applied_total;
    Ok(PayrollProfilePaymentResult {
        profile,
        payment,
        allocations,
        applied_total,
        unallocated_total,
    })
}

// --- Settlement-directed payments ---------------------------------------

pub struct NewPayrollSettlementPayment<'a> {
    pub settlement_id: Uuid,
    pub apply_advances: bool,
    pub tenders: &'a [NewPayrollTender],
    pub note: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
    pub idempotency_hash: Option<&'a str>,
    pub created_by: Uuid,
}

pub struct SettlementPaymentOutcome {
    pub settlement_id: Uuid,
    pub replayed: bool,
    pub created_payment: bool,
}

#[derive(Debug, sqlx::FromRow)]
struct SettlementPayContextRow {
    id: Uuid,
    payroll_profile_id: Uuid,
    ledger_account_id: Uuid,
}

#[derive(Debug, sqlx::FromRow)]
struct SettlementPayRow {
    doc_number: i64,
    is_voided: bool,
    outstanding_total: Decimal,
    charge_line_id: Option<Uuid>,
}

/// Apply available advance credit and/or record split-tender payments against
/// one payroll settlement.
pub async fn record_settlement_payment(
    pool: &PgPool,
    input: NewPayrollSettlementPayment<'_>,
) -> Result<SettlementPaymentOutcome, RepoError> {
    let mut tx = pool.begin().await?;
    let context = sqlx::query_as::<_, SettlementPayContextRow>(
        "SELECT ps.id, ps.payroll_profile_id, pp.ledger_account_id
         FROM payroll_settlements ps
         JOIN payroll_profiles pp ON pp.id = ps.payroll_profile_id
         WHERE ps.id = $1",
    )
    .bind(input.settlement_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::SettlementNotFound)?;

    let (resolved, all_available) = resolve_tenders(&mut tx, input.tenders).await?;
    let mut account_ids = vec![context.ledger_account_id];
    account_ids.extend(resolved.iter().map(|tender| tender.wallet_account_id));
    account_ids.sort();
    account_ids.dedup();
    sqlx::query("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await?;
    let mut _account_locks = Vec::with_capacity(account_ids.len());
    for account_id in account_ids {
        _account_locks.push(
            ledger::lock_account(&mut tx, account_id)
                .await
                .map_err(map_lock_error)?,
        );
    }

    if let Some(key) = input.idempotency_key
        && let Some(existing) =
            ledger::find_idempotent_entry(&mut tx, context.id, JournalEntryType::Payment, key)
                .await?
    {
        if existing.idempotency_hash.as_deref() != input.idempotency_hash {
            return Err(RepoError::PaymentIdempotencyConflict);
        }
        tx.commit().await?;
        return Ok(SettlementPaymentOutcome {
            settlement_id: context.id,
            replayed: true,
            created_payment: false,
        });
    }
    if !all_available {
        return Err(RepoError::PaymentMethodUnavailable);
    }

    let row = sqlx::query_as::<_, SettlementPayRow>(
        "SELECT ps.doc_number, b.is_voided, b.outstanding_total, charge.charge_line_id
         FROM payroll_settlements ps
         JOIN ledger_payroll_settlement_balances b ON b.settlement_id = ps.id
         LEFT JOIN LATERAL (
             SELECT jl.id AS charge_line_id FROM journal_lines jl
             JOIN journal_entries je ON je.id = jl.entry_id
             WHERE je.payroll_settlement_id = ps.id
               AND je.entry_type = 'payroll' AND jl.line_kind = 'charge'
             LIMIT 1
         ) charge ON TRUE
         WHERE ps.id = $1
         FOR UPDATE OF ps",
    )
    .bind(context.id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_lock_error)?
    .ok_or(RepoError::SettlementNotFound)?;
    if row.is_voided {
        return Err(RepoError::SettlementVoidedForPayment);
    }
    if row.outstanding_total <= Decimal::ZERO {
        return Err(RepoError::SettlementAlreadyPaid);
    }
    let charge_line_id = row.charge_line_id.ok_or_else(|| {
        RepoError::InvalidData(format!(
            "payroll settlement {} has no accrual charge line",
            context.id
        ))
    })?;

    let mut remaining = row.outstanding_total;
    let mut advance_plan = Vec::new();
    if input.apply_advances {
        let advance_rows =
            fetch_unallocated_advance_lines(&mut tx, context.ledger_account_id).await?;
        if input.tenders.is_empty() && advance_rows.is_empty() {
            return Err(RepoError::NoAdvanceCredit);
        }
        for advance in advance_rows {
            if remaining <= Decimal::ZERO {
                break;
            }
            let applied = advance.remaining.min(remaining);
            advance_plan.push((advance.source_line_id, applied));
            remaining -= applied;
        }
    }

    let mut tender_total = Decimal::ZERO;
    for tender in &resolved {
        tender_total = checked_add_amount(tender_total, tender.amount)
            .ok_or(RepoError::SettlementAmountOutOfRange)?;
    }
    if !resolved.is_empty() && tender_total > remaining {
        return Err(RepoError::PaymentExceedsRemaining);
    }

    let ledger_note = format!("Payroll settlement PAY-{:06}", row.doc_number);
    let mut payment_entry_id = None;
    let mut payment_allocations = Vec::new();
    let mut tenders = Vec::new();
    if !resolved.is_empty() {
        let entry_id = Uuid::now_v7();
        let posting = build_tender_lines(context.ledger_account_id, &resolved);
        payment_allocations = posting
            .payment_lines
            .iter()
            .map(|(source_line_id, amount)| NewAllocation {
                source_line_id: *source_line_id,
                target_line_id: charge_line_id,
                amount: *amount,
            })
            .collect();
        tenders = posting.tenders;
        ledger::post_entry(
            &mut tx,
            NewJournalEntry {
                id: entry_id,
                entry_type: JournalEntryType::Payment,
                source: JournalEntrySource::PayrollSettlement(context.id),
                reverses_entry_id: None,
                idempotency_scope: input.idempotency_key.map(|_| context.id),
                idempotency_key: input.idempotency_key,
                idempotency_hash: input.idempotency_hash,
                note: Some(&ledger_note),
                created_by: input.created_by,
                lines: posting.lines,
            },
        )
        .await
        .map_err(|err| {
            if violated_constraint(&err) == Some("journal_entries_idempotency_uniq") {
                RepoError::PaymentIdempotencyConflict
            } else {
                RepoError::Database(err)
            }
        })?;
        payment_entry_id = Some(entry_id);
    }

    let mut allocations = Vec::with_capacity(advance_plan.len() + payment_allocations.len());
    for (source_line_id, amount) in advance_plan {
        allocations.push(NewAllocation {
            source_line_id,
            target_line_id: charge_line_id,
            amount,
        });
    }
    allocations.extend(payment_allocations);
    if !allocations.is_empty() {
        ledger::insert_allocations(&mut tx, &allocations).await?;
    }

    if let Some(entry_id) = payment_entry_id {
        insert_operational_payment(
            &mut tx,
            NewOperationalPayment {
                kind: OperationalPaymentKind::EmployeePayment,
                journal_entry_id: entry_id,
                customer_id: None,
                supplier_id: None,
                sale_id: None,
                purchase_id: None,
                credit_note_id: None,
                purchase_return_id: None,
                expense_id: None,
                payroll_profile_id: Some(context.payroll_profile_id),
                payroll_settlement_id: Some(context.id),
                note: input.note.map(str::to_string),
                created_by: input.created_by,
                tenders,
            },
        )
        .await
        .map_err(map_operational_payment_error)?;
    }

    tx.commit().await?;
    Ok(SettlementPaymentOutcome {
        settlement_id: context.id,
        replayed: false,
        created_payment: payment_entry_id.is_some(),
    })
}

// --- Settlement voids ---------------------------------------------------

pub struct SettlementVoidOutcome {
    pub settlement_id: Uuid,
    pub replayed: bool,
}

/// Void a payroll settlement by reversing only its `payroll` accrual entry.
/// Real cash payments are never reversed; reversing the charge line releases
/// their allocations back to available `advance_credit` on `employee_ap`.
pub async fn void_settlement(
    pool: &PgPool,
    settlement_id: Uuid,
    reason: &str,
    idempotency_key: Option<&str>,
    created_by: Uuid,
) -> Result<SettlementVoidOutcome, RepoError> {
    let mut tx = pool.begin().await?;
    let ledger_account_id: Uuid = sqlx::query_scalar(
        "SELECT pp.ledger_account_id FROM payroll_settlements ps
         JOIN payroll_profiles pp ON pp.id = ps.payroll_profile_id
         WHERE ps.id = $1",
    )
    .bind(settlement_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::SettlementNotFound)?;
    sqlx::query("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await?;
    let _account_lock = ledger::lock_account(&mut tx, ledger_account_id)
        .await
        .map_err(map_lock_error)?;

    let (is_voided, accrual_entry_id): (bool, Option<Uuid>) = sqlx::query_as(
        "SELECT b.is_voided,
                (SELECT je.id FROM journal_entries je
                 WHERE je.payroll_settlement_id = ps.id
                   AND je.entry_type = 'payroll' LIMIT 1)
         FROM payroll_settlements ps
         JOIN ledger_payroll_settlement_balances b ON b.settlement_id = ps.id
         WHERE ps.id = $1
         FOR UPDATE OF ps",
    )
    .bind(settlement_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_lock_error)?
    .ok_or(RepoError::SettlementNotFound)?;
    let accrual_entry_id = accrual_entry_id.ok_or_else(|| {
        RepoError::InvalidData(format!(
            "payroll settlement {settlement_id} has no accrual entry"
        ))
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
        return Ok(SettlementVoidOutcome {
            settlement_id,
            replayed: true,
        });
    }
    if is_voided {
        return Err(RepoError::SettlementAlreadyVoided);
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
    .map_err(|err| match err {
        ReversalError::AlreadyReversed(_) => RepoError::SettlementAlreadyVoided,
        ReversalError::IdempotencyConflict => RepoError::VoidIdempotencyConflict,
        ReversalError::Database(sql) => RepoError::Database(sql),
        ReversalError::TargetNotFound(_) | ReversalError::TargetIsReversal(_) => {
            RepoError::InvalidData(err.to_string())
        }
    })?;
    tx.commit().await?;
    Ok(SettlementVoidOutcome {
        settlement_id,
        replayed: false,
    })
}
