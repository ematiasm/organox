//! Expenses data access. SQL lives only here.

use sqlx::PgPool;
use uuid::Uuid;

use super::model::ExpenseCategory;

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("expense category not found")]
    NotFound,

    #[error("the expense category name is already in use")]
    NameTaken,

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

fn is_category_name_violation(err: &sqlx::Error) -> bool {
    matches!(
        err,
        sqlx::Error::Database(db)
            if db.code().as_deref() == Some("23505")
                && db.constraint() == Some("expense_categories_name_lower_unique")
    )
}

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
