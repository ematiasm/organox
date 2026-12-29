//! Debit-note SQL and transactional emission.
//!
//! Every new query here uses runtime `sqlx::query*` calls so the offline
//! `.sqlx/` cache stays valid until `make prepare` regenerates it.

use std::str::FromStr;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::{PgConnection, PgExecutor, PgPool, Postgres, Transaction};
use uuid::{Uuid, uuid};

use super::model::{DebitNote, DebitNoteDetail, DebitNoteItem, DebitNoteTriggerSource};
use super::pricing::SalePriceUpdatePreview;
use crate::auth::ActorRef;
use crate::customer_accounts::repository::CustomerLock;
use crate::db::violated_constraint;
use crate::ledger::{
    self, JournalEntrySource, JournalEntryType, JournalLineKind, NewAllocation, NewJournalEntry,
    NewJournalLine, NewReversal, ReversalError, SALES_REVENUE_ACCOUNT_ID,
};

/// Fixed scope for debit-note request idempotency keys. Per-note ledger keys
/// append the sale id, so one request key can emit several debit notes.
pub const DEBIT_NOTE_IDEMPOTENCY_SCOPE: Uuid = uuid!("00000000-0000-4000-8000-00000000d001");

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("customer not found")]
    CustomerNotFound,

    #[error("debit note not found")]
    DebitNoteNotFound,

    #[error("this debit note has already been reversed")]
    AlreadyReversed,

    #[error(
        "reversing this debit note would leave active credit notes above the restored sale cap"
    )]
    ReversalBlocked,

    #[error("the idempotency key was already used with a different request")]
    IdempotencyConflict,

    #[error("the customer account is busy, retry")]
    CustomerBusy,

    #[error("the price credit exceeds the sale's open charges")]
    PriceCreditOverflow,

    #[error("invalid debit note state: {0}")]
    Invariant(String),

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

fn db_code_is(err: &sqlx::Error, code: &str) -> bool {
    match err {
        sqlx::Error::Database(db) => db.code().as_deref() == Some(code),
        _ => false,
    }
}

fn map_reversal_database_error(err: sqlx::Error) -> RepoError {
    if db_code_is(&err, "55P03") {
        return RepoError::CustomerBusy;
    }
    if db_code_is(&err, "23514") {
        return RepoError::ReversalBlocked;
    }
    RepoError::Database(err)
}

/// Prefix shared by every debit note ledger key emitted for one request key.
///
/// Length-prefixing makes the prefix unambiguous even when one request key is
/// itself a prefix of another (for example `"a"` and `"a:b"`).
pub fn debit_note_key_prefix(source: DebitNoteTriggerSource, key: &str) -> String {
    format!("v1:{}:{}:{}:", source.as_str(), key.chars().count(), key)
}

/// Ledger idempotency key for one emitted debit note.
pub fn debit_note_ledger_key(source: DebitNoteTriggerSource, key: &str, sale_id: Uuid) -> String {
    format!("{}{sale_id}", debit_note_key_prefix(source, key))
}

/// Canonical SHA-256 fingerprint for a debit-note request payload.
pub fn debit_note_idempotency_hash(payload: &serde_json::Value) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(payload.to_string().as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Debug, sqlx::FromRow)]
struct CustomerHeaderRow {
    name: String,
    tax_id: Option<String>,
    ledger_account_id: Uuid,
}

#[derive(Debug, Clone)]
pub struct CustomerHeader {
    pub name: String,
    pub tax_id: Option<String>,
    pub ledger_account_id: Uuid,
}

pub async fn find_customer_header<'e, E: PgExecutor<'e>>(
    executor: E,
    customer_id: Uuid,
) -> Result<Option<CustomerHeader>, sqlx::Error> {
    let row = sqlx::query_as::<_, CustomerHeaderRow>(
        r#"
        SELECT name, tax_id, ledger_account_id
        FROM customers
        WHERE id = $1
        "#,
    )
    .bind(customer_id)
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|r| CustomerHeader {
        name: r.name,
        tax_id: r.tax_id,
        ledger_account_id: r.ledger_account_id,
    }))
}

