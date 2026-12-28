//! Purchase-return use cases and input validation.

use rust_decimal::Decimal;
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

use super::model::{
    CreatedPurchaseReturn, MAX_IDEMPOTENCY_KEY_LEN, MAX_REASON_LEN, PurchaseReturnDetail,
    ReturnLine, SurplusMode,
};
use super::repository::{self, NewPurchaseReturn, PurchaseReturnsSummary, RepoError};
use super::reversals::{self, PurchaseReturnReversalError};
use crate::accounts::{IdempotencyKeyError, normalize_idempotency_key};
use crate::ledger::normalize_reversal_reason;

#[derive(Debug, thiserror::Error)]
pub enum PurchaseReturnsError {
    #[error("purchase not found")]
    PurchaseNotFound,

    #[error("the purchase is not completed: only a completed purchase can be returned")]
    PurchaseNotReturnable,

    #[error("a purchase return needs at least one line")]
    Empty,

    #[error("the quantity must be greater than zero")]
    QuantityNotPositive,

    #[error("the quantity has more than 3 decimal places")]
    QuantityPrecision,

    #[error("the quantity exceeds the allowed maximum")]
    QuantityTooLarge,

    #[error("the quantity must be a whole number: this product is measured in {unit}")]
    QuantityNotWhole { unit: String },

    #[error("{}", crate::error::QUANTITY_RULE_CONFLICT_MESSAGE)]
    QuantityRuleConflict,

    #[error("the purchase return total exceeds the allowed maximum")]
    TotalTooLarge,

    #[error("a product appears twice in the same purchase return")]
    DuplicateProduct,

    #[error("the reason is longer than {MAX_REASON_LEN} characters")]
    ReasonTooLong,

    #[error("an idempotency key cannot be blank")]
    IdempotencyKeyMissing,

    #[error("the idempotency key is longer than {MAX_IDEMPOTENCY_KEY_LEN} characters")]
    IdempotencyKeyTooLong,

    #[error("the product is not a line of this purchase")]
    ProductNotInPurchase,

    #[error("cannot return {requested} of {product_name}: only {available} left to return")]
    ExceedsReturnable {
        product_name: String,
        available: Decimal,
        requested: Decimal,
    },

    #[error("insufficient stock for {product_name}: available {available}, requested {requested}")]
    InsufficientStock {
        product_name: String,
        available: Decimal,
        requested: Decimal,
    },

    #[error(
        "the returns add up to {:.2} for a purchase of {:.2}: only {:.2} is left to return",
        already_returned.saturating_add(*requested),
        purchase_total,
        purchase_total.saturating_sub(*already_returned)
    )]
    ReturnExceedsPurchase {
        purchase_total: Decimal,
        already_returned: Decimal,
        requested: Decimal,
    },

    #[error(
        "cannot refund {:.2} to wallets: only {:.2} remains refundable from wallet payments on this purchase (use supplier_credit instead)",
        requested,
        available
    )]
    InsufficientWalletRefundCapacity {
        requested: Decimal,
        available: Decimal,
    },

    #[error("cannot leave credit on account for an inactive supplier")]
    SupplierInactive,

    #[error("the supplier account is busy, retry")]
    SupplierBusy,

    #[error("purchase return not found")]
    PurchaseReturnNotFound,

    #[error("zero-total purchase returns have no ledger entry to reverse")]
    ZeroTotalNoLedgerEntry,

    #[error("the purchase, product, or supplier account is busy, retry")]
    ReversalBusy,

    #[error("this purchase return has already been reversed")]
    AlreadyReversed,

    #[error("this idempotency key was already used with a different reversal payload")]
    IdempotencyConflict,

    #[error(
        "cannot reverse purchase return because its credit has an active credit refund; reverse the credit refund first"
    )]
    DownstreamCreditRefundActive,

    #[error("{0}")]
    Validation(String),

    #[error("internal purchase-return error")]
    Internal(#[from] RepoError),
}

impl From<PurchaseReturnReversalError> for PurchaseReturnsError {
    fn from(err: PurchaseReturnReversalError) -> Self {
        match err {
            PurchaseReturnReversalError::NotFound => Self::PurchaseReturnNotFound,
            PurchaseReturnReversalError::ZeroTotalNoLedgerEntry => Self::ZeroTotalNoLedgerEntry,
            PurchaseReturnReversalError::Busy => Self::ReversalBusy,
            PurchaseReturnReversalError::AlreadyReversed => Self::AlreadyReversed,
            PurchaseReturnReversalError::IdempotencyConflict => Self::IdempotencyConflict,
            PurchaseReturnReversalError::DownstreamCreditRefundActive => {
                Self::DownstreamCreditRefundActive
            }
            PurchaseReturnReversalError::Internal(repo) => map_repo_error(repo),
        }
    }
}

pub struct ReversePurchaseReturnInput {
    pub reason: String,
    pub idempotency_key: Option<String>,
    pub actor_id: Uuid,
}

