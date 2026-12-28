//! Supplier account HTTP handlers.
//!
//! Mirrors [`crate::customer_accounts::handlers`]: every route requires an
//! authenticated session (`AuthUser`), uses RFC 7807 `application/problem+json`
//! errors in English, and formats money fields as 2-decimal strings.

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::AppState;
use crate::auth::AuthUser;
use crate::error::AppError;
use crate::extract::{AppJson, AppPath, AppQuery};
use crate::supplier_accounts::model::{
    AgingBuckets, PayableSupplier, PayablesSummary, PurchaseOutstanding, StatementOrder,
    SupplierAccountEntryKind, SupplierAccountStatement, SupplierAccountStatementEntry,
    SupplierPaymentLogItem,
};
use crate::supplier_accounts::service::{
    self, RecordedPayment, RefundedCredit, SupplierAccountError,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/suppliers/{id}/account", get(get_account_statement))
        .route(
            "/suppliers/{id}/payments",
            get(list_payments).post(record_payment),
        )
        .route("/suppliers/{id}/payments/{payment_id}", get(get_payment))
        .route(
            "/suppliers/{id}/payments/{payment_id}/pdf",
            get(get_payment_pdf),
        )
        .route("/suppliers/{id}/credit-refunds", post(refund_credit))
        .route("/accounts/payables", get(list_payables))
}

// --- DTOs ---------------------------------------------------------------

/// Which completed purchase one slice of a supplier payment applies to.
#[derive(Deserialize, ToSchema)]
pub struct SupplierPaymentAllocationRequest {
    pub purchase_id: Uuid,
    #[schema(value_type = String, example = "150.00")]
    pub amount: Decimal,
}

/// A payment to a supplier: money leaving a wallet, and the completed
/// purchases it pays.
///
/// The allocations are the operator's decision and are applied first; any
/// remainder is then allocated automatically oldest-first across the
/// supplier's open purchases, and only the surplus left after that pass
/// becomes unapplied advance credit with the supplier.
#[derive(Deserialize, ToSchema)]
pub struct RecordSupplierPaymentRequest {
    /// Optional retry key. A repeated payment with the same key returns the
    /// first payment with `200` instead of paying twice.
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
    pub payment_method_id: Uuid,
    #[schema(value_type = String, example = "150.00")]
    pub amount: Decimal,
    #[serde(default)]
    pub allocations: Vec<SupplierPaymentAllocationRequest>,
    /// Optional external payment reference (check, transfer, or card voucher).
    #[schema(max_length = 120)]
    pub reference_number: Option<String>,
    #[schema(max_length = 500)]
    pub note: Option<String>,
}

/// One allocated purchase with what it still owes after this payment.
#[derive(Serialize, ToSchema)]
pub struct SupplierPaymentAllocationResponse {
    pub purchase_id: Uuid,
    /// The purchase's outstanding payable after this payment's allocation.
    #[schema(value_type = String, example = "40.00")]
    pub outstanding: String,
}

#[derive(Serialize, ToSchema)]
pub struct SupplierPaymentResponse {
    /// The ledger entry that recorded the payment.
    pub payment_id: Uuid,
    /// The `supplier_account_payment` movement that carried the money out of
    /// the wallet.
    pub wallet_movement_id: Uuid,
    /// Unified operational payment header id (`payments.id`), or `null` for
    /// legacy baseline replays recorded without a `payments` header.
    pub operational_payment_id: Option<Uuid>,
    /// Sequential human-readable payment document number (`payments.doc_number`),
    /// or `null` for legacy baseline replays.
    pub doc_number: Option<i64>,
    /// Optional external payment reference recorded on the tender.
    pub reference_number: Option<String>,
    /// The supplier's balance after the payment. Positive: we still owe the
    /// supplier. Negative: we hold advance credit with them.
    #[schema(value_type = String, example = "40.00")]
    pub balance: String,
    /// Money paid to the supplier not yet allocated to a purchase or refunded.
    #[schema(value_type = String, example = "90.00")]
    pub available_credit: String,
    pub allocations: Vec<SupplierPaymentAllocationResponse>,
}

