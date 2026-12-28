//! Credit-note HTTP handlers.
//!
//! Creating a note returns the full document: its lines, its total and the
//! refunds, so the client follows the money into its wallets without a second
//! request. Reading the same route reports what is left to return on the sale
//! and every note already issued against it.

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
use crate::credit_notes::model::{CreditNoteDetail, CreditNoteSurplusMode, ReturnLine};
use crate::credit_notes::service::{self, CreditNotesError, ReverseCreditNoteInput};
use crate::error::AppError;
use crate::extract::{AppJson, AppPath, AppQuery};
use crate::sales::model::SaleStatus;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/sales/{id}/credit-notes",
            get(sale_credit_notes).post(create_credit_note),
        )
        .route("/credit-notes/{id}/pdf", get(get_credit_note_pdf))
        .route("/credit-notes/{id}/reverse", post(reverse_credit_note))
}

// --- DTOs ---------------------------------------------------------------

/// One line to return. The price is not sent: it is the one charged on the sale.
#[derive(Deserialize, ToSchema)]
pub struct CreditNoteLineRequest {
    pub product_id: Uuid,
    #[schema(value_type = String, example = "1")]
    pub quantity: Decimal,
}

/// A return. The total is not sent: the server calculates it.
#[derive(Deserialize, ToSchema)]
pub struct CreateCreditNoteRequest {
    /// Why the goods came back. Optional: omit it, send `null`, or leave it
    /// blank when there is nothing to add; a given reason is kept on the
    /// document, trimmed, at most 200 characters.
    #[serde(default)]
    #[schema(max_length = 200)]
    pub reason: Option<String>,
    pub items: Vec<CreditNoteLineRequest>,
    /// How to handle any paid surplus above the sale's open debt
    /// (`wallet_refund` by default, or `customer_credit`).
    #[serde(default)]
    pub surplus_mode: CreditNoteSurplusMode,
    /// Optional retry key. A repeated create with the same key and sale
    /// returns the first note instead of issuing another one.
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

/// Request payload for reversing a credit note via an auditable contra-entry.
#[derive(Deserialize, ToSchema)]
pub struct ReverseCreditNoteRequest {
    /// Why this credit note is being reversed. Required, non-blank after
    /// trimming, at most 500 characters.
    #[schema(min_length = 1, max_length = 500)]
    pub reason: String,
    /// Optional retry key (trimmed, 1..=100 characters). Re-sending the same
    /// key with the same reason returns `200 OK` with the reversed credit note
    /// instead of failing with `409 Conflict`.
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct CreditNoteItemResponse {
    pub product_id: Uuid,
    /// Product name snapshot copied from the credited sale line.
    pub product_name: String,
    /// Product SKU snapshot copied from the credited sale line (`null` when
    /// the sale line had no SKU).
    pub product_sku: Option<String>,
    /// Product unit code snapshot copied from the credited sale line.
    pub unit_code: String,
    pub quantity: String,
    pub unit_price: String,
    pub subtotal: String,
}

/// Where the money went back.
#[derive(Serialize, ToSchema)]
pub struct CreditNoteRefundResponse {
    pub wallet_id: Uuid,
    pub wallet_name: String,
    pub payment_method_id: Uuid,
    pub payment_method_name: String,
    pub amount: String,
}

#[derive(Serialize, ToSchema)]
pub struct CreditNoteResponse {
    pub id: Uuid,
    /// Sequential human-readable document number assigned when the credit note is issued.
    pub doc_number: i64,
    /// The sale being corrected. The sale itself never changes.
    pub sale_id: Uuid,
    /// Operator-chosen surplus handling for this credit note.
    pub surplus_mode: CreditNoteSurplusMode,
    /// The operator's reason for the return, or `null` when none was given.
    pub reason: Option<String>,
    /// Calculated by the server from the returned quantities.
    pub total: String,
    /// Open customer-account debt cancelled by this note.
    pub debt_cancelled: String,
    /// Paid surplus credited to the customer's account (`return_credit`).
    pub credit_granted: String,
    pub items: Vec<CreditNoteItemResponse>,
    pub refunds: Vec<CreditNoteRefundResponse>,
    /// Operational payment header ID created when wallet refunds were posted;
    /// `null` for debt-only, `customer_credit`, zero-total, or legacy notes.
    pub payment_id: Option<Uuid>,
    /// Sequential operational payment document number (`payments.doc_number`);
    /// `null` when no operational payment header was recorded.
    pub payment_doc_number: Option<i64>,
    /// Whether this credit note's journal entry has been reversed by a contra-entry.
    pub is_reversed: bool,
    /// Journal entry id of the contra-entry reversal, or `null` when active.
    pub reversal_entry_id: Option<Uuid>,
    /// Timestamp when the contra-entry reversal was posted, or `null` when active.
    pub reversed_at: Option<DateTime<Utc>>,
    /// Reason recorded on the contra-entry reversal, or `null` when active or omitted.
    pub reversal_reason: Option<String>,
    pub created_at: DateTime<Utc>,
    /// Public operator attribution for the user who issued the credit note.
    pub operator: Option<crate::auth::ActorRef>,
}

/// A charged line, with the quantity already credited and what can still come
/// back.
#[derive(Serialize, ToSchema)]
pub struct CreditableLineResponse {
    pub product_id: Uuid,
    /// Product name snapshot from the completed parent sale line.
    pub product_name: String,
    /// Product SKU snapshot from the completed parent sale line (`null` when
    /// the sale line had no SKU).
    pub product_sku: Option<String>,
    /// Product unit code snapshot from the completed parent sale line.
    pub unit_code: String,
    pub quantity: String,
    pub unit_price: String,
    pub credited_quantity: String,
    pub returnable_quantity: String,
}

/// The sale's credits: its charged lines, the money still refundable, and
/// the notes already issued.
#[derive(Serialize, ToSchema)]
pub struct SaleCreditNotesResponse {
    pub sale_id: Uuid,
    /// Sequential human-readable document number of the parent sale (`null` while draft).
    pub sale_doc_number: Option<i64>,
    pub sale_status: SaleStatus,
    pub customer_id: Option<Uuid>,
    pub customer_name: Option<String>,
    /// Customer tax ID snapshot frozen on the parent completed sale (`null`
    /// for anonymous sales or customers without a tax ID).
    pub customer_tax_id: Option<String>,
    pub sale_total: String,
    pub refunded_total: String,
    /// The money allowance create still enforces: `sale_total` minus
    /// `refunded_total`, floored at zero. Once it reaches zero, further notes
    /// are refused even if units remain.
    pub refundable_total: String,
    /// Remaining unpaid customer-account debt on this sale.
    pub sale_outstanding: String,
    /// Maximum surplus still refundable to wallets on this sale.
    pub wallet_refundable_capacity: String,
    pub items: Vec<CreditableLineResponse>,
    pub credit_notes: Vec<CreditNoteResponse>,
}

// --- Handlers -----------------------------------------------------------

/// Return part or all of a charged sale.
///
/// Creates a credit note: the goods rejoin stock, the note first cancels what
/// the sale still owes on the customer's account, and the paid surplus is
/// then disposed of by `surplus_mode` — refunded through the tenders that
/// collected the payment, in proportion to their remaining capacity, or kept
/// as `customer_credit` advance credit when the sale names a customer. The
/// sale is never edited; a sale can be returned in several notes, but the
/// total returned per product can never exceed what was sold and the refunds
/// can never exceed what the sale charged. An optional idempotency key makes
/// a retry return the original note with 200 instead of issuing a duplicate.
#[utoipa::path(
    post,
    operation_id = "credit_notes_create_credit_note",
    path = "/api/v1/sales/{id}/credit-notes",
    tag = "credit_notes",
    params(("id" = Uuid, Path, description = "Sale ID")),
    request_body = CreateCreditNoteRequest,
    responses(
        (status = 201, description = "Credit note issued", body = CreditNoteResponse),
        (status = 200, description = "Existing credit note returned for a repeated idempotency key",
         body = CreditNoteResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Sale not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Sale not completed, more than what can still be returned, refunds that would cross what the sale charged, remaining wallet capacity too small for a wallet refund, or a busy customer account; the detail names the money allowance or capacity left",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid reason, key, line or quantity, or `customer_credit` on a walk-in sale with no customer",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
    )
)]
async fn create_credit_note(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(sale_id): AppPath<Uuid>,
    AppJson(body): AppJson<CreateCreditNoteRequest>,
) -> Result<(StatusCode, Json<CreditNoteResponse>), AppError> {
    let lines: Vec<ReturnLine> = body
        .items
        .into_iter()
        .map(|item| ReturnLine {
            product_id: item.product_id,
            quantity: item.quantity,
        })
        .collect();

    let note = service::create_with_options(
        &state.pool,
        sale_id,
        user.id(),
        body.reason.as_deref().unwrap_or_default(),
        &lines,
        body.surplus_mode,
        body.idempotency_key.as_deref(),
    )
    .await?;

    // A replay did not create a document, so reporting 201 would make a client
    // count the same return twice.
    let status = if note.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(to_response(note.detail))))
}

