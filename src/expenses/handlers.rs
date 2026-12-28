//! Expenses HTTP handlers.

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::AppState;
use crate::auth::AuthUser;
use crate::error::AppError;
use crate::expenses::model::{
    Expense, ExpenseCategory, ExpenseCategorySummary, ExpenseDocumentType, ExpensePayment,
    ExpensePaymentTender, ExpenseStatus, ExpensesSummary, MerchandisePurchasesSummary,
    OperatingExpensesSummary, PayrollOutflowsSummary,
};
use crate::expenses::service::{
    self, CreateExpenseInput, ExpenseError, ExpenseTenderInput, ListExpensesInput, PayExpenseInput,
    UpdateExpenseMetadataInput, VoidExpenseInput,
};
use crate::extract::{AppJson, AppPath, AppQuery};
use crate::money::format_money;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/expense-categories",
            get(list_expense_categories).post(create_expense_category),
        )
        .route("/expense-categories/{id}", patch(update_expense_category))
        .route("/expenses", get(list_expenses).post(create_expense))
        .route("/expenses/summary", get(get_expenses_summary))
        .route("/expenses/{id}", get(get_expense).patch(update_expense))
        .route("/expenses/{id}/pdf", get(get_expense_pdf))
        .route("/expenses/{id}/payments", post(pay_expense))
        .route("/expenses/{id}/void", post(void_expense))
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

#[derive(Deserialize, ToSchema)]
pub struct ExpenseTenderRequest {
    pub payment_method_id: Uuid,
    #[schema(value_type = String, example = "40.00")]
    pub amount: Decimal,
    /// Optional external payment reference (transfer ID, check number, receipt).
    /// Trimmed; blank strings normalize to `null`; max 120 characters.
    #[serde(default)]
    pub reference_number: Option<String>,
    /// Optional tender-level note. Trimmed; blank strings normalize to `null`;
    /// max 500 characters.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateExpenseRequest {
    pub category_id: Uuid,
    /// Informational supplier link: it never touches `supplier_ap`.
    #[serde(default)]
    pub supplier_id: Option<Uuid>,
    pub payee_name: String,
    pub document_type: ExpenseDocumentType,
    #[serde(default)]
    pub external_reference: Option<String>,
    pub description: String,
    #[serde(default)]
    pub note: Option<String>,
    pub expense_date: NaiveDate,
    #[serde(default)]
    pub due_date: Option<NaiveDate>,
    #[schema(value_type = String, example = "150.00")]
    pub total: Decimal,
    /// Optional idempotency key. Trimmed; blank strings or a key longer than
    /// 100 characters are rejected with 422. Repeating the same key with an
    /// identical normalized payload replays the existing expense with 200;
    /// a different payload returns 409.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Upfront wallet tenders; their sum must be `<= total`. Empty means the
    /// whole expense stays payable later.
    #[serde(default)]
    pub payments: Vec<ExpenseTenderRequest>,
}

#[derive(Deserialize, ToSchema)]
pub struct PayExpenseRequest {
    /// Wallet tenders for this payment; at least one and at most 20. Their sum
    /// must be `<=` the expense's remaining balance.
    pub payments: Vec<ExpenseTenderRequest>,
    /// Optional payment header note. Trimmed; blank strings normalize to
    /// `null`; max 500 characters.
    #[serde(default)]
    pub note: Option<String>,
    /// Optional idempotency key. Trimmed; blank strings or a key longer than
    /// 100 characters are rejected with 422. Repeating the same key with an
    /// identical normalized payload replays the recorded payment with 200; a
    /// different payload returns 409.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct VoidExpenseRequest {
    /// Why this expense is being voided. Required, non-blank after trimming,
    /// at most 500 characters.
    #[schema(min_length = 1, max_length = 500)]
    pub reason: String,
    /// Optional retry key (trimmed, 1..=100 characters). Re-sending the same
    /// key with the same reason returns `200 OK` with the voided expense.
    #[serde(default)]
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateExpenseRequest {
    /// Tri-state due date: omitted leaves it unchanged, explicit `null` clears
    /// it, a date sets it (must be `>= expense_date`).
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<NaiveDate>)]
    pub due_date: Option<Option<NaiveDate>>,
    /// Tri-state external reference: omitted leaves it unchanged, explicit
    /// `null` or blank clears it, text is trimmed and stored.
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>)]
    pub external_reference: Option<Option<String>>,
    /// Tri-state note: omitted leaves it unchanged, explicit `null` or blank
    /// clears it, text is trimmed and stored.
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>)]
    pub note: Option<Option<String>>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ExpensesSummaryQuery {
    /// First business date included (inclusive, `YYYY-MM-DD`). Omitted leaves
    /// the lower bound open.
    pub date_from: Option<NaiveDate>,
    /// Last business date included (inclusive, `YYYY-MM-DD`). Omitted leaves
    /// the upper bound open.
    pub date_to: Option<NaiveDate>,
}