#[derive(Debug, sqlx::FromRow)]
struct NoteHeaderRow {
    id: Uuid,
    doc_number: i64,
    sale_id: Uuid,
    sale_doc_number: Option<i64>,
    customer_id: Uuid,
    customer_name: String,
    customer_tax_id: Option<String>,
    total: Decimal,
    unpaid_ratio: Decimal,
    baseline_basket_total: Decimal,
    new_basket_total: Decimal,
    trigger_source: String,
    note: Option<String>,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    is_reversed: bool,
    reversal_entry_id: Option<Uuid>,
    reversed_at: Option<DateTime<Utc>>,
    reversal_reason: Option<String>,
    operator_id: Option<Uuid>,
    operator_display_name: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct NoteItemRow {
    id: Uuid,
    sale_item_id: Uuid,
    product_id: Uuid,
    product_name: String,
    sku: Option<String>,
    unit_code: String,
    net_quantity: Decimal,
    previous_unit_price: Decimal,
    new_unit_price: Decimal,
    delta_amount: Decimal,
}

/// Load one full debit note inside an existing connection. `customer_id`
/// narrows the lookup so a wrong-customer read is indistinguishable from a
/// missing document.
pub async fn find_debit_note_by_id_in(
    conn: &mut PgConnection,
    customer_id: Option<Uuid>,
    debit_note_id: Uuid,
) -> Result<Option<DebitNoteDetail>, sqlx::Error> {
    let row = sqlx::query_as::<_, NoteHeaderRow>(
        r#"
        SELECT dn.id,
               dn.doc_number,
               dn.sale_id,
               s.doc_number AS sale_doc_number,
               dn.customer_id,
               dn.customer_name,
               dn.customer_tax_id,
               dn.total,
               dn.unpaid_ratio,
               dn.baseline_basket_total,
               dn.new_basket_total,
               dn.trigger_source,
               dn.note,
               dn.created_by,
               dn.created_at,
               (rev.id IS NOT NULL) AS is_reversed,
               rev.id AS reversal_entry_id,
               rev.posted_at AS reversed_at,
               rev.note AS reversal_reason,
               u.id AS operator_id,
               u.display_name AS operator_display_name
        FROM debit_notes dn
        JOIN sales s ON s.id = dn.sale_id
        LEFT JOIN journal_entries je
               ON je.debit_note_id = dn.id
              AND je.entry_type = 'debit_note'::journal_entry_type
        LEFT JOIN journal_entries rev ON rev.reverses_entry_id = je.id
        LEFT JOIN users u ON u.id = dn.created_by
        WHERE dn.id = $2
          AND ($1::uuid IS NULL OR dn.customer_id = $1)
        "#,
    )
    .bind(customer_id)
    .bind(debit_note_id)
    .fetch_optional(&mut *conn)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let trigger_source = DebitNoteTriggerSource::from_str(&row.trigger_source).map_err(|msg| {
        sqlx::Error::Decode(Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            msg,
        )))
    })?;

    let item_rows = sqlx::query_as::<_, NoteItemRow>(
        r#"
        SELECT id,
               sale_item_id,
               product_id,
               product_name,
               sku,
               unit_code,
               net_quantity,
               previous_unit_price,
               new_unit_price,
               delta_amount
        FROM debit_note_items
        WHERE debit_note_id = $1
        ORDER BY id ASC
        "#,
    )
    .bind(debit_note_id)
    .fetch_all(&mut *conn)
    .await?;

    let items = item_rows
        .into_iter()
        .map(|item| DebitNoteItem {
            id: item.id,
            sale_item_id: item.sale_item_id,
            product_id: item.product_id,
            product_name: item.product_name,
            sku: item.sku,
            unit_code: item.unit_code,
            net_quantity: item.net_quantity,
            previous_unit_price: item.previous_unit_price,
            new_unit_price: item.new_unit_price,
            delta_amount: item.delta_amount,
        })
        .collect();

    Ok(Some(DebitNoteDetail {
        note: DebitNote {
            id: row.id,
            doc_number: row.doc_number,
            sale_id: row.sale_id,
            sale_doc_number: row.sale_doc_number,
            customer_id: row.customer_id,
            customer_name: row.customer_name,
            customer_tax_id: row.customer_tax_id,
            total: row.total,
            unpaid_ratio: row.unpaid_ratio,
            baseline_basket_total: row.baseline_basket_total,
            new_basket_total: row.new_basket_total,
            trigger_source,
            note: row.note,
            created_by: row.created_by,
            created_at: row.created_at,
            is_reversed: row.is_reversed,
            reversal_entry_id: row.reversal_entry_id,
            reversed_at: row.reversed_at,
            reversal_reason: row.reversal_reason,
            operator: ActorRef::from_optional(row.operator_id, row.operator_display_name),
        },
        items,
    }))
}

