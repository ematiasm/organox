//! Supplier accounts data access backed by the unified double-entry ledger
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

    #[error("supplier not found")]
    SupplierNotFound,

    #[error("purchase not found")]
    PurchaseNotFound,

    #[error("account entry not found")]
    EntryNotFound,

    #[error("that purchase belongs to another supplier")]
    PurchaseOfAnotherSupplier,

    #[error("that purchase is not completed")]
    PurchaseNotChargeable,

    #[error("this purchase is already charged to the account")]
    AlreadyCharged,

    #[error("the amount must be positive")]
    NonPositiveAmount,

    #[error("the amount {amount} carries more than two decimals")]
    TooManyDecimals { amount: Decimal },

    #[error("the amount must be at most {max}")]
    AmountTooLarge { max: Decimal },

    #[error("the allocation of {requested} exceeds the {outstanding} this purchase still owes")]
    OutstandingExceeded {
        requested: Decimal,
        outstanding: Decimal,
    },

    #[error("the allocations ({allocated}) exceed the money paid ({paid})")]
    PaymentOverAllocated { allocated: Decimal, paid: Decimal },

    #[error("the refund of {requested} exceeds the {available} held in supplier credit")]
    CreditRefundExceedsCredit {
        requested: Decimal,
        available: Decimal,
    },

    #[error("that document is already recorded in the ledger")]
    AlreadyRecorded,

    #[error("the same purchase appears twice in one payment")]
    DuplicateAllocation { purchase_id: Uuid },

    #[error("the supplier account is busy, retry")]
    SupplierBusy,

    #[error("the supplier is deactivated")]
    SupplierInactive,

    #[error("the credit application disagreed with the ledger's own guards")]
    CreditApplicationBroken,

    #[error(transparent)]
    InvalidPaymentText(#[from] crate::payments::operational::PaymentTextError),
}

/// A supplier payment to record atomically as one balanced double-entry
/// journal entry plus its unified operational payment header and tender.
pub struct NewSupplierPayment<'a> {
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

/// The payment as recorded: its AP `payment` line id, its wallet `cash_leg`
/// line id (`wallet_movement_id`), its operational payment metadata, and every
/// purchase its allocations paid.
#[derive(Debug)]
pub struct RecordedSupplierPayment {
    pub entry_id: Uuid,
    pub wallet_movement_id: Uuid,
    pub operational_payment_id: Uuid,
    pub doc_number: i64,
    pub reference_number: Option<String>,
    pub allocated_purchase_ids: Vec<Uuid>,
}

/// An already-recorded supplier payment for idempotent replay.
pub struct ExistingSupplierPayment {
    pub entry_id: Uuid,
    pub wallet_movement_id: Uuid,
    pub operational_payment_id: Option<Uuid>,
    pub doc_number: Option<i64>,
    pub reference_number: Option<String>,
    pub idempotency_hash: Option<String>,
    pub purchase_ids: Vec<Uuid>,
}

/// A supplier credit refund to record atomically as one balanced double-entry
/// journal entry plus its unified operational payment header and tender.
pub struct NewSupplierCreditRefund<'a> {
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

/// The supplier credit refund as recorded: its AP `credit_refund` line id, its
/// wallet `cash_leg` line id (`wallet_movement_id`), its operational payment
/// metadata, and the post-refund account balances.
#[derive(Debug)]
pub struct RecordedSupplierCreditRefund {
    pub entry_id: Uuid,
    pub wallet_movement_id: Uuid,
    pub operational_payment_id: Uuid,
    pub doc_number: i64,
    pub reference_number: Option<String>,
    pub balances: crate::accounts::AccountBalances,
}

/// An already-recorded supplier credit refund for idempotent replay.
pub struct ExistingSupplierCreditRefund {
    pub entry_id: Uuid,
    pub wallet_movement_id: Uuid,
    pub operational_payment_id: Option<Uuid>,
    pub doc_number: Option<i64>,
    pub reference_number: Option<String>,
    pub idempotency_hash: Option<String>,
}
