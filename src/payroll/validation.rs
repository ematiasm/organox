//! Input validation for the payroll module.

use rust_decimal::Decimal;

use crate::expenses::validation as expense_validation;
use crate::money::MAX_AMOUNT;
use crate::text::MAX_NOTE_LEN;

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

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValidationError {
    #[error("send at least one of pay_frequency, base_salary, hire_date, is_active, or note")]
    EmptyPatch,

    #[error("the base salary cannot be negative")]
    BaseSalaryNegative,

    #[error("the base salary has more than 2 decimal places")]
    BaseSalaryPrecision,

    #[error("the base salary exceeds the allowed maximum")]
    BaseSalaryTooLarge,

    #[error("the before_id cursor does not match any ledger entry")]
    UnknownCursor,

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
