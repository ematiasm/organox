//! Stock-adjustment HTTP handlers.

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::AppState;
use crate::auth::ActorRef;
use crate::auth::AuthUser;
use crate::error::AppError;
use crate::extract::{AppJson, AppPath, AppQuery};
use crate::stock_adjustments::model::{
    StockAdjustmentDetail, StockAdjustmentDirection, StockAdjustmentItemInput,
    StockAdjustmentListFilter, StockAdjustmentReason, StockAdjustmentStatus,
    StockAdjustmentSummary,
};
use crate::stock_adjustments::service::{
    self, CreateStockAdjustmentInput, ReverseStockAdjustmentInput, StockAdjustmentsError,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/stock-adjustments",
            get(list_stock_adjustments).post(create_stock_adjustment),
        )
        .route("/stock-adjustments/{id}", get(get_stock_adjustment))
        .route(
            "/stock-adjustments/{id}/reverse",
            post(reverse_stock_adjustment),
        )
}

// --- Requests -----------------------------------------------------------

#[derive(Deserialize, ToSchema)]
pub struct StockAdjustmentItemRequest {
    pub product_id: Uuid,
    pub direction: StockAdjustmentDirection,
    #[schema(value_type = String, example = "2")]
    pub quantity: Decimal,
    /// Optional line note, trimmed; blank becomes `null`; at most 500 characters.
    #[schema(max_length = 500)]
    pub note: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateStockAdjustmentRequest {
    pub reason: StockAdjustmentReason,
    /// Required non-blank header note, trimmed, at most 500 characters.
    #[schema(min_length = 1, max_length = 500)]
    pub note: String,
    pub items: Vec<StockAdjustmentItemRequest>,
    /// Optional retry key; repeated payloads return the original document with
    /// `200` while a different payload conflicts with `409`.
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct ReverseStockAdjustmentRequest {
    /// Why this adjustment is being reversed. Required, non-blank after
    /// trimming, at most 500 characters.
    #[schema(min_length = 1, max_length = 500)]
    pub reason: String,
    /// Optional retry key scoped to this adjustment (trimmed, 1..=100 chars).
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListStockAdjustmentsQuery {
    pub reason: Option<StockAdjustmentReason>,
    /// `active` or `reversed`.
    pub status: Option<StockAdjustmentStatus>,
    pub product_id: Option<Uuid>,
    /// Inclusive lower bound on `created_at` (RFC 3339 timestamp).
    pub from: Option<DateTime<Utc>>,
    /// Inclusive upper bound on `created_at` (RFC 3339 timestamp).
    pub to: Option<DateTime<Utc>>,
    /// Case-insensitive, word-order-insensitive search across the note,
    /// document number, and item product names/SKUs.
    pub q: Option<String>,
    /// Page size (default 50, clamped to 1..=200).
    pub limit: Option<i64>,
    /// Rows to skip from the newest (default 0).
    pub offset: Option<i64>,
}

// --- Responses ----------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct StockAdjustmentItemResponse {
    pub id: Uuid,
    pub product_id: Uuid,
    pub product_name: String,
    pub sku: Option<String>,
    pub unit_code: String,
    pub direction: StockAdjustmentDirection,
    pub quantity: String,
    pub unit_cost: Option<String>,
    pub line_cost: String,
    pub note: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct StockAdjustmentSummaryResponse {
    pub id: Uuid,
    pub doc_number: i64,
    pub reason: StockAdjustmentReason,
    pub note: String,
    pub is_reversed: bool,
    pub item_count: i64,
    pub total_cost: String,
    pub created_by: Uuid,
    pub operator: Option<ActorRef>,
    pub created_at: DateTime<Utc>,
    pub reversed_at: Option<DateTime<Utc>>,
    pub reversed_by: Option<Uuid>,
    pub reversed_by_operator: Option<ActorRef>,
    pub reversal_reason: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct StockAdjustmentResponse {
    pub id: Uuid,
    pub doc_number: i64,
    pub reason: StockAdjustmentReason,
    pub note: String,
    pub is_reversed: bool,
    pub item_count: i64,
    pub total_cost: String,
    pub created_by: Uuid,
    pub operator: Option<ActorRef>,
    pub created_at: DateTime<Utc>,
    pub reversed_at: Option<DateTime<Utc>>,
    pub reversed_by: Option<Uuid>,
    pub reversed_by_operator: Option<ActorRef>,
    pub reversal_reason: Option<String>,
    pub items: Vec<StockAdjustmentItemResponse>,
}

#[derive(Serialize, ToSchema)]
pub struct StockAdjustmentListResponse {
    pub items: Vec<StockAdjustmentSummaryResponse>,
    pub limit: i64,
    pub offset: i64,
    pub total: i64,
}

// --- Handlers -----------------------------------------------------------

/// Create a stock adjustment document.
///
/// Loss-type reasons (`damage`, `expiration`, `loss`) strictly remove stock;
/// `count_correction` accepts both directions. Out items check sufficient
/// derived stock with `409 InsufficientStock` regardless of the sales policy.
/// Each item snapshots `products.cost` on its line and stock movement.
#[utoipa::path(
    post,
    operation_id = "stock_adjustments_create_stock_adjustment",
    path = "/api/v1/stock-adjustments",
    tag = "stock_adjustments",
    request_body = CreateStockAdjustmentRequest,
    responses(
        (status = 201, description = "Stock adjustment created", body = StockAdjustmentResponse),
        (status = 200, description = "Existing adjustment returned for a repeated idempotency key",
         body = StockAdjustmentResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Inactive product, insufficient stock, or idempotency conflict",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid note, items, direction, quantity, or idempotency key",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
    )
)]
async fn create_stock_adjustment(
    State(state): State<AppState>,
    user: AuthUser,
    AppJson(body): AppJson<CreateStockAdjustmentRequest>,
) -> Result<(StatusCode, Json<StockAdjustmentResponse>), AppError> {
    let items: Vec<StockAdjustmentItemInput> = body
        .items
        .into_iter()
        .map(|item| StockAdjustmentItemInput {
            product_id: item.product_id,
            direction: item.direction,
            quantity: item.quantity,
            note: item.note,
        })
        .collect();

    let created = service::create(
        &state.pool,
        CreateStockAdjustmentInput {
            actor_id: user.id(),
            reason: body.reason,
            note: &body.note,
            items: &items,
            idempotency_key: body.idempotency_key.as_deref(),
        },
    )
    .await?;

    let status = if created.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(to_detail_response(created.detail))))
}

/// List stock adjustments, newest first, with filters and pagination.
#[utoipa::path(
    get,
    operation_id = "stock_adjustments_list_stock_adjustments",
    path = "/api/v1/stock-adjustments",
    tag = "stock_adjustments",
    params(ListStockAdjustmentsQuery),
    responses(
        (status = 200, description = "Stock adjustment page", body = StockAdjustmentListResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_stock_adjustments(
    State(state): State<AppState>,
    _user: AuthUser,
    AppQuery(query): AppQuery<ListStockAdjustmentsQuery>,
) -> Result<Json<StockAdjustmentListResponse>, AppError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);

    let (items, total) = service::list(
        &state.pool,
        StockAdjustmentListFilter {
            reason: query.reason,
            status: query.status,
            product_id: query.product_id,
            from: query.from,
            to: query.to,
            q: query.q,
            limit,
            offset,
        },
    )
    .await?;

    Ok(Json(StockAdjustmentListResponse {
        items: items.iter().map(to_summary_response).collect(),
        limit,
        offset,
        total,
    }))
}

/// Read one stock adjustment with its items and reversal metadata.
#[utoipa::path(
    get,
    operation_id = "stock_adjustments_get_stock_adjustment",
    path = "/api/v1/stock-adjustments/{id}",
    tag = "stock_adjustments",
    params(("id" = Uuid, Path, description = "Stock adjustment ID")),
    responses(
        (status = 200, description = "Stock adjustment detail", body = StockAdjustmentResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Stock adjustment not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_stock_adjustment(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<StockAdjustmentResponse>, AppError> {
    let detail = service::get(&state.pool, id).await?;
    Ok(Json(to_detail_response(detail)))
}

/// Reverse a stock adjustment.
///
/// Locks the adjustment and affected products in `product_id ASC` order,
/// verifies sufficient stock for reversed `in` items, marks the header
/// reversed, and appends mirrored `*_reversal` stock movements at the frozen
/// item cost. Already reversed documents conflict with `409`; an identical
/// keyed retry replays with `200`.
#[utoipa::path(
    post,
    operation_id = "stock_adjustments_reverse_stock_adjustment",
    path = "/api/v1/stock-adjustments/{id}/reverse",
    tag = "stock_adjustments",
    params(("id" = Uuid, Path, description = "Stock adjustment ID")),
    request_body = ReverseStockAdjustmentRequest,
    responses(
        (status = 200, description = "Stock adjustment reversed (or idempotent replay)",
         body = StockAdjustmentResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Stock adjustment not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Already reversed, idempotency conflict, insufficient stock, or busy document/product",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
        (status = 422, description = "Blank or oversized reason or invalid idempotency key",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
    )
)]
async fn reverse_stock_adjustment(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<ReverseStockAdjustmentRequest>,
) -> Result<Json<StockAdjustmentResponse>, AppError> {
    let detail = service::reverse(
        &state.pool,
        id,
        ReverseStockAdjustmentInput {
            actor_id: user.id(),
            reason: body.reason,
            idempotency_key: body.idempotency_key,
        },
    )
    .await?;
    Ok(Json(to_detail_response(detail)))
}

// --- Mapping ------------------------------------------------------------

use crate::money::{format_money, format_quantity};

fn to_summary_fields(summary: &StockAdjustmentSummary) -> StockAdjustmentSummaryResponse {
    StockAdjustmentSummaryResponse {
        id: summary.id,
        doc_number: summary.doc_number,
        reason: summary.reason,
        note: summary.note.clone(),
        is_reversed: summary.is_reversed,
        item_count: summary.item_count,
        total_cost: format_money(summary.total_cost),
        created_by: summary.created_by,
        operator: summary.operator.clone(),
        created_at: summary.created_at,
        reversed_at: summary.reversed_at,
        reversed_by: summary.reversed_by,
        reversed_by_operator: summary.reversed_by_operator.clone(),
        reversal_reason: summary.reversal_reason.clone(),
    }
}

fn to_summary_response(summary: &StockAdjustmentSummary) -> StockAdjustmentSummaryResponse {
    to_summary_fields(summary)
}

fn to_detail_response(detail: StockAdjustmentDetail) -> StockAdjustmentResponse {
    let summary = to_summary_fields(&detail.summary);
    StockAdjustmentResponse {
        id: summary.id,
        doc_number: summary.doc_number,
        reason: summary.reason,
        note: summary.note,
        is_reversed: summary.is_reversed,
        item_count: summary.item_count,
        total_cost: summary.total_cost,
        created_by: summary.created_by,
        operator: summary.operator,
        created_at: summary.created_at,
        reversed_at: summary.reversed_at,
        reversed_by: summary.reversed_by,
        reversed_by_operator: summary.reversed_by_operator,
        reversal_reason: summary.reversal_reason,
        items: detail
            .items
            .into_iter()
            .map(|item| {
                let line_cost = format_money(item.line_cost());
                StockAdjustmentItemResponse {
                    id: item.id,
                    product_id: item.product_id,
                    product_name: item.product_name,
                    sku: item.sku,
                    unit_code: item.unit_code,
                    direction: item.direction,
                    quantity: format_quantity(item.quantity),
                    unit_cost: item.unit_cost.map(format_money),
                    line_cost,
                    note: item.note,
                }
            })
            .collect(),
    }
}

impl From<StockAdjustmentsError> for AppError {
    fn from(err: StockAdjustmentsError) -> Self {
        match err {
            StockAdjustmentsError::Validation(err) => AppError::Validation(err.to_string()),
            StockAdjustmentsError::NotFound | StockAdjustmentsError::ProductNotFound => {
                AppError::NotFound
            }
            StockAdjustmentsError::ProductNotStocked { product_name } => {
                AppError::Validation(format!("the product {product_name} does not track stock"))
            }
            StockAdjustmentsError::ProductInactive { product_name } => {
                AppError::Conflict(format!("the product {product_name} is deactivated"))
            }
            StockAdjustmentsError::QuantityNotWhole { unit } => AppError::Validation(format!(
                "the quantity must be a whole number: this product is measured in {unit}"
            )),
            StockAdjustmentsError::InsufficientStock {
                product_name,
                available,
                required,
            } => AppError::Conflict(format!(
                "insufficient stock for {product_name}: available {}, requested {}",
                format_quantity(available),
                format_quantity(required)
            )),
            StockAdjustmentsError::IdempotencyKeyMissing
            | StockAdjustmentsError::IdempotencyKeyTooLong
            | StockAdjustmentsError::ReversalValidation(_) => AppError::Validation(err.to_string()),
            StockAdjustmentsError::IdempotencyConflict
            | StockAdjustmentsError::AlreadyReversed
            | StockAdjustmentsError::Busy => AppError::Conflict(err.to_string()),
            StockAdjustmentsError::QuantityRuleConflict => {
                AppError::Conflict(crate::error::QUANTITY_RULE_CONFLICT_MESSAGE.into())
            }
            StockAdjustmentsError::Internal(repo) => AppError::Internal(repo.to_string()),
        }
    }
}
