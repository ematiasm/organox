//! Purchase-order (Pedido) HTTP handlers.

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::AppState;
use crate::auth::AuthUser;
use crate::error::AppError;
use crate::extract::{AppJson, AppPath, AppQuery};
use crate::money::{format_money, format_quantity};
use crate::purchase_orders::model::{PurchaseOrder, PurchaseOrderStatus, SupplierResolutionReason};
use crate::purchase_orders::service::{self, NewPurchaseOrderLine, PurchaseOrderError};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/purchase-orders/generation-preview",
            get(generation_preview),
        )
        .route(
            "/purchase-orders",
            get(list_purchase_orders).post(create_purchase_orders),
        )
        .route(
            "/purchase-orders/{id}",
            get(get_purchase_order)
                .patch(update_purchase_order_note)
                .delete(discard_purchase_order),
        )
        .route("/purchase-orders/{id}/pdf", get(get_purchase_order_pdf))
        .route("/purchase-orders/{id}/items", post(add_purchase_order_item))
        .route(
            "/purchase-orders/{id}/items/{item_id}",
            patch(update_purchase_order_item).delete(remove_purchase_order_item),
        )
        .route(
            "/purchase-orders/{id}/confirm",
            post(confirm_purchase_order),
        )
        .route("/purchase-orders/{id}/cancel", post(cancel_purchase_order))
        .route(
            "/purchase-orders/{id}/convert",
            post(convert_purchase_order),
        )
}

// --- DTOs ---------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct PurchaseOrderItemResponse {
    pub id: Uuid,
    pub product_id: Uuid,
    /// Product name snapshot copied when the line is created.
    pub product_name: String,
    /// Product SKU snapshot (`null` when the product had no SKU).
    pub product_sku: Option<String>,
    pub unit_code: String,
    #[schema(value_type = String, example = "10")]
    pub quantity: String,
    #[schema(value_type = String, example = "12.50")]
    pub unit_cost: String,
    #[schema(value_type = String, example = "125.00")]
    pub subtotal: String,
}