/// Read a debit note by id, scoped to its customer.
pub async fn find_debit_note_by_id_for_customer(
    pool: &PgPool,
    customer_id: Uuid,
    debit_note_id: Uuid,
) -> Result<Option<DebitNoteDetail>, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    find_debit_note_by_id_in(&mut conn, Some(customer_id), debit_note_id).await
}

/// Existing debit notes emitted for a request key, optionally scoped to one
/// customer. Used for idempotent replay before a new preview is computed.
pub async fn find_debit_notes_by_request_key_in(
    conn: &mut PgConnection,
    source: DebitNoteTriggerSource,
    key: &str,
    customer_id: Option<Uuid>,
) -> Result<Vec<(DebitNoteDetail, Option<String>)>, sqlx::Error> {
    let prefix = debit_note_key_prefix(source, key);
    let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"
        SELECT dn.id, je.idempotency_hash
        FROM journal_entries je
        JOIN debit_notes dn ON dn.id = je.debit_note_id
        WHERE je.idempotency_scope = $1
          AND je.entry_type = 'debit_note'::journal_entry_type
          AND left(je.idempotency_key, length($2)) = $2
          AND ($3::uuid IS NULL OR dn.customer_id = $3)
        ORDER BY dn.doc_number ASC
        "#,
    )
    .bind(DEBIT_NOTE_IDEMPOTENCY_SCOPE)
    .bind(&prefix)
    .bind(customer_id)
    .fetch_all(&mut *conn)
    .await?;

    let mut details = Vec::with_capacity(rows.len());
    for (id, idempotency_hash) in rows {
        if let Some(detail) = find_debit_note_by_id_in(&mut *conn, None, id).await? {
            details.push((detail, idempotency_hash));
        }
    }
    Ok(details)
}

