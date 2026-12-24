//! Catalog HTTP handlers.
//!
//! Authorization: the entire catalog API requires a session. Reading and writing
//! the catalog is operational work (`manager`), not user administration.

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::AppState;
use crate::auth::AuthUser;
use crate::catalog::model::{self, MovementReason, ProductKind};
use crate::catalog::repository::{MovementRow, ProductSupplierCostRow};
use crate::catalog::service::{
    self, BulkPricingItemInput, CatalogError, CreateCategoryInput, CreateGroupInput,
    CreateProductInput, CreateUnitInput, RecordMovementInput, UpdateCategoryInput,
    UpdateGroupInput, UpdateProductInput, UpdateUnitInput,
};
use crate::catalog::validation::ValidationError;
use crate::error::AppError;
use crate::extract::{AppJson, AppPath, AppQuery};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/products", get(list_products).post(create_product))
        // Static segments, so they win over `/products/{id}`: the routes
        // coexist and none shadows the other.
        .route("/products/search", get(search_products))
        .route("/products/bulk-pricing", post(bulk_update_pricing))
        .route("/products/{id}", get(get_product).patch(update_product))
        .route("/products/{id}/deactivate", post(deactivate_product))
        .route(
            "/products/{id}/movements",
            get(list_movements).post(record_movement),
        )
        .route(
            "/products/{id}/supplier-costs",
            get(list_product_supplier_costs),
        )
        .route(
            "/products/{id}/supplier-costs/{supplier_id}",
            patch(set_product_supplier_cost_preferred),
        )
        .route(
            "/product-groups",
            get(list_product_groups).post(create_product_group),
        )
        .route(
            "/product-groups/{id}",
            get(get_product_group).patch(update_product_group),
        )
        .route(
            "/product-groups/{id}/deactivate",
            post(deactivate_product_group),
        )
        .route("/categories", get(list_categories).post(create_category))
        .route("/categories/{id}", get(get_category).patch(update_category))
        .route("/categories/{id}/deactivate", post(deactivate_category))
        .route(
            "/product-units",
            get(list_product_units).post(create_product_unit),
        )
        .route(
            "/product-units/{id}",
            get(get_product_unit).patch(update_product_unit),
        )
        .route(
            "/product-units/{id}/deactivate",
            post(deactivate_product_unit),
        )
}

// --- DTOs ---------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct ProductResponse {
    pub id: Uuid,
    pub kind: ProductKind,
    pub sku: Option<String>,
    /// Optional retail or supplier barcode (EAN, UPC, Code 128, etc.).
    pub barcode: Option<String>,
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
    /// Paired upper stock bound: present exactly when `min_stock` is.
    pub max_stock: Option<String>,
    /// `null` for services: not zero, but "not applicable".
    pub stock: Option<String>,
    /// `null` when not applicable (service) or no threshold is configured.
    pub low_stock: Option<bool>,
    /// Unit cost of the last completed purchase of this item, if any. The manual
    /// `cost` is never written from a purchase, so this is what a client
    /// compares it against to flag a drifted cost.
    pub last_purchase_unit_cost: Option<String>,
    /// The group this variant belongs to. `null` for a standalone product and
    /// for every service: a group never mixes stockable products with services.
    pub group_id: Option<Uuid>,
    /// Enough of the group to render membership without a second request.
    pub group: Option<model::ProductGroupSummary>,
    /// Optional category organizing this product or service.
    pub category_id: Option<Uuid>,
    /// Enough of the category to render it without a second request.
    pub category: Option<model::CategorySummary>,
    /// Unit of measure this product or service is measured in.
    pub unit_id: Uuid,
    /// Enough of the unit to render it without a second request. Always
    /// present: the column is `NOT NULL`.
    pub unit: model::ProductUnitSummary,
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

/// One hit of the group-aware catalog search.
///
/// Flat by decision (D2): `kind` says which payload is present, and `members`
/// carries the group's equivalents so a client can render the hit and its
/// alternatives in one response. Each member reuses [`ProductResponse`], so it
/// arrives with calculated `stock`, `price`, `cost` and
/// `last_purchase_unit_cost`, exactly as the group detail returns it.
#[derive(Serialize, ToSchema)]
pub struct CatalogItemResponse {
    /// `group` for a group with its variants, `product` for a standalone
    /// catalog item that belongs to no group.
    pub kind: model::CatalogItemKind,
    /// The matched group. Present exactly when `kind` is `group`, carrying the
    /// same summary a product response exposes.
    pub group: Option<model::ProductGroupSummary>,
    /// The matched standalone catalog item. Present exactly when `kind` is
    /// `product`; a group hit carries its members here instead.
    pub product: Option<ProductResponse>,
    /// The variant whose name, SKU, or barcode matched. `null` for a standalone
    /// item and for a group matched only by its own name.
    pub matched_product_id: Option<Uuid>,
    /// The group's active equivalents, ordered by name then id. Empty for a
    /// standalone item. Inactive variants are never listed: a point of sale must
    /// not offer them.
    pub members: Vec<ProductResponse>,
}

