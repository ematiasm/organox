//! Input validation for the expenses module.

/// Longest expense category name accepted.
pub const MAX_CATEGORY_NAME_LEN: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValidationError {
    #[error("the expense category name cannot be blank")]
    CategoryNameBlank,

    #[error("the expense category name cannot contain control characters")]
    CategoryNameControlCharacter,

    #[error("the expense category name exceeds {max} characters")]
    CategoryNameTooLong { max: usize },

    #[error("send at least one of name or is_active")]
    EmptyUpdate,
}

/// Trims Unicode whitespace (including tabs and newlines) and rejects blank,
/// control-character, or overlong names before they reach the database.
pub fn validate_category_name(raw: &str) -> Result<String, ValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ValidationError::CategoryNameBlank);
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ValidationError::CategoryNameControlCharacter);
    }
    if trimmed.chars().count() > MAX_CATEGORY_NAME_LEN {
        return Err(ValidationError::CategoryNameTooLong {
            max: MAX_CATEGORY_NAME_LEN,
        });
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_name_is_trimmed_and_validated() {
        assert_eq!(
            validate_category_name("  Utilities  ").unwrap(),
            "Utilities"
        );
        assert_eq!(validate_category_name("\tRent\n").unwrap(), "Rent");
        assert_eq!(
            validate_category_name("   ").unwrap_err(),
            ValidationError::CategoryNameBlank
        );
        assert_eq!(
            validate_category_name("\t\n").unwrap_err(),
            ValidationError::CategoryNameBlank
        );
        assert_eq!(
            validate_category_name("Bad\u{0007}Name").unwrap_err(),
            ValidationError::CategoryNameControlCharacter
        );
        assert_eq!(
            validate_category_name(&"x".repeat(MAX_CATEGORY_NAME_LEN + 1)).unwrap_err(),
            ValidationError::CategoryNameTooLong {
                max: MAX_CATEGORY_NAME_LEN
            }
        );
    }
}