/// The credits of a sale: what was charged, what came back and where the money
/// of each note went. A draft has no stored total, so the charged lines decide
/// it; the refunded total is the sum of the notes already issued, and
/// `refundable_total` is the money allowance create still enforces
/// (`sale_total − refunded_total`). Quantities and money can run out together:
/// once the allowance reaches zero, further notes are refused even if units
/// remain.
#[utoipa::path(
    get,
    operation_id = "credit_notes_sale_credit_notes",
    path = "/api/v1/sales/{id}/credit-notes",
    tag = "credit_notes",
    params(("id" = Uuid, Path, description = "Sale ID")),
    responses(
        (status = 200, description = "Credits of the sale", body = SaleCreditNotesResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Sale not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn sale_credit_notes(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(sale_id): AppPath<Uuid>,
) -> Result<Json<SaleCreditNotesResponse>, AppError> {
    let summary = service::for_sale(&state.pool, sale_id).await?;

    Ok(Json(SaleCreditNotesResponse {
        sale_id: summary.sale_id,
        sale_doc_number: summary.sale_doc_number,
        sale_status: summary.sale_status,
        customer_id: summary.customer_id,
        customer_name: summary.customer_name,
        customer_tax_id: summary.customer_tax_id,
        sale_total: format_money(summary.sale_total),
        refunded_total: format_money(summary.refunded_total),
        refundable_total: format_money(summary.refundable_total),
        sale_outstanding: format_money(summary.sale_outstanding),
        wallet_refundable_capacity: format_money(summary.wallet_refundable_capacity),
        items: summary
            .lines
            .into_iter()
            .map(|line| {
                let returnable = format_quantity(line.returnable_quantity());
                CreditableLineResponse {
                    product_id: line.product_id,
                    product_name: line.product_name,
                    product_sku: line.product_sku,
                    unit_code: line.unit_code,
                    quantity: format_quantity(line.quantity),
                    unit_price: format_money(line.unit_price),
                    credited_quantity: format_quantity(line.credited_quantity),
                    returnable_quantity: returnable,
                }
            })
            .collect(),
        credit_notes: summary.notes.into_iter().map(to_response).collect(),
    }))
}

/// Render a credit note as an A4 PDF document.
///
/// Active notes render their parent sale reference, returned items, debt
/// cancelled, credit granted, and refunds. Reversed notes render with a
/// diagonal `REVERSED` watermark and their reversal details. Only the `a4`
/// format is supported; `ticket80` is rejected with `400`.
#[utoipa::path(
    get,
    operation_id = "credit_notes_get_credit_note_pdf",
    path = "/api/v1/credit-notes/{id}/pdf",
    tag = "credit_notes",
    params(
        ("id" = Uuid, Path, description = "Credit note ID"),
        crate::pdf::PdfQuery,
    ),
    responses(
        (status = 200, description = "Credit note PDF", content_type = "application/pdf"),
        (status = 400, description = "Unsupported format or invalid query parameter", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Credit note not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_credit_note_pdf(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<crate::pdf::PdfQuery>,
) -> Result<axum::response::Response, AppError> {
    let detail = service::get_detail(&state.pool, id).await?;
    if query.format() != crate::pdf::PdfFormat::A4 {
        return Err(AppError::BadRequest(
            "the ticket80 format is not supported for credit notes; use format=a4".to_string(),
        ));
    }

    let parent_sale = crate::sales::service::get(&state.pool, detail.note.sale_id).await?;
    let context = crate::pdf::resolve_pdf_context(&state.pool, query.lang).await?;
    let bytes = crate::pdf::credit_notes::render_credit_note_pdf(
        &detail,
        &parent_sale,
        &context,
        Utc::now(),
    )
    .await
    .map_err(|err| {
        tracing::error!(error = %err, credit_note_id = %id, "failed to render credit note PDF");
        AppError::Internal("failed to render credit note PDF".to_string())
    })?;

    let filename = crate::pdf::format_doc_number(
        crate::pdf::DocNumberKind::CreditNote,
        detail.note.doc_number,
        context.locale,
    );
    Ok(crate::pdf::pdf_response(
        bytes,
        &filename,
        query.disposition(),
    ))
}

/// Reverse a credit note via an auditable contra-entry and matching
/// `credit_note_reversal` stock movements.
///
/// Reverses the credit note's revenue, customer AR, and any wallet refund
/// journal lines atomically while deducting the returned inventory back out of
/// stock. Accessible to both `owner` and `manager` roles. Rejects zero-total
/// credit notes (no journal entry), double reversals, active downstream credit
/// refunds, and insufficient stock with `409 Conflict`.
#[utoipa::path(
    post,
    operation_id = "credit_notes_reverse_credit_note",
    path = "/api/v1/credit-notes/{id}/reverse",
    tag = "credit_notes",
    params(("id" = Uuid, Path, description = "Credit note ID")),
    request_body = ReverseCreditNoteRequest,
    responses(
        (status = 200, description = "Credit note reversed (or idempotent replay)", body = CreditNoteResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Credit note not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Zero-total credit note with no ledger entry, already reversed, idempotency conflict, active downstream credit refund, insufficient stock, or busy sale/product/customer account",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
        (status = 422, description = "Blank or oversized reason or invalid idempotency key",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
    )
)]
async fn reverse_credit_note(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(credit_note_id): AppPath<Uuid>,
    AppJson(body): AppJson<ReverseCreditNoteRequest>,
) -> Result<Json<CreditNoteResponse>, AppError> {
    let detail = service::reverse(
        &state.pool,
        credit_note_id,
        ReverseCreditNoteInput {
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

fn to_response(detail: CreditNoteDetail) -> CreditNoteResponse {
    CreditNoteResponse {
        id: detail.note.id,
        doc_number: detail.note.doc_number,
        sale_id: detail.note.sale_id,
        surplus_mode: detail.note.surplus_mode,
        reason: detail.note.reason,
        total: format_money(detail.note.total),
        debt_cancelled: format_money(detail.debt_cancelled),
        credit_granted: format_money(detail.credit_granted),
        items: detail
            .items
            .into_iter()
            .map(|item| {
                let subtotal = format_money(item.subtotal());
                CreditNoteItemResponse {
                    product_id: item.product_id,
                    product_name: item.product_name,
                    product_sku: item.product_sku,
                    unit_code: item.unit_code,
                    quantity: format_quantity(item.quantity),
                    unit_price: format_money(item.unit_price),
                    subtotal,
                }
            })
            .collect(),
        refunds: detail
            .refunds
            .into_iter()
            .map(|refund| CreditNoteRefundResponse {
                wallet_id: refund.wallet_id,
                wallet_name: refund.wallet_name,
                payment_method_id: refund.payment_method_id,
                payment_method_name: refund.payment_method_name,
                amount: format_money(refund.amount),
            })
            .collect(),
        payment_id: detail.note.payment_id,
        payment_doc_number: detail.note.payment_doc_number,
        is_reversed: detail.note.is_reversed,
        reversal_entry_id: detail.note.reversal_entry_id,
        reversed_at: detail.note.reversed_at,
        reversal_reason: detail.note.reversal_reason,
        created_at: detail.note.created_at,
        operator: detail.note.operator,
    }
}

impl From<CreditNotesError> for AppError {
    fn from(err: CreditNotesError) -> Self {
        match err {
            CreditNotesError::SaleNotFound | CreditNotesError::CreditNoteNotFound => {
                AppError::NotFound
            }
            CreditNotesError::SaleNotCreditable => AppError::Conflict(err.to_string()),
            CreditNotesError::ExceedsReturnable {
                product_name,
                available,
                requested,
            } => AppError::Conflict(format!(
                "cannot return {} of {product_name}: only {} left to return",
                format_quantity(requested),
                format_quantity(available)
            )),
            CreditNotesError::InsufficientStock {
                product_name,
                available,
                required,
            } => AppError::Conflict(format!(
                "insufficient stock for {product_name}: available {}, requested {}",
                format_quantity(available),
                format_quantity(required)
            )),
            CreditNotesError::Empty
            | CreditNotesError::QuantityNotPositive
            | CreditNotesError::QuantityPrecision
            | CreditNotesError::QuantityTooLarge
            | CreditNotesError::QuantityNotWhole { .. }
            | CreditNotesError::TotalTooLarge
            | CreditNotesError::DuplicateProduct
            | CreditNotesError::ReasonTooLong
            | CreditNotesError::IdempotencyKeyMissing
            | CreditNotesError::IdempotencyKeyTooLong
            | CreditNotesError::ProductNotInSale
            | CreditNotesError::CustomerRequiredForCredit => AppError::Validation(err.to_string()),
            CreditNotesError::Validation(detail) => AppError::Validation(detail),
            CreditNotesError::RefundExceedsSale { .. }
            | CreditNotesError::InsufficientWalletRefundCapacity { .. }
            | CreditNotesError::CustomerBusy
            | CreditNotesError::ZeroTotalNoLedgerEntry
            | CreditNotesError::ReversalBusy
            | CreditNotesError::AlreadyReversed
            | CreditNotesError::IdempotencyConflict
            | CreditNotesError::DownstreamCreditRefundActive => AppError::Conflict(err.to_string()),
            CreditNotesError::QuantityRuleConflict => {
                AppError::Conflict(crate::error::QUANTITY_RULE_CONFLICT_MESSAGE.into())
            }
            CreditNotesError::Internal(repo) => AppError::Internal(repo.to_string()),
        }
    }
}
