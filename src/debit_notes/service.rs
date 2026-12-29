//! Debit-note use cases: live previews, manual and batch emission, detail
//! reads and reversal.

use std::collections::HashSet;

use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use super::model::{
    DebitNoteDetail, DebitNoteTriggerSource, MAX_IDEMPOTENCY_KEY_LEN, MAX_NOTE_LEN,
};
use super::pricing::{
    self, CustomerPriceUpdatePreview, PriceUpdateSettings, SalePriceUpdatePreview,
};
use super::repository::{self, RepoError};
use crate::accounts::IdempotencyKeyError;
use crate::customer_accounts::repository as customer_accounts_repo;
use crate::ledger;
use crate::settings::model::AppSettings;
use crate::settings::repository as settings_repo;

#[derive(Debug, thiserror::Error)]
pub enum DebitNotesError {
    #[error("customer not found")]
    CustomerNotFound,

    #[error("debit note not found")]
    DebitNoteNotFound,

    #[error("unpaid sale price updates are disabled")]
    FeatureDisabled,

    #[error("no eligible unpaid sales to update")]
    NoEligibleUpdates,

    #[error("the customer account is busy, retry")]
    CustomerBusy,

    #[error("this debit note has already been reversed")]
    AlreadyReversed,

    #[error(
        "reversing this debit note would leave active credit notes above the restored sale cap"
    )]
    ReversalBlocked,

    #[error("the idempotency key was already used with a different request")]
    IdempotencyConflict,

    #[error("an idempotency key cannot be blank")]
    IdempotencyKeyMissing,

    #[error("the idempotency key exceeds {MAX_IDEMPOTENCY_KEY_LEN} characters")]
    IdempotencyKeyTooLong,

    #[error("the note exceeds {MAX_NOTE_LEN} characters")]
    NoteTooLong,

    #[error("{0}")]
    Validation(String),

    #[error("internal debit-note error: {0}")]
    Internal(String),
}

impl From<sqlx::Error> for DebitNotesError {
    fn from(err: sqlx::Error) -> Self {
        Self::Internal(err.to_string())
    }
}

impl From<RepoError> for DebitNotesError {
    fn from(err: RepoError) -> Self {
        match err {
            RepoError::CustomerNotFound => Self::CustomerNotFound,
            RepoError::DebitNoteNotFound => Self::DebitNoteNotFound,
            RepoError::AlreadyReversed => Self::AlreadyReversed,
            RepoError::ReversalBlocked => Self::ReversalBlocked,
            RepoError::IdempotencyConflict => Self::IdempotencyConflict,
            RepoError::CustomerBusy => Self::CustomerBusy,
            RepoError::PriceCreditOverflow => Self::Internal(err.to_string()),
            RepoError::Invariant(msg) => Self::Internal(msg),
            RepoError::Database(db) => Self::Internal(db.to_string()),
        }
    }
}

fn map_account_error(err: customer_accounts_repo::RepoError) -> DebitNotesError {
    match err {
        customer_accounts_repo::RepoError::CustomerNotFound => DebitNotesError::CustomerNotFound,
        customer_accounts_repo::RepoError::CustomerBusy => DebitNotesError::CustomerBusy,
        customer_accounts_repo::RepoError::Database(db) => {
            DebitNotesError::Internal(db.to_string())
        }
        other => DebitNotesError::Internal(other.to_string()),
    }
}

fn normalize_note(raw: Option<&str>) -> Result<Option<&str>, DebitNotesError> {
    let Some(trimmed) = raw.map(str::trim) else {
        return Ok(None);
    };
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_NOTE_LEN {
        return Err(DebitNotesError::NoteTooLong);
    }
    Ok(Some(trimmed))
}

fn normalize_idempotency_key(raw: Option<&str>) -> Result<Option<&str>, DebitNotesError> {
    crate::accounts::normalize_idempotency_key(raw).map_err(|err| match err {
        IdempotencyKeyError::Missing => DebitNotesError::IdempotencyKeyMissing,
        IdempotencyKeyError::TooLong => DebitNotesError::IdempotencyKeyTooLong,
    })
}

fn sorted_ids(ids: Option<&[Uuid]>) -> Option<Vec<String>> {
    let mut ids: Vec<String> = ids?.iter().map(Uuid::to_string).collect();
    ids.sort();
    ids.dedup();
    Some(ids)
}

fn replay_or_conflict(
    existing: Vec<(DebitNoteDetail, Option<String>)>,
    expected_hash: Option<&str>,
) -> Result<Vec<DebitNoteDetail>, DebitNotesError> {
    if existing
        .iter()
        .any(|(_, hash)| hash.as_deref() != expected_hash)
    {
        return Err(DebitNotesError::IdempotencyConflict);
    }
    Ok(existing.into_iter().map(|(detail, _)| detail).collect())
}

