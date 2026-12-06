//! Domain types for general store settings.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Supported store UI locales.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AppLocale {
    En,
    Es,
}

impl AppLocale {
    pub fn as_str(self) -> &'static str {
        match self {
            AppLocale::En => "en",
            AppLocale::Es => "es",
        }
    }
}

impl fmt::Display for AppLocale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AppLocale {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "en" => Ok(AppLocale::En),
            "es" => Ok(AppLocale::Es),
            other => Err(format!(
                "invalid locale {other:?} (expected \"en\" or \"es\")"
            )),
        }
    }
}

/// Persisted general store settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppSettings {
    pub timezone: String,
    pub locale: AppLocale,
    pub updated_at: DateTime<Utc>,
}
