//! Purchase-return HTTP handlers.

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
use crate::error::AppError;
use crate::extract::{AppJson, AppPath, AppQuery};
use crate::purchase_returns::model::{PurchaseReturnDetail, ReturnLine, SurplusMode};
use crate::purchase_returns::service::{
    self, CreatePurchaseReturnInput, PurchaseReturnsError, ReversePurchaseReturnInput,
};
use crate::purchases::model::PurchaseStatus;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/purchases/{id}/returns",
            get(purchase_returns).post(create_purchase_return),
        )
        .route("/purchase-returns/{id}/pdf", get(get_purchase_return_pdf))
        .route(
            "/purchase-returns/{id}/reverse",
            post(reverse_purchase_return),
        )
}

// --- DTOs ---------------------------------------------------------------

/// One line to return to the supplier. Unit cost is never sent by the client:
/// the server uses the frozen cost from the linked purchase line.
#[derive(Deserialize, ToSchema)]
pub struct PurchaseReturnLineRequest {
    pub product_id: Uuid,
    #[schema(value_type = String, example = "2")]
    pub quantity: Decimal,
}

/// Request body for `POST /api/v1/purchases/{id}/returns`.
#[derive(Deserialize, ToSchema)]
pub struct CreatePurchaseReturnRequest {
    /// Why the goods are being returned. Optional: omit it, send `null`, or
    /// leave it blank when there is nothing to add; a given reason is kept
    /// on the document, trimmed, at most 500 characters.
    #[serde(default)]
    #[schema(max_length = 500)]
    pub reason: Option<String>,
    pub items: Vec<PurchaseReturnLineRequest>,
    /// How any already-paid surplus above the purchase's open payable should
    /// be handled (`wallet_refund` or `supplier_credit`). Defaults to
    /// `wallet_refund`.
    #[serde(default)]
    pub surplus_mode: SurplusMode,
    /// Optional retry key unique per purchase. Repeating a request with the
    /// same key returns the original return with `200` instead of writing a
    /// duplicate.
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

/// Request payload for reversing a purchase return via an auditable contra-entry.
#[derive(Deserialize, ToSchema)]
pub struct ReversePurchaseReturnRequest {
    /// Why this purchase return is being reversed. Required, non-blank after
    /// trimming, at most 500 characters.
    #[schema(min_length = 1, max_length = 500)]
    pub reason: String,
    /// Optional retry key (trimmed, 1..=100 characters). Re-sending the same
    /// key with the same reason returns `200 OK` with the reversed purchase
    /// return instead of failing with `409 Conflict`.
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct PurchaseReturnItemResponse {
    pub product_id: Uuid,
    /// Product name snapshot copied from the returned purchase line.
    pub product_name: String,
    /// Product SKU snapshot copied from the returned purchase line (`null`
    /// when the purchase line had no SKU).
    pub product_sku: Option<String>,
    /// Product unit code snapshot copied from the returned purchase line.
    pub unit_code: String,
    pub quantity: String,
    pub unit_cost: String,
    pub subtotal: String,
}

/// One wallet inflow written when `surplus_mode = wallet_refund`.
#[derive(Serialize, ToSchema)]
pub struct PurchaseReturnRefundResponse {
    pub wallet_id: Uuid,
    pub wallet_name: String,
    pub payment_method_id: Uuid,
    pub payment_method_name: String,
    pub amount: String,
}

#[derive(Serialize, ToSchema)]
pub struct PurchaseReturnResponse {
    pub id: Uuid,
    /// Sequential human-readable document number assigned when the purchase return is issued.
    pub doc_number: i64,
    pub purchase_id: Uuid,
    pub surplus_mode: SurplusMode,
    /// The operator's reason for the return, or `null` when none was given.
    pub reason: Option<String>,
    /// Server-calculated total from the returned quantities and frozen unit costs.
    pub total: String,
    /// Portion of `total` that cancelled open payable debt on the purchase.
    pub debt_cancelled: String,
    /// Portion of `total` left as unapplied supplier credit (`surplus_mode = supplier_credit`).
    pub credit_granted: String,
    pub items: Vec<PurchaseReturnItemResponse>,
    pub refunds: Vec<PurchaseReturnRefundResponse>,
    /// Operational payment header ID created when wallet refunds were posted;
    /// `null` for debt-only, `supplier_credit`, zero-total, or legacy returns.
    pub payment_id: Option<Uuid>,
    /// Sequential operational payment document number (`payments.doc_number`);
    /// `null` when no operational payment header was recorded.
    pub payment_doc_number: Option<i64>,
    /// Whether this purchase return's journal entry has been reversed by a contra-entry.
    pub is_reversed: bool,
    /// Journal entry id of the contra-entry reversal, or `null` when active.
    pub reversal_entry_id: Option<Uuid>,
    /// Timestamp when the contra-entry reversal was posted, or `null` when active.
    pub reversed_at: Option<DateTime<Utc>>,
    /// Reason recorded on the contra-entry reversal, or `null` when active or omitted.
    pub reversal_reason: Option<String>,
    pub created_at: DateTime<Utc>,
    /// Public operator attribution for the user who registered the return.
    pub operator: Option<crate::auth::ActorRef>,
}

/// One purchased line with cumulative returned and remaining returnable quantities.
#[derive(Serialize, ToSchema)]
pub struct ReturnablePurchaseLineResponse {
    pub product_id: Uuid,
    /// Product name snapshot from the completed parent purchase line.
    pub product_name: String,
    /// Product SKU snapshot from the completed parent purchase line (`null`
    /// when the purchase line had no SKU).
    pub product_sku: Option<String>,
    /// Product unit code snapshot from the completed parent purchase line.
    pub unit_code: String,
    pub quantity: String,
    pub unit_cost: String,
    pub returned_quantity: String,
    pub returnable_quantity: String,
}

/// Returnable state and issued returns for one purchase.
#[derive(Serialize, ToSchema)]
pub struct PurchaseReturnsSummaryResponse {
    pub purchase_id: Uuid,
    /// Sequential human-readable document number of the parent purchase (`null` while draft).
    pub purchase_doc_number: Option<i64>,
    pub purchase_status: PurchaseStatus,
    pub supplier_id: Option<Uuid>,
    pub supplier_name: Option<String>,
    /// Supplier tax ID snapshot frozen on the parent completed purchase
    /// (`null` when the supplier had no tax ID at completion).
    pub supplier_tax_id: Option<String>,
    pub purchase_total: String,
    pub returned_total: String,
    pub returnable_total: String,
    /// Current open payable on this purchase (cancelled first by any new return).
    pub purchase_outstanding: String,
    /// Maximum paid surplus that can still be refunded to wallets for this purchase.
    pub wallet_refundable_capacity: String,
    pub items: Vec<ReturnablePurchaseLineResponse>,
    pub returns: Vec<PurchaseReturnResponse>,
}

// --- Handlers -----------------------------------------------------------

/// Return part or all of a completed purchase to its supplier.
///
/// Deducts returned goods from stock (rejecting with 409 when stock is
/// insufficient), cancels open payable debt on the purchase first, and settles
/// any already-paid surplus according to `surplus_mode`: either refunding into
/// the wallets that paid for the purchase (`wallet_refund`) or leaving it as
/// unapplied supplier credit (`supplier_credit`).
#[utoipa::path(
    post,
    operation_id = "purchase_returns_create_purchase_return",
    path = "/api/v1/purchases/{id}/returns",
    tag = "purchase_returns",
    params(("id" = Uuid, Path, description = "Purchase ID")),
    request_body = CreatePurchaseReturnRequest,
    responses(
        (status = 201, description = "Purchase return issued", body = PurchaseReturnResponse),
        (status = 200, description = "Existing purchase return returned for a repeated idempotency key",
         body = PurchaseReturnResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Purchase not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Purchase not completed, quantity or total exceeds purchase, insufficient stock, insufficient wallet refund capacity, inactive supplier for credit, or busy supplier account",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid reason, idempotency key, product not in purchase, duplicate product, or invalid quantity",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
    )
)]
async fn create_purchase_return(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(purchase_id): AppPath<Uuid>,
    AppJson(body): AppJson<CreatePurchaseReturnRequest>,
) -> Result<(StatusCode, Json<PurchaseReturnResponse>), AppError> {
    let lines: Vec<ReturnLine> = body
        .items
        .into_iter()
        .map(|item| ReturnLine {
            product_id: item.product_id,
            quantity: item.quantity,
        })
        .collect();

    let created = service::create(
        &state.pool,
        CreatePurchaseReturnInput {
            purchase_id,
            actor: user.id(),
            reason: body.reason.as_deref().unwrap_or_default(),
            lines: &lines,
            surplus_mode: body.surplus_mode,
            idempotency_key: body.idempotency_key.as_deref(),
        },
    )
    .await?;

    let status = if created.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(to_response(created.detail))))
}

