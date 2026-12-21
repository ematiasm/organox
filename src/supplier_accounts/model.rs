//! Supplier accounts: payables and advance credit with a supplier, backed by
//! the unified double-entry sub-ledger (ADR 0015).
//!
//! Mirrors [`crate::customer_accounts::model`]: neither `suppliers` nor
//! `purchases` stores a balance or paid flag. Every balance is derived from the
//! supplier's credit-normal `supplier_ap` account in `journal_lines` via
//! `ledger_party_balances`, and every purchase's outstanding payable is its
//! `charge` line minus `ledger_allocations` pointing at it.

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

use crate::ledger::JournalLineKind;
pub use crate::paging::StatementOrder;

/// Why the supplier's account moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SupplierAccountEntryKind {
    /// A completed purchase charged its total to the supplier's AP account.
    PurchaseCharge,
    /// Money paid against the supplier account (upfront at purchase completion
    /// or later from the supplier drawer).
    Payment,
    /// A purchase return credited the supplier's AP account.
    PurchaseReturn,
    /// Cash refunded into a wallet directly from a purchase return surplus.
    ReturnRefund,
    /// Advance credit refunded back by the supplier into a wallet.
    CreditRefund,
    /// A contra-entry reversal offsetting an earlier AP posting line.
    Reversal,
}

impl SupplierAccountEntryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SupplierAccountEntryKind::PurchaseCharge => "purchase_charge",
            SupplierAccountEntryKind::Payment => "payment",
            SupplierAccountEntryKind::PurchaseReturn => "purchase_return",
            SupplierAccountEntryKind::ReturnRefund => "return_refund",
            SupplierAccountEntryKind::CreditRefund => "credit_refund",
            SupplierAccountEntryKind::Reversal => "reversal",
        }
    }

    /// Direction this kind moves the balance (positive grows what we owe).
    /// Returns `0` for [`Self::Reversal`], whose sign depends on the reversed
    /// posting line's side.
    pub fn sign(self) -> i8 {
        match self {
            SupplierAccountEntryKind::PurchaseCharge
            | SupplierAccountEntryKind::ReturnRefund
            | SupplierAccountEntryKind::CreditRefund => 1,
            SupplierAccountEntryKind::Payment | SupplierAccountEntryKind::PurchaseReturn => -1,
            SupplierAccountEntryKind::Reversal => 0,
        }
    }

    /// Project a unified `journal_lines.line_kind` on a `supplier_ap` account
    /// into its public AP statement entry kind.
    pub fn from_line_kind(kind: JournalLineKind) -> Self {
        match kind {
            JournalLineKind::Charge => SupplierAccountEntryKind::PurchaseCharge,
            JournalLineKind::Payment => SupplierAccountEntryKind::Payment,
            JournalLineKind::ReturnCredit => SupplierAccountEntryKind::PurchaseReturn,
            JournalLineKind::ReturnRefund => SupplierAccountEntryKind::ReturnRefund,
            JournalLineKind::CreditRefund => SupplierAccountEntryKind::CreditRefund,
            JournalLineKind::ReversalLeg => SupplierAccountEntryKind::Reversal,
            other => unreachable!("non-AP journal line kind on supplier_ap account: {other:?}"),
        }
    }
}

impl fmt::Display for SupplierAccountEntryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SupplierAccountEntryKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "purchase_charge" => Ok(SupplierAccountEntryKind::PurchaseCharge),
            "payment" => Ok(SupplierAccountEntryKind::Payment),
            "purchase_return" => Ok(SupplierAccountEntryKind::PurchaseReturn),
            "return_refund" => Ok(SupplierAccountEntryKind::ReturnRefund),
            "credit_refund" => Ok(SupplierAccountEntryKind::CreditRefund),
            "reversal" => Ok(SupplierAccountEntryKind::Reversal),
            other => Err(format!(
                "unknown kind: {other:?} (valid: purchase_charge, payment, purchase_return, return_refund, credit_refund, reversal)"
            )),
        }
    }
}

/// One append-only ledger line on a supplier account.
#[derive(Debug, Clone)]
pub struct SupplierAccountEntry {
    pub id: Uuid,
    pub journal_entry_id: Uuid,
    pub seq: i64,
    pub line_no: i16,
    pub supplier_id: Uuid,
    pub kind: SupplierAccountEntryKind,
    /// Signed: positive grows what we owe, negative shrinks it.
    pub amount: Decimal,
    pub purchase_id: Option<Uuid>,
    pub purchase_return_id: Option<Uuid>,
    /// Sequential document number of the originating purchase (`purchase_charge`),
    /// purchase return (`purchase_return`, `return_refund`), operational
    /// payment (`payment`, `credit_refund`), or reversed document (`reversal`);
    /// `None` for legacy baseline entries lacking a `payments` header.
    pub doc_number: Option<i64>,
    /// Unified operational payment header id (`payments.id`) for cash-paired
    /// lines (`payment`, `return_refund`, `credit_refund`) or reversals of
    /// cash-paired lines, when recorded.
    pub operational_payment_id: Option<Uuid>,
    /// Optional external tender reference (check, transfer, or card voucher).
    pub reference_number: Option<String>,
    pub wallet_movement_id: Option<Uuid>,
    pub note: Option<String>,
    /// Whether this entry's journal entry has been reversed by a contra-entry.
    pub is_reversed: bool,
    /// Journal entry id offset by this contra-entry reversal, or `None` for
    /// original posting lines.
    pub reverses_entry_id: Option<Uuid>,
    pub created_by: Uuid,
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
}

