//! Use cases and validation for the store business profile.

use sqlx::PgPool;

use crate::auth::model::Role;
use crate::auth::validation;
use crate::business_profile::model::{
    BusinessProfile, BusinessProfileData, PublicLetterhead, StoredLogo,
};
use crate::business_profile::repository;
use crate::text::MAX_NOTE_LEN;

/// Maximum accepted lengths, in characters. They follow the bounds the repo
/// already applies to the same kind of operator text: names and holders cap
/// at 200 like a customer name, the tax id at 32 and the phone at 40, and
/// free-text address/note fields at the shared note bound.
pub const MAX_TRADE_NAME_LEN: usize = 200;
pub const MAX_LEGAL_NAME_LEN: usize = 200;
pub const MAX_ADDRESS_LEN: usize = MAX_NOTE_LEN;
pub const MAX_PHONE_LEN: usize = 40;
pub const MAX_TAX_ID_LEN: usize = 32;
pub const MAX_DOCUMENT_FOOTER_LEN: usize = 300;
pub const MAX_BANK_NAME_LEN: usize = 120;
pub const MAX_BANK_ACCOUNT_LEN: usize = 64;
pub const MAX_BANK_ACCOUNT_HOLDER_LEN: usize = 200;
pub const MAX_BANK_NOTE_LEN: usize = MAX_NOTE_LEN;

/// How long a PATCH merge may wait for the singleton row lock before the
/// database gives up (`lock_timeout`, SQLSTATE 55P03). The merge itself is a
/// read-merge-rewrite-commit of milliseconds and the endpoint is owner-only,
/// so this bound is never expected to fire in practice; it exists so a
/// stalled holder transaction cannot park queued PATCHes (and their pool
/// connections) in an unbounded wait. A plain timeout instead of a
/// NOWAIT-plus-retry loop: this profile is edited rarely, if ever, under
/// concurrency, and the loop's backoff bookkeeping would be dead complexity.
pub const PROFILE_LOCK_TIMEOUT: &str = "5s";

/// Maximum accepted logo size, in bytes (512 KiB). The frontend downscales
/// uploads to at most 512×512 before sending, so a legitimate logo is far
/// below this; the bound exists to keep a single image from bloating the
/// singleton row and every backup. The migration's CHECK constraint is the
/// backstop.
pub const MAX_LOGO_BYTES: usize = 512 * 1024;

/// Detect the canonical MIME type of an image from its magic bytes.
///
/// Only raster formats are accepted (PNG, JPEG, WebP). Anything else —
/// notably SVG, which can carry script and would be an XSS vector when
/// served back — returns `None`. The client-declared content type is never
/// consulted.
pub fn detect_logo_content_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Strong `ETag` value for a logo payload: the quoted SHA-256 of the bytes,
/// so any change to the stored image changes the tag.
pub fn logo_etag(data: &[u8]) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(data);
    format!("\"{}\"", hex_lower(&digest))
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Validate logo bytes for storage, returning the canonical content type.
///
/// Runs before any transaction or write, so a rejected upload leaves the
/// previously stored logo (and `updated_at`) untouched.
fn validate_logo(bytes: &[u8]) -> Result<&'static str, BusinessProfileError> {
    if bytes.is_empty() {
        return Err(BusinessProfileError::InvalidField(
            "the logo file is empty".to_string(),
        ));
    }
    if bytes.len() > MAX_LOGO_BYTES {
        return Err(BusinessProfileError::InvalidField(format!(
            "the logo must be at most {MAX_LOGO_BYTES} bytes"
        )));
    }
    detect_logo_content_type(bytes).ok_or_else(|| {
        BusinessProfileError::InvalidField("the logo must be a PNG, JPEG or WebP image".to_string())
    })
}

#[derive(Debug, thiserror::Error)]
pub enum BusinessProfileError {
    #[error("{0}")]
    InvalidField(String),

    #[error("the user does not have permission for this operation")]
    Forbidden,

    #[error("internal business profile error")]
    Internal(#[from] sqlx::Error),
}

/// Raw optional profile fields as supplied by a caller (setup or PATCH merge
/// source). Every field is `None` when the caller did not supply it; blank
/// strings validate to `None` (absent).
#[derive(Debug, Default)]
pub struct BusinessProfileInput<'a> {
    pub trade_name: Option<&'a str>,
    pub legal_name: Option<&'a str>,
    pub address: Option<&'a str>,
    pub phone: Option<&'a str>,
    pub email: Option<&'a str>,
    pub tax_id: Option<&'a str>,
    pub document_footer: Option<&'a str>,
    pub bank_name: Option<&'a str>,
    pub bank_account: Option<&'a str>,
    pub bank_account_holder: Option<&'a str>,
    pub bank_note: Option<&'a str>,
}

