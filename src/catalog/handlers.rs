//! Catalog HTTP handlers.
//!
//! Authorization: the entire catalog API requires a session. Reading and writing
//! the catalog is operational work (`manager`), not user administration.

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
use crate::auth::AuthUser;
use crate::catalog::model::{self, MovementReason, ProductKind};
use crate::catalog::repository::MovementRow;
use crate::catalog::service::{
    self, CatalogError, CreateProductInput, RecordMovementInput, UpdateProductInput,
};
use crate::catalog::validation::ValidationError;
use crate::error::AppError;
use crate::extract::{AppJson, AppPath, AppQuery};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/products", get(list_products).post(create_product))
        .route("/products/{id}", get(get_product).patch(update_product))
        .route("/products/{id}/deactivate", post(deactivate_product))
        .route(
            "/products/{id}/movements",
            get(list_movements).post(record_movement),
        )
}

// --- DTOs ---------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct ProductResponse {
    pub id: Uuid,
    pub kind: ProductKind,
    pub sku: Option<String>,
    pub name: String,
    pub description: Option<String>,
    /// Manual unit cost. `null` when the catalog item has no cost recorded.
    pub cost: Option<String>,
    /// String, not number: a JSON `float` loses precision for money and
    /// fractional quantities. The client parses it as a decimal.
    pub price: Option<String>,
    /// Derived from `cost` and `price` on read, never stored. `null` when either
    /// is missing or the cost is zero, because there is no basis for a margin.
    pub markup_percent: Option<String>,
    pub min_stock: Option<String>,
    /// `null` for services: not zero, but "not applicable".
    pub stock: Option<String>,
    /// `null` when not applicable (service) or no threshold is configured.
    pub low_stock: Option<bool>,
    /// Unit cost of the last completed purchase of this item, if any. The manual
    /// `cost` is never written from a purchase, so this is what a client
    /// compares it against to flag a drifted cost.
    pub last_purchase_unit_cost: Option<String>,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct ProductListResponse {
    pub items: Vec<ProductResponse>,
    /// Page size actually applied (the request defaults to 50, is capped at 200).
    pub limit: i64,
    /// Offset of `items[0]` in the filtered set.
    pub offset: i64,
    /// How many products the filters match in total, ignoring the page. A client
    /// needs this to tell a full page from the last one.
    pub total: i64,
}

#[derive(Serialize, ToSchema)]
pub struct IdResponse {
    pub id: Uuid,
}

