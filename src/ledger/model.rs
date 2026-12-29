//! Core domain types for the unified double-entry sub-ledger (ADR 0015).

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::{Uuid, uuid};

/// Seeded system control account: sales revenue (normal side: credit).
pub const SALES_REVENUE_ACCOUNT_ID: Uuid = uuid!("00000000-0000-4000-8000-000000000001");

/// Seeded system control account: purchases / merchandise cost (normal side: debit).
pub const PURCHASES_COST_ACCOUNT_ID: Uuid = uuid!("00000000-0000-4000-8000-000000000002");

/// Seeded system control account: operating expenses (normal side: debit).
pub const OPERATING_EXPENSES_ACCOUNT_ID: Uuid = uuid!("00000000-0000-4000-8000-000000000003");

/// Seeded system control account: manual wallet adjustments (normal side: credit).
pub const MANUAL_ADJUSTMENTS_ACCOUNT_ID: Uuid = uuid!("00000000-0000-4000-8000-000000000004");

/// Seeded system control account: expenses payable (normal side: credit).
pub const EXPENSES_PAYABLE_ACCOUNT_ID: Uuid = uuid!("00000000-0000-4000-8000-000000000005");

/// Seeded system control account: payroll expenses (normal side: debit).
pub const PAYROLL_EXPENSES_ACCOUNT_ID: Uuid = uuid!("00000000-0000-4000-8000-000000000006");

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, utoipa::ToSchema,
)]
#[sqlx(type_name = "ledger_account_kind", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum LedgerAccountKind {
    Wallet,
    CustomerAr,
    SupplierAp,
    Revenue,
    Purchases,
    Expense,
    Adjustment,
    ExpensePayable,
    EmployeeAp,
}

impl LedgerAccountKind {
    pub fn normal_side(self) -> PostingSide {
        match self {
            Self::Wallet | Self::CustomerAr | Self::Purchases | Self::Expense => PostingSide::Debit,
            Self::SupplierAp | Self::Revenue | Self::Adjustment | Self::ExpensePayable => {
                PostingSide::Credit
            }
            Self::EmployeeAp => PostingSide::Credit,
        }
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, utoipa::ToSchema,
)]
#[sqlx(type_name = "posting_side", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum PostingSide {
    Debit,
    Credit,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, utoipa::ToSchema,
)]
#[sqlx(type_name = "journal_entry_type", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum JournalEntryType {
    SaleCompletion,
    PurchaseCompletion,
    Receipt,
    Payment,
    CreditNote,
    DebitNote,
    PurchaseReturn,
    CreditRefund,
    Expense,
    Payroll,
    WalletAdjustment,
    Reversal,
}

impl JournalEntryType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SaleCompletion => "sale_completion",
            Self::PurchaseCompletion => "purchase_completion",
            Self::Receipt => "receipt",
            Self::Payment => "payment",
            Self::CreditNote => "credit_note",
            Self::DebitNote => "debit_note",
            Self::PurchaseReturn => "purchase_return",
            Self::CreditRefund => "credit_refund",
            Self::Expense => "expense",
            Self::Payroll => "payroll",
            Self::WalletAdjustment => "wallet_adjustment",
            Self::Reversal => "reversal",
        }
    }
}

impl fmt::Display for JournalEntryType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for JournalEntryType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "sale_completion" => Ok(Self::SaleCompletion),
            "purchase_completion" => Ok(Self::PurchaseCompletion),
            "receipt" => Ok(Self::Receipt),
            "payment" => Ok(Self::Payment),
            "credit_note" => Ok(Self::CreditNote),
            "debit_note" => Ok(Self::DebitNote),
            "purchase_return" => Ok(Self::PurchaseReturn),
            "credit_refund" => Ok(Self::CreditRefund),
            "expense" => Ok(Self::Expense),
            "payroll" => Ok(Self::Payroll),
            "wallet_adjustment" => Ok(Self::WalletAdjustment),
            "reversal" => Ok(Self::Reversal),
            other => Err(format!("invalid journal entry type {other:?}")),
        }
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, utoipa::ToSchema,
)]
#[sqlx(type_name = "journal_line_kind", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum JournalLineKind {
    Charge,
    Payment,
    ReturnCredit,
    ReturnRefund,
    PriceCredit,
    CreditRefund,
    CashLeg,
    RevenueLeg,
    PurchasesLeg,
    ExpenseLeg,
    AdjustmentLeg,
    ReversalLeg,
}

