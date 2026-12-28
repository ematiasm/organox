//! Payments HTTP handlers.
//!
//! Authorization: wallets, payment methods and manual movements are operational
//! work, so every route requires a session and nothing else — the rule the
//! catalog already follows. A cashier must be able to charge with any method the
//! business configured.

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
use crate::error::AppError;
use crate::extract::{AppJson, AppPath, AppQuery};
use crate::payments::model::{
    PaymentMethod, WalletMovement, WalletMovementKind, WalletWithBalance,
};
use crate::payments::operational::{OperationalPaymentKind, PaymentDirection};
use crate::payments::operational_reads::{
    OperationalPaymentDetail, OperationalPaymentListItem, OperationalPaymentTender,
    OperationalPaymentsFilter,
};
use crate::payments::service::{
    self, CreateMethodInput, CreateWalletInput, ManualMovementInput, PaymentsError,
    ReversePaymentInput, UpdateMethodInput, UpdateWalletInput,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/payments", get(list_payments))
        .route("/payments/{id}", get(get_payment))
        .route("/payments/{id}/pdf", get(get_payment_pdf))
        .route("/payments/{id}/reverse", post(reverse_payment))
        .route("/wallets", get(list_wallets).post(create_wallet))
        .route("/wallets/{id}", get(get_wallet).patch(update_wallet))
        .route(
            "/wallets/{id}/movements",
            get(list_wallet_movements).post(record_manual_movement),
        )
        .route(
            "/payment-methods",
            get(list_payment_methods).post(create_payment_method),
        )
        .route("/payment-methods/{id}", patch(update_payment_method))
}

// --- DTOs ---------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct WalletResponse {
    pub id: Uuid,
    pub name: String,
    pub is_active: bool,
    /// Calculated: the signed sum of the wallet's movements, as a string with
    /// two decimals. `"-1500.00"` is a valid answer — expenses can exceed what
    /// the wallet holds.
    pub balance: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct PaymentMethodResponse {
    pub id: Uuid,
    pub name: String,
    /// The wallet this method pays into. The UI shows its name so nobody
    /// charges into the wrong account without noticing.
    pub wallet_id: Uuid,
    pub wallet_name: String,
    /// Whether the wallet can still take money. A method may stay active while
    /// its wallet is deactivated; the active selector hides it regardless.
    pub wallet_is_active: bool,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct WalletMovementResponse {
    pub id: Uuid,
    pub kind: WalletMovementKind,
    /// Always positive; the kind carries the sign.
    pub amount: String,
    /// The wallet's effect of this movement, so the client does not replicate
    /// the sign rule.
    pub signed_amount: String,
    /// Set only for a `sale_payment` or `sale_refund`: which sale moved this money.
    pub sale_id: Option<Uuid>,
    /// Set for a `purchase_payment` or `purchase_refund`: which purchase this
    /// money paid out or came back for.
    pub purchase_id: Option<Uuid>,
    /// Set for `sale_payment`, `sale_refund`, `account_payment`,
    /// `account_payment_refund`, `purchase_payment`, `purchase_refund`,
    /// `supplier_account_payment`, or `supplier_account_refund`:
    /// which payment method was used.
    pub payment_method_id: Option<Uuid>,
    /// Unified operational payment header id (`payments.id`) when this movement
    /// belongs to an operational payment; `null` for manual movements and
    /// legacy baseline rows lacking a `payments` header.
    pub payment_id: Option<Uuid>,
    /// Sequential operational payment document number (`payments.doc_number`),
    /// or `null` when no operational payment header is linked.
    pub payment_doc_number: Option<i64>,
    /// Payroll profile id (`payroll_profiles.id`) for `owner` viewers on a
    /// payroll payment or its reversal; `null` for other movements or when
    /// redacted from `manager` viewers.
    pub payroll_profile_id: Option<Uuid>,
    /// Payroll settlement id (`payroll_settlements.id`) when the payroll
    /// payment targets a settlement; `null` otherwise or when redacted.
    pub payroll_settlement_id: Option<Uuid>,
    /// Sequential payroll settlement document number, or `null` when unlinked
    /// or redacted from `manager` viewers.
    pub payroll_settlement_doc_number: Option<i64>,
    /// Employee display name for `owner` viewers on a payroll payment or its
    /// reversal; `null` otherwise or when redacted.
    pub employee_name: Option<String>,
    /// Expense document id (`expenses.id`) when this movement belongs to an
    /// expense accrual, payment, or reversal; `null` otherwise.
    pub expense_id: Option<Uuid>,
    /// Optional external payment reference recorded on the linked tender, or
    /// `null` when absent.
    pub reference_number: Option<String>,
    pub note: Option<String>,
    /// Public operator attribution for the user who recorded the movement.
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
}

/// Query filters and pagination for `GET /api/v1/payments`.
#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListOperationalPaymentsQuery {
    /// Filter by operational payment kind.
    pub kind: Option<OperationalPaymentKind>,
    /// Filter by cash direction (`inflow` or `outflow`).
    pub direction: Option<PaymentDirection>,
    /// Filter payments having at least one tender targeting this wallet.
    pub wallet_id: Option<Uuid>,
    /// Filter payments having at least one tender using this payment method.
    pub payment_method_id: Option<Uuid>,
    /// Filter by customer counterparty.
    pub customer_id: Option<Uuid>,
    /// Filter by supplier counterparty.
    pub supplier_id: Option<Uuid>,
    /// Inclusive lower bound on `created_at` (RFC 3339 timestamp).
    pub from: Option<DateTime<Utc>>,
    /// Inclusive upper bound on `created_at` (RFC 3339 timestamp).
    pub to: Option<DateTime<Utc>>,
    /// Case-insensitive substring search across payment `doc_number` (raw or
    /// `PAY-`/`PAG-` prefixed), tender `reference_number`, tender/payment `note`,
    /// customer name, and supplier name. For `owner` callers it also searches
    /// employee name and payroll settlement document numbers on payroll
    /// payments; those fields are never searchable for `manager` callers.
    pub q: Option<String>,
    /// Maximum number of payments to return (default 50, clamped to 1..=200).
    pub limit: Option<i64>,
    /// Payments to skip from the newest (default 0, clamped >= 0).
    pub offset: Option<i64>,
}

