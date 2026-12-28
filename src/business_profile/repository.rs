//! Database queries for the singleton `business_profile` table.

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;

use crate::business_profile::model::{
    BusinessProfile, BusinessProfileData, PublicLetterhead, StoredLogo,
};

struct BusinessProfileRow {
    trade_name: Option<String>,
    legal_name: Option<String>,
    address: Option<String>,
    phone: Option<String>,
    email: Option<String>,
    tax_id: Option<String>,
    document_footer: Option<String>,
    bank_name: Option<String>,
    bank_account: Option<String>,
    bank_account_holder: Option<String>,
    bank_note: Option<String>,
    // SQLx infers the `IS NOT NULL` expression as nullable bool; unwrapped
    // with `unwrap_or(false)` when mapping to the model.
    has_logo: Option<bool>,
    updated_at: DateTime<Utc>,
}

impl From<BusinessProfileRow> for BusinessProfile {
    fn from(row: BusinessProfileRow) -> Self {
        Self {
            trade_name: row.trade_name,
            legal_name: row.legal_name,
            address: row.address,
            phone: row.phone,
            email: row.email,
            tax_id: row.tax_id,
            document_footer: row.document_footer,
            bank_name: row.bank_name,
            bank_account: row.bank_account,
            bank_account_holder: row.bank_account_holder,
            bank_note: row.bank_note,
            has_logo: row.has_logo.unwrap_or(false),
            updated_at: row.updated_at,
        }
    }
}

/// Read the singleton business profile row.
pub async fn get<'e, E: PgExecutor<'e>>(executor: E) -> Result<BusinessProfile, sqlx::Error> {
    let row = sqlx::query_as!(
        BusinessProfileRow,
        r#"
        SELECT trade_name, legal_name, address, phone, email, tax_id,
               document_footer, bank_name, bank_account, bank_account_holder,
               bank_note, (logo_data IS NOT NULL) AS has_logo, updated_at
        FROM business_profile
        WHERE id = true
        "#
    )
    .fetch_one(executor)
    .await?;

    Ok(row.into())
}

/// Read the singleton row locked for update (`SELECT … FOR UPDATE`).
///
/// The PATCH merge reads the current row, applies the patched fields in
/// memory, and rewrites every column, so the read must hold the row lock
/// until the transaction commits: a second overlapping PATCH then waits
/// and re-reads the committed row instead of silently reverting the first
/// patch's fields with a stale snapshot. Only valid inside a transaction.
pub async fn get_for_update<'e, E: PgExecutor<'e>>(
    executor: E,
) -> Result<BusinessProfile, sqlx::Error> {
    let row = sqlx::query_as!(
        BusinessProfileRow,
        r#"
        SELECT trade_name, legal_name, address, phone, email, tax_id,
               document_footer, bank_name, bank_account, bank_account_holder,
               bank_note, (logo_data IS NOT NULL) AS has_logo, updated_at
        FROM business_profile
        WHERE id = true
        FOR UPDATE
        "#
    )
    .fetch_one(executor)
    .await?;

    Ok(row.into())
}

/// Replace every profile field on the singleton row with `data`.
///
/// The service merges tri-state patches into a full `BusinessProfileData`
/// before calling this, and first-run setup calls it with the validated
/// setup fields inside the setup transaction.
pub async fn replace<'e, E: PgExecutor<'e>>(
    executor: E,
    data: &BusinessProfileData,
) -> Result<BusinessProfile, sqlx::Error> {
    let row = sqlx::query_as!(
        BusinessProfileRow,
        r#"
        UPDATE business_profile
        SET trade_name = $1,
            legal_name = $2,
            address = $3,
            phone = $4,
            email = $5,
            tax_id = $6,
            bank_name = $7,
            bank_account = $8,
            bank_account_holder = $9,
            bank_note = $10,
            document_footer = $11
        WHERE id = true
        RETURNING trade_name, legal_name, address, phone, email, tax_id,
                  document_footer, bank_name, bank_account,
                  bank_account_holder, bank_note,
                  (logo_data IS NOT NULL) AS has_logo, updated_at
        "#,
        data.trade_name,
        data.legal_name,
        data.address,
        data.phone,
        data.email,
        data.tax_id,
        data.bank_name,
        data.bank_account,
        data.bank_account_holder,
        data.bank_note,
        data.document_footer
    )
    .fetch_one(executor)
    .await?;

    Ok(row.into())
}

