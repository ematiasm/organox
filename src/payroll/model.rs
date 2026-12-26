//! Payroll domain types: pay frequency, payroll profiles, and employee ledger
//! projections.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ledger::{JournalEntryType, JournalLineKind};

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