/// A credit refund: unapplied advance credit returned by a supplier into a
/// wallet.
#[derive(Deserialize, ToSchema)]
pub struct RefundSupplierCreditRequest {
    pub payment_method_id: Uuid,
    #[schema(value_type = String, example = "50.00")]
    pub amount: Decimal,
    /// Why the supplier refunded the advance credit. Required and non-blank.
    #[schema(max_length = 500)]
    pub note: String,
    /// Optional external payment reference (check, transfer, or card voucher).
    #[schema(max_length = 120)]
    pub reference_number: Option<String>,
    /// Optional retry key. A repeated refund with the same key returns the
    /// first refund with `200` instead of booking the inflow twice.
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct SupplierCreditRefundResponse {
    /// The ledger entry that recorded the refund.
    pub refund_id: Uuid,
    /// The `supplier_account_refund` movement that carried the money into the
    /// wallet.
    pub wallet_movement_id: Uuid,
    /// Unified operational payment header id (`payments.id`), or `null` for
    /// legacy baseline replays recorded without a `payments` header.
    pub operational_payment_id: Option<Uuid>,
    /// Sequential human-readable payment document number (`payments.doc_number`),
    /// or `null` for legacy baseline replays.
    pub doc_number: Option<i64>,
    /// Optional external payment reference recorded on the tender.
    pub reference_number: Option<String>,
    /// The supplier's balance after the refund. Never positive after a refund.
    #[schema(value_type = String, example = "-20.00")]
    pub balance: String,
    /// Advance credit remaining after the refund.
    #[schema(value_type = String, example = "20.00")]
    pub available_credit: String,
}

#[derive(Deserialize, utoipa::IntoParams)]
// `offset` is gone from these logs: a client still sending it — or any other
// parameter the route does not declare — is rejected loudly instead of
// silently reading the first page.
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct ListSupplierAccountLogQuery {
    /// Maximum number of entries to return (default 50, clamped to 1..=200).
    pub limit: Option<i64>,
    /// The last entry the caller saw; omit for the first page.
    pub before_id: Option<Uuid>,
}

/// Window over a portfolio report (`/accounts/payables`).
///
/// The totals and aging describe the whole matching report, search included;
/// only the `items` array is windowed (default 50, clamped to 1..=200).
#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListReportQuery {
    /// Maximum number of suppliers to return (default 50, clamped to 1..=200).
    pub limit: Option<i64>,
    /// Suppliers to skip from the first (default 0).
    pub offset: Option<i64>,
    /// Matches the supplier name or their tax id, case-insensitively.
    pub search: Option<String>,
}

/// Window over the ledger entries of a supplier account statement.
///
/// Entries are paginated by default (default 100, clamped to 1..=500);
/// `entries_total` still reports the whole ledger. `order` chooses the end the
/// window starts from, so a screen opens on the newest entry in one request.
#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListStatementQuery {
    /// Maximum number of entries to return (default 100, clamped to 1..=500).
    pub limit: Option<i64>,
    /// Entries to skip from the start of the chosen order (default 0).
    pub offset: Option<i64>,
    /// `oldest_first` (default) or `newest_first`.
    pub order: Option<StatementOrder>,
}

/// One ledger line in a supplier's account statement, with the running balance
/// right after it.
#[derive(Serialize, ToSchema)]
pub struct SupplierAccountStatementEntryResponse {
    pub id: Uuid,
    pub journal_entry_id: Uuid,
    pub seq: i64,
    pub kind: SupplierAccountEntryKind,
    /// Signed effect on the balance: positive grows what we owe, negative
    /// shrinks it.
    #[schema(value_type = String, example = "150.00")]
    pub amount: String,
    /// Supplier's running balance immediately after this entry.
    #[schema(value_type = String, example = "150.00")]
    pub running_balance: String,
    pub purchase_id: Option<Uuid>,
    pub purchase_return_id: Option<Uuid>,
    /// Sequential document number of the originating purchase (`purchase_charge`),
    /// purchase return (`purchase_return`, `return_refund`), operational
    /// payment (`payment`, `credit_refund`), or reversed document (`reversal`);
    /// `null` for legacy baseline entries lacking a `payments` header.
    pub doc_number: Option<i64>,
    /// Unified operational payment header id (`payments.id`) for cash-paired
    /// lines (`payment`, `return_refund`, `credit_refund`) or reversals of
    /// cash-paired lines, when recorded.
    pub operational_payment_id: Option<Uuid>,
    /// Optional external payment reference recorded on the paired tender.
    pub reference_number: Option<String>,
    pub wallet_movement_id: Option<Uuid>,
    pub note: Option<String>,
    /// Whether this entry's journal entry has been reversed by a contra-entry.
    pub is_reversed: bool,
    /// Journal entry id offset by this contra-entry reversal, or `null` for
    /// original posting lines.
    pub reverses_entry_id: Option<Uuid>,
    /// Public operator attribution for the user who recorded the entry.
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
}

