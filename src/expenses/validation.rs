//! Input validation for the expenses module.

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::accounts::{IdempotencyKeyError, MAX_IDEMPOTENCY_KEY_LEN, normalize_idempotency_key};
use crate::money::{MAX_AMOUNT, checked_add_amount};
use crate::payments::operational::MAX_REFERENCE_NUMBER_LEN;
use crate::text::MAX_NOTE_LEN;

/// Longest expense category name accepted.
pub const MAX_CATEGORY_NAME_LEN: usize = 200;

/// Longest expense payee name accepted.
pub const MAX_EXPENSE_PAYEE_NAME_LEN: usize = 200;

/// Longest expense description accepted.
pub const MAX_EXPENSE_DESCRIPTION_LEN: usize = 500;

/// Maximum number of upfront wallet tenders accepted on one expense.
pub const MAX_EXPENSE_TENDERS: usize = 20;

/// Returns `true` for Unicode General_Category=Format (`Cf`) characters.
///
/// These invisible code points (zero-width space, BOM, bidi overrides, soft
/// hyphen, tag characters, etc.) bypass `char::is_control` and `str::trim`, so
/// they must be rejected explicitly.
pub fn is_unicode_format_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

/// Whether text contains a control, Unicode format, line separator, or
/// paragraph separator character.
pub fn has_disallowed_text_chars(raw: &str) -> bool {
    raw.chars().any(|ch| {
        ch.is_control() || is_unicode_format_char(ch) || matches!(ch, '\u{2028}' | '\u{2029}')
    })
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValidationError {
    #[error("the expense category name cannot be blank")]
    CategoryNameBlank,

    #[error("the expense category name cannot contain control or format characters")]
    CategoryNameControlCharacter,

    #[error("the expense category name exceeds {max} characters")]
    CategoryNameTooLong { max: usize },

    #[error("send at least one of name or is_active")]
    EmptyUpdate,

    #[error("send at least one of due_date, external_reference, or note")]
    EmptyPatch,

    #[error("the {field} cannot be blank")]
    FieldBlank { field: &'static str },

    #[error("the {field} cannot contain control or format characters")]
    FieldInvalidCharacter { field: &'static str },

    #[error("the {field} exceeds {max} characters")]
    FieldTooLong { field: &'static str, max: usize },

    #[error("the total must be greater than zero")]
    TotalNotPositive,

    #[error("the total has more than 2 decimal places")]
    TotalPrecision,

    #[error("the total exceeds the allowed maximum")]
    TotalTooLarge,

    #[error("the payment amount must be greater than zero")]
    PaymentAmountNotPositive,

    #[error("the payment amount has more than 2 decimal places")]
    PaymentAmountPrecision,

    #[error("the payment amount exceeds the allowed maximum")]
    PaymentAmountTooLarge,

    #[error("the payments exceed the expense total")]
    PaymentsExceedTotal,

    #[error("an expense cannot have more than {max} upfront payments")]
    TooManyPayments { max: usize },

    #[error("at least one payment tender is required")]
    PaymentsRequired,

    #[error("the payment exceeds the expense's remaining balance")]
    PaymentExceedsOutstanding,

    #[error("the due date cannot be before the expense date")]
    DueDateBeforeExpenseDate,

    #[error("date_from cannot be after date_to")]
    InvalidDateRange,

    #[error("the before_id cursor does not match any expense")]
    UnknownCursor,

    #[error("an idempotency key cannot be blank")]
    IdempotencyKeyMissing,

    #[error("the idempotency key exceeds {max} characters")]
    IdempotencyKeyTooLong { max: usize },
}

/// Trims Unicode whitespace (including tabs and newlines) and rejects blank,
/// control-character, format-character, or overlong code point names before
/// they reach the database.
pub fn validate_category_name(raw: &str) -> Result<String, ValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ValidationError::CategoryNameBlank);
    }
    if has_disallowed_text_chars(trimmed) {
        return Err(ValidationError::CategoryNameControlCharacter);
    }
    if trimmed.chars().count() > MAX_CATEGORY_NAME_LEN {
        return Err(ValidationError::CategoryNameTooLong {
            max: MAX_CATEGORY_NAME_LEN,
        });
    }
    Ok(trimmed.to_string())
}

/// Trim a required text field, rejecting blank, control/format characters, or
/// an optional maximum length.
pub fn validate_required_text(
    field: &'static str,
    raw: &str,
    max: Option<usize>,
) -> Result<String, ValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ValidationError::FieldBlank { field });
    }
    if has_disallowed_text_chars(trimmed) {
        return Err(ValidationError::FieldInvalidCharacter { field });
    }
    if let Some(max) = max
        && trimmed.chars().count() > max
    {
        return Err(ValidationError::FieldTooLong { field, max });
    }
    Ok(trimmed.to_string())
}