fn sum_totals(details: &[DebitNoteDetail]) -> Result<Decimal, DebitNotesError> {
    details
        .iter()
        .try_fold(Decimal::ZERO, |acc, detail| {
            acc.checked_add(detail.note.total)
        })
        .ok_or_else(|| DebitNotesError::Internal("debit-note total sum overflowed".to_string()))
}

pub struct CustomerPreviewResult {
    pub settings: AppSettings,
    pub preview: CustomerPriceUpdatePreview,
}

pub struct BatchPreviewResult {
    pub settings: AppSettings,
    pub customers: Vec<CustomerPriceUpdatePreview>,
}

pub struct EmitCustomerInput<'a> {
    pub sale_ids: Option<&'a [Uuid]>,
    pub note: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
    pub actor_id: Uuid,
}

pub struct CustomerEmitResult {
    pub debit_notes: Vec<DebitNoteDetail>,
    pub total_delta: Decimal,
    pub replayed: bool,
}

pub struct ApplyBatchInput<'a> {
    pub customer_ids: Option<&'a [Uuid]>,
    pub sale_ids: Option<&'a [Uuid]>,
    pub note: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
    pub actor_id: Uuid,
}

pub struct BatchEmitResult {
    pub debit_notes: Vec<DebitNoteDetail>,
    pub total_delta: Decimal,
    pub replayed: bool,
}

pub struct ReverseDebitNoteInput {
    pub reason: String,
    pub idempotency_key: Option<String>,
    pub actor_id: Uuid,
}

/// Live per-customer preview. Missing customers are a 404 even while the
/// feature is disabled, so the screen can distinguish them.
pub async fn preview_customer(
    pool: &PgPool,
    customer_id: Uuid,
) -> Result<CustomerPreviewResult, DebitNotesError> {
    let settings = settings_repo::get(pool).await?;
    let customer = repository::find_customer_header(pool, customer_id)
        .await?
        .ok_or(DebitNotesError::CustomerNotFound)?;

    if !settings.unpaid_sale_price_update_enabled {
        return Ok(CustomerPreviewResult {
            settings,
            preview: CustomerPriceUpdatePreview {
                customer_id,
                customer_name: customer.name,
                customer_tax_id: customer.tax_id,
                open_outstanding_total: Decimal::ZERO,
                baseline_basket_total: Decimal::ZERO,
                new_basket_total: Decimal::ZERO,
                total_delta: Decimal::ZERO,
                sales: Vec::new(),
            },
        });
    }

    let today = settings_repo::business_today(pool).await?;
    let price_settings = PriceUpdateSettings::from(&settings);
    let mut preview =
        pricing::preview_customer_price_updates(pool, customer_id, &price_settings, today).await?;
    if preview.customer_name.is_empty() {
        preview.customer_name = customer.name;
        preview.customer_tax_id = customer.tax_id;
    }

    Ok(CustomerPreviewResult { settings, preview })
}

/// Live global batch preview across every customer with an eligible open sale.
pub async fn preview_batch(pool: &PgPool) -> Result<BatchPreviewResult, DebitNotesError> {
    let settings = settings_repo::get(pool).await?;
    if !settings.unpaid_sale_price_update_enabled {
        return Ok(BatchPreviewResult {
            settings,
            customers: Vec::new(),
        });
    }

    let today = settings_repo::business_today(pool).await?;
    let price_settings = PriceUpdateSettings::from(&settings);
    let customers =
        pricing::preview_all_customers_price_updates(pool, &price_settings, today).await?;
    Ok(BatchPreviewResult {
        settings,
        customers,
    })
}

