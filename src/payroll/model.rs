//! Payroll domain types: pay frequency, payroll profiles, and employee ledger
//! projections.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::ActorRef;
use crate::ledger::{JournalEntryType, JournalLineKind};
use crate::payments::operational::{OperationalPaymentKind, PaymentDirection};

/// How often an employee's base salary is paid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PayFrequency {
    Monthly,
    Biweekly,
    Weekly,
    Daily,
}

impl PayFrequency {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Monthly => "monthly",
            Self::Biweekly => "biweekly",
            Self::Weekly => "weekly",
            Self::Daily => "daily",
        }
    }
}

impl fmt::Display for PayFrequency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PayFrequency {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "monthly" => Ok(Self::Monthly),
            "biweekly" => Ok(Self::Biweekly),
            "weekly" => Ok(Self::Weekly),
            "daily" => Ok(Self::Daily),
            other => Err(format!(
                "unknown pay frequency: {other:?} (valid: monthly, biweekly, weekly, daily)"
            )),
        }
    }
}

impl TryFrom<&str> for PayFrequency {
    type Error = String;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        value.parse()
    }
}

/// A payroll profile with its joined user identity and derived employee
/// ledger balances.
#[derive(Debug, Clone)]
pub struct PayrollProfile {
    pub id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub email: Option<String>,
    pub user_is_active: bool,
    pub pay_frequency: PayFrequency,
    pub base_salary: Decimal,
    pub hire_date: Option<NaiveDate>,
    pub is_active: bool,
    pub note: Option<String>,
    pub accrued_total: Decimal,
    pub paid_total: Decimal,
    pub allocated_total: Decimal,
    pub payable_balance: Decimal,
    pub advance_credit: Decimal,
    pub net_balance: Decimal,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Derived balance snapshot for one employee account.
#[derive(Debug, Clone)]
pub struct PayrollProfileLedger {
    pub profile_id: Uuid,
    pub accrued_total: Decimal,
    pub paid_total: Decimal,
    pub allocated_total: Decimal,
    pub payable_balance: Decimal,
    pub advance_credit: Decimal,
    pub net_balance: Decimal,
    pub entries: Vec<PayrollLedgerEntry>,
    pub next_before_id: Option<Uuid>,
}

/// Kind of a manual line item on a payroll settlement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PayrollSettlementItemKind {
    Addition,
    Deduction,
}

impl PayrollSettlementItemKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Addition => "addition",
            Self::Deduction => "deduction",
        }
    }
}

impl fmt::Display for PayrollSettlementItemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PayrollSettlementItemKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "addition" => Ok(Self::Addition),
            "deduction" => Ok(Self::Deduction),
            other => Err(format!(
                "unknown payroll settlement item kind: {other:?} (valid: addition, deduction)"
            )),
        }
    }
}

/// Derived lifecycle status read from `ledger_payroll_settlement_balances`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PayrollSettlementStatus {
    Pending,
    Partial,
    Paid,
    Voided,
}

impl PayrollSettlementStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Partial => "partial",
            Self::Paid => "paid",
            Self::Voided => "voided",
        }
    }
}

impl fmt::Display for PayrollSettlementStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PayrollSettlementStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pending" => Ok(Self::Pending),
            "partial" => Ok(Self::Partial),
            "paid" => Ok(Self::Paid),
            "voided" => Ok(Self::Voided),
            other => Err(format!(
                "unknown payroll settlement status: {other:?} (valid: pending, partial, paid, voided)"
            )),
        }
    }
}

/// One append-only manual adjustment item on a payroll settlement.
#[derive(Debug, Clone)]
pub struct PayrollSettlementItem {
    pub id: Uuid,
    pub position: i32,
    pub kind: PayrollSettlementItemKind,
    pub label: String,
    pub amount: Decimal,
    pub created_at: DateTime<Utc>,
}

