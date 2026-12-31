//! Customer accounts: AR sub-ledger backed by the unified double-entry
//! ledger (ADR 0015).

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

pub use crate::accounts::{AccountPosition, AgingBuckets};
pub use crate::paging::StatementOrder;

/// Why a customer's AR sub-ledger moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CustomerAccountEntryKind {
    /// A completed sale charged to the customer's account (full sale total under Option A).
    SaleCharge,
    /// An append-only debit note that increased the sale's open balance.
    DebitNote,
    /// An append-only debit note that decreased the sale's open balance.
    PriceCredit,
    /// Money collected from the customer (upfront on a sale or later from the drawer).
    Receipt,
    /// A credit note credited to the customer's account (full note total).
    CreditNote,
    /// Cash refunded directly to a wallet for a credit note's paid surplus.
    ReturnRefund,
    /// Money handed back against unapplied customer credit.
    CreditRefund,
    /// A contra-entry reversal offsetting an earlier AR posting line.
    Reversal,
}

impl CustomerAccountEntryKind {
    pub fn from_line_kind(kind: crate::ledger::JournalLineKind) -> Self {
        use crate::ledger::JournalLineKind;
        match kind {
            JournalLineKind::Charge => Self::SaleCharge,
            JournalLineKind::Payment => Self::Receipt,
            JournalLineKind::ReturnCredit => Self::CreditNote,
            JournalLineKind::ReturnRefund => Self::ReturnRefund,
            JournalLineKind::PriceCredit => Self::PriceCredit,
            JournalLineKind::CreditRefund => Self::CreditRefund,
            JournalLineKind::ReversalLeg => Self::Reversal,
            other => panic!("unexpected journal_line_kind on customer_ar account: {other:?}"),
        }
    }

    pub fn from_entry_line(
        entry_type: crate::ledger::JournalEntryType,
        kind: crate::ledger::JournalLineKind,
    ) -> Self {
        use crate::ledger::{JournalEntryType, JournalLineKind};
        if entry_type == JournalEntryType::DebitNote && kind == JournalLineKind::Charge {
            Self::DebitNote
        } else {
            Self::from_line_kind(kind)
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SaleCharge => "sale_charge",
            Self::DebitNote => "debit_note",
            Self::PriceCredit => "price_credit",
            Self::Receipt => "receipt",
            Self::CreditNote => "credit_note",
            Self::ReturnRefund => "return_refund",
            Self::CreditRefund => "credit_refund",
            Self::Reversal => "reversal",
        }
    }

    /// Direction this kind moves the customer balance (debit normal side).
    /// Returns `0` for [`Self::Reversal`], whose sign depends on the reversed
    /// posting line's side.
    pub fn sign(self) -> i8 {
        match self {
            Self::SaleCharge | Self::DebitNote | Self::ReturnRefund | Self::CreditRefund => 1,
            Self::PriceCredit | Self::Receipt | Self::CreditNote => -1,
            Self::Reversal => 0,
        }
    }
}

impl fmt::Display for CustomerAccountEntryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CustomerAccountEntryKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "sale_charge" => Ok(Self::SaleCharge),
            "debit_note" => Ok(Self::DebitNote),
            "price_credit" => Ok(Self::PriceCredit),
            "receipt" => Ok(Self::Receipt),
            "credit_note" => Ok(Self::CreditNote),
            "return_refund" => Ok(Self::ReturnRefund),
            "credit_refund" => Ok(Self::CreditRefund),
            "reversal" => Ok(Self::Reversal),
            other => Err(format!(
                "unknown kind: {other:?} (valid: sale_charge, debit_note, price_credit, receipt, credit_note, return_refund, credit_refund, reversal)"
            )),
        }
    }
}