/// Trim an optional text field, treating blank as `None`, rejecting
/// control/format characters, and enforcing an optional maximum length.
pub fn validate_optional_text(
    field: &'static str,
    raw: Option<&str>,
    max: Option<usize>,
) -> Result<Option<String>, ValidationError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if has_disallowed_text_chars(trimmed) {
        return Err(ValidationError::FieldInvalidCharacter { field });
    }
    if let Some(max) = max
        && trimmed.chars().count() > max
    {
        return Err(ValidationError::FieldTooLong { field, max });
    }
    Ok(Some(trimmed.to_string()))
}

/// Validate a required input that has already been normalized by a shared
/// helper (for example a payment tender reference).
pub fn reject_disallowed_text(
    field: &'static str,
    raw: Option<&str>,
) -> Result<(), ValidationError> {
    if raw.is_some_and(has_disallowed_text_chars) {
        return Err(ValidationError::FieldInvalidCharacter { field });
    }
    Ok(())
}

pub fn validate_total(total: Decimal) -> Result<(), ValidationError> {
    if total <= Decimal::ZERO {
        return Err(ValidationError::TotalNotPositive);
    }
    if total.round_dp(2) != total {
        return Err(ValidationError::TotalPrecision);
    }
    if total > MAX_AMOUNT {
        return Err(ValidationError::TotalTooLarge);
    }
    Ok(())
}

pub fn validate_payment_amount(amount: Decimal) -> Result<(), ValidationError> {
    if amount <= Decimal::ZERO {
        return Err(ValidationError::PaymentAmountNotPositive);
    }
    if amount.round_dp(2) != amount {
        return Err(ValidationError::PaymentAmountPrecision);
    }
    if amount > MAX_AMOUNT {
        return Err(ValidationError::PaymentAmountTooLarge);
    }
    Ok(())
}

pub fn sum_payment_amounts(
    total: Decimal,
    amounts: impl IntoIterator<Item = Decimal>,
) -> Result<Decimal, ValidationError> {
    let mut paid = Decimal::ZERO;
    for amount in amounts {
        paid = checked_add_amount(paid, amount).ok_or(ValidationError::PaymentAmountTooLarge)?;
    }
    if paid > total {
        return Err(ValidationError::PaymentsExceedTotal);
    }
    Ok(paid)
}

pub fn validate_due_date(
    expense_date: NaiveDate,
    due_date: Option<NaiveDate>,
) -> Result<(), ValidationError> {
    if due_date.is_some_and(|due| due < expense_date) {
        return Err(ValidationError::DueDateBeforeExpenseDate);
    }
    Ok(())
}

pub fn validate_date_range(
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
) -> Result<(), ValidationError> {
    if let (Some(from), Some(to)) = (date_from, date_to)
        && from > to
    {
        return Err(ValidationError::InvalidDateRange);
    }
    Ok(())
}

pub fn validate_tender_count(count: usize) -> Result<(), ValidationError> {
    if count > MAX_EXPENSE_TENDERS {
        return Err(ValidationError::TooManyPayments {
            max: MAX_EXPENSE_TENDERS,
        });
    }
    Ok(())
}

pub fn validate_idempotency_key(raw: Option<&str>) -> Result<Option<String>, ValidationError> {
    normalize_idempotency_key(raw)
        .map(|key| key.map(str::to_string))
        .map_err(|err| match err {
            IdempotencyKeyError::Missing => ValidationError::IdempotencyKeyMissing,
            IdempotencyKeyError::TooLong => ValidationError::IdempotencyKeyTooLong {
                max: MAX_IDEMPOTENCY_KEY_LEN,
            },
        })
}

pub const MAX_EXPENSE_EXTERNAL_REFERENCE_LEN: usize = MAX_REFERENCE_NUMBER_LEN;
pub const MAX_EXPENSE_NOTE_LEN: usize = MAX_NOTE_LEN;

#[cfg(test)]
mod tests {
    use super::*;
    use ValidationError as E;
    use rust_decimal_macros::dec;

