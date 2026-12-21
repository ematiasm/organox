//! Transactional contra-entry reversal for purchase returns.
//!
//! # Lock order
//!
//! Strictly follows the global lock hierarchy
//! (`document -> products (product_id ASC) -> party ledger account -> journal entry`):
//!
//! 1. `SET LOCAL lock_timeout = '5s'`
//! 2. Parent `purchases` row `FOR NO KEY UPDATE`
//! 3. Affected `products` rows `FOR NO KEY UPDATE` in deterministic
//!    `product_id ASC` order (subsumes `FOR SHARE` from the
//!    `product_quantities_are_valid()` trigger and `FOR KEY SHARE` FK RI checks
//!    without lock upgrades, while matching `purchase_returns::create`'s
//!    `purchases -> products (product_id ASC) -> supplier advisory lock`
//!    hierarchy with zero AB-BA deadlock cycle)
//! 4. Supplier AP `ledger_account_id` advisory lock via
//!    [`crate::ledger::lock_account`]
//! 5. Target `journal_entries` row `FOR UPDATE` inside
//!    [`crate::ledger::post_reversal`]
//!
//! Reversing a purchase return restores inventory via
//! `MovementReason::PurchaseReturnReversal` (`+1`), so stock never decreases
//! and there is no stock-shortfall rejection.

use rust_decimal::Decimal;
use sqlx::PgPool;
use std::collections::BTreeSet;
use uuid::Uuid;

use super::model::PurchaseReturnDetail;
use super::repository::{self, RepoError};
use crate::catalog::model::{MovementReason, StockMovementSource};
use crate::ledger::{self, JournalEntryType, NewReversal, ReversalError};

#[derive(Debug, thiserror::Error)]
pub enum PurchaseReturnReversalError {
    #[error("purchase return not found")]
    NotFound,

    #[error("zero-total purchase returns have no ledger entry to reverse")]
    ZeroTotalNoLedgerEntry,

    #[error("the purchase, product, or supplier account is busy, retry")]
    Busy,

    #[error("this purchase return has already been reversed")]
    AlreadyReversed,

    #[error("this idempotency key was already used with a different reversal payload")]
    IdempotencyConflict,

    #[error(
        "cannot reverse purchase return because its credit has an active credit refund; reverse the credit refund first"
    )]
    DownstreamCreditRefundActive,

    #[error(transparent)]
    Internal(#[from] RepoError),
}

impl From<sqlx::Error> for PurchaseReturnReversalError {
    fn from(err: sqlx::Error) -> Self {
        Self::Internal(RepoError::Database(err))
    }
}

fn map_lock_error(err: sqlx::Error) -> PurchaseReturnReversalError {
    if let sqlx::Error::Database(ref db_err) = err
        && db_err.code().as_deref() == Some("55P03")
    {
        return PurchaseReturnReversalError::Busy;
    }
    PurchaseReturnReversalError::Internal(RepoError::Database(err))
}

struct ReturnStockMovement {
    product_id: Uuid,
    quantity: Decimal,
    unit_cost: Option<Decimal>,
}

/// Deduplicate affected `product_id`s in deterministic `product_id ASC` order
/// so row locks are acquired in the global hierarchy order without duplicates.
fn unique_sorted_product_ids(movements: &[ReturnStockMovement]) -> Vec<Uuid> {
    movements
        .iter()
        .map(|mv| mv.product_id)
        .collect::<BTreeSet<Uuid>>()
        .into_iter()
        .collect()
}

