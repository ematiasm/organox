//! Purchase types.

use chrono::{DateTime, NaiveDate, Utc};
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
pub enum PurchaseStatus {
    Draft,
    Completed,
}

impl PurchaseStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            PurchaseStatus::Draft => "draft",
            PurchaseStatus::Completed => "completed",
        }
    }

    pub fn is_editable(self) -> bool {
        matches!(self, PurchaseStatus::Draft)
    }
}

impl fmt::Display for PurchaseStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PurchaseStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "draft" => Ok(PurchaseStatus::Draft),
            "completed" => Ok(PurchaseStatus::Completed),
            other => Err(format!(
                "unknown status: {other:?} (valid: draft, completed)"
            )),
        }
    }
}

/// Direction of a detected cost change between catalog cost and purchase unit cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CostChangeDirection {
    /// Product had no catalog cost before this purchase (`products.cost IS NULL`).
    Initial,
    /// Purchase unit cost is higher than the current catalog cost.
    Increase,
    /// Purchase unit cost is lower than the current catalog cost.
    Decrease,
}

/// Group synchronization metadata when a product with a cost change belongs to
/// a group with `share_cost` or `share_price` on and at least one sibling.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct PurchaseCostChangeGroupSync {
    pub group_id: Uuid,
    pub group_name: String,
    pub sibling_count: i64,
    /// Whether the group shares its cost.
    pub share_cost: bool,
    /// Whether the group shares its sale price.
    pub share_price: bool,
}

/// Detected difference between a completed purchase line's positive `unit_cost`
/// and the product's current catalog cost (`products.cost`).
#[derive(Debug, Clone)]
pub struct PurchaseCostChange {
    pub product_id: Uuid,
    pub product_name: String,
    pub product_sku: Option<String>,
    pub current_cost: Option<Decimal>,
    pub new_cost: Decimal,
    pub change_percent: Option<Decimal>,
    pub direction: CostChangeDirection,
    pub current_price: Option<Decimal>,
    pub suggested_price: Option<Decimal>,
    pub supplier_previous_cost: Option<Decimal>,
    pub group_sync: Option<PurchaseCostChangeGroupSync>,
}

/// One line item in a purchase.
#[derive(Debug, Clone)]
pub struct PurchaseItem {
    pub id: Uuid,
    pub product_id: Uuid,
    /// Product name: live while the purchase is a draft, the snapshot frozen
    /// at completion once closed.
    pub product_name: String,
    /// Product SKU: live while draft, the frozen snapshot once closed.
    pub product_sku: Option<String>,
    /// Product unit code: live while draft, the frozen snapshot once closed.
    pub unit_code: String,
    /// Current catalog unit cost (`products.cost`), or `None` if unset.
    pub catalog_cost: Option<Decimal>,
    pub quantity: Decimal,
    pub unit_cost: Decimal,
}

impl PurchaseItem {
    pub fn subtotal(&self) -> Decimal {
        crate::money::line_subtotal(self.quantity, self.unit_cost)
    }
}

/// One cash outflow leg when completing a purchase.
#[derive(Debug, Clone)]
pub struct PurchasePaymentInput {
    pub payment_method_id: Uuid,
    pub amount: Decimal,
}

#[derive(Debug, Clone)]
pub struct Purchase {
    pub id: Uuid,
    pub status: PurchaseStatus,
    /// Sequential human-readable document number assigned at completion;
    /// `None` while the purchase is still a draft.
    pub doc_number: Option<i64>,
    pub items: Vec<PurchaseItem>,
    /// Frozen total for completed purchases; `None` while draft.
    pub frozen_total: Option<Decimal>,
    pub supplier_id: Option<Uuid>,
    /// Live supplier name while draft; frozen snapshot once completed.
    pub supplier_name: Option<String>,
    /// Supplier tax ID as reported for THIS purchase: the live registry value
    /// while draft, the snapshot frozen at completion once closed.
    pub supplier_tax_id: Option<String>,
    /// Business/invoice date of the purchase (YYYY-MM-DD).
    pub purchase_date: NaiveDate,
    /// Optional payment due date (YYYY-MM-DD).
    pub due_date: Option<NaiveDate>,
    pub note: Option<String>,
    /// Reference to the document the supplier issued for this purchase.
    pub external_reference: Option<String>,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    /// Public operator attribution for the purchase: the user who completed it,
    /// or its creator while it is still a draft. `None` when that user row is gone.
    pub operator: Option<crate::auth::ActorRef>,
}

impl Purchase {
    /// Server-calculated total. Completed purchases return their frozen value;
    /// drafts sum each line's rounded subtotal.
    pub fn total(&self) -> Decimal {
        self.frozen_total
            .unwrap_or_else(|| self.items.iter().map(PurchaseItem::subtotal).sum())
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn item(qty: Decimal, cost: Decimal) -> PurchaseItem {
        PurchaseItem {
            id: Uuid::now_v7(),
            product_id: Uuid::now_v7(),
            product_name: "Flour".into(),
            product_sku: None,
            unit_code: "unit".into(),
            catalog_cost: None,
            quantity: qty,
            unit_cost: cost,
        }
    }

    #[test]
    fn total_sums_subtotals_precisely() {
        let purchase = Purchase {
            id: Uuid::now_v7(),
            status: PurchaseStatus::Draft,
            doc_number: None,
            items: vec![item(dec!(2.5), dec!(120.10)), item(dec!(3), dec!(50.00))],
            frozen_total: None,
            supplier_id: None,
            supplier_name: None,
            supplier_tax_id: None,
            purchase_date: NaiveDate::from_ymd_opt(2026, 5, 12).unwrap(),
            due_date: None,
            note: None,
            external_reference: None,
            created_by: Uuid::now_v7(),
            created_at: Utc::now(),
            completed_at: None,
            operator: None,
        };
        assert_eq!(purchase.total(), dec!(450.25));
    }

    #[test]
    fn only_drafts_are_editable() {
        assert!(PurchaseStatus::Draft.is_editable());
        assert!(!PurchaseStatus::Completed.is_editable());
    }

    #[test]
    fn status_parses_expected_spellings() {
        assert_eq!(
            PurchaseStatus::from_str("draft").unwrap(),
            PurchaseStatus::Draft
        );
        assert_eq!(
            PurchaseStatus::from_str("COMPLETED").unwrap(),
            PurchaseStatus::Completed
        );
        assert!(PurchaseStatus::from_str("cancelled").is_err());
    }
}