    #[test]
    fn category_name_is_trimmed_and_validated() {
        assert_eq!(
            validate_category_name("  Utilities  ").unwrap(),
            "Utilities"
        );
        assert_eq!(validate_category_name("\tRent\n").unwrap(), "Rent");
        assert_eq!(
            validate_category_name("  ").unwrap_err(),
            E::CategoryNameBlank
        );
        assert_eq!(
            validate_category_name("\t\n").unwrap_err(),
            E::CategoryNameBlank
        );
        assert_eq!(
            validate_category_name("Bad\u{0007}Name").unwrap_err(),
            E::CategoryNameControlCharacter
        );
        assert_eq!(
            validate_category_name(&"x".repeat(MAX_CATEGORY_NAME_LEN + 1)).unwrap_err(),
            E::CategoryNameTooLong {
                max: MAX_CATEGORY_NAME_LEN
            }
        );
    }

    #[test]
    fn text_rejects_unicode_format_control_and_separator_characters() {
        let required = |s| validate_required_text("payee_name", s, None).unwrap_err();
        let optional =
            |s| validate_optional_text("note", Some(s), Some(MAX_EXPENSE_NOTE_LEN)).unwrap_err();
        for bad in [
            "Zero\u{200B}Width",
            "Bom\u{FEFF}Name",
            "Override\u{202E}Name",
            "Joiner\u{2060}Name",
            "Soft\u{00AD}Hyphen",
            "Tag\u{E0001}Char",
            "Line\u{2028}Separator",
            "Paragraph\u{2029}Separator",
        ] {
            assert_eq!(
                validate_category_name(bad).unwrap_err(),
                E::CategoryNameControlCharacter
            );
            assert_eq!(
                required(bad),
                E::FieldInvalidCharacter {
                    field: "payee_name"
                }
            );
            assert_eq!(optional(bad), E::FieldInvalidCharacter { field: "note" });
        }
        assert_eq!(
            validate_required_text("description", "  \t\n ", None).unwrap_err(),
            E::FieldBlank {
                field: "description"
            }
        );
        assert_eq!(
            validate_optional_text("external_reference", Some("  "), Some(120)).unwrap(),
            None
        );
        assert_eq!(
            validate_optional_text("external_reference", Some(" REF "), Some(120)).unwrap(),
            Some("REF".to_string())
        );
    }

    #[test]
    fn totals_payments_dates_and_idempotency_keys_are_validated() {
        assert_eq!(validate_total(dec!(0.00)), Err(E::TotalNotPositive));
        assert_eq!(validate_total(dec!(-1.00)), Err(E::TotalNotPositive));
        assert_eq!(validate_total(dec!(1.005)), Err(E::TotalPrecision));
        assert_eq!(
            validate_total(MAX_AMOUNT + dec!(0.01)),
            Err(E::TotalTooLarge)
        );
        assert_eq!(validate_total(dec!(0.01)), Ok(()));
        assert_eq!(
            validate_payment_amount(dec!(0.00)),
            Err(E::PaymentAmountNotPositive)
        );
        assert_eq!(
            validate_payment_amount(dec!(1.005)),
            Err(E::PaymentAmountPrecision)
        );
        assert_eq!(
            sum_payment_amounts(dec!(10.00), [dec!(4.00), dec!(7.00)]),
            Err(E::PaymentsExceedTotal)
        );
        assert_eq!(
            sum_payment_amounts(dec!(10.00), [dec!(4.00), dec!(6.00)]),
            Ok(dec!(10.00))
        );
        let date = NaiveDate::from_ymd_opt(2026, 2, 10).unwrap();
        assert_eq!(
            validate_due_date(date, NaiveDate::from_ymd_opt(2026, 2, 9)),
            Err(E::DueDateBeforeExpenseDate)
        );
        assert_eq!(validate_due_date(date, Some(date)), Ok(()));
        assert_eq!(
            validate_date_range(
                NaiveDate::from_ymd_opt(2026, 3, 1),
                NaiveDate::from_ymd_opt(2026, 2, 1)
            ),
            Err(E::InvalidDateRange)
        );
        assert_eq!(validate_date_range(None, Some(date)), Ok(()));
        assert_eq!(validate_tender_count(MAX_EXPENSE_TENDERS), Ok(()));
        assert_eq!(
            validate_tender_count(MAX_EXPENSE_TENDERS + 1),
            Err(E::TooManyPayments {
                max: MAX_EXPENSE_TENDERS
            })
        );
        assert_eq!(validate_idempotency_key(None), Ok(None));
        assert_eq!(
            validate_idempotency_key(Some("  key  ")),
            Ok(Some("key".into()))
        );
        assert_eq!(
            validate_idempotency_key(Some("  ")),
            Err(E::IdempotencyKeyMissing)
        );
    }
}
