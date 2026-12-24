//! Purchase-order (Pedido) domain types.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, utoipa::ToSchema,
)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum PurchaseOrderStatus {
    Draft,
    Confirmed,
    Converted,
    Cancelled,
}

impl PurchaseOrderStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            PurchaseOrderStatus::Draft => "draft",
            PurchaseOrderStatus::Confirmed => "confirmed",
            PurchaseOrderStatus::Converted => "converted",
            PurchaseOrderStatus::Cancelled => "cancelled",
        }
    }
}

impl fmt::Display for PurchaseOrderStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PurchaseOrderStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "draft" => Ok(PurchaseOrderStatus::Draft),
            "confirmed" => Ok(PurchaseOrderStatus::Confirmed),
            "converted" => Ok(PurchaseOrderStatus::Converted),
            "cancelled" => Ok(PurchaseOrderStatus::Cancelled),
            other => Err(format!(
                "unknown status: {other:?} (valid: draft, confirmed, converted, cancelled)"
            )),
        }
    }
}

/// Why the generation preview picked (or could not pick) a supplier for a
/// product. Fallback choices are computed on every generation and never
/// persisted as a preferred supplier.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, utoipa::ToSchema,
)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum SupplierResolutionReason {
    Preferred,
    OnlyActiveSupplier,
    LastSupplier,
    LowestCost,
    Manual,
    NoActiveSupplier,
    Tie,
}

impl SupplierResolutionReason {
    pub fn as_str(self) -> &'static str {
        match self {
            SupplierResolutionReason::Preferred => "preferred",
            SupplierResolutionReason::OnlyActiveSupplier => "only_active_supplier",
            SupplierResolutionReason::LastSupplier => "last_supplier",
            SupplierResolutionReason::LowestCost => "lowest_cost",
            SupplierResolutionReason::Manual => "manual",
            SupplierResolutionReason::NoActiveSupplier => "no_active_supplier",
            SupplierResolutionReason::Tie => "tie",
        }
    }
}

impl fmt::Display for SupplierResolutionReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One line of a purchase order.
#[derive(Debug, Clone)]
pub struct PurchaseOrderItem {
    pub id: Uuid,
    pub product_id: Uuid,
    pub product_name: String,
    pub product_sku: Option<String>,
    pub unit_code: String,
    pub quantity: Decimal,
    pub unit_cost: Decimal,
}

impl PurchaseOrderItem {
    pub fn subtotal(&self) -> Decimal {
        crate::money::line_subtotal(self.quantity, self.unit_cost)
    }
}

/// A purchase-order header with its lines.
#[derive(Debug, Clone)]
pub struct PurchaseOrder {
    pub id: Uuid,
    pub status: PurchaseOrderStatus,
    pub doc_number: Option<i64>,
    pub supplier_id: Uuid,
    pub supplier_name: Option<String>,
    pub supplier_tax_id: Option<String>,
    pub total: Decimal,
    pub note: Option<String>,
    pub items: Vec<PurchaseOrderItem>,
    pub created_by: Uuid,
    pub confirmed_by: Option<Uuid>,
    pub cancelled_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub confirmed_at: Option<DateTime<Utc>>,
    pub cancelled_at: Option<DateTime<Utc>>,
    pub converted_at: Option<DateTime<Utc>>,
    /// Linked purchase, when the order has been converted (T6).
    pub purchase_id: Option<Uuid>,
}

impl PurchaseOrder {
    pub fn item_count(&self) -> usize {
        self.items.len()
    }
}

/// Eligible product state used by the generation preview.
#[derive(Debug, Clone)]
pub struct GenerationCandidate {
    pub id: Uuid,
    pub name: String,
    pub sku: Option<String>,
    pub cost: Option<Decimal>,
    pub min_stock: Decimal,
    pub max_stock: Decimal,
    pub unit_code: String,
    pub unit_allows_fractional: bool,
}

/// Active supplier relation of a product with its recorded current cost.
#[derive(Debug, Clone)]
pub struct ActiveSupplierCost {
    pub supplier_id: Uuid,
    pub supplier_name: String,
    pub current_cost: Decimal,
    pub is_preferred: bool,
}

/// One resolved/unresolved line of the generation preview.
#[derive(Debug, Clone)]
pub struct GenerationPreviewLine {
    pub product_id: Uuid,
    pub product_name: String,
    pub product_sku: Option<String>,
    pub unit_code: String,
    pub unit_allows_fractional: bool,
    pub current_stock: Decimal,
    pub min_stock: Decimal,
    pub max_stock: Decimal,
    pub pending_quantity: Decimal,
    pub suggested_quantity: Decimal,
    pub supplier_id: Option<Uuid>,
    pub supplier_name: Option<String>,
    pub resolution_reason: SupplierResolutionReason,
    pub estimated_unit_cost: Option<Decimal>,
}
