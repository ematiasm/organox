//! Authentication input validation.
//!
//! Validate at the boundary (before touching the DB) and return an actionable
//! error to the client. There is no dependency on a validation crate: the
//! rules are few and explicit.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValidationError {
    #[error("the username must be 3 to 32 characters (letters, digits, '.', '_', '-')")]
    UsernameInvalid,
    #[error("the display name must be 1 to 80 characters without control characters")]
    DisplayNameInvalid,
    #[error("the email is invalid")]
    EmailInvalid,
    #[error("the password must contain at least {min} characters")]
    PasswordTooShort { min: usize },
    #[error("the password exceeds the maximum of {max} bytes")]
    PasswordTooLong { max: usize },
    #[error("the password is too common")]
    PasswordTooCommon,
}

pub const MIN_USERNAME_LEN: usize = 3;
pub const MAX_USERNAME_LEN: usize = 32;
pub const MAX_DISPLAY_NAME_LEN: usize = 80;

/// Maximum in bytes, not characters: argon2 processes bytes and a 1 MB
/// password is a trivial DoS.
pub const MAX_PASSWORD_BYTES: usize = 1024;

/// Minimal list of forbidden passwords. It grows as real cases arise; it does
/// not attempt to cover the entire space (that is the job of a dedicated
/// library when needed).
const FORBIDDEN_PASSWORDS: &[&str] = &[
    "password",
    "contrase\u{f1}a",
    "123456789012",
    "qwertyuiopas",
    "administrador",
    "adminadminadmin",
];

pub fn validate_password(password: &str) -> Result<(), ValidationError> {
    let len = password.chars().count();
    if len < super::password::MIN_PASSWORD_LEN {
        return Err(ValidationError::PasswordTooShort {
            min: super::password::MIN_PASSWORD_LEN,
        });
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(ValidationError::PasswordTooLong {
            max: MAX_PASSWORD_BYTES,
        });
    }
    let lowered = password.to_lowercase();
    if FORBIDDEN_PASSWORDS.contains(&lowered.as_str()) {
        return Err(ValidationError::PasswordTooCommon);
    }
    Ok(())
}

/// Normalize and validate an email.
///
/// Normalization trims whitespace and lowercases. The DB uses CITEXT, so the
/// unique constraint is case-insensitive anyway; this makes stored values
/// canonical and Rust comparisons independent of the DB.
pub fn normalize_email(raw: &str) -> Result<String, ValidationError> {
    let trimmed = raw.trim().to_lowercase();

    if !is_plausible_email(&trimmed) {
        return Err(ValidationError::EmailInvalid);
    }

    Ok(trimmed)
}

/// Deliberately simple validation: exactly one `@`, something before it, a
/// domain with at least one dot, and no spaces. Definitive validation that the
/// email exists requires sending mail; an RFC 5322 regex does not prove it.
fn is_plausible_email(email: &str) -> bool {
    if email.is_empty() || email.len() > 254 || email.contains(char::is_whitespace) {
        return false;
    }

    let mut parts = email.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };

    !local.is_empty()
        && local.len() <= 64
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..")
}

impl fmt::Display for ValidatedEmail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Email already passed through `normalize_email`. It cannot be constructed
/// by hand, so any function receiving it knows it is normalized and valid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedEmail(String);