fn map_repo_error(err: RepoError) -> PurchaseReturnsError {
    match err {
        RepoError::PurchaseNotFound => PurchaseReturnsError::PurchaseNotFound,
        RepoError::PurchaseNotReturnable => PurchaseReturnsError::PurchaseNotReturnable,
        RepoError::SupplierBusy => PurchaseReturnsError::SupplierBusy,
        RepoError::SupplierInactive => PurchaseReturnsError::SupplierInactive,
        RepoError::ProductNotInPurchase { .. } => PurchaseReturnsError::ProductNotInPurchase,
        RepoError::QuantityNotWhole { unit } => PurchaseReturnsError::QuantityNotWhole { unit },
        RepoError::ExceedsReturnable {
            product_name,
            available,
            requested,
        } => PurchaseReturnsError::ExceedsReturnable {
            product_name,
            available,
            requested,
        },
        RepoError::InsufficientStock {
            product_name,
            available,
            requested,
        } => PurchaseReturnsError::InsufficientStock {
            product_name,
            available,
            requested,
        },
        RepoError::ReturnExceedsPurchase {
            purchase_total,
            already_returned,
            requested,
        } => PurchaseReturnsError::ReturnExceedsPurchase {
            purchase_total,
            already_returned,
            requested,
        },
        RepoError::InsufficientWalletRefundCapacity {
            requested,
            available,
        } => PurchaseReturnsError::InsufficientWalletRefundCapacity {
            requested,
            available,
        },
        RepoError::TotalTooLarge => PurchaseReturnsError::TotalTooLarge,
        RepoError::Database(sql) if crate::error::is_quantity_rule_violation(&sql) => {
            crate::error::log_quantity_rule_violation(&sql);
            PurchaseReturnsError::QuantityRuleConflict
        }
        other => PurchaseReturnsError::Internal(other),
    }
}

pub async fn for_purchase(
    pool: &PgPool,
    purchase_id: Uuid,
) -> Result<PurchaseReturnsSummary, PurchaseReturnsError> {
    repository::for_purchase(pool, purchase_id)
        .await
        .map_err(map_repo_error)?
        .ok_or(PurchaseReturnsError::PurchaseNotFound)
}

/// Read a single purchase return with its lines, refunds, and account effects.
pub async fn get_detail(
    pool: &PgPool,
    purchase_return_id: Uuid,
) -> Result<PurchaseReturnDetail, PurchaseReturnsError> {
    repository::find_purchase_return(pool, purchase_return_id)
        .await
        .map_err(map_repo_error)?
        .ok_or(PurchaseReturnsError::PurchaseReturnNotFound)
}

pub struct CreatePurchaseReturnInput<'a> {
    pub purchase_id: Uuid,
    pub actor: Uuid,
    pub reason: &'a str,
    pub lines: &'a [ReturnLine],
    pub surplus_mode: SurplusMode,
    pub idempotency_key: Option<&'a str>,
}

pub async fn create(
    pool: &PgPool,
    input: CreatePurchaseReturnInput<'_>,
) -> Result<CreatedPurchaseReturn, PurchaseReturnsError> {
    // The reason is optional: blank after trimming means none was given and
    // is stored as NULL, never as an empty string. Bounded when present.
    let reason = match input.reason.trim() {
        "" => None,
        trimmed => Some(trimmed),
    };
    let idempotency_key = input.idempotency_key.map(str::trim);

    if let Some(reason) = reason
        && reason.chars().count() > MAX_REASON_LEN
    {
        return Err(PurchaseReturnsError::ReasonTooLong);
    }
    if let Some(key) = idempotency_key {
        if key.is_empty() {
            return Err(PurchaseReturnsError::IdempotencyKeyMissing);
        }
        if key.chars().count() > MAX_IDEMPOTENCY_KEY_LEN {
            return Err(PurchaseReturnsError::IdempotencyKeyTooLong);
        }
    }
    if input.lines.is_empty() {
        return Err(PurchaseReturnsError::Empty);
    }

    let mut seen = HashSet::with_capacity(input.lines.len());
    for line in input.lines {
        if line.quantity <= Decimal::ZERO {
            return Err(PurchaseReturnsError::QuantityNotPositive);
        }
        if line.quantity.round_dp(3) != line.quantity {
            return Err(PurchaseReturnsError::QuantityPrecision);
        }
        if line.quantity > crate::money::MAX_QUANTITY {
            return Err(PurchaseReturnsError::QuantityTooLarge);
        }
        if !seen.insert(line.product_id) {
            return Err(PurchaseReturnsError::DuplicateProduct);
        }
    }

    repository::create(
        pool,
        NewPurchaseReturn {
            purchase_id: input.purchase_id,
            reason,
            lines: input.lines,
            surplus_mode: input.surplus_mode,
            created_by: input.actor,
            idempotency_key,
        },
    )
    .await
    .map_err(map_repo_error)
}

/// Reverse a purchase return via an auditable contra-entry and matching
/// `purchase_return_reversal` stock movements after validating the operator
/// reason and optional idempotency key.
pub async fn reverse(
    pool: &PgPool,
    purchase_return_id: Uuid,
    input: ReversePurchaseReturnInput,
) -> Result<PurchaseReturnDetail, PurchaseReturnsError> {
    let reason = normalize_reversal_reason(&input.reason)
        .map_err(|err| PurchaseReturnsError::Validation(err.to_string()))?;
    let idempotency_key =
        normalize_idempotency_key(input.idempotency_key.as_deref()).map_err(|err| match err {
            IdempotencyKeyError::Missing => PurchaseReturnsError::IdempotencyKeyMissing,
            IdempotencyKeyError::TooLong => PurchaseReturnsError::IdempotencyKeyTooLong,
        })?;

    Ok(reversals::reverse_purchase_return(
        pool,
        purchase_return_id,
        &reason,
        idempotency_key,
        input.actor_id,
    )
    .await?)
}
