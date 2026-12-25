//! Expenses HTTP handlers.

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, patch};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::AppState;
use crate::auth::AuthUser;
use crate::error::AppError;
use crate::expenses::model::ExpenseCategory;
use crate::expenses::service::{self, ExpenseError, UpdateExpenseCategoryInput};
use crate::extract::{AppJson, AppPath, AppQuery};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/expense-categories",
            get(list_expense_categories).post(create_expense_category),
        )
        .route("/expense-categories/{id}", patch(update_expense_category))
}

// --- DTOs ---------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct ExpenseCategoryResponse {
    pub id: Uuid,
    pub name: String,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct ExpenseCategoryListResponse {
    pub items: Vec<ExpenseCategoryResponse>,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateExpenseCategoryRequest {
    pub name: String,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateExpenseCategoryRequest {
    pub name: Option<String>,
    pub is_active: Option<bool>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListExpenseCategoriesQuery {
    /// Include deactivated categories (owner-only). Absent, only active categories are returned.
    #[serde(default)]
    pub include_inactive: bool,
}

// --- Handlers -----------------------------------------------------------

/// List expense categories in deterministic alphabetical order.
#[utoipa::path(
    get,
    operation_id = "expenses_list_categories",
    path = "/api/v1/expense-categories",
    tag = "expenses",
    params(ListExpenseCategoriesQuery),
    responses(
        (status = 200, description = "Expense categories", body = ExpenseCategoryListResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "`include_inactive=true` requires the owner role", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_expense_categories(
    State(state): State<AppState>,
    user: AuthUser,
    AppQuery(query): AppQuery<ListExpenseCategoriesQuery>,
) -> Result<Json<ExpenseCategoryListResponse>, AppError> {
    if query.include_inactive {
        user.require_expense_category_management()?;
    }
    let items = service::list_expense_categories(&state.pool, query.include_inactive).await?;
    Ok(Json(ExpenseCategoryListResponse {
        items: items.into_iter().map(to_response).collect(),
    }))
}

/// Create an expense category (`owner`-only).
#[utoipa::path(
    post,
    operation_id = "expenses_create_category",
    path = "/api/v1/expense-categories",
    tag = "expenses",
    request_body = CreateExpenseCategoryRequest,
    responses(
        (status = 201, description = "Expense category created", body = ExpenseCategoryResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can manage expense categories", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Expense category name already in use", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn create_expense_category(
    State(state): State<AppState>,
    user: AuthUser,
    AppJson(body): AppJson<CreateExpenseCategoryRequest>,
) -> Result<(StatusCode, Json<ExpenseCategoryResponse>), AppError> {
    user.require_expense_category_management()?;
    let category = service::create_expense_category(&state.pool, &body.name).await?;
    Ok((StatusCode::CREATED, Json(to_response(category))))
}

/// Rename and/or deactivate/reactivate an expense category (`owner`-only).
#[utoipa::path(
    patch,
    operation_id = "expenses_update_category",
    path = "/api/v1/expense-categories/{id}",
    tag = "expenses",
    params(("id" = Uuid, Path, description = "Expense category ID")),
    request_body = UpdateExpenseCategoryRequest,
    responses(
        (status = 200, description = "Expense category updated", body = ExpenseCategoryResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can manage expense categories", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Expense category name already in use", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn update_expense_category(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<UpdateExpenseCategoryRequest>,
) -> Result<Json<ExpenseCategoryResponse>, AppError> {
    user.require_expense_category_management()?;
    let category = service::update_expense_category(
        &state.pool,
        id,
        UpdateExpenseCategoryInput {
            name: body.name,
            is_active: body.is_active,
        },
    )
    .await?;
    Ok(Json(to_response(category)))
}

// --- Conversions --------------------------------------------------------

fn to_response(category: ExpenseCategory) -> ExpenseCategoryResponse {
    ExpenseCategoryResponse {
        id: category.id,
        name: category.name,
        is_active: category.is_active,
        created_at: category.created_at,
        updated_at: category.updated_at,
    }
}

// --- Errors -------------------------------------------------------------

impl From<ExpenseError> for AppError {
    fn from(err: ExpenseError) -> Self {
        match err {
            ExpenseError::Validation(v) => AppError::Validation(v.to_string()),
            ExpenseError::CategoryNameTaken => {
                AppError::Conflict("the expense category name is already in use".to_string())
            }
            ExpenseError::NotFound => AppError::NotFound,
            ExpenseError::Internal(repo) => AppError::Internal(repo.to_string()),
        }
    }
}