impl JournalLineKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Charge => "charge",
            Self::Payment => "payment",
            Self::ReturnCredit => "return_credit",
            Self::ReturnRefund => "return_refund",
            Self::PriceCredit => "price_credit",
            Self::CreditRefund => "credit_refund",
            Self::CashLeg => "cash_leg",
            Self::RevenueLeg => "revenue_leg",
            Self::PurchasesLeg => "purchases_leg",
            Self::ExpenseLeg => "expense_leg",
            Self::AdjustmentLeg => "adjustment_leg",
            Self::ReversalLeg => "reversal_leg",
        }
    }
}

impl fmt::Display for JournalLineKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for JournalLineKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "charge" => Ok(Self::Charge),
            "payment" => Ok(Self::Payment),
            "return_credit" => Ok(Self::ReturnCredit),
            "return_refund" => Ok(Self::ReturnRefund),
            "price_credit" => Ok(Self::PriceCredit),
            "credit_refund" => Ok(Self::CreditRefund),
            "cash_leg" => Ok(Self::CashLeg),
            "revenue_leg" => Ok(Self::RevenueLeg),
            "purchases_leg" => Ok(Self::PurchasesLeg),
            "expense_leg" => Ok(Self::ExpenseLeg),
            "adjustment_leg" => Ok(Self::AdjustmentLeg),
            "reversal_leg" => Ok(Self::ReversalLeg),
            other => Err(format!("invalid journal line kind {other:?}")),
        }
    }
}

/// Typed document source for a journal entry; at most one document per entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalEntrySource {
    None,
    Sale(Uuid),
    Purchase(Uuid),
    CreditNote(Uuid),
    DebitNote(Uuid),
    PurchaseReturn(Uuid),
    Expense(Uuid),
    PayrollSettlement(Uuid),
}

/// One active open `charge` line on a sale's customer AR account, covering
/// both the original sale charge and any linked active debit-note charges.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct OpenChargeLine {
    pub line_id: Uuid,
    pub entry_id: Uuid,
    pub entry_type: JournalEntryType,
    pub debit_note_id: Option<Uuid>,
    pub charged: Decimal,
    pub allocated: Decimal,
    pub outstanding: Decimal,
    pub seq: i64,
    pub line_no: i16,
}

/// Proof that the active database transaction holds the advisory lock for one
/// `ledger_accounts.id`. Private constructor forces callers through
/// [`super::lock_account`].
#[derive(Debug)]
pub struct AccountLock {
    account_id: Uuid,
}

impl AccountLock {
    pub(crate) fn new(account_id: Uuid) -> Self {
        Self { account_id }
    }

    pub fn account_id(&self) -> Uuid {
        self.account_id
    }
}

/// One posting line inside a [`NewJournalEntry`].
#[derive(Debug, Clone)]
pub struct NewJournalLine {
    pub id: Uuid,
    pub account_id: Uuid,
    pub line_kind: JournalLineKind,
    pub debit: Decimal,
    pub credit: Decimal,
    pub payment_method_id: Option<Uuid>,
    pub counterpart_line_id: Option<Uuid>,
}

impl NewJournalLine {
    pub fn debit(account_id: Uuid, line_kind: JournalLineKind, amount: Decimal) -> Self {
        Self {
            id: Uuid::now_v7(),
            account_id,
            line_kind,
            debit: amount,
            credit: Decimal::ZERO,
            payment_method_id: None,
            counterpart_line_id: None,
        }
    }