/// Emit one append-only debit note for a computed sale preview inside the
/// caller's transaction.
///
/// `idempotency_key` is the caller's request key; the helper derives a unique
/// ledger key per sale so a multi-sale request can emit several notes under
/// one retry key. An already-emitted note for the same key and sale is returned
/// without writing again.
pub async fn emit_debit_note_in(
    tx: &mut Transaction<'_, Postgres>,
    actor_id: Uuid,
    preview: &SalePriceUpdatePreview,
    trigger_source: DebitNoteTriggerSource,
    note: Option<&str>,
    idempotency_key: Option<&str>,
    idempotency_hash: Option<&str>,
) -> Result<DebitNoteDetail, RepoError> {
    let stored_key =
        idempotency_key.map(|key| debit_note_ledger_key(trigger_source, key, preview.sale_id));

    if let Some(key) = stored_key.as_deref() {
        let existing: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT je.debit_note_id
            FROM journal_entries je
            WHERE je.idempotency_scope = $1
              AND je.entry_type = 'debit_note'::journal_entry_type
              AND je.idempotency_key = $2
            "#,
        )
        .bind(DEBIT_NOTE_IDEMPOTENCY_SCOPE)
        .bind(key)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(existing_id) = existing {
            return find_debit_note_by_id_in(tx, None, existing_id)
                .await?
                .ok_or_else(|| {
                    RepoError::Invariant(format!("idempotent debit note {existing_id} is missing"))
                });
        }
    }

    let conn: &mut PgConnection = tx;
    let customer = sqlx::query_as::<_, CustomerHeaderRow>(
        "SELECT name, tax_id, ledger_account_id FROM customers WHERE id = $1",
    )
    .bind(preview.customer_id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::CustomerNotFound)?;

    let debit_note_id = Uuid::now_v7();
    let (doc_number, created_at): (i64, DateTime<Utc>) = sqlx::query_as(
        r#"
        INSERT INTO debit_notes
            (id, sale_id, customer_id, customer_name, customer_tax_id, total,
             unpaid_ratio, baseline_basket_total, new_basket_total, trigger_source,
             note, created_by)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
        RETURNING doc_number, created_at
        "#,
    )
    .bind(debit_note_id)
    .bind(preview.sale_id)
    .bind(preview.customer_id)
    .bind(&customer.name)
    .bind(&customer.tax_id)
    .bind(preview.total_delta)
    .bind(preview.unpaid_ratio)
    .bind(preview.baseline_basket_total)
    .bind(preview.new_basket_total)
    .bind(trigger_source.as_str())
    .bind(note)
    .bind(actor_id)
    .fetch_one(&mut *conn)
    .await?;

    let mut items = Vec::with_capacity(preview.items.len());
    for item in &preview.items {
        let item_id = Uuid::now_v7();
        sqlx::query(
            r#"
            INSERT INTO debit_note_items
                (id, debit_note_id, sale_id, sale_item_id, product_id, product_name,
                 sku, unit_code, net_quantity, previous_unit_price, new_unit_price,
                 delta_amount)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            "#,
        )
        .bind(item_id)
        .bind(debit_note_id)
        .bind(preview.sale_id)
        .bind(item.sale_item_id)
        .bind(item.product_id)
        .bind(&item.product_name)
        .bind(&item.sku)
        .bind(&item.unit_code)
        .bind(item.net_quantity)
        .bind(item.previous_unit_price)
        .bind(item.new_unit_price)
        .bind(item.delta_amount)
        .execute(&mut *conn)
        .await?;

        items.push(DebitNoteItem {
            id: item_id,
            sale_item_id: item.sale_item_id,
            product_id: item.product_id,
            product_name: item.product_name.clone(),
            sku: item.sku.clone(),
            unit_code: item.unit_code.clone(),
            net_quantity: item.net_quantity,
            previous_unit_price: item.previous_unit_price,
            new_unit_price: item.new_unit_price,
            delta_amount: item.delta_amount,
        });
    }

    let amount = preview.total_delta.abs();
    if amount.is_zero() {
        return Err(RepoError::Invariant(
            "a zero-total debit note cannot be emitted".to_string(),
        ));
    }

    let mut price_credit_line_id = None;
    let lines = if preview.total_delta > Decimal::ZERO {
        vec![
            NewJournalLine::debit(customer.ledger_account_id, JournalLineKind::Charge, amount),
            NewJournalLine::credit(
                SALES_REVENUE_ACCOUNT_ID,
                JournalLineKind::RevenueLeg,
                amount,
            ),
        ]
    } else {
        let price_credit = NewJournalLine::credit(
            customer.ledger_account_id,
            JournalLineKind::PriceCredit,
            amount,
        );
        price_credit_line_id = Some(price_credit.id);
        vec![
            NewJournalLine::debit(
                SALES_REVENUE_ACCOUNT_ID,
                JournalLineKind::RevenueLeg,
                amount,
            ),
            price_credit,
        ]
    };

    ledger::post_entry(
        &mut *conn,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::DebitNote,
            source: JournalEntrySource::DebitNote(debit_note_id),
            reverses_entry_id: None,
            idempotency_scope: stored_key.as_ref().map(|_| DEBIT_NOTE_IDEMPOTENCY_SCOPE),
            idempotency_key: stored_key.as_deref(),
            idempotency_hash: stored_key.as_ref().and(idempotency_hash),
            note,
            created_by: actor_id,
            lines,
        },
    )
    .await?;

    if let Some(source_line_id) = price_credit_line_id {
        let open_lines =
            ledger::repository::open_charge_lines_for_sale(&mut *conn, preview.sale_id).await?;
        let mut remaining = amount;
        let mut allocations = Vec::new();
        for open in open_lines {
            if remaining.is_zero() {
                break;
            }
            let take = remaining.min(open.outstanding);
            if take > Decimal::ZERO {
                allocations.push(NewAllocation {
                    source_line_id,
                    target_line_id: open.line_id,
                    amount: take,
                });
                remaining = remaining.checked_sub(take).ok_or_else(|| {
                    RepoError::Invariant("price-credit subtraction overflowed".to_string())
                })?;
            }
        }
        if !remaining.is_zero() {
            return Err(RepoError::PriceCreditOverflow);
        }
        ledger::insert_allocations(&mut *conn, &allocations).await?;
    }

    let operator_row: Option<(Uuid, String)> =
        sqlx::query_as("SELECT id, display_name FROM users WHERE id = $1")
            .bind(actor_id)
            .fetch_optional(&mut *conn)
            .await?;
    let operator = operator_row.map(|(id, display_name)| ActorRef { id, display_name });

    Ok(DebitNoteDetail {
        note: DebitNote {
            id: debit_note_id,
            doc_number,
            sale_id: preview.sale_id,
            sale_doc_number: preview.doc_number,
            customer_id: preview.customer_id,
            customer_name: customer.name,
            customer_tax_id: customer.tax_id,
            total: preview.total_delta,
            unpaid_ratio: preview.unpaid_ratio,
            baseline_basket_total: preview.baseline_basket_total,
            new_basket_total: preview.new_basket_total,
            trigger_source,
            note: note.map(str::to_string),
            created_by: actor_id,
            created_at,
            is_reversed: false,
            reversal_entry_id: None,
            reversed_at: None,
            reversal_reason: None,
            operator,
        },
        items,
    })
}

