//! Expenses use cases.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use super::model::{Expense, ExpenseCategory, ExpenseDocumentType};
use super::repository::{self, CreatedExpense, NewExpense, NewExpenseTender, RepoError};
use super::validation::{
    self, MAX_EXPENSE_EXTERNAL_REFERENCE_LEN, MAX_EXPENSE_NOTE_LEN, ValidationError,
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

    #[error("expense category not found")]
    CategoryNotFound,

    #[error("the expense category is inactive")]
    CategoryInactive,

    #[error("supplier not found")]
    SupplierNotFound,

    #[error("the payment method is unknown or inactive")]
    PaymentMethodUnavailable,

    #[error("expense not found")]
    ExpenseNotFound,

    #[error("this idempotency key was already used with a different expense payload")]
    IdempotencyConflict,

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
        RepoError::IdempotencyConflict => ExpenseError::IdempotencyConflict,
        RepoError::InvalidPaymentText(text) => ExpenseError::InvalidPaymentText(text),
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
    let payee_name = validation::validate_required_text("payee_name", &input.payee_name, None)?;
    let description = validation::validate_required_text("description", &input.description, None)?;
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

pub async fn get_expense(pool: &PgPool, id: Uuid) -> Result<Expense, ExpenseError> {
    repository::get_expense(pool, id)
        .await
        .map_err(map_expense_repo_error)?
        .ok_or(ExpenseError::ExpenseNotFound)
}