/// One completed purchase that still has an open payable on the supplier's
/// account.
#[derive(Serialize, ToSchema)]
pub struct OutstandingPurchaseResponse {
    pub purchase_id: Uuid,
    /// Sequential human-readable document number of the purchase.
    pub doc_number: Option<i64>,
    pub completed_at: DateTime<Utc>,
    /// Optional payment due date (`YYYY-MM-DD`).
    pub due_date: Option<NaiveDate>,
    #[schema(value_type = String, example = "200.00")]
    pub charged: String,
    #[schema(value_type = String, example = "20.00")]
    pub cancelled: String,
    #[schema(value_type = String, example = "80.00")]
    pub allocated: String,
    #[schema(value_type = String, example = "100.00")]
    pub outstanding: String,
}

/// Complete account statement for one supplier: entries in the requested
/// order with a running balance, current position, and every purchase with
/// open payable.
#[derive(Serialize, ToSchema)]
pub struct SupplierAccountResponse {
    pub supplier_id: Uuid,
    /// Current signed balance. Positive: we owe the supplier. Negative: we
    /// hold advance credit with them.
    #[schema(value_type = String, example = "100.00")]
    pub balance: String,
    /// Paid money not yet allocated to a purchase or refunded.
    #[schema(value_type = String, example = "0.00")]
    pub available_credit: String,
    /// Sum of what every open purchase still owes.
    #[schema(value_type = String, example = "100.00")]
    pub outstanding_total: String,
    /// Ledger entries in the requested order (`oldest_first` by default,
    /// `newest_first` for recent activity first), each carrying the running
    /// balance after it (default 100 per page, clamped to 1..=500).
    /// `entries_total` is the whole ledger either way.
    pub entries: Vec<SupplierAccountStatementEntryResponse>,
    /// Ledger entries in the whole statement, not just this page.
    pub entries_total: i64,
    /// Purchases with `outstanding > 0`, oldest first.
    pub outstanding_purchases: Vec<OutstandingPurchaseResponse>,
}

/// One purchase allocation inside the supplier payment write log.
#[derive(Serialize, ToSchema)]
pub struct SupplierPaymentLogAllocationResponse {
    pub purchase_id: Uuid,
    /// Sequential human-readable document number of the allocated purchase.
    pub purchase_doc_number: Option<i64>,
    #[schema(value_type = String, example = "50.00")]
    pub amount: String,
    pub created_at: DateTime<Utc>,
}

/// One supplier payment returned by `GET /suppliers/{id}/payments`.
#[derive(Serialize, ToSchema)]
pub struct SupplierPaymentLogResponse {
    pub payment_id: Uuid,
    pub wallet_movement_id: Uuid,
    /// Unified operational payment header id (`payments.id`), or `null` for
    /// legacy baseline entries lacking a `payments` header.
    pub operational_payment_id: Option<Uuid>,
    /// Sequential human-readable payment document number (`payments.doc_number`),
    /// or `null` for legacy baseline entries.
    pub doc_number: Option<i64>,
    pub wallet_id: Uuid,
    pub payment_method_id: Option<Uuid>,
    /// Positive amount paid.
    #[schema(value_type = String, example = "150.00")]
    pub amount: String,
    /// Sum of allocations pointing at this payment.
    #[schema(value_type = String, example = "100.00")]
    pub allocated_total: String,
    pub allocations: Vec<SupplierPaymentLogAllocationResponse>,
    /// Optional external payment reference recorded on the tender.
    pub reference_number: Option<String>,
    pub note: Option<String>,
    /// Whether this payment's journal entry has been reversed by a contra-entry.
    pub is_reversed: bool,
    /// Journal entry id of the contra-entry reversal, or `null` when active.
    pub reversal_entry_id: Option<Uuid>,
    /// Timestamp when the contra-entry reversal was posted, or `null` when active.
    pub reversed_at: Option<DateTime<Utc>>,
    /// Reason recorded on the contra-entry reversal, or `null` when active or omitted.
    pub reversal_reason: Option<String>,
    /// Public operator attribution for the user who recorded the entry.
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
}

