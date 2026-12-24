//! Purchase-order (Pedido) persistence.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

use super::model::{
    ActiveSupplierCost, GenerationCandidate, PurchaseOrder, PurchaseOrderItem, PurchaseOrderStatus,
};
use crate::catalog::model::ProductKind;

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("purchase order not found")]
    NotFound,

    #[error("supplier not found")]
    SupplierNotFound,

    #[error("the supplier is deactivated and cannot be used for a purchase order")]
    SupplierInactive,

    #[error("product not found")]
    ProductNotFound,

    #[error("the product is deactivated and cannot be added to a purchase order")]
    ProductInactive,

    #[error("a service does not track stock and cannot be added to a purchase order")]
    ProductNotPurchasable,

    #[error("the quantity must be a whole number: this product is measured in {unit}")]
    QuantityNotWhole { unit: String },

    #[error("no positive estimated cost is available for {product}: send unit_cost")]
    MissingEstimatedCost { product: String },

    #[error("the purchase order total exceeds the allowed maximum")]
    TotalTooLarge,

    #[error("the purchase order is not a draft and cannot be modified")]
    NotEditable,

    #[error("only a draft purchase order can be confirmed")]
    NotDraftToConfirm,

    #[error("only a draft purchase order can be discarded")]
    NotDraftToDiscard,

    #[error("only a confirmed purchase order can be cancelled")]
    NotConfirmedToCancel,

    #[error("only a confirmed purchase order can be converted to a purchase")]
    NotConfirmedToConvert,

    #[error("at least one line is required to confirm a purchase order")]
    EmptyOrder,

    #[error("purchase order item not found")]
    ItemNotFound,

    #[error("duplicate product in the same purchase order")]
    DuplicateProduct,

    #[error("the purchase order has a linked purchase; discard the linked purchase draft first")]
    LinkedPurchaseExists,

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}

impl From<crate::catalog::repository::RepoError> for RepoError {
    fn from(err: crate::catalog::repository::RepoError) -> Self {
        match err {
            crate::catalog::repository::RepoError::Database(db) => RepoError::Database(db),
            other => RepoError::Database(sqlx::Error::Protocol(other.to_string())),
        }
    }
}

pub struct NewDraftLine {
    pub product_id: Uuid,
    pub supplier_id: Uuid,
    pub quantity: Decimal,
    pub unit_cost: Option<Decimal>,
}

pub async fn list_generation_candidates(
    pool: &PgPool,
) -> Result<Vec<GenerationCandidate>, RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.name,
            p.sku,
            p.cost,
            p.min_stock AS "min_stock!: Decimal",
            p.max_stock AS "max_stock!: Decimal",
            u.code AS "unit_code!",
            u.allows_fractional AS "unit_allows_fractional!"
        FROM products p
        JOIN product_units u ON u.id = p.unit_id
        WHERE p.is_active
          AND p.kind = 'product'
          AND p.min_stock IS NOT NULL
          AND p.max_stock IS NOT NULL
        ORDER BY p.name ASC, p.id ASC
        "#
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| GenerationCandidate {
            id: row.id,
            name: row.name,
            sku: row.sku,
            cost: row.cost,
            min_stock: row.min_stock,
            max_stock: row.max_stock,
            unit_code: row.unit_code,
            unit_allows_fractional: row.unit_allows_fractional,
        })
        .collect())
}

/// Sum of quantities on draft or confirmed purchase orders, keyed by product.
/// Converted/cancelled orders and purchase drafts are not counted.
pub async fn pending_quantities(pool: &PgPool) -> Result<HashMap<Uuid, Decimal>, RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            poi.product_id,
            COALESCE(SUM(poi.quantity), 0)::numeric(12, 3) AS "pending!: Decimal"
        FROM purchase_order_items poi
        JOIN purchase_orders po ON po.id = poi.purchase_order_id
        WHERE po.status IN ('draft', 'confirmed')
        GROUP BY poi.product_id
        "#
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| (row.product_id, row.pending))
        .collect())
}