/// Emit manual price-update debit notes for one customer, optionally narrowed
/// to selected sales. Holds the customer advisory lock before reading the
/// preview and writing anything.
pub async fn emit_customer(
    pool: &PgPool,
    customer_id: Uuid,
    input: EmitCustomerInput<'_>,
) -> Result<CustomerEmitResult, DebitNotesError> {
    let note = normalize_note(input.note)?;
    let idempotency_key = normalize_idempotency_key(input.idempotency_key)?;
    let trigger = DebitNoteTriggerSource::ManualCustomer;
    let idempotency_hash = idempotency_key.map(|_| {
        repository::debit_note_idempotency_hash(&serde_json::json!([
            trigger.as_str(),
            customer_id.to_string(),
            sorted_ids(input.sale_ids),
            note
        ]))
    });

    let settings = settings_repo::get(pool).await?;
    if !settings.unpaid_sale_price_update_enabled {
        return Err(DebitNotesError::FeatureDisabled);
    }
    let price_settings = PriceUpdateSettings::from(&settings);

    let mut tx = pool.begin().await?;
    let _lock = customer_accounts_repo::lock_customer(&mut tx, customer_id)
        .await
        .map_err(map_account_error)?;

    if let Some(key) = idempotency_key {
        let existing =
            repository::find_debit_notes_by_request_key_in(&mut tx, trigger, key, None).await?;
        if !existing.is_empty() {
            let existing = replay_or_conflict(existing, idempotency_hash.as_deref())?;
            let total_delta = sum_totals(&existing)?;
            tx.commit().await?;
            return Ok(CustomerEmitResult {
                debit_notes: existing,
                total_delta,
                replayed: true,
            });
        }
    }

    let today = settings_repo::business_today(&mut *tx).await?;
    let preview =
        pricing::preview_customer_price_updates(&mut *tx, customer_id, &price_settings, today)
            .await?;

    let selected: Vec<SalePriceUpdatePreview> = match input.sale_ids {
        Some(requested) => {
            for sale_id in requested {
                let belongs: bool = sqlx::query_scalar(
                    "SELECT EXISTS (
                         SELECT 1 FROM sales WHERE id = $1 AND customer_id = $2
                     )",
                )
                .bind(sale_id)
                .bind(customer_id)
                .fetch_one(&mut *tx)
                .await?;
                if !belongs {
                    return Err(DebitNotesError::Validation(format!(
                        "sale {sale_id} does not belong to this customer"
                    )));
                }
                if !preview.sales.iter().any(|sale| sale.sale_id == *sale_id) {
                    return Err(DebitNotesError::Validation(format!(
                        "sale {sale_id} has no pending price update"
                    )));
                }
            }
            let requested_set: HashSet<Uuid> = requested.iter().copied().collect();
            preview
                .sales
                .into_iter()
                .filter(|sale| requested_set.contains(&sale.sale_id))
                .collect()
        }
        None => preview.sales,
    };

    if selected.is_empty() {
        return Err(DebitNotesError::NoEligibleUpdates);
    }

    let mut debit_notes = Vec::with_capacity(selected.len());
    for sale_preview in &selected {
        let detail = repository::emit_debit_note_in(
            &mut tx,
            input.actor_id,
            sale_preview,
            trigger,
            note,
            idempotency_key,
            idempotency_hash.as_deref(),
        )
        .await?;
        debit_notes.push(detail);
    }
    let total_delta = sum_totals(&debit_notes)?;
    tx.commit().await?;

    Ok(CustomerEmitResult {
        debit_notes,
        total_delta,
        replayed: false,
    })
}