#[derive(Serialize, ToSchema)]
pub struct OperatingExpensesSummaryResponse {
    pub expense_count: i64,
    #[schema(value_type = String, example = "1500.50")]
    pub accrued_total: String,
    #[schema(value_type = String, example = "800.00")]
    pub paid_total: String,
    #[schema(value_type = String, example = "700.50")]
    pub pending_total: String,
    #[schema(value_type = String, example = "200.00")]
    pub overdue_total: String,
    pub overdue_count: i64,
}

#[derive(Serialize, ToSchema)]
pub struct ExpenseCategorySummaryResponse {
    pub category_id: Uuid,
    pub category_name: String,
    pub category_is_active: bool,
    pub expense_count: i64,
    #[schema(value_type = String, example = "500.00")]
    pub accrued_total: String,
    #[schema(value_type = String, example = "300.00")]
    pub paid_total: String,
    #[schema(value_type = String, example = "200.00")]
    pub pending_total: String,
    #[schema(value_type = String, example = "100.00")]
    pub overdue_total: String,
    pub overdue_count: i64,
}

/// Completed merchandise purchases and non-reversed purchase returns.
///
/// Returns are attributed to their parent completed purchase's
/// `purchase_date`: a return issued later still lands in the period where its
/// purchase was made. Draft purchases and reversed returns are excluded, so
/// multiple active returns on one purchase subtract from `net_total` without
/// inflating `gross_total` or `purchase_count`.
#[derive(Serialize, ToSchema)]
pub struct MerchandisePurchasesSummaryResponse {
    pub purchase_count: i64,
    #[schema(value_type = String, example = "2000.00")]
    pub gross_total: String,
    #[schema(value_type = String, example = "250.00")]
    pub returns_total: String,
    #[schema(value_type = String, example = "1750.00")]
    pub net_total: String,
}

/// Non-voided payroll settlements in the window plus current unallocated
/// advance credit across all employee accounts.
#[derive(Serialize, ToSchema)]
pub struct PayrollOutflowsSummaryResponse {
    pub settlement_count: i64,
    #[schema(value_type = String, example = "1500.00")]
    pub accrued_total: String,
    #[schema(value_type = String, example = "800.00")]
    pub paid_total: String,
    #[schema(value_type = String, example = "700.00")]
    pub pending_total: String,
    #[schema(value_type = String, example = "200.00")]
    pub overdue_total: String,
    pub overdue_count: i64,
    #[schema(value_type = String, example = "100.00")]
    pub unallocated_advances_total: String,
}

#[derive(Serialize, ToSchema)]
pub struct ConsolidatedOutflowsSummaryResponse {
    #[schema(value_type = String, example = "1500.50")]
    pub operating_expenses_total: String,
    #[schema(value_type = String, example = "1750.00")]
    pub merchandise_purchases_net_total: String,
    #[schema(value_type = String, example = "1500.00")]
    pub payroll_total: String,
    #[schema(value_type = String, example = "4750.50")]
    pub total_outflows: String,
}

