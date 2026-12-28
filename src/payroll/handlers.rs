//! Payroll HTTP handlers (owner-only).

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
use crate::money::format_money;
use crate::payroll::model::{
    PayFrequency, PayrollLedgerEntry, PayrollProfile, PayrollProfilePaymentResult,
    PayrollSettlement, PayrollSettlementAllocation, PayrollSettlementItem,
    PayrollSettlementItemKind, PayrollSettlementListItem, PayrollSettlementPayment,
    PayrollSettlementStatus, PayrollSettlementTender,
};
use crate::payroll::service::{
    self, CreatePayrollProfileInput, CreatePayrollSettlementInput,
    CreatePayrollSettlementItemInput, ListPayrollProfilesInput, ListPayrollSettlementsInput,
    PayrollError, PayrollTenderInput, RecordPayrollProfilePaymentInput,
    RecordPayrollSettlementPaymentInput, UpdatePayrollProfileInput, UpdatePayrollSettlementInput,
    VoidPayrollSettlementInput,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/payroll/profiles", get(list_profiles).post(create_profile))
        .route(
            "/payroll/profiles/{id}",
            get(get_profile).patch(update_profile),
        )
        .route("/payroll/profiles/{id}/ledger", get(get_profile_ledger))
        .route(
            "/payroll/profiles/{id}/payments",
            post(record_profile_payment),
        )
        .route(
            "/payroll/settlements",
            get(list_settlements).post(create_settlement),
        )
        .route(
            "/payroll/settlements/{id}",
            get(get_settlement).patch(update_settlement),
        )
        .route("/payroll/settlements/{id}/pdf", get(get_settlement_pdf))
        .route(
            "/payroll/settlements/{id}/payments",
            post(record_settlement_payment),
        )
        .route("/payroll/settlements/{id}/void", post(void_settlement))
}