/// One append-only posting line on a customer's AR account.
#[derive(Debug, Clone)]
pub struct CustomerAccountEntry {
    pub id: Uuid,
    pub journal_entry_id: Uuid,
    pub seq: i64,
    pub line_no: i16,
    pub customer_id: Uuid,
    pub kind: CustomerAccountEntryKind,
    /// Signed effect on AR balance (`debit - credit`): positive grows debt, negative shrinks it.
    pub amount: Decimal,
    pub sale_id: Option<Uuid>,
    pub sale_doc_number: Option<i64>,
    pub credit_note_id: Option<Uuid>,
    pub debit_note_id: Option<Uuid>,
    pub debit_note_doc_number: Option<i64>,
    /// Sequential document number of the originating sale (`sale_charge`),
    /// credit note (`credit_note`, `return_refund`), operational payment
    /// (`receipt`, `credit_refund`), or reversed document (`reversal`); `None`
    /// for legacy baseline entries lacking a `payments` header.
    pub doc_number: Option<i64>,
    /// Unified operational payment header id (`payments.id`) for cash-paired
    /// lines (`receipt`, `return_refund`, `credit_refund`) or reversals of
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
    /// Journal entry id of the contra-entry reversal, when this entry was
    /// reversed.
    pub reversal_entry_id: Option<Uuid>,
    /// When this entry's contra-entry reversal was posted.
    pub reversed_at: Option<DateTime<Utc>>,
    /// Reason recorded on the contra-entry reversal.
    pub reversal_reason: Option<String>,
    pub created_by: Uuid,
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
}

/// A sale that still owes money, split into charged, cancelled, and allocated.
#[derive(Debug, Clone)]
pub struct SaleOutstanding {
    pub sale_id: Uuid,
    pub doc_number: Option<i64>,
    pub completed_at: DateTime<Utc>,
    pub due_date: Option<NaiveDate>,
    pub charged: Decimal,
    pub cancelled: Decimal,
    pub allocated: Decimal,
    pub outstanding: Decimal,
}

/// Frozen product line item belonging to an unpaid sale.
#[derive(Debug, Clone)]
pub struct UnpaidSaleItem {
    pub id: Uuid,
    pub product_id: Uuid,
    pub product_name: String,
    pub product_sku: Option<String>,
    pub unit_code: String,
    pub quantity: Decimal,
    pub unit_price: Decimal,
}

impl UnpaidSaleItem {
    /// Line subtotal rounded half-away-from-zero to cents.
    pub fn subtotal(&self) -> Decimal {
        crate::money::line_subtotal(self.quantity, self.unit_price)
    }
}

/// One active price-update debit note applied to an unpaid sale.
#[derive(Debug, Clone)]
pub struct UnpaidSaleDebitNote {
    pub id: Uuid,
    pub doc_number: i64,
    pub created_at: DateTime<Utc>,
    pub unpaid_ratio: Decimal,
    pub total: Decimal,
    pub items: Vec<ReceiptPriceAdjustmentItem>,
}

/// One unpaid sale paired with its frozen product line items and active debit notes.
#[derive(Debug, Clone)]
pub struct UnpaidSaleDetail {
    pub sale_id: Uuid,
    pub doc_number: Option<i64>,
    pub completed_at: DateTime<Utc>,
    pub due_date: Option<NaiveDate>,
    pub charged: Decimal,
    pub cancelled: Decimal,
    pub allocated: Decimal,
    pub outstanding: Decimal,
    pub items: Vec<UnpaidSaleItem>,
    pub debit_notes: Vec<UnpaidSaleDebitNote>,
}

/// Summary of every unpaid sale for one customer, including product line items.
#[derive(Debug, Clone)]
pub struct CustomerUnpaidSalesSummary {
    pub customer_id: Uuid,
    pub customer_name: String,
    pub customer_tax_id: Option<String>,
    pub outstanding_total: Decimal,
    pub sales: Vec<UnpaidSaleDetail>,
}

/// One ledger line paired with the customer's running balance immediately after it.
#[derive(Debug, Clone)]
pub struct AccountStatementEntry {
    pub entry: CustomerAccountEntry,
    pub running_balance: Decimal,
}

/// Complete account statement for one customer.
#[derive(Debug, Clone)]
pub struct AccountStatement {
    pub customer_id: Uuid,
    pub position: AccountPosition,
    pub entries: Vec<AccountStatementEntry>,
    pub entries_total: i64,
    pub outstanding_sales: Vec<SaleOutstanding>,
    pub pending_price_update_total: Decimal,
    pub pending_price_updates: Vec<crate::debit_notes::pricing::SalePriceUpdatePreview>,
}

