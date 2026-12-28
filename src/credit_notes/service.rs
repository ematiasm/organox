//! Credit-note use cases.
//!
//! Rules that live here and nowhere else:
//!  * only a completed sale can be credited;
//!  * the reason is optional, and bounded when given;
//!  * a line is positive, precise to the column, and unique per product;
//!  * the total is calculated from the sale's own prices, never sent by the
//!    client.

use rust_decimal::Decimal;
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

use super::model::{
    CreatedCreditNote, CreditNoteDetail, CreditNoteSurplusMode, MAX_IDEMPOTENCY_KEY_LEN,
    MAX_REASON_LEN, ReturnLine,
};
use super::repository::{self, NewCreditNote, RepoError, SaleCreditSummary};
use super::reversals::{self, CreditNoteReversalError};
use crate::accounts::{IdempotencyKeyError, normalize_idempotency_key};
use crate::ledger::normalize_reversal_reason;

#[derive(Debug, thiserror::Error)]
pub enum CreditNotesError {
    #[error("sale not found")]
    SaleNotFound,

    #[error("the sale is not completed: only a charged sale can be credited")]
    SaleNotCreditable,

    #[error("a credit note needs at least one line")]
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

    #[error("the credit note total exceeds the allowed maximum")]
    TotalTooLarge,

    #[error("a product appears twice in the same credit note")]
    DuplicateProduct,

    #[error("the reason is longer than {MAX_REASON_LEN} characters")]
    ReasonTooLong,

    #[error("an idempotency key cannot be blank")]
    IdempotencyKeyMissing,

    #[error("the idempotency key is longer than {MAX_IDEMPOTENCY_KEY_LEN} characters")]
    IdempotencyKeyTooLong,

    #[error("the product is not a line of this sale")]
    ProductNotInSale,

    #[error("cannot return {requested} of {product_name}: only {available} left to return")]
    ExceedsReturnable {
        product_name: String,
        available: Decimal,
        requested: Decimal,
    },

    #[error(
        "the returns add up to {:.2} for a sale of {:.2}: only {:.2} is left to refund",
        already_refunded.saturating_add(*requested),
        sale_total,
        sale_total.saturating_sub(*already_refunded)
    )]
    RefundExceedsSale {
        sale_total: Decimal,
        already_refunded: Decimal,
        requested: Decimal,
    },

    #[error("customer credit surplus requires a sale with a customer")]
    CustomerRequiredForCredit,

    #[error(
        "the wallet refund of {requested:.2} exceeds the {available:.2} refundable through this sale's wallets; use customer_credit instead"
    )]
    InsufficientWalletRefundCapacity {
        requested: Decimal,
        available: Decimal,
    },

    #[error("internal credit-note error")]
    Internal(#[from] RepoError),

    #[error("the customer account is busy, retry")]
    CustomerBusy,

    #[error("credit note not found")]
    CreditNoteNotFound,

    #[error("zero-total credit notes have no ledger entry to reverse")]
    ZeroTotalNoLedgerEntry,

    #[error("the sale, product, or customer account is busy, retry")]
    ReversalBusy,

    #[error("this credit note has already been reversed")]
    AlreadyReversed,

    #[error("this idempotency key was already used with a different reversal payload")]
    IdempotencyConflict,

    #[error(
        "cannot reverse credit note because its credit has an active credit refund; reverse the credit refund first"
    )]
    DownstreamCreditRefundActive,

    #[error("insufficient stock for {product_name}: available {available}, requested {required}")]
    InsufficientStock {
        product_name: String,
        available: Decimal,
        required: Decimal,
    },

    #[error("{0}")]
    Validation(String),
}

impl From<CreditNoteReversalError> for CreditNotesError {
    fn from(err: CreditNoteReversalError) -> Self {
        match err {
            CreditNoteReversalError::NotFound => Self::CreditNoteNotFound,
            CreditNoteReversalError::ZeroTotalNoLedgerEntry => Self::ZeroTotalNoLedgerEntry,
            CreditNoteReversalError::Busy => Self::ReversalBusy,
            CreditNoteReversalError::AlreadyReversed => Self::AlreadyReversed,
            CreditNoteReversalError::IdempotencyConflict => Self::IdempotencyConflict,
            CreditNoteReversalError::DownstreamCreditRefundActive => {
                Self::DownstreamCreditRefundActive
            }
            CreditNoteReversalError::InsufficientStock {
                product_name,
                available,
                required,
            } => Self::InsufficientStock {
                product_name,
                available,
                required,
            },
            CreditNoteReversalError::Internal(repo) => map_repo_error(repo),
        }
    }
}

pub struct ReverseCreditNoteInput {
    pub reason: String,
    pub idempotency_key: Option<String>,
    pub actor_id: Uuid,
}

fn map_repo_error(err: RepoError) -> CreditNotesError {
    match err {
        RepoError::SaleNotFound => CreditNotesError::SaleNotFound,
        RepoError::CustomerBusy => CreditNotesError::CustomerBusy,
        RepoError::SaleNotCreditable => CreditNotesError::SaleNotCreditable,
        RepoError::ProductNotInSale { .. } => CreditNotesError::ProductNotInSale,
        RepoError::QuantityNotWhole { unit } => CreditNotesError::QuantityNotWhole { unit },
        RepoError::ExceedsReturnable {
            product_name,
            available,
            requested,
        } => CreditNotesError::ExceedsReturnable {
            product_name,
            available,
            requested,
        },
        RepoError::RefundExceedsSale {
            sale_total,
            already_refunded,
            requested,
        } => CreditNotesError::RefundExceedsSale {
            sale_total,
            already_refunded,
            requested,
        },
        RepoError::CustomerRequiredForCredit => CreditNotesError::CustomerRequiredForCredit,
        RepoError::InsufficientWalletRefundCapacity {
            requested,
            available,
        } => CreditNotesError::InsufficientWalletRefundCapacity {
            requested,
            available,
        },
        RepoError::TotalTooLarge => CreditNotesError::TotalTooLarge,
        RepoError::Database(sql) if crate::error::is_quantity_rule_violation(&sql) => {
            crate::error::log_quantity_rule_violation(&sql);
            CreditNotesError::QuantityRuleConflict
        }
        other => CreditNotesError::Internal(other),
    }
}

