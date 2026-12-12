//! Use cases and validation for the store business profile.

use sqlx::PgPool;

use crate::auth::model::Role;
use crate::auth::validation;
use crate::business_profile::model::{BusinessProfile, BusinessProfileData};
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