/// Open purchase payables split into aging buckets from each purchase's
/// `completed_at` timestamp (`0-30`, `31-60`, `61-90`, `90+`).
#[derive(Serialize, ToSchema)]
pub struct PayablesAgingBucketsResponse {
    #[schema(value_type = String, example = "100.00")]
    pub days_0_30: String,
    #[schema(value_type = String, example = "50.00")]
    pub days_31_60: String,
    #[schema(value_type = String, example = "0.00")]
    pub days_61_90: String,
    #[schema(value_type = String, example = "25.00")]
    pub days_90_plus: String,
}

/// One supplier with an open account position (`balance != 0` or
/// `available_credit != 0`).
#[derive(Serialize, ToSchema)]
pub struct PayableSupplierResponse {
    pub supplier_id: Uuid,
    pub supplier_name: String,
    pub tax_id: Option<String>,
    pub is_active: bool,
    #[schema(value_type = String, example = "175.00")]
    pub balance: String,
    #[schema(value_type = String, example = "0.00")]
    pub available_credit: String,
    #[schema(value_type = String, example = "175.00")]
    pub outstanding_total: String,
    pub aging: PayablesAgingBucketsResponse,
}

/// Portfolio-wide payables report across every supplier with an open account
/// position.
#[derive(Serialize, ToSchema)]
pub struct PayablesResponse {
    #[schema(value_type = String, example = "175.00")]
    pub total_balance: String,
    #[schema(value_type = String, example = "0.00")]
    pub total_available_credit: String,
    #[schema(value_type = String, example = "175.00")]
    pub total_outstanding: String,
    pub aging: PayablesAgingBucketsResponse,
    /// Suppliers on this page.
    pub items: Vec<PayableSupplierResponse>,
    /// Suppliers matching the current search in the whole report, not just
    /// this page.
    pub items_total: i64,
}

// --- Handlers -----------------------------------------------------------

/// Record a payment against a supplier's account.
///
/// One request, one transaction: money leaves the payment method's wallet as a
/// `supplier_account_payment` movement carrying the supplier and the method,
/// and the supplier's ledger records one `payment` entry linked to it.
/// The operator's allocations are applied first, any remainder is allocated
/// automatically oldest-first across the open purchases, and only the surplus
/// after that becomes unapplied advance credit with the supplier. An optional
/// idempotency key makes a retry return the first payment with `200` instead
/// of paying twice.
#[utoipa::path(
    post,
    operation_id = "supplier_accounts_record_payment",
    path = "/api/v1/suppliers/{id}/payments",
    tag = "supplier_accounts",
    params(("id" = Uuid, Path, description = "Supplier ID")),
    request_body = RecordSupplierPaymentRequest,
    responses(
        (status = 201, description = "Payment recorded: wallet outflow and ledger entry written together",
         body = SupplierPaymentResponse),
        (status = 200, description = "Existing payment returned for a repeated idempotency key; nothing was written",
         body = SupplierPaymentResponse),
        (status = 400, description = "Malformed request body or oversized reference_number or note", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown supplier, or an allocation names an unknown purchase", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Busy supplier account, or a reused idempotency key (different payload or another entry kind)", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Unknown or inactive payment method, invalid amount, overlong idempotency key, or invalid allocations", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn record_payment(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<RecordSupplierPaymentRequest>,
) -> Result<(StatusCode, Json<SupplierPaymentResponse>), AppError> {
    let allocations: Vec<(Uuid, Decimal)> = body
        .allocations
        .into_iter()
        .map(|allocation| (allocation.purchase_id, allocation.amount))
        .collect();

    let recorded = service::record_payment(
        &state.pool,
        id,
        service::RecordPaymentInput {
            payment_method_id: body.payment_method_id,
            amount: body.amount,
            allocations: &allocations,
            idempotency_key: body.idempotency_key.as_deref(),
            reference_number: body.reference_number.as_deref(),
            note: body.note.as_deref(),
            actor: user.id(),
        },
    )
    .await?;

    let status = if recorded.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(to_payment_response(recorded))))
}