/// What has already been credited on a sale, for the return screen.
pub async fn for_sale(pool: &PgPool, sale_id: Uuid) -> Result<SaleCreditSummary, CreditNotesError> {
    repository::for_sale(pool, sale_id)
        .await
        .map_err(map_repo_error)?
        .ok_or(CreditNotesError::SaleNotFound)
}

/// Read a single credit note with its lines, refunds, and account effects.
pub async fn get_detail(
    pool: &PgPool,
    credit_note_id: Uuid,
) -> Result<CreditNoteDetail, CreditNotesError> {
    repository::find_credit_note(pool, credit_note_id)
        .await
        .map_err(map_repo_error)?
        .ok_or(CreditNotesError::CreditNoteNotFound)
}

/// Issue a credit note for a charged sale.
///
/// Validate before touching the database: the shape of the request is a client
/// error (422) and must cost no query. What only the database can answer —
/// whether the sale is charged, whether the product is a line of it, how much
/// is still returnable — is checked inside the transaction.
pub async fn create(
    pool: &PgPool,
    sale_id: Uuid,
    actor: Uuid,
    reason: &str,
    lines: &[ReturnLine],
) -> Result<CreatedCreditNote, CreditNotesError> {
    create_with_idempotency(pool, sale_id, actor, reason, lines, None).await
}

/// The same use case, with a caller-supplied key for safe retries.
///
/// The key is trimmed like the reason: whitespace is not an identity. A blank
/// key would make every retry collide on the same empty string.
pub async fn create_with_idempotency(
    pool: &PgPool,
    sale_id: Uuid,
    actor: Uuid,
    reason: &str,
    lines: &[ReturnLine],
    idempotency_key: Option<&str>,
) -> Result<CreatedCreditNote, CreditNotesError> {
    create_with_options(
        pool,
        sale_id,
        actor,
        reason,
        lines,
        CreditNoteSurplusMode::WalletRefund,
        idempotency_key,
    )
    .await
}

/// Issue a credit note with an explicit `surplus_mode` and optional
/// `idempotency_key`.
pub async fn create_with_options(
    pool: &PgPool,
    sale_id: Uuid,
    actor: Uuid,
    reason: &str,
    lines: &[ReturnLine],
    surplus_mode: CreditNoteSurplusMode,
    idempotency_key: Option<&str>,
) -> Result<CreatedCreditNote, CreditNotesError> {
    // The reason is optional: blank after trimming means none was given and
    // is stored as NULL, never as an empty string. Bounded when present.
    let reason = match reason.trim() {
        "" => None,
        trimmed => Some(trimmed),
    };
    let idempotency_key = idempotency_key.map(str::trim);

    if let Some(reason) = reason
        && reason.chars().count() > MAX_REASON_LEN
    {
        return Err(CreditNotesError::ReasonTooLong);
    }
    if let Some(key) = idempotency_key {
        if key.is_empty() {
            return Err(CreditNotesError::IdempotencyKeyMissing);
        }
        if key.chars().count() > MAX_IDEMPOTENCY_KEY_LEN {
            return Err(CreditNotesError::IdempotencyKeyTooLong);
        }
    }
    if lines.is_empty() {
        return Err(CreditNotesError::Empty);
    }

    let mut seen = HashSet::with_capacity(lines.len());
    for line in lines {
        if line.quantity <= Decimal::ZERO {
            return Err(CreditNotesError::QuantityNotPositive);
        }
        // Rejected, not silently rounded: `numeric(12,3)` cannot hold it and
        // returning 1.0004 as 1.000 would quietly change the request.
        if line.quantity.round_dp(3) != line.quantity {
            return Err(CreditNotesError::QuantityPrecision);
        }
        if line.quantity > crate::money::MAX_QUANTITY {
            return Err(CreditNotesError::QuantityTooLarge);
        }
        if !seen.insert(line.product_id) {
            return Err(CreditNotesError::DuplicateProduct);
        }
    }

    repository::create(
        pool,
        NewCreditNote {
            sale_id,
            surplus_mode,
            reason,
            lines,
            created_by: actor,
            idempotency_key,
        },
    )
    .await
    .map_err(map_repo_error)
}

/// Reverse a credit note via an auditable contra-entry and matching
/// `credit_note_reversal` stock movements after validating the operator reason
/// and optional idempotency key.
pub async fn reverse(
    pool: &PgPool,
    credit_note_id: Uuid,
    input: ReverseCreditNoteInput,
) -> Result<CreditNoteDetail, CreditNotesError> {
    let reason = normalize_reversal_reason(&input.reason)
        .map_err(|err| CreditNotesError::Validation(err.to_string()))?;
    let idempotency_key =
        normalize_idempotency_key(input.idempotency_key.as_deref()).map_err(|err| match err {
            IdempotencyKeyError::Missing => CreditNotesError::IdempotencyKeyMissing,
            IdempotencyKeyError::TooLong => CreditNotesError::IdempotencyKeyTooLong,
        })?;

    Ok(reversals::reverse_credit_note(
        pool,
        credit_note_id,
        &reason,
        idempotency_key,
        input.actor_id,
    )
    .await?)
}
