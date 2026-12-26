//! Expenses use cases.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use super::model::{Expense, ExpenseCategory, ExpenseDocumentType, ExpenseStatus, ExpensesSummary};
use super::repository::{
    self, CreatedExpense, ExpenseListFilter, ExpenseMetadataUpdate, ExpensePage, NewExpense,
    NewExpenseTender, RepoError,
};
use super::validation::{
    self, MAX_EXPENSE_DESCRIPTION_LEN, MAX_EXPENSE_EXTERNAL_REFERENCE_LEN, MAX_EXPENSE_NOTE_LEN,
    MAX_EXPENSE_PAYEE_NAME_LEN, ValidationError,
};
use crate::payments::operational::{
    PaymentTextError, normalize_reference_number, normalize_tender_note,
};

#[derive(Debug, thiserror::Error)]
pub enum ExpenseError {
    #[error(transparent)]
    Validation(#[from] ValidationError),

    #[error(transparent)]
    InvalidPaymentText(#[from] PaymentTextError),

    #[error("the expense category name is already in use")]
    CategoryNameTaken,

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

    #[error("expense not found")]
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

    #[error("this idempotency key was already used with a different expense payload")]
    IdempotencyConflict,

    #[error("this idempotency key was already used with a different payment payload")]
    PaymentIdempotencyConflict,

    #[error("this idempotency key was already used with a different void reason")]
    VoidIdempotencyConflict,

    #[error("internal expenses error")]
    Internal(#[from] RepoError),
}

fn map_category_repo_error(err: RepoError) -> ExpenseError {
    match err {
        RepoError::NotFound => ExpenseError::NotFound,
        RepoError::NameTaken => ExpenseError::CategoryNameTaken,
        other => ExpenseError::Internal(other),
    }
}

fn map_expense_repo_error(err: RepoError) -> ExpenseError {
    match err {
        RepoError::ExpenseNotFound => ExpenseError::ExpenseNotFound,
        RepoError::CategoryNotFound => ExpenseError::CategoryNotFound,
        RepoError::CategoryInactive => ExpenseError::CategoryInactive,
        RepoError::SupplierNotFound => ExpenseError::SupplierNotFound,
        RepoError::PaymentMethodUnavailable => ExpenseError::PaymentMethodUnavailable,
        RepoError::ExpenseVoided => ExpenseError::ExpenseVoided,
        RepoError::ExpenseVoidedForPayment => ExpenseError::ExpenseVoidedForPayment,
        RepoError::ExpenseAlreadyPaid => ExpenseError::ExpenseAlreadyPaid,
        RepoError::ExpenseAlreadyVoided => ExpenseError::ExpenseAlreadyVoided,
        RepoError::ExpenseHasActivePayments => ExpenseError::ExpenseHasActivePayments,
        RepoError::IdempotencyConflict => ExpenseError::IdempotencyConflict,
        RepoError::PaymentIdempotencyConflict => ExpenseError::PaymentIdempotencyConflict,
        RepoError::VoidIdempotencyConflict => ExpenseError::VoidIdempotencyConflict,
        RepoError::PaymentExceedsOutstanding => {
            ExpenseError::Validation(ValidationError::PaymentExceedsOutstanding)
        }
        RepoError::InvalidPaymentText(text) => ExpenseError::InvalidPaymentText(text),
        RepoError::DueDateBeforeExpenseDate => {
            ExpenseError::Validation(ValidationError::DueDateBeforeExpenseDate)
        }
        RepoError::UnknownCursor => ExpenseError::Validation(ValidationError::UnknownCursor),
        other => ExpenseError::Internal(other),
    }
}

pub async fn list_expense_categories(
    pool: &PgPool,
    include_inactive: bool,
) -> Result<Vec<ExpenseCategory>, ExpenseError> {
    repository::list_expense_categories(pool, include_inactive)
        .await
        .map_err(map_category_repo_error)
}

pub async fn create_expense_category(
    pool: &PgPool,
    raw_name: &str,
) -> Result<ExpenseCategory, ExpenseError> {
    let name = validation::validate_category_name(raw_name)?;
    repository::create_expense_category(pool, &name)
        .await
        .map_err(map_category_repo_error)
}

pub struct UpdateExpenseCategoryInput {
    pub name: Option<String>,
    pub is_active: Option<bool>,
}

pub async fn update_expense_category(
    pool: &PgPool,
    id: Uuid,
    input: UpdateExpenseCategoryInput,
) -> Result<ExpenseCategory, ExpenseError> {
    if input.name.is_none() && input.is_active.is_none() {
        return Err(ValidationError::EmptyUpdate.into());
    }

    let name = input
        .name
        .as_deref()
        .map(validation::validate_category_name)
        .transpose()?;

    repository::update_expense_category(
        pool,
        id,
        repository::ExpenseCategoryUpdate {
            name: name.as_deref(),
            is_active: input.is_active,
        },
    )
    .await
    .map_err(map_category_repo_error)
}

// --- Expenses -----------------------------------------------------------

pub struct ExpenseTenderInput {
    pub payment_method_id: Uuid,
    pub amount: Decimal,
    pub reference_number: Option<String>,
    pub note: Option<String>,
}

pub struct CreateExpenseInput {
    pub category_id: Uuid,
    pub supplier_id: Option<Uuid>,
    pub payee_name: String,
    pub document_type: ExpenseDocumentType,
    pub external_reference: Option<String>,
    pub description: String,
    pub note: Option<String>,
    pub expense_date: NaiveDate,
    pub due_date: Option<NaiveDate>,
    pub total: Decimal,
    pub idempotency_key: Option<String>,
    pub payments: Vec<ExpenseTenderInput>,
}

pub async fn create_expense(
    pool: &PgPool,
    actor_id: Uuid,
    input: CreateExpenseInput,
) -> Result<(Expense, bool), ExpenseError> {
    let payee_name = validation::validate_required_text(
        "payee_name",
        &input.payee_name,
        Some(MAX_EXPENSE_PAYEE_NAME_LEN),
    )?;
    let description = validation::validate_required_text(
        "description",
        &input.description,
        Some(MAX_EXPENSE_DESCRIPTION_LEN),
    )?;
    let external_reference = validation::validate_optional_text(
        "external_reference",
        input.external_reference.as_deref(),
        Some(MAX_EXPENSE_EXTERNAL_REFERENCE_LEN),
    )?;
    let note = validation::validate_optional_text(
        "note",
        input.note.as_deref(),
        Some(MAX_EXPENSE_NOTE_LEN),
    )?;
    validation::validate_total(input.total)?;
    validation::validate_due_date(input.expense_date, input.due_date)?;
    let idempotency_key = validation::validate_idempotency_key(input.idempotency_key.as_deref())?;
    validation::validate_tender_count(input.payments.len())?;

    let mut tenders = Vec::with_capacity(input.payments.len());
    let mut amounts = Vec::with_capacity(input.payments.len());
    for payment in input.payments {
        validation::validate_payment_amount(payment.amount)?;
        let reference_number = normalize_reference_number(payment.reference_number.as_deref())?;
        validation::reject_disallowed_text("reference_number", reference_number.as_deref())?;
        let note = normalize_tender_note(payment.note.as_deref())?;
        validation::reject_disallowed_text("note", note.as_deref())?;
        amounts.push(payment.amount);
        tenders.push(NewExpenseTender {
            payment_method_id: payment.payment_method_id,
            amount: payment.amount,
            reference_number,
            note,
        });
    }
    validation::sum_payment_amounts(input.total, amounts)?;

    let CreatedExpense { expense, created } = repository::create_expense(
        pool,
        NewExpense {
            category_id: input.category_id,
            supplier_id: input.supplier_id,
            payee_name: &payee_name,
            document_type: input.document_type,
            external_reference: external_reference.as_deref(),
            description: &description,
            note: note.as_deref(),
            expense_date: input.expense_date,
            due_date: input.due_date,
            total: input.total,
            idempotency_key: idempotency_key.as_deref(),
            payments: &tenders,
            created_by: actor_id,
        },
    )
    .await
    .map_err(map_expense_repo_error)?;

    Ok((expense, created))
}

pub struct ListExpensesInput {
    pub q: Option<String>,
    pub category_id: Option<Uuid>,
    pub supplier_id: Option<Uuid>,
    pub status: Option<ExpenseStatus>,
    pub overdue: Option<bool>,
    pub date_from: Option<NaiveDate>,
    pub date_to: Option<NaiveDate>,
    pub limit: i64,
    pub before_id: Option<Uuid>,
}

pub async fn list_expenses(
    pool: &PgPool,
    input: ListExpensesInput,
) -> Result<ExpensePage, ExpenseError> {
    validation::validate_date_range(input.date_from, input.date_to)?;
    let q_patterns = input
        .q
        .as_deref()
        .and_then(crate::search::normalize)
        .map(|term| crate::search::patterns(&term));

    repository::list_expenses(
        pool,
        &ExpenseListFilter {
            q_patterns,
            category_id: input.category_id,
            supplier_id: input.supplier_id,
            status: input.status,
            overdue: input.overdue,
            date_from: input.date_from,
            date_to: input.date_to,
            limit: input.limit.clamp(1, 100),
            before_id: input.before_id,
        },
    )
    .await
    .map_err(map_expense_repo_error)
}

pub async fn get_expense(pool: &PgPool, id: Uuid) -> Result<Expense, ExpenseError> {
    repository::get_expense(pool, id)
        .await
        .map_err(map_expense_repo_error)?
        .ok_or(ExpenseError::ExpenseNotFound)
}

pub struct UpdateExpenseMetadataInput {
    pub due_date: Option<Option<NaiveDate>>,
    pub external_reference: Option<Option<String>>,
    pub note: Option<Option<String>>,
}

pub async fn update_expense_metadata(
    pool: &PgPool,
    id: Uuid,
    input: UpdateExpenseMetadataInput,
) -> Result<(), ExpenseError> {
    if input.due_date.is_none() && input.external_reference.is_none() && input.note.is_none() {
        return Err(ValidationError::EmptyPatch.into());
    }

    let external_reference = match input.external_reference {
        None => None,
        Some(raw) => Some(validation::validate_optional_text(
            "external_reference",
            raw.as_deref(),
            Some(MAX_EXPENSE_EXTERNAL_REFERENCE_LEN),
        )?),
    };
    let note = match input.note {
        None => None,
        Some(raw) => Some(validation::validate_optional_text(
            "note",
            raw.as_deref(),
            Some(MAX_EXPENSE_NOTE_LEN),
        )?),
    };

    repository::update_expense_metadata(
        pool,
        id,
        ExpenseMetadataUpdate {
            due_date: input.due_date,
            external_reference: external_reference.as_ref().map(|value| value.as_deref()),
            note: note.as_ref().map(|value| value.as_deref()),
        },
    )
    .await
    .map_err(map_expense_repo_error)
}

pub struct PayExpenseInput {
    pub payments: Vec<ExpenseTenderInput>,
    pub note: Option<String>,
    pub idempotency_key: Option<String>,
}

fn expense_payment_idempotency_hash(tenders: &[NewExpenseTender], note: Option<&str>) -> String {
    use sha2::{Digest, Sha256};

    let payload = serde_json::json!({
        "note": note,
        "tenders": tenders
            .iter()
            .map(|tender| {
                serde_json::json!({
                    "payment_method_id": tender.payment_method_id.to_string(),
                    "amount": crate::money::format_money(tender.amount),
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

pub async fn pay_expense(
    pool: &PgPool,
    actor_id: Uuid,
    expense_id: Uuid,
    input: PayExpenseInput,
) -> Result<(Expense, bool), ExpenseError> {
    if input.payments.is_empty() {
        return Err(ValidationError::PaymentsRequired.into());
    }
    validation::validate_tender_count(input.payments.len())?;

    let mut tenders = Vec::with_capacity(input.payments.len());
    for payment in input.payments {
        validation::validate_payment_amount(payment.amount)?;
        let reference_number = normalize_reference_number(payment.reference_number.as_deref())?;
        validation::reject_disallowed_text("reference_number", reference_number.as_deref())?;
        let note = normalize_tender_note(payment.note.as_deref())?;
        validation::reject_disallowed_text("note", note.as_deref())?;
        tenders.push(NewExpenseTender {
            payment_method_id: payment.payment_method_id,
            amount: payment.amount,
            reference_number,
            note,
        });
    }

    let note = validation::validate_optional_text(
        "note",
        input.note.as_deref(),
        Some(MAX_EXPENSE_NOTE_LEN),
    )?;
    let idempotency_key = validation::validate_idempotency_key(input.idempotency_key.as_deref())?;
    let idempotency_hash = idempotency_key
        .as_deref()
        .map(|_| expense_payment_idempotency_hash(&tenders, note.as_deref()));

    let outcome = repository::pay_expense(
        pool,
        expense_id,
        repository::NewExpensePayment {
            tenders: &tenders,
            note: note.as_deref(),
            idempotency_key: idempotency_key.as_deref(),
            idempotency_hash: idempotency_hash.as_deref(),
            created_by: actor_id,
        },
    )
    .await
    .map_err(map_expense_repo_error)?;

    let expense = get_expense(pool, outcome.expense_id).await?;
    Ok((expense, !outcome.replayed))
}

pub struct VoidExpenseInput {
    pub reason: String,
    pub idempotency_key: Option<String>,
}

pub async fn void_expense(
    pool: &PgPool,
    actor_id: Uuid,
    expense_id: Uuid,
    input: VoidExpenseInput,
) -> Result<Expense, ExpenseError> {
    let reason =
        validation::validate_required_text("reason", &input.reason, Some(MAX_EXPENSE_NOTE_LEN))?;
    let idempotency_key = validation::validate_idempotency_key(input.idempotency_key.as_deref())?;

    let outcome = repository::void_expense(
        pool,
        expense_id,
        &reason,
        idempotency_key.as_deref(),
        actor_id,
    )
    .await
    .map_err(map_expense_repo_error)?;
    get_expense(pool, outcome.expense_id).await
}

pub async fn get_expenses_summary(
    pool: &PgPool,
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
) -> Result<ExpensesSummary, ExpenseError> {
    validation::validate_date_range(date_from, date_to)?;
    repository::get_expenses_summary(pool, date_from, date_to)
        .await
        .map_err(map_expense_repo_error)
}
