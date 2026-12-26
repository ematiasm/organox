//! Input validation for the payroll module.

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::expenses::validation as expense_validation;
use crate::money::MAX_AMOUNT;
use crate::text::MAX_NOTE_LEN;

/// Longest payroll settlement item label accepted.
pub const MAX_PAYROLL_ITEM_LABEL_LEN: usize = 200;

/// Maximum number of upfront tenders accepted on one payroll settlement.
pub const MAX_PAYROLL_SETTLEMENT_TENDERS: usize = 20;

/// Validate a base salary: non-negative, at most two decimal places, and
/// within the storage ceiling.
pub fn validate_base_salary(value: Decimal) -> Result<(), ValidationError> {
    if value < Decimal::ZERO {
        return Err(ValidationError::BaseSalaryNegative);
    }
    if value.round_dp(2) != value {
        return Err(ValidationError::BaseSalaryPrecision);
    }
    if value > MAX_AMOUNT {
        return Err(ValidationError::BaseSalaryTooLarge);
    }
    Ok(())
}

/// Trim an optional payroll note, treating blank as `None`, rejecting
/// control/format/line-separator characters, and enforcing [`MAX_NOTE_LEN`].
pub fn validate_note(raw: Option<&str>) -> Result<Option<String>, ValidationError> {
    expense_validation::validate_optional_text("note", raw, Some(MAX_NOTE_LEN))
        .map_err(ValidationError::from)
}

/// Validate a required payroll void reason: trimmed, non-blank, no
/// control/format characters, and at most [`MAX_NOTE_LEN`] characters.
pub fn validate_void_reason(raw: &str) -> Result<String, ValidationError> {
    expense_validation::validate_required_text("reason", raw, Some(MAX_NOTE_LEN))
        .map_err(ValidationError::from)
}

/// Validate a settlement pay period: `period_end` must not precede `period_start`.
pub fn validate_period(
    period_start: NaiveDate,
    period_end: NaiveDate,
) -> Result<(), ValidationError> {
    if period_end < period_start {
        return Err(ValidationError::PeriodEndBeforeStart);
    }
    Ok(())
}

/// Validate a settlement base amount: non-negative, at most two decimal places,
/// and within the storage ceiling.
pub fn validate_settlement_base_amount(value: Decimal) -> Result<(), ValidationError> {
    if value < Decimal::ZERO {
        return Err(ValidationError::BaseAmountNegative);
    }
    if value.round_dp(2) != value {
        return Err(ValidationError::BaseAmountPrecision);
    }
    if value > MAX_AMOUNT {
        return Err(ValidationError::BaseAmountTooLarge);
    }
    Ok(())
}

/// Validate a settlement item label: trimmed, non-blank, no control/format
/// characters, and at most [`MAX_PAYROLL_ITEM_LABEL_LEN`] characters.
pub fn validate_item_label(raw: &str) -> Result<String, ValidationError> {
    expense_validation::validate_required_text("label", raw, Some(MAX_PAYROLL_ITEM_LABEL_LEN))
        .map_err(ValidationError::from)
}

/// Validate a settlement item amount: positive, at most two decimal places,
/// and within the storage ceiling.
pub fn validate_item_amount(value: Decimal) -> Result<(), ValidationError> {
    if value <= Decimal::ZERO {
        return Err(ValidationError::ItemAmountNotPositive);
    }
    if value.round_dp(2) != value {
        return Err(ValidationError::ItemAmountPrecision);
    }
    if value > MAX_AMOUNT {
        return Err(ValidationError::ItemAmountTooLarge);
    }
    Ok(())
}

/// Validate the computed settlement net total: strictly positive and within
/// the storage ceiling.
pub fn validate_net_total(value: Decimal) -> Result<(), ValidationError> {
    if value <= Decimal::ZERO {
        return Err(ValidationError::NetTotalNotPositive);
    }
    if value > MAX_AMOUNT {
        return Err(ValidationError::TotalsTooLarge);
    }
    Ok(())
}