#[derive(Serialize, ToSchema)]
pub struct MovementResponse {
    pub id: Uuid,
    pub reason: MovementReason,
    pub quantity: String,
    /// Signed quantity: what the client needs to show the stock effect without
    /// replicating the sign rule.
    pub signed_quantity: String,
    pub unit_cost: Option<String>,
    pub note: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListProductsQuery {
    pub kind: Option<ProductKind>,
    #[serde(default)]
    pub include_inactive: bool,
    pub search: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateProductRequest {
    pub kind: ProductKind,
    pub sku: Option<String>,
    pub name: String,
    pub description: Option<String>,
    /// Documented as `string` although the server also accepts numbers:
    /// `rust_decimal` deserializes both, but the frontend contract—and the only
    /// one preserving precision—is the string. See `docs/api-contract.md`.
    #[schema(value_type = Option<String>, example = "1500.50")]
    pub price: Option<Decimal>,
    /// The other way to state the sale price: `price = cost * (1 + markup/100)`.
    /// Sending both `price` and `markup_percent` is 422.
    #[schema(value_type = Option<String>, example = "35.50")]
    pub markup_percent: Option<Decimal>,
    #[schema(value_type = Option<String>, example = "1000.00")]
    pub cost: Option<Decimal>,
    #[schema(value_type = Option<String>, example = "10")]
    pub min_stock: Option<Decimal>,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateProductRequest {
    pub sku: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    #[schema(value_type = Option<String>, example = "1500.50")]
    pub price: Option<Decimal>,
    /// Recomputes `price` from the stored (or newly sent) `cost`.
    #[schema(value_type = Option<String>, example = "35.50")]
    pub markup_percent: Option<Decimal>,
    /// Recomputes `price` so the item keeps the margin it already had.
    #[schema(value_type = Option<String>, example = "1000.00")]
    pub cost: Option<Decimal>,
    #[schema(value_type = Option<String>, example = "10")]
    pub min_stock: Option<Decimal>,
    pub is_active: Option<bool>,
}

#[derive(Deserialize, ToSchema)]
pub struct RecordMovementRequest {
    pub reason: MovementReason,
    #[schema(value_type = String, example = "12.5")]
    pub quantity: Decimal,
    #[schema(value_type = Option<String>, example = "1200.00")]
    pub unit_cost: Option<Decimal>,
    pub note: Option<String>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListMovementsQuery {
    pub limit: Option<i64>,
}

// --- Handlers -----------------------------------------------------------

/// List the catalog with calculated stock.
#[utoipa::path(
    get,
    operation_id = "catalog_list_products",
    path = "/api/v1/products",
    tag = "catalog",
    params(ListProductsQuery),
    responses(
        (status = 200, description = "Product page", body = ProductListResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_products(
    State(state): State<AppState>,
    _user: AuthUser,
    AppQuery(query): AppQuery<ListProductsQuery>,
) -> Result<Json<ProductListResponse>, AppError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);

    let (items, total) = service::list_products(
        &state.pool,
        query.kind,
        query.include_inactive,
        query.search.as_deref(),
        limit,
        offset,
    )
    .await?;

    Ok(Json(ProductListResponse {
        items: items.into_iter().map(to_response).collect(),
        limit,
        offset,
        total,
    }))
}

/// Create a product or service.
///
/// A service does not track stock: `min_stock` is rejected with 422.
#[utoipa::path(
    post,
    operation_id = "catalog_create_product",
    path = "/api/v1/products",
    tag = "catalog",
    request_body = CreateProductRequest,
    responses(
        (status = 201, description = "Product created", body = IdResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "SKU is already in use", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn create_product(
    State(state): State<AppState>,
    _user: AuthUser,
    AppJson(body): AppJson<CreateProductRequest>,
) -> Result<(StatusCode, Json<IdResponse>), AppError> {
    let id = service::create_product(
        &state.pool,
        CreateProductInput {
            kind: body.kind,
            sku: body.sku,
            name: body.name,
            description: body.description,
            cost: body.cost,
            price: body.price,
            markup_percent: body.markup_percent,
            min_stock: body.min_stock,
        },
    )
    .await?;

    Ok((StatusCode::CREATED, Json(IdResponse { id })))
}

/// Product details, including calculated current stock.
///
/// `stock` is `null` for services: not applicable, not zero.
#[utoipa::path(
    get,
    operation_id = "catalog_get_product",
    path = "/api/v1/products/{id}",
    tag = "catalog",
    params(("id" = Uuid, Path, description = "Product ID")),
    responses(
        (status = 200, description = "Product", body = ProductResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_product(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<ProductResponse>, AppError> {
    let item = service::get_product(&state.pool, id).await?;
    Ok(Json(to_response(item)))
}

/// Update only the fields sent.
#[utoipa::path(
    patch,
    operation_id = "catalog_update_product",
    path = "/api/v1/products/{id}",
    tag = "catalog",
    params(("id" = Uuid, Path, description = "Product ID")),
    request_body = UpdateProductRequest,
    responses(
        (status = 204, description = "Updated"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn update_product(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<UpdateProductRequest>,
) -> Result<StatusCode, AppError> {
    service::update_product(
        &state.pool,
        id,
        UpdateProductInput {
            sku: body.sku,
            name: body.name,
            description: body.description,
            cost: body.cost,
            price: body.price,
            markup_percent: body.markup_percent,
            min_stock: body.min_stock,
            is_active: body.is_active,
        },
    )
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// Soft deletion. Idempotent. Never deletes: a product with movements retains
/// its history.
#[utoipa::path(
    post,
    operation_id = "catalog_deactivate_product",
    path = "/api/v1/products/{id}/deactivate",
    tag = "catalog",
    params(("id" = Uuid, Path, description = "Product ID")),
    responses(
        (status = 204, description = "Deactivated"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn deactivate_product(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<StatusCode, AppError> {
    service::deactivate_product(&state.pool, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Record a stock movement.
///
/// `quantity` is always positive; `reason` determines the sign. An outflow
/// that would leave stock negative is rejected with 409.
#[utoipa::path(
    post,
    operation_id = "catalog_record_movement",
    path = "/api/v1/products/{id}/movements",
    tag = "catalog",
    params(("id" = Uuid, Path, description = "Product ID")),
    request_body = RecordMovementRequest,
    responses(
        (status = 201, description = "Movement recorded", body = IdResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Insufficient stock", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input or service without stock", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn record_movement(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<RecordMovementRequest>,
) -> Result<(StatusCode, Json<IdResponse>), AppError> {
    let id = service::record_movement(
        &state.pool,
        RecordMovementInput {
            product_id: id,
            reason: body.reason,
            quantity: body.quantity,
            unit_cost: body.unit_cost,
            note: body.note,
            actor_id: user.id(),
        },
    )
    .await?;

    Ok((StatusCode::CREATED, Json(IdResponse { id })))
}

/// Movement history, newest first.
///
/// `404` when no product has that id: an unknown product is not a product with
/// an empty history.
#[utoipa::path(
    get,
    operation_id = "catalog_list_movements",
    path = "/api/v1/products/{id}/movements",
    tag = "catalog",
    params(
        ("id" = Uuid, Path, description = "Product ID"),
        ListMovementsQuery,
    ),
    responses(
        (status = 200, description = "Movements", body = Vec<MovementResponse>),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_movements(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<ListMovementsQuery>,
) -> Result<Json<Vec<MovementResponse>>, AppError> {
    let rows = service::list_movements(&state.pool, id, query.limit.unwrap_or(50)).await?;
    Ok(Json(rows.into_iter().map(to_movement_response).collect()))
}

// --- Conversions --------------------------------------------------------

use crate::money::{format_money, format_percent, format_quantity};

fn to_response(item: model::ProductWithStock) -> ProductResponse {
    let low_stock = model::is_low_stock(&item.product, item.stock);
    let markup_percent = item.product.markup_percent();

    ProductResponse {
        id: item.product.id,
        kind: item.product.kind,
        sku: item.product.sku,
        name: item.product.name,
        description: item.product.description,
        cost: item.product.cost.map(format_money),
        price: item.product.price.map(format_money),
        markup_percent: markup_percent.map(format_percent),
        min_stock: item.product.min_stock.map(format_quantity),
        stock: item.stock.map(format_quantity),
        low_stock,
        last_purchase_unit_cost: item.last_purchase_unit_cost.map(format_money),
        is_active: item.product.is_active,
        created_at: item.product.created_at,
        updated_at: item.product.updated_at,
    }
}

fn to_movement_response(row: MovementRow) -> MovementResponse {
    MovementResponse {
        id: row.id,
        reason: row.reason,
        quantity: format_quantity(row.quantity),
        signed_quantity: format_quantity(row.signed_quantity),
        unit_cost: row.unit_cost.map(format_money),
        note: row.note,
        created_by: row.created_by,
        created_at: row.created_at,
    }
}

// --- Errors -------------------------------------------------------------

impl From<CatalogError> for AppError {
    fn from(err: CatalogError) -> Self {
        match err {
            CatalogError::Validation(v) => match v {
                ValidationError::ProductNotFound => AppError::NotFound,
                other => AppError::Validation(other.to_string()),
            },
            CatalogError::SkuTaken => AppError::Conflict("the SKU is already in use".to_string()),
            CatalogError::NotFound => AppError::NotFound,
            CatalogError::InsufficientStock {
                available,
                requested,
            } => AppError::Conflict(format!(
                "insufficient stock: available {}, requested {}",
                format_quantity(available),
                format_quantity(requested)
            )),
            CatalogError::Internal(repo) => AppError::Internal(repo.to_string()),
        }
    }
}
