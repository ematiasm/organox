use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use uuid::Uuid;

use crate::auth::ActorRef;
use crate::payments::operational::{OperationalPaymentKind, PaymentDirection};

/// A row of the `expense_categories` catalog.
#[derive(Debug, Clone)]
pub struct ExpenseCategory {
    pub id: Uuid,
    pub name: String,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Kind of supporting document recorded for an expense.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExpenseDocumentType {
    Invoice,
    Receipt,
    Ticket,
    TaxBill,
    Other,
}

impl ExpenseDocumentType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Invoice => "invoice",
            Self::Receipt => "receipt",
            Self::Ticket => "ticket",
            Self::TaxBill => "tax_bill",
            Self::Other => "other",
        }
    }
}

impl FromStr for ExpenseDocumentType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "invoice" => Ok(Self::Invoice),
            "receipt" => Ok(Self::Receipt),
            "ticket" => Ok(Self::Ticket),
            "tax_bill" => Ok(Self::TaxBill),
            "other" => Ok(Self::Other),
            other => Err(format!("unknown expense document type: {other:?}")),
        }
    }
}

/// Derived lifecycle status read from `ledger_expense_balances.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExpenseStatus {
    Pending,
    Partial,
    Paid,
    Voided,
}

impl ExpenseStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Partial => "partial",
            Self::Paid => "paid",
            Self::Voided => "voided",
        }
    }
}

impl FromStr for ExpenseStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pending" => Ok(Self::Pending),
            "partial" => Ok(Self::Partial),
            "paid" => Ok(Self::Paid),
            "voided" => Ok(Self::Voided),
            other => Err(format!("unknown expense status: {other:?}")),
        }
    }
}

/// One tender leg of an operational expense payment.
#[derive(Debug, Clone)]
pub struct ExpensePaymentTender {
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

/// One operational payment attached to an expense (`payments.expense_id`).
#[derive(Debug, Clone)]
pub struct ExpensePayment {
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
    pub tenders: Vec<ExpensePaymentTender>,
}

/// A persisted expense document with its derived balances.
#[derive(Debug, Clone)]
pub struct Expense {
    pub id: Uuid,
    pub doc_number: i64,
    pub category_id: Uuid,
    pub category_name: String,
    pub supplier_id: Option<Uuid>,
    pub supplier_name: Option<String>,
    pub payee_name: String,
    pub document_type: ExpenseDocumentType,
    pub external_reference: Option<String>,
    pub description: String,
    pub note: Option<String>,
    pub expense_date: NaiveDate,
    pub due_date: Option<NaiveDate>,
    pub total: Decimal,
    pub paid_total: Decimal,
    pub outstanding_total: Decimal,
    pub is_voided: bool,
    pub status: ExpenseStatus,
    pub is_overdue: bool,
    pub operator: Option<ActorRef>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub payments: Vec<ExpensePayment>,
}

/// Aggregated operating expenses for one expense category within a date range.
#[derive(Debug, Clone)]
pub struct ExpenseCategorySummary {
    pub category_id: Uuid,
    pub category_name: String,
    pub category_is_active: bool,
    pub expense_count: i64,
    pub accrued_total: Decimal,
    pub paid_total: Decimal,
    pub pending_total: Decimal,
    pub overdue_total: Decimal,
    pub overdue_count: i64,
}

/// Store-wide operating expense totals derived from [`ExpenseCategorySummary`] rows.
#[derive(Debug, Clone)]
pub struct OperatingExpensesSummary {
    pub expense_count: i64,
    pub accrued_total: Decimal,
    pub paid_total: Decimal,
    pub pending_total: Decimal,
    pub overdue_total: Decimal,
    pub overdue_count: i64,
}

/// Merchandise purchases completed in the window, net of non-reversed returns.
#[derive(Debug, Clone)]
pub struct MerchandisePurchasesSummary {
    pub purchase_count: i64,
    pub gross_total: Decimal,
    pub returns_total: Decimal,
    pub net_total: Decimal,
}

/// Payroll settlement outflows in the window plus current unallocated advance credit.
#[derive(Debug, Clone)]
pub struct PayrollOutflowsSummary {
    pub settlement_count: i64,
    pub accrued_total: Decimal,
    pub paid_total: Decimal,
    pub pending_total: Decimal,
    pub overdue_total: Decimal,
    pub overdue_count: i64,
    pub unallocated_advances_total: Decimal,
}

/// Consolidated outflows summary for a date range.
#[derive(Debug, Clone)]
pub struct ExpensesSummary {
    pub operating_expenses: OperatingExpensesSummary,
    pub by_category: Vec<ExpenseCategorySummary>,
    pub merchandise_purchases: MerchandisePurchasesSummary,
    pub payroll: PayrollOutflowsSummary,
}