impl ValidatedEmail {
    pub fn parse(raw: &str) -> Result<Self, ValidationError> {
        normalize_email(raw).map(Self)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Parse an optional email: `None` and whitespace-only strings both yield
/// `Ok(None)`, matching customer/supplier optional contact fields.
pub fn parse_optional_email(raw: Option<&str>) -> Result<Option<ValidatedEmail>, ValidationError> {
    match raw {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => ValidatedEmail::parse(s).map(Some),
    }
}

/// Normalize and validate a login username.
///
/// Trims whitespace and lowercases ASCII. Must be 3..=32 ASCII characters
/// from `[a-z0-9._-]`, starting and ending with an alphanumeric character.
pub fn normalize_username(raw: &str) -> Result<String, ValidationError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    let bytes = trimmed.as_bytes();

    if bytes.len() < MIN_USERNAME_LEN || bytes.len() > MAX_USERNAME_LEN {
        return Err(ValidationError::UsernameInvalid);
    }

    let valid_edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let valid_char = |b: u8| valid_edge(b) || matches!(b, b'.' | b'_' | b'-');

    if !valid_edge(bytes[0])
        || !valid_edge(bytes[bytes.len() - 1])
        || !bytes.iter().copied().all(valid_char)
    {
        return Err(ValidationError::UsernameInvalid);
    }

    Ok(trimmed)
}

/// Username already passed through `normalize_username`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedUsername(String);

impl ValidatedUsername {
    pub fn parse(raw: &str) -> Result<Self, ValidationError> {
        normalize_username(raw).map(Self)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ValidatedUsername {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Public display name shown in the UI and operational `ActorRef` projections.
///
/// Trims outer whitespace, requires 1..=80 Unicode scalar characters, and
/// rejects control characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedDisplayName(String);

impl ValidatedDisplayName {
    pub fn parse(raw: &str) -> Result<Self, ValidationError> {
        let trimmed = raw.trim();
        let len = trimmed.chars().count();
        if len == 0 || len > MAX_DISPLAY_NAME_LEN || trimmed.chars().any(char::is_control) {
            return Err(ValidationError::DisplayNameInvalid);
        }
        Ok(Self(trimmed.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ValidatedDisplayName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_username_case_and_whitespace() {
        let u = ValidatedUsername::parse("  Juan.Perez_01  ").unwrap();
        assert_eq!(u.as_str(), "juan.perez_01");
    }

    #[test]
    fn rejects_invalid_usernames() {
        let too_long = "a".repeat(MAX_USERNAME_LEN + 1);
        for bad in [
            "",
            "  ",
            "ab",
            too_long.as_str(),
            ".juan",
            "juan.",
            "-juan",
            "juan_",
            "juan@pyme.com",
            "juan perez",
            "juán",
        ] {
            assert!(
                ValidatedUsername::parse(bad).is_err(),
                "should reject username {bad:?}"
            );
        }
    }

    #[test]
    fn accepts_valid_usernames() {
        for good in ["mgr", "owner", "j.perez", "caja_1", "user-01", "a0b"] {
            assert!(
                ValidatedUsername::parse(good).is_ok(),
                "should accept username {good:?}"
            );
        }
    }

    #[test]
    fn validates_display_names() {
        assert_eq!(
            ValidatedDisplayName::parse("  Juan Pérez  ")
                .unwrap()
                .as_str(),
            "Juan Pérez"
        );
        assert!(ValidatedDisplayName::parse("").is_err());
        assert!(ValidatedDisplayName::parse("   ").is_err());
        assert!(ValidatedDisplayName::parse("Juan\nPérez").is_err());
        assert!(ValidatedDisplayName::parse(&"a".repeat(MAX_DISPLAY_NAME_LEN + 1)).is_err());
        assert!(ValidatedDisplayName::parse(&"á".repeat(MAX_DISPLAY_NAME_LEN)).is_ok());
    }

    #[test]
    fn parses_optional_email() {
        assert_eq!(parse_optional_email(None).unwrap(), None);
        assert_eq!(parse_optional_email(Some("   ")).unwrap(), None);
        assert_eq!(
            parse_optional_email(Some("  Juan@PyME.COM "))
                .unwrap()
                .map(|e| e.as_str().to_string()),
            Some("juan@pyme.com".to_string())
        );
        assert!(parse_optional_email(Some("not-an-email")).is_err());
    }

    #[test]
    fn normalizes_case_and_whitespace() {
        let email = ValidatedEmail::parse("  Juan.Perez@PyME.COM  ").unwrap();
        assert_eq!(email.as_str(), "juan.perez@pyme.com");
    }

    #[test]
    fn rejects_malformed_emails() {
        for bad in [
            "",
            "sin-arroba.com",
            "dos@@arrobas.com",
            "dos@arrobas@com",
            "@dominio.com",
            "usuario@",
            "usuario@sindominio",
            "usuario@dominio.",
            "usuario@.dominio",
            "usuario@do..minio",
            "con espacio@dominio.com",
        ] {
            assert!(ValidatedEmail::parse(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn accepts_realistic_emails() {
        // `a@b.c` is included deliberately: it is structurally valid and we
        // do not validate TLDs (the list ages and does not prove the mailbox exists).
        for good in [
            "juan@pyme.com",
            "juan.perez@pyme.com.ar",
            "j+tag@sub.dominio.co",
            "a@b.c",
        ] {
            assert!(
                ValidatedEmail::parse(good).is_ok(),
                "should accept {good:?}"
            );
        }
    }

    #[test]
    fn rejects_oversized_email() {
        let long_local = "a".repeat(65);
        assert!(ValidatedEmail::parse(&format!("{long_local}@dominio.com")).is_err());
    }
}