#[derive(Serialize, ToSchema)]
pub struct ExpensesSummaryResponse {
    /// Inclusive lower business-date bound, or `null` when open.
    pub date_from: Option<NaiveDate>,
    /// Inclusive upper business-date bound, or `null` when open.
    pub date_to: Option<NaiveDate>,
    pub operating_expenses: OperatingExpensesSummaryResponse,
    pub by_category: Vec<ExpenseCategorySummaryResponse>,
    pub merchandise_purchases: MerchandisePurchasesSummaryResponse,
    pub payroll: PayrollOutflowsSummaryResponse,
    pub consolidated: ConsolidatedOutflowsSummaryResponse,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListExpensesQuery {
    /// Case-insensitive, word-order-insensitive, accent-insensitive search
    /// across `EXP-XXXXXX`, payee name, description, external reference, note,
    /// category name, and supplier name.
    pub q: Option<String>,
    pub category_id: Option<Uuid>,
    pub supplier_id: Option<Uuid>,
    pub status: Option<ExpenseStatus>,
    /// `true` keeps expenses due before today and still pending/partial;
    /// `false` keeps everything else.
    pub overdue: Option<bool>,
    pub date_from: Option<NaiveDate>,
    pub date_to: Option<NaiveDate>,
    /// Page size (default 50, clamped to 1..=100).
    pub limit: Option<i64>,
    /// Last expense id seen on the previous page (keyset cursor ordered by
    /// `expense_date DESC, id DESC`).
    pub before_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
pub struct ExpensePaymentTenderResponse {
    pub id: Uuid,
    pub line_no: i16,
    pub payment_method_id: Uuid,
    pub payment_method_name: String,
    pub wallet_id: Uuid,
    pub wallet_name: String,
    #[schema(value_type = String, example = "40.00")]
    pub amount: String,
    pub reference_number: Option<String>,
    pub note: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct ExpensePaymentResponse {
    pub id: Uuid,
    pub doc_number: i64,
    pub kind: crate::payments::operational::OperationalPaymentKind,
    pub direction: crate::payments::operational::PaymentDirection,
    #[schema(value_type = String, example = "100.00")]
    pub total: String,
    pub journal_entry_id: Uuid,
    pub note: Option<String>,
    pub is_reversed: bool,
    pub reversal_entry_id: Option<Uuid>,
    pub reversed_at: Option<DateTime<Utc>>,
    pub reversal_reason: Option<String>,
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
    pub tenders: Vec<ExpensePaymentTenderResponse>,
}

#[derive(Serialize, ToSchema)]
pub struct ExpenseListItemResponse {
    pub id: Uuid,
    pub doc_number: i64,
    pub category_id: Uuid,
    pub category_name: String,
    pub supplier_id: Option<Uuid>,
    pub supplier_name: Option<String>,
    pub payee_name: String,
    pub document_type: ExpenseDocumentType,
    pub external_reference: Option<String>,
    pub description: String,
    pub note: Option<String>,
    pub expense_date: NaiveDate,
    pub due_date: Option<NaiveDate>,
    #[schema(value_type = String, example = "150.00")]
    pub total: String,
    #[schema(value_type = String, example = "40.00")]
    pub paid_total: String,
    #[schema(value_type = String, example = "110.00")]
    pub outstanding_total: String,
    pub is_voided: bool,
    pub status: ExpenseStatus,
    pub is_overdue: bool,
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct ExpenseListResponse {
    pub items: Vec<ExpenseListItemResponse>,
    pub has_more: bool,
    pub next_before_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
pub struct ExpenseResponse {
    pub id: Uuid,
    pub doc_number: i64,
    pub category_id: Uuid,
    pub category_name: String,
    pub supplier_id: Option<Uuid>,
    pub supplier_name: Option<String>,
    pub payee_name: String,
    pub document_type: ExpenseDocumentType,
    pub external_reference: Option<String>,
    pub description: String,
    pub note: Option<String>,
    pub expense_date: NaiveDate,
    pub due_date: Option<NaiveDate>,
    #[schema(value_type = String, example = "150.00")]
    pub total: String,
    #[schema(value_type = String, example = "40.00")]
    pub paid_total: String,
    #[schema(value_type = String, example = "110.00")]
    pub outstanding_total: String,
    pub is_voided: bool,
    pub status: ExpenseStatus,
    pub is_overdue: bool,
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub payments: Vec<ExpensePaymentResponse>,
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
        items: items.into_iter().map(to_category_response).collect(),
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
    Ok((StatusCode::CREATED, Json(to_category_response(category))))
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
        service::UpdateExpenseCategoryInput {
            name: body.name,
            is_active: body.is_active,
        },
    )
    .await?;
    Ok(Json(to_category_response(category)))
}

/// Create an expense document, optionally with upfront wallet tenders.
#[utoipa::path(
    post,
    operation_id = "expenses_create_expense",
    path = "/api/v1/expenses",
    tag = "expenses",
    request_body = CreateExpenseRequest,
    responses(
        (status = 200, description = "Idempotent replay of the existing expense", body = ExpenseResponse),
        (status = 201, description = "Expense created", body = ExpenseResponse),
        (status = 400, description = "Tender reference_number or note exceeds max length", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Supplier not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Idempotency key already used with a different payload", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input, inactive category, inactive payment method, or payments exceeding total", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn create_expense(
    State(state): State<AppState>,
    user: AuthUser,
    AppJson(body): AppJson<CreateExpenseRequest>,
) -> Result<(StatusCode, Json<ExpenseResponse>), AppError> {
    let payments = body
        .payments
        .into_iter()
        .map(|payment| ExpenseTenderInput {
            payment_method_id: payment.payment_method_id,
            amount: payment.amount,
            reference_number: payment.reference_number,
            note: payment.note,
        })
        .collect();

    let (expense, created) = service::create_expense(
        &state.pool,
        user.id(),
        CreateExpenseInput {
            category_id: body.category_id,
            supplier_id: body.supplier_id,
            payee_name: body.payee_name,
            document_type: body.document_type,
            external_reference: body.external_reference,
            description: body.description,
            note: body.note,
            expense_date: body.expense_date,
            due_date: body.due_date,
            total: body.total,
            idempotency_key: body.idempotency_key,
            payments,
        },
    )
    .await?;

    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(to_expense_response(expense))))
}

/// List expenses with filters and keyset pagination.
#[utoipa::path(
    get,
    operation_id = "expenses_list_expenses",
    path = "/api/v1/expenses",
    tag = "expenses",
    params(ListExpensesQuery),
    responses(
        (status = 200, description = "Expense page", body = ExpenseListResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid date range or unknown before_id cursor", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_expenses(
    State(state): State<AppState>,
    _user: AuthUser,
    AppQuery(query): AppQuery<ListExpensesQuery>,
) -> Result<Json<ExpenseListResponse>, AppError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let page = service::list_expenses(
        &state.pool,
        ListExpensesInput {
            q: query.q,
            category_id: query.category_id,
            supplier_id: query.supplier_id,
            status: query.status,
            overdue: query.overdue,
            date_from: query.date_from,
            date_to: query.date_to,
            limit,
            before_id: query.before_id,
        },
    )
    .await?;

    Ok(Json(ExpenseListResponse {
        items: page.items.into_iter().map(to_list_item).collect(),
        has_more: page.has_more,
        next_before_id: page.next_before_id,
    }))
}

/// Read one expense with its balances and operational payments.
#[utoipa::path(
    get,
    operation_id = "expenses_get_expense",
    path = "/api/v1/expenses/{id}",
    tag = "expenses",
    params(("id" = Uuid, Path, description = "Expense ID")),
    responses(
        (status = 200, description = "Expense detail", body = ExpenseResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Expense not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_expense(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<ExpenseResponse>, AppError> {
    let expense = service::get_expense(&state.pool, id).await?;
    Ok(Json(to_expense_response(expense)))
}

/// Render one expense as an A4 PDF document.
///
/// Expenses have no draft state — `ExpenseStatus` is `pending`, `partial`,
/// `paid`, or `voided` — so every expense can be printed; voided expenses
/// render with the localized void watermark. Only the `a4` format is
/// supported; `ticket80` is rejected with `400`.
#[utoipa::path(
    get,
    operation_id = "expenses_get_expense_pdf",
    path = "/api/v1/expenses/{id}/pdf",
    tag = "expenses",
    params(
        ("id" = Uuid, Path, description = "Expense ID"),
        crate::pdf::PdfQuery,
    ),
    responses(
        (status = 200, description = "Expense PDF", content_type = "application/pdf"),
        (status = 400, description = "Unsupported format or invalid query parameter", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Expense not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_expense_pdf(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<crate::pdf::PdfQuery>,
) -> Result<axum::response::Response, AppError> {
    let expense = service::get_expense(&state.pool, id).await?;
    if query.format() != crate::pdf::PdfFormat::A4 {
        return Err(AppError::BadRequest(
            "the ticket80 format is not supported for expenses; use format=a4".to_string(),
        ));
    }

    let context = crate::pdf::resolve_pdf_context(&state.pool, query.lang).await?;
    let bytes = crate::pdf::expenses::render_expense_pdf(&expense, &context, Utc::now())
        .await
        .map_err(|err| {
            tracing::error!(error = %err, expense_id = %id, "failed to render expense PDF");
            AppError::Internal("failed to render expense PDF".to_string())
        })?;

    let filename = crate::pdf::format_doc_number(
        crate::pdf::DocNumberKind::Expense,
        expense.doc_number,
        context.locale,
    );
    Ok(crate::pdf::pdf_response(
        bytes,
        &filename,
        query.disposition(),
    ))
}

/// Update only the mutable metadata of an expense (`due_date`, `external_reference`, `note`).
#[utoipa::path(
    patch,
    operation_id = "expenses_update_expense",
    path = "/api/v1/expenses/{id}",
    tag = "expenses",
    params(("id" = Uuid, Path, description = "Expense ID")),
    request_body = UpdateExpenseRequest,
    responses(
        (status = 204, description = "Expense metadata updated"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Expense not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Expense is voided", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Empty patch, invalid text, or due_date before expense_date", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn update_expense(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<UpdateExpenseRequest>,
) -> Result<StatusCode, AppError> {
    service::update_expense_metadata(
        &state.pool,
        id,
        UpdateExpenseMetadataInput {
            due_date: body.due_date,
            external_reference: body.external_reference,
            note: body.note,
        },
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Record a payment (partial or full) against a pending or partial expense.
#[utoipa::path(
    post,
    operation_id = "expenses_pay_expense",
    path = "/api/v1/expenses/{id}/payments",
    tag = "expenses",
    params(("id" = Uuid, Path, description = "Expense ID")),
    request_body = PayExpenseRequest,
    responses(
        (status = 200, description = "Idempotent replay of the recorded payment", body = ExpenseResponse),
        (status = 201, description = "Payment recorded", body = ExpenseResponse),
        (status = 400, description = "Tender reference_number or note exceeds max length", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Expense not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Expense is voided, already fully paid, or idempotency key conflict", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input, inactive payment method, or payment exceeding the remaining balance", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn pay_expense(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<PayExpenseRequest>,
) -> Result<(StatusCode, Json<ExpenseResponse>), AppError> {
    let payments = body
        .payments
        .into_iter()
        .map(|payment| ExpenseTenderInput {
            payment_method_id: payment.payment_method_id,
            amount: payment.amount,
            reference_number: payment.reference_number,
            note: payment.note,
        })
        .collect();

    let (expense, created) = service::pay_expense(
        &state.pool,
        user.id(),
        id,
        PayExpenseInput {
            payments,
            note: body.note,
            idempotency_key: body.idempotency_key,
        },
    )
    .await?;

    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(to_expense_response(expense))))
}

/// Void an expense by posting a contra-entry against its accrual (`owner`-only).
#[utoipa::path(
    post,
    operation_id = "expenses_void_expense",
    path = "/api/v1/expenses/{id}/void",
    tag = "expenses",
    params(("id" = Uuid, Path, description = "Expense ID")),
    request_body = VoidExpenseRequest,
    responses(
        (status = 200, description = "Expense voided (or idempotent replay)", body = ExpenseResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can void expenses", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Expense not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Expense already voided, has active payments, or idempotency conflict", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Blank, oversized, or disallowed reason or invalid idempotency key", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn void_expense(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<VoidExpenseRequest>,
) -> Result<Json<ExpenseResponse>, AppError> {
    user.require_expense_void()?;
    let expense = service::void_expense(
        &state.pool,
        user.id(),
        id,
        VoidExpenseInput {
            reason: body.reason,
            idempotency_key: body.idempotency_key,
        },
    )
    .await?;
    Ok(Json(to_expense_response(expense)))
}

/// Consolidated Outflows Summary (`owner`-only): operating expenses grouped
/// by category (voided expenses excluded), completed merchandise purchases
/// net of non-reversed purchase returns, and non-voided payroll settlements in
/// the window plus current unallocated payroll advance credit. Returns are
/// attributed to the parent completed purchase's `purchase_date`, and draft
/// purchases / reversed returns are excluded.
#[utoipa::path(
    get,
    operation_id = "expenses_get_summary",
    path = "/api/v1/expenses/summary",
    tag = "expenses",
    params(ExpensesSummaryQuery),
    responses(
        (status = 200, description = "Consolidated outflows summary", body = ExpensesSummaryResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can view the consolidated outflows summary", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid date range (date_from after date_to)", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_expenses_summary(
    State(state): State<AppState>,
    user: AuthUser,
    AppQuery(query): AppQuery<ExpensesSummaryQuery>,
) -> Result<Json<ExpensesSummaryResponse>, AppError> {
    user.require_expenses_summary_access()?;
    let summary =
        service::get_expenses_summary(&state.pool, query.date_from, query.date_to).await?;
    Ok(Json(to_summary_response(
        summary,
        query.date_from,
        query.date_to,
    )))
}

// --- Conversions --------------------------------------------------------

fn to_category_response(category: ExpenseCategory) -> ExpenseCategoryResponse {
    ExpenseCategoryResponse {
        id: category.id,
        name: category.name,
        is_active: category.is_active,
        created_at: category.created_at,
        updated_at: category.updated_at,
    }
}

fn to_payment_tender_response(tender: ExpensePaymentTender) -> ExpensePaymentTenderResponse {
    ExpensePaymentTenderResponse {
        id: tender.id,
        line_no: tender.line_no,
        payment_method_id: tender.payment_method_id,
        payment_method_name: tender.payment_method_name,
        wallet_id: tender.wallet_id,
        wallet_name: tender.wallet_name,
        amount: format_money(tender.amount),
        reference_number: tender.reference_number,
        note: tender.note,
        created_at: tender.created_at,
    }
}

fn to_payment_response(payment: ExpensePayment) -> ExpensePaymentResponse {
    ExpensePaymentResponse {
        id: payment.id,
        doc_number: payment.doc_number,
        kind: payment.kind,
        direction: payment.direction,
        total: format_money(payment.total),
        journal_entry_id: payment.journal_entry_id,
        note: payment.note,
        is_reversed: payment.is_reversed,
        reversal_entry_id: payment.reversal_entry_id,
        reversed_at: payment.reversed_at,
        reversal_reason: payment.reversal_reason,
        operator: payment.operator,
        created_at: payment.created_at,
        tenders: payment
            .tenders
            .into_iter()
            .map(to_payment_tender_response)
            .collect(),
    }
}

fn to_list_item(expense: Expense) -> ExpenseListItemResponse {
    ExpenseListItemResponse {
        id: expense.id,
        doc_number: expense.doc_number,
        category_id: expense.category_id,
        category_name: expense.category_name,
        supplier_id: expense.supplier_id,
        supplier_name: expense.supplier_name,
        payee_name: expense.payee_name,
        document_type: expense.document_type,
        external_reference: expense.external_reference,
        description: expense.description,
        note: expense.note,
        expense_date: expense.expense_date,
        due_date: expense.due_date,
        total: format_money(expense.total),
        paid_total: format_money(expense.paid_total),
        outstanding_total: format_money(expense.outstanding_total),
        is_voided: expense.is_voided,
        status: expense.status,
        is_overdue: expense.is_overdue,
        operator: expense.operator,
        created_at: expense.created_at,
        updated_at: expense.updated_at,
    }
}

fn to_expense_response(expense: Expense) -> ExpenseResponse {
    ExpenseResponse {
        id: expense.id,
        doc_number: expense.doc_number,
        category_id: expense.category_id,
        category_name: expense.category_name,
        supplier_id: expense.supplier_id,
        supplier_name: expense.supplier_name,
        payee_name: expense.payee_name,
        document_type: expense.document_type,
        external_reference: expense.external_reference,
        description: expense.description,
        note: expense.note,
        expense_date: expense.expense_date,
        due_date: expense.due_date,
        total: format_money(expense.total),
        paid_total: format_money(expense.paid_total),
        outstanding_total: format_money(expense.outstanding_total),
        is_voided: expense.is_voided,
        status: expense.status,
        is_overdue: expense.is_overdue,
        operator: expense.operator,
        created_at: expense.created_at,
        updated_at: expense.updated_at,
        payments: expense
            .payments
            .into_iter()
            .map(to_payment_response)
            .collect(),
    }
}

fn to_category_summary_response(row: ExpenseCategorySummary) -> ExpenseCategorySummaryResponse {
    ExpenseCategorySummaryResponse {
        category_id: row.category_id,
        category_name: row.category_name,
        category_is_active: row.category_is_active,
        expense_count: row.expense_count,
        accrued_total: format_money(row.accrued_total),
        paid_total: format_money(row.paid_total),
        pending_total: format_money(row.pending_total),
        overdue_total: format_money(row.overdue_total),
        overdue_count: row.overdue_count,
    }
}

fn to_operating_summary_response(
    summary: &OperatingExpensesSummary,
) -> OperatingExpensesSummaryResponse {
    OperatingExpensesSummaryResponse {
        expense_count: summary.expense_count,
        accrued_total: format_money(summary.accrued_total),
        paid_total: format_money(summary.paid_total),
        pending_total: format_money(summary.pending_total),
        overdue_total: format_money(summary.overdue_total),
        overdue_count: summary.overdue_count,
    }
}

fn to_merchandise_summary_response(
    summary: &MerchandisePurchasesSummary,
) -> MerchandisePurchasesSummaryResponse {
    MerchandisePurchasesSummaryResponse {
        purchase_count: summary.purchase_count,
        gross_total: format_money(summary.gross_total),
        returns_total: format_money(summary.returns_total),
        net_total: format_money(summary.net_total),
    }
}

fn to_payroll_summary_response(summary: &PayrollOutflowsSummary) -> PayrollOutflowsSummaryResponse {
    PayrollOutflowsSummaryResponse {
        settlement_count: summary.settlement_count,
        accrued_total: format_money(summary.accrued_total),
        paid_total: format_money(summary.paid_total),
        pending_total: format_money(summary.pending_total),
        overdue_total: format_money(summary.overdue_total),
        overdue_count: summary.overdue_count,
        unallocated_advances_total: format_money(summary.unallocated_advances_total),
    }
}

fn to_summary_response(
    summary: ExpensesSummary,
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
) -> ExpensesSummaryResponse {
    let operating_expenses = to_operating_summary_response(&summary.operating_expenses);
    let merchandise_purchases = to_merchandise_summary_response(&summary.merchandise_purchases);
    let payroll = to_payroll_summary_response(&summary.payroll);
    let operating_expenses_total = summary.operating_expenses.accrued_total;
    let merchandise_purchases_net_total = summary.merchandise_purchases.net_total;
    let payroll_total = summary.payroll.accrued_total;
    ExpensesSummaryResponse {
        date_from,
        date_to,
        operating_expenses,
        by_category: summary
            .by_category
            .into_iter()
            .map(to_category_summary_response)
            .collect(),
        merchandise_purchases,
        payroll,
        consolidated: ConsolidatedOutflowsSummaryResponse {
            operating_expenses_total: format_money(operating_expenses_total),
            merchandise_purchases_net_total: format_money(merchandise_purchases_net_total),
            payroll_total: format_money(payroll_total),
            total_outflows: format_money(
                operating_expenses_total + merchandise_purchases_net_total + payroll_total,
            ),
        },
    }
}

// --- Errors -------------------------------------------------------------

impl From<ExpenseError> for AppError {
    fn from(err: ExpenseError) -> Self {
        match err {
            ExpenseError::Validation(v) => AppError::Validation(v.to_string()),
            ExpenseError::InvalidPaymentText(text) => AppError::BadRequest(text.to_string()),
            ExpenseError::CategoryNameTaken => {
                AppError::Conflict("the expense category name is already in use".to_string())
            }
            ExpenseError::NotFound | ExpenseError::ExpenseNotFound => AppError::NotFound,
            ExpenseError::SupplierNotFound => AppError::NotFound,
            ExpenseError::CategoryNotFound
            | ExpenseError::CategoryInactive
            | ExpenseError::PaymentMethodUnavailable => AppError::Validation(err.to_string()),
            ExpenseError::ExpenseVoided
            | ExpenseError::ExpenseVoidedForPayment
            | ExpenseError::ExpenseAlreadyPaid
            | ExpenseError::ExpenseAlreadyVoided
            | ExpenseError::ExpenseHasActivePayments
            | ExpenseError::IdempotencyConflict
            | ExpenseError::PaymentIdempotencyConflict
            | ExpenseError::VoidIdempotencyConflict => AppError::Conflict(err.to_string()),
            ExpenseError::Internal(repo) => AppError::Internal(repo.to_string()),
        }
    }
}
