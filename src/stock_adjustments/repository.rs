//! Stock-adjustment SQL.
//!
//! `create` and `reverse` each own one transaction: the document, its items,
//! and its stock movements commit together or not at all. Product rows are
//! always locked in deterministic `product_id ASC` order after the document
//! lock so concurrent adjustments and reversals cannot AB-BA deadlock.

use std::collections::{BTreeMap, BTreeSet};

use rust_decimal::Decimal;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::model::{
    CreatedStockAdjustment, StockAdjustmentDetail, StockAdjustmentDirection, StockAdjustmentItem,
    StockAdjustmentListFilter, StockAdjustmentReason, StockAdjustmentStatus,
    StockAdjustmentSummary, movement_reason_for, reversal_movement_reason_for,
};
use super::validation::ValidatedItem;
use crate::catalog::model::{ProductKind, StockMovementSource};
use crate::catalog::repository::{NewMovement, insert_movement};
use crate::db::violated_constraint;

const IDEMPOTENCY_KEY_UNIQUE: &str = "stock_adjustments_idempotency_key_idx";

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("product not found")]
    ProductNotFound,

    #[error("the product {product_name} does not track stock")]
    ProductDoesNotTrackStock { product_name: String },

    #[error("the product {product_name} is deactivated")]
    ProductInactive { product_name: String },

    #[error("the quantity must be a whole number: this product is measured in {unit}")]
    QuantityNotWhole { unit: String },

    #[error("insufficient stock for {product_name}: available {available}, requested {required}")]
    InsufficientStock {
        product_name: String,
        available: Decimal,
        required: Decimal,
    },

    #[error("this idempotency key was already used with a different request")]
    IdempotencyConflict,

    #[error("the stock adjustment from a concurrent create is no longer available")]
    ConcurrentReplayMissing,

    #[error("stock adjustment not found")]
    NotFound,

    #[error("this stock adjustment has already been reversed")]
    AlreadyReversed,

    #[error("the stock adjustment or product is busy, retry")]
    Busy,

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

fn map_lock_error(err: sqlx::Error) -> RepoError {
    if let sqlx::Error::Database(ref db_err) = err
        && db_err.code().as_deref() == Some("55P03")
    {
        return RepoError::Busy;
    }
    RepoError::Database(err)
}

fn map_catalog_error(err: crate::catalog::repository::RepoError) -> RepoError {
    match err {
        crate::catalog::repository::RepoError::Database(sql) => RepoError::Database(sql),
        other => RepoError::Database(sqlx::Error::Protocol(other.to_string())),
    }
}

pub struct NewStockAdjustment<'a> {
    pub reason: StockAdjustmentReason,
    pub note: &'a str,
    pub items: &'a [ValidatedItem],
    pub created_by: Uuid,
    pub idempotency_key: Option<&'a str>,
    pub idempotency_hash: Option<&'a str>,
}

struct LockedProduct {
    name: String,
    kind: ProductKind,
    cost: Option<Decimal>,
    is_active: bool,
    unit_code: String,
    allows_fractional: bool,
}