#[derive(Serialize, ToSchema)]
pub struct CatalogSearchResponse {
    /// Matched catalog items ordered by name then id.
    pub items: Vec<CatalogItemResponse>,
    /// How many catalog items the search matches in total, ignoring the page.
    /// Computed before `LIMIT`/`OFFSET`, so it stays the number of matches on a
    /// full page, on the last one, and on a page past the end.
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
    /// Public operator attribution for the user who recorded the movement.
    pub operator: Option<crate::auth::ActorRef>,
    /// The document that caused this movement; `null` for hand-recorded
    /// `adjustment` and `loss` rows.
    pub source: Option<model::MovementSource>,
    pub created_at: DateTime<Utc>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListProductsQuery {
    pub kind: Option<ProductKind>,
    #[serde(default)]
    pub include_inactive: bool,
    pub search: Option<String>,
    /// Only the members of this group. Combining it with `search` and `kind`
    /// narrows the same page, and `total` still counts every match.
    pub group_id: Option<Uuid>,
    /// Only items belonging to this category.
    pub category_id: Option<Uuid>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SearchCatalogQuery {
    /// Matches a group name, a variant name, a SKU, or a barcode,
    /// case-insensitively. Blank means every active group and every active
    /// standalone item.
    pub search: Option<String>,
    /// Only items of this kind. A group is made of product variants, so
    /// `service` returns no group at all; `product` drops standalone services.
    pub kind: Option<ProductKind>,
    /// Include deactivated items. Absent, only active groups and active items
    /// are returned, and a group lists active variants only.
    #[serde(default)]
    pub include_inactive: bool,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateProductRequest {
    pub kind: ProductKind,
    pub sku: Option<String>,
    /// Optional retail or supplier barcode (unique when present).
    #[schema(example = "7790895000997")]
    pub barcode: Option<String>,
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
    /// Paired upper stock bound: send both `min_stock` and `max_stock` or omit
    /// both. Must be >= `min_stock >= 0` and a whole number when the product's
    /// unit does not allow fractions.
    #[schema(value_type = Option<String>, example = "20")]
    pub max_stock: Option<Decimal>,
    /// Group the new product joins. A service cannot belong to a group and an
    /// inactive or unknown group is rejected: both are 422.
    pub group_id: Option<Uuid>,
    /// Optional category organizing the new product or service. Unknown or
    /// inactive categories are rejected with 422.
    pub category_id: Option<Uuid>,
    /// Optional unit of measure. Omitted assigns the seeded `unit` fallback;
    /// unknown or inactive units are rejected with 422.
    pub unit_id: Option<Uuid>,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateProductRequest {
    pub sku: Option<String>,
    /// Tri-state barcode: omitted leaves it as stored, `null` or blank clears
    /// it, a non-blank string sets or updates it.
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>, example = "7790895000997")]
    pub barcode: Option<Option<String>>,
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
    /// Tri-state minimum stock: omitted leaves both bounds unchanged; send
    /// both `min_stock` and `max_stock` values to set them, or set both to
    /// `null` to clear the pair. Sending one side alone is `422`.
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>, example = "10")]
    pub min_stock: Option<Option<Decimal>>,
    /// Tri-state maximum stock paired with `min_stock` (>= `min_stock >= 0`).
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>, example = "20")]
    pub max_stock: Option<Option<Decimal>>,
    pub is_active: Option<bool>,
    /// Tri-state membership: omitted leaves it as stored, `null` removes the
    /// product from its group, a uuid assigns it or moves it to that group.
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<Uuid>)]
    pub group_id: Option<Option<Uuid>>,
    /// Tri-state category: omitted leaves it as stored, `null` clears it, a
    /// uuid assigns or moves the product/service to that active category.
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<Uuid>)]
    pub category_id: Option<Option<Uuid>>,
    /// Tri-state unit: omitted leaves it as stored, `null` is rejected with
    /// 422 (a product always has a unit), a uuid assigns it or moves the
    /// product to that active unit.
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<Uuid>)]
    pub unit_id: Option<Option<Uuid>>,
    /// Consent to rewriting every other variant of the group. A product in a
    /// group with `share_cost`, `share_price` or `share_category` shares one
    /// cost, sale price or category, so changing it changes its siblings too:
    /// without this flag the request is rejected with `409` and a detail
    /// naming how many variants would change. One confirmation covers every
    /// changing policy (guarded in cost -> price -> category order). Omitted
    /// means `false`.
    #[serde(default)]
    pub confirm_group_sync: bool,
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

