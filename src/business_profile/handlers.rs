//! HTTP handlers for the store business profile (`/api/v1/business-profile`).
//!
//! Owner-only on both routes: the profile carries bank data, so unlike
//! general settings it is never readable by manager accounts.

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::AppState;
use crate::auth::extract::AuthUser;
use crate::business_profile::model::BusinessProfile;
use crate::business_profile::service::{self, BusinessProfileError, BusinessProfilePatch};
use crate::error::AppError;
use crate::extract::AppJson;

pub fn router() -> Router<AppState> {
    Router::new().route(
        "/business-profile",
        get(get_business_profile).patch(update_business_profile),
    )
}

// --- DTOs ---------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct BusinessProfileResponse {
    /// Public store name (`null` until the owner fills the profile).
    #[schema(example = "Almacen Don Jose")]
    pub trade_name: Option<String>,
    /// Registered legal name when different from the trade name.
    #[schema(example = "Don Jose SRL")]
    pub legal_name: Option<String>,
    /// Store address as free text.
    #[schema(example = "Av. Siempre Viva 742")]
    pub address: Option<String>,
    /// Store contact phone as free text.
    #[schema(example = "+54 11 5555 0100")]
    pub phone: Option<String>,
    /// Store contact email, normalized to lowercase.
    #[schema(example = "contacto@ejemplo.com")]
    pub email: Option<String>,
    /// Tax identification number (CUIT-like).
    #[schema(example = "30-70999888-1")]
    pub tax_id: Option<String>,
    /// Bank holding the store account. Owner-only.
    #[schema(example = "Banco Ejemplo")]
    pub bank_name: Option<String>,
    /// Bank account identifier (CBU or alias). Owner-only.
    pub bank_account: Option<String>,
    /// Holder name of the bank account. Owner-only.
    #[schema(example = "Don Jose SRL")]
    pub bank_account_holder: Option<String>,
    /// Optional free-text note about the bank data. Owner-only.
    pub bank_note: Option<String>,
    pub updated_at: DateTime<Utc>,
}

impl From<BusinessProfile> for BusinessProfileResponse {
    fn from(profile: BusinessProfile) -> Self {
        Self {
            trade_name: profile.trade_name,
            legal_name: profile.legal_name,
            address: profile.address,
            phone: profile.phone,
            email: profile.email,
            tax_id: profile.tax_id,
            bank_name: profile.bank_name,
            bank_account: profile.bank_account,
            bank_account_holder: profile.bank_account_holder,
            bank_note: profile.bank_note,
            updated_at: profile.updated_at,
        }
    }
}

/// Tri-state partial update for the business profile (`owner`-only):
/// omitted keeps the current value, explicit `null` or a blank string
/// clears it, a non-blank string trims and sets it.
#[derive(Deserialize, ToSchema)]
pub struct UpdateBusinessProfileRequest {
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>, example = "Almacen Don Jose")]
    pub trade_name: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>, example = "Don Jose SRL")]
    pub legal_name: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>, example = "Av. Siempre Viva 742")]
    pub address: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>, example = "+54 11 5555 0100")]
    pub phone: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>, example = "contacto@ejemplo.com")]
    pub email: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>, example = "30-70999888-1")]
    pub tax_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>, example = "Banco Ejemplo")]
    pub bank_name: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>)]
    pub bank_account: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>, example = "Don Jose SRL")]
    pub bank_account_holder: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>)]
    pub bank_note: Option<Option<String>>,
}

// --- Handlers -----------------------------------------------------------

/// Read the store business profile (identity, contact and bank data).
///
/// Owner-only: managers receive `403` instead of the bank fields.
#[utoipa::path(
    get,
    operation_id = "get_business_profile",
    path = "/api/v1/business-profile",
    tag = "business_profile",
    responses(
        (status = 200, description = "Current business profile", body = BusinessProfileResponse),
        (status = 401, description = "Not authenticated", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can read the business profile", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
pub async fn get_business_profile(
    user: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<BusinessProfileResponse>, AppError> {
    user.require_business_management()?;
    let profile = service::get_business_profile(&state.pool, user.role()).await?;
    Ok(Json(profile.into()))
}

/// Update the store business profile (`owner`-only).
///
/// Tri-state per field: omitted keeps the current value, explicit `null` or
/// a blank string clears it, a non-blank string trims and sets it.
#[utoipa::path(
    patch,
    operation_id = "update_business_profile",
    path = "/api/v1/business-profile",
    tag = "business_profile",
    request_body = UpdateBusinessProfileRequest,
    responses(
        (status = 200, description = "Updated business profile", body = BusinessProfileResponse),
        (status = 401, description = "Not authenticated", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can update the business profile", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Another business profile update is in progress (lock wait timed out); retry", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid email or overlong field", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
pub async fn update_business_profile(
    user: AuthUser,
    State(state): State<AppState>,
    AppJson(body): AppJson<UpdateBusinessProfileRequest>,
) -> Result<Json<BusinessProfileResponse>, AppError> {
    user.require_business_management()?;
    let updated = service::update_business_profile(
        &state.pool,
        user.role(),
        BusinessProfilePatch {
            trade_name: body.trade_name.as_ref().map(|opt| opt.as_deref()),
            legal_name: body.legal_name.as_ref().map(|opt| opt.as_deref()),
            address: body.address.as_ref().map(|opt| opt.as_deref()),
            phone: body.phone.as_ref().map(|opt| opt.as_deref()),
            email: body.email.as_ref().map(|opt| opt.as_deref()),
            tax_id: body.tax_id.as_ref().map(|opt| opt.as_deref()),
            bank_name: body.bank_name.as_ref().map(|opt| opt.as_deref()),
            bank_account: body.bank_account.as_ref().map(|opt| opt.as_deref()),
            bank_account_holder: body.bank_account_holder.as_ref().map(|opt| opt.as_deref()),
            bank_note: body.bank_note.as_ref().map(|opt| opt.as_deref()),
        },
    )
    .await?;
    Ok(Json(updated.into()))
}

// --- Error mapping ------------------------------------------------------

/// Whether a database error is a `lock_timeout` cancellation (SQLSTATE
/// 55P03, also raised by `NOWAIT`): the bounded wait from
/// `PROFILE_LOCK_TIMEOUT` firing while another merge holds the row.
fn is_lock_timeout(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db) if db.code().as_deref() == Some("55P03"))
}

impl From<BusinessProfileError> for AppError {
    fn from(err: BusinessProfileError) -> Self {
        match err {
            BusinessProfileError::InvalidField(msg) => AppError::Validation(msg),
            BusinessProfileError::Forbidden => AppError::Forbidden,
            BusinessProfileError::Internal(db_err) if is_lock_timeout(&db_err) => {
                // Another owner's merge held the row past PROFILE_LOCK_TIMEOUT:
                // a transient contention answer, not a server fault.
                tracing::warn!(error = %db_err, "business profile lock wait timed out");
                AppError::Conflict("the business profile is being updated, try again".to_string())
            }
            BusinessProfileError::Internal(db_err) => {
                tracing::error!(error = %db_err, "business profile database error");
                AppError::Internal(db_err.to_string())
            }
        }
    }
}