pub async fn active_supplier_costs(
    pool: &PgPool,
    product_id: Uuid,
) -> Result<Vec<ActiveSupplierCost>, RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            psc.supplier_id,
            s.name AS supplier_name,
            psc.current_cost,
            psc.is_preferred
        FROM product_supplier_costs psc
        JOIN suppliers s ON s.id = psc.supplier_id
        WHERE psc.product_id = $1
          AND s.is_active
        ORDER BY psc.supplier_id ASC
        "#,
        product_id
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| ActiveSupplierCost {
            supplier_id: row.supplier_id,
            supplier_name: row.supplier_name,
            current_cost: row.current_cost,
            is_preferred: row.is_preferred,
        })
        .collect())
}

/// Suppliers of the latest completed purchases for a product. More than one
/// entry means an exact `completed_at` tie: the fallback must leave it
/// unassigned rather than guess.
pub async fn latest_completed_supplier_ids(
    pool: &PgPool,
    product_id: Uuid,
) -> Result<Vec<Uuid>, RepoError> {
    let rows = sqlx::query!(
        r#"
        WITH latest AS (
            SELECT MAX(pu.completed_at) AS completed_at
            FROM purchases pu
            JOIN purchase_items pi ON pi.purchase_id = pu.id
            WHERE pi.product_id = $1
              AND pu.status = 'completed'
        )
        SELECT DISTINCT pu.supplier_id AS "supplier_id!"
        FROM purchases pu
        JOIN purchase_items pi ON pi.purchase_id = pu.id
        JOIN latest l ON true
        WHERE pi.product_id = $1
          AND pu.status = 'completed'
          AND pu.completed_at = l.completed_at
          AND pu.supplier_id IS NOT NULL
        "#,
        product_id
    )
    .fetch_all(pool)
    .await?;

    Ok(rows.into_iter().map(|row| row.supplier_id).collect())
}

struct SupplierSnapshot {
    name: String,
    tax_id: Option<String>,
    is_active: bool,
}

struct ProductSnapshot {
    name: String,
    sku: Option<String>,
    cost: Option<Decimal>,
    kind: ProductKind,
    is_active: bool,
    unit_code: String,
    allows_fractional: bool,
}

struct PreparedLine {
    product_id: Uuid,
    supplier_id: Uuid,
    product_name: String,
    sku: Option<String>,
    unit_code: String,
    quantity: Decimal,
    unit_cost: Decimal,
}