/// Create a stock adjustment atomically: validate locked products, check
/// derived stock for out items, snapshot `products.cost`, and append the
/// document, its items, and the corresponding stock movements.
pub async fn create(
    pool: &PgPool,
    new: NewStockAdjustment<'_>,
) -> Result<CreatedStockAdjustment, RepoError> {
    let mut tx = pool.begin().await?;
    sqlx::query!("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await?;

    // Replay check before locking products: the stored document answers a
    // retry without touching stock.
    if let Some(replayed) =
        check_create_idempotency(&mut tx, new.idempotency_key, new.idempotency_hash).await?
    {
        tx.rollback().await?;
        return Ok(replayed);
    }

    let product_ids: Vec<Uuid> = new
        .items
        .iter()
        .map(|item| item.product_id)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let locked_rows = sqlx::query!(
        r#"
        SELECT p.id,
               p.name,
               p.kind AS "kind: ProductKind",
               p.cost,
               p.is_active,
               u.code AS "unit_code!",
               u.allows_fractional AS "allows_fractional!"
        FROM products p
        JOIN product_units u ON u.id = p.unit_id
        WHERE p.id = ANY($1::uuid[])
        ORDER BY p.id ASC
        FOR UPDATE OF p
        "#,
        &product_ids
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(map_lock_error)?;

    if locked_rows.len() != product_ids.len() {
        tx.rollback().await?;
        return Err(RepoError::ProductNotFound);
    }

    let mut products: BTreeMap<Uuid, LockedProduct> = BTreeMap::new();
    for row in locked_rows {
        products.insert(
            row.id,
            LockedProduct {
                name: row.name,
                kind: row.kind,
                cost: row.cost,
                is_active: row.is_active,
                unit_code: row.unit_code,
                allows_fractional: row.allows_fractional,
            },
        );
    }

    // Re-check idempotency after acquiring product locks: if a concurrent
    // request with the same key just committed while we waited on FOR UPDATE,
    // replay or report conflict before stock/active checks can fail spuriously.
    if let Some(replayed) =
        check_create_idempotency(&mut tx, new.idempotency_key, new.idempotency_hash).await?
    {
        tx.rollback().await?;
        return Ok(replayed);
    }

    // Validate every item against the locked product rows and derived stock
    // before writing the header, so a rejected item leaves nothing behind.
    for item in new.items {
        let product = products
            .get(&item.product_id)
            .ok_or(RepoError::ProductNotFound)?;
        if !product.kind.tracks_stock() {
            return Err(RepoError::ProductDoesNotTrackStock {
                product_name: product.name.clone(),
            });
        }
        if !product.is_active {
            return Err(RepoError::ProductInactive {
                product_name: product.name.clone(),
            });
        }
        if !product.allows_fractional && item.quantity.round_dp(0) != item.quantity {
            return Err(RepoError::QuantityNotWhole {
                unit: product.unit_code.clone(),
            });
        }
        if item.direction == StockAdjustmentDirection::Out {
            let available: Decimal = sqlx::query_scalar!(
                r#"
                SELECT COALESCE(SUM(signed_quantity), 0) AS "stock!"
                FROM stock_movements
                WHERE product_id = $1
                "#,
                item.product_id
            )
            .fetch_one(&mut *tx)
            .await?;
            if available < item.quantity {
                return Err(RepoError::InsufficientStock {
                    product_name: product.name.clone(),
                    available,
                    required: item.quantity,
                });
            }
        }
    }

    let adjustment_id = Uuid::now_v7();
    let insert = sqlx::query!(
        r#"
        INSERT INTO stock_adjustments
            (id, reason, note, idempotency_key, idempotency_hash, created_by)
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING doc_number
        "#,
        adjustment_id,
        new.reason as StockAdjustmentReason,
        new.note,
        new.idempotency_key,
        new.idempotency_hash,
        new.created_by,
    )
    .fetch_one(&mut *tx)
    .await;

    if let Err(err) = insert {
        if violated_constraint(&err) == Some(IDEMPOTENCY_KEY_UNIQUE)
            && let Some(key) = new.idempotency_key
        {
            tx.rollback().await?;
            return replay_existing(pool, key, new.idempotency_hash.unwrap_or_default()).await;
        }
        return Err(err.into());
    }

    insert_items_and_movements(&mut tx, adjustment_id, &new, &products).await?;

    let detail = load_detail_in(&mut tx, adjustment_id)
        .await?
        .ok_or(RepoError::ConcurrentReplayMissing)?;
    tx.commit().await?;

    Ok(CreatedStockAdjustment {
        detail,
        replayed: false,
    })
}

async fn check_create_idempotency(
    conn: &mut PgConnection,
    idempotency_key: Option<&str>,
    idempotency_hash: Option<&str>,
) -> Result<Option<CreatedStockAdjustment>, RepoError> {
    let Some(key) = idempotency_key else {
        return Ok(None);
    };
    let existing = sqlx::query!(
        r#"
        SELECT id, idempotency_hash
        FROM stock_adjustments
        WHERE idempotency_key = $1
        "#,
        key
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = existing else {
        return Ok(None);
    };
    if row.idempotency_hash.as_deref() != idempotency_hash {
        return Err(RepoError::IdempotencyConflict);
    }
    let detail = load_detail_in(conn, row.id)
        .await?
        .ok_or(RepoError::ConcurrentReplayMissing)?;
    Ok(Some(CreatedStockAdjustment {
        detail,
        replayed: true,
    }))
}

async fn insert_items_and_movements(
    conn: &mut PgConnection,
    adjustment_id: Uuid,
    new: &NewStockAdjustment<'_>,
    products: &BTreeMap<Uuid, LockedProduct>,
) -> Result<(), RepoError> {
    let source = StockMovementSource::StockAdjustment(adjustment_id);
    for item in new.items {
        let product = products
            .get(&item.product_id)
            .ok_or(RepoError::ProductNotFound)?;
        let movement_reason = movement_reason_for(new.reason, item.direction).ok_or_else(|| {
            RepoError::Database(sqlx::Error::Protocol(format!(
                "invalid stock adjustment reason/direction pair: {} {}",
                new.reason, item.direction
            )))
        })?;
        let movement_note = item.note.as_deref().or(Some(new.note));

        sqlx::query!(
            r#"
            INSERT INTO stock_adjustment_items
                (id, adjustment_id, product_id, direction, quantity, unit_cost, note)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            "#,
            Uuid::now_v7(),
            adjustment_id,
            item.product_id,
            item.direction as StockAdjustmentDirection,
            item.quantity,
            product.cost,
            item.note.as_deref(),
        )
        .execute(&mut *conn)
        .await?;

        insert_movement(
            &mut *conn,
            NewMovement {
                product_id: item.product_id,
                reason: movement_reason,
                quantity: item.quantity,
                unit_cost: product.cost,
                note: movement_note,
                created_by: Some(new.created_by),
                source,
            },
        )
        .await
        .map_err(map_catalog_error)?;
    }
    Ok(())
}

async fn replay_existing(
    pool: &PgPool,
    key: &str,
    expected_hash: &str,
) -> Result<CreatedStockAdjustment, RepoError> {
    let mut conn = pool.acquire().await?;
    let row = sqlx::query!(
        r#"
        SELECT id, idempotency_hash
        FROM stock_adjustments
        WHERE idempotency_key = $1
        "#,
        key
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::ConcurrentReplayMissing)?;
    if row.idempotency_hash.as_deref() != Some(expected_hash) {
        return Err(RepoError::IdempotencyConflict);
    }
    let detail = load_detail_in(&mut conn, row.id)
        .await?
        .ok_or(RepoError::ConcurrentReplayMissing)?;
    Ok(CreatedStockAdjustment {
        detail,
        replayed: true,
    })
}

async fn load_detail_in(
    conn: &mut PgConnection,
    adjustment_id: Uuid,
) -> Result<Option<StockAdjustmentDetail>, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT a.id,
               a.doc_number,
               a.reason AS "reason: StockAdjustmentReason",
               a.note,
               a.created_by,
               cu.id AS "operator_id?",
               cu.display_name AS "operator_display_name?",
               a.created_at,
               a.reversed_at,
               a.reversed_by,
               ru.id AS "reversed_by_operator_id?",
               ru.display_name AS "reversed_by_operator_display_name?",
               a.reversal_reason,
               COALESCE((
                   SELECT COUNT(*)
                   FROM stock_adjustment_items i
                   WHERE i.adjustment_id = a.id
               ), 0)::bigint AS "item_count!",
               COALESCE((
                   SELECT SUM(ROUND(i.quantity * COALESCE(i.unit_cost, 0), 2))
                   FROM stock_adjustment_items i
                   WHERE i.adjustment_id = a.id
               ), 0)::numeric(14, 2) AS "total_cost!"
        FROM stock_adjustments a
        LEFT JOIN users cu ON cu.id = a.created_by
        LEFT JOIN users ru ON ru.id = a.reversed_by
        WHERE a.id = $1
        "#,
        adjustment_id
    )
    .fetch_optional(&mut *conn)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let summary = StockAdjustmentSummary {
        id: row.id,
        doc_number: row.doc_number,
        reason: row.reason,
        note: row.note,
        is_reversed: row.reversed_at.is_some(),
        item_count: row.item_count,
        total_cost: row.total_cost,
        created_by: row.created_by,
        operator: crate::auth::ActorRef::from_optional(row.operator_id, row.operator_display_name),
        created_at: row.created_at,
        reversed_at: row.reversed_at,
        reversed_by: row.reversed_by,
        reversed_by_operator: crate::auth::ActorRef::from_optional(
            row.reversed_by_operator_id,
            row.reversed_by_operator_display_name,
        ),
        reversal_reason: row.reversal_reason,
    };

    let item_rows = sqlx::query!(
        r#"
        SELECT i.id,
               i.product_id,
               p.name AS "product_name!",
               p.sku,
               u.code AS "unit_code!",
               i.direction AS "direction: StockAdjustmentDirection",
               i.quantity,
               i.unit_cost,
               i.note
        FROM stock_adjustment_items i
        JOIN products p ON p.id = i.product_id
        JOIN product_units u ON u.id = p.unit_id
        WHERE i.adjustment_id = $1
        ORDER BY i.product_id ASC
        "#,
        adjustment_id
    )
    .fetch_all(&mut *conn)
    .await?;

    let items = item_rows
        .into_iter()
        .map(|item| StockAdjustmentItem {
            id: item.id,
            product_id: item.product_id,
            product_name: item.product_name,
            sku: item.sku,
            unit_code: item.unit_code,
            direction: item.direction,
            quantity: item.quantity,
            unit_cost: item.unit_cost,
            note: item.note,
        })
        .collect();

    Ok(Some(StockAdjustmentDetail { summary, items }))
}

pub async fn find_detail(
    pool: &PgPool,
    adjustment_id: Uuid,
) -> Result<Option<StockAdjustmentDetail>, RepoError> {
    let mut conn = pool.acquire().await?;
    load_detail_in(&mut conn, adjustment_id).await
}

/// Paginated list of adjustments, newest first, with server-side filters.
pub async fn list(
    pool: &PgPool,
    filter: &StockAdjustmentListFilter,
) -> Result<(Vec<StockAdjustmentSummary>, i64), RepoError> {
    let patterns = filter
        .q
        .as_deref()
        .and_then(crate::search::normalize)
        .map(|term| crate::search::patterns(&term));
    let status = filter.status.map(StockAdjustmentStatus::as_str);

    let rows = sqlx::query!(
        r#"
        SELECT a.id,
               a.doc_number,
               a.reason AS "reason: StockAdjustmentReason",
               a.note,
               a.created_by,
               cu.id AS "operator_id?",
               cu.display_name AS "operator_display_name?",
               a.created_at,
               a.reversed_at,
               a.reversed_by,
               ru.id AS "reversed_by_operator_id?",
               ru.display_name AS "reversed_by_operator_display_name?",
               a.reversal_reason,
               COALESCE((
                   SELECT COUNT(*)
                   FROM stock_adjustment_items i
                   WHERE i.adjustment_id = a.id
               ), 0)::bigint AS "item_count!",
               COALESCE((
                   SELECT SUM(ROUND(i.quantity * COALESCE(i.unit_cost, 0), 2))
                   FROM stock_adjustment_items i
                   WHERE i.adjustment_id = a.id
               ), 0)::numeric(14, 2) AS "total_cost!",
               COUNT(*) OVER () AS "row_total!"
        FROM stock_adjustments a
        LEFT JOIN users cu ON cu.id = a.created_by
        LEFT JOIN users ru ON ru.id = a.reversed_by
        WHERE ($1::stock_adjustment_reason IS NULL OR a.reason = $1::stock_adjustment_reason)
          AND ($2::text IS NULL
               OR ($2 = 'active' AND a.reversed_at IS NULL)
               OR ($2 = 'reversed' AND a.reversed_at IS NOT NULL))
          AND ($3::uuid IS NULL OR EXISTS (
              SELECT 1
              FROM stock_adjustment_items i
              WHERE i.adjustment_id = a.id AND i.product_id = $3::uuid
          ))
          AND ($4::timestamptz IS NULL OR a.created_at >= $4::timestamptz)
          AND ($5::timestamptz IS NULL OR a.created_at <= $5::timestamptz)
          AND public.search_matches(
              $6::text[],
              concat_ws(
                  ' ',
                  a.note,
                  a.doc_number::text,
                  'ADJ-' || a.doc_number::text,
                  'AJ-' || a.doc_number::text,
                  (
                      SELECT string_agg(concat_ws(' ', p.name, p.sku), ' ')
                      FROM stock_adjustment_items i
                      JOIN products p ON p.id = i.product_id
                      WHERE i.adjustment_id = a.id
                  )
              )
          )
        ORDER BY a.created_at DESC, a.id DESC
        LIMIT $7 OFFSET $8
        "#,
        filter.reason as Option<StockAdjustmentReason>,
        status,
        filter.product_id,
        filter.from,
        filter.to,
        patterns.as_deref(),
        filter.limit,
        filter.offset,
    )
    .fetch_all(pool)
    .await?;

    let total = rows.first().map(|row| row.row_total).unwrap_or(-1);
    let items = rows
        .into_iter()
        .map(|row| StockAdjustmentSummary {
            id: row.id,
            doc_number: row.doc_number,
            reason: row.reason,
            note: row.note,
            is_reversed: row.reversed_at.is_some(),
            item_count: row.item_count,
            total_cost: row.total_cost,
            created_by: row.created_by,
            operator: crate::auth::ActorRef::from_optional(
                row.operator_id,
                row.operator_display_name,
            ),
            created_at: row.created_at,
            reversed_at: row.reversed_at,
            reversed_by: row.reversed_by,
            reversed_by_operator: crate::auth::ActorRef::from_optional(
                row.reversed_by_operator_id,
                row.reversed_by_operator_display_name,
            ),
            reversal_reason: row.reversal_reason,
        })
        .collect();

    let total = if total >= 0 {
        total
    } else {
        count_filtered(pool, filter, status, patterns.as_deref()).await?
    };

    Ok((items, total))
}

async fn count_filtered(
    pool: &PgPool,
    filter: &StockAdjustmentListFilter,
    status: Option<&str>,
    patterns: Option<&[String]>,
) -> Result<i64, RepoError> {
    let total = sqlx::query_scalar!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM stock_adjustments a
        WHERE ($1::stock_adjustment_reason IS NULL OR a.reason = $1::stock_adjustment_reason)
          AND ($2::text IS NULL
               OR ($2 = 'active' AND a.reversed_at IS NULL)
               OR ($2 = 'reversed' AND a.reversed_at IS NOT NULL))
          AND ($3::uuid IS NULL OR EXISTS (
              SELECT 1
              FROM stock_adjustment_items i
              WHERE i.adjustment_id = a.id AND i.product_id = $3::uuid
          ))
          AND ($4::timestamptz IS NULL OR a.created_at >= $4::timestamptz)
          AND ($5::timestamptz IS NULL OR a.created_at <= $5::timestamptz)
          AND public.search_matches(
              $6::text[],
              concat_ws(
                  ' ',
                  a.note,
                  a.doc_number::text,
                  'ADJ-' || a.doc_number::text,
                  'AJ-' || a.doc_number::text,
                  (
                      SELECT string_agg(concat_ws(' ', p.name, p.sku), ' ')
                      FROM stock_adjustment_items i
                      JOIN products p ON p.id = i.product_id
                      WHERE i.adjustment_id = a.id
                  )
              )
          )
        "#,
        filter.reason as Option<StockAdjustmentReason>,
        status,
        filter.product_id,
        filter.from,
        filter.to,
        patterns,
    )
    .fetch_one(pool)
    .await?;
    Ok(total)
}