    pub fn credit(account_id: Uuid, line_kind: JournalLineKind, amount: Decimal) -> Self {
        Self {
            id: Uuid::now_v7(),
            account_id,
            line_kind,
            debit: Decimal::ZERO,
            credit: amount,
            payment_method_id: None,
            counterpart_line_id: None,
        }
    }

    pub fn with_payment_method(mut self, payment_method_id: Option<Uuid>) -> Self {
        self.payment_method_id = payment_method_id;
        self
    }

    pub fn with_counterpart(mut self, counterpart_line_id: Uuid) -> Self {
        self.counterpart_line_id = Some(counterpart_line_id);
        self
    }
}

/// Header and lines for one atomic double-entry journal posting.
#[derive(Debug, Clone)]
pub struct NewJournalEntry<'a> {
    pub id: Uuid,
    pub entry_type: JournalEntryType,
    pub source: JournalEntrySource,
    pub reverses_entry_id: Option<Uuid>,
    pub idempotency_scope: Option<Uuid>,
    pub idempotency_key: Option<&'a str>,
    pub idempotency_hash: Option<&'a str>,
    pub note: Option<&'a str>,
    pub created_by: Uuid,
    pub lines: Vec<NewJournalLine>,
}

/// Metadata returned when a journal entry is persisted.
#[derive(Debug, Clone)]
pub struct PostedEntry {
    pub id: Uuid,
    pub seq: i64,
    pub posted_at: DateTime<Utc>,
}

/// One append-only allocation matching a credit source line to a charge or
/// refund target line on the same AR/AP ledger account.
#[derive(Debug, Clone, Copy)]
pub struct NewAllocation {
    pub source_line_id: Uuid,
    pub target_line_id: Uuid,
    pub amount: Decimal,
}

/// Existing journal entry matched by scoped idempotency key.
#[derive(Debug, Clone)]
pub struct IdempotentEntry {
    pub id: Uuid,
    pub seq: i64,
    pub idempotency_hash: Option<String>,
}

/// Input for posting a 1:1 mirrored contra-entry reversal of an existing
/// journal entry via [`super::post_reversal`].
#[derive(Debug, Clone)]
pub struct NewReversal<'a> {
    pub reverses_entry_id: Uuid,
    pub idempotency_scope: Option<Uuid>,
    pub idempotency_key: Option<&'a str>,
    pub idempotency_hash: Option<&'a str>,
    pub note: Option<&'a str>,
    pub created_by: Uuid,
}

/// Outcome of [`super::post_reversal`], distinguishing a newly posted reversal
/// from an idempotent replay of an identical earlier request.
#[derive(Debug, Clone)]
pub struct ReversalOutcome {
    pub entry: PostedEntry,
    pub replayed: bool,
}

/// Domain errors returned by [`super::post_reversal`].
#[derive(Debug, thiserror::Error)]
pub enum ReversalError {
    #[error("journal entry {0} was not found")]
    TargetNotFound(Uuid),

    #[error("journal entry {0} is itself a reversal and cannot be reversed")]
    TargetIsReversal(Uuid),

    #[error("journal entry {0} has already been reversed")]
    AlreadyReversed(Uuid),

    #[error("idempotency key was already used with a different reversal payload")]
    IdempotencyConflict,

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

impl From<ReversalError> for crate::error::AppError {
    fn from(err: ReversalError) -> Self {
        match err {
            ReversalError::TargetNotFound(_) => Self::NotFound,
            ReversalError::TargetIsReversal(_) => {
                Self::Conflict("a reversal entry cannot be reversed".into())
            }
            ReversalError::AlreadyReversed(_) => {
                Self::Conflict("this entry has already been reversed".into())
            }
            ReversalError::IdempotencyConflict => Self::Conflict(
                "the idempotency key was already used with a different reversal request".into(),
            ),
            ReversalError::Database(db_err) => {
                tracing::error!(error = %db_err, "database error while posting reversal");
                Self::Internal("could not post reversal".into())
            }
        }
    }
}

/// Derived balances for one AR or AP account, read from `ledger_party_balances`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartyBalance {
    pub balance: Decimal,
    pub charged_total: Decimal,
    pub credited_total: Decimal,
    pub outstanding_total: Decimal,
    pub available_credit: Decimal,
}