/// Reverse one debit note's ledger entry inside the caller's transaction.
///
/// The caller must already hold `lock` (the customer advisory lock) so the
/// reversal serializes with every other account writer. Constraint-trigger
/// failures (SQLSTATE `23514` from `debit_note_reversal_fits_credit_notes`)
/// may surface at commit; the service maps those to `409 Conflict` too.
pub async fn reverse_debit_note_in(
    tx: &mut Transaction<'_, Postgres>,
    lock: &CustomerLock,
    debit_note_id: Uuid,
    reason: &str,
    idempotency_key: Option<&str>,
    actor_id: Uuid,
) -> Result<DebitNoteDetail, RepoError> {
    let conn: &mut PgConnection = tx;
    let owner: Option<Uuid> =
        sqlx::query_scalar("SELECT customer_id FROM debit_notes WHERE id = $1")
            .bind(debit_note_id)
            .fetch_optional(&mut *conn)
            .await?;
    if owner != Some(lock.customer_id()) {
        return Err(RepoError::DebitNoteNotFound);
    }

    let entry_id: Option<Uuid> = sqlx::query_scalar(
        r#"
        SELECT id
        FROM journal_entries
        WHERE debit_note_id = $1
          AND entry_type = 'debit_note'::journal_entry_type
          AND reverses_entry_id IS NULL
        "#,
    )
    .bind(debit_note_id)
    .fetch_optional(&mut *conn)
    .await?;
    let entry_id = entry_id.ok_or_else(|| {
        RepoError::Invariant(format!(
            "debit note {debit_note_id} has no linked debit_note journal entry"
        ))
    })?;

    let idempotency_hash =
        idempotency_key.map(|_| ledger::reversal_idempotency_hash(entry_id, reason));

    ledger::post_reversal(
        &mut *conn,
        NewReversal {
            reverses_entry_id: entry_id,
            idempotency_scope: idempotency_key.map(|_| entry_id),
            idempotency_key,
            idempotency_hash: idempotency_hash.as_deref(),
            note: Some(reason),
            created_by: actor_id,
        },
    )
    .await
    .map_err(|err| match err {
        ReversalError::TargetNotFound(_) => RepoError::DebitNoteNotFound,
        ReversalError::AlreadyReversed(_) => RepoError::AlreadyReversed,
        ReversalError::IdempotencyConflict => RepoError::IdempotencyConflict,
        ReversalError::TargetIsReversal(_) => RepoError::Invariant(
            "a debit note journal entry cannot itself be a reversal".to_string(),
        ),
        ReversalError::Database(sql) => map_reversal_database_error(sql),
    })?;

    find_debit_note_by_id_in(&mut *conn, Some(lock.customer_id()), debit_note_id)
        .await?
        .ok_or(RepoError::DebitNoteNotFound)
}

/// Map a deferred constraint-trigger failure at commit time to the conflict
/// the reversal endpoint exposes. SQLSTATE `23514` here is the
/// `debit_note_reversal_fits_credit_notes` guard.
pub fn map_commit_error(err: sqlx::Error) -> RepoError {
    if db_code_is(&err, "23514") {
        return RepoError::ReversalBlocked;
    }
    if violated_constraint(&err).is_some_and(|name| name.contains("debit_note_reversal")) {
        return RepoError::ReversalBlocked;
    }
    RepoError::Database(err)
}
