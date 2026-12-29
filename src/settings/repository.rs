//! Database queries for the singleton `app_settings` table.

use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::PgExecutor;

use crate::settings::model::{
    AppLocale, AppSettings, AppTimeFormat, OrderSupplierFallback, UnpaidSalePriceUpdateDirection,
    UnpaidSalePriceUpdateTiming,
};

#[derive(sqlx::FromRow)]
struct SettingsRow {
    timezone: String,
    locale: String,
    time_format: String,
    allow_out_of_stock_sales: bool,
    order_supplier_fallback: String,
    unpaid_sale_price_update_enabled: bool,
    unpaid_sale_price_update_timing: String,
    unpaid_sale_price_update_direction: String,
    unpaid_sale_price_update_allow_waive: bool,
    updated_at: DateTime<Utc>,
}

fn decode_error(msg: String) -> sqlx::Error {
    sqlx::Error::Decode(Box::new(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        msg,
    )))
}

impl TryFrom<SettingsRow> for AppSettings {
    type Error = sqlx::Error;

    fn try_from(row: SettingsRow) -> Result<Self, Self::Error> {
        let locale = AppLocale::from_str(&row.locale).map_err(decode_error)?;
        let time_format = AppTimeFormat::from_str(&row.time_format).map_err(decode_error)?;
        let order_supplier_fallback =
            OrderSupplierFallback::from_str(&row.order_supplier_fallback).map_err(decode_error)?;
        let unpaid_sale_price_update_timing =
            UnpaidSalePriceUpdateTiming::from_str(&row.unpaid_sale_price_update_timing)
                .map_err(decode_error)?;
        let unpaid_sale_price_update_direction =
            UnpaidSalePriceUpdateDirection::from_str(&row.unpaid_sale_price_update_direction)
                .map_err(decode_error)?;
        Ok(AppSettings {
            timezone: row.timezone,
            locale,
            time_format,
            allow_out_of_stock_sales: row.allow_out_of_stock_sales,
            order_supplier_fallback,
            unpaid_sale_price_update_enabled: row.unpaid_sale_price_update_enabled,
            unpaid_sale_price_update_timing,
            unpaid_sale_price_update_direction,
            unpaid_sale_price_update_allow_waive: row.unpaid_sale_price_update_allow_waive,
            updated_at: row.updated_at,
        })
    }
}

/// Read the singleton store settings row.
pub async fn get<'e, E: PgExecutor<'e>>(executor: E) -> Result<AppSettings, sqlx::Error> {
    let row = sqlx::query_as::<_, SettingsRow>(
        r#"
        SELECT timezone, locale, time_format, allow_out_of_stock_sales,
               order_supplier_fallback, unpaid_sale_price_update_enabled,
               unpaid_sale_price_update_timing, unpaid_sale_price_update_direction,
               unpaid_sale_price_update_allow_waive, updated_at
        FROM app_settings
        WHERE id = true
        "#,
    )
    .fetch_one(executor)
    .await?;

    row.try_into()
}

/// Check whether `timezone` is a valid IANA timezone name recognized by Postgres.
pub async fn is_valid_timezone<'e, E: PgExecutor<'e>>(
    executor: E,
    timezone: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"
        SELECT EXISTS (
            SELECT 1 FROM pg_timezone_names WHERE name = $1
        ) AS "exists!"
        "#,
        timezone
    )
    .fetch_one(executor)
    .await
}

/// Update the singleton store settings row. Omitted fields keep their current values.
pub async fn update<'e, E: PgExecutor<'e>>(
    executor: E,
    timezone: Option<&str>,
    locale: Option<AppLocale>,
    time_format: Option<AppTimeFormat>,
    allow_out_of_stock_sales: Option<bool>,
) -> Result<AppSettings, sqlx::Error> {
    update_with_order_supplier_fallback(
        executor,
        timezone,
        locale,
        time_format,
        allow_out_of_stock_sales,
        None,
    )
    .await
}

/// Update the singleton store settings row including the purchase-order
/// supplier fallback. Omitted fields keep their current values.
pub async fn update_with_order_supplier_fallback<'e, E: PgExecutor<'e>>(
    executor: E,
    timezone: Option<&str>,
    locale: Option<AppLocale>,
    time_format: Option<AppTimeFormat>,
    allow_out_of_stock_sales: Option<bool>,
    order_supplier_fallback: Option<OrderSupplierFallback>,
) -> Result<AppSettings, sqlx::Error> {
    update_all(
        executor,
        timezone,
        locale,
        time_format,
        allow_out_of_stock_sales,
        order_supplier_fallback,
        None,
        None,
        None,
        None,
    )
    .await
}