/// One account-kind aggregate row in the trial balance report.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct TrialBalanceAccountRow {
    pub kind: LedgerAccountKind,
    #[schema(value_type = String)]
    pub total_debit: Decimal,
    #[schema(value_type = String)]
    pub total_credit: Decimal,
}

/// Global double-entry trial balance proving `total_debit == total_credit`.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct TrialBalanceReport {
    #[schema(value_type = String)]
    pub total_debit: Decimal,
    #[schema(value_type = String)]
    pub total_credit: Decimal,
    pub is_balanced: bool,
    pub accounts: Vec<TrialBalanceAccountRow>,
}

/// Longest accepted reversal reason, in characters after trimming.
pub const MAX_REVERSAL_REASON_LEN: usize = crate::text::MAX_NOTE_LEN;

/// Validation error for an operator-supplied contra-entry reversal reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReversalReasonError {
    #[error("a reversal reason is required")]
    Missing,

    #[error("the reversal reason must be at most {MAX_REVERSAL_REASON_LEN} characters")]
    TooLong,
}

/// Trim and validate a required reversal reason.
///
/// Blank or whitespace-only values are rejected; values longer than
/// [`MAX_REVERSAL_REASON_LEN`] trimmed characters are rejected.
pub fn normalize_reversal_reason(raw: &str) -> Result<String, ReversalReasonError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ReversalReasonError::Missing);
    }
    if trimmed.chars().count() > MAX_REVERSAL_REASON_LEN {
        return Err(ReversalReasonError::TooLong);
    }
    Ok(trimmed.to_string())
}

/// Canonical SHA-256 fingerprint for a contra-entry reversal request, stored
/// alongside `idempotency_key` so retries with a different reason or target
/// entry are rejected with `409 Conflict` instead of silently replayed.
pub fn reversal_idempotency_hash(reverses_entry_id: Uuid, reason: &str) -> String {
    let canonical = serde_json::json!({
        "reason": reason.trim(),
        "reverses_entry_id": reverses_entry_id.to_string(),
    })
    .to_string();
    let digest = Sha256::digest(canonical.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversal_reason_is_required_trimmed_and_length_capped() {
        assert_eq!(
            normalize_reversal_reason(""),
            Err(ReversalReasonError::Missing)
        );
        assert_eq!(
            normalize_reversal_reason("   \t\n "),
            Err(ReversalReasonError::Missing)
        );
        assert_eq!(
            normalize_reversal_reason("  Duplicate receipt  "),
            Ok("Duplicate receipt".to_string())
        );

        let exact = "ñ".repeat(MAX_REVERSAL_REASON_LEN);
        let padded = format!("  {exact}  ");
        assert_eq!(normalize_reversal_reason(&padded), Ok(exact));

        let too_long = "ñ".repeat(MAX_REVERSAL_REASON_LEN + 1);
        assert_eq!(
            normalize_reversal_reason(&too_long),
            Err(ReversalReasonError::TooLong)
        );
    }

    #[test]
    fn reversal_idempotency_hash_is_deterministic_and_sensitive_to_reason_and_target() {
        let entry_a = uuid!("01900000-0000-7000-8000-000000000001");
        let entry_b = uuid!("01900000-0000-7000-8000-000000000002");

        let h1 = reversal_idempotency_hash(entry_a, "Wrong amount");
        let h2 = reversal_idempotency_hash(entry_a, "  Wrong amount  ");
        let h3 = reversal_idempotency_hash(entry_a, "Different reason");
        let h4 = reversal_idempotency_hash(entry_b, "Wrong amount");

        assert_eq!(h1.len(), 64);
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);
        assert_ne!(h1, h4);
    }
}
