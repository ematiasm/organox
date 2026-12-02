//! Entity-neutral rejections shared by both account ledgers.
//!
//! These are deliberately not the errors an API answers with. Each ledger
//! maps them to its own variants so every user-visible message stays exactly
//! the sentence it always was; the variants below carry only the facts a
//! message needs (the amount, the ceiling), never the wording.

use rust_decimal::Decimal;

/// Why an amount failed the shared money rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmountError {
    /// Zero or negative.
    NonPositive,
    /// Finer than cents; the column would silently round it.
    TooManyDecimals { amount: Decimal },
    /// Above the money column's ceiling.
    TooLarge { max: Decimal },
}

/// Why an optional idempotency key was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdempotencyKeyError {
    /// Blank after trimming: whitespace is not an identity.
    Missing,
    /// Longer than [`super::MAX_IDEMPOTENCY_KEY_LEN`] characters after
    /// trimming.
    TooLong,
}

/// Why a pure allocation planner could not produce a plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanError {
    /// A share the planner produced broke the money rules.
    Amount(AmountError),
    /// The unapplied entries could not cover the request: the caps derived
    /// from the locked snapshot disagreed with the ledger's own invariants.
    Uncovered,
}