/// Record refunded advance credit returned by a supplier through a wallet
/// inflow.
///
/// One request, one transaction: a `supplier_account_refund` inflow enters the
/// payment method's wallet and a `credit_refund` entry moves the supplier's
/// balance toward zero. Refused unless `amount <= min(available_credit, -balance)`.
/// An optional idempotency key returns the first refund with `200` instead of
/// booking the inflow twice.
#[utoipa::path(
    post,
    operation_id = "supplier_accounts_refund_credit",
    path = "/api/v1/suppliers/{id}/credit-refunds",
    tag = "supplier_accounts",
    params(("id" = Uuid, Path, description = "Supplier ID")),
    request_body = RefundSupplierCreditRequest,
    responses(
        (status = 201, description = "Credit refund recorded: wallet inflow and ledger entry written together",
         body = SupplierCreditRefundResponse),
        (status = 200, description = "Existing credit refund returned for a repeated idempotency key; nothing was written",
         body = SupplierCreditRefundResponse),
        (status = 400, description = "Malformed request body or oversized reference_number or note", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown supplier", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Busy supplier account, or a reused idempotency key (different payload or another entry kind)", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Unknown or inactive payment method, blank note, invalid amount, or amount exceeding refundable credit", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn refund_credit(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<RefundSupplierCreditRequest>,
) -> Result<(StatusCode, Json<SupplierCreditRefundResponse>), AppError> {
    let refunded = service::refund_credit(
        &state.pool,
        id,
        service::RefundCreditInput {
            payment_method_id: body.payment_method_id,
            amount: body.amount,
            note: &body.note,
            idempotency_key: body.idempotency_key.as_deref(),
            reference_number: body.reference_number.as_deref(),
            actor: user.id(),
        },
    )
    .await?;

    let status = if refunded.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(to_refund_response(refunded))))
}

