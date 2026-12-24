//! Use cases and validation for general store settings.

use std::str::FromStr;

use sqlx::{PgExecutor, PgPool};

use crate::auth::model::Role;
use crate::settings::model::{AppLocale, AppSettings, AppTimeFormat, OrderSupplierFallback};
use crate::settings::repository;

/// Maximum accepted length for an IANA timezone name (longest tzdata name is ~32 chars).
pub const MAX_TIMEZONE_LEN: usize = 64;

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("invalid timezone: {0}")]
    InvalidTimezone(String),

    #[error("invalid locale: {0}")]
    InvalidLocale(String),

    #[error("invalid time format: {0}")]
    InvalidTimeFormat(String),

    #[error("invalid order supplier fallback: {0}")]
    InvalidOrderSupplierFallback(String),

    #[error("the user does not have permission for this operation")]
    Forbidden,

    #[error("internal settings error")]
    Internal(#[from] sqlx::Error),
}

/// Parse and validate a locale string (`"en"` or `"es"`).
pub fn parse_locale(raw: &str) -> Result<AppLocale, SettingsError> {
    AppLocale::from_str(raw).map_err(SettingsError::InvalidLocale)
}

/// Parse and validate an hour format (`"auto"`, `"h12"` or `"h23"`).
pub fn parse_time_format(raw: &str) -> Result<AppTimeFormat, SettingsError> {
    AppTimeFormat::from_str(raw).map_err(SettingsError::InvalidTimeFormat)
}

/// Parse and validate a purchase-order supplier fallback mode
/// (`"last_supplier"`, `"lowest_cost"` or `"manual"`).
pub fn parse_order_supplier_fallback(raw: &str) -> Result<OrderSupplierFallback, SettingsError> {
    OrderSupplierFallback::from_str(raw).map_err(SettingsError::InvalidOrderSupplierFallback)
}

/// Trim and validate an IANA timezone name against Postgres `pg_timezone_names`.
pub async fn validate_timezone<'e, E: PgExecutor<'e>>(
    executor: E,
    raw: &str,
) -> Result<String, SettingsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_TIMEZONE_LEN {
        return Err(SettingsError::InvalidTimezone(
            "must be a valid IANA timezone name (for example America/Argentina/Buenos_Aires or UTC)"
                .to_string(),
        ));
    }

    if !repository::is_valid_timezone(executor, trimmed).await? {
        return Err(SettingsError::InvalidTimezone(format!(
            "unrecognized IANA timezone {trimmed:?}"
        )));
    }

    Ok(trimmed.to_string())
}

/// Fetch the current general store settings.
pub async fn get_settings(pool: &PgPool) -> Result<AppSettings, SettingsError> {
    Ok(repository::get(pool).await?)
}

/// Update general store settings (`owner`-only).
///
/// An empty patch (every field omitted) is a safe no-op returning the current
/// settings without bumping `updated_at`.
pub async fn update_settings(
    pool: &PgPool,
    actor_role: Role,
    timezone: Option<&str>,
    locale: Option<&str>,
    time_format: Option<&str>,
    allow_out_of_stock_sales: Option<bool>,
    order_supplier_fallback: Option<&str>,
) -> Result<AppSettings, SettingsError> {
    if !actor_role.can_manage_settings() {
        return Err(SettingsError::Forbidden);
    }

    let validated_locale = match locale {
        Some(raw) => Some(parse_locale(raw)?),
        None => None,
    };
    let validated_timezone = match timezone {
        Some(raw) => Some(validate_timezone(pool, raw).await?),
        None => None,
    };
    let validated_time_format = match time_format {
        Some(raw) => Some(parse_time_format(raw)?),
        None => None,
    };
    let validated_order_supplier_fallback = match order_supplier_fallback {
        Some(raw) => Some(parse_order_supplier_fallback(raw)?),
        None => None,
    };

    if validated_timezone.is_none()
        && validated_locale.is_none()
        && validated_time_format.is_none()
        && allow_out_of_stock_sales.is_none()
        && validated_order_supplier_fallback.is_none()
    {
        return Ok(repository::get(pool).await?);
    }

    let mut tx = pool.begin().await?;
    let updated = repository::update_with_order_supplier_fallback(
        &mut *tx,
        validated_timezone.as_deref(),
        validated_locale,
        validated_time_format,
        allow_out_of_stock_sales,
        validated_order_supplier_fallback,
    )
    .await?;
    tx.commit().await?;

    Ok(updated)
}