// --- DTOs ---------------------------------------------------------------

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListPayrollProfilesQuery {
    /// Include deactivated payroll profiles (default `false`).
    #[serde(default)]
    pub include_inactive: Option<bool>,
    /// Case-insensitive, word-order-insensitive, accent-insensitive search
    /// across display name, username, and email.
    pub q: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct CreatePayrollProfileRequest {
    pub user_id: Uuid,
    pub pay_frequency: PayFrequency,
    #[schema(value_type = String, example = "1500.00")]
    pub base_salary: Decimal,
    #[serde(default)]
    pub hire_date: Option<NaiveDate>,
    /// Optional note. Trimmed; blank strings normalize to `null`; max 500
    /// characters.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdatePayrollProfileRequest {
    #[serde(default)]
    pub pay_frequency: Option<PayFrequency>,
    #[schema(value_type = Option<String>, example = "1500.00")]
    #[serde(default)]
    pub base_salary: Option<Decimal>,
    /// Tri-state hire date: omitted leaves it unchanged, explicit `null`
    /// clears it, a date sets it.
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<NaiveDate>)]
    pub hire_date: Option<Option<NaiveDate>>,
    #[serde(default)]
    pub is_active: Option<bool>,
    /// Tri-state note: omitted leaves it unchanged, explicit `null` or blank
    /// clears it, text is trimmed and stored.
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>)]
    pub note: Option<Option<String>>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PayrollLedgerQuery {
    /// Maximum number of entries to return (default 50, clamped to 1..=100).
    pub limit: Option<i64>,
    /// Last journal line id seen on the previous page (keyset cursor ordered
    /// by `posted_at DESC, entry_id DESC, line_no DESC`).
    pub before_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
pub struct PayrollProfileSummaryResponse {
    pub id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub email: Option<String>,
    pub user_is_active: bool,
    pub pay_frequency: PayFrequency,
    #[schema(value_type = String, example = "1500.00")]
    pub base_salary: String,
    pub hire_date: Option<NaiveDate>,
    pub is_active: bool,
    #[schema(value_type = String, example = "0.00")]
    pub accrued_total: String,
    #[schema(value_type = String, example = "0.00")]
    pub paid_total: String,
    #[schema(value_type = String, example = "0.00")]
    pub allocated_total: String,
    #[schema(value_type = String, example = "0.00")]
    pub payable_balance: String,
    #[schema(value_type = String, example = "0.00")]
    pub advance_credit: String,
    #[schema(value_type = String, example = "0.00")]
    pub net_balance: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct PayrollProfileListResponse {
    pub items: Vec<PayrollProfileSummaryResponse>,
}

#[derive(Serialize, ToSchema)]
pub struct PayrollProfileResponse {
    pub id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub email: Option<String>,
    pub user_is_active: bool,
    pub pay_frequency: PayFrequency,
    #[schema(value_type = String, example = "1500.00")]
    pub base_salary: String,
    pub hire_date: Option<NaiveDate>,
    pub is_active: bool,
    pub note: Option<String>,
    #[schema(value_type = String, example = "0.00")]
    pub accrued_total: String,
    #[schema(value_type = String, example = "0.00")]
    pub paid_total: String,
    #[schema(value_type = String, example = "0.00")]
    pub allocated_total: String,
    #[schema(value_type = String, example = "0.00")]
    pub payable_balance: String,
    #[schema(value_type = String, example = "0.00")]
    pub advance_credit: String,
    #[schema(value_type = String, example = "0.00")]
    pub net_balance: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct PayrollLedgerEntryResponse {
    pub journal_line_id: Uuid,
    pub journal_entry_id: Uuid,
    pub created_at: DateTime<Utc>,
    pub entry_type: crate::ledger::JournalEntryType,
    pub line_kind: crate::ledger::JournalLineKind,
    #[schema(value_type = String, example = "0.00")]
    pub debit: String,
    #[schema(value_type = String, example = "100.00")]
    pub credit: String,
    pub note: Option<String>,
    pub payroll_settlement_id: Option<Uuid>,
    pub payroll_settlement_doc_number: Option<i64>,
    pub payment_id: Option<Uuid>,
    pub payment_doc_number: Option<i64>,
    pub is_reversed: bool,
    pub reverses_entry_id: Option<Uuid>,
}

#[derive(Deserialize, ToSchema)]
pub struct CreatePayrollSettlementItemRequest {
    pub kind: PayrollSettlementItemKind,
    pub label: String,
    #[schema(value_type = String, example = "250.00")]
    pub amount: Decimal,
}

#[derive(Deserialize, ToSchema)]
pub struct PayrollSettlementTenderRequest {
    pub payment_method_id: Uuid,
    #[schema(value_type = String, example = "150.00")]
    pub amount: Decimal,
    #[serde(default)]
    pub reference_number: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListPayrollSettlementsQuery {
    /// Keep settlements for one payroll profile.
    pub payroll_profile_id: Option<Uuid>,
    /// Keep settlements in one derived lifecycle status.
    pub status: Option<PayrollSettlementStatus>,
    /// First settlement date included (inclusive, `YYYY-MM-DD`).
    pub date_from: Option<NaiveDate>,
    /// Last settlement date included (inclusive, `YYYY-MM-DD`).
    pub date_to: Option<NaiveDate>,
    /// `true` keeps only non-voided settlements with an outstanding balance
    /// due before the business date.
    #[serde(default)]
    pub overdue_only: Option<bool>,
    /// Case-insensitive, word-order-insensitive, accent-insensitive search
    /// across `PAY-XXXXXX`, employee display name, username, and note.
    pub q: Option<String>,
    /// Page size (default 50, clamped to 1..=100).
    pub limit: Option<i64>,
    /// Last settlement id seen on the previous page (keyset cursor ordered by
    /// `settlement_date DESC, created_at DESC, id DESC`).
    pub before_id: Option<Uuid>,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdatePayrollSettlementRequest {
    /// Tri-state due date: omitted leaves it unchanged, explicit `null` clears
    /// it, a date sets it (must be `>= settlement_date`).
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<NaiveDate>)]
    pub due_date: Option<Option<NaiveDate>>,
    /// Tri-state note: omitted leaves it unchanged, explicit `null` or blank
    /// clears it, text is trimmed and stored (max 500 characters).
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>)]
    pub note: Option<Option<String>>,
}

#[derive(Serialize, ToSchema)]
pub struct PayrollSettlementListItemResponse {
    pub id: Uuid,
    pub doc_number: i64,
    pub payroll_profile_id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub settlement_date: NaiveDate,
    pub due_date: Option<NaiveDate>,
    #[schema(value_type = String, example = "1500.00")]
    pub base_amount: String,
    #[schema(value_type = String, example = "300.00")]
    pub additions_total: String,
    #[schema(value_type = String, example = "150.00")]
    pub deductions_total: String,
    #[schema(value_type = String, example = "1650.00")]
    pub net_total: String,
    #[schema(value_type = String, example = "0.00")]
    pub paid_total: String,
    #[schema(value_type = String, example = "1650.00")]
    pub outstanding_total: String,
    pub is_voided: bool,
    pub status: PayrollSettlementStatus,
    pub is_overdue: bool,
    pub note: Option<String>,
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct PayrollSettlementListResponse {
    pub items: Vec<PayrollSettlementListItemResponse>,
    pub has_more: bool,
    pub next_before_id: Option<Uuid>,
}

#[derive(Deserialize, ToSchema)]
pub struct CreatePayrollSettlementRequest {
    pub payroll_profile_id: Uuid,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    #[serde(default)]
    pub settlement_date: Option<NaiveDate>,
    #[serde(default)]
    pub due_date: Option<NaiveDate>,
    #[serde(default)]
    #[schema(value_type = Option<String>, example = "1500.00")]
    pub base_amount: Option<Decimal>,
    #[serde(default)]
    pub items: Vec<CreatePayrollSettlementItemRequest>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub apply_advances: Option<bool>,
    #[serde(default)]
    pub tenders: Option<Vec<PayrollSettlementTenderRequest>>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct RecordPayrollProfilePaymentRequest {
    /// Wallet tenders for this advance/on-account payment (1..=20).
    #[serde(default)]
    pub tenders: Vec<PayrollSettlementTenderRequest>,
    /// Allocate the new payment FIFO across open settlements of this profile
    /// (oldest `settlement_date` first). Surplus stays as advance credit.
    #[serde(default)]
    pub apply_to_open_settlements: Option<bool>,
    /// Optional payment note. Trimmed; blank normalizes to `null`; max 500
    /// characters.
    #[serde(default)]
    pub note: Option<String>,
    /// Optional idempotency key (trimmed, 1..=100 characters). Repeating the
    /// same key with an identical normalized payload replays `200`; a
    /// different payload returns `409`.
    #[serde(default)]
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct PayrollProfilePaymentAllocationResponse {
    pub settlement_id: Uuid,
    pub settlement_doc_number: i64,
    #[schema(value_type = String, example = "100.00")]
    pub amount: String,
}

#[derive(Serialize, ToSchema)]
pub struct PayrollProfilePaymentResponse {
    pub profile_id: Uuid,
    pub payment: PayrollSettlementPaymentResponse,
    pub allocations: Vec<PayrollProfilePaymentAllocationResponse>,
    #[schema(value_type = String, example = "100.00")]
    pub applied_total: String,
    #[schema(value_type = String, example = "50.00")]
    pub unallocated_total: String,
    #[schema(value_type = String, example = "0.00")]
    pub payable_balance: String,
    #[schema(value_type = String, example = "50.00")]
    pub advance_credit: String,
    #[schema(value_type = String, example = "-50.00")]
    pub net_balance: String,
}

#[derive(Deserialize, ToSchema)]
pub struct RecordPayrollSettlementPaymentRequest {
    /// Apply available FIFO advance credit before any tenders (default `false`).
    #[serde(default)]
    pub apply_advances: Option<bool>,
    /// Optional wallet tenders (0..=20) paying the remaining balance.
    #[serde(default)]
    pub tenders: Option<Vec<PayrollSettlementTenderRequest>>,
    /// Optional note stored on the resulting payment header when tenders are
    /// provided. Trimmed; blank normalizes to `null`; max 500 characters.
    #[serde(default)]
    pub note: Option<String>,
    /// Optional idempotency key (requires at least one tender; trimmed,
    /// 1..=100 characters).
    #[serde(default)]
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct VoidPayrollSettlementRequest {
    /// Why this settlement is being voided. Required, non-blank after trimming,
    /// at most 500 characters.
    #[schema(min_length = 1, max_length = 500)]
    pub reason: String,
    /// Optional retry key (trimmed, 1..=100 characters). Re-sending the same
    /// key with the same reason returns `200 OK` with the voided settlement.
    #[serde(default)]
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct PayrollSettlementItemResponse {
    pub id: Uuid,
    pub position: i32,
    pub kind: PayrollSettlementItemKind,
    pub label: String,
    #[schema(value_type = String, example = "250.00")]
    pub amount: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct PayrollSettlementTenderResponse {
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

#[derive(Serialize, ToSchema)]
pub struct PayrollSettlementPaymentResponse {
    pub id: Uuid,
    pub doc_number: i64,
    pub kind: crate::payments::operational::OperationalPaymentKind,
    pub direction: crate::payments::operational::PaymentDirection,
    #[schema(value_type = String, example = "350.00")]
    pub total: String,
    pub journal_entry_id: Uuid,
    pub note: Option<String>,
    pub is_reversed: bool,
    pub reversal_entry_id: Option<Uuid>,
    pub reversed_at: Option<DateTime<Utc>>,
    pub reversal_reason: Option<String>,
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
    pub tenders: Vec<PayrollSettlementTenderResponse>,
}

#[derive(Serialize, ToSchema)]
pub struct PayrollSettlementAllocationResponse {
    pub id: Uuid,
    pub source_line_id: Uuid,
    pub source_journal_entry_id: Uuid,
    pub payment_id: Option<Uuid>,
    pub payment_doc_number: Option<i64>,
    #[schema(value_type = String, example = "200.00")]
    pub amount: String,
    pub is_reversed: bool,
    pub is_active: bool,
    pub reversed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct PayrollSettlementResponse {
    pub id: Uuid,
    pub doc_number: i64,
    pub payroll_profile_id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub settlement_date: NaiveDate,
    pub due_date: Option<NaiveDate>,
    #[schema(value_type = String, example = "1500.00")]
    pub base_amount: String,
    #[schema(value_type = String, example = "300.00")]
    pub additions_total: String,
    #[schema(value_type = String, example = "150.00")]
    pub deductions_total: String,
    #[schema(value_type = String, example = "1650.00")]
    pub net_total: String,
    #[schema(value_type = String, example = "0.00")]
    pub paid_total: String,
    #[schema(value_type = String, example = "1650.00")]
    pub outstanding_total: String,
    pub status: PayrollSettlementStatus,
    pub is_voided: bool,
    pub voided_at: Option<DateTime<Utc>>,
    pub void_reason: Option<String>,
    pub note: Option<String>,
    pub items: Vec<PayrollSettlementItemResponse>,
    pub payments: Vec<PayrollSettlementPaymentResponse>,
    pub allocations: Vec<PayrollSettlementAllocationResponse>,
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct PayrollProfileLedgerResponse {
    pub profile_id: Uuid,
    #[schema(value_type = String, example = "0.00")]
    pub accrued_total: String,
    #[schema(value_type = String, example = "0.00")]
    pub paid_total: String,
    #[schema(value_type = String, example = "0.00")]
    pub allocated_total: String,
    #[schema(value_type = String, example = "0.00")]
    pub payable_balance: String,
    #[schema(value_type = String, example = "0.00")]
    pub advance_credit: String,
    #[schema(value_type = String, example = "0.00")]
    pub net_balance: String,
    pub entries: Vec<PayrollLedgerEntryResponse>,
    pub next_before_id: Option<Uuid>,
}

// --- Handlers -----------------------------------------------------------

/// List payroll profiles (`owner`-only), active first.
#[utoipa::path(
    get,
    operation_id = "payroll_list_profiles",
    path = "/api/v1/payroll/profiles",
    tag = "payroll",
    params(ListPayrollProfilesQuery),
    responses(
        (status = 200, description = "Payroll profiles", body = PayrollProfileListResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can access payroll", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_profiles(
    State(state): State<AppState>,
    user: AuthUser,
    AppQuery(query): AppQuery<ListPayrollProfilesQuery>,
) -> Result<Json<PayrollProfileListResponse>, AppError> {
    user.require_payroll_access()?;
    let items = service::list_profiles(
        &state.pool,
        ListPayrollProfilesInput {
            include_inactive: query.include_inactive.unwrap_or(false),
            q: query.q,
        },
    )
    .await?;
    Ok(Json(PayrollProfileListResponse {
        items: items.into_iter().map(to_profile_summary_response).collect(),
    }))
}

/// Create a payroll profile and its employee ledger account (`owner`-only).
#[utoipa::path(
    post,
    operation_id = "payroll_create_profile",
    path = "/api/v1/payroll/profiles",
    tag = "payroll",
    request_body = CreatePayrollProfileRequest,
    responses(
        (status = 201, description = "Payroll profile created", body = PayrollProfileResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can access payroll", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "User not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "A payroll profile already exists for this user", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn create_profile(
    State(state): State<AppState>,
    user: AuthUser,
    AppJson(body): AppJson<CreatePayrollProfileRequest>,
) -> Result<(StatusCode, Json<PayrollProfileResponse>), AppError> {
    user.require_payroll_access()?;
    let profile = service::create_profile(
        &state.pool,
        CreatePayrollProfileInput {
            user_id: body.user_id,
            pay_frequency: body.pay_frequency,
            base_salary: body.base_salary,
            hire_date: body.hire_date,
            note: body.note,
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(to_profile_response(profile))))
}

/// Read one payroll profile with its derived balances (`owner`-only).
#[utoipa::path(
    get,
    operation_id = "payroll_get_profile",
    path = "/api/v1/payroll/profiles/{id}",
    tag = "payroll",
    params(("id" = Uuid, Path, description = "Payroll profile ID")),
    responses(
        (status = 200, description = "Payroll profile detail", body = PayrollProfileResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can access payroll", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Payroll profile not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_profile(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<PayrollProfileResponse>, AppError> {
    user.require_payroll_access()?;
    let profile = service::get_profile(&state.pool, id).await?;
    Ok(Json(to_profile_response(profile)))
}

/// Update mutable payroll profile fields (`owner`-only).
#[utoipa::path(
    patch,
    operation_id = "payroll_update_profile",
    path = "/api/v1/payroll/profiles/{id}",
    tag = "payroll",
    params(("id" = Uuid, Path, description = "Payroll profile ID")),
    request_body = UpdatePayrollProfileRequest,
    responses(
        (status = 200, description = "Payroll profile updated", body = PayrollProfileResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can access payroll", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Payroll profile not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Empty patch or invalid input", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn update_profile(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<UpdatePayrollProfileRequest>,
) -> Result<Json<PayrollProfileResponse>, AppError> {
    user.require_payroll_access()?;
    let profile = service::update_profile(
        &state.pool,
        id,
        UpdatePayrollProfileInput {
            pay_frequency: body.pay_frequency,
            base_salary: body.base_salary,
            hire_date: body.hire_date,
            is_active: body.is_active,
            note: body.note,
        },
    )
    .await?;
    Ok(Json(to_profile_response(profile)))
}

/// Employee sub-ledger for one payroll profile (`owner`-only).
#[utoipa::path(
    get,
    operation_id = "payroll_get_profile_ledger",
    path = "/api/v1/payroll/profiles/{id}/ledger",
    tag = "payroll",
    params(
        ("id" = Uuid, Path, description = "Payroll profile ID"),
        PayrollLedgerQuery,
    ),
    responses(
        (status = 200, description = "Employee ledger with derived balances", body = PayrollProfileLedgerResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can access payroll", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Payroll profile not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Unknown before_id cursor", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_profile_ledger(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<PayrollLedgerQuery>,
) -> Result<Json<PayrollProfileLedgerResponse>, AppError> {
    user.require_payroll_access()?;
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let ledger = service::get_profile_ledger(&state.pool, id, limit, query.before_id).await?;
    Ok(Json(PayrollProfileLedgerResponse {
        profile_id: ledger.profile_id,
        accrued_total: format_money(ledger.accrued_total),
        paid_total: format_money(ledger.paid_total),
        allocated_total: format_money(ledger.allocated_total),
        payable_balance: format_money(ledger.payable_balance),
        advance_credit: format_money(ledger.advance_credit),
        net_balance: format_money(ledger.net_balance),
        entries: ledger
            .entries
            .into_iter()
            .map(to_ledger_entry_response)
            .collect(),
        next_before_id: ledger.next_before_id,
    }))
}

/// List payroll settlements with filters and keyset pagination (`owner`-only).
#[utoipa::path(
    get,
    operation_id = "payroll_list_settlements",
    path = "/api/v1/payroll/settlements",
    tag = "payroll",
    params(ListPayrollSettlementsQuery),
    responses(
        (status = 200, description = "Payroll settlement page", body = PayrollSettlementListResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can access payroll", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid date range or unknown before_id cursor", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_settlements(
    State(state): State<AppState>,
    user: AuthUser,
    AppQuery(query): AppQuery<ListPayrollSettlementsQuery>,
) -> Result<Json<PayrollSettlementListResponse>, AppError> {
    user.require_payroll_access()?;
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let page = service::list_settlements(
        &state.pool,
        ListPayrollSettlementsInput {
            q: query.q,
            payroll_profile_id: query.payroll_profile_id,
            status: query.status,
            date_from: query.date_from,
            date_to: query.date_to,
            overdue_only: query.overdue_only.unwrap_or(false),
            limit,
            before_id: query.before_id,
        },
    )
    .await?;
    Ok(Json(PayrollSettlementListResponse {
        items: page
            .items
            .into_iter()
            .map(to_settlement_list_item_response)
            .collect(),
        has_more: page.has_more,
        next_before_id: page.next_before_id,
    }))
}

/// Create a payroll settlement with manual adjustments and optional advance
/// auto-application and upfront tenders (`owner`-only).
#[utoipa::path(
    post,
    operation_id = "payroll_create_settlement",
    path = "/api/v1/payroll/settlements",
    tag = "payroll",
    request_body = CreatePayrollSettlementRequest,
    responses(
        (status = 200, description = "Idempotent replay of the existing settlement", body = PayrollSettlementResponse),
        (status = 201, description = "Payroll settlement created", body = PayrollSettlementResponse),
        (status = 400, description = "Tender text exceeds max length", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can access payroll", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Payroll profile not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Idempotency key conflict or busy payroll account", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input or tenders exceeding the remaining balance", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn create_settlement(
    State(state): State<AppState>,
    user: AuthUser,
    AppJson(body): AppJson<CreatePayrollSettlementRequest>,
) -> Result<(StatusCode, Json<PayrollSettlementResponse>), AppError> {
    user.require_payroll_access()?;
    let items = body
        .items
        .into_iter()
        .map(|item| CreatePayrollSettlementItemInput {
            kind: item.kind,
            label: item.label,
            amount: item.amount,
        })
        .collect();
    let tenders = body
        .tenders
        .unwrap_or_default()
        .into_iter()
        .map(|tender| PayrollTenderInput {
            payment_method_id: tender.payment_method_id,
            amount: tender.amount,
            reference_number: tender.reference_number,
            note: tender.note,
        })
        .collect();

    let (settlement, created) = service::create_settlement(
        &state.pool,
        user.id(),
        CreatePayrollSettlementInput {
            payroll_profile_id: body.payroll_profile_id,
            period_start: body.period_start,
            period_end: body.period_end,
            settlement_date: body.settlement_date,
            due_date: body.due_date,
            base_amount: body.base_amount,
            items,
            note: body.note,
            apply_advances: body.apply_advances.unwrap_or(true),
            tenders,
            idempotency_key: body.idempotency_key,
        },
    )
    .await?;

    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(to_settlement_response(settlement))))
}

/// Record a profile-level advance or on-account payment, optionally allocating
/// it FIFO across open settlements (`owner`-only).
#[utoipa::path(
    post,
    operation_id = "payroll_record_profile_payment",
    path = "/api/v1/payroll/profiles/{id}/payments",
    tag = "payroll",
    params(("id" = Uuid, Path, description = "Payroll profile ID")),
    request_body = RecordPayrollProfilePaymentRequest,
    responses(
        (status = 200, description = "Idempotent replay of the existing profile payment", body = PayrollProfilePaymentResponse),
        (status = 201, description = "Profile payment recorded", body = PayrollProfilePaymentResponse),
        (status = 400, description = "Tender reference_number or note exceeds max length", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can access payroll", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Payroll profile not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Idempotency key conflict or busy payroll account", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input, empty tenders, or inactive payment method", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn record_profile_payment(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<RecordPayrollProfilePaymentRequest>,
) -> Result<(StatusCode, Json<PayrollProfilePaymentResponse>), AppError> {
    user.require_payroll_access()?;
    let (result, created) = service::record_profile_payment(
        &state.pool,
        user.id(),
        id,
        RecordPayrollProfilePaymentInput {
            tenders: to_tender_inputs(body.tenders),
            apply_to_open_settlements: body.apply_to_open_settlements.unwrap_or(false),
            note: body.note,
            idempotency_key: body.idempotency_key,
        },
    )
    .await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(to_profile_payment_response(result))))
}

/// Apply advance credit and/or split tenders against one payroll settlement
/// (`owner`-only).
#[utoipa::path(
    post,
    operation_id = "payroll_record_settlement_payment",
    path = "/api/v1/payroll/settlements/{id}/payments",
    tag = "payroll",
    params(("id" = Uuid, Path, description = "Payroll settlement ID")),
    request_body = RecordPayrollSettlementPaymentRequest,
    responses(
        (status = 200, description = "Advances applied or idempotent replay of an existing payment", body = PayrollSettlementResponse),
        (status = 201, description = "Settlement payment recorded", body = PayrollSettlementResponse),
        (status = 400, description = "Tender reference_number or note exceeds max length", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can access payroll", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Payroll settlement not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Settlement is voided or already fully paid, idempotency conflict, or busy account", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input, empty action, no advance credit, inactive payment method, or payment exceeding remaining balance", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn record_settlement_payment(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<RecordPayrollSettlementPaymentRequest>,
) -> Result<(StatusCode, Json<PayrollSettlementResponse>), AppError> {
    user.require_payroll_access()?;
    let (settlement, created) = service::record_settlement_payment(
        &state.pool,
        user.id(),
        id,
        RecordPayrollSettlementPaymentInput {
            apply_advances: body.apply_advances.unwrap_or(false),
            tenders: to_tender_inputs(body.tenders.unwrap_or_default()),
            note: body.note,
            idempotency_key: body.idempotency_key,
        },
    )
    .await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(to_settlement_response(settlement))))
}

/// Void a payroll settlement by reversing only its accrual entry (`owner`-only).
#[utoipa::path(
    post,
    operation_id = "payroll_void_settlement",
    path = "/api/v1/payroll/settlements/{id}/void",
    tag = "payroll",
    params(("id" = Uuid, Path, description = "Payroll settlement ID")),
    request_body = VoidPayrollSettlementRequest,
    responses(
        (status = 200, description = "Settlement voided (or idempotent replay)", body = PayrollSettlementResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can access payroll", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Payroll settlement not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Settlement already voided, idempotency conflict, or busy account", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Blank, oversized, or disallowed reason, or invalid idempotency key", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn void_settlement(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<VoidPayrollSettlementRequest>,
) -> Result<Json<PayrollSettlementResponse>, AppError> {
    user.require_payroll_access()?;
    let settlement = service::void_settlement(
        &state.pool,
        user.id(),
        id,
        VoidPayrollSettlementInput {
            reason: body.reason,
            idempotency_key: body.idempotency_key,
        },
    )
    .await?;
    Ok(Json(to_settlement_response(settlement)))
}

/// Read one payroll settlement with items, linked payments, allocations, and
/// derived balances (`owner`-only).
#[utoipa::path(
    get,
    operation_id = "payroll_get_settlement",
    path = "/api/v1/payroll/settlements/{id}",
    tag = "payroll",
    params(("id" = Uuid, Path, description = "Payroll settlement ID")),
    responses(
        (status = 200, description = "Payroll settlement detail", body = PayrollSettlementResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can access payroll", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Payroll settlement not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_settlement(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<PayrollSettlementResponse>, AppError> {
    user.require_payroll_access()?;
    let settlement = service::get_settlement(&state.pool, id).await?;
    Ok(Json(to_settlement_response(settlement)))
}

/// Render one payroll settlement as an A4 PDF document (`owner`-only).
///
/// Payroll settlements have no draft state — `PayrollSettlementStatus` is
/// `pending`, `partial`, `paid`, or `voided` — so every settlement can be
/// printed; voided settlements render with the localized void watermark. Only
/// the `a4` format is supported; `ticket80` is rejected with `400`.
#[utoipa::path(
    get,
    operation_id = "payroll_get_settlement_pdf",
    path = "/api/v1/payroll/settlements/{id}/pdf",
    tag = "payroll",
    params(
        ("id" = Uuid, Path, description = "Payroll settlement ID"),
        crate::pdf::PdfQuery,
    ),
    responses(
        (status = 200, description = "Payroll settlement PDF", content_type = "application/pdf"),
        (status = 400, description = "Unsupported format or invalid query parameter", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can access payroll", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Payroll settlement not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_settlement_pdf(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<crate::pdf::PdfQuery>,
) -> Result<axum::response::Response, AppError> {
    user.require_payroll_access()?;
    let settlement = service::get_settlement(&state.pool, id).await?;
    if query.format() != crate::pdf::PdfFormat::A4 {
        return Err(AppError::BadRequest(
            "the ticket80 format is not supported for payroll settlements; use format=a4"
                .to_string(),
        ));
    }

    let context = crate::pdf::resolve_pdf_context(&state.pool, query.lang).await?;
    let bytes = crate::pdf::payroll_settlements::render_payroll_settlement_pdf(
        &settlement,
        &context,
        Utc::now(),
    )
    .await
    .map_err(|err| {
        tracing::error!(error = %err, settlement_id = %id, "failed to render payroll settlement PDF");
        AppError::Internal("failed to render payroll settlement PDF".to_string())
    })?;

    let filename = crate::pdf::format_doc_number(
        crate::pdf::DocNumberKind::PayrollSettlement,
        settlement.doc_number,
        context.locale,
    );
    Ok(crate::pdf::pdf_response(
        bytes,
        &filename,
        query.disposition(),
    ))
}

/// Update only mutable settlement metadata (`due_date`, `note`) (`owner`-only).
#[utoipa::path(
    patch,
    operation_id = "payroll_update_settlement",
    path = "/api/v1/payroll/settlements/{id}",
    tag = "payroll",
    params(("id" = Uuid, Path, description = "Payroll settlement ID")),
    request_body = UpdatePayrollSettlementRequest,
    responses(
        (status = 200, description = "Payroll settlement updated", body = PayrollSettlementResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can access payroll", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Payroll settlement not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Payroll settlement is voided", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Empty patch, invalid note, or due_date before settlement_date", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn update_settlement(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<UpdatePayrollSettlementRequest>,
) -> Result<Json<PayrollSettlementResponse>, AppError> {
    user.require_payroll_access()?;
    let settlement = service::update_settlement(
        &state.pool,
        id,
        UpdatePayrollSettlementInput {
            due_date: body.due_date,
            note: body.note,
        },
    )
    .await?;
    Ok(Json(to_settlement_response(settlement)))
}

// --- Conversions --------------------------------------------------------

fn to_tender_inputs(tenders: Vec<PayrollSettlementTenderRequest>) -> Vec<PayrollTenderInput> {
    tenders
        .into_iter()
        .map(|tender| PayrollTenderInput {
            payment_method_id: tender.payment_method_id,
            amount: tender.amount,
            reference_number: tender.reference_number,
            note: tender.note,
        })
        .collect()
}

fn to_profile_payment_response(
    result: PayrollProfilePaymentResult,
) -> PayrollProfilePaymentResponse {
    PayrollProfilePaymentResponse {
        profile_id: result.profile.id,
        payment: to_settlement_payment_response(result.payment),
        allocations: result
            .allocations
            .into_iter()
            .map(|allocation| PayrollProfilePaymentAllocationResponse {
                settlement_id: allocation.settlement_id,
                settlement_doc_number: allocation.settlement_doc_number,
                amount: format_money(allocation.amount),
            })
            .collect(),
        applied_total: format_money(result.applied_total),
        unallocated_total: format_money(result.unallocated_total),
        payable_balance: format_money(result.profile.payable_balance),
        advance_credit: format_money(result.profile.advance_credit),
        net_balance: format_money(result.profile.net_balance),
    }
}

fn to_profile_summary_response(profile: PayrollProfile) -> PayrollProfileSummaryResponse {
    PayrollProfileSummaryResponse {
        id: profile.id,
        user_id: profile.user_id,
        username: profile.username,
        display_name: profile.display_name,
        email: profile.email,
        user_is_active: profile.user_is_active,
        pay_frequency: profile.pay_frequency,
        base_salary: format_money(profile.base_salary),
        hire_date: profile.hire_date,
        is_active: profile.is_active,
        accrued_total: format_money(profile.accrued_total),
        paid_total: format_money(profile.paid_total),
        allocated_total: format_money(profile.allocated_total),
        payable_balance: format_money(profile.payable_balance),
        advance_credit: format_money(profile.advance_credit),
        net_balance: format_money(profile.net_balance),
        created_at: profile.created_at,
        updated_at: profile.updated_at,
    }
}

fn to_profile_response(profile: PayrollProfile) -> PayrollProfileResponse {
    PayrollProfileResponse {
        id: profile.id,
        user_id: profile.user_id,
        username: profile.username,
        display_name: profile.display_name,
        email: profile.email,
        user_is_active: profile.user_is_active,
        pay_frequency: profile.pay_frequency,
        base_salary: format_money(profile.base_salary),
        hire_date: profile.hire_date,
        is_active: profile.is_active,
        note: profile.note,
        accrued_total: format_money(profile.accrued_total),
        paid_total: format_money(profile.paid_total),
        allocated_total: format_money(profile.allocated_total),
        payable_balance: format_money(profile.payable_balance),
        advance_credit: format_money(profile.advance_credit),
        net_balance: format_money(profile.net_balance),
        created_at: profile.created_at,
        updated_at: profile.updated_at,
    }
}

fn to_settlement_list_item_response(
    item: PayrollSettlementListItem,
) -> PayrollSettlementListItemResponse {
    PayrollSettlementListItemResponse {
        id: item.id,
        doc_number: item.doc_number,
        payroll_profile_id: item.payroll_profile_id,
        user_id: item.user_id,
        username: item.username,
        display_name: item.display_name,
        period_start: item.period_start,
        period_end: item.period_end,
        settlement_date: item.settlement_date,
        due_date: item.due_date,
        base_amount: format_money(item.base_amount),
        additions_total: format_money(item.additions_total),
        deductions_total: format_money(item.deductions_total),
        net_total: format_money(item.net_total),
        paid_total: format_money(item.paid_total),
        outstanding_total: format_money(item.outstanding_total),
        is_voided: item.is_voided,
        status: item.status,
        is_overdue: item.is_overdue,
        note: item.note,
        operator: item.operator,
        created_at: item.created_at,
        updated_at: item.updated_at,
    }
}

fn to_settlement_item_response(item: PayrollSettlementItem) -> PayrollSettlementItemResponse {
    PayrollSettlementItemResponse {
        id: item.id,
        position: item.position,
        kind: item.kind,
        label: item.label,
        amount: format_money(item.amount),
        created_at: item.created_at,
    }
}

fn to_settlement_tender_response(
    tender: PayrollSettlementTender,
) -> PayrollSettlementTenderResponse {
    PayrollSettlementTenderResponse {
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

fn to_settlement_payment_response(
    payment: PayrollSettlementPayment,
) -> PayrollSettlementPaymentResponse {
    PayrollSettlementPaymentResponse {
        id: payment.id,
        doc_number: payment.doc_number,
        kind: payment.kind,
        direction: payment.direction,
        total: format_money(payment.total),
        journal_entry_id: payment.journal_entry_id,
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
            .map(to_settlement_tender_response)
            .collect(),
    }
}

fn to_settlement_allocation_response(
    allocation: PayrollSettlementAllocation,
) -> PayrollSettlementAllocationResponse {
    PayrollSettlementAllocationResponse {
        id: allocation.id,
        source_line_id: allocation.source_line_id,
        source_journal_entry_id: allocation.source_journal_entry_id,
        payment_id: allocation.payment_id,
        payment_doc_number: allocation.payment_doc_number,
        amount: format_money(allocation.amount),
        is_reversed: allocation.is_reversed,
        is_active: allocation.is_active,
        reversed_at: allocation.reversed_at,
        created_at: allocation.created_at,
    }
}

fn to_settlement_response(settlement: PayrollSettlement) -> PayrollSettlementResponse {
    PayrollSettlementResponse {
        id: settlement.id,
        doc_number: settlement.doc_number,
        payroll_profile_id: settlement.payroll_profile_id,
        user_id: settlement.user_id,
        username: settlement.username,
        display_name: settlement.display_name,
        period_start: settlement.period_start,
        period_end: settlement.period_end,
        settlement_date: settlement.settlement_date,
        due_date: settlement.due_date,
        base_amount: format_money(settlement.base_amount),
        additions_total: format_money(settlement.additions_total),
        deductions_total: format_money(settlement.deductions_total),
        net_total: format_money(settlement.net_total),
        paid_total: format_money(settlement.paid_total),
        outstanding_total: format_money(settlement.outstanding_total),
        status: settlement.status,
        is_voided: settlement.is_voided,
        voided_at: settlement.voided_at,
        void_reason: settlement.void_reason,
        note: settlement.note,
        items: settlement
            .items
            .into_iter()
            .map(to_settlement_item_response)
            .collect(),
        payments: settlement
            .payments
            .into_iter()
            .map(to_settlement_payment_response)
            .collect(),
        allocations: settlement
            .allocations
            .into_iter()
            .map(to_settlement_allocation_response)
            .collect(),
        operator: settlement.operator,
        created_at: settlement.created_at,
        updated_at: settlement.updated_at,
    }
}

fn to_ledger_entry_response(entry: PayrollLedgerEntry) -> PayrollLedgerEntryResponse {
    PayrollLedgerEntryResponse {
        journal_line_id: entry.journal_line_id,
        journal_entry_id: entry.journal_entry_id,
        created_at: entry.created_at,
        entry_type: entry.entry_type,
        line_kind: entry.line_kind,
        debit: format_money(entry.debit),
        credit: format_money(entry.credit),
        note: entry.note,
        payroll_settlement_id: entry.payroll_settlement_id,
        payroll_settlement_doc_number: entry.payroll_settlement_doc_number,
        payment_id: entry.payment_id,
        payment_doc_number: entry.payment_doc_number,
        is_reversed: entry.is_reversed,
        reverses_entry_id: entry.reverses_entry_id,
    }
}

// --- Errors -------------------------------------------------------------

impl From<PayrollError> for AppError {
    fn from(err: PayrollError) -> Self {
        match err {
            PayrollError::Validation(v) => AppError::Validation(v.to_string()),
            PayrollError::UserNotFound
            | PayrollError::ProfileNotFound
            | PayrollError::SettlementNotFound => AppError::NotFound,
            PayrollError::ProfileAlreadyExists => {
                AppError::Conflict("a payroll profile already exists for this user".to_string())
            }
            PayrollError::ProfileInactive | PayrollError::PaymentMethodUnavailable => {
                AppError::Validation(err.to_string())
            }
            PayrollError::InvalidPaymentText(text) => AppError::BadRequest(text.to_string()),
            PayrollError::IdempotencyConflict
            | PayrollError::AccountBusy
            | PayrollError::SettlementVoided
            | PayrollError::SettlementVoidedForPayment
            | PayrollError::SettlementAlreadyPaid
            | PayrollError::SettlementAlreadyVoided
            | PayrollError::PaymentIdempotencyConflict
            | PayrollError::VoidIdempotencyConflict => AppError::Conflict(err.to_string()),
            PayrollError::Internal(repo) => AppError::Internal(repo.to_string()),
        }
    }
}
