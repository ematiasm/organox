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

/// Store-wide hour format for displayed timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AppTimeFormat {
    /// The UI locale's own convention, as CLDR resolves it.
    Auto,
    /// 12-hour clock with a meridiem marker.
    H12,
    /// 24-hour clock, `00:00` through `23:59`.
    H23,
}

impl AppTimeFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            AppTimeFormat::Auto => "auto",
            AppTimeFormat::H12 => "h12",
            AppTimeFormat::H23 => "h23",
        }
    }
}

impl FromStr for AppTimeFormat {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(AppTimeFormat::Auto),
            "h12" => Ok(AppTimeFormat::H12),
            "h23" => Ok(AppTimeFormat::H23),
            other => Err(format!(
                "invalid time format {other:?} (expected \"auto\", \"h12\" or \"h23\")"
            )),
        }
    }
}

/// Supplier fallback mode used when generating purchase orders for a product
/// without a preferred supplier (and with more than one active supplier).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrderSupplierFallback {
    /// Use the active supplier of the latest completed purchase.
    LastSupplier,
    /// Use the active supplier with the lowest current cost.
    LowestCost,
    /// Never guess; leave the line for the operator to assign.
    Manual,
}

impl OrderSupplierFallback {
    pub fn as_str(self) -> &'static str {
        match self {
            OrderSupplierFallback::LastSupplier => "last_supplier",
            OrderSupplierFallback::LowestCost => "lowest_cost",
            OrderSupplierFallback::Manual => "manual",
        }
    }
}

impl FromStr for OrderSupplierFallback {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "last_supplier" => Ok(OrderSupplierFallback::LastSupplier),
            "lowest_cost" => Ok(OrderSupplierFallback::LowestCost),
            "manual" => Ok(OrderSupplierFallback::Manual),
            other => Err(format!(
                "invalid order supplier fallback {other:?} (expected \"last_supplier\", \"lowest_cost\" or \"manual\")"
            )),
        }
    }
}

/// Persisted general store settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppSettings {
    pub timezone: String,
    pub locale: AppLocale,
    pub time_format: AppTimeFormat,
    /// Whether a sale may complete without enough stock; the stock balance
    /// may then go negative. Defaults to `false` (the historical behavior).
    pub allow_out_of_stock_sales: bool,
    /// Supplier fallback mode for purchase-order generation. Defaults to
    /// `last_supplier`.
    pub order_supplier_fallback: OrderSupplierFallback,
    pub updated_at: DateTime<Utc>,
}
