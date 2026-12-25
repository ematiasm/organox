//! Input validation for the expenses module.

/// Longest expense category name accepted.
pub const MAX_CATEGORY_NAME_LEN: usize = 200;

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

/// Whether text contains a control or Unicode format character.
pub fn has_disallowed_text_chars(raw: &str) -> bool {
    raw.chars()
        .any(|ch| ch.is_control() || is_unicode_format_char(ch))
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

    #[test]
    fn category_name_rejects_unicode_format_characters() {
        for bad in [
            "Zero\u{200B}Width",
            "Bom\u{FEFF}Name",
            "Bidi\u{200E}Name",
            "Override\u{202E}Name",
            "Isolate\u{2066}Name",
            "Joiner\u{2060}Name",
            "Soft\u{00AD}Hyphen",
            "Tag\u{E0001}Char",
        ] {
            assert_eq!(
                validate_category_name(bad).unwrap_err(),
                ValidationError::CategoryNameControlCharacter,
                "format character must be rejected: {bad:?}"
            );
        }
    }
}
