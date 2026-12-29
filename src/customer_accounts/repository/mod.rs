//! Customer accounts data access backed by the unified double-entry ledger
//! (ADR 0015).

mod reads;
mod writes;

pub use reads::*;
pub use writes::*;

use rust_decimal::Decimal;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),

    #[error("customer not found")]
    CustomerNotFound,

    #[error("sale not found")]
    SaleNotFound,

    #[error("account entry not found")]
    EntryNotFound,

    #[error("that sale belongs to another customer")]
    SaleOfAnotherCustomer,

    #[error("that sale is not completed")]
    SaleNotChargeable,

    #[error("this sale is already charged to the account")]
    AlreadyCharged,

    #[error("the amount must be positive")]
    NonPositiveAmount,

    #[error("the amount {amount} carries more than two decimals")]
    TooManyDecimals { amount: Decimal },

    #[error("the amount must be at most {max}")]
    AmountTooLarge { max: Decimal },

    #[error("the allocation of {requested} exceeds the {outstanding} this sale still owes")]
    OutstandingExceeded {
        requested: Decimal,
        outstanding: Decimal,
    },

    #[error("the allocations ({allocated}) exceed the money the receipt collected ({collected})")]
    ReceiptOverAllocated {
        allocated: Decimal,
        collected: Decimal,
    },

    #[error("the refund of {requested} exceeds the {available} the customer holds in credit")]
    CreditRefundExceedsCredit {
        requested: Decimal,
        available: Decimal,
    },

    #[error("that document is already recorded in the ledger")]
    AlreadyRecorded,

    #[error("the same sale appears twice in one receipt")]
    DuplicateAllocation { sale_id: Uuid },

    #[error("the customer account is busy, retry")]
    CustomerBusy,

    #[error("the customer is deactivated")]
    CustomerInactive,

    #[error("the account would reach {requested} and only {available} is available")]
    CreditLimitExceeded {
        requested: Decimal,
        available: Decimal,
    },

    #[error("the credit application disagreed with the ledger's own guards")]
    CreditApplicationBroken,

    #[error(transparent)]
    InvalidPaymentText(#[from] crate::payments::operational::PaymentTextError),
}

/// A collection to record atomically as one balanced double-entry journal entry
/// plus its unified operational payment header and tender.
pub struct NewReceipt<'a> {
    pub wallet_id: Uuid,
    pub wallet_account_id: Uuid,
    pub payment_method_id: Uuid,
    pub amount: Decimal,
    pub allocations: &'a [(Uuid, Decimal)],
    pub idempotency_key: Option<&'a str>,
    pub idempotency_hash: Option<&'a str>,
    pub reference_number: Option<&'a str>,
    pub note: Option<&'a str>,
    pub created_by: Uuid,
}

/// The receipt as recorded: its AR `payment` line id, its wallet `cash_leg`
/// line id (`wallet_movement_id`), its operational payment metadata, and every
/// sale its allocations paid.
#[derive(Debug)]
pub struct RecordedReceipt {
    pub entry_id: Uuid,
    /// The AR `payment` `journal_lines.id`.
    pub payment_line_id: Uuid,
    pub wallet_movement_id: Uuid,
    pub operational_payment_id: Uuid,
    pub doc_number: i64,
    pub reference_number: Option<String>,
    pub allocated_sale_ids: Vec<Uuid>,
}

/// An already-recorded receipt for idempotent replay.
pub struct ExistingReceipt {
    pub entry_id: Uuid,
    pub wallet_movement_id: Uuid,
    pub operational_payment_id: Option<Uuid>,
    pub doc_number: Option<i64>,
    pub reference_number: Option<String>,
    pub idempotency_hash: Option<String>,
    pub sale_ids: Vec<Uuid>,
}

/// A credit refund to record atomically as one balanced double-entry journal
/// entry plus its unified operational payment header and tender.
pub struct NewCreditRefund<'a> {
    pub wallet_id: Uuid,
    pub wallet_account_id: Uuid,
    pub payment_method_id: Uuid,
    pub amount: Decimal,
    pub idempotency_key: Option<&'a str>,
    pub idempotency_hash: Option<&'a str>,
    pub reference_number: Option<&'a str>,
    pub note: Option<&'a str>,
    pub created_by: Uuid,
}

/// The credit refund as recorded: its AR `credit_refund` line id, its wallet
/// `cash_leg` line id (`wallet_movement_id`), its operational payment metadata,
/// and the post-refund account balances.
#[derive(Debug)]
pub struct RecordedCreditRefund {
    pub entry_id: Uuid,
    pub wallet_movement_id: Uuid,
    pub operational_payment_id: Uuid,
    pub doc_number: i64,
    pub reference_number: Option<String>,
    pub balances: crate::accounts::AccountBalances,
}

/// An already-recorded credit refund for idempotent replay.
pub struct ExistingCreditRefund {
    pub entry_id: Uuid,
    pub wallet_movement_id: Uuid,
    pub operational_payment_id: Option<Uuid>,
    pub doc_number: Option<i64>,
    pub reference_number: Option<String>,
    pub idempotency_hash: Option<String>,
}