#[derive(Deserialize, ToSchema)]
pub struct BulkPricingItemRequest {
    pub product_id: Uuid,
    /// New catalog unit cost (non-negative, at most 2 decimal places).
    #[schema(value_type = String, example = "1200.00")]
    pub cost: Decimal,
    /// Optional explicit sale price. Omitted recomputes `price` from the
    /// product's previous margin ratio (or leaves it unchanged if the product
    /// had no prior cost), except in a `share_price = true` group where an
    /// omitted price preserves the group's shared sale price (falling back to
    /// the ratio rule only when the group has no shared price yet). Pass the
    /// current sale price to update only `cost`. In a `share_price` group one
    /// named price is written to every member, including requested items
    /// without a price and inactive members; two requested items naming
    /// different prices are rejected with `422`. In a `share_cost`-only group,
    /// a single named sale price spreads only with the confirmed cost change;
    /// otherwise each sibling keeps its own margin ratio.
    #[schema(value_type = Option<String>, example = "1800.00")]
    pub price: Option<Decimal>,
    /// Consent to rewrite group siblings: a cost change in a
    /// `share_cost = true` group and/or a sale-price change in a
    /// `share_price = true` group. One confirmation covers both. Defaults to
    /// `false`.
    #[serde(default)]
    pub confirm_group_sync: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct BulkUpdatePricingRequest {
    pub items: Vec<BulkPricingItemRequest>,
}

#[derive(Serialize, ToSchema)]
pub struct BulkUpdatePricingResponse {
    /// Number of requested products updated.
    pub updated_count: usize,
    /// Number of additional group siblings synchronized (`share_cost` and/or
    /// `share_price`).
    pub synced_sibling_count: usize,
}

#[derive(Serialize, ToSchema)]
pub struct ProductSupplierCostResponse {
    pub supplier_id: Uuid,
    pub supplier_name: String,
    pub supplier_is_active: bool,
    /// Explicitly chosen default supplier for purchase orders, at most one per
    /// product. Cleared/set only through this product's supplier-costs action.
    pub is_preferred: bool,
    /// Most recent positive unit cost paid to this supplier for this product.
    #[schema(example = "1200.00")]
    pub current_cost: String,
    /// Immediately preceding distinct positive unit cost, or `null` if only one cost has been recorded.
    #[schema(example = "1000.00")]
    pub previous_cost: Option<String>,
    /// Percentage change from `previous_cost` to `current_cost`, derived on read.
    #[schema(example = "20.00")]
    pub change_percent: Option<String>,
    pub current_cost_updated_at: DateTime<Utc>,
    pub last_purchase_id: Uuid,
}

#[derive(Deserialize, ToSchema)]
pub struct SetProductSupplierCostPreferredRequest {
    /// `true` makes this supplier the product's preferred one (clearing any
    /// other preferred row atomically); `false` clears this row's flag.
    pub is_preferred: bool,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListMovementsQuery {
    pub limit: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub struct ProductGroupResponse {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    /// When true the group's variants share one cost, enforced by propagation
    /// to every member.
    pub share_cost: bool,
    /// When true the group's variants share one sale price, enforced by
    /// propagation to every member.
    pub share_price: bool,
    /// When true the group's variants share one category, enforced by
    /// propagation to every member.
    pub share_category: bool,
    pub is_active: bool,
    /// How many products belong to the group, active or not.
    pub member_count: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct ProductGroupListResponse {
    pub items: Vec<ProductGroupResponse>,
    /// Page size actually applied (the request defaults to 50, is capped at 200).
    pub limit: i64,
    /// Offset of `items[0]` in the filtered set.
    pub offset: i64,
    /// How many groups the filters match in total, ignoring the page.
    pub total: i64,
}

/// A group and its member variants.
///
/// Members reuse [`ProductResponse`], so each one carries calculated `stock`,
/// `price`, `cost` and `last_purchase_unit_cost`: the detail route is enough to
/// compare a group's variants.
#[derive(Serialize, ToSchema)]
pub struct ProductGroupDetailResponse {
    pub group: ProductGroupResponse,
    /// Every member, inactive ones included, ordered by name then id.
    pub members: Vec<ProductResponse>,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateProductGroupRequest {
    pub name: String,
    pub description: Option<String>,
    #[serde(default)]
    pub share_cost: bool,
    #[serde(default)]
    pub share_price: bool,
    #[serde(default)]
    pub share_category: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateProductGroupRequest {
    pub name: Option<String>,
    /// `null` leaves the description as it is, never clears it.
    pub description: Option<String>,
    pub share_cost: Option<bool>,
    pub share_price: Option<bool>,
    pub share_category: Option<bool>,
    pub is_active: Option<bool>,
    /// Optional unifying cost. Every member, inactive ones included, receives
    /// it and keeps its own margin ratio in its sale price, unless the group
    /// also has `share_price` on, in which case the shared sale price is
    /// preserved. Rejected with `422` when the resulting `share_cost` is
    /// `false`: a cost nothing keeps in step is not a policy.
    #[schema(value_type = Option<String>, example = "1000.00")]
    pub cost: Option<Decimal>,
    /// Optional unifying sale price. Every member, inactive ones included,
    /// receives it. Rejected with `422` when the resulting `share_price` is
    /// `false`: a price nothing keeps in step is not a policy.
    #[schema(value_type = Option<String>, example = "1500.00")]
    pub price: Option<Decimal>,
    /// Optional unifying category. Every member, inactive ones included,
    /// receives it. Rejected with `422` when the resulting `share_category` is
    /// `false` (a category nothing keeps in step is not a policy) and when the
    /// category is inactive (a category has an active state, a cost does not).
    pub category_id: Option<Uuid>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListProductGroupsQuery {
    /// Matches the group name, case-insensitively.
    pub search: Option<String>,
    /// Include deactivated groups. Absent, the list shows only active ones.
    #[serde(default)]
    pub include_inactive: bool,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub struct CategoryResponse {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub is_active: bool,
    /// How many products and services belong to the category, active or not.
    pub product_count: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct CategoryListResponse {
    pub items: Vec<CategoryResponse>,
    /// Page size actually applied (defaults to 50, capped at 200).
    pub limit: i64,
    /// Offset of `items[0]` in the filtered set.
    pub offset: i64,
    /// How many categories the filters match in total, ignoring the page.
    pub total: i64,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateCategoryRequest {
    pub name: String,
    pub description: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateCategoryRequest {
    pub name: Option<String>,
    /// Absent leaves the description unchanged; `null` or blank clears it.
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>)]
    pub description: Option<Option<String>>,
    pub is_active: Option<bool>,
}

#[derive(Serialize, ToSchema)]
pub struct ProductUnitResponse {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub allows_fractional: bool,
    pub is_active: bool,
    /// How many products carry this unit, active or not.
    pub product_count: i64,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateProductUnitRequest {
    #[schema(example = "bag")]
    pub code: String,
    #[schema(example = "Bag")]
    pub name: String,
    #[serde(default)]
    pub allows_fractional: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateProductUnitRequest {
    pub name: Option<String>,
    pub is_active: Option<bool>,
    /// Fixed at creation: sending it is rejected with 422.
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>)]
    pub code: Option<Option<String>>,
    /// Fixed at creation: sending it is rejected with 422.
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<bool>)]
    pub allows_fractional: Option<Option<bool>>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListProductUnitsQuery {
    /// Include deactivated units. Absent, the list shows only active ones.
    #[serde(default)]
    pub include_inactive: bool,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListCategoriesQuery {
    /// Matches the category name, case-insensitively.
    pub search: Option<String>,
    /// Include deactivated categories. Absent, the list shows only active ones.
    #[serde(default)]
    pub include_inactive: bool,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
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

    let (items, total) = service::list_products_filtered(
        &state.pool,
        query.kind,
        query.include_inactive,
        query.search.as_deref(),
        query.group_id,
        query.category_id,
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

/// Group-aware catalog search.
///
/// A hit is a catalog item, not a row: a group name and a variant name, SKU, or
/// barcode all surface the group with its equivalent variants, each carrying
/// calculated stock, so an operator can pick an in-stock alternative in one
/// step. A standalone catalog item is its own hit and carries no members.
///
/// `kind` and `include_inactive` are the catalogue's own filters: `kind` narrows
/// to products or services, and `include_inactive` offers deactivated items too.
/// `kind=service` never returns a group, because a group hit is made of product
/// variants. Absent both, only active groups and active items are returned, and
/// `members` lists active variants only. `total` counts every match, not the
/// page.
#[utoipa::path(
    get,
    operation_id = "catalog_search_products",
    path = "/api/v1/products/search",
    tag = "catalog",
    params(SearchCatalogQuery),
    responses(
        (status = 200, description = "Matched catalog items with their equivalents", body = CatalogSearchResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn search_products(
    State(state): State<AppState>,
    _user: AuthUser,
    AppQuery(query): AppQuery<SearchCatalogQuery>,
) -> Result<Json<CatalogSearchResponse>, AppError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);

    let (items, total) = service::search_catalog(
        &state.pool,
        query.kind,
        query.include_inactive,
        query.search.as_deref(),
        limit,
        offset,
    )
    .await?;

    Ok(Json(CatalogSearchResponse {
        items: items.into_iter().map(to_catalog_item_response).collect(),
        total,
    }))
}

/// Create a product or service.
///
/// A service does not track stock: `min_stock` and `max_stock` are rejected
/// with 422. For a product they are a paired setting: both null or both
/// present, with `max_stock >= min_stock >= 0`.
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
        (status = 409, description = "SKU or barcode is already in use", body = crate::openapi::Problem,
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
    let id = service::create_product_with_relations_and_unit(
        &state.pool,
        CreateProductInput {
            kind: body.kind,
            sku: body.sku,
            barcode: body.barcode,
            name: body.name,
            description: body.description,
            cost: body.cost,
            price: body.price,
            markup_percent: body.markup_percent,
            min_stock: body.min_stock,
            max_stock: body.max_stock,
        },
        body.group_id,
        body.category_id,
        body.unit_id,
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
///
/// A cost edit inside a group with `share_cost = true`, a sale price change
/// (supplied by `price`, derived by `markup_percent`, or moved by a cost edit's
/// ratio) inside a group with `share_price = true`, or a category edit inside a
/// group with `share_category = true` is a group write: it needs
/// `confirm_group_sync`. Without it the request is rejected with `409` and a
/// detail naming how many variants would be updated. When several policies
/// change in one save, one confirmation covers all of them and the guards run
/// in cost -> price -> category order.
///
/// Moving the product into a group that already shares a cost, a price or a
/// category inherits it when the field is omitted, and rejects a conflicting
/// explicit value with `422` unless `confirm_group_sync` unifies the whole
/// target group. A group that shares no category is one of those values:
/// joining it with a category diverges, and an explicit `category_id: null`
/// states a clear rather than the omission that would inherit.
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
        (status = 409, description = "SKU or barcode is already in use, a shared cost, price or category change needs confirm_group_sync, or the group changed concurrently", body = crate::openapi::Problem,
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
    service::update_product_with_relations_and_unit(
        &state.pool,
        id,
        UpdateProductInput {
            sku: body.sku,
            barcode: body.barcode,
            name: body.name,
            description: body.description,
            cost: body.cost,
            price: body.price,
            markup_percent: body.markup_percent,
            min_stock: body.min_stock,
            max_stock: body.max_stock,
            is_active: body.is_active,
        },
        body.group_id,
        body.category_id,
        body.unit_id,
        body.confirm_group_sync,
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

/// Update cost and optionally sale price for multiple products in one atomic
/// transaction.
///
/// Reuses the same margin-ratio and shared-policy group synchronization rules
/// as single-product updates. A `share_price` group expands and updates every
/// member, inactive ones included: one named sale price reaches every member
/// even when only the price changes relative to cost, no named price preserves
/// the group's current shared price (falling back to the margin-ratio rule only
/// when the group has no shared price yet), and a `share_cost` propagation
/// carries that shared price instead of recomputing sibling margins. A
/// `share_cost`-only group keeps the baseline rule: a single named price
/// spreads with a confirmed cost change, while conflicting prices or no named
/// price keep each sibling's margin ratio. Rejects conflicting costs or prices
/// within the same shared group (`422`) and unconfirmed sibling price or cost
/// rewrites (`409`).
#[utoipa::path(
    post,
    operation_id = "catalog_bulk_update_pricing",
    path = "/api/v1/products/bulk-pricing",
    tag = "catalog",
    request_body = BulkUpdatePricingRequest,
    responses(
        (status = 200, description = "Pricing updated atomically", body = BulkUpdatePricingResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "One or more products were not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Unconfirmed group sync or concurrent group change", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Empty batch, duplicate product, invalid money value, or conflicting group costs or prices", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn bulk_update_pricing(
    State(state): State<AppState>,
    _user: AuthUser,
    AppJson(body): AppJson<BulkUpdatePricingRequest>,
) -> Result<Json<BulkUpdatePricingResponse>, AppError> {
    let items = body
        .items
        .into_iter()
        .map(|item| BulkPricingItemInput {
            product_id: item.product_id,
            cost: item.cost,
            price: item.price,
            confirm_group_sync: item.confirm_group_sync,
        })
        .collect();
    let result = service::bulk_update_pricing(&state.pool, items).await?;
    Ok(Json(BulkUpdatePricingResponse {
        updated_count: result.updated_count,
        synced_sibling_count: result.synced_sibling_count,
    }))
}

/// List recorded per-supplier cost history (previous and current positive unit
/// cost) for this product from completed purchases.
#[utoipa::path(
    get,
    operation_id = "catalog_list_product_supplier_costs",
    path = "/api/v1/products/{id}/supplier-costs",
    tag = "catalog",
    params(("id" = Uuid, Path, description = "Product ID")),
    responses(
        (status = 200, description = "Per-supplier cost history for this product", body = Vec<ProductSupplierCostResponse>),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_product_supplier_costs(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<Vec<ProductSupplierCostResponse>>, AppError> {
    let rows = service::list_product_supplier_costs(&state.pool, id).await?;
    let items = rows
        .into_iter()
        .map(to_product_supplier_cost_response)
        .collect();
    Ok(Json(items))
}

/// Explicitly set or clear the preferred supplier flag for one product-supplier
/// cost row. Setting `true` atomically clears any other preferred row for the
/// product, preserving the one-preferred-supplier invariant. `404` when the
/// product-supplier cost row does not exist.
#[utoipa::path(
    patch,
    operation_id = "catalog_set_product_supplier_cost_preferred",
    path = "/api/v1/products/{id}/supplier-costs/{supplier_id}",
    tag = "catalog",
    params(
        ("id" = Uuid, Path, description = "Product ID"),
        ("supplier_id" = Uuid, Path, description = "Supplier ID"),
    ),
    request_body = SetProductSupplierCostPreferredRequest,
    responses(
        (status = 200, description = "Updated per-supplier cost preference", body = ProductSupplierCostResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Product-supplier cost row not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn set_product_supplier_cost_preferred(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath((id, supplier_id)): AppPath<(Uuid, Uuid)>,
    AppJson(body): AppJson<SetProductSupplierCostPreferredRequest>,
) -> Result<Json<ProductSupplierCostResponse>, AppError> {
    let row = service::set_product_supplier_cost_preferred(
        &state.pool,
        id,
        supplier_id,
        body.is_preferred,
    )
    .await?;
    Ok(Json(to_product_supplier_cost_response(row)))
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

// --- Product group handlers ---------------------------------------------

/// List product groups with their member counts.
///
/// A group is a name above a set of variants: the member count is what tells a
/// client whether the group is already in use.
#[utoipa::path(
    get,
    operation_id = "catalog_list_product_groups",
    path = "/api/v1/product-groups",
    tag = "catalog",
    params(ListProductGroupsQuery),
    responses(
        (status = 200, description = "Group page", body = ProductGroupListResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_product_groups(
    State(state): State<AppState>,
    _user: AuthUser,
    AppQuery(query): AppQuery<ListProductGroupsQuery>,
) -> Result<Json<ProductGroupListResponse>, AppError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);

    let (items, total) = service::list_groups(
        &state.pool,
        query.include_inactive,
        query.search.as_deref(),
        limit,
        offset,
    )
    .await?;

    Ok(Json(ProductGroupListResponse {
        items: items.iter().map(to_group_response).collect(),
        limit,
        offset,
        total,
    }))
}

/// Create a product group.
///
/// A product can belong to one group at a time; creating a group does not move
/// any product into it.
#[utoipa::path(
    post,
    operation_id = "catalog_create_product_group",
    path = "/api/v1/product-groups",
    tag = "catalog",
    request_body = CreateProductGroupRequest,
    responses(
        (status = 201, description = "Group created", body = ProductGroupResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn create_product_group(
    State(state): State<AppState>,
    _user: AuthUser,
    AppJson(body): AppJson<CreateProductGroupRequest>,
) -> Result<(StatusCode, Json<ProductGroupResponse>), AppError> {
    let group = service::create_group(
        &state.pool,
        CreateGroupInput {
            name: body.name,
            description: body.description,
            share_cost: body.share_cost,
            share_price: body.share_price,
            share_category: body.share_category,
        },
    )
    .await?;

    Ok((StatusCode::CREATED, Json(to_group_response(&group))))
}

/// Group details with its member variants.
///
/// Members carry calculated `stock`, `price`, `cost` and
/// `last_purchase_unit_cost`, so the operator can compare equivalents in one
/// request. Inactive members are listed too.
#[utoipa::path(
    get,
    operation_id = "catalog_get_product_group",
    path = "/api/v1/product-groups/{id}",
    tag = "catalog",
    params(("id" = Uuid, Path, description = "Product group ID")),
    responses(
        (status = 200, description = "Group and its members", body = ProductGroupDetailResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_product_group(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<ProductGroupDetailResponse>, AppError> {
    let detail = service::get_group_detail(&state.pool, id).await?;
    Ok(Json(ProductGroupDetailResponse {
        group: to_group_response(&detail.group),
        members: detail.members.into_iter().map(to_response).collect(),
    }))
}

/// Update only the fields sent.
///
/// Enabling `share_cost` on members whose costs disagree is rejected with `422`
/// unless the request also sends the `cost` that unifies them. Members with no
/// cost recorded are unified by that cost and never block it.
///
/// `share_price` mirrors that rule with the unifying `price`: divergent
/// non-null member prices reject enabling with `422`, a unifying price
/// rewrites every member including inactive ones, and members with no prior
/// price adopt it. Disabling `share_price` rewrites nothing. A `price` without
/// the resulting `share_price` is `422`.
///
/// `share_category` works the same way with the unifying `category_id`, which
/// must name an active category, with one difference: a member that carries no
/// category does not agree with one that does, so `[A, none]` needs the target
/// too. A group whose members all carry none shares that "none", so enabling it
/// needs no target and writes no row.
#[utoipa::path(
    patch,
    operation_id = "catalog_update_product_group",
    path = "/api/v1/product-groups/{id}",
    tag = "catalog",
    params(("id" = Uuid, Path, description = "Product group ID")),
    request_body = UpdateProductGroupRequest,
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
async fn update_product_group(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<UpdateProductGroupRequest>,
) -> Result<StatusCode, AppError> {
    service::update_group(
        &state.pool,
        id,
        UpdateGroupInput {
            name: body.name,
            description: body.description,
            share_cost: body.share_cost,
            share_price: body.share_price,
            share_category: body.share_category,
            is_active: body.is_active,
            cost: body.cost,
            price: body.price,
            category_id: body.category_id,
        },
    )
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// Soft deactivate a group. Idempotent, and never deletes: a product keeps its
/// group history.
///
/// Products already in the group keep their membership; an inactive group
/// simply cannot receive new ones.
#[utoipa::path(
    post,
    operation_id = "catalog_deactivate_product_group",
    path = "/api/v1/product-groups/{id}/deactivate",
    tag = "catalog",
    params(("id" = Uuid, Path, description = "Product group ID")),
    responses(
        (status = 204, description = "Deactivated"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn deactivate_product_group(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<StatusCode, AppError> {
    service::deactivate_group(&state.pool, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// --- Category handlers --------------------------------------------------

/// List product categories with their product counts.
#[utoipa::path(
    get,
    operation_id = "catalog_list_categories",
    path = "/api/v1/categories",
    tag = "catalog",
    params(ListCategoriesQuery),
    responses(
        (status = 200, description = "Category page", body = CategoryListResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_categories(
    State(state): State<AppState>,
    _user: AuthUser,
    AppQuery(query): AppQuery<ListCategoriesQuery>,
) -> Result<Json<CategoryListResponse>, AppError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);

    let (items, total) = service::list_categories(
        &state.pool,
        query.include_inactive,
        query.search.as_deref(),
        limit,
        offset,
    )
    .await?;

    Ok(Json(CategoryListResponse {
        items: items.iter().map(to_category_response).collect(),
        limit,
        offset,
        total,
    }))
}

/// Create a product category.
///
/// Category names are unique case-insensitively across active and inactive
/// categories so reactivation can never collide.
#[utoipa::path(
    post,
    operation_id = "catalog_create_category",
    path = "/api/v1/categories",
    tag = "catalog",
    request_body = CreateCategoryRequest,
    responses(
        (status = 201, description = "Category created", body = CategoryResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Category name already in use", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn create_category(
    State(state): State<AppState>,
    _user: AuthUser,
    AppJson(body): AppJson<CreateCategoryRequest>,
) -> Result<(StatusCode, Json<CategoryResponse>), AppError> {
    let category = service::create_category(
        &state.pool,
        CreateCategoryInput {
            name: body.name,
            description: body.description,
        },
    )
    .await?;

    Ok((StatusCode::CREATED, Json(to_category_response(&category))))
}

/// Fetch a single category with its product count.
#[utoipa::path(
    get,
    operation_id = "catalog_get_category",
    path = "/api/v1/categories/{id}",
    tag = "catalog",
    params(("id" = Uuid, Path, description = "Category ID")),
    responses(
        (status = 200, description = "Category details", body = CategoryResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_category(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<CategoryResponse>, AppError> {
    let category = service::get_category(&state.pool, id).await?;
    Ok(Json(to_category_response(&category)))
}

/// Update only the fields sent.
///
/// Sending `description: null` clears the description; omitting it leaves it
/// unchanged. Sending `is_active: true` reactivates a deactivated category.
#[utoipa::path(
    patch,
    operation_id = "catalog_update_category",
    path = "/api/v1/categories/{id}",
    tag = "catalog",
    params(("id" = Uuid, Path, description = "Category ID")),
    request_body = UpdateCategoryRequest,
    responses(
        (status = 204, description = "Updated"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Category name already in use", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn update_category(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<UpdateCategoryRequest>,
) -> Result<StatusCode, AppError> {
    service::update_category(
        &state.pool,
        id,
        UpdateCategoryInput {
            name: body.name,
            description: body.description,
            is_active: body.is_active,
        },
    )
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// Soft deactivate a category. Idempotent, and never deletes: existing products
/// keep their category assignment, while new assignments to an inactive
/// category are rejected.
#[utoipa::path(
    post,
    operation_id = "catalog_deactivate_category",
    path = "/api/v1/categories/{id}/deactivate",
    tag = "catalog",
    params(("id" = Uuid, Path, description = "Category ID")),
    responses(
        (status = 204, description = "Deactivated"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn deactivate_category(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<StatusCode, AppError> {
    service::deactivate_category(&state.pool, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// --- Product unit handlers ------------------------------------------------

/// List every product unit with its product count.
///
/// The whole collection in one response (no pagination, no search, no
/// total), in the shape `/wallets` and `/payment-methods` already return:
/// a shop manages a handful of units and the drawer needs all of them.
#[utoipa::path(
    get,
    operation_id = "catalog_list_product_units",
    path = "/api/v1/product-units",
    tag = "catalog",
    params(ListProductUnitsQuery),
    responses(
        (status = 200, description = "All product units", body = Vec<ProductUnitResponse>),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_product_units(
    State(state): State<AppState>,
    _user: AuthUser,
    AppQuery(query): AppQuery<ListProductUnitsQuery>,
) -> Result<Json<Vec<ProductUnitResponse>>, AppError> {
    let units = service::list_units(&state.pool, query.include_inactive).await?;
    Ok(Json(units.iter().map(to_unit_response).collect()))
}

/// Create a product unit.
///
/// `code` and `name` are unique case-insensitively across active and
/// inactive units so reactivation can never collide. `code` and
/// `allows_fractional` are fixed by this call and cannot change afterwards.
#[utoipa::path(
    post,
    operation_id = "catalog_create_product_unit",
    path = "/api/v1/product-units",
    tag = "catalog",
    request_body = CreateProductUnitRequest,
    responses(
        (status = 201, description = "Unit created", body = ProductUnitResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Unit code or name already in use", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn create_product_unit(
    State(state): State<AppState>,
    _user: AuthUser,
    AppJson(body): AppJson<CreateProductUnitRequest>,
) -> Result<(StatusCode, Json<ProductUnitResponse>), AppError> {
    let unit = service::create_unit(
        &state.pool,
        CreateUnitInput {
            code: body.code,
            name: body.name,
            allows_fractional: body.allows_fractional,
        },
    )
    .await?;

    Ok((StatusCode::CREATED, Json(to_unit_response(&unit))))
}

/// Fetch a single product unit with its product count.
#[utoipa::path(
    get,
    operation_id = "catalog_get_product_unit",
    path = "/api/v1/product-units/{id}",
    tag = "catalog",
    params(("id" = Uuid, Path, description = "Unit ID")),
    responses(
        (status = 200, description = "Unit details", body = ProductUnitResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_product_unit(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<ProductUnitResponse>, AppError> {
    let unit = service::get_unit(&state.pool, id).await?;
    Ok(Json(to_unit_response(&unit)))
}

/// Update only the fields sent.
///
/// `code` and `allows_fractional` are fixed at creation: sending either is
/// rejected with 422. Deactivating the seeded `unit` fallback is a 409,
/// through the same guard as `POST /{id}/deactivate`. Sending
/// `is_active: true` reactivates a deactivated unit.
#[utoipa::path(
    patch,
    operation_id = "catalog_update_product_unit",
    path = "/api/v1/product-units/{id}",
    tag = "catalog",
    params(("id" = Uuid, Path, description = "Unit ID")),
    request_body = UpdateProductUnitRequest,
    responses(
        (status = 204, description = "Updated"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Unit name already in use, or the unit fallback being deactivated", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn update_product_unit(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<UpdateProductUnitRequest>,
) -> Result<StatusCode, AppError> {
    service::update_unit(
        &state.pool,
        id,
        UpdateUnitInput {
            name: body.name,
            is_active: body.is_active,
            code: body.code,
            allows_fractional: body.allows_fractional,
        },
    )
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// Soft deactivate a product unit. Idempotent, and never deletes: existing
/// products keep their unit assignment, while new assignments to an
/// inactive unit are rejected. The seeded `unit` fallback cannot be
/// deactivated (409).
#[utoipa::path(
    post,
    operation_id = "catalog_deactivate_product_unit",
    path = "/api/v1/product-units/{id}/deactivate",
    tag = "catalog",
    params(("id" = Uuid, Path, description = "Unit ID")),
    responses(
        (status = 204, description = "Deactivated"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "The unit fallback cannot be deactivated", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn deactivate_product_unit(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<StatusCode, AppError> {
    service::deactivate_unit(&state.pool, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// --- Conversions --------------------------------------------------------

use crate::money::{cost_change_percent, format_money, format_percent, format_quantity};

fn to_response(item: model::ProductWithStock) -> ProductResponse {
    let low_stock = model::is_low_stock(&item.product, item.stock);
    let markup_percent = item.product.markup_percent();

    ProductResponse {
        id: item.product.id,
        kind: item.product.kind,
        sku: item.product.sku,
        barcode: item.product.barcode,
        name: item.product.name,
        description: item.product.description,
        cost: item.product.cost.map(format_money),
        price: item.product.price.map(format_money),
        markup_percent: markup_percent.map(format_percent),
        min_stock: item.product.min_stock.map(format_quantity),
        max_stock: item.product.max_stock.map(format_quantity),
        stock: item.stock.map(format_quantity),
        low_stock,
        last_purchase_unit_cost: item.last_purchase_unit_cost.map(format_money),
        group_id: item.product.group_id,
        group: item.group,
        category_id: item.product.category_id,
        category: item.category,
        unit_id: item.product.unit_id,
        unit: item.unit,
        is_active: item.product.is_active,
        created_at: item.product.created_at,
        updated_at: item.product.updated_at,
    }
}

fn to_product_supplier_cost_response(row: ProductSupplierCostRow) -> ProductSupplierCostResponse {
    let change_percent = row
        .previous_cost
        .and_then(|prev| cost_change_percent(prev, row.current_cost))
        .map(format_percent);
    ProductSupplierCostResponse {
        supplier_id: row.supplier_id,
        supplier_name: row.supplier_name,
        supplier_is_active: row.supplier_is_active,
        is_preferred: row.is_preferred,
        current_cost: format_money(row.current_cost),
        previous_cost: row.previous_cost.map(format_money),
        change_percent,
        current_cost_updated_at: row.current_cost_updated_at,
        last_purchase_id: row.last_purchase_id,
    }
}

fn to_group_response(item: &model::ProductGroupWithMemberCount) -> ProductGroupResponse {
    ProductGroupResponse {
        id: item.group.id,
        name: item.group.name.clone(),
        description: item.group.description.clone(),
        share_cost: item.group.share_cost,
        share_price: item.group.share_price,
        share_category: item.group.share_category,
        is_active: item.group.is_active,
        member_count: item.member_count,
        created_at: item.group.created_at,
        updated_at: item.group.updated_at,
    }
}

fn to_unit_response(item: &model::ProductUnitWithProductCount) -> ProductUnitResponse {
    ProductUnitResponse {
        id: item.unit.id,
        code: item.unit.code.clone(),
        name: item.unit.name.clone(),
        allows_fractional: item.unit.allows_fractional,
        is_active: item.unit.is_active,
        product_count: item.product_count,
    }
}

fn to_category_response(item: &model::CategoryWithProductCount) -> CategoryResponse {
    CategoryResponse {
        id: item.category.id,
        name: item.category.name.clone(),
        description: item.category.description.clone(),
        is_active: item.category.is_active,
        product_count: item.product_count,
        created_at: item.category.created_at,
        updated_at: item.category.updated_at,
    }
}

/// A search hit, flattened into the response contract.
///
/// The members go through the product builder, so they carry the same
/// `group_id`/`group` and calculated stock as the group detail members.
fn to_catalog_item_response(item: model::CatalogItem) -> CatalogItemResponse {
    CatalogItemResponse {
        kind: item.kind,
        group: item.group,
        product: item.product.map(to_response),
        matched_product_id: item.matched_product_id,
        members: item.members.into_iter().map(to_response).collect(),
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
        operator: row.operator,
        source: row.source,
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
            CatalogError::BarcodeTaken => {
                AppError::Conflict("the barcode is already in use".to_string())
            }
            CatalogError::CategoryNameTaken => {
                AppError::Conflict("the category name is already in use".to_string())
            }
            CatalogError::UnitCodeTaken => {
                AppError::Conflict("the unit code is already in use".to_string())
            }
            CatalogError::UnitNameTaken => {
                AppError::Conflict("the unit name is already in use".to_string())
            }
            CatalogError::UnitIsFallback => {
                AppError::Conflict("the fallback unit cannot be deactivated".to_string())
            }
            CatalogError::NotFound => AppError::NotFound,
            CatalogError::InsufficientStock {
                available,
                requested,
            } => AppError::Conflict(format!(
                "insufficient stock: available {}, requested {}",
                format_quantity(available),
                format_quantity(requested)
            )),
            CatalogError::GroupSyncNotConfirmed { siblings } => AppError::Conflict(format!(
                "this edit changes the shared cost of {siblings} other group variant(s): \
                 resend with confirm_group_sync to update them all"
            )),
            CatalogError::GroupPriceSyncNotConfirmed { siblings } => AppError::Conflict(format!(
                "this edit changes the shared price of {siblings} other group variant(s): \
                 resend with confirm_group_sync to update them all"
            )),
            CatalogError::GroupCategorySyncNotConfirmed { siblings } => {
                AppError::Conflict(format!(
                    "this edit changes the shared category of {siblings} other group variant(s): \
                     resend with confirm_group_sync to update them all"
                ))
            }
            CatalogError::GroupChangedConcurrently => AppError::Conflict(
                "the product group changed concurrently; retry the request".into(),
            ),
            CatalogError::FractionalHistoryUnit { unit } => AppError::Conflict(format!(
                "the unit {unit} does not allow fractions and this product already has fractional quantities"
            )),
            CatalogError::QuantityRuleConflict => {
                AppError::Conflict(crate::error::QUANTITY_RULE_CONFLICT_MESSAGE.into())
            }
            CatalogError::Internal(repo) => AppError::Internal(repo.to_string()),
        }
    }
}
