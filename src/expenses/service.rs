//! Expenses use cases.

use sqlx::PgPool;
use uuid::Uuid;

use super::model::ExpenseCategory;
use super::repository::{self, ExpenseCategoryUpdate, RepoError};
use super::validation::{self, ValidationError};

#[derive(Debug, thiserror::Error)]
pub enum ExpenseError {
    #[error(transparent)]
    Validation(#[from] ValidationError),

    #[error("the expense category name is already in use")]
    CategoryNameTaken,

    #[error("expense category not found")]
    NotFound,

    #[error("internal expenses error")]
    Internal(#[from] RepoError),
}

fn map_repo_error(err: RepoError) -> ExpenseError {
    match err {
        RepoError::NotFound => ExpenseError::NotFound,
        RepoError::NameTaken => ExpenseError::CategoryNameTaken,
        RepoError::Database(_) => ExpenseError::Internal(err),
    }
}

pub async fn list_expense_categories(
    pool: &PgPool,
    include_inactive: bool,
) -> Result<Vec<ExpenseCategory>, ExpenseError> {
    repository::list_expense_categories(pool, include_inactive)
        .await
        .map_err(map_repo_error)
}

pub async fn create_expense_category(
    pool: &PgPool,
    raw_name: &str,
) -> Result<ExpenseCategory, ExpenseError> {
    let name = validation::validate_category_name(raw_name)?;
    repository::create_expense_category(pool, &name)
        .await
        .map_err(map_repo_error)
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
        ExpenseCategoryUpdate {
            name: name.as_deref(),
            is_active: input.is_active,
        },
    )
    .await
    .map_err(map_repo_error)
}
