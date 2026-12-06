//! Database queries for the singleton `app_settings` table.

use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::PgExecutor;

use crate::settings::model::{AppLocale, AppSettings};

struct SettingsRow {
    timezone: String,
    locale: String,
    updated_at: DateTime<Utc>,
}

impl TryFrom<SettingsRow> for AppSettings {
    type Error = sqlx::Error;

    fn try_from(row: SettingsRow) -> Result<Self, Self::Error> {
        let locale = AppLocale::from_str(&row.locale).map_err(|msg| {
            sqlx::Error::Decode(Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                msg,
            )))
        })?;
        Ok(AppSettings {
            timezone: row.timezone,
            locale,
            updated_at: row.updated_at,
        })
    }
}

/// Read the singleton store settings row.
pub async fn get<'e, E: PgExecutor<'e>>(executor: E) -> Result<AppSettings, sqlx::Error> {
    let row = sqlx::query_as!(
        SettingsRow,
        r#"
        SELECT timezone, locale, updated_at
        FROM app_settings
        WHERE id = true
        "#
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
) -> Result<AppSettings, sqlx::Error> {
    let locale_str = locale.map(AppLocale::as_str);
    let row = sqlx::query_as!(
        SettingsRow,
        r#"
        UPDATE app_settings
        SET timezone = COALESCE($1, timezone),
            locale = COALESCE($2, locale)
        WHERE id = true
        RETURNING timezone, locale, updated_at
        "#,
        timezone,
        locale_str
    )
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
