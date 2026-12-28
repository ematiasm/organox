//! Purchases HTTP handlers.
//!
//! Mirrors `sales/handlers.rs`: the draft lives on the server, each item
//! mutation returns the recalculated full purchase, and completion writes
//! stock inflows and wallet outflows atomically.

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::AppState;
use crate::auth::AuthUser;
use crate::error::AppError;
use crate::extract::{AppJson, AppPath, AppQuery};
use crate::http::present_option;
use crate::purchases::model::{
    CostChangeDirection, Purchase, PurchaseCostChangeGroupSync, PurchasePaymentInput,
    PurchaseStatus,
};
use crate::purchases::service::{self, PurchaseError};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/purchases/draft", post(open_draft))
        .route("/purchases", get(list_purchases))
        .route("/purchases/{id}", get(get_purchase))
        .route("/purchases/{id}/pdf", get(get_purchase_pdf))
        .route("/purchases/{id}/supplier", put(set_purchase_supplier))
        .route("/purchases/{id}/date", put(set_purchase_date))
        .route("/purchases/{id}/due-date", put(set_purchase_due_date))
        .route(
            "/purchases/{id}/external-reference",
            put(set_purchase_external_reference),
        )
        .route("/purchases/{id}/items", post(add_item))
        .route(
            "/purchases/{id}/items/{product_id}",
            put(set_item).delete(remove_item),
        )
        .route("/purchases/{id}/complete", post(complete_purchase))
        .route("/purchases/{id}/cancel", post(cancel_purchase))
}

// --- DTOs ---------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct PurchaseItemResponse {
    pub product_id: Uuid,
    /// Product name: live while the purchase is a draft, the frozen snapshot
    /// once closed so a later catalog rename changes nothing.
    pub product_name: String,
    /// Product SKU: live while the purchase is a draft, the frozen snapshot
    /// once closed (`null` when the product had no SKU at completion).
    pub product_sku: Option<String>,
    /// Product unit code: live while the purchase is a draft, the frozen
    /// snapshot once closed so a later unit change changes nothing.
    pub unit_code: String,
    /// Current catalog unit cost (`products.cost`), or `null` when unset.
    #[schema(value_type = Option<String>, example = "100.00")]
    pub catalog_cost: Option<String>,
    #[schema(value_type = String, example = "10")]
    pub quantity: String,
    #[schema(value_type = String, example = "125.50")]
    pub unit_cost: String,
    #[schema(value_type = String, example = "1255.00")]
    pub subtotal: String,
}

