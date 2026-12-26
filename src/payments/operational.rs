//! Shared operational payment core: types, text normalization, and transactional
//! persistence for `payments` and `payment_tenders`.
//!
//! Every operational cash flow — sales, purchases, counterparty receipts and
//! payments, return wallet refunds, and credit refunds — records its payment
//! header and tender lines through [`insert_operational_payment`] inside the
//! same database transaction that posts the backing double-entry journal entry.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::money::{MAX_AMOUNT, checked_add_amount};

/// Maximum accepted length of a tender `reference_number`, in trimmed characters.
pub const MAX_REFERENCE_NUMBER_LEN: usize = crate::text::MAX_EXTERNAL_REFERENCE_LEN;

/// Maximum accepted length of a tender or payment `note`, in trimmed characters.
pub const MAX_TENDER_NOTE_LEN: usize = crate::text::MAX_NOTE_LEN;

/// Cash direction of an operational payment from the business's perspective.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PaymentDirection {
    /// Cash enters a business wallet (debit on the wallet ledger account).
    Inflow,
    /// Cash leaves a business wallet (credit on the wallet ledger account).
    Outflow,
}

impl PaymentDirection {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inflow => "inflow",
            Self::Outflow => "outflow",
        }
    }
}

impl fmt::Display for PaymentDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PaymentDirection {
    type Err = ParsePaymentEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "inflow" => Ok(Self::Inflow),
            "outflow" => Ok(Self::Outflow),
            _ => Err(ParsePaymentEnumError::InvalidDirection(s.to_string())),
        }
    }
}

impl TryFrom<&str> for PaymentDirection {
    type Error = ParsePaymentEnumError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        value.parse()
    }
}

/// Operational business event represented by a row in `payments`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OperationalPaymentKind {
    SalePayment,
    PurchasePayment,
    CustomerReceipt,
    SupplierPayment,
    CreditNoteRefund,
    PurchaseReturnRefund,
    CustomerCreditRefund,
    SupplierCreditRefund,
    ExpensePayment,
    EmployeePayment,
}

impl OperationalPaymentKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SalePayment => "sale_payment",
            Self::PurchasePayment => "purchase_payment",
            Self::CustomerReceipt => "customer_receipt",
            Self::SupplierPayment => "supplier_payment",
            Self::CreditNoteRefund => "credit_note_refund",
            Self::PurchaseReturnRefund => "purchase_return_refund",
            Self::CustomerCreditRefund => "customer_credit_refund",
            Self::SupplierCreditRefund => "supplier_credit_refund",
            Self::ExpensePayment => "expense_payment",
            Self::EmployeePayment => "employee_payment",
        }
    }

    /// Canonical cash direction enforced by `payments_shape_matches_kind`.
    pub const fn direction(self) -> PaymentDirection {
        match self {
            Self::SalePayment
            | Self::CustomerReceipt
            | Self::PurchaseReturnRefund
            | Self::SupplierCreditRefund => PaymentDirection::Inflow,
            Self::PurchasePayment
            | Self::SupplierPayment
            | Self::CreditNoteRefund
            | Self::CustomerCreditRefund
            | Self::ExpensePayment
            | Self::EmployeePayment => PaymentDirection::Outflow,
        }
    }
}

impl fmt::Display for OperationalPaymentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OperationalPaymentKind {
    type Err = ParsePaymentEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "sale_payment" => Ok(Self::SalePayment),
            "purchase_payment" => Ok(Self::PurchasePayment),
            "customer_receipt" => Ok(Self::CustomerReceipt),
            "supplier_payment" => Ok(Self::SupplierPayment),
            "credit_note_refund" => Ok(Self::CreditNoteRefund),
            "purchase_return_refund" => Ok(Self::PurchaseReturnRefund),
            "customer_credit_refund" => Ok(Self::CustomerCreditRefund),
            "supplier_credit_refund" => Ok(Self::SupplierCreditRefund),
            "expense_payment" => Ok(Self::ExpensePayment),
            "employee_payment" => Ok(Self::EmployeePayment),
            _ => Err(ParsePaymentEnumError::InvalidKind(s.to_string())),
        }
    }
}

impl TryFrom<&str> for OperationalPaymentKind {
    type Error = ParsePaymentEnumError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        value.parse()
    }
}

