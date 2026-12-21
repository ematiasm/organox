//! Transactional contra-entry reversal for credit notes.
//!
//! # Lock order
//!
//! Strictly follows the global lock hierarchy
//! (`document -> products (product_id ASC) -> party ledger account -> journal entry`):
//!
//! 1. `SET LOCAL lock_timeout = '5s'`
//! 2. Parent `sales` row `FOR NO KEY UPDATE`
//! 3. Affected `products` rows `FOR NO KEY UPDATE` in deterministic
//!    `product_id ASC` order (conflicts with `FOR UPDATE` and `FOR NO KEY UPDATE`
//!    to serialize stock outflows, while staying compatible with PostgreSQL's
//!    `FOR KEY SHARE` FK RI locks acquired by concurrent `credit_notes::create`
//!    inserting `credit_note_items` / `stock_movements` under the customer
//!    advisory lock)
//! 4. Customer AR `ledger_account_id` advisory lock (when the parent sale has a
//!    registered customer)
//! 5. Target `journal_entries` row `FOR UPDATE` inside [`crate::ledger::post_reversal`]
//!
//! Matching `sales::complete`, `credit_notes::create`, `purchase_returns::create`,
//! and `payments::reversals` prevents AB-BA deadlocks across concurrent
//! checkouts, returns, receipts, credit refunds, and reversals.

use rust_decimal::Decimal;
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

use super::model::CreditNoteDetail;
use super::repository::{self, RepoError};
use crate::catalog::model::{MovementReason, StockMovementSource};
use crate::ledger::{self, JournalEntryType, NewReversal, ReversalError};

#[derive(Debug, thiserror::Error)]
pub enum CreditNoteReversalError {
    #[error("credit note not found")]
    NotFound,

    #[error("zero-total credit notes have no ledger entry to reverse")]
    ZeroTotalNoLedgerEntry,

    #[error("the sale, product, or customer account is busy, retry")]
    Busy,

    #[error("this credit note has already been reversed")]
    AlreadyReversed,

    #[error("this idempotency key was already used with a different reversal payload")]
    IdempotencyConflict,

    #[error(
        "cannot reverse credit note because its credit has an active credit refund; reverse the credit refund first"
    )]
    DownstreamCreditRefundActive,

    #[error("insufficient stock for {product_name}: available {available}, requested {required}")]
    InsufficientStock {
        product_name: String,
        available: Decimal,
        required: Decimal,
    },

    #[error(transparent)]
    Internal(#[from] RepoError),
}

impl From<sqlx::Error> for CreditNoteReversalError {
    fn from(err: sqlx::Error) -> Self {
        Self::Internal(RepoError::Database(err))
    }
}

fn map_lock_error(err: sqlx::Error) -> CreditNoteReversalError {
    if let sqlx::Error::Database(ref db_err) = err
        && db_err.code().as_deref() == Some("55P03")
    {
        return CreditNoteReversalError::Busy;
    }
    CreditNoteReversalError::Internal(RepoError::Database(err))
}

struct ReturnStockMovement {
    product_id: Uuid,
    product_name: String,
    quantity: Decimal,
}

/// Aggregate total required reversal quantity per `product_id`, ordered by
/// `product_id ASC` so locking and availability checks are deterministic even
/// when multiple return movements reference the same product.
fn aggregate_required_stock(
    movements: &[ReturnStockMovement],
) -> BTreeMap<Uuid, (String, Decimal)> {
    let mut required: BTreeMap<Uuid, (String, Decimal)> = BTreeMap::new();
    for mv in movements {
        required
            .entry(mv.product_id)
            .and_modify(|(_, qty)| *qty += mv.quantity)
            .or_insert_with(|| (mv.product_name.clone(), mv.quantity));
    }
    required
}

