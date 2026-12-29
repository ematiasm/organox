//! HTTP handlers for general store settings (`/api/v1/settings`).

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::AppState;
use crate::auth::extract::AuthUser;
use crate::error::AppError;
use crate::extract::AppJson;
use crate::settings::model::{
    AppLocale, AppSettings, AppTimeFormat, OrderSupplierFallback, UnpaidSalePriceUpdateDirection,
    UnpaidSalePriceUpdateTiming,
};
use crate::settings::service::{self, SettingsError};

pub fn router() -> Router<AppState> {
    Router::new().route("/settings", get(get_settings).patch(update_settings))
}

// --- DTOs ---------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct SettingsResponse {
    /// IANA timezone name used for business calendar dates (for example
    /// `America/Argentina/Buenos_Aires` or `UTC`).
    #[schema(example = "America/Argentina/Buenos_Aires")]
    pub timezone: String,
    /// Default store UI locale (`en` or `es`).
    pub locale: AppLocale,
    /// Store-wide hour format for displayed timestamps: `auto` (the locale's own
    /// convention), `h12` (AM/PM) or `h23` (24-hour). Presentation only; wire
    /// timestamps stay ISO 8601.
    pub time_format: AppTimeFormat,
    /// Whether a sale may complete without enough stock. When enabled, the
    /// stock ledger still records the sale and the product balance may go
    /// negative. Defaults to `false`.
    pub allow_out_of_stock_sales: bool,
    /// Supplier fallback mode for purchase-order generation: `last_supplier`
    /// (default), `lowest_cost` or `manual`.
    pub order_supplier_fallback: OrderSupplierFallback,
    /// Whether unpaid customer sale prices are updated automatically. Defaults
    /// to `false`.
    pub unpaid_sale_price_update_enabled: bool,
    /// When unpaid-sale price updates may be applied: `immediately` (default)
    /// or `after_due_date`.
    pub unpaid_sale_price_update_timing: UnpaidSalePriceUpdateTiming,
    /// Whether updates may decrease prices as well as increase them: `up_only`
    /// (default) or `both`.
    pub unpaid_sale_price_update_direction: UnpaidSalePriceUpdateDirection,
    /// Whether an owner may waive pending price updates while collecting a
    /// receipt. Defaults to `true`.
    pub unpaid_sale_price_update_allow_waive: bool,
    pub updated_at: DateTime<Utc>,
}

impl From<AppSettings> for SettingsResponse {
    fn from(settings: AppSettings) -> Self {
        Self {
            timezone: settings.timezone,
            locale: settings.locale,
            time_format: settings.time_format,
            allow_out_of_stock_sales: settings.allow_out_of_stock_sales,
            order_supplier_fallback: settings.order_supplier_fallback,
            unpaid_sale_price_update_enabled: settings.unpaid_sale_price_update_enabled,
            unpaid_sale_price_update_timing: settings.unpaid_sale_price_update_timing,
            unpaid_sale_price_update_direction: settings.unpaid_sale_price_update_direction,
            unpaid_sale_price_update_allow_waive: settings.unpaid_sale_price_update_allow_waive,
            updated_at: settings.updated_at,
        }
    }
}