/// One tender paid at purchase completion: the method used, the wallet the
/// money left, how much, and optional reference/note. A purchase can have
/// several; a draft has none.
#[derive(Serialize, ToSchema)]
pub struct PurchasePaymentResponse {
    pub payment_method_id: Uuid,
    pub payment_method_name: String,
    pub wallet_id: Uuid,
    pub wallet_name: String,
    /// Money with two decimals.
    #[schema(value_type = String, example = "1255.00")]
    pub amount: String,
    /// Optional external payment reference recorded for this tender.
    pub reference_number: Option<String>,
    /// Optional tender-level note recorded for this tender.
    pub note: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct PurchaseResponse {
    pub id: Uuid,
    pub status: PurchaseStatus,
    /// Sequential human-readable document number assigned at completion; `null` while draft.
    pub doc_number: Option<i64>,
    pub items: Vec<PurchaseItemResponse>,
    #[schema(value_type = String, example = "1255.00")]
    pub total: String,
    pub item_count: usize,
    pub supplier_id: Option<Uuid>,
    /// Live registry name while draft; frozen snapshot once completed.
    pub supplier_name: Option<String>,
    /// The live registry tax ID while the purchase is a draft; the snapshot
    /// frozen at completion once closed, so a later edit never leaks onto the
    /// purchase. `null` for suppliers without a tax ID.
    pub supplier_tax_id: Option<String>,
    /// Business/invoice date (`YYYY-MM-DD`).
    pub purchase_date: NaiveDate,
    /// Optional payment due date (`YYYY-MM-DD`).
    pub due_date: Option<NaiveDate>,
    pub note: Option<String>,
    /// Reference to the document the supplier issued (invoice or receipt
    /// number). Optional and duplicable.
    pub external_reference: Option<String>,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    /// Public operator attribution for the purchase: the user who completed it,
    /// or its creator while it is still a draft. `null` when that user row is gone.
    pub operator: Option<crate::auth::ActorRef>,
    /// Tenders paid from wallets at completion, ordered by `payment_tenders.line_no`.
    pub payments: Vec<PurchasePaymentResponse>,
    /// Portion of the total charged to the supplier's account instead of paid
    /// upfront from wallets; `"0.00"` unless the purchase used the account.
    /// `Σ payments + on_account == total` for a completed purchase.
    #[schema(value_type = String, example = "0.00")]
    pub on_account: String,
    /// Operational payment header ID created at completion when upfront tenders
    /// were paid; `null` for drafts, zero-total purchases, or 100% on-account purchases.
    pub payment_id: Option<Uuid>,
    /// Sequential operational payment document number assigned at completion;
    /// `null` when no operational payment was recorded.
    pub payment_doc_number: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub struct PurchaseListResponse {
    pub items: Vec<PurchaseResponse>,
    pub limit: i64,
    pub offset: i64,
    pub total: i64,
}

#[derive(Serialize, ToSchema)]
pub struct PurchaseDraftResponse {
    pub id: Uuid,
    /// `true` if the operator's existing open draft was reused.
    pub reused: bool,
}

#[derive(Serialize, ToSchema)]
pub struct PurchaseCostChangeResponse {
    pub product_id: Uuid,
    pub product_name: String,
    pub product_sku: Option<String>,
    /// Catalog cost before this purchase, or `null` when the product had no cost.
    #[schema(example = "100.00")]
    pub current_cost: Option<String>,
    /// Positive unit cost recorded on the completed purchase line.
    #[schema(example = "120.00")]
    pub new_cost: String,
    /// Percentage difference between `current_cost` and `new_cost`, or `null` when `current_cost` was absent or zero.
    #[schema(example = "20.00")]
    pub change_percent: Option<String>,
    pub direction: CostChangeDirection,
    /// Current catalog sale price before any operator update.
    #[schema(example = "150.00")]
    pub current_price: Option<String>,
    /// Suggested sale price preserving the product's existing margin ratio (unchanged for initial/zero catalog cost).
    #[schema(example = "180.00")]
    pub suggested_price: Option<String>,
    /// Immediately preceding distinct cost recorded for this product with this supplier, if any.
    #[schema(example = "95.00")]
    pub supplier_previous_cost: Option<String>,
    /// Present when updating this product's cost synchronizes siblings in a
    /// group with `share_cost` or `share_price` on.
    pub group_sync: Option<PurchaseCostChangeGroupSync>,
}

#[derive(Serialize, ToSchema)]
pub struct CompletedPurchaseResponse {
    pub purchase_id: Uuid,
    /// Sequential human-readable document number assigned at completion.
    pub doc_number: i64,
    #[schema(value_type = String, example = "1255.00")]
    pub total: String,
    pub movement_ids: Vec<Uuid>,
    pub payment_movement_ids: Vec<Uuid>,
    /// Operational payment header ID created when upfront tenders were paid;
    /// `null` for zero-total or 100% on-account purchases.
    pub payment_id: Option<Uuid>,
    /// Sequential operational payment document number assigned at completion;
    /// `null` when no operational payment was recorded.
    pub payment_doc_number: Option<i64>,
    /// Unapplied supplier advance credit automatically allocated to this
    /// purchase upon completion (`"0.00"` when none applied).
    #[schema(value_type = String, example = "0.00")]
    pub credit_applied: String,
    pub completed_at: DateTime<Utc>,
    /// Completed lines with positive `unit_cost` whose cost differs from the
    /// product's current catalog cost (`products.cost`).
    pub cost_changes: Vec<PurchaseCostChangeResponse>,
}

/// Attaches a supplier to the draft, or clears it.
///
/// `supplier_id` must be present: clearing is an explicit `null`, and an
/// omitted field is rejected (`422`) instead of detaching the supplier silently.
#[derive(Deserialize, ToSchema)]
pub struct SetPurchaseSupplierRequest {
    /// Supplier to attach to the draft, or `null` to clear it.
    #[serde(default, deserialize_with = "present_option")]
    #[schema(value_type = Option<Uuid>)]
    pub supplier_id: Option<Option<Uuid>>,
}

/// Updates the business/invoice date on a draft purchase.
#[derive(Deserialize, ToSchema)]
pub struct SetPurchaseDateRequest {
    /// Business/invoice date (`YYYY-MM-DD`).
    pub purchase_date: NaiveDate,
}

/// Sets or clears the payment due date on a draft purchase.
#[derive(Deserialize, ToSchema)]
pub struct SetPurchaseDueDateRequest {
    /// Payment due date (`YYYY-MM-DD`), or `null` to clear it.
    pub due_date: Option<NaiveDate>,
}

/// Sets or clears the supplier's own document reference on a draft purchase.
#[derive(Deserialize, ToSchema)]
pub struct SetPurchaseExternalReferenceRequest {
    /// Reference printed on the supplier's document, or `null` to clear it.
    /// Trimmed and bounded; a blank string also clears it.
    pub external_reference: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct AddPurchaseItemRequest {
    pub product_id: Uuid,
    #[schema(value_type = String, example = "10")]
    pub quantity: Decimal,
    #[schema(value_type = String, example = "125.50")]
    pub unit_cost: Decimal,
}

#[derive(Deserialize, ToSchema)]
pub struct SetPurchaseItemRequest {
    #[schema(value_type = String, example = "10")]
    pub quantity: Decimal,
    #[schema(value_type = String, example = "125.50")]
    pub unit_cost: Decimal,
}

#[derive(Deserialize, ToSchema)]
pub struct PurchasePaymentRequest {
    pub payment_method_id: Uuid,
    #[schema(value_type = String, example = "1255.00")]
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
pub struct CompletePurchaseRequest {
    #[serde(default)]
    pub payments: Vec<PurchasePaymentRequest>,
    /// Optional idempotency key for retry safety. Trimmed; blank strings or a
    /// key longer than 100 characters are rejected with 422. Repeating the
    /// same key on this completed purchase returns the original completion
    /// with 200 and writes nothing.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Portion of the purchase total charged to the supplier's account instead
    /// of paid upfront from a wallet (defaults to `0.00`).
    #[serde(default)]
    #[schema(value_type = String, example = "0.00")]
    pub on_account: Decimal,
    pub note: Option<String>,
    /// Optional business/invoice date override (`YYYY-MM-DD`). Keeps the
    /// draft's current `purchase_date` when omitted.
    pub purchase_date: Option<NaiveDate>,
    /// Optional reference to the supplier's own document (invoice or receipt
    /// number). Omitted or `null` keeps the draft's current reference; a
    /// provided value is trimmed and applied (a blank string clears it).
    pub external_reference: Option<String>,
    /// Optional payment due date override (`YYYY-MM-DD`). Omitted keeps the
    /// draft's current `due_date`; explicit `null` clears it; a date overrides it.
    #[serde(default, deserialize_with = "present_option")]
    #[schema(value_type = Option<NaiveDate>)]
    pub due_date: Option<Option<NaiveDate>>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListPurchasesQuery {
    pub status: Option<PurchaseStatus>,
    pub supplier_id: Option<Uuid>,
    /// Matches supplier name, supplier tax ID, or the purchase's external
    /// document reference, case-insensitively.
    pub supplier_search: Option<String>,
    /// Matches any item's product name or SKU, case-insensitively.
    pub product_search: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

// --- Handlers -----------------------------------------------------------

/// Open or reuse the current operator's draft purchase.
#[utoipa::path(
    post,
    operation_id = "purchases_open_draft",
    path = "/api/v1/purchases/draft",
    tag = "purchases",
    responses(
        (status = 200, description = "Existing open draft reused", body = PurchaseDraftResponse),
        (status = 201, description = "New draft created", body = PurchaseDraftResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn open_draft(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<(StatusCode, Json<PurchaseDraftResponse>), AppError> {
    let (id, reused) = service::open_draft(&state.pool, user.id()).await?;
    Ok((
        if reused {
            StatusCode::OK
        } else {
            StatusCode::CREATED
        },
        Json(PurchaseDraftResponse { id, reused }),
    ))
}

/// List purchases newest first with optional status and supplier filters.
#[utoipa::path(
    get,
    operation_id = "purchases_list_purchases",
    path = "/api/v1/purchases",
    tag = "purchases",
    params(ListPurchasesQuery),
    responses(
        (status = 200, description = "Purchase page", body = PurchaseListResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_purchases(
    State(state): State<AppState>,
    _user: AuthUser,
    AppQuery(query): AppQuery<ListPurchasesQuery>,
) -> Result<Json<PurchaseListResponse>, AppError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);

    let (items, total) = service::list_purchases(
        &state.pool,
        query.status,
        query.supplier_id,
        query.supplier_search.as_deref(),
        query.product_search.as_deref(),
        limit,
        offset,
    )
    .await?;

    Ok(Json(PurchaseListResponse {
        items: items.into_iter().map(to_response).collect(),
        limit,
        offset,
        total,
    }))
}

/// Purchase details including its items and calculated or frozen total.
#[utoipa::path(
    get,
    operation_id = "purchases_get_purchase",
    path = "/api/v1/purchases/{id}",
    tag = "purchases",
    params(("id" = Uuid, Path, description = "Purchase ID")),
    responses(
        (status = 200, description = "Purchase", body = PurchaseResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_purchase(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<PurchaseResponse>, AppError> {
    let purchase = service::get_purchase(&state.pool, id).await?;
    Ok(Json(to_response(purchase)))
}

/// Render a completed purchase as an A4 PDF document.
///
/// Draft purchases cannot be exported (`409`). Only the `a4` format is
/// supported; `ticket80` is rejected with `400`.
#[utoipa::path(
    get,
    operation_id = "purchases_get_purchase_pdf",
    path = "/api/v1/purchases/{id}/pdf",
    tag = "purchases",
    params(
        ("id" = Uuid, Path, description = "Purchase ID"),
        crate::pdf::PdfQuery,
    ),
    responses(
        (status = 200, description = "Purchase PDF", content_type = "application/pdf"),
        (status = 400, description = "Unsupported format or invalid query parameter", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Draft purchases cannot be exported as PDF.", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_purchase_pdf(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<crate::pdf::PdfQuery>,
) -> Result<axum::response::Response, AppError> {
    let purchase = service::get_purchase(&state.pool, id).await?;
    if purchase.status == PurchaseStatus::Draft {
        return Err(AppError::Conflict(
            "Draft purchases cannot be exported as PDF.".to_string(),
        ));
    }
    if query.format() != crate::pdf::PdfFormat::A4 {
        return Err(AppError::BadRequest(
            "the ticket80 format is not supported for purchases; use format=a4".to_string(),
        ));
    }

    let context = crate::pdf::resolve_pdf_context(&state.pool, query.lang).await?;
    let bytes = crate::pdf::purchases::render_purchase_pdf(&purchase, &context, Utc::now())
        .await
        .map_err(|err| {
            tracing::error!(error = %err, purchase_id = %id, "failed to render purchase PDF");
            AppError::Internal("failed to render purchase PDF".to_string())
        })?;

    let filename = purchase
        .doc_number
        .map(|number| {
            crate::pdf::format_doc_number(
                crate::pdf::DocNumberKind::Purchase,
                number,
                context.locale,
            )
        })
        .unwrap_or_else(|| format!("purchase-{}", purchase.id));
    Ok(crate::pdf::pdf_response(
        bytes,
        &filename,
        query.disposition(),
    ))
}

/// Attach or clear the supplier on a draft purchase.
#[utoipa::path(
    put,
    operation_id = "purchases_set_purchase_supplier",
    path = "/api/v1/purchases/{id}/supplier",
    tag = "purchases",
    params(("id" = Uuid, Path, description = "Purchase ID")),
    request_body = SetPurchaseSupplierRequest,
    responses(
        (status = 204, description = "Supplier updated"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Purchase or supplier not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase is closed or supplier is inactive", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "supplier_id field omitted", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn set_purchase_supplier(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<SetPurchaseSupplierRequest>,
) -> Result<StatusCode, AppError> {
    let supplier_id = body.supplier_id.ok_or_else(|| {
        AppError::Validation("the supplier_id field is required; pass null to clear it".into())
    })?;
    service::set_supplier(&state.pool, id, supplier_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Update the business/invoice date on a draft purchase.
#[utoipa::path(
    put,
    operation_id = "purchases_set_purchase_date",
    path = "/api/v1/purchases/{id}/date",
    tag = "purchases",
    params(("id" = Uuid, Path, description = "Purchase ID")),
    request_body = SetPurchaseDateRequest,
    responses(
        (status = 204, description = "Purchase date updated"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Purchase not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase is closed", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid purchase_date", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn set_purchase_date(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<SetPurchaseDateRequest>,
) -> Result<StatusCode, AppError> {
    service::set_purchase_date(&state.pool, id, body.purchase_date).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Set or clear the payment due date on a draft purchase.
#[utoipa::path(
    put,
    operation_id = "purchases_set_purchase_due_date",
    path = "/api/v1/purchases/{id}/due-date",
    tag = "purchases",
    params(("id" = Uuid, Path, description = "Purchase ID")),
    request_body = SetPurchaseDueDateRequest,
    responses(
        (status = 204, description = "Due date updated"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Purchase not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase is closed", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid due_date", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn set_purchase_due_date(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<SetPurchaseDueDateRequest>,
) -> Result<StatusCode, AppError> {
    service::set_due_date(&state.pool, id, body.due_date).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Set or clear the supplier's own document reference on a draft purchase.
#[utoipa::path(
    put,
    operation_id = "purchases_set_purchase_external_reference",
    path = "/api/v1/purchases/{id}/external-reference",
    tag = "purchases",
    params(("id" = Uuid, Path, description = "Purchase ID")),
    request_body = SetPurchaseExternalReferenceRequest,
    responses(
        (status = 204, description = "External reference updated"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Purchase not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase is closed", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn set_purchase_external_reference(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<SetPurchaseExternalReferenceRequest>,
) -> Result<StatusCode, AppError> {
    service::set_external_reference(&state.pool, id, body.external_reference.as_deref()).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Add a product to a draft purchase (sums quantity and updates unit_cost if already present).
#[utoipa::path(
    post,
    operation_id = "purchases_add_item",
    path = "/api/v1/purchases/{id}/items",
    tag = "purchases",
    params(("id" = Uuid, Path, description = "Purchase ID")),
    request_body = AddPurchaseItemRequest,
    responses(
        (status = 200, description = "Updated draft", body = PurchaseResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Purchase or product not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase is closed, product is inactive, or product is a service", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid quantity or unit cost", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn add_item(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<AddPurchaseItemRequest>,
) -> Result<Json<PurchaseResponse>, AppError> {
    let purchase = service::add_item(
        &state.pool,
        id,
        body.product_id,
        body.quantity,
        body.unit_cost,
    )
    .await?;
    Ok(Json(to_response(purchase)))
}

/// Replace quantity and unit cost of an item in a draft purchase.
#[utoipa::path(
    put,
    operation_id = "purchases_set_item",
    path = "/api/v1/purchases/{id}/items/{product_id}",
    tag = "purchases",
    params(
        ("id" = Uuid, Path, description = "Purchase ID"),
        ("product_id" = Uuid, Path, description = "Product ID"),
    ),
    request_body = SetPurchaseItemRequest,
    responses(
        (status = 200, description = "Updated draft", body = PurchaseResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Purchase or item not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase is closed", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid quantity or unit cost", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn set_item(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath((id, product_id)): AppPath<(Uuid, Uuid)>,
    AppJson(body): AppJson<SetPurchaseItemRequest>,
) -> Result<Json<PurchaseResponse>, AppError> {
    let purchase =
        service::set_item(&state.pool, id, product_id, body.quantity, body.unit_cost).await?;
    Ok(Json(to_response(purchase)))
}

/// Remove an item from a draft purchase.
#[utoipa::path(
    delete,
    operation_id = "purchases_remove_item",
    path = "/api/v1/purchases/{id}/items/{product_id}",
    tag = "purchases",
    params(
        ("id" = Uuid, Path, description = "Purchase ID"),
        ("product_id" = Uuid, Path, description = "Product ID"),
    ),
    responses(
        (status = 200, description = "Updated draft", body = PurchaseResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Purchase or item not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase is closed", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn remove_item(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath((id, product_id)): AppPath<(Uuid, Uuid)>,
) -> Result<Json<PurchaseResponse>, AppError> {
    let purchase = service::remove_item(&state.pool, id, product_id).await?;
    Ok(Json(to_response(purchase)))
}

/// Complete a draft purchase: record stock inflows and cash wallet outflows atomically.
#[utoipa::path(
    post,
    operation_id = "purchases_complete_purchase",
    path = "/api/v1/purchases/{id}/complete",
    tag = "purchases",
    params(("id" = Uuid, Path, description = "Purchase ID")),
    request_body = CompletePurchaseRequest,
    responses(
        (status = 200, description = "Purchase completed", body = CompletedPurchaseResponse),
        (status = 400, description = "Malformed payload or tender reference_number/note exceeds max length", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Purchase, supplier or product not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase is closed, idempotency key already used by another purchase, supplier is inactive, or product is a service", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Missing supplier, empty purchase, blank or overlong idempotency key, or invalid payments", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn complete_purchase(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<CompletePurchaseRequest>,
) -> Result<Json<CompletedPurchaseResponse>, AppError> {
    let payments: Vec<PurchasePaymentInput> = body
        .payments
        .into_iter()
        .map(|p| PurchasePaymentInput {
            payment_method_id: p.payment_method_id,
            amount: p.amount,
            reference_number: p.reference_number,
            note: p.note,
        })
        .collect();

    let completed = service::complete_with_options_and_key(
        &state.pool,
        id,
        user.id(),
        &payments,
        body.on_account,
        body.note.as_deref(),
        body.purchase_date,
        body.external_reference.as_deref(),
        body.due_date,
        body.idempotency_key.as_deref(),
    )
    .await?;

    Ok(Json(CompletedPurchaseResponse {
        purchase_id: completed.purchase_id,
        doc_number: completed.doc_number,
        total: format_money(completed.total),
        movement_ids: completed.movement_ids,
        payment_movement_ids: completed.payment_movement_ids,
        payment_id: completed.payment_id,
        payment_doc_number: completed.payment_doc_number,
        credit_applied: format_money(completed.credit_applied),
        completed_at: completed.completed_at,
        cost_changes: completed
            .cost_changes
            .into_iter()
            .map(|c| PurchaseCostChangeResponse {
                product_id: c.product_id,
                product_name: c.product_name,
                product_sku: c.product_sku,
                current_cost: c.current_cost.map(format_money),
                new_cost: format_money(c.new_cost),
                change_percent: c.change_percent.map(format_percent),
                direction: c.direction,
                current_price: c.current_price.map(format_money),
                suggested_price: c.suggested_price.map(format_money),
                supplier_previous_cost: c.supplier_previous_cost.map(format_money),
                group_sync: c.group_sync,
            })
            .collect(),
    }))
}

/// Discard a draft purchase by physically deleting it (along with its draft items).
/// Completed purchases cannot be discarded.
#[utoipa::path(
    post,
    operation_id = "purchases_cancel_purchase",
    path = "/api/v1/purchases/{id}/cancel",
    tag = "purchases",
    params(("id" = Uuid, Path, description = "Purchase ID")),
    responses(
        (status = 204, description = "Draft deleted"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase is already closed", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn cancel_purchase(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<StatusCode, AppError> {
    service::cancel(&state.pool, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// --- Conversions --------------------------------------------------------

use crate::money::{format_money, format_percent};

fn to_response(purchase: Purchase) -> PurchaseResponse {
    let total = purchase.total();
    let on_account = purchase.on_account();
    let item_count = purchase.item_count();
    let payments = purchase
        .payments
        .into_iter()
        .map(|payment| PurchasePaymentResponse {
            payment_method_id: payment.payment_method_id,
            payment_method_name: payment.payment_method_name,
            wallet_id: payment.wallet_id,
            wallet_name: payment.wallet_name,
            amount: format_money(payment.amount),
            reference_number: payment.reference_number,
            note: payment.note,
        })
        .collect();

    PurchaseResponse {
        id: purchase.id,
        status: purchase.status,
        doc_number: purchase.doc_number,
        items: purchase
            .items
            .into_iter()
            .map(|item| PurchaseItemResponse {
                subtotal: format_money(item.subtotal()),
                product_id: item.product_id,
                product_name: item.product_name,
                product_sku: item.product_sku,
                unit_code: item.unit_code,
                catalog_cost: item.catalog_cost.map(format_money),
                quantity: item.quantity.normalize().to_string(),
                unit_cost: format_money(item.unit_cost),
            })
            .collect(),
        total: format_money(total),
        item_count,
        supplier_id: purchase.supplier_id,
        supplier_name: purchase.supplier_name,
        supplier_tax_id: purchase.supplier_tax_id,
        purchase_date: purchase.purchase_date,
        due_date: purchase.due_date,
        note: purchase.note,
        external_reference: purchase.external_reference,
        created_at: purchase.created_at,
        completed_at: purchase.completed_at,
        operator: purchase.operator,
        payments,
        on_account: format_money(on_account),
        payment_id: purchase.payment_id,
        payment_doc_number: purchase.payment_doc_number,
    }
}

// --- Errors -------------------------------------------------------------

impl From<PurchaseError> for AppError {
    fn from(err: PurchaseError) -> Self {
        match err {
            PurchaseError::NotFound
            | PurchaseError::ProductNotFound
            | PurchaseError::SupplierNotFound => AppError::NotFound,
            PurchaseError::ProductInactive
            | PurchaseError::ServiceNotPurchasable
            | PurchaseError::NotEditable
            | PurchaseError::IdempotencyKeyConflict
            | PurchaseError::LinkedPurchaseOrderNotConfirmed
            | PurchaseError::SupplierInactive
            | PurchaseError::SupplierAccountBusy => AppError::Conflict(err.to_string()),
            PurchaseError::PaymentMismatch {
                total,
                paid,
                on_account,
            } => {
                let detail = if on_account > Decimal::ZERO {
                    format!(
                        "the payments and the on-account amount add up to {}, but the purchase total is {}",
                        format_money(paid),
                        format_money(total)
                    )
                } else {
                    format!(
                        "the payments ({}) do not add up to the purchase total ({})",
                        format_money(paid),
                        format_money(total)
                    )
                };
                AppError::Validation(detail)
            }
            PurchaseError::EmptyPurchase
            | PurchaseError::IdempotencyKeyMissing
            | PurchaseError::IdempotencyKeyTooLong
            | PurchaseError::SupplierRequired
            | PurchaseError::QuantityNotPositive
            | PurchaseError::QuantityPrecision
            | PurchaseError::QuantityTooLarge
            | PurchaseError::QuantityNotWhole { .. }
            | PurchaseError::UnitCostNegative
            | PurchaseError::UnitCostPrecision
            | PurchaseError::UnitCostTooLarge
            | PurchaseError::TotalTooLarge
            | PurchaseError::PaymentAmountNotPositive
            | PurchaseError::PaymentAmountPrecision
            | PurchaseError::PaymentAmountTooLarge
            | PurchaseError::PaymentMethodUnavailable
            | PurchaseError::OnAccountNegative
            | PurchaseError::OnAccountPrecision
            | PurchaseError::OnAccountTooLarge => AppError::Validation(err.to_string()),
            PurchaseError::QuantityRuleConflict => {
                AppError::Conflict(crate::error::QUANTITY_RULE_CONFLICT_MESSAGE.into())
            }
            PurchaseError::InvalidPaymentText(_) => AppError::BadRequest(err.to_string()),
            PurchaseError::Internal(repo) => AppError::Internal(repo.to_string()),
        }
    }
}