/// Returnable lines, open payable, wallet refund capacity, and issued returns
/// for one purchase.
#[utoipa::path(
    get,
    operation_id = "purchase_returns_purchase_returns",
    path = "/api/v1/purchases/{id}/returns",
    tag = "purchase_returns",
    params(("id" = Uuid, Path, description = "Purchase ID")),
    responses(
        (status = 200, description = "Return summary for the purchase", body = PurchaseReturnsSummaryResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Purchase not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn purchase_returns(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(purchase_id): AppPath<Uuid>,
) -> Result<Json<PurchaseReturnsSummaryResponse>, AppError> {
    let summary = service::for_purchase(&state.pool, purchase_id).await?;

    Ok(Json(PurchaseReturnsSummaryResponse {
        purchase_id: summary.purchase_id,
        purchase_doc_number: summary.purchase_doc_number,
        purchase_status: summary.purchase_status,
        supplier_id: summary.supplier_id,
        supplier_name: summary.supplier_name,
        supplier_tax_id: summary.supplier_tax_id,
        purchase_total: format_money(summary.purchase_total),
        returned_total: format_money(summary.returned_total),
        returnable_total: format_money(summary.returnable_total),
        purchase_outstanding: format_money(summary.purchase_outstanding),
        wallet_refundable_capacity: format_money(summary.wallet_refundable_capacity),
        items: summary
            .lines
            .into_iter()
            .map(|line| {
                let returnable = format_quantity(line.returnable_quantity());
                ReturnablePurchaseLineResponse {
                    product_id: line.product_id,
                    product_name: line.product_name,
                    product_sku: line.product_sku,
                    unit_code: line.unit_code,
                    quantity: format_quantity(line.quantity),
                    unit_cost: format_money(line.unit_cost),
                    returned_quantity: format_quantity(line.returned_quantity),
                    returnable_quantity: returnable,
                }
            })
            .collect(),
        returns: summary.returns.into_iter().map(to_response).collect(),
    }))
}

/// Render a purchase return as an A4 PDF document.
///
/// Active returns render their parent purchase reference, returned items,
/// debt cancelled, credit granted, and refunds. Reversed returns render with
/// a diagonal `REVERSED` watermark and their reversal details. Only the `a4`
/// format is supported; `ticket80` is rejected with `400`.
#[utoipa::path(
    get,
    operation_id = "purchase_returns_get_purchase_return_pdf",
    path = "/api/v1/purchase-returns/{id}/pdf",
    tag = "purchase_returns",
    params(
        ("id" = Uuid, Path, description = "Purchase return ID"),
        crate::pdf::PdfQuery,
    ),
    responses(
        (status = 200, description = "Purchase return PDF", content_type = "application/pdf"),
        (status = 400, description = "Unsupported format or invalid query parameter", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Purchase return not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_purchase_return_pdf(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<crate::pdf::PdfQuery>,
) -> Result<axum::response::Response, AppError> {
    let detail = service::get_detail(&state.pool, id).await?;
    if query.format() != crate::pdf::PdfFormat::A4 {
        return Err(AppError::BadRequest(
            "the ticket80 format is not supported for purchase returns; use format=a4".to_string(),
        ));
    }

    let parent_purchase =
        crate::purchases::service::get_purchase(&state.pool, detail.ret.purchase_id).await?;
    let context = crate::pdf::resolve_pdf_context(&state.pool, query.lang).await?;
    let bytes = crate::pdf::purchase_returns::render_purchase_return_pdf(
        &detail,
        &parent_purchase,
        &context,
        Utc::now(),
    )
    .await
    .map_err(|err| {
        tracing::error!(error = %err, purchase_return_id = %id, "failed to render purchase return PDF");
        AppError::Internal("failed to render purchase return PDF".to_string())
    })?;

    let filename = crate::pdf::format_doc_number(
        crate::pdf::DocNumberKind::PurchaseReturn,
        detail.ret.doc_number,
        context.locale,
    );
    Ok(crate::pdf::pdf_response(
        bytes,
        &filename,
        query.disposition(),
    ))
}

/// Reverse a purchase return via an auditable contra-entry and matching
/// `purchase_return_reversal` stock movements.
///
/// Reverses the purchase return's purchases-cost, supplier AP, and any wallet
/// refund journal lines atomically while restoring the returned inventory back
/// into stock. Accessible to both `owner` and `manager` roles. Rejects
/// zero-total purchase returns (no journal entry), double reversals, and active
/// downstream credit refunds with `409 Conflict`.
#[utoipa::path(
    post,
    operation_id = "purchase_returns_reverse_purchase_return",
    path = "/api/v1/purchase-returns/{id}/reverse",
    tag = "purchase_returns",
    params(("id" = Uuid, Path, description = "Purchase return ID")),
    request_body = ReversePurchaseReturnRequest,
    responses(
        (status = 200, description = "Purchase return reversed (or idempotent replay)", body = PurchaseReturnResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Purchase return not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Zero-total purchase return with no ledger entry, already reversed, idempotency conflict, active downstream credit refund, or busy purchase/product/supplier account",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
        (status = 422, description = "Blank or oversized reason or invalid idempotency key",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
    )
)]
async fn reverse_purchase_return(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(purchase_return_id): AppPath<Uuid>,
    AppJson(body): AppJson<ReversePurchaseReturnRequest>,
) -> Result<Json<PurchaseReturnResponse>, AppError> {
    let detail = service::reverse(
        &state.pool,
        purchase_return_id,
        ReversePurchaseReturnInput {
            reason: body.reason,
            idempotency_key: body.idempotency_key,
            actor_id: user.id(),
        },
    )
    .await?;

    Ok(Json(to_response(detail)))
}

// --- Mapping ------------------------------------------------------------

use crate::money::{format_money, format_quantity};

fn to_response(detail: PurchaseReturnDetail) -> PurchaseReturnResponse {
    PurchaseReturnResponse {
        id: detail.ret.id,
        doc_number: detail.ret.doc_number,
        purchase_id: detail.ret.purchase_id,
        surplus_mode: detail.ret.surplus_mode,
        reason: detail.ret.reason,
        total: format_money(detail.ret.total),
        debt_cancelled: format_money(detail.debt_cancelled),
        credit_granted: format_money(detail.credit_granted),
        items: detail
            .items
            .into_iter()
            .map(|item| {
                let subtotal = format_money(item.subtotal());
                PurchaseReturnItemResponse {
                    product_id: item.product_id,
                    product_name: item.product_name,
                    product_sku: item.product_sku,
                    unit_code: item.unit_code,
                    quantity: format_quantity(item.quantity),
                    unit_cost: format_money(item.unit_cost),
                    subtotal,
                }
            })
            .collect(),
        refunds: detail
            .refunds
            .into_iter()
            .map(|refund| PurchaseReturnRefundResponse {
                wallet_id: refund.wallet_id,
                wallet_name: refund.wallet_name,
                payment_method_id: refund.payment_method_id,
                payment_method_name: refund.payment_method_name,
                amount: format_money(refund.amount),
            })
            .collect(),
        payment_id: detail.ret.payment_id,
        payment_doc_number: detail.ret.payment_doc_number,
        is_reversed: detail.ret.is_reversed,
        reversal_entry_id: detail.ret.reversal_entry_id,
        reversed_at: detail.ret.reversed_at,
        reversal_reason: detail.ret.reversal_reason,
        created_at: detail.ret.created_at,
        operator: detail.ret.operator,
    }
}

impl From<PurchaseReturnsError> for AppError {
    fn from(err: PurchaseReturnsError) -> Self {
        match err {
            PurchaseReturnsError::PurchaseNotFound
            | PurchaseReturnsError::PurchaseReturnNotFound => AppError::NotFound,
            PurchaseReturnsError::PurchaseNotReturnable
            | PurchaseReturnsError::ReturnExceedsPurchase { .. }
            | PurchaseReturnsError::InsufficientWalletRefundCapacity { .. }
            | PurchaseReturnsError::SupplierInactive
            | PurchaseReturnsError::SupplierBusy
            | PurchaseReturnsError::ZeroTotalNoLedgerEntry
            | PurchaseReturnsError::ReversalBusy
            | PurchaseReturnsError::AlreadyReversed
            | PurchaseReturnsError::IdempotencyConflict
            | PurchaseReturnsError::DownstreamCreditRefundActive => {
                AppError::Conflict(err.to_string())
            }
            PurchaseReturnsError::ExceedsReturnable {
                product_name,
                available,
                requested,
            } => AppError::Conflict(format!(
                "cannot return {} of {product_name}: only {} left to return",
                format_quantity(requested),
                format_quantity(available)
            )),
            PurchaseReturnsError::InsufficientStock {
                product_name,
                available,
                requested,
            } => AppError::Conflict(format!(
                "insufficient stock for {product_name}: available {}, requested {}",
                format_quantity(available),
                format_quantity(requested)
            )),
            PurchaseReturnsError::Empty
            | PurchaseReturnsError::QuantityNotPositive
            | PurchaseReturnsError::QuantityPrecision
            | PurchaseReturnsError::QuantityTooLarge
            | PurchaseReturnsError::QuantityNotWhole { .. }
            | PurchaseReturnsError::TotalTooLarge
            | PurchaseReturnsError::DuplicateProduct
            | PurchaseReturnsError::ReasonTooLong
            | PurchaseReturnsError::IdempotencyKeyMissing
            | PurchaseReturnsError::IdempotencyKeyTooLong
            | PurchaseReturnsError::ProductNotInPurchase => AppError::Validation(err.to_string()),
            PurchaseReturnsError::Validation(detail) => AppError::Validation(detail),
            PurchaseReturnsError::QuantityRuleConflict => {
                AppError::Conflict(crate::error::QUANTITY_RULE_CONFLICT_MESSAGE.into())
            }
            PurchaseReturnsError::Internal(repo) => AppError::Internal(repo.to_string()),
        }
    }
}
