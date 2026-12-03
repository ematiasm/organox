//! Money and idempotency-key rules every account writer enforces.

use rust_decimal::Decimal;

use super::errors::{AmountError, IdempotencyKeyError};

/// Longest accepted idempotency key, in characters after trimming.
///
/// One constant for every module that accepts a key, so the cap can never
/// disagree between two endpoints of the same ledger.
pub const MAX_IDEMPOTENCY_KEY_LEN: usize = 100;

/// An amount a money writer accepts: positive, no finer than cents, and at
/// most [`crate::money::MAX_AMOUNT`]. The column is `numeric(14, 2)`, so
/// Postgres would silently round a third decimal instead of rejecting it —
/// and a ledger that rounds what the operator typed is a ledger nobody can
/// audit.
///
/// The checks run in published precedence order: sign, then precision, then
/// column magnitude. Both account services and both account repositories
/// enforce exactly this; each maps [`AmountError`] to its own error type so
/// the message and HTTP status stay what they always were.
pub fn validate_amount(amount: Decimal) -> Result<(), AmountError> {
    if amount <= Decimal::ZERO {
        return Err(AmountError::NonPositive);
    }
    if amount.round_dp(2) != amount {
        return Err(AmountError::TooManyDecimals { amount });
    }
    if amount > crate::money::MAX_AMOUNT {
        return Err(AmountError::TooLarge {
            max: crate::money::MAX_AMOUNT,
        });
    }
    Ok(())
}

/// Validate and trim an optional idempotency key: whitespace is not an
/// identity, blank strings are refused, and the cap counts trimmed
/// characters. Every keyed account endpoint enforces exactly this.
pub fn normalize_idempotency_key(raw: Option<&str>) -> Result<Option<&str>, IdempotencyKeyError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(IdempotencyKeyError::Missing);
    }
    if trimmed.chars().count() > MAX_IDEMPOTENCY_KEY_LEN {
        return Err(IdempotencyKeyError::TooLong);
    }
    Ok(Some(trimmed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn amounts_must_be_positive_cents_within_the_column_ceiling() {
        assert_eq!(validate_amount(dec!(0.01)), Ok(()));
        assert_eq!(validate_amount(crate::money::MAX_AMOUNT), Ok(()));
        assert_eq!(validate_amount(dec!(0.00)), Err(AmountError::NonPositive));
        assert_eq!(validate_amount(dec!(-5.00)), Err(AmountError::NonPositive));
        assert_eq!(
            validate_amount(dec!(1.234)),
            Err(AmountError::TooManyDecimals {
                amount: dec!(1.234)
            })
        );
        assert_eq!(
            validate_amount(crate::money::MAX_AMOUNT + dec!(0.01)),
            Err(AmountError::TooLarge {
                max: crate::money::MAX_AMOUNT
            })
        );
    }

    #[test]
    fn idempotency_keys_are_trimmed_blank_refused_and_length_capped() {
        assert_eq!(normalize_idempotency_key(None), Ok(None));
        assert_eq!(
            normalize_idempotency_key(Some(" key-1 ")),
            Ok(Some("key-1"))
        );
        assert_eq!(
            normalize_idempotency_key(Some("")),
            Err(IdempotencyKeyError::Missing)
        );
        assert_eq!(
            normalize_idempotency_key(Some("   ")),
            Err(IdempotencyKeyError::Missing)
        );

        let at_cap = "a".repeat(MAX_IDEMPOTENCY_KEY_LEN);
        assert_eq!(
            normalize_idempotency_key(Some(at_cap.as_str())),
            Ok(Some(at_cap.as_str()))
        );
        let too_long = "a".repeat(MAX_IDEMPOTENCY_KEY_LEN + 1);
        assert_eq!(
            normalize_idempotency_key(Some(too_long.as_str())),
            Err(IdempotencyKeyError::TooLong)
        );
    }
}