#[derive(Serialize, ToSchema)]
pub struct PurchaseOrderResponse {
    pub id: Uuid,
    pub status: PurchaseOrderStatus,
    /// Sequential document number assigned on confirmation; `null` while draft.
    pub doc_number: Option<i64>,
    pub supplier_id: Uuid,
    /// Supplier name snapshot copied when the order is created.
    pub supplier_name: Option<String>,
    /// Supplier tax ID snapshot copied when the order is created.
    pub supplier_tax_id: Option<String>,
    #[schema(value_type = String, example = "125.00")]
    pub total: String,
    pub note: Option<String>,
    pub items: Vec<PurchaseOrderItemResponse>,
    pub item_count: usize,
    pub created_by: Uuid,
    pub confirmed_by: Option<Uuid>,
    pub cancelled_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub confirmed_at: Option<DateTime<Utc>>,
    pub cancelled_at: Option<DateTime<Utc>>,
    pub converted_at: Option<DateTime<Utc>>,
    /// Linked purchase when this order has been converted (`null` otherwise).
    pub purchase_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
pub struct PurchaseOrderListResponse {
    pub items: Vec<PurchaseOrderResponse>,
    pub limit: i64,
    pub offset: i64,
    pub total: i64,
}

#[derive(Deserialize, ToSchema)]
pub struct CreatePurchaseOrderLineRequest {
    pub product_id: Uuid,
    pub supplier_id: Uuid,
    #[schema(value_type = String, example = "10")]
    pub quantity: Decimal,
    /// Estimated unit cost; omitted derives it from the supplier's recorded
    /// `current_cost` for this product, else `products.cost`. Must be positive
    /// when provided.
    #[serde(default)]
    #[schema(value_type = Option<String>, example = "12.50")]
    pub unit_cost: Option<Decimal>,
}

#[derive(ToSchema)]
pub struct CreatePurchaseOrdersRequest {
    pub lines: Vec<CreatePurchaseOrderLineRequest>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CreatePurchaseOrdersBody {
    Lines {
        lines: Vec<CreatePurchaseOrderLineRequest>,
    },
    Items {
        items: Vec<CreatePurchaseOrderLineRequest>,
    },
    Bare(Vec<CreatePurchaseOrderLineRequest>),
}

impl<'de> Deserialize<'de> for CreatePurchaseOrdersRequest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match CreatePurchaseOrdersBody::deserialize(deserializer)? {
            CreatePurchaseOrdersBody::Lines { lines }
            | CreatePurchaseOrdersBody::Items { items: lines } => Ok(Self { lines }),
            CreatePurchaseOrdersBody::Bare(lines) => Ok(Self { lines }),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct CreatePurchaseOrdersResponse {
    pub orders: Vec<PurchaseOrderResponse>,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdatePurchaseOrderNoteRequest {
    /// New note, or `null` to clear it; omitted is rejected. Trimmed and
    /// bounded to 500 characters; a blank string also clears it.
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>, example = "Invoice #1042")]
    pub note: Option<Option<String>>,
}

#[derive(Deserialize, ToSchema)]
pub struct AddPurchaseOrderItemRequest {
    pub product_id: Uuid,
    #[schema(value_type = String, example = "10")]
    pub quantity: Decimal,
    /// Estimated unit cost; omitted derives it from the supplier's recorded
    /// `current_cost` for this product, else `products.cost`. Must be positive
    /// when provided.
    #[serde(default)]
    #[schema(value_type = Option<String>, example = "12.50")]
    pub unit_cost: Option<Decimal>,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdatePurchaseOrderItemRequest {
    /// New quantity; omitted keeps the current quantity.
    #[serde(default)]
    #[schema(value_type = Option<String>, example = "10")]
    pub quantity: Option<Decimal>,
    /// New estimated unit cost; omitted keeps the current cost.
    #[serde(default)]
    #[schema(value_type = Option<String>, example = "12.50")]
    pub unit_cost: Option<Decimal>,
}

#[derive(Serialize, ToSchema)]
pub struct GenerationPreviewLineResponse {
    pub product_id: Uuid,
    pub product_name: String,
    pub product_sku: Option<String>,
    pub unit_code: String,
    pub unit_allows_fractional: bool,
    #[schema(value_type = String, example = "2")]
    pub current_stock: String,
    #[schema(value_type = String, example = "5")]
    pub min_stock: String,
    #[schema(value_type = String, example = "10")]
    pub max_stock: String,
    #[schema(value_type = String, example = "2")]
    pub pending_quantity: String,
    #[schema(value_type = String, example = "6")]
    pub suggested_quantity: String,
    pub supplier_id: Option<Uuid>,
    pub supplier_name: Option<String>,
    pub resolution_reason: SupplierResolutionReason,
    /// Positive `product_supplier_costs.current_cost` for the resolved
    /// supplier, else positive `products.cost` when no supplier is resolved;
    /// `null` when neither is positive.
    #[schema(value_type = Option<String>, example = "12.50")]
    pub estimated_unit_cost: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct GenerationPreviewResponse {
    pub lines: Vec<GenerationPreviewLineResponse>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListPurchaseOrdersQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

// --- Handlers -----------------------------------------------------------

/// Preview eligible products and the suggested purchase-order lines.
#[utoipa::path(
    get,
    operation_id = "purchase_orders_generation_preview",
    path = "/api/v1/purchase-orders/generation-preview",
    tag = "purchase_orders",
    responses(
        (status = 200, description = "Generation preview lines", body = GenerationPreviewResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn generation_preview(
    State(state): State<AppState>,
    _user: AuthUser,
) -> Result<Json<GenerationPreviewResponse>, AppError> {
    let lines = service::generation_preview(&state.pool).await?;
    Ok(Json(GenerationPreviewResponse {
        lines: lines
            .into_iter()
            .map(|line| GenerationPreviewLineResponse {
                product_id: line.product_id,
                product_name: line.product_name,
                product_sku: line.product_sku,
                unit_code: line.unit_code,
                unit_allows_fractional: line.unit_allows_fractional,
                current_stock: format_quantity(line.current_stock),
                min_stock: format_quantity(line.min_stock),
                max_stock: format_quantity(line.max_stock),
                pending_quantity: format_quantity(line.pending_quantity),
                suggested_quantity: format_quantity(line.suggested_quantity),
                supplier_id: line.supplier_id,
                supplier_name: line.supplier_name,
                resolution_reason: line.resolution_reason,
                estimated_unit_cost: line.estimated_unit_cost.map(format_money),
            })
            .collect(),
    }))
}

/// Create one draft purchase order per supplier from selected preview lines.
#[utoipa::path(
    post,
    operation_id = "purchase_orders_create",
    path = "/api/v1/purchase-orders",
    tag = "purchase_orders",
    request_body = CreatePurchaseOrdersRequest,
    responses(
        (status = 201, description = "Draft purchase orders created", body = CreatePurchaseOrdersResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Supplier or product not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Supplier or product is inactive, or product is a service", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Empty lines, duplicate product, invalid quantity/cost, or missing estimated cost", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn create_purchase_orders(
    State(state): State<AppState>,
    user: AuthUser,
    AppJson(body): AppJson<CreatePurchaseOrdersRequest>,
) -> Result<(StatusCode, Json<CreatePurchaseOrdersResponse>), AppError> {
    let lines: Vec<NewPurchaseOrderLine> = body
        .lines
        .into_iter()
        .map(|line| NewPurchaseOrderLine {
            product_id: line.product_id,
            supplier_id: line.supplier_id,
            quantity: line.quantity,
            unit_cost: line.unit_cost,
        })
        .collect();
    let orders = service::create_drafts(&state.pool, user.id(), &lines).await?;
    Ok((
        StatusCode::CREATED,
        Json(CreatePurchaseOrdersResponse {
            orders: orders.into_iter().map(to_response).collect(),
        }),
    ))
}

/// List purchase orders newest first.
#[utoipa::path(
    get,
    operation_id = "purchase_orders_list",
    path = "/api/v1/purchase-orders",
    tag = "purchase_orders",
    params(ListPurchaseOrdersQuery),
    responses(
        (status = 200, description = "Purchase order page", body = PurchaseOrderListResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_purchase_orders(
    State(state): State<AppState>,
    _user: AuthUser,
    AppQuery(query): AppQuery<ListPurchaseOrdersQuery>,
) -> Result<Json<PurchaseOrderListResponse>, AppError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);
    let (orders, total) = service::list_purchase_orders(&state.pool, limit, offset).await?;
    Ok(Json(PurchaseOrderListResponse {
        items: orders.into_iter().map(to_response).collect(),
        limit,
        offset,
        total,
    }))
}

/// Full detail of a purchase order including items and audit fields.
#[utoipa::path(
    get,
    operation_id = "purchase_orders_get",
    path = "/api/v1/purchase-orders/{id}",
    tag = "purchase_orders",
    params(("id" = Uuid, Path, description = "Purchase order ID")),
    responses(
        (status = 200, description = "Purchase order", body = PurchaseOrderResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_purchase_order(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<PurchaseOrderResponse>, AppError> {
    let order = service::get_purchase_order(&state.pool, id).await?;
    Ok(Json(to_response(order)))
}

/// Render a non-draft purchase order as an A4 PDF document.
///
/// Draft purchase orders cannot be exported (`409`). Cancelled orders render
/// with a diagonal `CANCELLED` watermark. Only the `a4` format is supported;
/// `ticket80` is rejected with `400`.
#[utoipa::path(
    get,
    operation_id = "purchase_orders_get_purchase_order_pdf",
    path = "/api/v1/purchase-orders/{id}/pdf",
    tag = "purchase_orders",
    params(
        ("id" = Uuid, Path, description = "Purchase order ID"),
        crate::pdf::PdfQuery,
    ),
    responses(
        (status = 200, description = "Purchase order PDF", content_type = "application/pdf"),
        (status = 400, description = "Unsupported format or invalid query parameter", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Draft purchase orders cannot be exported as PDF.", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_purchase_order_pdf(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<crate::pdf::PdfQuery>,
) -> Result<axum::response::Response, AppError> {
    let order = service::get_purchase_order(&state.pool, id).await?;
    if order.status == PurchaseOrderStatus::Draft {
        return Err(AppError::Conflict(
            "Draft purchase orders cannot be exported as PDF.".to_string(),
        ));
    }
    if query.format() != crate::pdf::PdfFormat::A4 {
        return Err(AppError::BadRequest(
            "the ticket80 format is not supported for purchase orders; use format=a4".to_string(),
        ));
    }

    let operator = crate::auth::repository::find_actor_ref(&state.pool, order.created_by)
        .await
        .map_err(|err| {
            tracing::error!(error = %err, order_id = %id, "failed to load purchase order operator");
            AppError::Internal("failed to load purchase order operator".to_string())
        })?;
    let operator_name = operator.as_ref().map(|actor| actor.display_name.as_str());

    let context = crate::pdf::resolve_pdf_context(&state.pool, query.lang).await?;
    let bytes = crate::pdf::purchase_orders::render_purchase_order_pdf(
        &order,
        operator_name,
        &context,
        Utc::now(),
    )
    .await
    .map_err(|err| {
        tracing::error!(error = %err, order_id = %id, "failed to render purchase order PDF");
        AppError::Internal("failed to render purchase order PDF".to_string())
    })?;

    let filename = order
        .doc_number
        .map(|number| {
            crate::pdf::format_doc_number(
                crate::pdf::DocNumberKind::PurchaseOrder,
                number,
                context.locale,
            )
        })
        .unwrap_or_else(|| format!("purchase-order-{}", order.id));
    Ok(crate::pdf::pdf_response(
        bytes,
        &filename,
        query.disposition(),
    ))
}

/// Update or clear the note on a draft purchase order. The supplier header
/// stays fixed while draft.
#[utoipa::path(
    patch,
    operation_id = "purchase_orders_update_note",
    path = "/api/v1/purchase-orders/{id}",
    tag = "purchase_orders",
    params(("id" = Uuid, Path, description = "Purchase order ID")),
    request_body = UpdatePurchaseOrderNoteRequest,
    responses(
        (status = 200, description = "Updated draft purchase order", body = PurchaseOrderResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase order is not a draft", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn update_purchase_order_note(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<UpdatePurchaseOrderNoteRequest>,
) -> Result<Json<PurchaseOrderResponse>, AppError> {
    let Some(note) = body.note else {
        return Err(AppError::Validation(
            "note is required; send null or a blank string to clear it".to_string(),
        ));
    };
    let order = service::update_note(&state.pool, id, note.as_deref()).await?;
    Ok(Json(to_response(order)))
}

/// Add a manual line to a draft purchase order.
#[utoipa::path(
    post,
    operation_id = "purchase_orders_add_item",
    path = "/api/v1/purchase-orders/{id}/items",
    tag = "purchase_orders",
    params(("id" = Uuid, Path, description = "Purchase order ID")),
    request_body = AddPurchaseOrderItemRequest,
    responses(
        (status = 200, description = "Updated draft purchase order", body = PurchaseOrderResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Purchase order or product not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase order is not a draft, product is inactive or a service, or duplicate product", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid quantity/cost, fractional quantity for a whole unit, or missing estimated cost", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn add_purchase_order_item(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<AddPurchaseOrderItemRequest>,
) -> Result<Json<PurchaseOrderResponse>, AppError> {
    let order = service::add_item(
        &state.pool,
        id,
        body.product_id,
        body.quantity,
        body.unit_cost,
    )
    .await?;
    Ok(Json(to_response(order)))
}

/// Partially update quantity and/or estimated unit cost on a draft line.
#[utoipa::path(
    patch,
    operation_id = "purchase_orders_update_item",
    path = "/api/v1/purchase-orders/{id}/items/{item_id}",
    tag = "purchase_orders",
    params(
        ("id" = Uuid, Path, description = "Purchase order ID"),
        ("item_id" = Uuid, Path, description = "Purchase order item ID"),
    ),
    request_body = UpdatePurchaseOrderItemRequest,
    responses(
        (status = 200, description = "Updated draft purchase order", body = PurchaseOrderResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Purchase order or item not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase order is not a draft", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "No fields supplied or invalid quantity/cost", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn update_purchase_order_item(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath((id, item_id)): AppPath<(Uuid, Uuid)>,
    AppJson(body): AppJson<UpdatePurchaseOrderItemRequest>,
) -> Result<Json<PurchaseOrderResponse>, AppError> {
    let order =
        service::update_item(&state.pool, id, item_id, body.quantity, body.unit_cost).await?;
    Ok(Json(to_response(order)))
}

/// Remove a line from a draft purchase order.
#[utoipa::path(
    delete,
    operation_id = "purchase_orders_remove_item",
    path = "/api/v1/purchase-orders/{id}/items/{item_id}",
    tag = "purchase_orders",
    params(
        ("id" = Uuid, Path, description = "Purchase order ID"),
        ("item_id" = Uuid, Path, description = "Purchase order item ID"),
    ),
    responses(
        (status = 200, description = "Updated draft purchase order", body = PurchaseOrderResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Purchase order or item not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase order is not a draft", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn remove_purchase_order_item(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath((id, item_id)): AppPath<(Uuid, Uuid)>,
) -> Result<Json<PurchaseOrderResponse>, AppError> {
    let order = service::remove_item(&state.pool, id, item_id).await?;
    Ok(Json(to_response(order)))
}

/// Confirm a draft purchase order, assigning its document number and freezing
/// its supplier snapshot, lines and total.
#[utoipa::path(
    post,
    operation_id = "purchase_orders_confirm",
    path = "/api/v1/purchase-orders/{id}/confirm",
    tag = "purchase_orders",
    params(("id" = Uuid, Path, description = "Purchase order ID")),
    responses(
        (status = 200, description = "Confirmed purchase order", body = PurchaseOrderResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase order is not a draft or the supplier is inactive", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Purchase order has no lines", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn confirm_purchase_order(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<PurchaseOrderResponse>, AppError> {
    let order = service::confirm(&state.pool, id, user.id()).await?;
    Ok(Json(to_response(order)))
}

/// Discard a draft purchase order by physically deleting it and its lines.
#[utoipa::path(
    delete,
    operation_id = "purchase_orders_discard",
    path = "/api/v1/purchase-orders/{id}",
    tag = "purchase_orders",
    params(("id" = Uuid, Path, description = "Purchase order ID")),
    responses(
        (status = 204, description = "Draft purchase order deleted"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase order is not a draft", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn discard_purchase_order(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<StatusCode, AppError> {
    service::discard_draft(&state.pool, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Cancel a confirmed purchase order, preserving its document number and
/// freezing immutable fields. Rejected while a linked purchase exists.
#[utoipa::path(
    post,
    operation_id = "purchase_orders_cancel",
    path = "/api/v1/purchase-orders/{id}/cancel",
    tag = "purchase_orders",
    params(("id" = Uuid, Path, description = "Purchase order ID")),
    responses(
        (status = 200, description = "Cancelled purchase order", body = PurchaseOrderResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase order is not confirmed or has a linked purchase", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn cancel_purchase_order(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<PurchaseOrderResponse>, AppError> {
    let order = service::cancel(&state.pool, id, user.id()).await?;
    Ok(Json(to_response(order)))
}

/// Convert a confirmed purchase order into a linked draft purchase, keeping
/// the order confirmed and pending until that purchase completes.
#[utoipa::path(
    post,
    operation_id = "purchase_orders_convert",
    path = "/api/v1/purchase-orders/{id}/convert",
    tag = "purchase_orders",
    params(("id" = Uuid, Path, description = "Purchase order ID")),
    responses(
        (status = 201, description = "Linked draft purchase created", body = PurchaseOrderResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase order is not confirmed or already has a linked purchase", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn convert_purchase_order(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<(StatusCode, Json<PurchaseOrderResponse>), AppError> {
    let order = service::convert(&state.pool, id, user.id()).await?;
    Ok((StatusCode::CREATED, Json(to_response(order))))
}

fn to_response(order: PurchaseOrder) -> PurchaseOrderResponse {
    let item_count = order.item_count();
    let items = order
        .items
        .into_iter()
        .map(|item| {
            let subtotal = item.subtotal();
            PurchaseOrderItemResponse {
                id: item.id,
                product_id: item.product_id,
                product_name: item.product_name,
                product_sku: item.product_sku,
                unit_code: item.unit_code,
                quantity: format_quantity(item.quantity),
                unit_cost: format_money(item.unit_cost),
                subtotal: format_money(subtotal),
            }
        })
        .collect();

    PurchaseOrderResponse {
        id: order.id,
        status: order.status,
        doc_number: order.doc_number,
        supplier_id: order.supplier_id,
        supplier_name: order.supplier_name,
        supplier_tax_id: order.supplier_tax_id,
        total: format_money(order.total),
        note: order.note,
        items,
        item_count,
        created_by: order.created_by,
        confirmed_by: order.confirmed_by,
        cancelled_by: order.cancelled_by,
        created_at: order.created_at,
        updated_at: order.updated_at,
        confirmed_at: order.confirmed_at,
        cancelled_at: order.cancelled_at,
        converted_at: order.converted_at,
        purchase_id: order.purchase_id,
    }
}

// --- Error mapping ------------------------------------------------------

impl From<PurchaseOrderError> for AppError {
    fn from(err: PurchaseOrderError) -> Self {
        match err {
            PurchaseOrderError::NotFound
            | PurchaseOrderError::SupplierNotFound
            | PurchaseOrderError::ProductNotFound => AppError::NotFound,
            PurchaseOrderError::SupplierInactive
            | PurchaseOrderError::ProductInactive
            | PurchaseOrderError::ServiceNotPurchasable
            | PurchaseOrderError::NotEditable
            | PurchaseOrderError::NotDraftToConfirm
            | PurchaseOrderError::NotDraftToDiscard
            | PurchaseOrderError::NotConfirmedToCancel
            | PurchaseOrderError::NotConfirmedToConvert
            | PurchaseOrderError::DuplicateLine
            | PurchaseOrderError::LinkedPurchaseExists => AppError::Conflict(err.to_string()),
            PurchaseOrderError::EmptyLines
            | PurchaseOrderError::EmptyOrder
            | PurchaseOrderError::DuplicateProduct
            | PurchaseOrderError::NoItemChanges
            | PurchaseOrderError::QuantityNotPositive
            | PurchaseOrderError::QuantityPrecision
            | PurchaseOrderError::QuantityTooLarge
            | PurchaseOrderError::QuantityNotWhole { .. }
            | PurchaseOrderError::UnitCostNotPositive
            | PurchaseOrderError::UnitCostPrecision
            | PurchaseOrderError::UnitCostTooLarge
            | PurchaseOrderError::MissingEstimatedCost { .. }
            | PurchaseOrderError::TotalTooLarge => AppError::Validation(err.to_string()),
            PurchaseOrderError::QuantityRuleConflict => {
                AppError::Conflict(crate::error::QUANTITY_RULE_CONFLICT_MESSAGE.into())
            }
            PurchaseOrderError::Internal(repo) => AppError::Internal(repo.to_string()),
        }
    }
}