/// Create one draft purchase order per supplier in a single transaction and
/// return the new order ids. No stock movement or ledger entry is written.
pub async fn create_drafts(
    pool: &PgPool,
    actor: Uuid,
    lines: &[NewDraftLine],
) -> Result<Vec<Uuid>, RepoError> {
    let mut tx = pool.begin().await?;

    let mut supplier_ids: Vec<Uuid> = lines.iter().map(|line| line.supplier_id).collect();
    supplier_ids.sort();
    supplier_ids.dedup();
    let supplier_rows = sqlx::query!(
        r#"
        SELECT id, name, tax_id, is_active
        FROM suppliers
        WHERE id = ANY($1)
        FOR SHARE
        "#,
        &supplier_ids
    )
    .fetch_all(&mut *tx)
    .await?;
    let suppliers: HashMap<Uuid, SupplierSnapshot> = supplier_rows
        .into_iter()
        .map(|row| {
            (
                row.id,
                SupplierSnapshot {
                    name: row.name,
                    tax_id: row.tax_id,
                    is_active: row.is_active,
                },
            )
        })
        .collect();
    for supplier_id in &supplier_ids {
        let supplier = suppliers
            .get(supplier_id)
            .ok_or(RepoError::SupplierNotFound)?;
        if !supplier.is_active {
            return Err(RepoError::SupplierInactive);
        }
    }

    let mut product_ids: Vec<Uuid> = lines.iter().map(|line| line.product_id).collect();
    product_ids.sort();
    product_ids.dedup();
    let product_rows = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.name,
            p.sku,
            p.cost,
            p.kind AS "kind: ProductKind",
            p.is_active,
            u.code AS "unit_code!",
            u.allows_fractional AS "unit_allows_fractional!"
        FROM products p
        JOIN product_units u ON u.id = p.unit_id
        WHERE p.id = ANY($1)
        FOR SHARE OF p
        "#,
        &product_ids
    )
    .fetch_all(&mut *tx)
    .await?;
    let products: HashMap<Uuid, ProductSnapshot> = product_rows
        .into_iter()
        .map(|row| {
            (
                row.id,
                ProductSnapshot {
                    name: row.name,
                    sku: row.sku,
                    cost: row.cost,
                    kind: row.kind,
                    is_active: row.is_active,
                    unit_code: row.unit_code,
                    allows_fractional: row.unit_allows_fractional,
                },
            )
        })
        .collect();

    let mut prepared: Vec<PreparedLine> = Vec::with_capacity(lines.len());
    for line in lines {
        let product = products
            .get(&line.product_id)
            .ok_or(RepoError::ProductNotFound)?;
        if !product.is_active {
            return Err(RepoError::ProductInactive);
        }
        if !product.kind.tracks_stock() {
            return Err(RepoError::ProductNotPurchasable);
        }
        if !product.allows_fractional && !crate::catalog::validation::is_whole(line.quantity) {
            return Err(RepoError::QuantityNotWhole {
                unit: product.unit_code.clone(),
            });
        }

        let unit_cost = match line.unit_cost {
            Some(cost) => cost,
            None => {
                let pair_cost: Option<Decimal> = sqlx::query_scalar!(
                    r#"
                    SELECT current_cost
                    FROM product_supplier_costs
                    WHERE product_id = $1 AND supplier_id = $2
                    "#,
                    line.product_id,
                    line.supplier_id
                )
                .fetch_optional(&mut *tx)
                .await?;
                match pair_cost.or(product.cost) {
                    Some(cost) if cost > Decimal::ZERO => cost,
                    _ => {
                        return Err(RepoError::MissingEstimatedCost {
                            product: product.name.clone(),
                        });
                    }
                }
            }
        };

        prepared.push(PreparedLine {
            product_id: line.product_id,
            supplier_id: line.supplier_id,
            product_name: product.name.clone(),
            sku: product.sku.clone(),
            unit_code: product.unit_code.clone(),
            quantity: line.quantity,
            unit_cost,
        });
    }

    let mut groups: Vec<(Uuid, Vec<PreparedLine>)> = Vec::new();
    for line in prepared {
        if let Some((_, group)) = groups
            .iter_mut()
            .find(|(supplier_id, _)| *supplier_id == line.supplier_id)
        {
            group.push(line);
        } else {
            groups.push((line.supplier_id, vec![line]));
        }
    }
    groups.sort_by(|a, b| {
        let a_name = suppliers
            .get(&a.0)
            .map(|supplier| supplier.name.as_str())
            .unwrap_or("");
        let b_name = suppliers
            .get(&b.0)
            .map(|supplier| supplier.name.as_str())
            .unwrap_or("");
        a_name.cmp(b_name).then_with(|| a.0.cmp(&b.0))
    });

    let mut created_ids = Vec::with_capacity(groups.len());
    for (supplier_id, group) in groups {
        let total = crate::money::checked_document_total(
            group
                .iter()
                .map(|line| (line.quantity, line.unit_cost))
                .collect::<Vec<_>>(),
        )
        .ok_or(RepoError::TotalTooLarge)?;

        let order_id = Uuid::now_v7();
        let supplier = suppliers
            .get(&supplier_id)
            .expect("supplier validated above");
        sqlx::query!(
            r#"
            INSERT INTO purchase_orders
                (id, status, supplier_id, supplier_name, supplier_tax_id, total, created_by)
            VALUES ($1, 'draft', $2, $3, $4, $5, $6)
            "#,
            order_id,
            supplier_id,
            supplier.name.as_str(),
            supplier.tax_id.as_deref(),
            total,
            actor,
        )
        .execute(&mut *tx)
        .await?;

        for line in group {
            sqlx::query!(
                r#"
                INSERT INTO purchase_order_items
                    (id, purchase_order_id, product_id, product_name, sku,
                     unit_code, quantity, unit_cost)
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                "#,
                Uuid::now_v7(),
                order_id,
                line.product_id,
                line.product_name,
                line.sku.as_deref(),
                line.unit_code,
                line.quantity,
                line.unit_cost,
            )
            .execute(&mut *tx)
            .await?;
        }
        created_ids.push(order_id);
    }

    tx.commit().await?;
    Ok(created_ids)
}