/// Failure when parsing a text representation of [`OperationalPaymentKind`] or
/// [`PaymentDirection`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParsePaymentEnumError {
    #[error("unknown operational payment kind: {0}")]
    InvalidKind(String),
    #[error("unknown payment direction: {0}")]
    InvalidDirection(String),
}

/// Validation failure for optional payment text fields (`reference_number`, `note`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PaymentTextError {
    #[error("{field} must be at most {max} characters")]
    TooLong { field: &'static str, max: usize },
}

fn normalize_optional_text(
    raw: Option<&str>,
    field: &'static str,
    max: usize,
) -> Result<Option<String>, PaymentTextError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > max {
        return Err(PaymentTextError::TooLong { field, max });
    }
    Ok(Some(trimmed.to_string()))
}

/// Trim and validate an optional payment tender `reference_number`.
///
/// Blank or whitespace-only values normalize to `None` (SQL `NULL`); non-blank
/// values longer than [`MAX_REFERENCE_NUMBER_LEN`] characters are rejected.
pub fn normalize_reference_number(raw: Option<&str>) -> Result<Option<String>, PaymentTextError> {
    normalize_optional_text(raw, "reference_number", MAX_REFERENCE_NUMBER_LEN)
}

/// Trim and validate an optional payment tender `note`.
///
/// Blank or whitespace-only values normalize to `None` (SQL `NULL`); non-blank
/// values longer than [`MAX_TENDER_NOTE_LEN`] characters are rejected.
pub fn normalize_tender_note(raw: Option<&str>) -> Result<Option<String>, PaymentTextError> {
    normalize_optional_text(raw, "note", MAX_TENDER_NOTE_LEN)
}

/// One tender leg inside a [`NewOperationalPayment`].
#[derive(Debug, Clone)]
pub struct NewPaymentTender {
    pub payment_method_id: Uuid,
    pub wallet_id: Uuid,
    pub amount: Decimal,
    pub journal_line_id: Uuid,
    pub reference_number: Option<String>,
    pub note: Option<String>,
}

/// Input payload for persisting one operational payment header and its tenders.
#[derive(Debug, Clone)]
pub struct NewOperationalPayment {
    pub kind: OperationalPaymentKind,
    pub journal_entry_id: Uuid,
    pub customer_id: Option<Uuid>,
    pub supplier_id: Option<Uuid>,
    pub sale_id: Option<Uuid>,
    pub purchase_id: Option<Uuid>,
    pub credit_note_id: Option<Uuid>,
    pub purchase_return_id: Option<Uuid>,
    pub expense_id: Option<Uuid>,
    pub payroll_profile_id: Option<Uuid>,
    pub payroll_settlement_id: Option<Uuid>,
    pub note: Option<String>,
    pub created_by: Uuid,
    pub tenders: Vec<NewPaymentTender>,
}

/// Persisted tender row returned by [`insert_operational_payment`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedPaymentTender {
    pub id: Uuid,
    pub line_no: i16,
    pub payment_method_id: Uuid,
    pub wallet_id: Uuid,
    pub amount: Decimal,
    pub journal_line_id: Uuid,
    pub reference_number: Option<String>,
    pub note: Option<String>,
}

/// Persisted operational payment header and tender lines returned by
/// [`insert_operational_payment`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedOperationalPayment {
    pub id: Uuid,
    pub doc_number: i64,
    pub kind: OperationalPaymentKind,
    pub direction: PaymentDirection,
    pub total: Decimal,
    pub journal_entry_id: Uuid,
    pub expense_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub tenders: Vec<RecordedPaymentTender>,
}

/// Error returned by [`insert_operational_payment`].
#[derive(Debug, thiserror::Error)]
pub enum OperationalPaymentError {
    #[error("operational payment must include at least one tender")]
    EmptyTenders,

    #[error("tender amount must be greater than zero")]
    TenderAmountNotPositive,

    #[error("tender amount has more than 2 decimal places")]
    TenderAmountPrecision,

    #[error("tender amount or payment total exceeds the allowed maximum")]
    AmountTooLarge,

    #[error("too many tenders on a single operational payment")]
    TooManyTenders,