/// Apply manual batch price updates across customers. Customers are locked in
/// deterministic ascending `ledger_account_id` order so concurrent batch
/// requests cannot AB-BA deadlock.
pub async fn apply_batch(
    pool: &PgPool,
    input: ApplyBatchInput<'_>,
) -> Result<BatchEmitResult, DebitNotesError> {
    let note = normalize_note(input.note)?;
    let idempotency_key = normalize_idempotency_key(input.idempotency_key)?;
    let trigger = DebitNoteTriggerSource::ManualBatch;
    let idempotency_hash = idempotency_key.map(|_| {
        repository::debit_note_idempotency_hash(&serde_json::json!([
            trigger.as_str(),
            sorted_ids(input.customer_ids),
            sorted_ids(input.sale_ids),
            note
        ]))
    });

    let settings = settings_repo::get(pool).await?;
    if !settings.unpaid_sale_price_update_enabled {
        return Err(DebitNotesError::FeatureDisabled);
    }
    let price_settings = PriceUpdateSettings::from(&settings);

    let mut tx = pool.begin().await?;

    if let Some(key) = idempotency_key {
        let existing =
            repository::find_debit_notes_by_request_key_in(&mut tx, trigger, key, None).await?;
        if !existing.is_empty() {
            let existing = replay_or_conflict(existing, idempotency_hash.as_deref())?;
            let total_delta = sum_totals(&existing)?;
            tx.commit().await?;
            return Ok(BatchEmitResult {
                debit_notes: existing,
                total_delta,
                replayed: true,
            });
        }
    }

    let today = settings_repo::business_today(&mut *tx).await?;
    let mut previews =
        pricing::preview_all_customers_price_updates(&mut *tx, &price_settings, today).await?;

    if let Some(customer_ids) = input.customer_ids {
        for customer_id in customer_ids {
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM customers WHERE id = $1)")
                    .bind(customer_id)
                    .fetch_one(&mut *tx)
                    .await?;
            if !exists {
                return Err(DebitNotesError::Validation(format!(
                    "customer {customer_id} not found"
                )));
            }
        }
        let allowed: HashSet<Uuid> = customer_ids.iter().copied().collect();
        previews.retain(|preview| allowed.contains(&preview.customer_id));
    }

    let sale_filter: Option<HashSet<Uuid>> = if let Some(sale_ids) = input.sale_ids {
        for sale_id in sale_ids {
            let row: Option<(Uuid, String)> =
                sqlx::query_as("SELECT customer_id, status::text FROM sales WHERE id = $1")
                    .bind(sale_id)
                    .fetch_optional(&mut *tx)
                    .await?;
            let Some((customer_id, status)) = row else {
                return Err(DebitNotesError::Validation(format!(
                    "sale {sale_id} not found"
                )));
            };
            if status != "completed"
                || !previews.iter().any(|preview| {
                    preview.customer_id == customer_id
                        && preview.sales.iter().any(|sale| sale.sale_id == *sale_id)
                })
            {
                return Err(DebitNotesError::Validation(format!(
                    "sale {sale_id} has no pending price update"
                )));
            }
        }
        Some(sale_ids.iter().copied().collect())
    } else {
        None
    };

    if let Some(filter) = &sale_filter {
        for preview in &mut previews {
            preview.sales.retain(|sale| filter.contains(&sale.sale_id));
        }
    }
    previews.retain(|preview| !preview.sales.is_empty());

    if previews.is_empty() {
        return Err(DebitNotesError::NoEligibleUpdates);
    }

    let mut lock_order = Vec::with_capacity(previews.len());
    for preview in &previews {
        let account_id: Uuid =
            sqlx::query_scalar("SELECT ledger_account_id FROM customers WHERE id = $1")
                .bind(preview.customer_id)
                .fetch_one(&mut *tx)
                .await?;
        lock_order.push((account_id, preview.customer_id));
    }
    lock_order.sort_by_key(|(account_id, _)| *account_id);
    for (_, customer_id) in lock_order {
        customer_accounts_repo::lock_customer(&mut tx, customer_id)
            .await
            .map_err(map_account_error)?;
    }

    let mut debit_notes = Vec::new();
    for preview in previews {
        let mut current = pricing::preview_customer_price_updates(
            &mut *tx,
            preview.customer_id,
            &price_settings,
            today,
        )
        .await?;
        if let Some(filter) = &sale_filter {
            current.sales.retain(|sale| filter.contains(&sale.sale_id));
        }
        for sale_preview in &current.sales {
            let detail = repository::emit_debit_note_in(
                &mut tx,
                input.actor_id,
                sale_preview,
                trigger,
                note,
                idempotency_key,
                idempotency_hash.as_deref(),
            )
            .await?;
            debit_notes.push(detail);
        }
    }

    if debit_notes.is_empty() {
        return Err(DebitNotesError::NoEligibleUpdates);
    }
    let total_delta = sum_totals(&debit_notes)?;
    tx.commit().await?;

    Ok(BatchEmitResult {
        debit_notes,
        total_delta,
        replayed: false,
    })
}

/// Read one debit note, scoped to its customer.
pub async fn get_detail(
    pool: &PgPool,
    customer_id: Uuid,
    debit_note_id: Uuid,
) -> Result<DebitNoteDetail, DebitNotesError> {
    repository::find_debit_note_by_id_for_customer(pool, customer_id, debit_note_id)
        .await?
        .ok_or(DebitNotesError::DebitNoteNotFound)
}

/// Reverse a debit note's ledger entry under the customer advisory lock.
pub async fn reverse(
    pool: &PgPool,
    customer_id: Uuid,
    debit_note_id: Uuid,
    input: ReverseDebitNoteInput,
) -> Result<DebitNoteDetail, DebitNotesError> {
    let reason = ledger::normalize_reversal_reason(&input.reason)
        .map_err(|err| DebitNotesError::Validation(err.to_string()))?;
    let idempotency_key = normalize_idempotency_key(input.idempotency_key.as_deref())?;

    let mut tx = pool.begin().await?;
    let lock = customer_accounts_repo::lock_customer(&mut tx, customer_id)
        .await
        .map_err(map_account_error)?;
    let detail = repository::reverse_debit_note_in(
        &mut tx,
        &lock,
        debit_note_id,
        &reason,
        idempotency_key,
        input.actor_id,
    )
    .await?;

    tx.commit()
        .await
        .map_err(|err| DebitNotesError::from(repository::map_commit_error(err)))?;
    Ok(detail)
}
