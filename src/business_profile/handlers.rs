//! HTTP handlers for the store business profile (`/api/v1/business-profile`).
//!
//! The profile routes are owner-only: the profile carries bank data, so
//! unlike general settings it is never readable by manager accounts. The
//! logo sub-routes split the difference: writes stay owner-only, but reads
//! serve any authenticated user because a logo carries no sensitive data
//! and the app shell shows it to managers too.

use axum::body::Body;
use axum::extract::{Multipart, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::Response;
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
    Router::new()
        .route(
            "/business-profile",
            get(get_business_profile).patch(update_business_profile),
        )
        .route(
            "/business-profile/logo",
            get(get_business_logo)
                .put(upload_business_logo)
                .delete(delete_business_logo),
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
    /// Optional footer printed on generated business documents.
    #[schema(example = "Gracias por su compra")]
    pub document_footer: Option<String>,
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
    /// Whether a logo image is stored (fetch it from
    /// `GET /business-profile/logo`). The bytes never ride this payload.
    pub has_logo: bool,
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
            document_footer: profile.document_footer,
            bank_name: profile.bank_name,
            bank_account: profile.bank_account,
            bank_account_holder: profile.bank_account_holder,
            bank_note: profile.bank_note,
            has_logo: profile.has_logo,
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
    #[schema(value_type = Option<String>, example = "Gracias por su compra")]
    pub document_footer: Option<Option<String>>,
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

/// Multipart form carrying the business logo file (`owner`-only upload).
#[derive(ToSchema)]
pub struct UploadBusinessLogoRequest {
    /// Logo image: PNG, JPEG or WebP, at most 512 KiB. The detected magic
    /// bytes decide the stored type; a declared type is ignored.
    #[schema(value_type = String, format = Binary)]
    pub logo: String,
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
            document_footer: body.document_footer.as_ref().map(|opt| opt.as_deref()),
            bank_name: body.bank_name.as_ref().map(|opt| opt.as_deref()),
            bank_account: body.bank_account.as_ref().map(|opt| opt.as_deref()),
            bank_account_holder: body.bank_account_holder.as_ref().map(|opt| opt.as_deref()),
            bank_note: body.bank_note.as_ref().map(|opt| opt.as_deref()),
        },
    )
    .await?;
    Ok(Json(updated.into()))
}

/// Empty `204` logo response (no usable logo stored), always carrying
/// `nosniff` so even the absent answer cannot be sniffed into another type.
fn logo_absent_response() -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::NO_CONTENT;
    response.headers_mut().insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    response
}

/// Read the stored business logo image bytes.
///
/// Any authenticated user may read it (the extractor answers `401` without
/// a session): managers need it for the app shell, and unlike the profile
/// it carries no bank data. Answers `204` (empty) when no logo is stored
/// — a silent answer the shell's probe can poll without a 404 resource
/// error in the console — and `304`
/// when the client's `If-None-Match` already matches the current image.
/// The served type is re-derived from the stored bytes on every read and
/// every response carries `X-Content-Type-Options: nosniff`, so a row
/// written outside the upload gate still cannot make this endpoint serve
/// a wrong or script-bearing type.
#[utoipa::path(
    get,
    operation_id = "get_business_logo",
    path = "/api/v1/business-profile/logo",
    tag = "business_profile",
    responses(
        (status = 200, description = "Business logo image bytes (PNG, JPEG or WebP)", body = Vec<u8>, content_type = "image/png"),
        (status = 304, description = "Not modified: the client's copy is current"),
        (status = 401, description = "Not authenticated", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 204, description = "No business logo is stored"),
    )
)]
pub async fn get_business_logo(
    _user: AuthUser,
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Result<Response, AppError> {
    let Some(logo) = service::get_logo(&state.pool).await? else {
        return Ok(logo_absent_response());
    };
    // Never echo the stored content-type column: re-derive the canonical
    // type from the bytes themselves. Bytes that are not a supported
    // raster image (only reachable by writing the row outside the upload
    // API) are answered as absent rather than served under any type.
    let Some(content_type) = service::detect_logo_content_type(&logo.data) else {
        tracing::warn!(
            "stored business logo bytes are not a supported raster image; answering as absent"
        );
        return Ok(logo_absent_response());
    };
    let etag = service::logo_etag(&logo.data);
    let not_modified = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value == "*" || value.split(',').any(|candidate| candidate.trim() == etag)
        });

    let mut response = if not_modified {
        Response::new(Body::empty())
    } else {
        let mut response = Response::new(Body::from(logo.data));
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        response
    };
    if not_modified {
        *response.status_mut() = StatusCode::NOT_MODIFIED;
    }
    if let Ok(value) = HeaderValue::from_str(&etag) {
        response.headers_mut().insert(header::ETAG, value);
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=60"),
    );
    response.headers_mut().insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

/// Upload (or replace) the business logo (`owner`-only).
///
/// Expects a `multipart/form-data` body with the image in the `logo` field.
/// Empty, over-512-KiB and non-PNG/JPEG/WebP uploads answer `422` and leave
/// the stored logo untouched.
#[utoipa::path(
    put,
    operation_id = "upload_business_logo",
    path = "/api/v1/business-profile/logo",
    tag = "business_profile",
    request_body(content = UploadBusinessLogoRequest, content_type = "multipart/form-data"),
    responses(
        (status = 204, description = "Logo stored"),
        (status = 401, description = "Not authenticated", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can upload the business logo", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Another business profile update is in progress (lock wait timed out); retry", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Missing, empty, oversize or non-raster logo file", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
pub async fn upload_business_logo(
    user: AuthUser,
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Result<StatusCode, AppError> {
    user.require_business_management()?;
    let mut data: Option<Vec<u8>> = None;
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|_| AppError::Validation("the logo upload could not be read".to_string()))?
    {
        if field.name() != Some("logo") {
            continue;
        }
        // Stream the field in bounded chunks and stop the moment the
        // running total passes the service cap, instead of buffering the
        // whole field (plus a copy) before validation ever runs. The
        // service still re-validates size and magic bytes as the authority.
        let mut bytes = Vec::new();
        while let Some(chunk) = field
            .chunk()
            .await
            .map_err(|_| AppError::Validation("the logo upload could not be read".to_string()))?
        {
            if bytes.len() + chunk.len() > service::MAX_LOGO_BYTES {
                return Err(AppError::Validation(format!(
                    "the logo must be at most {} bytes",
                    service::MAX_LOGO_BYTES
                )));
            }
            bytes.extend_from_slice(&chunk);
        }
        data = Some(bytes);
        break;
    }
    let Some(data) = data else {
        return Err(AppError::Validation(
            "the logo field is required".to_string(),
        ));
    };
    service::set_logo(&state.pool, user.role(), data).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Delete the stored business logo (`owner`-only). Idempotent: deleting
/// when no logo is stored still answers `204`.
#[utoipa::path(
    delete,
    operation_id = "delete_business_logo",
    path = "/api/v1/business-profile/logo",
    tag = "business_profile",
    responses(
        (status = 204, description = "Logo deleted (or none was stored)"),
        (status = 401, description = "Not authenticated", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can delete the business logo", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Another business profile update is in progress (lock wait timed out); retry", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
pub async fn delete_business_logo(
    user: AuthUser,
    State(state): State<AppState>,
) -> Result<StatusCode, AppError> {
    user.require_business_management()?;
    service::clear_logo(&state.pool, user.role()).await?;
    Ok(StatusCode::NO_CONTENT)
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