/// Reverse an adjustment: lock the header and all affected products in
/// ascending order, verify stock for inbound lines, mark the header reversed,
/// and append mirrored stock movements using the frozen item costs.
pub async fn reverse(
    pool: &PgPool,
    adjustment_id: Uuid,
    reason: &str,
    idempotency_key: Option<&str>,
    actor_id: Uuid,
) -> Result<StockAdjustmentDetail, RepoError> {
    let mut tx = pool.begin().await?;
    sqlx::query!("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await?;

    let header = sqlx::query!(
        r#"
        SELECT id,
               reason AS "reason: StockAdjustmentReason",
               reversed_at,
               reversal_idempotency_key,
               reversal_idempotency_hash
        FROM stock_adjustments
        WHERE id = $1
        FOR UPDATE
        "#,
        adjustment_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_lock_error)?
    .ok_or(RepoError::NotFound)?;

    let idempotency_hash =
        idempotency_key.map(|_| crate::ledger::reversal_idempotency_hash(adjustment_id, reason));

    if header.reversed_at.is_some() {
        if let (Some(key), Some(stored_key)) =
            (idempotency_key, header.reversal_idempotency_key.as_deref())
            && key == stored_key
        {
            if header.reversal_idempotency_hash.as_deref() != idempotency_hash.as_deref() {
                tx.rollback().await?;
                return Err(RepoError::IdempotencyConflict);
            }
            let detail = load_detail_in(&mut tx, adjustment_id)
                .await?
                .ok_or(RepoError::NotFound)?;
            tx.rollback().await?;
            return Ok(detail);
        }
        tx.rollback().await?;
        return Err(RepoError::AlreadyReversed);
    }

    let items = sqlx::query!(
        r#"
        SELECT i.id,
               i.product_id,
               p.name AS "product_name!",
               i.direction AS "direction: StockAdjustmentDirection",
               i.quantity,
               i.unit_cost
        FROM stock_adjustment_items i
        JOIN products p ON p.id = i.product_id
        WHERE i.adjustment_id = $1
        ORDER BY i.product_id ASC
        "#,
        adjustment_id
    )
    .fetch_all(&mut *tx)
    .await?;

    for item in &items {
        sqlx::query_scalar!(
            "SELECT id FROM products WHERE id = $1 FOR UPDATE",
            item.product_id
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_lock_error)?;
    }

    for item in &items {
        if item.direction == StockAdjustmentDirection::In {
            let available: Decimal = sqlx::query_scalar!(
                r#"
                SELECT COALESCE(SUM(signed_quantity), 0) AS "stock!"
                FROM stock_movements
                WHERE product_id = $1
                "#,
                item.product_id
            )
            .fetch_one(&mut *tx)
            .await?;
            if available < item.quantity {
                tx.rollback().await?;
                return Err(RepoError::InsufficientStock {
                    product_name: item.product_name.clone(),
                    available,
                    required: item.quantity,
                });
            }
        }
    }

    sqlx::query!(
        r#"
        UPDATE stock_adjustments
        SET reversed_at = now(),
            reversed_by = $2,
            reversal_reason = $3,
            reversal_idempotency_key = $4,
            reversal_idempotency_hash = $5
        WHERE id = $1
        "#,
        adjustment_id,
        actor_id,
        reason,
        idempotency_key,
        idempotency_hash.as_deref(),
    )
    .execute(&mut *tx)
    .await?;

    let source = StockMovementSource::StockAdjustment(adjustment_id);
    for item in &items {
        let movement_reason = reversal_movement_reason_for(header.reason, item.direction)
            .ok_or_else(|| {
                RepoError::Database(sqlx::Error::Protocol(format!(
                    "invalid stock adjustment reason/direction pair: {} {}",
                    header.reason, item.direction
                )))
            })?;
        insert_movement(
            &mut *tx,
            NewMovement {
                product_id: item.product_id,
                reason: movement_reason,
                quantity: item.quantity,
                unit_cost: item.unit_cost,
                note: Some(reason),
                created_by: Some(actor_id),
                source,
            },
        )
        .await
        .map_err(map_catalog_error)?;
    }

    let detail = load_detail_in(&mut tx, adjustment_id)
        .await?
        .ok_or(RepoError::NotFound)?;
    tx.commit().await?;
    Ok(detail)
}