/// Reverse one credit note atomically via a mirrored contra journal entry and
/// `credit_note_reversal` stock movements, returning its updated
/// [`CreditNoteDetail`] projection.
pub async fn reverse_credit_note(
    pool: &PgPool,
    credit_note_id: Uuid,
    reason: &str,
    idempotency_key: Option<&str>,
    actor_id: Uuid,
) -> Result<CreditNoteDetail, CreditNoteReversalError> {
    let mut tx = pool.begin().await?;

    let target = sqlx::query!(
        r#"
        SELECT cn.sale_id,
               s.customer_id,
               c.ledger_account_id AS "customer_account_id?",
               cn_je.id AS "journal_entry_id?"
        FROM credit_notes cn
        JOIN sales s ON s.id = cn.sale_id
        LEFT JOIN customers c ON c.id = s.customer_id
        LEFT JOIN journal_entries cn_je
          ON cn_je.credit_note_id = cn.id
         AND cn_je.entry_type = 'credit_note'
        WHERE cn.id = $1
        "#,
        credit_note_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(CreditNoteReversalError::NotFound)?;

    let Some(cn_entry_id) = target.journal_entry_id else {
        return Err(CreditNoteReversalError::ZeroTotalNoLedgerEntry);
    };

    if target.customer_id.is_some() && target.customer_account_id.is_none() {
        return Err(CreditNoteReversalError::Internal(RepoError::Database(
            sqlx::Error::Protocol(format!(
                "credit note {credit_note_id} customer is missing a ledger account"
            )),
        )));
    }

    sqlx::query!("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await?;

    // Lock 1: parent sale row FOR NO KEY UPDATE (matches credit_notes::create
    // and stays compatible with PostgreSQL FOR KEY SHARE FK checks).
    sqlx::query_scalar!(
        "SELECT id FROM sales WHERE id = $1 FOR NO KEY UPDATE",
        target.sale_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_lock_error)?
    .ok_or(CreditNoteReversalError::NotFound)?;

    let return_movements: Vec<ReturnStockMovement> = sqlx::query!(
        r#"
        SELECT sm.product_id,
               p.name AS "product_name!",
               sm.quantity
        FROM stock_movements sm
        JOIN products p ON p.id = sm.product_id
        WHERE sm.credit_note_id = $1
          AND sm.reason = 'return'
        ORDER BY sm.id ASC
        "#,
        credit_note_id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| ReturnStockMovement {
        product_id: row.product_id,
        product_name: row.product_name,
        quantity: row.quantity,
    })
    .collect();

    let required_by_product = aggregate_required_stock(&return_movements);

    // Lock 2: affected products FOR NO KEY UPDATE in deterministic
    // product_id ASC order. `FOR NO KEY UPDATE` still conflicts with
    // `FOR UPDATE` and `FOR NO KEY UPDATE` (serializing concurrent stock
    // outflows), while staying compatible with PostgreSQL's `FOR KEY SHARE`
    // FK checks from concurrent `credit_notes::create` under the customer lock.
    for &product_id in required_by_product.keys() {
        sqlx::query_scalar!(
            "SELECT id FROM products WHERE id = $1 FOR NO KEY UPDATE",
            product_id
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_lock_error)?;
    }

    // Lock 3: customer AR ledger account advisory lock (when registered customer).
    if let Some(customer_account_id) = target.customer_account_id {
        let _account_lock = ledger::lock_account(&mut tx, customer_account_id)
            .await
            .map_err(map_lock_error)?;
    }

    let idempotency_hash =
        idempotency_key.map(|_| ledger::reversal_idempotency_hash(cn_entry_id, reason));

    // Check scoped idempotency BEFORE already_reversed, downstream credit
    // refund guard, and stock availability guard so an identical retry always
    // returns 200 OK even if returned stock was later consumed.
    if let Some(key) = idempotency_key
        && let Some(existing) =
            ledger::find_idempotent_entry(&mut tx, cn_entry_id, JournalEntryType::Reversal, key)
                .await?
    {
        if existing.idempotency_hash.as_deref() != idempotency_hash.as_deref() {
            return Err(CreditNoteReversalError::IdempotencyConflict);
        }
        let detail = repository::load_note_by_id_in(&mut tx, credit_note_id)
            .await?
            .ok_or(CreditNoteReversalError::NotFound)?;
        tx.commit().await?;
        return Ok(detail);
    }

    let already_reversed = sqlx::query_scalar!(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM journal_entries
            WHERE reverses_entry_id = $1
        ) AS "exists!"
        "#,
        cn_entry_id
    )
    .fetch_one(&mut *tx)
    .await?;

    if already_reversed {
        return Err(CreditNoteReversalError::AlreadyReversed);
    }

    let has_credit_refund = ledger::has_active_downstream_credit_refund(&mut *tx, cn_entry_id)
        .await
        .map_err(|err| {
            CreditNoteReversalError::Internal(RepoError::Database(sqlx::Error::Protocol(
                err.to_string(),
            )))
        })?;
    if has_credit_refund {
        return Err(CreditNoteReversalError::DownstreamCreditRefundActive);
    }

    // Stock availability guard: reversing a credit note subtracts the returned
    // inventory via `credit_note_reversal` (-1), so every affected product must
    // still have at least the aggregated returned quantity on hand.
    for (&product_id, (product_name, required)) in &required_by_product {
        let available: Decimal = sqlx::query_scalar!(
            r#"
            SELECT COALESCE(SUM(
                CASE reason
                    WHEN 'purchase'                 THEN quantity
                    WHEN 'return'                   THEN quantity
                    WHEN 'purchase_return_reversal' THEN quantity
                    WHEN 'adjustment'               THEN quantity
                    WHEN 'sale'                     THEN -quantity
                    WHEN 'purchase_return'          THEN -quantity
                    WHEN 'credit_note_reversal'     THEN -quantity
                    WHEN 'loss'                     THEN -quantity
                END
            ), 0) AS "stock!"
            FROM stock_movements
            WHERE product_id = $1
            "#,
            product_id
        )
        .fetch_one(&mut *tx)
        .await?;

        if available < *required {
            return Err(CreditNoteReversalError::InsufficientStock {
                product_name: product_name.clone(),
                available,
                required: *required,
            });
        }
    }

    let outcome = ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: cn_entry_id,
            idempotency_scope: idempotency_key.map(|_| cn_entry_id),
            idempotency_key,
            idempotency_hash: idempotency_hash.as_deref(),
            note: Some(reason),
            created_by: actor_id,
        },
    )
    .await
    .map_err(|err| match err {
        ReversalError::TargetNotFound(_) => CreditNoteReversalError::NotFound,
        ReversalError::TargetIsReversal(_) => {
            CreditNoteReversalError::Internal(RepoError::Database(sqlx::Error::Protocol(
                "credit note journal entry cannot itself be a reversal".into(),
            )))
        }
        ReversalError::AlreadyReversed(_) => CreditNoteReversalError::AlreadyReversed,
        ReversalError::IdempotencyConflict => CreditNoteReversalError::IdempotencyConflict,
        ReversalError::Database(sql) => map_lock_error(sql),
    })?;

    if !outcome.replayed {
        let source = StockMovementSource::CreditNote(credit_note_id);
        for mv in &return_movements {
            sqlx::query!(
                r#"
                INSERT INTO stock_movements
                    (id, product_id, reason, quantity, note, created_by,
                     sale_id, purchase_id, credit_note_id, purchase_return_id)
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
                "#,
                Uuid::now_v7(),
                mv.product_id,
                MovementReason::CreditNoteReversal as MovementReason,
                mv.quantity,
                Some(reason),
                actor_id,
                source.sale_id(),
                source.purchase_id(),
                source.credit_note_id(),
                source.purchase_return_id(),
            )
            .execute(&mut *tx)
            .await?;
        }
    }

    let detail = repository::load_note_by_id_in(&mut tx, credit_note_id)
        .await?
        .ok_or(CreditNoteReversalError::NotFound)?;
    tx.commit().await?;
    Ok(detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use uuid::uuid;

    #[test]
    fn aggregate_required_stock_sums_duplicate_products_in_ascending_id_order() {
        let prod_b = uuid!("01900000-0000-7000-8000-000000000002");
        let prod_a = uuid!("01900000-0000-7000-8000-000000000001");
        let movements = vec![
            ReturnStockMovement {
                product_id: prod_b,
                product_name: "Beta".into(),
                quantity: dec!(2.500),
            },
            ReturnStockMovement {
                product_id: prod_a,
                product_name: "Alpha".into(),
                quantity: dec!(1.000),
            },
            ReturnStockMovement {
                product_id: prod_b,
                product_name: "Beta".into(),
                quantity: dec!(1.500),
            },
        ];

        let aggregated = aggregate_required_stock(&movements);
        let keys: Vec<Uuid> = aggregated.keys().copied().collect();
        assert_eq!(keys, vec![prod_a, prod_b]);
        assert_eq!(aggregated[&prod_a], ("Alpha".to_string(), dec!(1.000)));
        assert_eq!(aggregated[&prod_b], ("Beta".to_string(), dec!(4.000)));
    }
}