struct PurchaseOrderHeaderRow {
    id: Uuid,
    status: PurchaseOrderStatus,
    doc_number: Option<i64>,
    supplier_id: Uuid,
    supplier_name: Option<String>,
    supplier_tax_id: Option<String>,
    total: Decimal,
    note: Option<String>,
    created_by: Uuid,
    confirmed_by: Option<Uuid>,
    cancelled_by: Option<Uuid>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    confirmed_at: Option<DateTime<Utc>>,
    cancelled_at: Option<DateTime<Utc>>,
    converted_at: Option<DateTime<Utc>>,
    purchase_id: Option<Uuid>,
}

fn assemble_order(row: PurchaseOrderHeaderRow, items: Vec<PurchaseOrderItem>) -> PurchaseOrder {
    PurchaseOrder {
        id: row.id,
        status: row.status,
        doc_number: row.doc_number,
        supplier_id: row.supplier_id,
        supplier_name: row.supplier_name,
        supplier_tax_id: row.supplier_tax_id,
        total: row.total,
        note: row.note,
        items,
        created_by: row.created_by,
        confirmed_by: row.confirmed_by,
        cancelled_by: row.cancelled_by,
        created_at: row.created_at,
        updated_at: row.updated_at,
        confirmed_at: row.confirmed_at,
        cancelled_at: row.cancelled_at,
        converted_at: row.converted_at,
        purchase_id: row.purchase_id,
    }
}

pub async fn find_purchase_order(
    pool: &PgPool,
    id: Uuid,
) -> Result<Option<PurchaseOrder>, RepoError> {
    let Some(row) = sqlx::query!(
        r#"
        SELECT
            po.id,
            po.status AS "status!: PurchaseOrderStatus",
            po.doc_number,
            po.supplier_id,
            po.supplier_name,
            po.supplier_tax_id,
            po.total,
            po.note,
            po.created_by,
            po.confirmed_by,
            po.cancelled_by,
            po.created_at,
            po.updated_at,
            po.confirmed_at,
            po.cancelled_at,
            po.converted_at,
            pu.id AS "purchase_id?"
        FROM purchase_orders po
        LEFT JOIN purchases pu ON pu.purchase_order_id = po.id
        WHERE po.id = $1
        "#,
        id
    )
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };

    let items = sqlx::query!(
        r#"
        SELECT id, product_id, product_name, sku, unit_code, quantity, unit_cost
        FROM purchase_order_items
        WHERE purchase_order_id = $1
        ORDER BY created_at ASC, id ASC
        "#,
        id
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|item| PurchaseOrderItem {
        id: item.id,
        product_id: item.product_id,
        product_name: item.product_name,
        product_sku: item.sku,
        unit_code: item.unit_code,
        quantity: item.quantity,
        unit_cost: item.unit_cost,
    })
    .collect();

    Ok(Some(assemble_order(
        PurchaseOrderHeaderRow {
            id: row.id,
            status: row.status,
            doc_number: row.doc_number,
            supplier_id: row.supplier_id,
            supplier_name: row.supplier_name,
            supplier_tax_id: row.supplier_tax_id,
            total: row.total,
            note: row.note,
            created_by: row.created_by,
            confirmed_by: row.confirmed_by,
            cancelled_by: row.cancelled_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
            confirmed_at: row.confirmed_at,
            cancelled_at: row.cancelled_at,
            converted_at: row.converted_at,
            purchase_id: row.purchase_id,
        },
        items,
    )))
}

