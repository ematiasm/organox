//! Sales domain.
//!
//! A sale is a **persisted draft** until checkout. The cart lives in the
//! database, not the browser, so it survives a refresh, network outage, and a
//! cashier leaving to fetch the product.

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
pub enum SaleStatus {
    Draft,
    Completed,
}

impl SaleStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            SaleStatus::Draft => "draft",
            SaleStatus::Completed => "completed",
        }
    }

    /// Only a draft is editable. A completed sale is a fact, and a fact is not
    /// edited or deleted: a credit note is issued (`credit_notes`).
    pub fn is_editable(self) -> bool {
        matches!(self, SaleStatus::Draft)
    }
}

impl fmt::Display for SaleStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SaleStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "draft" | "borrador" => Ok(SaleStatus::Draft),
            "completed" | "completada" => Ok(SaleStatus::Completed),
            other => Err(format!(
                "unknown status: {other:?} (valid: draft, completed)"
            )),
        }
    }
}

/// Item in a sale. The price comes from the product when added and is frozen:
/// if the product price changes during checkout, the total does not jump.
#[derive(Debug, Clone)]
pub struct SaleItem {
    pub id: Uuid,
    pub product_id: Uuid,
    /// Product name: live while the sale is a draft, the snapshot frozen at
    /// completion once closed.
    pub product_name: String,
    /// Product SKU: live while draft, the frozen snapshot once closed.
    pub product_sku: Option<String>,
    /// Product unit code: live while draft, the frozen snapshot once closed.
    pub unit_code: String,
    /// The product's unit of measure at read time, joined from
    /// `product_units`: POS reloads an open draft from `GET /sales/{id}`
    /// and applies the whole-quantity rule from this summary (S4). On a
    /// closed sale `code` carries the frozen `unit_code`.
    pub unit: crate::catalog::model::ProductUnitSummary,
    pub quantity: Decimal,
    pub unit_price: Decimal,
}

impl SaleItem {
    /// Line subtotal rounded half-away-from-zero to cents, matching Postgres
    /// `ROUND(quantity * unit_price, 2)`.
    pub fn subtotal(&self) -> Decimal {
        crate::money::line_subtotal(self.quantity, self.unit_price)
    }
}

/// One way a sale was paid.
///
/// A list, not a single method: half cash and half card is an ordinary way to
/// pay, and discovering that after the schema is live means a migration.
#[derive(Debug, Clone)]
pub struct SalePaymentInput {
    pub payment_method_id: Uuid,
    /// Positive. The sum of every input must equal the server-computed total.
    pub amount: Decimal,
    /// Optional external payment reference (transfer ID, card batch, check number).
    pub reference_number: Option<String>,
    /// Optional tender-level note.
    pub note: Option<String>,
}

/// One tender recorded for a completed sale: how much was paid, with which
/// method and into which wallet, ordered by `payment_tenders.line_no`.
#[derive(Debug, Clone)]
pub struct SalePayment {
    pub payment_method_id: Uuid,
    pub payment_method_name: String,
    pub wallet_id: Uuid,
    pub wallet_name: String,
    pub amount: Decimal,
    pub reference_number: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Sale {
    pub id: Uuid,
    pub status: SaleStatus,
    /// Sequential human-readable document number assigned at completion;
    /// `None` while the sale is still a draft.
    pub doc_number: Option<i64>,
    pub items: Vec<SaleItem>,
    /// Frozen total persisted when the sale was completed; `None` while draft.
    pub frozen_total: Option<Decimal>,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    /// The customer the sale is charged to, when it has one. Optional by
    /// design: a walk-in buyer is still a sale.
    pub customer_id: Option<Uuid>,
    /// Customer name as reported for THIS sale: the live registry name while
    /// the sale is a draft, the snapshot frozen at completion once closed.
    pub customer_name: Option<String>,
    /// Customer tax ID as reported for THIS sale: the live registry value
    /// while draft, the snapshot frozen at completion once closed. `None` for
    /// anonymous sales and customers without a tax ID.
    pub customer_tax_id: Option<String>,
    /// Optional payment due date (`YYYY-MM-DD`).
    pub due_date: Option<NaiveDate>,
    /// Public operator attribution: the user who completed the sale, or its
    /// creator while still a draft. `None` only when that user row is gone.
    pub operator: Option<crate::auth::ActorRef>,
    /// Tenders collected at checkout, ordered by `payment_tenders.line_no`.
    /// Empty for drafts, zero-total sales, or 100% on-account sales.
    pub payments: Vec<SalePayment>,
    /// Operational payment header ID created at completion when tenders were
    /// collected; `None` for drafts, zero-total sales, or 100% on-account sales.
    pub payment_id: Option<Uuid>,
    /// Sequential operational payment document number assigned at completion;
    /// `None` when no operational payment was recorded.
    pub payment_doc_number: Option<i64>,
}

impl Sale {
    /// Server-calculated total. Completed sales return their frozen `sales.total`;
    /// drafts sum each line's rounded subtotal.
    pub fn total(&self) -> Decimal {
        self.frozen_total
            .unwrap_or_else(|| self.items.iter().map(SaleItem::subtotal).sum())
    }