/// Supplier account statement.
///
/// Returns ledger entries with their running balance, the supplier's current
/// balance and unapplied credit, and every completed purchase with an open
/// payable — all read from one consistent snapshot. `order` picks the end the
/// page starts from (`oldest_first` by default, `newest_first` for the other
/// end). Entries are bounded with `limit` (default 100, clamped to 1..=500)
/// and `offset` (default 0), while `entries_total` always reports the whole
/// ledger.
#[utoipa::path(
    get,
    operation_id = "supplier_accounts_get_account_statement",
    path = "/api/v1/suppliers/{id}/account",
    tag = "supplier_accounts",
    params(
        ("id" = Uuid, Path, description = "Supplier ID"),
        ListStatementQuery,
    ),
    responses(
        (status = 200, description = "Supplier account statement", body = SupplierAccountResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown supplier", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_account_statement(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<ListStatementQuery>,
) -> Result<Json<SupplierAccountResponse>, AppError> {
    let limit = query
        .limit
        .unwrap_or(crate::accounts::STATEMENT_DEFAULT_LIMIT)
        .clamp(1, crate::accounts::STATEMENT_MAX_LIMIT);
    let offset = query.offset.unwrap_or(0).max(0);

    let order = query.order.unwrap_or_default();
    let statement = service::account_statement(&state.pool, id, order, limit, offset).await?;
    Ok(Json(to_account_response(statement)))
}

/// Payment write log for one supplier, newest first.
///
/// Accepts `limit` (default 50, clamped to 1..=200) and `before_id`, the id
/// of the last entry the caller saw, to page through the log by cursor.
#[utoipa::path(
    get,
    operation_id = "supplier_accounts_list_payments",
    path = "/api/v1/suppliers/{id}/payments",
    tag = "supplier_accounts",
    params(
        ("id" = Uuid, Path, description = "Supplier ID"),
        ListSupplierAccountLogQuery,
    ),
    responses(
        (status = 200, description = "Payments recorded for this supplier", body = [SupplierPaymentLogResponse]),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown supplier", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_payments(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<ListSupplierAccountLogQuery>,
) -> Result<Json<Vec<SupplierPaymentLogResponse>>, AppError> {
    let limit = query
        .limit
        .unwrap_or(crate::accounts::LIST_DEFAULT_LIMIT)
        .clamp(1, crate::accounts::LIST_MAX_LIMIT);
    let payments = service::list_payments(&state.pool, id, limit, query.before_id).await?;
    Ok(Json(payments.into_iter().map(to_payment_log).collect()))
}

/// One supplier payment by id, so a document older than the bounded log still
/// opens with its wallet, method, allocations and positive amount.
#[utoipa::path(
    get,
    operation_id = "supplier_accounts_get_payment",
    path = "/api/v1/suppliers/{id}/payments/{payment_id}",
    tag = "supplier_accounts",
    params(
        ("id" = Uuid, Path, description = "Supplier ID"),
        ("payment_id" = Uuid, Path, description = "Ledger entry id of the payment"),
    ),
    responses(
        (status = 200, description = "The payment with wallet, method and allocations", body = SupplierPaymentLogResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown supplier or payment", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_payment(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath((id, payment_id)): AppPath<(Uuid, Uuid)>,
) -> Result<Json<SupplierPaymentLogResponse>, AppError> {
    let Some(payment) = service::get_payment(&state.pool, id, payment_id).await? else {
        return Err(AppError::NotFound);
    };
    Ok(Json(to_payment_log(payment)))
}

/// Render one supplier payment as an A4 PDF document.
///
/// Only the `a4` format is supported; `ticket80` is rejected with `400`.
#[utoipa::path(
    get,
    operation_id = "supplier_accounts_get_payment_pdf",
    path = "/api/v1/suppliers/{id}/payments/{payment_id}/pdf",
    tag = "supplier_accounts",
    params(
        ("id" = Uuid, Path, description = "Supplier ID"),
        ("payment_id" = Uuid, Path, description = "Ledger entry id of the payment"),
        crate::pdf::PdfQuery,
    ),
    responses(
        (status = 200, description = "Supplier payment PDF", content_type = "application/pdf"),
        (status = 400, description = "Unsupported format or invalid query parameter", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown supplier or payment", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_payment_pdf(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath((id, payment_id)): AppPath<(Uuid, Uuid)>,
    AppQuery(query): AppQuery<crate::pdf::PdfQuery>,
) -> Result<axum::response::Response, AppError> {
    let Some(payment) = service::get_payment(&state.pool, id, payment_id).await? else {
        return Err(AppError::NotFound);
    };
    if query.format() != crate::pdf::PdfFormat::A4 {
        return Err(AppError::BadRequest(
            "the ticket80 format is not supported for supplier payments; use format=a4".to_string(),
        ));
    }

    let supplier = crate::suppliers::service::get_supplier(&state.pool, id).await?;
    let tenders = match payment.operational_payment_id {
        Some(operational_id) => {
            crate::payments::service::get_operational_payment(
                &state.pool,
                operational_id,
                user.role().can_manage_payroll(),
            )
            .await?
            .tenders
        }
        None => Vec::new(),
    };

    let context = crate::pdf::resolve_pdf_context(&state.pool, query.lang).await?;
    let bytes = crate::pdf::treasury::render_supplier_payment_pdf(
        &payment,
        &supplier,
        &tenders,
        &context,
        Utc::now(),
    )
    .await
    .map_err(|err| {
        tracing::error!(error = %err, payment_id = %payment_id, "failed to render supplier payment PDF");
        AppError::Internal("failed to render supplier payment PDF".to_string())
    })?;

    let filename = payment
        .doc_number
        .map(|number| {
            crate::pdf::format_doc_number(
                crate::pdf::DocNumberKind::Payment,
                number,
                context.locale,
            )
        })
        .unwrap_or_else(|| format!("payment-{}", payment.entry_id));
    Ok(crate::pdf::pdf_response(
        bytes,
        &filename,
        query.disposition(),
    ))
}

/// Accounts payable report across every supplier with an open position.
///
/// Lists suppliers whose `balance != 0` or `available_credit != 0`, ordered by
/// highest balance first, with open-purchase aging buckets computed from each
/// purchase's completion date (`0-30`, `31-60`, `61-90`, `90+`). `search`
/// matches the supplier name or tax id server-side. `items` is bounded with
/// `limit` (default 50, clamped to 1..=200) and `offset` (default 0), while
/// totals, aging, and `items_total` always describe the whole matching report.
#[utoipa::path(
    get,
    operation_id = "supplier_accounts_list_payables",
    path = "/api/v1/accounts/payables",
    tag = "supplier_accounts",
    params(ListReportQuery),
    responses(
        (status = 200, description = "Open supplier positions and aging buckets", body = PayablesResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_payables(
    State(state): State<AppState>,
    _user: AuthUser,
    AppQuery(query): AppQuery<ListReportQuery>,
) -> Result<Json<PayablesResponse>, AppError> {
    let limit = query
        .limit
        .unwrap_or(crate::accounts::LIST_DEFAULT_LIMIT)
        .clamp(1, crate::accounts::LIST_MAX_LIMIT);
    let offset = query.offset.unwrap_or(0).max(0);

    let summary = service::payables(&state.pool, query.search.as_deref(), limit, offset).await?;
    Ok(Json(to_payables_response(summary)))
}

// --- Conversions --------------------------------------------------------

use crate::money::format_money;

fn to_payment_response(recorded: RecordedPayment) -> SupplierPaymentResponse {
    SupplierPaymentResponse {
        payment_id: recorded.entry_id,
        wallet_movement_id: recorded.wallet_movement_id,
        operational_payment_id: recorded.operational_payment_id,
        doc_number: recorded.doc_number,
        reference_number: recorded.reference_number,
        balance: format_money(recorded.balance),
        available_credit: format_money(recorded.available_credit),
        allocations: recorded
            .allocations
            .into_iter()
            .map(
                |(purchase_id, outstanding)| SupplierPaymentAllocationResponse {
                    purchase_id,
                    outstanding: format_money(outstanding),
                },
            )
            .collect(),
    }
}

fn to_refund_response(refunded: RefundedCredit) -> SupplierCreditRefundResponse {
    SupplierCreditRefundResponse {
        refund_id: refunded.entry_id,
        wallet_movement_id: refunded.wallet_movement_id,
        operational_payment_id: refunded.operational_payment_id,
        doc_number: refunded.doc_number,
        reference_number: refunded.reference_number,
        balance: format_money(refunded.balance),
        available_credit: format_money(refunded.available_credit),
    }
}

fn to_statement_entry(
    item: SupplierAccountStatementEntry,
) -> SupplierAccountStatementEntryResponse {
    SupplierAccountStatementEntryResponse {
        id: item.entry.id,
        journal_entry_id: item.entry.journal_entry_id,
        seq: item.entry.seq,
        kind: item.entry.kind,
        amount: format_money(item.entry.amount),
        running_balance: format_money(item.running_balance),
        purchase_id: item.entry.purchase_id,
        purchase_return_id: item.entry.purchase_return_id,
        doc_number: item.entry.doc_number,
        operational_payment_id: item.entry.operational_payment_id,
        reference_number: item.entry.reference_number,
        wallet_movement_id: item.entry.wallet_movement_id,
        note: item.entry.note,
        is_reversed: item.entry.is_reversed,
        reverses_entry_id: item.entry.reverses_entry_id,
        operator: item.entry.operator,
        created_at: item.entry.created_at,
    }
}

fn to_outstanding_purchase(purchase: PurchaseOutstanding) -> OutstandingPurchaseResponse {
    OutstandingPurchaseResponse {
        purchase_id: purchase.purchase_id,
        doc_number: purchase.doc_number,
        completed_at: purchase.completed_at,
        due_date: purchase.due_date,
        charged: format_money(purchase.charged),
        cancelled: format_money(purchase.cancelled),
        allocated: format_money(purchase.allocated),
        outstanding: format_money(purchase.outstanding),
    }
}

fn to_account_response(statement: SupplierAccountStatement) -> SupplierAccountResponse {
    SupplierAccountResponse {
        supplier_id: statement.supplier_id,
        balance: format_money(statement.position.balance),
        available_credit: format_money(statement.position.available_credit),
        outstanding_total: format_money(statement.position.outstanding_total),
        entries: statement
            .entries
            .into_iter()
            .map(to_statement_entry)
            .collect(),
        entries_total: statement.entries_total,
        outstanding_purchases: statement
            .outstanding_purchases
            .into_iter()
            .map(to_outstanding_purchase)
            .collect(),
    }
}

fn to_payment_log(item: SupplierPaymentLogItem) -> SupplierPaymentLogResponse {
    SupplierPaymentLogResponse {
        payment_id: item.entry_id,
        wallet_movement_id: item.wallet_movement_id,
        operational_payment_id: item.operational_payment_id,
        doc_number: item.doc_number,
        wallet_id: item.wallet_id,
        payment_method_id: item.payment_method_id,
        amount: format_money(item.amount),
        allocated_total: format_money(item.allocated_total),
        allocations: item
            .allocations
            .into_iter()
            .map(|alloc| SupplierPaymentLogAllocationResponse {
                purchase_id: alloc.purchase_id,
                purchase_doc_number: alloc.purchase_doc_number,
                amount: format_money(alloc.amount),
                created_at: alloc.created_at,
            })
            .collect(),
        reference_number: item.reference_number,
        note: item.note,
        is_reversed: item.is_reversed,
        reversal_entry_id: item.reversal_entry_id,
        reversed_at: item.reversed_at,
        reversal_reason: item.reversal_reason,
        operator: item.operator,
        created_at: item.created_at,
    }
}

fn to_aging_response(aging: AgingBuckets) -> PayablesAgingBucketsResponse {
    PayablesAgingBucketsResponse {
        days_0_30: format_money(aging.days_0_30),
        days_31_60: format_money(aging.days_31_60),
        days_61_90: format_money(aging.days_61_90),
        days_90_plus: format_money(aging.days_90_plus),
    }
}

fn to_payable_supplier(item: PayableSupplier) -> PayableSupplierResponse {
    PayableSupplierResponse {
        supplier_id: item.supplier_id,
        supplier_name: item.supplier_name,
        tax_id: item.tax_id,
        is_active: item.is_active,
        balance: format_money(item.balance),
        available_credit: format_money(item.available_credit),
        outstanding_total: format_money(item.outstanding_total),
        aging: to_aging_response(item.aging),
    }
}

fn to_payables_response(summary: PayablesSummary) -> PayablesResponse {
    PayablesResponse {
        total_balance: format_money(summary.total_balance),
        total_available_credit: format_money(summary.total_available_credit),
        total_outstanding: format_money(summary.total_outstanding),
        aging: to_aging_response(summary.aging),
        items: summary.items.into_iter().map(to_payable_supplier).collect(),
        items_total: summary.items_total,
    }
}

// --- Errors -------------------------------------------------------------

impl From<SupplierAccountError> for AppError {
    fn from(err: SupplierAccountError) -> Self {
        match err {
            SupplierAccountError::SupplierNotFound | SupplierAccountError::PurchaseNotFound => {
                AppError::NotFound
            }
            SupplierAccountError::SupplierBusy
            | SupplierAccountError::AlreadyRecorded
            | SupplierAccountError::IdempotencyConflict => AppError::Conflict(err.to_string()),
            SupplierAccountError::InvalidPaymentText(_) => AppError::BadRequest(err.to_string()),
            SupplierAccountError::MethodUnavailable
            | SupplierAccountError::AmountTooLarge { .. }
            | SupplierAccountError::RefundNoteRequired
            | SupplierAccountError::IdempotencyKeyMissing
            | SupplierAccountError::IdempotencyKeyTooLong
            | SupplierAccountError::Validation(_) => AppError::Validation(err.to_string()),
            SupplierAccountError::Internal(repo) => AppError::Internal(repo.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn normalize_idempotency_key_trims_rejects_blank_and_enforces_limit() {
        assert_eq!(service::normalize_idempotency_key(None).unwrap(), None);
        assert!(matches!(
            service::normalize_idempotency_key(Some("")),
            Err(SupplierAccountError::IdempotencyKeyMissing)
        ));
        assert!(matches!(
            service::normalize_idempotency_key(Some("   ")),
            Err(SupplierAccountError::IdempotencyKeyMissing)
        ));
        assert_eq!(
            service::normalize_idempotency_key(Some(" key-1 ")).unwrap(),
            Some("key-1")
        );
        let max_key = "a".repeat(service::MAX_IDEMPOTENCY_KEY_LEN);
        assert_eq!(
            service::normalize_idempotency_key(Some(&max_key)).unwrap(),
            Some(max_key.as_str())
        );
        let too_long = "a".repeat(service::MAX_IDEMPOTENCY_KEY_LEN + 1);
        assert!(matches!(
            service::normalize_idempotency_key(Some(&too_long)),
            Err(SupplierAccountError::IdempotencyKeyTooLong)
        ));
    }

    #[test]
    fn format_money_always_prints_two_decimals() {
        assert_eq!(format_money(dec!(0)), "0.00");
        assert_eq!(format_money(dec!(42.5)), "42.50");
        assert_eq!(format_money(dec!(-15.75)), "-15.75");
    }
}