pub async fn list_purchase_orders(
    pool: &PgPool,
    limit: i64,
    offset: i64,
) -> Result<(Vec<PurchaseOrder>, i64), RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            po.id,
            po.status AS "status!: PurchaseOrderStatus",
            po.doc_number,
            po.supplier_id,
            po.supplier_name,
            po.supplier_tax_id,
            po.total,
            po.note,
            po.created_by,
            po.confirmed_by,
            po.cancelled_by,
            po.created_at,
            po.updated_at,
            po.confirmed_at,
            po.cancelled_at,
            po.converted_at,
            pu.id AS "purchase_id?",
            COUNT(*) OVER () AS "row_total!"
        FROM purchase_orders po
        LEFT JOIN purchases pu ON pu.purchase_order_id = po.id
        ORDER BY po.created_at DESC, po.id DESC
        LIMIT $1 OFFSET $2
        "#,
        limit,
        offset
    )
    .fetch_all(pool)
    .await?;

    let total = rows.first().map(|row| row.row_total).unwrap_or(-1);
    if rows.is_empty() {
        return Ok((Vec::new(), total));
    }

    let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
    let item_rows = sqlx::query!(
        r#"
        SELECT
            id,
            purchase_order_id,
            product_id,
            product_name,
            sku,
            unit_code,
            quantity,
            unit_cost
        FROM purchase_order_items
        WHERE purchase_order_id = ANY($1)
        ORDER BY created_at ASC, id ASC
        "#,
        &ids
    )
    .fetch_all(pool)
    .await?;

    let mut items_by_order: HashMap<Uuid, Vec<PurchaseOrderItem>> = HashMap::new();
    for item in item_rows {
        items_by_order
            .entry(item.purchase_order_id)
            .or_default()
            .push(PurchaseOrderItem {
                id: item.id,
                product_id: item.product_id,
                product_name: item.product_name,
                product_sku: item.sku,
                unit_code: item.unit_code,
                quantity: item.quantity,
                unit_cost: item.unit_cost,
            });
    }

    let orders = rows
        .into_iter()
        .map(|row| {
            let items = items_by_order.remove(&row.id).unwrap_or_default();
            assemble_order(
                PurchaseOrderHeaderRow {
                    id: row.id,
                    status: row.status,
                    doc_number: row.doc_number,
                    supplier_id: row.supplier_id,
                    supplier_name: row.supplier_name,
                    supplier_tax_id: row.supplier_tax_id,
                    total: row.total,
                    note: row.note,
                    created_by: row.created_by,
                    confirmed_by: row.confirmed_by,
                    cancelled_by: row.cancelled_by,
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                    confirmed_at: row.confirmed_at,
                    cancelled_at: row.cancelled_at,
                    converted_at: row.converted_at,
                    purchase_id: row.purchase_id,
                },
                items,
            )
        })
        .collect();

    Ok((orders, total))
}

