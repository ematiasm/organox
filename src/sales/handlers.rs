//! Sales HTTP handlers.
//!
//! The cart lives on the server: each action returns the recalculated **full
//! sale**. The client neither adds nor validates anything—it only displays.
//! This is the difference between a chargeable total and one the browser believes.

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
use crate::sales::model::{Sale, SalePaymentInput, SaleStatus};
use crate::sales::service::{self, SalesError};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/sales/draft", post(open_draft))
        .route("/sales/{id}", get(get_sale))
        .route("/sales/{id}/pdf", get(get_sale_pdf))
        .route("/sales/{id}/items", post(add_item))
        .route(
            "/sales/{id}/items/{product_id}",
            put(set_quantity).delete(remove_item),
        )
        .route("/sales/{id}/complete", post(complete_sale))
        .route("/sales/{id}/cancel", post(cancel_sale))
        .route("/sales/{id}/customer", put(set_sale_customer))
        .route("/sales/{id}/due-date", put(set_sale_due_date))
        .route("/sales", get(list_sales))
}

// --- DTOs ---------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct SaleItemResponse {
    pub product_id: Uuid,
    /// Product name: live while the sale is a draft, the frozen snapshot once
    /// closed so a later catalog rename changes nothing.
    pub product_name: String,
    /// Product SKU: live while the sale is a draft, the frozen snapshot once
    /// closed (`null` when the product had no SKU at completion).
    pub product_sku: Option<String>,
    /// Product unit code: live while the sale is a draft, the frozen snapshot
    /// once closed so a later unit change changes nothing.
    pub unit_code: String,
    /// The product's unit of measure: POS applies the whole-quantity rule
    /// from it when it reloads an open draft from `GET /sales/{id}` (S4). On a
    /// closed sale `code` matches the frozen `unit_code`.
    pub unit: crate::catalog::model::ProductUnitSummary,
    /// Quantity as a string: `numeric(12,3)` does not fit in a float without
    /// losing precision for fractional quantities.
    pub quantity: String,
    pub unit_price: String,
    pub subtotal: String,
}