/// Partial update for general store settings (`owner`-only).
#[derive(Deserialize, ToSchema)]
pub struct UpdateSettingsRequest {
    /// IANA timezone name recognized by PostgreSQL (`pg_timezone_names`).
    #[schema(example = "America/Argentina/Buenos_Aires")]
    pub timezone: Option<String>,
    /// Default store UI locale (`en` or `es`).
    #[schema(value_type = Option<AppLocale>, example = "es")]
    pub locale: Option<String>,
    /// Store-wide hour format (`auto`, `h12` or `h23`). Omitted keeps the current value.
    #[schema(value_type = Option<AppTimeFormat>, example = "h23")]
    pub time_format: Option<String>,
    /// Whether a sale may complete without enough stock (`false` rejects it
    /// with 409). Omitted keeps the current value.
    #[schema(example = false)]
    pub allow_out_of_stock_sales: Option<bool>,
    /// Purchase-order supplier fallback (`last_supplier`, `lowest_cost` or
    /// `manual`). Omitted keeps the current value.
    #[schema(value_type = Option<OrderSupplierFallback>, example = "last_supplier")]
    pub order_supplier_fallback: Option<String>,
    /// Whether unpaid customer sale prices are updated automatically. Omitted
    /// keeps the current value.
    #[schema(example = false)]
    pub unpaid_sale_price_update_enabled: Option<bool>,
    /// When unpaid-sale price updates may be applied (`immediately` or
    /// `after_due_date`). Omitted keeps the current value.
    #[schema(value_type = Option<UnpaidSalePriceUpdateTiming>, example = "immediately")]
    pub unpaid_sale_price_update_timing: Option<String>,
    /// Whether updates may decrease prices as well as increase them (`up_only`
    /// or `both`). Omitted keeps the current value.
    #[schema(value_type = Option<UnpaidSalePriceUpdateDirection>, example = "up_only")]
    pub unpaid_sale_price_update_direction: Option<String>,
    /// Whether an owner may waive pending price updates while collecting a
    /// receipt. Omitted keeps the current value.
    #[schema(example = true)]
    pub unpaid_sale_price_update_allow_waive: Option<bool>,
}

// --- Handlers -----------------------------------------------------------

/// Read general store settings (business timezone, default locale, hour
/// format, the out-of-stock sales policy, the purchase-order supplier fallback
/// and the unpaid-sale price-update configuration).
///
/// Available to any authenticated user so the client can format timestamps and
/// compute the store's local calendar day.
#[utoipa::path(
    get,
    operation_id = "get_settings",
    path = "/api/v1/settings",
    tag = "settings",
    responses(
        (status = 200, description = "Current general store settings", body = SettingsResponse),
        (status = 401, description = "Not authenticated", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
pub async fn get_settings(
    _user: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<SettingsResponse>, AppError> {
    let settings = service::get_settings(&state.pool).await?;
    Ok(Json(settings.into()))
}

/// Update general store settings (`owner`-only).
#[utoipa::path(
    patch,
    operation_id = "update_settings",
    path = "/api/v1/settings",
    tag = "settings",
    request_body = UpdateSettingsRequest,
    responses(
        (status = 200, description = "Updated general store settings", body = SettingsResponse),
        (status = 401, description = "Not authenticated", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can update general store settings", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid timezone, locale, hour format, order supplier fallback or unpaid sale price update setting", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
pub async fn update_settings(
    user: AuthUser,
    State(state): State<AppState>,
    AppJson(body): AppJson<UpdateSettingsRequest>,
) -> Result<Json<SettingsResponse>, AppError> {
    user.require_settings_management()?;
    let updated = service::update_settings(
        &state.pool,
        user.role(),
        body.timezone.as_deref(),
        body.locale.as_deref(),
        body.time_format.as_deref(),
        body.allow_out_of_stock_sales,
        body.order_supplier_fallback.as_deref(),
        body.unpaid_sale_price_update_enabled,
        body.unpaid_sale_price_update_timing.as_deref(),
        body.unpaid_sale_price_update_direction.as_deref(),
        body.unpaid_sale_price_update_allow_waive,
    )
    .await?;
    Ok(Json(updated.into()))
}

// --- Error mapping ------------------------------------------------------

impl From<SettingsError> for AppError {
    fn from(err: SettingsError) -> Self {
        match err {
            SettingsError::InvalidTimezone(msg)
            | SettingsError::InvalidLocale(msg)
            | SettingsError::InvalidTimeFormat(msg)
            | SettingsError::InvalidOrderSupplierFallback(msg)
            | SettingsError::InvalidUnpaidSalePriceUpdateTiming(msg)
            | SettingsError::InvalidUnpaidSalePriceUpdateDirection(msg) => {
                AppError::Validation(msg)
            }
            SettingsError::Forbidden => AppError::Forbidden,
            SettingsError::Internal(db_err) => {
                tracing::error!(error = %db_err, "settings database error");
                AppError::Internal(db_err.to_string())
            }
        }
    }
}