/// Validate the number of upfront tenders on a payroll settlement.
pub fn validate_settlement_tender_count(count: usize) -> Result<(), ValidationError> {
    if count > MAX_PAYROLL_SETTLEMENT_TENDERS {
        return Err(ValidationError::TooManyTenders {
            max: MAX_PAYROLL_SETTLEMENT_TENDERS,
        });
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValidationError {
    #[error("send at least one of pay_frequency, base_salary, hire_date, is_active, or note")]
    EmptyPatch,

    #[error("send at least one of due_date or note")]
    EmptySettlementPatch,

    #[error("the before_id cursor does not match any payroll settlement")]
    UnknownSettlementCursor,

    #[error("the base salary cannot be negative")]
    BaseSalaryNegative,

    #[error("the base salary has more than 2 decimal places")]
    BaseSalaryPrecision,

    #[error("the base salary exceeds the allowed maximum")]
    BaseSalaryTooLarge,

    #[error("the before_id cursor does not match any ledger entry")]
    UnknownCursor,

    #[error("period_end cannot be before period_start")]
    PeriodEndBeforeStart,

    #[error("the base amount cannot be negative")]
    BaseAmountNegative,

    #[error("the base amount has more than 2 decimal places")]
    BaseAmountPrecision,

    #[error("the base amount exceeds the allowed maximum")]
    BaseAmountTooLarge,

    #[error("the item amount must be greater than zero")]
    ItemAmountNotPositive,

    #[error("the item amount has more than 2 decimal places")]
    ItemAmountPrecision,

    #[error("the item amount exceeds the allowed maximum")]
    ItemAmountTooLarge,

    #[error("the settlement totals exceed the allowed maximum")]
    TotalsTooLarge,

    #[error("the settlement net total must be greater than zero")]
    NetTotalNotPositive,

    #[error("the due date cannot be before the settlement date")]
    DueDateBeforeSettlementDate,

    #[error("a payroll settlement cannot have more than {max} upfront tenders")]
    TooManyTenders { max: usize },

    #[error("the upfront tenders exceed the settlement's remaining balance after applied advances")]
    TendersExceedRemaining,

    #[error("the payment exceeds the settlement's remaining balance")]
    PaymentExceedsRemaining,

    #[error("no available advance credit to apply")]
    NoAdvanceCredit,

    #[error("send at least one tender or set apply_advances to true")]
    EmptySettlementPayment,

    #[error("an idempotency key requires at least one tender")]
    IdempotencyKeyRequiresTender,

    #[error(transparent)]
    Text(#[from] expense_validation::ValidationError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn base_salary_enforces_sign_precision_and_magnitude() {
        assert_eq!(validate_base_salary(dec!(0.00)), Ok(()));
        assert_eq!(validate_base_salary(dec!(1500.50)), Ok(()));
        assert_eq!(validate_base_salary(MAX_AMOUNT), Ok(()));
        assert_eq!(
            validate_base_salary(dec!(-0.01)),
            Err(ValidationError::BaseSalaryNegative)
        );
        assert_eq!(
            validate_base_salary(dec!(10.001)),
            Err(ValidationError::BaseSalaryPrecision)
        );
        assert_eq!(
            validate_base_salary(MAX_AMOUNT + dec!(0.01)),
            Err(ValidationError::BaseSalaryTooLarge)
        );
    }

    #[test]
    fn note_trims_blanks_and_rejects_control_format_and_separator_chars() {
        assert_eq!(validate_note(None), Ok(None));
        assert_eq!(validate_note(Some("   ")), Ok(None));
        assert_eq!(
            validate_note(Some("  Monthly bonus  ")),
            Ok(Some("Monthly bonus".to_string()))
        );
        for bad in [
            "Bad\u{0007}Note",
            "Zero\u{200B}Width",
            "Bom\u{FEFF}Note",
            "Line\u{2028}Separator",
            "Paragraph\u{2029}Separator",
        ] {
            assert!(validate_note(Some(bad)).is_err(), "{bad:?} must fail");
        }
    }
}