/// One tender that settled part of a sale at checkout: the method it was paid
/// with, the wallet the money entered, how much, and optional reference/note.
/// A sale can have several; a draft has none.
#[derive(Serialize, ToSchema)]
pub struct SalePaymentResponse {
    pub payment_method_id: Uuid,
    pub payment_method_name: String,
    pub wallet_id: Uuid,
    pub wallet_name: String,
    /// Money with two decimals.
    pub amount: String,
    /// Optional external payment reference recorded for this tender.
    pub reference_number: Option<String>,
    /// Optional tender-level note recorded for this tender.
    pub note: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct SaleResponse {
    pub id: Uuid,
    pub status: SaleStatus,
    /// Sequential human-readable document number assigned at completion; `null` while draft.
    pub doc_number: Option<i64>,
    pub items: Vec<SaleItemResponse>,
    /// Calculated on the server. The client displays it, not decides it.
    pub total: String,
    pub item_count: usize,
    /// The customer the sale is charged to, `null` for an anonymous sale.
    pub customer_id: Option<Uuid>,
    /// The live registry name while the sale is a draft; the snapshot frozen
    /// at completion once closed, so a later rename changes nothing.
    pub customer_name: Option<String>,
    /// The live registry tax ID while the sale is a draft; the snapshot frozen
    /// at completion once closed, so a later edit never leaks onto the sale.
    /// `null` for anonymous sales and customers without a tax ID.
    pub customer_tax_id: Option<String>,
    /// Optional payment due date (`YYYY-MM-DD`).
    pub due_date: Option<NaiveDate>,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    /// Public operator attribution: the user who completed the sale, or its
    /// creator while still a draft. `null` only when that user row is gone.
    pub operator: Option<crate::auth::ActorRef>,
    /// Tenders collected at the till, ordered by `payment_tenders.line_no`.
    /// A sale can be paid with several.
    pub payments: Vec<SalePaymentResponse>,
    /// Portion of the total charged to the customer's account instead of
    /// collected at the till; `"0.00"` unless the sale used the account.
    /// `Σ payments + on_account == total` for a completed sale.
    pub on_account: String,
    /// Operational payment header ID created at completion when upfront tenders
    /// were collected; `null` for drafts, zero-total sales, or 100% on-account sales.
    pub payment_id: Option<Uuid>,
    /// Sequential operational payment document number assigned at completion;
    /// `null` when no operational payment was recorded.
    pub payment_doc_number: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub struct SaleListResponse {
    pub items: Vec<SaleResponse>,
    pub limit: i64,
    pub offset: i64,
    /// Total completed sales, not just the ones on this page.
    pub total: i64,
}

#[derive(Serialize, ToSchema)]
pub struct DraftResponse {
    pub id: Uuid,
    /// `true` if the existing open draft was reused.
    pub reused: bool,
}

#[derive(Serialize, ToSchema)]
pub struct CompletedSaleResponse {
    pub sale_id: Uuid,
    /// Sequential human-readable document number assigned at completion.
    pub doc_number: i64,
    pub total: String,
    /// How much of the on-account part the customer's available credit paid
    /// automatically: `on_account - credit_applied` is the debt the sale
    /// actually added. Money with two decimals, like `total`; `"0.00"` for
    /// a sale that never used the account.
    pub credit_applied: String,
    pub movement_ids: Vec<Uuid>,
    /// One movement per payment, so the client can follow the money into its
    /// wallets without a second request.
    pub payment_movement_ids: Vec<Uuid>,
    /// Operational payment header ID created when upfront tenders were collected;
    /// `null` for zero-total or 100% on-account sales.
    pub payment_id: Option<Uuid>,
    /// Sequential operational payment document number assigned at completion;
    /// `null` when no operational payment was recorded.
    pub payment_doc_number: Option<i64>,
    pub completed_at: DateTime<Utc>,
}

/// One payment of the charge. A sale can be paid with several.
#[derive(Deserialize, ToSchema)]
pub struct SalePaymentRequest {
    pub payment_method_id: Uuid,
    /// Positive. The sum of every payment must equal the total the server
    /// calculated, or the charge is rejected with 422.
    #[schema(value_type = String, example = "1500.00")]
    pub amount: Decimal,
    /// Optional external payment reference (card batch, transfer ID, check number).
    /// Trimmed; blank strings normalize to `null`; max 120 characters.
    #[serde(default)]
    pub reference_number: Option<String>,
    /// Optional tender-level note. Trimmed; blank strings normalize to `null`;
    /// max 500 characters.
    #[serde(default)]
    pub note: Option<String>,
}

/// How the sale is paid. Required: a sale never closes without saying where the
/// money went.
#[derive(Deserialize, ToSchema)]
pub struct CompleteSaleRequest {
    pub payments: Vec<SalePaymentRequest>,
    /// Optional idempotency key for retry safety. Trimmed; blank strings or a
    /// key longer than 100 characters are rejected with 422. Repeating the
    /// same key on this completed sale returns the original completion with
    /// 200 and writes nothing.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Part of the total charged to the customer's account instead of
    /// collected at the till. Optional and defaults to 0; never negative and
    /// at most two decimals. The payments plus this amount must equal the
    /// total the server calculated, and a positive amount needs an active
    /// customer on the draft whose credit limit still fits it.
    #[serde(default)]
    #[schema(value_type = String, example = "60.00")]
    pub on_account: Decimal,
    /// Optional payment due date override (`YYYY-MM-DD`). Omitted keeps the
    /// draft's current `due_date`; explicit `null` clears it; a date overrides it.
    #[serde(default, deserialize_with = "present_option")]
    #[schema(value_type = Option<NaiveDate>)]
    pub due_date: Option<Option<NaiveDate>>,
}

#[derive(Deserialize, ToSchema)]
pub struct AddItemRequest {
    pub product_id: Uuid,
    #[schema(value_type = String, example = "2")]
    pub quantity: Decimal,
}

#[derive(Deserialize, ToSchema)]
pub struct SetQuantityRequest {
    #[schema(value_type = String, example = "3")]
    pub quantity: Decimal,
}

/// Sets or clears the payment due date on a draft sale.
#[derive(Deserialize, ToSchema)]
pub struct SetSaleDueDateRequest {
    /// Payment due date (`YYYY-MM-DD`), or `null` to clear it.
    pub due_date: Option<NaiveDate>,
}

/// Attaches a customer to the draft, or clears it.
///
/// `customer_id` must be present: clearing is an explicit `null`, and an omitted
/// field is rejected instead of being read as "clear". A truncated payload
/// would otherwise detach a customer silently, and the cashier would see it only
/// on the printed ticket.
#[derive(Deserialize, ToSchema)]
pub struct SetSaleCustomerRequest {
    /// The customer to attach, or `null` to leave the sale anonymous.
    #[serde(default, deserialize_with = "present_option")]
    #[schema(value_type = Option<Uuid>)]
    pub customer_id: Option<Option<Uuid>>,
}

// --- Handlers -----------------------------------------------------------

/// Open a sale draft, or return the one already open.
///
/// A user has **one** draft at a time: reloading the sale screen does not
/// create new carts.
#[utoipa::path(
    post,
    operation_id = "sales_open_draft",
    path = "/api/v1/sales/draft",
    tag = "sales",
    responses(
        (status = 201, description = "New draft", body = DraftResponse),
        (status = 200, description = "Open draft reused", body = DraftResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn open_draft(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<(StatusCode, Json<DraftResponse>), AppError> {
    let (id, reused) = service::open_draft(&state.pool, user.id()).await?;

    Ok((
        if reused {
            StatusCode::OK
        } else {
            StatusCode::CREATED
        },
        Json(DraftResponse { id, reused }),
    ))
}

/// Sale with its items and server-calculated total.
#[utoipa::path(
    get,
    operation_id = "sales_get_sale",
    path = "/api/v1/sales/{id}",
    tag = "sales",
    params(("id" = Uuid, Path, description = "Sale ID")),
    responses(
        (status = 200, description = "Sale", body = SaleResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_sale(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<SaleResponse>, AppError> {
    let sale = service::get(&state.pool, id).await?;
    Ok(Json(to_response(sale)))
}

/// Render a completed sale as an A4 document or an 80mm thermal ticket.
///
/// Draft sales cannot be exported (`409`). Completed sales are immutable and
/// render without a draft watermark.
#[utoipa::path(
    get,
    operation_id = "sales_get_sale_pdf",
    path = "/api/v1/sales/{id}/pdf",
    tag = "sales",
    params(
        ("id" = Uuid, Path, description = "Sale ID"),
        crate::pdf::PdfQuery,
    ),
    responses(
        (status = 200, description = "Sale PDF", content_type = "application/pdf"),
        (status = 400, description = "Invalid query parameter", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Draft sales cannot be exported as PDF.", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_sale_pdf(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<crate::pdf::PdfQuery>,
) -> Result<axum::response::Response, AppError> {
    let sale = service::get(&state.pool, id).await?;
    if sale.status == SaleStatus::Draft {
        return Err(AppError::Conflict(
            "Draft sales cannot be exported as PDF.".to_string(),
        ));
    }

    let context = crate::pdf::resolve_pdf_context(&state.pool, query.lang).await?;
    let bytes = crate::pdf::sales::render_sale_pdf(&sale, &context, query.format(), Utc::now())
        .await
        .map_err(|err| {
            tracing::error!(error = %err, sale_id = %id, "failed to render sale PDF");
            AppError::Internal("failed to render sale PDF".to_string())
        })?;

    let filename = sale
        .doc_number
        .map(|number| {
            crate::pdf::format_doc_number(crate::pdf::DocNumberKind::Sale, number, context.locale)
        })
        .unwrap_or_else(|| format!("sale-{}", sale.id));
    Ok(crate::pdf::pdf_response(
        bytes,
        &filename,
        query.disposition(),
    ))
}

/// Add a product to the draft. If already present, add the quantity.
///
/// Returns the recalculated sale: the client does not add anything.
#[utoipa::path(
    post,
    operation_id = "sales_add_item",
    path = "/api/v1/sales/{id}/items",
    tag = "sales",
    params(("id" = Uuid, Path, description = "Sale ID")),
    request_body = AddItemRequest,
    responses(
        (status = 200, description = "Sale updated", body = SaleResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Sale or product not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Sale is already closed", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid quantity or item is a service", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn add_item(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<AddItemRequest>,
) -> Result<Json<SaleResponse>, AppError> {
    let sale = service::add_item(&state.pool, id, body.product_id, body.quantity).await?;
    Ok(Json(to_response(sale)))
}

/// Set an item's quantity. Quantity 0 removes it.
#[utoipa::path(
    put,
    operation_id = "sales_set_quantity",
    path = "/api/v1/sales/{id}/items/{product_id}",
    tag = "sales",
    params(
        ("id" = Uuid, Path, description = "Sale ID"),
        ("product_id" = Uuid, Path, description = "Product ID"),
    ),
    request_body = SetQuantityRequest,
    responses(
        (status = 200, description = "Sale updated", body = SaleResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Sale or product not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Sale is already closed", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid quantity", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn set_quantity(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath((id, product_id)): AppPath<(Uuid, Uuid)>,
    AppJson(body): AppJson<SetQuantityRequest>,
) -> Result<Json<SaleResponse>, AppError> {
    let sale = service::set_item_quantity(&state.pool, id, product_id, body.quantity).await?;
    Ok(Json(to_response(sale)))
}

/// Remove an item from the draft.
#[utoipa::path(
    delete,
    operation_id = "sales_remove_item",
    path = "/api/v1/sales/{id}/items/{product_id}",
    tag = "sales",
    params(
        ("id" = Uuid, Path, description = "Sale ID"),
        ("product_id" = Uuid, Path, description = "Product ID"),
    ),
    responses(
        (status = 200, description = "Sale updated", body = SaleResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Sale or product not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn remove_item(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath((id, product_id)): AppPath<(Uuid, Uuid)>,
) -> Result<Json<SaleResponse>, AppError> {
    let sale = service::remove_item(&state.pool, id, product_id).await?;
    Ok(Json(to_response(sale)))
}

/// Complete the sale.
///
/// In one transaction: validate stock with the product row locked, check that
/// the payments plus the optional `on_account` amount add up to the total,
/// authorize the on-account part against the customer's activity and credit
/// limit, write an outflow movement per item, a money movement per payment
/// and, when part of the total is on account, the charge in the customer's
/// ledger — which their available credit then pays, oldest receipt first, up
/// to the charged part — then close the sale. Any rejection leaves **no**
/// movements, no ledger entry and no status change.
#[utoipa::path(
    post,
    operation_id = "sales_complete_sale",
    path = "/api/v1/sales/{id}/complete",
    tag = "sales",
    params(("id" = Uuid, Path, description = "Sale ID")),
    request_body = CompleteSaleRequest,
    responses(
        (status = 200, description = "Sale completed", body = CompletedSaleResponse),
        (status = 400, description = "Malformed payload or tender reference_number/note exceeds max length", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Insufficient stock, deactivated product, sale already closed, idempotency key already used by another sale, busy customer account, or an on-account amount beyond the customer's credit limit (the remaining credit is named in the message)", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Sale empty, blank or overlong idempotency key, wrong sum, unusable method, or an on-account amount without an active customer", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn complete_sale(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<CompleteSaleRequest>,
) -> Result<Json<CompletedSaleResponse>, AppError> {
    let payments: Vec<SalePaymentInput> = body
        .payments
        .into_iter()
        .map(|payment| SalePaymentInput {
            payment_method_id: payment.payment_method_id,
            amount: payment.amount,
            reference_number: payment.reference_number,
            note: payment.note,
        })
        .collect();

    let done = service::complete_with_options_and_key(
        &state.pool,
        id,
        user.id(),
        &payments,
        body.on_account,
        body.due_date,
        body.idempotency_key.as_deref(),
    )
    .await?;
    Ok(Json(CompletedSaleResponse {
        sale_id: done.sale_id,
        doc_number: done.doc_number,
        total: format_money(done.total),
        credit_applied: format_money(done.credit_applied),
        movement_ids: done.movement_ids,
        payment_movement_ids: done.payment_movement_ids,
        payment_id: done.payment_id,
        payment_doc_number: done.payment_doc_number,
        completed_at: done.completed_at,
    }))
}

/// Discard a draft by physically deleting it (along with its draft items).
/// Does not touch the stock or accounting ledgers, because a draft never did.
#[utoipa::path(
    post,
    operation_id = "sales_cancel_sale",
    path = "/api/v1/sales/{id}/cancel",
    tag = "sales",
    params(("id" = Uuid, Path, description = "Sale ID")),
    responses(
        (status = 204, description = "Draft deleted"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Sale is no longer editable", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn cancel_sale(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<StatusCode, AppError> {
    service::cancel(&state.pool, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Attach or clear the sale's customer. Draft-only.
///
/// `customer_id` is required in the body; `null` clears the customer. A closed
/// sale is a fact and takes no customer (409). The customer must exist (404) and
/// be active (409): those are the customers module's rules, not a copy in sales.
#[utoipa::path(
    put,
    operation_id = "sales_set_sale_customer",
    path = "/api/v1/sales/{id}/customer",
    tag = "sales",
    params(("id" = Uuid, Path, description = "Sale ID")),
    request_body = SetSaleCustomerRequest,
    responses(
        (status = 204, description = "Customer attached or cleared"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Sale or customer not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Sale is closed, or the customer is deactivated", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "customer_id is missing", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn set_sale_customer(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<SetSaleCustomerRequest>,
) -> Result<StatusCode, AppError> {
    let Some(customer_id) = body.customer_id else {
        return Err(AppError::Validation(
            "customer_id is required: send null to clear the sale's customer".to_string(),
        ));
    };

    service::set_customer(&state.pool, id, customer_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Set or clear the payment due date on a draft sale.
#[utoipa::path(
    put,
    operation_id = "sales_set_sale_due_date",
    path = "/api/v1/sales/{id}/due-date",
    tag = "sales",
    params(("id" = Uuid, Path, description = "Sale ID")),
    request_body = SetSaleDueDateRequest,
    responses(
        (status = 204, description = "Due date updated"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Sale not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Sale is closed", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid due_date", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn set_sale_due_date(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<SetSaleDueDateRequest>,
) -> Result<StatusCode, AppError> {
    service::set_due_date(&state.pool, id, body.due_date).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListSalesQuery {
    /// Maximum number of sales to return (default 50, clamped to 1..=200).
    pub limit: Option<i64>,
    /// Sales to skip from the newest (default 0).
    pub offset: Option<i64>,
}

/// One page of completed sales, most recent first.
#[utoipa::path(
    get,
    operation_id = "sales_list_sales",
    path = "/api/v1/sales",
    tag = "sales",
    params(ListSalesQuery),
    responses(
        (status = 200, description = "Completed sales", body = SaleListResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_sales(
    State(state): State<AppState>,
    _user: AuthUser,
    AppQuery(query): AppQuery<ListSalesQuery>,
) -> Result<Json<SaleListResponse>, AppError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);

    let (sales, total) = service::list_completed(&state.pool, limit, offset).await?;

    Ok(Json(SaleListResponse {
        items: sales.into_iter().map(to_response).collect(),
        limit,
        offset,
        total,
    }))
}

// --- Conversions --------------------------------------------------------

use crate::money::{format_money, format_quantity};

fn to_response(sale: Sale) -> SaleResponse {
    let total = format_money(sale.total());
    let on_account = format_money(sale.on_account());

    let items: Vec<SaleItemResponse> = sale
        .items
        .iter()
        .map(|i| SaleItemResponse {
            product_id: i.product_id,
            product_name: i.product_name.clone(),
            product_sku: i.product_sku.clone(),
            unit_code: i.unit_code.clone(),
            unit: i.unit.clone(),
            quantity: format_quantity(i.quantity),
            unit_price: format_money(i.unit_price),
            subtotal: format_money(i.subtotal()),
        })
        .collect();

    let payments: Vec<SalePaymentResponse> = sale
        .payments
        .into_iter()
        .map(|payment| SalePaymentResponse {
            payment_method_id: payment.payment_method_id,
            payment_method_name: payment.payment_method_name,
            wallet_id: payment.wallet_id,
            wallet_name: payment.wallet_name,
            amount: format_money(payment.amount),
            reference_number: payment.reference_number,
            note: payment.note,
        })
        .collect();

    SaleResponse {
        id: sale.id,
        status: sale.status,
        doc_number: sale.doc_number,
        item_count: items.len(),
        total,
        items,
        payments,
        on_account,
        payment_id: sale.payment_id,
        payment_doc_number: sale.payment_doc_number,
        customer_id: sale.customer_id,
        customer_name: sale.customer_name,
        customer_tax_id: sale.customer_tax_id,
        due_date: sale.due_date,
        created_at: sale.created_at,
        completed_at: sale.completed_at,
        operator: sale.operator,
    }
}

impl From<SalesError> for AppError {
    fn from(err: SalesError) -> Self {
        match err {
            SalesError::NotFound => AppError::NotFound,
            SalesError::ProductNotFound => AppError::NotFound,
            SalesError::ServiceNotSellable
            | SalesError::ProductHasNoPrice
            | SalesError::QuantityNotPositive
            | SalesError::QuantityNegative
            | SalesError::QuantityPrecision
            | SalesError::QuantityTooLarge
            | SalesError::QuantityNotWhole { .. }
            | SalesError::TotalTooLarge
            | SalesError::IdempotencyKeyMissing
            | SalesError::IdempotencyKeyTooLong => AppError::Validation(err.to_string()),
            SalesError::InsufficientStock {
                product_name,
                available,
                requested,
            } => AppError::Conflict(format!(
                "insufficient stock for {product_name}: available {}, requested {}",
                format_quantity(available),
                format_quantity(requested)
            )),
            SalesError::NotEditable | SalesError::IdempotencyKeyConflict => {
                AppError::Conflict(err.to_string())
            }
            SalesError::EmptySale => AppError::Validation(err.to_string()),
            SalesError::PaymentAmountNotPositive
            | SalesError::PaymentAmountPrecision
            | SalesError::PaymentAmountTooLarge
            | SalesError::PaymentMethodUnavailable
            | SalesError::OnAccountNegative
            | SalesError::OnAccountPrecision
            | SalesError::OnAccountTooLarge
            | SalesError::OnAccountNeedsCustomer
            | SalesError::OnAccountNeedsActiveCustomer => AppError::Validation(err.to_string()),
            SalesError::OnAccountExceedsCreditLimit { available } => {
                // The same family as the stock conflict: the request can be
                // retried with a smaller on-account part, and the message
                // names by how much. Money always carries its cents, even
                // when what remains is zero.
                AppError::Conflict(format!(
                    "the on-account amount exceeds the {} the customer still has available",
                    format_money(available)
                ))
            }
            SalesError::PaymentMismatch {
                total,
                paid,
                on_account,
            } => {
                // The wording is part of the contract. A completion that never
                // mentions the account keeps the sentence it has always had;
                // only a request that actually used it may say so.
                let detail = if on_account > Decimal::ZERO {
                    format!(
                        "the payments and the on-account amount add up to {}, but the sale total is {}",
                        format_money(paid),
                        format_money(total)
                    )
                } else {
                    "the payments do not add up to the sale total".to_string()
                };
                AppError::Validation(detail)
            }
            SalesError::QuantityRuleConflict => {
                AppError::Conflict(crate::error::QUANTITY_RULE_CONFLICT_MESSAGE.into())
            }
            SalesError::ProductInactive { .. } => AppError::Conflict(err.to_string()),
            SalesError::CustomerInactive => AppError::Conflict(err.to_string()),
            SalesError::CustomerAccountBusy => AppError::Conflict(err.to_string()),
            SalesError::InvalidPaymentText(_) => AppError::BadRequest(err.to_string()),
            SalesError::Internal(repo) => AppError::Internal(repo.to_string()),
        }
    }
}