/// Tri-state PATCH payload. Per field: `None` leaves the stored value
/// untouched, `Some(None)` clears it to `NULL`, and `Some(Some(raw))` sets it
/// (a blank string also clears).
#[derive(Debug, Default)]
pub struct BusinessProfilePatch<'a> {
    pub trade_name: Option<Option<&'a str>>,
    pub legal_name: Option<Option<&'a str>>,
    pub address: Option<Option<&'a str>>,
    pub phone: Option<Option<&'a str>>,
    pub email: Option<Option<&'a str>>,
    pub tax_id: Option<Option<&'a str>>,
    pub document_footer: Option<Option<&'a str>>,
    pub bank_name: Option<Option<&'a str>>,
    pub bank_account: Option<Option<&'a str>>,
    pub bank_account_holder: Option<Option<&'a str>>,
    pub bank_note: Option<Option<&'a str>>,
}

fn clean_optional(
    field: &'static str,
    raw: Option<&str>,
    max_len: usize,
) -> Result<Option<String>, BusinessProfileError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > max_len {
        return Err(BusinessProfileError::InvalidField(format!(
            "the {field} must be at most {max_len} characters"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(BusinessProfileError::InvalidField(format!(
            "the {field} must not contain control characters"
        )));
    }
    Ok(Some(trimmed.to_string()))
}

fn clean_email(raw: Option<&str>) -> Result<Option<String>, BusinessProfileError> {
    // Reuse the auth email rule (trimmed, lowercased, one `@`, dotted domain)
    // so the store contact email is normalized exactly like a user email.
    // Blank or absent both mean "no email".
    validation::parse_optional_email(raw)
        .map(|validated| validated.map(|email| email.as_str().to_string()))
        .map_err(|_| BusinessProfileError::InvalidField("the email is invalid".to_string()))
}

/// Validate a full set of optional profile fields into persistable data.
///
/// Used by first-run setup before any hashing or transaction work, so an
/// invalid business field rejects setup with `422` and creates no owner.
pub fn validate_business_fields(
    input: &BusinessProfileInput<'_>,
) -> Result<BusinessProfileData, BusinessProfileError> {
    Ok(BusinessProfileData {
        trade_name: clean_optional("trade name", input.trade_name, MAX_TRADE_NAME_LEN)?,
        legal_name: clean_optional("legal name", input.legal_name, MAX_LEGAL_NAME_LEN)?,
        address: clean_optional("address", input.address, MAX_ADDRESS_LEN)?,
        phone: clean_optional("phone", input.phone, MAX_PHONE_LEN)?,
        email: clean_email(input.email)?,
        tax_id: clean_optional("tax id", input.tax_id, MAX_TAX_ID_LEN)?,
        document_footer: clean_optional(
            "document footer",
            input.document_footer,
            MAX_DOCUMENT_FOOTER_LEN,
        )?,
        bank_name: clean_optional("bank name", input.bank_name, MAX_BANK_NAME_LEN)?,
        bank_account: clean_optional("bank account", input.bank_account, MAX_BANK_ACCOUNT_LEN)?,
        bank_account_holder: clean_optional(
            "bank account holder",
            input.bank_account_holder,
            MAX_BANK_ACCOUNT_HOLDER_LEN,
        )?,
        bank_note: clean_optional("bank note", input.bank_note, MAX_BANK_NOTE_LEN)?,
    })
}

fn clean_patch_field(
    field: &'static str,
    raw: Option<Option<&str>>,
    max_len: usize,
) -> Result<Option<Option<String>>, BusinessProfileError> {
    match raw {
        None => Ok(None),
        Some(None) => Ok(Some(None)),
        Some(Some(value)) => clean_optional(field, Some(value), max_len).map(Some),
    }
}

fn clean_patch_email(
    raw: Option<Option<&str>>,
) -> Result<Option<Option<String>>, BusinessProfileError> {
    match raw {
        None => Ok(None),
        Some(None) => Ok(Some(None)),
        Some(Some(value)) => clean_email(Some(value)).map(Some),
    }
}

/// Fetch the current business profile (`owner`-only).
pub async fn get_business_profile(
    pool: &PgPool,
    actor_role: Role,
) -> Result<BusinessProfile, BusinessProfileError> {
    if !actor_role.can_manage_business_profile() {
        return Err(BusinessProfileError::Forbidden);
    }
    Ok(repository::get(pool).await?)
}

/// Update the business profile (`owner`-only) with a tri-state patch.
///
/// An empty patch (every field omitted) is a safe no-op returning the current
/// profile without bumping `updated_at`. Validation runs before any write, so
/// a rejected patch leaves the stored row unchanged.
pub async fn update_business_profile(
    pool: &PgPool,
    actor_role: Role,
    patch: BusinessProfilePatch<'_>,
) -> Result<BusinessProfile, BusinessProfileError> {
    if !actor_role.can_manage_business_profile() {
        return Err(BusinessProfileError::Forbidden);
    }

    let trade_name = clean_patch_field("trade name", patch.trade_name, MAX_TRADE_NAME_LEN)?;
    let legal_name = clean_patch_field("legal name", patch.legal_name, MAX_LEGAL_NAME_LEN)?;
    let address = clean_patch_field("address", patch.address, MAX_ADDRESS_LEN)?;
    let phone = clean_patch_field("phone", patch.phone, MAX_PHONE_LEN)?;
    let email = clean_patch_email(patch.email)?;
    let tax_id = clean_patch_field("tax id", patch.tax_id, MAX_TAX_ID_LEN)?;
    let document_footer = clean_patch_field(
        "document footer",
        patch.document_footer,
        MAX_DOCUMENT_FOOTER_LEN,
    )?;
    let bank_name = clean_patch_field("bank name", patch.bank_name, MAX_BANK_NAME_LEN)?;
    let bank_account = clean_patch_field("bank account", patch.bank_account, MAX_BANK_ACCOUNT_LEN)?;
    let bank_account_holder = clean_patch_field(
        "bank account holder",
        patch.bank_account_holder,
        MAX_BANK_ACCOUNT_HOLDER_LEN,
    )?;
    let bank_note = clean_patch_field("bank note", patch.bank_note, MAX_BANK_NOTE_LEN)?;

    if trade_name.is_none()
        && legal_name.is_none()
        && address.is_none()
        && phone.is_none()
        && email.is_none()
        && tax_id.is_none()
        && document_footer.is_none()
        && bank_name.is_none()
        && bank_account.is_none()
        && bank_account_holder.is_none()
        && bank_note.is_none()
    {
        return Ok(repository::get(pool).await?);
    }

    let mut tx = pool.begin().await?;
    // Bound the row-lock wait below: if another merge holds the lock past
    // PROFILE_LOCK_TIMEOUT, Postgres cancels this statement with 55P03
    // instead of parking the transaction (mapped to 409 at the HTTP layer).
    sqlx::query("SELECT set_config('lock_timeout', $1, true)")
        .bind(PROFILE_LOCK_TIMEOUT)
        .execute(&mut *tx)
        .await?;
    // Lock the row for the whole merge: the rewrite below replaces every
    // column, so an unlocked read could revert a concurrent owner's patch.
    let current = repository::get_for_update(&mut *tx).await?;
    let mut merged = BusinessProfileData::from(&current);
    if let Some(value) = trade_name {
        merged.trade_name = value;
    }
    if let Some(value) = legal_name {
        merged.legal_name = value;
    }
    if let Some(value) = address {
        merged.address = value;
    }
    if let Some(value) = phone {
        merged.phone = value;
    }
    if let Some(value) = email {
        merged.email = value;
    }
    if let Some(value) = tax_id {
        merged.tax_id = value;
    }
    if let Some(value) = document_footer {
        merged.document_footer = value;
    }
    if let Some(value) = bank_name {
        merged.bank_name = value;
    }
    if let Some(value) = bank_account {
        merged.bank_account = value;
    }
    if let Some(value) = bank_account_holder {
        merged.bank_account_holder = value;
    }
    if let Some(value) = bank_note {
        merged.bank_note = value;
    }

    let updated = repository::replace(&mut *tx, &merged).await?;
    tx.commit().await?;

    Ok(updated)
}

/// Begin a transaction holding the singleton row lock, with the same
/// bounded lock wait as the PATCH merge (`PROFILE_LOCK_TIMEOUT`).
async fn begin_locked(
    pool: &PgPool,
) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, BusinessProfileError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('lock_timeout', $1, true)")
        .bind(PROFILE_LOCK_TIMEOUT)
        .execute(&mut *tx)
        .await?;
    // Lock the row for the whole write so a logo upload/clear cannot
    // interleave with a profile PATCH merge on the same singleton row.
    repository::get_for_update(&mut *tx).await?;
    Ok(tx)
}

/// Project the public business letterhead plus the stored logo, if any.
///
/// Used by document rendering: the projection never carries the owner-only
/// bank columns. No role check applies because the projection itself only
/// exposes what every generated document is allowed to print.
pub async fn load_public_letterhead(
    pool: &PgPool,
) -> Result<PublicLetterhead, BusinessProfileError> {
    Ok(repository::load_public_letterhead(pool).await?)
}

/// Fetch the stored logo, when one exists.
///
/// Any authenticated user may read it (the handler's extractor guarantees a
/// session); unlike the profile itself this carries no bank data, so no
/// owner check applies here.
pub async fn get_logo(pool: &PgPool) -> Result<Option<StoredLogo>, BusinessProfileError> {
    Ok(repository::get_logo(pool).await?)
}

/// Store (or replace) the business logo (`owner`-only).
///
/// Validation runs before the transaction opens, so a rejected upload
/// changes nothing stored.
pub async fn set_logo(
    pool: &PgPool,
    actor_role: Role,
    data: Vec<u8>,
) -> Result<(), BusinessProfileError> {
    if !actor_role.can_manage_business_profile() {
        return Err(BusinessProfileError::Forbidden);
    }
    let content_type = validate_logo(&data)?;
    let mut tx = begin_locked(pool).await?;
    repository::set_logo(&mut *tx, &data, content_type).await?;
    tx.commit().await?;
    Ok(())
}

/// Clear the stored business logo (`owner`-only). Idempotent: clearing an
/// absent logo is a no-op success.
pub async fn clear_logo(pool: &PgPool, actor_role: Role) -> Result<(), BusinessProfileError> {
    if !actor_role.can_manage_business_profile() {
        return Err(BusinessProfileError::Forbidden);
    }
    let mut tx = begin_locked(pool).await?;
    repository::clear_logo(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod logo_tests {
    use super::{MAX_LOGO_BYTES, detect_logo_content_type, logo_etag, validate_logo};
    use crate::business_profile::service::BusinessProfileError;

    #[test]
    fn detects_raster_magic_bytes() {
        assert_eq!(
            detect_logo_content_type(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0]),
            Some("image/png")
        );
        assert_eq!(
            detect_logo_content_type(&[0xff, 0xd8, 0xff, 0xe0, 0]),
            Some("image/jpeg")
        );
        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&[0, 0, 0, 0]);
        webp.extend_from_slice(b"WEBP");
        assert_eq!(detect_logo_content_type(&webp), Some("image/webp"));
    }

    #[test]
    fn rejects_svg_garbage_and_short_inputs() {
        assert_eq!(
            detect_logo_content_type(b"<svg onload=\"x\">").map(str::to_owned),
            None
        );
        assert_eq!(detect_logo_content_type(b"not an image"), None);
        assert_eq!(detect_logo_content_type(&[]), None);
        assert_eq!(detect_logo_content_type(b"RIFF"), None);
        let mut riff_png = b"RIFF".to_vec();
        riff_png.extend_from_slice(&[0, 0, 0, 0]);
        riff_png.extend_from_slice(b"PNG ");
        assert_eq!(detect_logo_content_type(&riff_png), None);
    }

    #[test]
    fn validate_logo_enforces_empty_oversize_and_type() {
        assert!(matches!(
            validate_logo(&[]),
            Err(BusinessProfileError::InvalidField(_))
        ));
        let mut oversize = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        oversize.resize(MAX_LOGO_BYTES + 1, 0);
        assert!(matches!(
            validate_logo(&oversize),
            Err(BusinessProfileError::InvalidField(_))
        ));
        assert_eq!(
            validate_logo(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]).expect("png"),
            "image/png"
        );
    }

    #[test]
    fn etag_is_quoted_hex_and_content_sensitive() {
        let a = logo_etag(b"one");
        assert!(a.starts_with('"') && a.ends_with('"'));
        assert_eq!(a, logo_etag(b"one"));
        assert_ne!(a, logo_etag(b"two"));
    }
}