/// Update the singleton store settings row, including the unpaid-sale
/// price-update configuration. Omitted fields keep their current values.
#[allow(clippy::too_many_arguments)]
pub async fn update_with_unpaid_sale_price_updates<'e, E: PgExecutor<'e>>(
    executor: E,
    timezone: Option<&str>,
    locale: Option<AppLocale>,
    time_format: Option<AppTimeFormat>,
    allow_out_of_stock_sales: Option<bool>,
    order_supplier_fallback: Option<OrderSupplierFallback>,
    unpaid_sale_price_update_enabled: Option<bool>,
    unpaid_sale_price_update_timing: Option<UnpaidSalePriceUpdateTiming>,
    unpaid_sale_price_update_direction: Option<UnpaidSalePriceUpdateDirection>,
    unpaid_sale_price_update_allow_waive: Option<bool>,
) -> Result<AppSettings, sqlx::Error> {
    update_all(
        executor,
        timezone,
        locale,
        time_format,
        allow_out_of_stock_sales,
        order_supplier_fallback,
        unpaid_sale_price_update_enabled,
        unpaid_sale_price_update_timing,
        unpaid_sale_price_update_direction,
        unpaid_sale_price_update_allow_waive,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn update_all<'e, E: PgExecutor<'e>>(
    executor: E,
    timezone: Option<&str>,
    locale: Option<AppLocale>,
    time_format: Option<AppTimeFormat>,
    allow_out_of_stock_sales: Option<bool>,
    order_supplier_fallback: Option<OrderSupplierFallback>,
    unpaid_sale_price_update_enabled: Option<bool>,
    unpaid_sale_price_update_timing: Option<UnpaidSalePriceUpdateTiming>,
    unpaid_sale_price_update_direction: Option<UnpaidSalePriceUpdateDirection>,
    unpaid_sale_price_update_allow_waive: Option<bool>,
) -> Result<AppSettings, sqlx::Error> {
    let locale_str = locale.map(AppLocale::as_str);
    let time_format_str = time_format.map(AppTimeFormat::as_str);
    let order_supplier_fallback_str = order_supplier_fallback.map(OrderSupplierFallback::as_str);
    let timing_str = unpaid_sale_price_update_timing.map(UnpaidSalePriceUpdateTiming::as_str);
    let direction_str =
        unpaid_sale_price_update_direction.map(UnpaidSalePriceUpdateDirection::as_str);
    let row = sqlx::query_as::<_, SettingsRow>(
        r#"
        UPDATE app_settings
        SET timezone = COALESCE($1, timezone),
            locale = COALESCE($2, locale),
            time_format = COALESCE($3, time_format),
            allow_out_of_stock_sales = COALESCE($4, allow_out_of_stock_sales),
            order_supplier_fallback = COALESCE($5, order_supplier_fallback),
            unpaid_sale_price_update_enabled = COALESCE($6, unpaid_sale_price_update_enabled),
            unpaid_sale_price_update_timing = COALESCE($7, unpaid_sale_price_update_timing),
            unpaid_sale_price_update_direction = COALESCE($8, unpaid_sale_price_update_direction),
            unpaid_sale_price_update_allow_waive = COALESCE($9, unpaid_sale_price_update_allow_waive)
        WHERE id = true
        RETURNING timezone, locale, time_format, allow_out_of_stock_sales,
                  order_supplier_fallback, unpaid_sale_price_update_enabled,
                  unpaid_sale_price_update_timing, unpaid_sale_price_update_direction,
                  unpaid_sale_price_update_allow_waive, updated_at
        "#,
    )
    .bind(timezone)
    .bind(locale_str)
    .bind(time_format_str)
    .bind(allow_out_of_stock_sales)
    .bind(order_supplier_fallback_str)
    .bind(unpaid_sale_price_update_enabled)
    .bind(timing_str)
    .bind(direction_str)
    .bind(unpaid_sale_price_update_allow_waive)
    .fetch_one(executor)
    .await?;

    row.try_into()
}

/// Current calendar date (`YYYY-MM-DD`) in the configured business timezone.
pub async fn business_today<'e, E: PgExecutor<'e>>(executor: E) -> Result<NaiveDate, sqlx::Error> {
    sqlx::query_scalar!(
        r#"
        SELECT (NOW() AT TIME ZONE (
            SELECT timezone FROM app_settings WHERE id = true
        ))::date AS "today!"
        "#
    )
    .fetch_one(executor)
    .await
}