/// One wallet tender leg on a payroll settlement payment.
#[derive(Debug, Clone)]
pub struct PayrollSettlementTender {
    pub id: Uuid,
    pub line_no: i16,
    pub payment_method_id: Uuid,
    pub payment_method_name: String,
    pub wallet_id: Uuid,
    pub wallet_name: String,
    pub amount: Decimal,
    pub reference_number: Option<String>,
    pub note: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// One operational payment linked to or applied against a settlement.
#[derive(Debug, Clone)]
pub struct PayrollSettlementPayment {
    pub id: Uuid,
    pub doc_number: i64,
    pub kind: OperationalPaymentKind,
    pub direction: PaymentDirection,
    pub total: Decimal,
    pub journal_entry_id: Uuid,
    pub note: Option<String>,
    pub is_reversed: bool,
    pub reversal_entry_id: Option<Uuid>,
    pub reversed_at: Option<DateTime<Utc>>,
    pub reversal_reason: Option<String>,
    pub operator: Option<ActorRef>,
    pub created_at: DateTime<Utc>,
    pub tenders: Vec<PayrollSettlementTender>,
}

/// One open-settlement allocation created by a profile-level payroll payment.
#[derive(Debug, Clone)]
pub struct PayrollProfilePaymentAllocation {
    pub settlement_id: Uuid,
    pub settlement_doc_number: i64,
    pub amount: Decimal,
}

/// A profile-level payment (advance / on-account) together with its allocations
/// to open settlements and the profile's balances after the payment.
#[derive(Debug, Clone)]
pub struct PayrollProfilePaymentResult {
    pub profile: PayrollProfile,
    pub payment: PayrollSettlementPayment,
    pub allocations: Vec<PayrollProfilePaymentAllocation>,
    pub applied_total: Decimal,
    pub unallocated_total: Decimal,
}

/// One ledger allocation funding a settlement's `employee_ap` charge line.
#[derive(Debug, Clone)]
pub struct PayrollSettlementAllocation {
    pub id: Uuid,
    pub source_line_id: Uuid,
    pub source_journal_entry_id: Uuid,
    pub payment_id: Option<Uuid>,
    pub payment_doc_number: Option<i64>,
    pub amount: Decimal,
    pub is_reversed: bool,
    pub is_active: bool,
    pub reversed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// Full payroll settlement detail with items, linked payments, and allocations.
#[derive(Debug, Clone)]
pub struct PayrollSettlement {
    pub id: Uuid,
    pub doc_number: i64,
    pub payroll_profile_id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub settlement_date: NaiveDate,
    pub due_date: Option<NaiveDate>,
    pub base_amount: Decimal,
    pub additions_total: Decimal,
    pub deductions_total: Decimal,
    pub net_total: Decimal,
    pub paid_total: Decimal,
    pub outstanding_total: Decimal,
    pub status: PayrollSettlementStatus,
    pub is_voided: bool,
    pub voided_at: Option<DateTime<Utc>>,
    pub void_reason: Option<String>,
    pub note: Option<String>,
    pub items: Vec<PayrollSettlementItem>,
    pub payments: Vec<PayrollSettlementPayment>,
    pub allocations: Vec<PayrollSettlementAllocation>,
    pub operator: Option<ActorRef>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One payroll settlement row in the owner-only list view.
#[derive(Debug, Clone)]
pub struct PayrollSettlementListItem {
    pub id: Uuid,
    pub doc_number: i64,
    pub payroll_profile_id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub settlement_date: NaiveDate,
    pub due_date: Option<NaiveDate>,
    pub base_amount: Decimal,
    pub additions_total: Decimal,
    pub deductions_total: Decimal,
    pub net_total: Decimal,
    pub paid_total: Decimal,
    pub outstanding_total: Decimal,
    pub is_voided: bool,
    pub status: PayrollSettlementStatus,
    pub is_overdue: bool,
    pub note: Option<String>,
    pub operator: Option<ActorRef>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One keyset-paginated page of payroll settlements.
#[derive(Debug, Clone)]
pub struct PayrollSettlementPage {
    pub items: Vec<PayrollSettlementListItem>,
    pub has_more: bool,
    pub next_before_id: Option<Uuid>,
}

/// One `employee_ap` journal line in the employee sub-ledger.
#[derive(Debug, Clone)]
pub struct PayrollLedgerEntry {
    pub journal_line_id: Uuid,
    pub journal_entry_id: Uuid,
    pub created_at: DateTime<Utc>,
    pub entry_type: JournalEntryType,
    pub line_kind: JournalLineKind,
    pub debit: Decimal,
    pub credit: Decimal,
    pub note: Option<String>,
    pub payroll_settlement_id: Option<Uuid>,
    pub payroll_settlement_doc_number: Option<i64>,
    pub payment_id: Option<Uuid>,
    pub payment_doc_number: Option<i64>,
    pub is_reversed: bool,
    pub reverses_entry_id: Option<Uuid>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pay_frequency_round_trips_wire_names() {
        let cases = [
            (PayFrequency::Monthly, "monthly"),
            (PayFrequency::Biweekly, "biweekly"),
            (PayFrequency::Weekly, "weekly"),
            (PayFrequency::Daily, "daily"),
        ];
        for (frequency, wire) in cases {
            assert_eq!(frequency.as_str(), wire);
            assert_eq!(frequency.to_string(), wire);
            assert_eq!(wire.parse::<PayFrequency>(), Ok(frequency));
            assert_eq!(PayFrequency::try_from(wire), Ok(frequency));
        }
        assert!(PayFrequency::try_from("yearly").is_err());
    }
}