pub async fn count_purchase_orders(pool: &PgPool) -> Result<i64, RepoError> {
    let count = sqlx::query_scalar!(r#"SELECT COUNT(*) AS "count!" FROM purchase_orders"#)
        .fetch_one(pool)
        .await?;
    Ok(count)
}

async fn refresh_total(
    conn: &mut sqlx::PgConnection,
    order_id: Uuid,
) -> Result<Decimal, RepoError> {
    let items = sqlx::query!(
        r#"
        SELECT quantity, unit_cost
        FROM purchase_order_items
        WHERE purchase_order_id = $1
        "#,
        order_id
    )
    .fetch_all(&mut *conn)
    .await?;

    let total = crate::money::checked_document_total(
        items
            .into_iter()
            .map(|item| (item.quantity, item.unit_cost)),
    )
    .ok_or(RepoError::TotalTooLarge)?;

    sqlx::query!(
        r#"UPDATE purchase_orders SET total = $2 WHERE id = $1"#,
        order_id,
        total
    )
    .execute(&mut *conn)
    .await?;

    Ok(total)
}

/// Update or clear the note of a draft purchase order. The supplier header
/// stays fixed; confirmation refreshes its snapshot from the supplier table.
pub async fn update_note(
    pool: &PgPool,
    order_id: Uuid,
    note: Option<&str>,
) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let status = sqlx::query_scalar!(
        r#"SELECT status AS "status!: PurchaseOrderStatus" FROM purchase_orders WHERE id = $1 FOR UPDATE"#,
        order_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if status != PurchaseOrderStatus::Draft {
        return Err(RepoError::NotEditable);
    }

    sqlx::query!(
        r#"UPDATE purchase_orders SET note = $2 WHERE id = $1"#,
        order_id,
        note
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

/// Add a manual line to a draft purchase order. The line uses the order's
/// current supplier, snapshots the live product presentation, derives the
/// estimated cost from the supplier cost row or catalog cost when omitted,
/// and refreshes the draft total.
pub async fn add_item(
    pool: &PgPool,
    order_id: Uuid,
    product_id: Uuid,
    quantity: Decimal,
    unit_cost: Option<Decimal>,
) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let order = sqlx::query!(
        r#"
        SELECT status AS "status!: PurchaseOrderStatus", supplier_id
        FROM purchase_orders
        WHERE id = $1
        FOR UPDATE
        "#,
        order_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if order.status != PurchaseOrderStatus::Draft {
        return Err(RepoError::NotEditable);
    }

    let product = sqlx::query!(
        r#"
        SELECT
            p.name,
            p.sku,
            p.cost,
            p.kind AS "kind: ProductKind",
            p.is_active,
            u.code AS "unit_code!",
            u.allows_fractional AS "unit_allows_fractional!"
        FROM products p
        JOIN product_units u ON u.id = p.unit_id
        WHERE p.id = $1
        FOR SHARE OF p
        "#,
        product_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::ProductNotFound)?;

    if !product.is_active {
        return Err(RepoError::ProductInactive);
    }
    if !product.kind.tracks_stock() {
        return Err(RepoError::ProductNotPurchasable);
    }
    if !product.unit_allows_fractional && !crate::catalog::validation::is_whole(quantity) {
        return Err(RepoError::QuantityNotWhole {
            unit: product.unit_code.clone(),
        });
    }

    let duplicate = sqlx::query_scalar!(
        r#"
        SELECT EXISTS(
            SELECT 1 FROM purchase_order_items
            WHERE purchase_order_id = $1 AND product_id = $2
        ) AS "exists!"
        "#,
        order_id,
        product_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if duplicate {
        return Err(RepoError::DuplicateProduct);
    }

    let resolved_cost = match unit_cost {
        Some(cost) => cost,
        None => {
            let pair_cost: Option<Decimal> = sqlx::query_scalar!(
                r#"
                SELECT current_cost
                FROM product_supplier_costs
                WHERE product_id = $1 AND supplier_id = $2
                "#,
                product_id,
                order.supplier_id
            )
            .fetch_optional(&mut *tx)
            .await?;
            match pair_cost.or(product.cost) {
                Some(cost) if cost > Decimal::ZERO => cost,
                _ => {
                    return Err(RepoError::MissingEstimatedCost {
                        product: product.name.clone(),
                    });
                }
            }
        }
    };

    let insert_result = sqlx::query!(
        r#"
        INSERT INTO purchase_order_items
            (id, purchase_order_id, product_id, product_name, sku,
             unit_code, quantity, unit_cost)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        "#,
        Uuid::now_v7(),
        order_id,
        product_id,
        product.name.as_str(),
        product.sku.as_deref(),
        product.unit_code.as_str(),
        quantity,
        resolved_cost,
    )
    .execute(&mut *tx)
    .await;
    if let Err(err) = insert_result {
        if is_unique_violation(&err) {
            return Err(RepoError::DuplicateProduct);
        }
        return Err(RepoError::Database(err));
    }

    refresh_total(&mut tx, order_id).await?;
    tx.commit().await?;
    Ok(())
}

/// Partial update of quantity and/or estimated unit cost on a draft line.
pub async fn update_item(
    pool: &PgPool,
    order_id: Uuid,
    item_id: Uuid,
    quantity: Option<Decimal>,
    unit_cost: Option<Decimal>,
) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let status = sqlx::query_scalar!(
        r#"SELECT status AS "status!: PurchaseOrderStatus" FROM purchase_orders WHERE id = $1 FOR UPDATE"#,
        order_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if status != PurchaseOrderStatus::Draft {
        return Err(RepoError::NotEditable);
    }

    let item = sqlx::query!(
        r#"
        SELECT product_id, quantity, unit_cost
        FROM purchase_order_items
        WHERE id = $1 AND purchase_order_id = $2
        FOR UPDATE
        "#,
        item_id,
        order_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::ItemNotFound)?;

    let new_quantity = quantity.unwrap_or(item.quantity);
    let new_cost = unit_cost.unwrap_or(item.unit_cost);

    let unit = sqlx::query!(
        r#"
        SELECT u.code AS "unit_code!", u.allows_fractional AS "unit_allows_fractional!"
        FROM products p
        JOIN product_units u ON u.id = p.unit_id
        WHERE p.id = $1
        "#,
        item.product_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::ProductNotFound)?;
    if !unit.unit_allows_fractional && !crate::catalog::validation::is_whole(new_quantity) {
        return Err(RepoError::QuantityNotWhole {
            unit: unit.unit_code,
        });
    }

    sqlx::query!(
        r#"
        UPDATE purchase_order_items
        SET quantity = $3, unit_cost = $4
        WHERE id = $1 AND purchase_order_id = $2
        "#,
        item_id,
        order_id,
        new_quantity,
        new_cost,
    )
    .execute(&mut *tx)
    .await?;

    refresh_total(&mut tx, order_id).await?;
    tx.commit().await?;
    Ok(())
}

/// Remove a line from a draft purchase order and refresh its total.
pub async fn remove_item(pool: &PgPool, order_id: Uuid, item_id: Uuid) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let status = sqlx::query_scalar!(
        r#"SELECT status AS "status!: PurchaseOrderStatus" FROM purchase_orders WHERE id = $1 FOR UPDATE"#,
        order_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if status != PurchaseOrderStatus::Draft {
        return Err(RepoError::NotEditable);
    }

    let result = sqlx::query!(
        r#"DELETE FROM purchase_order_items WHERE id = $1 AND purchase_order_id = $2"#,
        item_id,
        order_id
    )
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() == 0 {
        return Err(RepoError::ItemNotFound);
    }

    refresh_total(&mut tx, order_id).await?;
    tx.commit().await?;
    Ok(())
}

/// Confirm a draft purchase order under a row lock: require at least one line
/// and an active supplier, refresh the supplier snapshot, recompute the total,
/// allocate the document number, and freeze the document.
pub async fn confirm(pool: &PgPool, order_id: Uuid, actor: Uuid) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let order = sqlx::query!(
        r#"
        SELECT status AS "status!: PurchaseOrderStatus", supplier_id
        FROM purchase_orders
        WHERE id = $1
        FOR UPDATE
        "#,
        order_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if order.status != PurchaseOrderStatus::Draft {
        return Err(RepoError::NotDraftToConfirm);
    }

    let supplier = sqlx::query!(
        r#"
        SELECT name, tax_id, is_active
        FROM suppliers
        WHERE id = $1
        FOR SHARE
        "#,
        order.supplier_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::SupplierNotFound)?;

    if !supplier.is_active {
        return Err(RepoError::SupplierInactive);
    }

    let items = sqlx::query!(
        r#"
        SELECT quantity, unit_cost
        FROM purchase_order_items
        WHERE purchase_order_id = $1
        "#,
        order_id
    )
    .fetch_all(&mut *tx)
    .await?;

    if items.is_empty() {
        return Err(RepoError::EmptyOrder);
    }

    let total = crate::money::checked_document_total(
        items
            .into_iter()
            .map(|item| (item.quantity, item.unit_cost)),
    )
    .ok_or(RepoError::TotalTooLarge)?;

    sqlx::query!(
        r#"
        UPDATE purchase_orders
        SET status = 'confirmed',
            doc_number = nextval('public.purchase_orders_doc_number_seq'),
            supplier_name = $2,
            supplier_tax_id = $3,
            total = $4,
            confirmed_by = $5,
            confirmed_at = now()
        WHERE id = $1
        "#,
        order_id,
        supplier.name.as_str(),
        supplier.tax_id.as_deref(),
        total,
        actor,
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

/// Discard a draft purchase order by physically deleting it; its lines cascade.
pub async fn discard_draft(pool: &PgPool, order_id: Uuid) -> Result<(), RepoError> {
    let result = sqlx::query!(
        r#"DELETE FROM purchase_orders WHERE id = $1 AND status = 'draft'"#,
        order_id
    )
    .execute(pool)
    .await?;

    if result.rows_affected() == 0 {
        let exists = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM purchase_orders WHERE id = $1) AS "exists!""#,
            order_id
        )
        .fetch_one(pool)
        .await?;
        return Err(if exists {
            RepoError::NotDraftToDiscard
        } else {
            RepoError::NotFound
        });
    }

    Ok(())
}

/// Convert a confirmed purchase order into a linked draft purchase in one
/// transaction, copying the order's frozen supplier and line snapshots. The
/// order stays confirmed until that purchase completes; no stock or ledger
/// entries are written here.
pub async fn convert(pool: &PgPool, order_id: Uuid, actor: Uuid) -> Result<Uuid, RepoError> {
    let mut tx = pool.begin().await?;

    let order = sqlx::query!(
        r#"
        SELECT
            status AS "status!: PurchaseOrderStatus",
            supplier_id,
            supplier_name,
            supplier_tax_id
        FROM purchase_orders
        WHERE id = $1
        FOR UPDATE
        "#,
        order_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if order.status != PurchaseOrderStatus::Confirmed {
        return Err(RepoError::NotConfirmedToConvert);
    }

    let linked = sqlx::query_scalar!(
        r#"
        SELECT EXISTS(
            SELECT 1 FROM purchases WHERE purchase_order_id = $1
        ) AS "exists!"
        "#,
        order_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if linked {
        return Err(RepoError::LinkedPurchaseExists);
    }

    let items = sqlx::query!(
        r#"
        SELECT product_id, product_name, sku, unit_code, quantity, unit_cost
        FROM purchase_order_items
        WHERE purchase_order_id = $1
        ORDER BY created_at ASC, id ASC
        "#,
        order_id
    )
    .fetch_all(&mut *tx)
    .await?;

    let total = crate::money::checked_document_total(
        items.iter().map(|item| (item.quantity, item.unit_cost)),
    )
    .ok_or(RepoError::TotalTooLarge)?;

    let purchase_id = Uuid::now_v7();
    let insert_result = sqlx::query!(
        r#"
        INSERT INTO purchases
            (id, status, supplier_id, supplier_name, supplier_tax_id, total,
             created_by, purchase_date, purchase_order_id)
        VALUES (
            $1, 'draft', $2, $3, $4, $5, $6,
            (NOW() AT TIME ZONE (SELECT timezone FROM app_settings WHERE id = true))::date,
            $7
        )
        "#,
        purchase_id,
        order.supplier_id,
        order.supplier_name.as_deref(),
        order.supplier_tax_id.as_deref(),
        total,
        actor,
        order_id,
    )
    .execute(&mut *tx)
    .await;
    if let Err(err) = insert_result {
        if is_unique_violation(&err) {
            return Err(RepoError::LinkedPurchaseExists);
        }
        return Err(RepoError::Database(err));
    }

    for item in items {
        sqlx::query!(
            r#"
            INSERT INTO purchase_items
                (id, purchase_id, product_id, product_name, sku, unit_code,
                 quantity, unit_cost)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            "#,
            Uuid::now_v7(),
            purchase_id,
            item.product_id,
            item.product_name,
            item.sku.as_deref(),
            item.unit_code,
            item.quantity,
            item.unit_cost,
        )
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(purchase_id)
}

/// Cancel a confirmed purchase order, preserving its number and frozen fields.
/// Rejects while any linked purchase row exists so the operator discards the
/// linked purchase draft first.
pub async fn cancel(pool: &PgPool, order_id: Uuid, actor: Uuid) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let status = sqlx::query_scalar!(
        r#"SELECT status AS "status!: PurchaseOrderStatus" FROM purchase_orders WHERE id = $1 FOR UPDATE"#,
        order_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if status != PurchaseOrderStatus::Confirmed {
        return Err(RepoError::NotConfirmedToCancel);
    }

    // Only an existing draft link blocks cancellation: discarded drafts are
    // physically deleted by the purchases cancel path, and completed linked
    // purchases have already moved the order to converted.
    let linked = sqlx::query_scalar::<_, bool>(
        r#"
        SELECT EXISTS(
            SELECT 1 FROM purchases
            WHERE purchase_order_id = $1 AND status = 'draft'
        )
        "#,
    )
    .bind(order_id)
    .fetch_one(&mut *tx)
    .await?;
    if linked {
        return Err(RepoError::LinkedPurchaseExists);
    }

    sqlx::query!(
        r#"
        UPDATE purchase_orders
        SET status = 'cancelled',
            cancelled_by = $2,
            cancelled_at = now()
        WHERE id = $1
        "#,
        order_id,
        actor,
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}