/// One sale allocation attached to a receipt in the write log.
#[derive(Debug, Clone)]
pub struct ReceiptLogAllocation {
    pub sale_id: Uuid,
    pub sale_doc_number: Option<i64>,
    pub amount: Decimal,
    pub created_at: DateTime<Utc>,
}

/// One collection recorded via `POST /customers/{id}/receipts` (or an upfront
/// payment line resolved by id).
#[derive(Debug, Clone)]
pub struct ReceiptLogItem {
    pub entry_id: Uuid,
    pub wallet_movement_id: Uuid,
    pub operational_payment_id: Option<Uuid>,
    pub doc_number: Option<i64>,
    pub wallet_id: Uuid,
    pub payment_method_id: Option<Uuid>,
    pub amount: Decimal,
    pub allocated_total: Decimal,
    pub allocations: Vec<ReceiptLogAllocation>,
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

/// One receipt allocation with debit-note identity resolved for detail views.
#[derive(Debug, Clone)]
pub struct ReceiptAllocationDetail {
    pub sale_id: Uuid,
    pub sale_doc_number: Option<i64>,
    pub debit_note_id: Option<Uuid>,
    pub debit_note_doc_number: Option<i64>,
    pub amount: Decimal,
    pub created_at: DateTime<Utc>,
}

/// One frozen price-update line attached to an allocated debit note.
#[derive(Debug, Clone)]
pub struct ReceiptPriceAdjustmentItem {
    pub product_name: String,
    pub sku: Option<String>,
    pub unit_code: String,
    pub net_quantity: Decimal,
    pub previous_unit_price: Decimal,
    pub new_unit_price: Decimal,
    pub delta_amount: Decimal,
}

/// One debit note allocated by a receipt, with its frozen line breakdown.
#[derive(Debug, Clone)]
pub struct ReceiptPriceAdjustment {
    pub id: Uuid,
    pub doc_number: i64,
    pub sale_id: Uuid,
    pub sale_doc_number: Option<i64>,
    pub unpaid_ratio: Decimal,
    pub total: Decimal,
    pub items: Vec<ReceiptPriceAdjustmentItem>,
}

/// Receipt detail with debit-note-aware allocations and price adjustments.
#[derive(Debug, Clone)]
pub struct ReceiptDetail {
    pub receipt: ReceiptLogItem,
    pub allocations: Vec<ReceiptAllocationDetail>,
    pub price_adjustments: Vec<ReceiptPriceAdjustment>,
}

/// One customer with an open account position and their open-sale aging buckets.
#[derive(Debug, Clone)]
pub struct ReceivableCustomer {
    pub customer_id: Uuid,
    pub customer_name: String,
    pub tax_id: Option<String>,
    pub is_active: bool,
    pub balance: Decimal,
    pub available_credit: Decimal,
    pub outstanding_total: Decimal,
    pub aging: AgingBuckets,
}

pub type ReceivablesTotals = crate::accounts::AccountReportTotals;

/// Portfolio-wide receivables report.
#[derive(Debug, Clone)]
pub struct ReceivablesSummary {
    pub total_balance: Decimal,
    pub total_available_credit: Decimal,
    pub total_outstanding: Decimal,
    pub aging: AgingBuckets,
    pub items: Vec<ReceivableCustomer>,
    pub items_total: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn position_invariant_enforces_identity_floor_and_mutual_exclusivity() {
        let debt_only = AccountPosition {
            balance: dec!(100.00),
            available_credit: Decimal::ZERO,
            outstanding_total: dec!(100.00),
        };
        assert!(debt_only.is_consistent());

        let credit_only = AccountPosition {
            balance: dec!(-40.00),
            available_credit: dec!(40.00),
            outstanding_total: Decimal::ZERO,
        };
        assert!(credit_only.is_consistent());

        let settled = AccountPosition {
            balance: Decimal::ZERO,
            available_credit: Decimal::ZERO,
            outstanding_total: Decimal::ZERO,
        };
        assert!(settled.is_consistent());
    }
}