    /// Part of a completed sale's total charged to the customer's account
    /// instead of collected at the till: `total == Σ payments + on_account`.
    /// A draft has no payments and no account charge yet.
    pub fn on_account(&self) -> Decimal {
        if self.status != SaleStatus::Completed {
            return Decimal::ZERO;
        }
        self.total() - self.payments.iter().map(|p| p.amount).sum::<Decimal>()
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn item(qty: Decimal, price: Decimal) -> SaleItem {
        SaleItem {
            id: Uuid::now_v7(),
            product_id: Uuid::now_v7(),
            product_name: "x".into(),
            product_sku: None,
            unit_code: "unit".into(),
            unit: crate::catalog::model::ProductUnitSummary {
                id: Uuid::now_v7(),
                code: "unit".into(),
                name: "unit".into(),
                allows_fractional: false,
            },
            quantity: qty,
            unit_price: price,
        }
    }

    #[test]
    fn total_sums_subtotals_without_float_error() {
        let sale = Sale {
            id: Uuid::now_v7(),
            status: SaleStatus::Draft,
            doc_number: None,
            items: vec![
                item(dec!(2), dec!(2800.00)),
                item(dec!(1.5), dec!(1200.33)),
                item(dec!(3), dec!(0.10)),
            ],
            frozen_total: None,
            created_by: Uuid::now_v7(),
            created_at: Utc::now(),
            completed_at: None,
            customer_id: None,
            customer_name: None,
            customer_tax_id: None,
            due_date: None,
            operator: None,
            payments: vec![],
            payment_id: None,
            payment_doc_number: None,
        };

        // 5600.00 + ROUND(1800.495, 2) [= 1800.50] + 0.30 = 7400.80
        assert_eq!(sale.total(), dec!(7400.80));
    }

    #[test]
    fn completed_sale_prefers_frozen_total() {
        let sale = Sale {
            id: Uuid::now_v7(),
            status: SaleStatus::Completed,
            doc_number: Some(1),
            items: vec![item(dec!(0.500), dec!(1.01)), item(dec!(0.500), dec!(1.01))],
            frozen_total: Some(dec!(1.01)),
            created_by: Uuid::now_v7(),
            created_at: Utc::now(),
            completed_at: Some(Utc::now()),
            customer_id: None,
            customer_name: None,
            customer_tax_id: None,
            due_date: None,
            operator: None,
            payments: vec![],
            payment_id: None,
            payment_doc_number: None,
        };
        assert_eq!(sale.total(), dec!(1.01));
    }

    #[test]
    fn empty_sale_totals_zero() {
        let sale = Sale {
            id: Uuid::now_v7(),
            status: SaleStatus::Draft,
            doc_number: None,
            items: vec![],
            frozen_total: None,
            created_by: Uuid::now_v7(),
            created_at: Utc::now(),
            completed_at: None,
            customer_id: None,
            customer_name: None,
            customer_tax_id: None,
            due_date: None,
            operator: None,
            payments: vec![],
            payment_id: None,
            payment_doc_number: None,
        };
        assert_eq!(sale.total(), Decimal::ZERO);
        assert_eq!(sale.item_count(), 0);
    }

    #[test]
    fn on_account_is_the_part_the_tenders_did_not_cover() {
        let item = item(dec!(1), dec!(100));
        let payment = |amount: Decimal| SalePayment {
            payment_method_id: Uuid::now_v7(),
            payment_method_name: "Cash".into(),
            wallet_id: Uuid::now_v7(),
            wallet_name: "Caja".into(),
            amount,
            reference_number: None,
            note: None,
        };

        let mut sale = Sale {
            id: Uuid::now_v7(),
            status: SaleStatus::Completed,
            doc_number: Some(1),
            items: vec![item.clone()],
            frozen_total: Some(dec!(100)),
            created_by: Uuid::now_v7(),
            created_at: Utc::now(),
            completed_at: Some(Utc::now()),
            customer_id: Some(Uuid::now_v7()),
            customer_name: Some("Ana".into()),
            customer_tax_id: Some("TAX-1".into()),
            due_date: None,
            operator: None,
            payments: vec![payment(dec!(40))],
            payment_id: Some(Uuid::now_v7()),
            payment_doc_number: Some(1),
        };
        assert_eq!(sale.on_account(), dec!(60));

        sale.payments.push(payment(dec!(60)));
        assert_eq!(sale.on_account(), dec!(0));

        let draft = Sale {
            status: SaleStatus::Draft,
            doc_number: None,
            frozen_total: None,
            completed_at: None,
            payments: vec![],
            payment_id: None,
            payment_doc_number: None,
            ..sale
        };
        assert_eq!(draft.on_account(), dec!(0));
    }

    #[test]
    fn only_drafts_are_editable() {
        assert!(SaleStatus::Draft.is_editable());
        assert!(!SaleStatus::Completed.is_editable());
    }

    #[test]
    fn status_parses_expected_spellings() {
        assert_eq!(SaleStatus::from_str("borrador").unwrap(), SaleStatus::Draft);
        assert_eq!(
            SaleStatus::from_str("COMPLETED").unwrap(),
            SaleStatus::Completed
        );
        assert!(SaleStatus::from_str("cancelled").is_err());
        assert!(SaleStatus::from_str("abierta").is_err());
    }
}
