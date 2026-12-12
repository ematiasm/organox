//! Database queries for the singleton `business_profile` table.

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;

use crate::business_profile::model::{BusinessProfile, BusinessProfileData};

struct BusinessProfileRow {
    trade_name: Option<String>,
    legal_name: Option<String>,
    address: Option<String>,
    phone: Option<String>,
    email: Option<String>,
    tax_id: Option<String>,
    bank_name: Option<String>,
    bank_account: Option<String>,
    bank_account_holder: Option<String>,
    bank_note: Option<String>,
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
            bank_name: row.bank_name,
            bank_account: row.bank_account,
            bank_account_holder: row.bank_account_holder,
            bank_note: row.bank_note,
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
               bank_name, bank_account, bank_account_holder, bank_note, updated_at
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
               bank_name, bank_account, bank_account_holder, bank_note, updated_at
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
            bank_note = $10
        WHERE id = true
        RETURNING trade_name, legal_name, address, phone, email, tax_id,
                  bank_name, bank_account, bank_account_holder, bank_note, updated_at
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
        data.bank_note
    )
    .fetch_one(executor)
    .await?;

    Ok(row.into())
}