/// A completed purchase that still has an unpaid payable balance.
#[derive(Debug, Clone)]
pub struct PurchaseOutstanding {
    pub purchase_id: Uuid,
    pub doc_number: Option<i64>,
    pub completed_at: DateTime<Utc>,
    pub due_date: Option<NaiveDate>,
    pub charged: Decimal,
    pub cancelled: Decimal,
    pub allocated: Decimal,
    pub outstanding: Decimal,
}

/// Everything the account says about a supplier at a point in time.
pub use crate::accounts::AccountPosition as SupplierAccountPosition;

/// One ledger line paired with the supplier's running balance right after it.
#[derive(Debug, Clone)]
pub struct SupplierAccountStatementEntry {
    pub entry: SupplierAccountEntry,
    pub running_balance: Decimal,
}

/// Complete account statement for one supplier: entries in the requested order,
/// current position, and every purchase with open payable.
#[derive(Debug, Clone)]
pub struct SupplierAccountStatement {
    pub supplier_id: Uuid,
    pub position: SupplierAccountPosition,
    pub entries: Vec<SupplierAccountStatementEntry>,
    /// Ledger entries in the whole statement, not just the ones on this page.
    pub entries_total: i64,
    pub outstanding_purchases: Vec<PurchaseOutstanding>,
}

/// One purchase allocation attached to a supplier payment in the write log.
#[derive(Debug, Clone)]
pub struct SupplierPaymentLogAllocation {
    pub purchase_id: Uuid,
    pub purchase_doc_number: Option<i64>,
    pub amount: Decimal,
    pub created_at: DateTime<Utc>,
}

/// One supplier payment recorded via `POST /suppliers/{id}/payments`, with its
/// linked wallet cash leg and allocations.
#[derive(Debug, Clone)]
pub struct SupplierPaymentLogItem {
    pub entry_id: Uuid,
    pub wallet_movement_id: Uuid,
    pub operational_payment_id: Option<Uuid>,
    pub doc_number: Option<i64>,
    pub wallet_id: Uuid,
    pub payment_method_id: Option<Uuid>,
    /// Positive amount paid.
    pub amount: Decimal,
    /// Sum of allocations pointing at this payment.
    pub allocated_total: Decimal,
    pub allocations: Vec<SupplierPaymentLogAllocation>,
    pub reference_number: Option<String>,
    pub note: Option<String>,
    pub is_reversed: bool,
    pub reversal_entry_id: Option<Uuid>,
    pub reversed_at: Option<DateTime<Utc>>,
    pub reversal_reason: Option<String>,
    pub created_by: Uuid,
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
}

pub use crate::accounts::AgingBuckets;

/// One supplier with an open account position (`balance != 0` or
/// `available_credit != 0`) and their open-purchase aging buckets.
#[derive(Debug, Clone)]
pub struct PayableSupplier {
    pub supplier_id: Uuid,
    pub supplier_name: String,
    pub tax_id: Option<String>,
    pub is_active: bool,
    pub balance: Decimal,
    pub available_credit: Decimal,
    pub outstanding_total: Decimal,
    pub aging: AgingBuckets,
}

/// Portfolio-wide payables report across every supplier with an open account
/// position.
#[derive(Debug, Clone)]
pub struct PayablesSummary {
    pub total_balance: Decimal,
    pub total_available_credit: Decimal,
    pub total_outstanding: Decimal,
    pub aging: AgingBuckets,
    pub items: Vec<PayableSupplier>,
    pub items_total: i64,
}

pub type PayablesTotals = crate::accounts::AccountReportTotals;

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn entry_kind_signs_match_spec() {
        assert_eq!(SupplierAccountEntryKind::PurchaseCharge.sign(), 1);
        assert_eq!(SupplierAccountEntryKind::ReturnRefund.sign(), 1);
        assert_eq!(SupplierAccountEntryKind::CreditRefund.sign(), 1);
        assert_eq!(SupplierAccountEntryKind::Payment.sign(), -1);
        assert_eq!(SupplierAccountEntryKind::PurchaseReturn.sign(), -1);
        assert_eq!(SupplierAccountEntryKind::Reversal.sign(), 0);
        assert_eq!(
            SupplierAccountEntryKind::from_line_kind(JournalLineKind::ReversalLeg),
            SupplierAccountEntryKind::Reversal
        );
    }

    #[test]
    fn entry_kinds_round_trip_wire_names() {
        for kind in [
            SupplierAccountEntryKind::PurchaseCharge,
            SupplierAccountEntryKind::Payment,
            SupplierAccountEntryKind::PurchaseReturn,
            SupplierAccountEntryKind::ReturnRefund,
            SupplierAccountEntryKind::CreditRefund,
            SupplierAccountEntryKind::Reversal,
        ] {
            assert_eq!(kind.as_str().parse::<SupplierAccountEntryKind>(), Ok(kind));
        }
    }

    #[test]
    fn position_invariant_checks_identity_and_floor() {
        let debt_only = SupplierAccountPosition {
            balance: dec!(100.00),
            available_credit: Decimal::ZERO,
            outstanding_total: dec!(100.00),
        };
        assert!(debt_only.is_consistent());

        let credit_only = SupplierAccountPosition {
            balance: dec!(-40.00),
            available_credit: dec!(40.00),
            outstanding_total: Decimal::ZERO,
        };
        assert!(credit_only.is_consistent());

        let negative_credit = SupplierAccountPosition {
            balance: dec!(130.00),
            available_credit: dec!(-30.00),
            outstanding_total: dec!(100.00),
        };
        assert!(!negative_credit.is_consistent());

        let both_debt_and_credit = SupplierAccountPosition {
            balance: dec!(60.00),
            available_credit: dec!(40.00),
            outstanding_total: dec!(100.00),
        };
        assert!(!both_debt_and_credit.is_consistent());
    }
}