/// Reverse one purchase return atomically via a mirrored contra journal entry
/// and `purchase_return_reversal` stock movements, returning its updated
/// [`PurchaseReturnDetail`] projection.
pub async fn reverse_purchase_return(
    pool: &PgPool,
    purchase_return_id: Uuid,
    reason: &str,
    idempotency_key: Option<&str>,
    actor_id: Uuid,
) -> Result<PurchaseReturnDetail, PurchaseReturnReversalError> {
    let mut tx = pool.begin().await?;

    let target = sqlx::query!(
        r#"
        SELECT pr.purchase_id,
               s.ledger_account_id AS "supplier_account_id?",
               pr_je.id AS "journal_entry_id?"
        FROM purchase_returns pr
        JOIN purchases p ON p.id = pr.purchase_id
        LEFT JOIN suppliers s ON s.id = p.supplier_id
        LEFT JOIN journal_entries pr_je
          ON pr_je.purchase_return_id = pr.id
         AND pr_je.entry_type = 'purchase_return'
        WHERE pr.id = $1
        "#,
        purchase_return_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(PurchaseReturnReversalError::NotFound)?;

    let Some(pr_entry_id) = target.journal_entry_id else {
        return Err(PurchaseReturnReversalError::ZeroTotalNoLedgerEntry);
    };

    let Some(supplier_account_id) = target.supplier_account_id else {
        return Err(PurchaseReturnReversalError::Internal(RepoError::Database(
            sqlx::Error::Protocol(format!(
                "purchase return {purchase_return_id} supplier is missing a ledger account"
            )),
        )));
    };

    sqlx::query!("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await?;

    // Lock 1: parent purchase row FOR NO KEY UPDATE (matches
    // purchase_returns::create and stays compatible with PostgreSQL
    // FOR KEY SHARE FK checks).
    sqlx::query_scalar!(
        "SELECT id FROM purchases WHERE id = $1 FOR NO KEY UPDATE",
        target.purchase_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_lock_error)?
    .ok_or(PurchaseReturnReversalError::NotFound)?;

    let return_movements: Vec<ReturnStockMovement> = sqlx::query!(
        r#"
        SELECT sm.product_id,
               sm.quantity,
               sm.unit_cost
        FROM stock_movements sm
        WHERE sm.purchase_return_id = $1
          AND sm.reason = 'purchase_return'
        ORDER BY sm.id ASC
        "#,
        purchase_return_id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| ReturnStockMovement {
        product_id: row.product_id,
        quantity: row.quantity,
        unit_cost: row.unit_cost,
    })
    .collect();

    // Lock 2: affected products FOR NO KEY UPDATE in deterministic
    // product_id ASC order before acquiring the supplier advisory lock.
    for product_id in unique_sorted_product_ids(&return_movements) {
        sqlx::query_scalar!(
            "SELECT id FROM products WHERE id = $1 FOR NO KEY UPDATE",
            product_id
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_lock_error)?;
    }

    // Lock 3: supplier AP ledger account advisory lock.
    let _account_lock = ledger::lock_account(&mut tx, supplier_account_id)
        .await
        .map_err(map_lock_error)?;

    let idempotency_hash =
        idempotency_key.map(|_| ledger::reversal_idempotency_hash(pr_entry_id, reason));

    // Check scoped idempotency BEFORE already_reversed and the downstream
    // credit refund guard so an identical retry always returns 200 OK.
    if let Some(key) = idempotency_key
        && let Some(existing) =
            ledger::find_idempotent_entry(&mut tx, pr_entry_id, JournalEntryType::Reversal, key)
                .await?
    {
        if existing.idempotency_hash.as_deref() != idempotency_hash.as_deref() {
            return Err(PurchaseReturnReversalError::IdempotencyConflict);
        }
        let detail = repository::load_return_by_id_in(&mut tx, purchase_return_id)
            .await?
            .ok_or(PurchaseReturnReversalError::NotFound)?;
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
        pr_entry_id
    )
    .fetch_one(&mut *tx)
    .await?;

    if already_reversed {
        return Err(PurchaseReturnReversalError::AlreadyReversed);
    }

    let has_credit_refund = ledger::has_active_downstream_credit_refund(&mut *tx, pr_entry_id)
        .await
        .map_err(|err| {
            PurchaseReturnReversalError::Internal(RepoError::Database(sqlx::Error::Protocol(
                err.to_string(),
            )))
        })?;
    if has_credit_refund {
        return Err(PurchaseReturnReversalError::DownstreamCreditRefundActive);
    }

    let outcome = ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: pr_entry_id,
            idempotency_scope: idempotency_key.map(|_| pr_entry_id),
            idempotency_key,
            idempotency_hash: idempotency_hash.as_deref(),
            note: Some(reason),
            created_by: actor_id,
        },
    )
    .await
    .map_err(|err| match err {
        ReversalError::TargetNotFound(_) => PurchaseReturnReversalError::NotFound,
        ReversalError::TargetIsReversal(_) => {
            PurchaseReturnReversalError::Internal(RepoError::Database(sqlx::Error::Protocol(
                "purchase return journal entry cannot itself be a reversal".into(),
            )))
        }
        ReversalError::AlreadyReversed(_) => PurchaseReturnReversalError::AlreadyReversed,
        ReversalError::IdempotencyConflict => PurchaseReturnReversalError::IdempotencyConflict,
        ReversalError::Database(sql) => map_lock_error(sql),
    })?;

    if !outcome.replayed {
        let source = StockMovementSource::PurchaseReturn(purchase_return_id);
        for mv in &return_movements {
            sqlx::query!(
                r#"
                INSERT INTO stock_movements
                    (id, product_id, reason, quantity, unit_cost, note, created_by,
                     sale_id, purchase_id, credit_note_id, purchase_return_id)
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
                "#,
                Uuid::now_v7(),
                mv.product_id,
                MovementReason::PurchaseReturnReversal as MovementReason,
                mv.quantity,
                mv.unit_cost,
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

    let detail = repository::load_return_by_id_in(&mut tx, purchase_return_id)
        .await?
        .ok_or(PurchaseReturnReversalError::NotFound)?;
    tx.commit().await?;
    Ok(detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use uuid::uuid;

    #[test]
    fn unique_sorted_product_ids_deduplicates_in_ascending_order() {
        let prod_b = uuid!("01900000-0000-7000-8000-000000000002");
        let prod_a = uuid!("01900000-0000-7000-8000-000000000001");
        let movements = vec![
            ReturnStockMovement {
                product_id: prod_b,
                quantity: dec!(2.500),
                unit_cost: Some(dec!(10.00)),
            },
            ReturnStockMovement {
                product_id: prod_a,
                quantity: dec!(1.000),
                unit_cost: Some(dec!(5.00)),
            },
            ReturnStockMovement {
                product_id: prod_b,
                quantity: dec!(1.500),
                unit_cost: Some(dec!(10.00)),
            },
        ];

        assert_eq!(unique_sorted_product_ids(&movements), vec![prod_a, prod_b]);
    }
}