    #[error(transparent)]
    InvalidText(#[from] PaymentTextError),

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

struct PreparedTender {
    id: Uuid,
    line_no: i16,
    payment_method_id: Uuid,
    wallet_id: Uuid,
    amount: Decimal,
    journal_line_id: Uuid,
    reference_number: Option<String>,
    note: Option<String>,
}

/// Insert one append-only `payments` header and its 1..=N `payment_tenders`
/// rows inside an active transaction.
///
/// Computes `total = Σ tenders.amount`, validates non-empty tenders, positive
/// cent-precision amounts within [`MAX_AMOUNT`], and optional text bounds, and
/// derives `direction` from `input.kind`. Database triggers enforce exact
/// parity with the referenced `journal_entries` and `journal_lines` rows.
pub async fn insert_operational_payment(
    tx: &mut Transaction<'_, Postgres>,
    input: NewOperationalPayment,
) -> Result<RecordedOperationalPayment, OperationalPaymentError> {
    if input.tenders.is_empty() {
        return Err(OperationalPaymentError::EmptyTenders);
    }
    if i16::try_from(input.tenders.len()).is_err() {
        return Err(OperationalPaymentError::TooManyTenders);
    }

    let payment_note = normalize_tender_note(input.note.as_deref())?;

    let mut total = Decimal::ZERO;
    let mut prepared = Vec::with_capacity(input.tenders.len());

    for (idx, tender) in input.tenders.into_iter().enumerate() {
        if tender.amount <= Decimal::ZERO {
            return Err(OperationalPaymentError::TenderAmountNotPositive);
        }
        if tender.amount.round_dp(2) != tender.amount {
            return Err(OperationalPaymentError::TenderAmountPrecision);
        }
        if tender.amount > MAX_AMOUNT {
            return Err(OperationalPaymentError::AmountTooLarge);
        }
        total = checked_add_amount(total, tender.amount)
            .ok_or(OperationalPaymentError::AmountTooLarge)?;

        let reference_number = normalize_reference_number(tender.reference_number.as_deref())?;
        let note = normalize_tender_note(tender.note.as_deref())?;
        let line_no =
            i16::try_from(idx + 1).map_err(|_| OperationalPaymentError::TooManyTenders)?;

        prepared.push(PreparedTender {
            id: Uuid::now_v7(),
            line_no,
            payment_method_id: tender.payment_method_id,
            wallet_id: tender.wallet_id,
            amount: tender.amount,
            journal_line_id: tender.journal_line_id,
            reference_number,
            note,
        });
    }

    let payment_id = Uuid::now_v7();
    let direction = input.kind.direction();

    let header = sqlx::query!(
        r#"
        INSERT INTO payments
            (id, kind, direction, total, journal_entry_id,
             customer_id, supplier_id,
             sale_id, purchase_id, credit_note_id, purchase_return_id,
             expense_id, payroll_profile_id, payroll_settlement_id, note, created_by)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
        RETURNING doc_number, created_at
        "#,
        payment_id,
        input.kind.as_str(),
        direction.as_str(),
        total,
        input.journal_entry_id,
        input.customer_id,
        input.supplier_id,
        input.sale_id,
        input.purchase_id,
        input.credit_note_id,
        input.purchase_return_id,
        input.expense_id,
        input.payroll_profile_id,
        input.payroll_settlement_id,
        payment_note.as_deref(),
        input.created_by,
    )
    .fetch_one(&mut **tx)
    .await?;

    let mut recorded_tenders = Vec::with_capacity(prepared.len());
    for tender in prepared {
        sqlx::query!(
            r#"
            INSERT INTO payment_tenders
                (id, payment_id, line_no, payment_method_id, wallet_id,
                 amount, journal_line_id, reference_number, note)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            "#,
            tender.id,
            payment_id,
            tender.line_no,
            tender.payment_method_id,
            tender.wallet_id,
            tender.amount,
            tender.journal_line_id,
            tender.reference_number.as_deref(),
            tender.note.as_deref(),
        )
        .execute(&mut **tx)
        .await?;

        recorded_tenders.push(RecordedPaymentTender {
            id: tender.id,
            line_no: tender.line_no,
            payment_method_id: tender.payment_method_id,
            wallet_id: tender.wallet_id,
            amount: tender.amount,
            journal_line_id: tender.journal_line_id,
            reference_number: tender.reference_number,
            note: tender.note,
        });
    }

    Ok(RecordedOperationalPayment {
        id: payment_id,
        doc_number: header.doc_number,
        kind: input.kind,
        direction,
        total,
        journal_entry_id: input.journal_entry_id,
        expense_id: input.expense_id,
        created_at: header.created_at,
        tenders: recorded_tenders,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payment_kind_direction_and_roundtrip_match_schema() {
        let cases = [
            (
                OperationalPaymentKind::SalePayment,
                "sale_payment",
                PaymentDirection::Inflow,
            ),
            (
                OperationalPaymentKind::PurchasePayment,
                "purchase_payment",
                PaymentDirection::Outflow,
            ),
            (
                OperationalPaymentKind::CustomerReceipt,
                "customer_receipt",
                PaymentDirection::Inflow,
            ),
            (
                OperationalPaymentKind::SupplierPayment,
                "supplier_payment",
                PaymentDirection::Outflow,
            ),
            (
                OperationalPaymentKind::CreditNoteRefund,
                "credit_note_refund",
                PaymentDirection::Outflow,
            ),
            (
                OperationalPaymentKind::PurchaseReturnRefund,
                "purchase_return_refund",
                PaymentDirection::Inflow,
            ),
            (
                OperationalPaymentKind::CustomerCreditRefund,
                "customer_credit_refund",
                PaymentDirection::Outflow,
            ),
            (
                OperationalPaymentKind::SupplierCreditRefund,
                "supplier_credit_refund",
                PaymentDirection::Inflow,
            ),
            (
                OperationalPaymentKind::ExpensePayment,
                "expense_payment",
                PaymentDirection::Outflow,
            ),
            (
                OperationalPaymentKind::EmployeePayment,
                "employee_payment",
                PaymentDirection::Outflow,
            ),
        ];

        for (kind, wire, expected_dir) in cases {
            assert_eq!(kind.as_str(), wire);
            assert_eq!(kind.to_string(), wire);
            assert_eq!(kind.direction(), expected_dir);
            assert_eq!(OperationalPaymentKind::try_from(wire), Ok(kind));
            assert_eq!(wire.parse::<OperationalPaymentKind>(), Ok(kind));
        }

        assert!(OperationalPaymentKind::try_from("expense").is_err());
        assert!(PaymentDirection::try_from("inflow") == Ok(PaymentDirection::Inflow));
        assert!(PaymentDirection::try_from("outflow") == Ok(PaymentDirection::Outflow));
        assert_eq!(PaymentDirection::Inflow.to_string(), "inflow");
        assert_eq!(PaymentDirection::Outflow.to_string(), "outflow");
        assert!(PaymentDirection::try_from("sideways").is_err());
    }

    #[test]
    fn reference_number_normalization_trims_blanks_and_enforces_max_len() {
        assert_eq!(MAX_REFERENCE_NUMBER_LEN, 120);
        assert_eq!(normalize_reference_number(None), Ok(None));
        assert_eq!(normalize_reference_number(Some("")), Ok(None));
        assert_eq!(normalize_reference_number(Some("   \t\n  ")), Ok(None));
        assert_eq!(
            normalize_reference_number(Some("  TRF-001-99  ")),
            Ok(Some("TRF-001-99".to_string()))
        );

        let exact = "ñ".repeat(MAX_REFERENCE_NUMBER_LEN);
        let padded = format!("  {exact}  ");
        assert_eq!(
            normalize_reference_number(Some(&padded)),
            Ok(Some(exact.clone()))
        );

        let too_long = "ñ".repeat(MAX_REFERENCE_NUMBER_LEN + 1);
        assert_eq!(
            normalize_reference_number(Some(&too_long)),
            Err(PaymentTextError::TooLong {
                field: "reference_number",
                max: MAX_REFERENCE_NUMBER_LEN,
            })
        );
    }

    #[test]
    fn tender_note_normalization_trims_blanks_and_enforces_max_len() {
        assert_eq!(MAX_TENDER_NOTE_LEN, 500);
        assert_eq!(normalize_tender_note(None), Ok(None));
        assert_eq!(normalize_tender_note(Some("")), Ok(None));
        assert_eq!(normalize_tender_note(Some("   ")), Ok(None));
        assert_eq!(
            normalize_tender_note(Some("  Wire transfer batch #4  ")),
            Ok(Some("Wire transfer batch #4".to_string()))
        );

        let exact = "a".repeat(MAX_TENDER_NOTE_LEN);
        let padded = format!("\n {exact} \t");
        assert_eq!(normalize_tender_note(Some(&padded)), Ok(Some(exact)));

        let too_long = "a".repeat(MAX_TENDER_NOTE_LEN + 1);
        assert_eq!(
            normalize_tender_note(Some(&too_long)),
            Err(PaymentTextError::TooLong {
                field: "note",
                max: MAX_TENDER_NOTE_LEN,
            })
        );
    }
}