/// One tender leg inside an operational payment detail response.
#[derive(Serialize, ToSchema)]
pub struct OperationalPaymentTenderResponse {
    pub id: Uuid,
    pub line_no: i16,
    pub payment_method_id: Uuid,
    pub payment_method_name: String,
    pub wallet_id: Uuid,
    pub wallet_name: String,
    #[schema(value_type = String, example = "150.00")]
    pub amount: String,
    pub reference_number: Option<String>,
    pub note: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Summary item returned by `GET /api/v1/payments`.
#[derive(Serialize, ToSchema)]
pub struct OperationalPaymentListItemResponse {
    pub id: Uuid,
    pub doc_number: i64,
    pub kind: OperationalPaymentKind,
    pub direction: PaymentDirection,
    #[schema(value_type = String, example = "150.00")]
    pub total: String,
    pub customer_id: Option<Uuid>,
    pub customer_name: Option<String>,
    pub supplier_id: Option<Uuid>,
    pub supplier_name: Option<String>,
    pub sale_id: Option<Uuid>,
    pub sale_doc_number: Option<i64>,
    pub purchase_id: Option<Uuid>,
    pub purchase_doc_number: Option<i64>,
    pub credit_note_id: Option<Uuid>,
    pub credit_note_doc_number: Option<i64>,
    pub purchase_return_id: Option<Uuid>,
    pub purchase_return_doc_number: Option<i64>,
    pub expense_id: Option<Uuid>,
    pub expense_doc_number: Option<i64>,
    pub payroll_profile_id: Option<Uuid>,
    pub employee_name: Option<String>,
    pub payroll_settlement_id: Option<Uuid>,
    pub payroll_settlement_doc_number: Option<i64>,
    pub tenders_count: i64,
    pub payment_method_names: Vec<String>,
    pub wallet_names: Vec<String>,
    pub reference_numbers: Vec<String>,
    pub note: Option<String>,
    /// Whether the underlying journal entry has been reversed by a contra-entry.
    pub is_reversed: bool,
    /// Journal entry id of the contra-entry reversal, or `null` when active.
    pub reversal_entry_id: Option<Uuid>,
    /// Timestamp when the contra-entry reversal was posted, or `null` when active.
    pub reversed_at: Option<DateTime<Utc>>,
    /// Reason recorded on the contra-entry reversal, or `null` when active or omitted.
    pub reversal_reason: Option<String>,
    /// Public operator attribution for the user who recorded the payment.
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
}

/// Paginated list of operational payments.
#[derive(Serialize, ToSchema)]
pub struct OperationalPaymentsPageResponse {
    pub items: Vec<OperationalPaymentListItemResponse>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

/// Full operational payment detail returned by `GET /api/v1/payments/{id}`.
#[derive(Serialize, ToSchema)]
pub struct OperationalPaymentDetailResponse {
    pub id: Uuid,
    pub doc_number: i64,
    pub kind: OperationalPaymentKind,
    pub direction: PaymentDirection,
    #[schema(value_type = String, example = "150.00")]
    pub total: String,
    pub journal_entry_id: Uuid,
    pub customer_id: Option<Uuid>,
    pub customer_name: Option<String>,
    pub supplier_id: Option<Uuid>,
    pub supplier_name: Option<String>,
    pub sale_id: Option<Uuid>,
    pub sale_doc_number: Option<i64>,
    pub purchase_id: Option<Uuid>,
    pub purchase_doc_number: Option<i64>,
    pub credit_note_id: Option<Uuid>,
    pub credit_note_doc_number: Option<i64>,
    pub purchase_return_id: Option<Uuid>,
    pub purchase_return_doc_number: Option<i64>,
    pub expense_id: Option<Uuid>,
    pub expense_doc_number: Option<i64>,
    pub payroll_profile_id: Option<Uuid>,
    pub employee_name: Option<String>,
    pub payroll_settlement_id: Option<Uuid>,
    pub payroll_settlement_doc_number: Option<i64>,
    pub note: Option<String>,
    /// Whether the underlying journal entry has been reversed by a contra-entry.
    pub is_reversed: bool,
    /// Journal entry id of the contra-entry reversal, or `null` when active.
    pub reversal_entry_id: Option<Uuid>,
    /// Timestamp when the contra-entry reversal was posted, or `null` when active.
    pub reversed_at: Option<DateTime<Utc>>,
    /// Reason recorded on the contra-entry reversal, or `null` when active or omitted.
    pub reversal_reason: Option<String>,
    /// Public operator attribution for the user who recorded the payment.
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
    pub tenders: Vec<OperationalPaymentTenderResponse>,
}

#[derive(Serialize, ToSchema)]
pub struct IdResponse {
    pub id: Uuid,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
    /// Include deactivated rows. The settings screen needs them so a wallet can
    /// be brought back; the POS does not.
    #[serde(default)]
    pub include_inactive: bool,
}

#[derive(Deserialize, utoipa::IntoParams)]
// `offset` is gone from this log: a client still sending it — or any other
// parameter the route does not declare — is rejected loudly instead of
// silently reading the first page.
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct ListMovementsQuery {
    /// Maximum number of movements to return (default 50, clamped to 1..=200).
    pub limit: Option<i64>,
    /// The last movement the caller saw; omit for the first page.
    pub before_id: Option<Uuid>,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateWalletRequest {
    pub name: String,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateWalletRequest {
    pub name: Option<String>,
    pub is_active: Option<bool>,
}

#[derive(Deserialize, ToSchema)]
pub struct CreatePaymentMethodRequest {
    pub name: String,
    pub wallet_id: Uuid,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdatePaymentMethodRequest {
    pub name: Option<String>,
    /// Moving a method to another wallet changes where **future** money lands.
    /// Nothing already recorded moves: every movement keeps the wallet it hit.
    pub wallet_id: Option<Uuid>,
    pub is_active: Option<bool>,
}

#[derive(Deserialize, ToSchema)]
pub struct ManualMovementRequest {
    /// `adjustment_in` or `adjustment_out`. The retired `expense` kind and the
    /// system-owned kinds `sale_payment`, `sale_refund`, `account_payment`,
    /// `account_payment_refund`, `purchase_payment`, `purchase_refund`,
    /// `supplier_account_payment`, `supplier_account_refund`, `payroll_payment`,
    /// `reversal_in`, and `reversal_out` are rejected: an expense is recorded in
    /// the Expenses module, an employee payment in the Payroll module, and
    /// other money is recorded by charging or returning a sale, collecting or
    /// refunding a customer's account, completing a purchase, recording a
    /// purchase return, paying or refunding a supplier's account, or reversing
    /// a document or payment — never by hand.
    pub kind: WalletMovementKind,
    #[schema(value_type = String, example = "1200.00")]
    pub amount: Decimal,
    pub note: Option<String>,
}

/// Request payload for reversing a standalone operational account payment via
/// an auditable contra-entry.
#[derive(Deserialize, ToSchema)]
pub struct ReversePaymentRequest {
    /// Why this payment is being reversed. Required, non-blank after trimming,
    /// at most 500 characters.
    #[schema(min_length = 1, max_length = 500)]
    pub reason: String,
    /// Optional retry key (trimmed, 1..=100 characters). Re-sending the same
    /// key with the same reason returns `200 OK` with the reversed payment
    /// instead of failing with `409 Conflict`.
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

// --- Handlers -----------------------------------------------------------

/// List unified operational payments, newest first, with optional filters.
#[utoipa::path(
    get,
    operation_id = "payments_list_payments",
    path = "/api/v1/payments",
    tag = "payments",
    params(ListOperationalPaymentsQuery),
    responses(
        (status = 200, description = "Operational payments page", body = OperationalPaymentsPageResponse),
        (status = 400, description = "Malformed query parameter", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_payments(
    State(state): State<AppState>,
    user: AuthUser,
    AppQuery(query): AppQuery<ListOperationalPaymentsQuery>,
) -> Result<Json<OperationalPaymentsPageResponse>, AppError> {
    let can_manage_payroll = user.role().can_manage_payroll();
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);
    let filter = OperationalPaymentsFilter {
        kind: query.kind,
        direction: query.direction,
        wallet_id: query.wallet_id,
        payment_method_id: query.payment_method_id,
        customer_id: query.customer_id,
        supplier_id: query.supplier_id,
        from: query.from,
        to: query.to,
        q: query.q,
        limit,
        offset,
    };

    let page = service::list_operational_payments(&state.pool, &filter, can_manage_payroll).await?;
    Ok(Json(OperationalPaymentsPageResponse {
        items: page
            .items
            .into_iter()
            .map(to_operational_payment_list_item_response)
            .collect(),
        total: page.total,
        limit: page.limit,
        offset: page.offset,
    }))
}

/// Inspect one operational payment with its full ordered tender breakdown.
#[utoipa::path(
    get,
    operation_id = "payments_get_payment",
    path = "/api/v1/payments/{id}",
    tag = "payments",
    params(("id" = Uuid, Path, description = "Operational payment id")),
    responses(
        (status = 200, description = "Operational payment detail", body = OperationalPaymentDetailResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Operational payment not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_payment(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<OperationalPaymentDetailResponse>, AppError> {
    let payment =
        service::get_operational_payment(&state.pool, id, user.role().can_manage_payroll()).await?;
    Ok(Json(to_operational_payment_detail_response(payment)))
}

/// Render one operational payment as an A4 PDF document.
///
/// Preserves the same payroll redaction as `GET /api/v1/payments/{id}`: a
/// manager never receives employee or payroll settlement details. Only the
/// `a4` format is supported; `ticket80` is rejected with `400`.
#[utoipa::path(
    get,
    operation_id = "payments_get_payment_pdf",
    path = "/api/v1/payments/{id}/pdf",
    tag = "payments",
    params(
        ("id" = Uuid, Path, description = "Operational payment id"),
        crate::pdf::PdfQuery,
    ),
    responses(
        (status = 200, description = "Operational payment PDF", content_type = "application/pdf"),
        (status = 400, description = "Unsupported format or invalid query parameter", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Operational payment not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_payment_pdf(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<crate::pdf::PdfQuery>,
) -> Result<axum::response::Response, AppError> {
    let payment =
        service::get_operational_payment(&state.pool, id, user.role().can_manage_payroll()).await?;
    if query.format() != crate::pdf::PdfFormat::A4 {
        return Err(AppError::BadRequest(
            "the ticket80 format is not supported for payments; use format=a4".to_string(),
        ));
    }

    let context = crate::pdf::resolve_pdf_context(&state.pool, query.lang).await?;
    let bytes =
        crate::pdf::treasury::render_operational_payment_pdf(&payment, &context, Utc::now())
            .await
            .map_err(|err| {
                tracing::error!(error = %err, payment_id = %id, "failed to render payment PDF");
                AppError::Internal("failed to render payment PDF".to_string())
            })?;

    let filename = crate::pdf::format_doc_number(
        crate::pdf::DocNumberKind::Payment,
        payment.doc_number,
        context.locale,
    );
    Ok(crate::pdf::pdf_response(
        bytes,
        &filename,
        query.disposition(),
    ))
}

/// Reverse a standalone operational payment via an auditable contra-entry.
///
/// Allowed for standalone counterparty payments, documented expense payments,
/// and `owner`-only employee payroll payments (`customer_receipt`,
/// `customer_credit_refund`, `supplier_payment`, `supplier_credit_refund`,
/// `expense_payment`, `employee_payment`). A `manager` reversing an
/// `employee_payment` receives `403 Forbidden` before any mutation. Document-coupled
/// payments (`sale_payment`, `purchase_payment`, `credit_note_refund`,
/// `purchase_return_refund`) are rejected with `409 Conflict`.
#[utoipa::path(
    post,
    operation_id = "payments_reverse_payment",
    path = "/api/v1/payments/{id}/reverse",
    tag = "payments",
    params(("id" = Uuid, Path, description = "Operational payment id")),
    request_body = ReversePaymentRequest,
    responses(
        (status = 200, description = "Operational payment reversed (or idempotent replay)", body = OperationalPaymentDetailResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can reverse an employee payment", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Operational payment not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Payment kind is document-coupled, already reversed, idempotency conflict, counterparty account busy, active downstream credit refund, or active return tender refund conflict", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Blank or oversized reason or invalid idempotency key", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn reverse_payment(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<ReversePaymentRequest>,
) -> Result<Json<OperationalPaymentDetailResponse>, AppError> {
    let payment = service::reverse_operational_payment(
        &state.pool,
        id,
        ReversePaymentInput {
            reason: body.reason,
            idempotency_key: body.idempotency_key,
            actor_id: user.id(),
            can_manage_payroll: user.role().can_manage_payroll(),
        },
    )
    .await?;
    Ok(Json(to_operational_payment_detail_response(payment)))
}

/// List wallets with their calculated balance.
#[utoipa::path(
    get,
    operation_id = "payments_list_wallets",
    path = "/api/v1/wallets",
    tag = "payments",
    params(ListQuery),
    responses(
        (status = 200, description = "Wallets with balance", body = Vec<WalletResponse>),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_wallets(
    State(state): State<AppState>,
    _user: AuthUser,
    AppQuery(query): AppQuery<ListQuery>,
) -> Result<Json<Vec<WalletResponse>>, AppError> {
    let wallets = service::list_wallets(&state.pool, query.include_inactive).await?;
    Ok(Json(wallets.into_iter().map(to_wallet_response).collect()))
}

/// Create a wallet (a cash box, a bank account).
#[utoipa::path(
    post,
    operation_id = "payments_create_wallet",
    path = "/api/v1/wallets",
    tag = "payments",
    request_body = CreateWalletRequest,
    responses(
        (status = 201, description = "Wallet created", body = IdResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Name is already in use", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn create_wallet(
    State(state): State<AppState>,
    _user: AuthUser,
    AppJson(body): AppJson<CreateWalletRequest>,
) -> Result<(StatusCode, Json<IdResponse>), AppError> {
    let id = service::create_wallet(&state.pool, CreateWalletInput { name: body.name }).await?;
    Ok((StatusCode::CREATED, Json(IdResponse { id })))
}

/// One wallet with its calculated balance.
#[utoipa::path(
    get,
    operation_id = "payments_get_wallet",
    path = "/api/v1/wallets/{id}",
    tag = "payments",
    params(("id" = Uuid, Path, description = "Wallet id")),
    responses(
        (status = 200, description = "Wallet with balance", body = WalletResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Wallet not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_wallet(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<WalletResponse>, AppError> {
    let wallet = service::get_wallet(&state.pool, id).await?;
    Ok(Json(to_wallet_response(wallet)))
}

/// Rename or (de)activate a wallet. Wallets are never deleted.
#[utoipa::path(
    patch,
    operation_id = "payments_update_wallet",
    path = "/api/v1/wallets/{id}",
    tag = "payments",
    params(("id" = Uuid, Path, description = "Wallet id")),
    request_body = UpdateWalletRequest,
    responses(
        (status = 204, description = "Wallet updated"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Wallet not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Name is already in use", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn update_wallet(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<UpdateWalletRequest>,
) -> Result<StatusCode, AppError> {
    service::update_wallet(
        &state.pool,
        id,
        UpdateWalletInput {
            name: body.name,
            is_active: body.is_active,
        },
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Movements of one wallet, newest first.
///
/// Accepts `limit` (default 50, clamped to 1..=200) and `before_id`, the id
/// of the last movement the caller saw, to page through the wallet ledger by
/// cursor.
#[utoipa::path(
    get,
    operation_id = "payments_list_wallet_movements",
    path = "/api/v1/wallets/{id}/movements",
    tag = "payments",
    params(("id" = Uuid, Path, description = "Wallet id"), ListMovementsQuery),
    responses(
        (status = 200, description = "Movements", body = Vec<WalletMovementResponse>),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Wallet not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_wallet_movements(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<ListMovementsQuery>,
) -> Result<Json<Vec<WalletMovementResponse>>, AppError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let rows = service::list_movements_for_viewer(
        &state.pool,
        id,
        limit,
        query.before_id,
        user.role().can_manage_payroll(),
    )
    .await?;
    Ok(Json(rows.into_iter().map(to_movement_response).collect()))
}

/// Record money leaving or entering a wallet by hand.
///
/// All twelve system-owned kinds — `sale_payment`, `sale_refund`,
/// `account_payment`, `account_payment_refund`, `purchase_payment`,
/// `purchase_refund`, `supplier_account_payment`, `supplier_account_refund`,
/// `payroll_payment`, `expense`, `reversal_in`, and `reversal_out` — are
/// rejected with 422: an expense is recorded in the Expenses module, an
/// employee payment in the Payroll module, and money that belongs to a sale, a
/// purchase, a return, an account, or a contra-entry reversal enters or leaves
/// the ledger only through the flow that also writes its counterpart, never by
/// hand.
#[utoipa::path(
    post,
    operation_id = "payments_record_manual_movement",
    path = "/api/v1/wallets/{id}/movements",
    tag = "payments",
    params(("id" = Uuid, Path, description = "Wallet id")),
    request_body = ManualMovementRequest,
    responses(
        (status = 201, description = "Movement recorded", body = IdResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Wallet not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input or wallet is inactive", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn record_manual_movement(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<ManualMovementRequest>,
) -> Result<(StatusCode, Json<IdResponse>), AppError> {
    let id = service::record_manual_movement(
        &state.pool,
        id,
        ManualMovementInput {
            kind: body.kind,
            amount: body.amount,
            note: body.note,
            actor_id: user.id(),
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(IdResponse { id })))
}

/// List payment methods with the wallet each one pays into.
#[utoipa::path(
    get,
    operation_id = "payments_list_payment_methods",
    path = "/api/v1/payment-methods",
    tag = "payments",
    params(ListQuery),
    responses(
        (status = 200, description = "Payment methods", body = Vec<PaymentMethodResponse>),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_payment_methods(
    State(state): State<AppState>,
    _user: AuthUser,
    AppQuery(query): AppQuery<ListQuery>,
) -> Result<Json<Vec<PaymentMethodResponse>>, AppError> {
    let methods = service::list_methods(&state.pool, query.include_inactive).await?;
    Ok(Json(methods.into_iter().map(to_method_response).collect()))
}

/// Create a payment method pointing at a wallet.
///
/// This is the endpoint that makes a new method a data change instead of a
/// deploy.
#[utoipa::path(
    post,
    operation_id = "payments_create_payment_method",
    path = "/api/v1/payment-methods",
    tag = "payments",
    request_body = CreatePaymentMethodRequest,
    responses(
        (status = 201, description = "Payment method created", body = IdResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Wallet not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Name is already in use", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn create_payment_method(
    State(state): State<AppState>,
    _user: AuthUser,
    AppJson(body): AppJson<CreatePaymentMethodRequest>,
) -> Result<(StatusCode, Json<IdResponse>), AppError> {
    let id = service::create_method(
        &state.pool,
        CreateMethodInput {
            name: body.name,
            wallet_id: body.wallet_id,
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(IdResponse { id })))
}

/// Rename, re-point or (de)activate a payment method.
///
/// Re-pointing changes where future money lands. Movements already recorded keep
/// the wallet they hit: the ledger is history, not a live join.
#[utoipa::path(
    patch,
    operation_id = "payments_update_payment_method",
    path = "/api/v1/payment-methods/{id}",
    tag = "payments",
    params(("id" = Uuid, Path, description = "Payment method id")),
    request_body = UpdatePaymentMethodRequest,
    responses(
        (status = 204, description = "Payment method updated"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Payment method or wallet not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Name is already in use", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn update_payment_method(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<UpdatePaymentMethodRequest>,
) -> Result<StatusCode, AppError> {
    service::update_method(
        &state.pool,
        id,
        UpdateMethodInput {
            name: body.name,
            wallet_id: body.wallet_id,
            is_active: body.is_active,
        },
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

// --- Conversions --------------------------------------------------------

use crate::money::format_money;

fn to_wallet_response(item: WalletWithBalance) -> WalletResponse {
    WalletResponse {
        id: item.wallet.id,
        name: item.wallet.name,
        is_active: item.wallet.is_active,
        balance: format_money(item.balance),
        created_at: item.wallet.created_at,
        updated_at: item.wallet.updated_at,
    }
}

fn to_method_response(method: PaymentMethod) -> PaymentMethodResponse {
    PaymentMethodResponse {
        id: method.id,
        name: method.name,
        wallet_id: method.wallet_id,
        wallet_name: method.wallet_name,
        wallet_is_active: method.wallet_is_active,
        is_active: method.is_active,
        created_at: method.created_at,
        updated_at: method.updated_at,
    }
}

fn to_movement_response(row: WalletMovement) -> WalletMovementResponse {
    WalletMovementResponse {
        id: row.id,
        kind: row.kind,
        amount: format_money(row.amount),
        signed_amount: format_money(row.signed_amount()),
        sale_id: row.sale_id,
        purchase_id: row.purchase_id,
        payment_method_id: row.payment_method_id,
        payment_id: row.payment_id,
        payment_doc_number: row.payment_doc_number,
        payroll_profile_id: row.payroll_profile_id,
        payroll_settlement_id: row.payroll_settlement_id,
        payroll_settlement_doc_number: row.payroll_settlement_doc_number,
        employee_name: row.employee_name,
        expense_id: row.expense_id,
        reference_number: row.reference_number,
        note: row.note,
        operator: row.operator,
        created_at: row.created_at,
    }
}

fn to_operational_payment_tender_response(
    tender: OperationalPaymentTender,
) -> OperationalPaymentTenderResponse {
    OperationalPaymentTenderResponse {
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

fn to_operational_payment_list_item_response(
    item: OperationalPaymentListItem,
) -> OperationalPaymentListItemResponse {
    OperationalPaymentListItemResponse {
        id: item.id,
        doc_number: item.doc_number,
        kind: item.kind,
        direction: item.direction,
        total: format_money(item.total),
        customer_id: item.customer_id,
        customer_name: item.customer_name,
        supplier_id: item.supplier_id,
        supplier_name: item.supplier_name,
        sale_id: item.sale_id,
        sale_doc_number: item.sale_doc_number,
        purchase_id: item.purchase_id,
        purchase_doc_number: item.purchase_doc_number,
        credit_note_id: item.credit_note_id,
        credit_note_doc_number: item.credit_note_doc_number,
        purchase_return_id: item.purchase_return_id,
        purchase_return_doc_number: item.purchase_return_doc_number,
        expense_id: item.expense_id,
        expense_doc_number: item.expense_doc_number,
        payroll_profile_id: item.payroll_profile_id,
        employee_name: item.employee_name,
        payroll_settlement_id: item.payroll_settlement_id,
        payroll_settlement_doc_number: item.payroll_settlement_doc_number,
        tenders_count: item.tenders_count,
        payment_method_names: item.payment_method_names,
        wallet_names: item.wallet_names,
        reference_numbers: item.reference_numbers,
        note: item.note,
        is_reversed: item.is_reversed,
        reversal_entry_id: item.reversal_entry_id,
        reversed_at: item.reversed_at,
        reversal_reason: item.reversal_reason,
        operator: item.operator,
        created_at: item.created_at,
    }
}

fn to_operational_payment_detail_response(
    payment: OperationalPaymentDetail,
) -> OperationalPaymentDetailResponse {
    OperationalPaymentDetailResponse {
        id: payment.id,
        doc_number: payment.doc_number,
        kind: payment.kind,
        direction: payment.direction,
        total: format_money(payment.total),
        journal_entry_id: payment.journal_entry_id,
        customer_id: payment.customer_id,
        customer_name: payment.customer_name,
        supplier_id: payment.supplier_id,
        supplier_name: payment.supplier_name,
        sale_id: payment.sale_id,
        sale_doc_number: payment.sale_doc_number,
        purchase_id: payment.purchase_id,
        purchase_doc_number: payment.purchase_doc_number,
        credit_note_id: payment.credit_note_id,
        credit_note_doc_number: payment.credit_note_doc_number,
        purchase_return_id: payment.purchase_return_id,
        purchase_return_doc_number: payment.purchase_return_doc_number,
        expense_id: payment.expense_id,
        expense_doc_number: payment.expense_doc_number,
        payroll_profile_id: payment.payroll_profile_id,
        employee_name: payment.employee_name,
        payroll_settlement_id: payment.payroll_settlement_id,
        payroll_settlement_doc_number: payment.payroll_settlement_doc_number,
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
            .map(to_operational_payment_tender_response)
            .collect(),
    }
}

// --- Errors -------------------------------------------------------------

impl From<PaymentsError> for AppError {
    fn from(err: PaymentsError) -> Self {
        match err {
            PaymentsError::Validation(detail) => AppError::Validation(detail),
            PaymentsError::WalletInactive => AppError::Validation(err.to_string()),
            PaymentsError::WalletNotFound
            | PaymentsError::MethodNotFound
            | PaymentsError::PaymentNotFound => AppError::NotFound,
            PaymentsError::NameTaken => {
                AppError::Conflict("the name is already in use".to_string())
            }
            PaymentsError::PayrollAccessRequired => AppError::Forbidden,
            PaymentsError::AccountBusy
            | PaymentsError::PaymentNotReversible(_)
            | PaymentsError::AlreadyReversed
            | PaymentsError::IdempotencyConflict
            | PaymentsError::DownstreamCreditRefundActive
            | PaymentsError::ActiveReturnRefundConflict => AppError::Conflict(err.to_string()),
            PaymentsError::Internal(repo) => AppError::Internal(repo.to_string()),
        }
    }
}