struct PublicLetterheadRow {
    trade_name: Option<String>,
    legal_name: Option<String>,
    address: Option<String>,
    phone: Option<String>,
    email: Option<String>,
    tax_id: Option<String>,
    document_footer: Option<String>,
    logo_data: Option<Vec<u8>>,
    logo_content_type: Option<String>,
}

/// Project the public business letterhead plus the stored logo, if any.
///
/// The SQL projection deliberately selects ONLY public identity columns and
/// the logo blob: no `bank_*` column is read here, so document rendering can
/// never leak owner-only bank data.
pub async fn load_public_letterhead(pool: &sqlx::PgPool) -> Result<PublicLetterhead, sqlx::Error> {
    let row = sqlx::query_as!(
        PublicLetterheadRow,
        r#"
        SELECT trade_name, legal_name, address, phone, email, tax_id,
               document_footer, logo_data, logo_content_type
        FROM business_profile
        WHERE id = true
        "#
    )
    .fetch_one(pool)
    .await?;

    let logo = match (row.logo_data, row.logo_content_type) {
        (Some(data), Some(content_type)) => Some(StoredLogo { data, content_type }),
        // The paired CHECK constraint makes a half-set logo impossible.
        _ => None,
    };

    Ok(PublicLetterhead {
        trade_name: row.trade_name,
        legal_name: row.legal_name,
        address: row.address,
        phone: row.phone,
        email: row.email,
        tax_id: row.tax_id,
        document_footer: row.document_footer,
        logo,
    })
}

struct LogoRow {
    logo_data: Option<Vec<u8>>,
    logo_content_type: Option<String>,
}

/// Read the stored logo image, when one is present.
///
/// Kept out of the profile reads above: `get`/`replace` select only
/// `(logo_data IS NOT NULL) AS has_logo`, so a text profile read or PATCH
/// never transfers the image bytes. This query runs only on the dedicated
/// logo endpoint.
pub async fn get_logo<'e, E: PgExecutor<'e>>(
    executor: E,
) -> Result<Option<StoredLogo>, sqlx::Error> {
    let row = sqlx::query_as!(
        LogoRow,
        r#"
        SELECT logo_data, logo_content_type
        FROM business_profile
        WHERE id = true
        "#
    )
    .fetch_optional(executor)
    .await?;

    Ok(match row {
        Some(LogoRow {
            logo_data: Some(data),
            logo_content_type: Some(content_type),
        }) => Some(StoredLogo { data, content_type }),
        // The pair CHECK makes a half-set logo impossible; treat anything
        // else as absent rather than serving a typeless blob.
        _ => None,
    })
}

/// Store (or replace) the logo image on the singleton row.
///
/// Callers must hold the row lock (`get_for_update`) in the same
/// transaction. The `set_updated_at` trigger bumps `updated_at`.
pub async fn set_logo<'e, E: PgExecutor<'e>>(
    executor: E,
    data: &[u8],
    content_type: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        UPDATE business_profile
        SET logo_data = $1, logo_content_type = $2
        WHERE id = true
        "#,
        data,
        content_type
    )
    .execute(executor)
    .await?;
    Ok(())
}

/// Clear the stored logo (both columns back to NULL). Idempotent.
pub async fn clear_logo<'e, E: PgExecutor<'e>>(executor: E) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        UPDATE business_profile
        SET logo_data = NULL, logo_content_type = NULL
        WHERE id = true
        "#
    )
    .execute(executor)
    .await?;
    Ok(())
}
