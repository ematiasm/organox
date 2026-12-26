//! Payroll HTTP handlers (owner-only).

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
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
use crate::payroll::model::{PayFrequency, PayrollLedgerEntry, PayrollProfile};
use crate::payroll::service::{
    self, CreatePayrollProfileInput, ListPayrollProfilesInput, PayrollError,
    UpdatePayrollProfileInput,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/payroll/profiles", get(list_profiles).post(create_profile))
        .route(
            "/payroll/profiles/{id}",
            get(get_profile).patch(update_profile),
        )
        .route("/payroll/profiles/{id}/ledger", get(get_profile_ledger))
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

// --- Conversions --------------------------------------------------------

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
            PayrollError::UserNotFound | PayrollError::ProfileNotFound => AppError::NotFound,
            PayrollError::ProfileAlreadyExists => {
                AppError::Conflict("a payroll profile already exists for this user".to_string())
            }
            PayrollError::Internal(repo) => AppError::Internal(repo.to_string()),
        }
    }
}
