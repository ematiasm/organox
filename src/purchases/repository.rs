//! Purchases persistence.
//!
//! All draft mutations lock the purchase row (`FOR UPDATE`), and completion
//! runs in one transaction that locks the purchase, supplier, and products
//! before inserting `stock_movements`, `wallet_movements`, and freezing
//! `supplier_name`, `supplier_tax_id`, line-item snapshots + `total`.

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

use super::model::{
    CostChangeDirection, Purchase, PurchaseCostChange, PurchaseCostChangeGroupSync, PurchaseItem,
    PurchasePayment, PurchasePaymentInput, PurchaseStatus,
};
use crate::catalog::model::{ProductKind, StockMovementSource};
use crate::db::violated_constraint;
use crate::ledger::{
    self, JournalEntrySource, JournalEntryType, JournalLineKind, NewAllocation, NewJournalEntry,
    NewJournalLine, PURCHASES_COST_ACCOUNT_ID,
};
use crate::payments::operational::{
    NewOperationalPayment, NewPaymentTender, OperationalPaymentError, OperationalPaymentKind,
    PaymentTextError, insert_operational_payment, normalize_reference_number,
    normalize_tender_note,
};
use crate::payments::repository as payments;

const PURCHASES_IDEMPOTENCY_KEY_UNIQUE: &str = "purchases_idempotency_key_unique";

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("purchase not found")]
    NotFound,

    #[error("product not found")]
    ProductNotFound,

    #[error("the product is deactivated and cannot be added to a purchase")]
    ProductInactive,

    #[error("a service does not track stock and cannot be added to a purchase")]
    ProductDoesNotTrackStock,

    #[error("the purchase is already closed and cannot be modified")]
    NotEditable,

    #[error("the linked purchase order is no longer confirmed and cannot be converted")]
    LinkedPurchaseOrderNotConfirmed,

    #[error("this idempotency key was already used by another purchase")]
    IdempotencyKeyConflict,

    #[error("the purchase is empty and cannot be completed")]
    EmptyPurchase,

    #[error("a supplier is required to complete a purchase")]
    SupplierRequired,

    #[error("supplier not found")]
    SupplierNotFound,

    #[error("the supplier is deactivated and cannot be used for a purchase")]
    SupplierInactive,

    #[error("the quantity exceeds the allowed maximum")]
    QuantityTooLarge,

    #[error("the quantity must be a whole number: this product is measured in {unit}")]
    QuantityNotWhole { unit: String },

    #[error("the purchase total exceeds the allowed maximum")]
    TotalTooLarge,

    #[error("the payment amount must be greater than zero")]
    PaymentAmountNotPositive,

    #[error("the payment amount has more than 2 decimal places")]
    PaymentAmountPrecision,

    #[error("the payment amount exceeds the allowed maximum")]
    PaymentAmountTooLarge,

    #[error("the payments do not add up to the purchase total")]
    PaymentMismatch {
        total: Decimal,
        paid: Decimal,
        on_account: Decimal,
    },

    #[error("the payment method is unknown or inactive")]
    PaymentMethodUnavailable,

    #[error("the on-account amount cannot be negative")]
    OnAccountNegative,

    #[error("the on-account amount has more than 2 decimal places")]
    OnAccountPrecision,

    #[error("the on-account amount exceeds the allowed maximum")]
    OnAccountTooLarge,

    #[error("the supplier account is busy, retry")]
    SupplierAccountBusy,

    /// An on-account charge was decided but the transaction holds no
    /// supplier lock. Reaching this is a broken invariant, not a client
    /// error: skipping the charge would silently drop a decided ledger
    /// entry, and an append-only ledger can never audit back an entry that
    /// was never written.
    #[error("the settlement decided an account entry but holds no account lock")]
    SettlementWithoutLock,

    #[error(transparent)]
    InvalidPaymentText(#[from] PaymentTextError),

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

async fn find_open_draft_for_user(pool: &PgPool, actor: Uuid) -> Result<Option<Uuid>, RepoError> {
    let id = sqlx::query_scalar!(
        r#"
        SELECT id
        FROM purchases
        WHERE created_by = $1
          AND status = 'draft'
          AND purchase_order_id IS NULL
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
        actor
    )
    .fetch_optional(pool)
    .await?;

    Ok(id)
}

/// Reuse the operator's open draft, or create a new empty draft without racing
/// against concurrent `open_draft` calls.
///
/// Backed by the `purchases_one_open_draft_per_user_idx` partial unique index:
/// when concurrent callers race past the fast-path lookup, `ON CONFLICT ...
/// DO NOTHING` lets one insert win (`reused = false`) while losers reload the
/// winning draft (`reused = true`).
pub async fn open_or_find_draft(pool: &PgPool, actor: Uuid) -> Result<(Uuid, bool), RepoError> {
    if let Some(existing) = find_open_draft_for_user(pool, actor).await? {
        return Ok((existing, true));
    }

    for _ in 0..3 {
        let candidate_id = Uuid::now_v7();
        let inserted = sqlx::query_scalar!(
            r#"
            INSERT INTO purchases (id, status, created_by, purchase_date)
            VALUES (
                $1,
                'draft',
                $2,
                (NOW() AT TIME ZONE (SELECT timezone FROM app_settings WHERE id = true))::date
            )
            ON CONFLICT (created_by) WHERE status = 'draft' AND purchase_order_id IS NULL DO NOTHING
            RETURNING id
            "#,
            candidate_id,
            actor,
        )
        .fetch_optional(pool)
        .await?;

        if let Some(id) = inserted {
            return Ok((id, false));
        }

        if let Some(existing) = find_open_draft_for_user(pool, actor).await? {
            return Ok((existing, true));
        }
    }

    Err(RepoError::Database(sqlx::Error::Protocol(
        "concurrent draft state changed repeatedly while opening purchase draft".to_string(),
    )))
}

async fn refresh_total_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    purchase_id: Uuid,
) -> Result<(), RepoError> {
    sqlx::query!(
        r#"
        UPDATE purchases
        SET total = COALESCE((
            SELECT SUM(ROUND(quantity * unit_cost, 2)) FROM purchase_items WHERE purchase_id = $1
        ), 0)
        WHERE id = $1
        "#,
        purchase_id
    )
    .execute(&mut **tx)
    .await?;

    Ok(())
}

fn add_term_days(base: NaiveDate, days: i32) -> Option<NaiveDate> {
    u64::try_from(days)
        .ok()
        .and_then(|d| base.checked_add_days(chrono::Days::new(d)))
}

/// Attach or clear the supplier on a draft inside a single transaction.
///
/// Locks the `purchases` row (`FOR NO KEY UPDATE`) before locking the
/// `suppliers` row (`FOR SHARE`), matching `complete()`'s lock order to
/// prevent deadlocks while serializing against concurrent supplier
/// deactivation. Automatically sets `due_date = purchase_date + supplier.payment_term_days`
/// (or clears it to `NULL` when the supplier is cleared or has no default term).
pub async fn set_supplier(
    pool: &PgPool,
    purchase_id: Uuid,
    supplier_id: Option<Uuid>,
) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let row = sqlx::query!(
        r#"
        SELECT status AS "status: PurchaseStatus", purchase_date
        FROM purchases
        WHERE id = $1
        FOR NO KEY UPDATE
        "#,
        purchase_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if row.status != PurchaseStatus::Draft {
        return Err(RepoError::NotEditable);
    }

    let due_date = if let Some(sid) = supplier_id {
        let supplier = sqlx::query!(
            r#"SELECT is_active, payment_term_days FROM suppliers WHERE id = $1 FOR SHARE"#,
            sid
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(RepoError::SupplierNotFound)?;

        if !supplier.is_active {
            return Err(RepoError::SupplierInactive);
        }

        supplier
            .payment_term_days
            .and_then(|days| add_term_days(row.purchase_date, days))
    } else {
        None
    };

    sqlx::query!(
        r#"
        UPDATE purchases
        SET supplier_id = $2,
            due_date = $3
        WHERE id = $1
        "#,
        purchase_id,
        supplier_id,
        due_date,
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

/// Update the business/invoice date on a draft purchase.
///
/// If a supplier with a default `payment_term_days` is attached and the draft's
/// current `due_date` still equals `old_purchase_date + payment_term_days`,
/// shifts `due_date` automatically to `new_purchase_date + payment_term_days`.
/// Manual overrides and explicit clears are preserved untouched.
pub async fn set_purchase_date(
    pool: &PgPool,
    purchase_id: Uuid,
    purchase_date: NaiveDate,
) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let row = sqlx::query!(
        r#"
        SELECT status AS "status: PurchaseStatus", supplier_id, purchase_date, due_date
        FROM purchases
        WHERE id = $1
        FOR NO KEY UPDATE
        "#,
        purchase_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if row.status != PurchaseStatus::Draft {
        return Err(RepoError::NotEditable);
    }

    let mut next_due_date = row.due_date;
    if let Some(sid) = row.supplier_id {
        let payment_term_days = sqlx::query_scalar!(
            r#"SELECT payment_term_days FROM suppliers WHERE id = $1 FOR SHARE"#,
            sid
        )
        .fetch_optional(&mut *tx)
        .await?
        .flatten();

        if let Some(days) = payment_term_days
            && row.due_date.is_some()
            && row.due_date == add_term_days(row.purchase_date, days)
        {
            next_due_date = add_term_days(purchase_date, days);
        }
    }

    sqlx::query!(
        r#"
        UPDATE purchases
        SET purchase_date = $2,
            due_date = $3
        WHERE id = $1
        "#,
        purchase_id,
        purchase_date,
        next_due_date,
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

/// Set or clear the payment due date on a draft purchase.
pub async fn set_due_date(
    pool: &PgPool,
    purchase_id: Uuid,
    due_date: Option<NaiveDate>,
) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let status = sqlx::query_scalar!(
        r#"SELECT status AS "status: PurchaseStatus" FROM purchases WHERE id = $1 FOR NO KEY UPDATE"#,
        purchase_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if status != PurchaseStatus::Draft {
        return Err(RepoError::NotEditable);
    }

    sqlx::query!(
        r#"
        UPDATE purchases
        SET due_date = $2
        WHERE id = $1
        "#,
        purchase_id,
        due_date,
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

/// Attach or clear the supplier's own document reference on a draft purchase.
///
/// Locked `FOR NO KEY UPDATE`, like every other draft mutation: no foreign key
/// points at `purchases` here, so the weaker lock serializes this write without
/// blocking the supplier-account allocations that reference the row.
pub async fn set_external_reference(
    pool: &PgPool,
    purchase_id: Uuid,
    external_reference: Option<&str>,
) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let status = sqlx::query_scalar!(
        r#"SELECT status AS "status: PurchaseStatus" FROM purchases WHERE id = $1 FOR NO KEY UPDATE"#,
        purchase_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if status != PurchaseStatus::Draft {
        return Err(RepoError::NotEditable);
    }

    sqlx::query!(
        r#"
        UPDATE purchases
        SET external_reference = $2
        WHERE id = $1
        "#,
        purchase_id,
        external_reference,
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

/// Add a product to a draft. If already present, sums quantity and updates `unit_cost`.
pub async fn upsert_item(
    pool: &PgPool,
    purchase_id: Uuid,
    product_id: Uuid,
    quantity: Decimal,
    unit_cost: Decimal,
) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let status = sqlx::query_scalar!(
        r#"SELECT status AS "status: PurchaseStatus" FROM purchases WHERE id = $1 FOR UPDATE"#,
        purchase_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if !status.is_editable() {
        return Err(RepoError::NotEditable);
    }

    let product = sqlx::query!(
        r#"
        SELECT p.kind AS "kind: ProductKind", p.is_active, p.name, p.sku, u.code AS "unit_code!", u.allows_fractional AS "unit_allows_fractional!"
        FROM products p
        JOIN product_units u ON u.id = p.unit_id
        WHERE p.id = $1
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
        return Err(RepoError::ProductDoesNotTrackStock);
    }

    if quantity > crate::money::MAX_QUANTITY {
        return Err(RepoError::QuantityTooLarge);
    }
    if !product.unit_allows_fractional && !crate::catalog::validation::is_whole(quantity) {
        return Err(RepoError::QuantityNotWhole {
            unit: product.unit_code.clone(),
        });
    }

    // Validate the summed line quantity (`numeric(12, 3)`) and projected
    // purchase total (`numeric(14, 2)`) under `purchases FOR UPDATE` before
    // writing, turning Postgres `22003` numeric overflows into a typed 422.
    let existing_items = sqlx::query!(
        r#"
        SELECT product_id, quantity, unit_cost
        FROM purchase_items
        WHERE purchase_id = $1
        "#,
        purchase_id
    )
    .fetch_all(&mut *tx)
    .await?;

    let mut found = false;
    let mut projected = Vec::with_capacity(existing_items.len() + 1);
    for item in existing_items {
        if item.product_id == product_id {
            let new_qty = crate::money::checked_add_quantity(item.quantity, quantity)
                .ok_or(RepoError::QuantityTooLarge)?;
            projected.push((new_qty, unit_cost));
            found = true;
        } else {
            projected.push((item.quantity, item.unit_cost));
        }
    }
    if !found {
        projected.push((quantity, unit_cost));
    }
    crate::money::checked_document_total(projected).ok_or(RepoError::TotalTooLarge)?;

    let item_id = Uuid::now_v7();
    sqlx::query!(
        r#"
        INSERT INTO purchase_items
            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        ON CONFLICT (purchase_id, product_id)
        DO UPDATE SET
            quantity  = purchase_items.quantity + EXCLUDED.quantity,
            unit_cost = EXCLUDED.unit_cost,
            product_name = EXCLUDED.product_name,
            sku = EXCLUDED.sku,
            unit_code = EXCLUDED.unit_code
        "#,
        item_id,
        purchase_id,
        product_id,
        product.name,
        product.sku,
        product.unit_code,
        quantity,
        unit_cost,
    )
    .execute(&mut *tx)
    .await?;

    refresh_total_in(&mut tx, purchase_id).await?;
    tx.commit().await?;
    Ok(())
}

/// Replace quantity and unit cost of an existing item in a draft.
pub async fn set_item(
    pool: &PgPool,
    purchase_id: Uuid,
    product_id: Uuid,
    quantity: Decimal,
    unit_cost: Decimal,
) -> Result<(), RepoError> {
    if quantity > crate::money::MAX_QUANTITY {
        return Err(RepoError::QuantityTooLarge);
    }

    let mut tx = pool.begin().await?;

    let status = sqlx::query_scalar!(
        r#"SELECT status AS "status: PurchaseStatus" FROM purchases WHERE id = $1 FOR UPDATE"#,
        purchase_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if !status.is_editable() {
        return Err(RepoError::NotEditable);
    }

    // The product row this path has not loaded yet: its unit decides the
    // whole-quantity rule for the quantity being set.
    let unit_row = sqlx::query!(
        r#"
        SELECT u.code AS "unit_code!", u.allows_fractional AS "unit_allows_fractional!"
        FROM products p
        JOIN product_units u ON u.id = p.unit_id
        WHERE p.id = $1
        "#,
        product_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::ProductNotFound)?;
    if !unit_row.unit_allows_fractional && !crate::catalog::validation::is_whole(quantity) {
        return Err(RepoError::QuantityNotWhole {
            unit: unit_row.unit_code,
        });
    }

    let existing_items = sqlx::query!(
        r#"
        SELECT product_id, quantity, unit_cost
        FROM purchase_items
        WHERE purchase_id = $1
        "#,
        purchase_id
    )
    .fetch_all(&mut *tx)
    .await?;

    let mut found = false;
    let mut projected = Vec::with_capacity(existing_items.len());
    for item in existing_items {
        if item.product_id == product_id {
            projected.push((quantity, unit_cost));
            found = true;
        } else {
            projected.push((item.quantity, item.unit_cost));
        }
    }
    if !found {
        return Err(RepoError::NotFound);
    }
    crate::money::checked_document_total(projected).ok_or(RepoError::TotalTooLarge)?;

    sqlx::query!(
        r#"
        UPDATE purchase_items
        SET quantity = $3, unit_cost = $4
        WHERE purchase_id = $1 AND product_id = $2
        "#,
        purchase_id,
        product_id,
        quantity,
        unit_cost,
    )
    .execute(&mut *tx)
    .await?;

    refresh_total_in(&mut tx, purchase_id).await?;
    tx.commit().await?;
    Ok(())
}

/// Remove a line from a draft.
pub async fn remove_item(
    pool: &PgPool,
    purchase_id: Uuid,
    product_id: Uuid,
) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let status = sqlx::query_scalar!(
        r#"SELECT status AS "status: PurchaseStatus" FROM purchases WHERE id = $1 FOR UPDATE"#,
        purchase_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if !status.is_editable() {
        return Err(RepoError::NotEditable);
    }

    let result = sqlx::query!(
        "DELETE FROM purchase_items WHERE purchase_id = $1 AND product_id = $2",
        purchase_id,
        product_id,
    )
    .execute(&mut *tx)
    .await?;

    if result.rows_affected() == 0 {
        return Err(RepoError::NotFound);
    }

    refresh_total_in(&mut tx, purchase_id).await?;
    tx.commit().await?;
    Ok(())
}

/// Discard a draft purchase by physically deleting it (its draft line items cascade).
/// Completed purchases return `NotEditable`.
pub async fn cancel(pool: &PgPool, purchase_id: Uuid) -> Result<(), RepoError> {
    let result = sqlx::query!(
        "DELETE FROM purchases WHERE id = $1 AND status = 'draft'",
        purchase_id
    )
    .execute(pool)
    .await?;

    if result.rows_affected() == 0 {
        let exists = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM purchases WHERE id = $1) AS "exists!""#,
            purchase_id
        )
        .fetch_one(pool)
        .await?;
        return Err(if exists {
            RepoError::NotEditable
        } else {
            RepoError::NotFound
        });
    }

    Ok(())
}

/// Tenders paid from wallets at completion for each purchase in `purchase_ids`,
/// keyed by purchase and ordered by `payment_tenders.line_no` (falling back to
/// `journal_lines.line_no`).
///
/// Queries the ledger `cash_leg` lines and `LEFT JOIN`s `payment_tenders` on
/// `journal_line_id` so newly completed purchases expose `reference_number` and
/// `note` while any baseline completed purchase lacking an operational
/// `payments` header still reports its exact paid tenders and `on_account`.
async fn purchase_payments(
    pool: &PgPool,
    purchase_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<PurchasePayment>>, RepoError> {
    if purchase_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let rows = sqlx::query!(
        r#"
        SELECT je.purchase_id AS "purchase_id!",
               jl.payment_method_id AS "payment_method_id!",
               pm.name AS "payment_method_name!",
               w.id AS "wallet_id!",
               w.name AS "wallet_name!",
               jl.credit::numeric(20,2) AS "amount!: Decimal",
               pt.reference_number,
               pt.note
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        LEFT JOIN payment_tenders pt ON pt.journal_line_id = jl.id
        JOIN payment_methods pm ON pm.id = jl.payment_method_id
        JOIN wallets w ON w.ledger_account_id = jl.account_id
        WHERE je.entry_type = 'purchase_completion'
          AND je.purchase_id = ANY($1)
          AND jl.line_kind = 'cash_leg'
          AND jl.payment_method_id IS NOT NULL
        ORDER BY je.purchase_id, je.seq, COALESCE(pt.line_no, jl.line_no), jl.line_no
        "#,
        purchase_ids
    )
    .fetch_all(pool)
    .await?;

    let mut by_purchase: HashMap<Uuid, Vec<PurchasePayment>> = HashMap::new();
    for row in rows {
        by_purchase
            .entry(row.purchase_id)
            .or_default()
            .push(PurchasePayment {
                payment_method_id: row.payment_method_id,
                payment_method_name: row.payment_method_name,
                wallet_id: row.wallet_id,
                wallet_name: row.wallet_name,
                amount: row.amount,
                reference_number: row.reference_number,
                note: row.note,
            });
    }

    Ok(by_purchase)
}

pub async fn find_purchase(
    pool: &PgPool,
    purchase_id: Uuid,
) -> Result<Option<Purchase>, RepoError> {
    let Some(row) = sqlx::query!(
        r#"
        SELECT
            p.id AS "id!",
            p.status AS "status!: PurchaseStatus",
            p.doc_number,
            p.total,
            p.supplier_id,
            COALESCE(p.supplier_name, s.name) AS supplier_name,
            CASE WHEN p.status = 'draft' THEN s.tax_id ELSE p.supplier_tax_id END AS "supplier_tax_id?",
            p.purchase_date AS "purchase_date!",
            p.due_date,
            p.note,
            p.external_reference,
            p.created_by AS "created_by!",
            p.created_at AS "created_at!",
            p.completed_at,
            u.id AS "operator_id?",
            u.display_name AS "operator_display_name?",
            pay.id AS "payment_id?",
            pay.doc_number AS "payment_doc_number?"
        FROM purchases p
        LEFT JOIN suppliers s ON s.id = p.supplier_id
        LEFT JOIN users u ON u.id = COALESCE(p.completed_by, p.created_by)
        LEFT JOIN payments pay ON pay.purchase_id = p.id AND pay.kind = 'purchase_payment'
        WHERE p.id = $1
        "#,
        purchase_id
    )
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };

    let items = sqlx::query!(
        r#"
        SELECT
            pi.id,
            pi.product_id,
            CASE WHEN p.status = 'draft' THEN pr.name ELSE pi.product_name END AS "product_name!",
            CASE WHEN p.status = 'draft' THEN pr.sku ELSE pi.sku END AS "product_sku?",
            CASE WHEN p.status = 'draft' THEN u.code ELSE pi.unit_code END AS "unit_code!",
            pr.cost AS catalog_cost,
            pi.quantity,
            pi.unit_cost
        FROM purchase_items pi
        JOIN purchases p ON p.id = pi.purchase_id
        JOIN products pr ON pr.id = pi.product_id
        JOIN product_units u ON u.id = pr.unit_id
        WHERE pi.purchase_id = $1
        ORDER BY pi.created_at ASC, pi.id ASC
        "#,
        purchase_id
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|item| PurchaseItem {
        id: item.id,
        product_id: item.product_id,
        product_name: item.product_name,
        product_sku: item.product_sku,
        unit_code: item.unit_code,
        catalog_cost: item.catalog_cost,
        quantity: item.quantity,
        unit_cost: item.unit_cost,
    })
    .collect();

    let (payments, payment_id, payment_doc_number) = if row.status != PurchaseStatus::Draft {
        let tenders = purchase_payments(pool, &[purchase_id])
            .await?
            .remove(&purchase_id)
            .unwrap_or_default();
        (tenders, row.payment_id, row.payment_doc_number)
    } else {
        (Vec::new(), None, None)
    };

    Ok(Some(Purchase {
        id: row.id,
        status: row.status,
        doc_number: row.doc_number,
        items,
        frozen_total: if row.status == PurchaseStatus::Completed {
            row.total
        } else {
            None
        },
        supplier_id: row.supplier_id,
        supplier_name: row.supplier_name,
        supplier_tax_id: row.supplier_tax_id,
        purchase_date: row.purchase_date,
        due_date: row.due_date,
        note: row.note,
        external_reference: row.external_reference,
        created_by: row.created_by,
        created_at: row.created_at,
        completed_at: row.completed_at,
        operator: row
            .operator_id
            .zip(row.operator_display_name)
            .map(|(id, display_name)| crate::auth::ActorRef { id, display_name }),
        payments,
        payment_id,
        payment_doc_number,
    }))
}

pub async fn list_purchases(
    pool: &PgPool,
    status: Option<PurchaseStatus>,
    supplier_id: Option<Uuid>,
    supplier_search: Option<&[String]>,
    product_search: Option<&[String]>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<Purchase>, i64), RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            p.id AS "id!",
            p.status AS "status!: PurchaseStatus",
            p.doc_number,
            p.total,
            p.supplier_id,
            COALESCE(p.supplier_name, s.name) AS supplier_name,
            CASE WHEN p.status = 'draft' THEN s.tax_id ELSE p.supplier_tax_id END AS "supplier_tax_id?",
            p.purchase_date AS "purchase_date!",
            p.due_date,
            p.note,
            p.external_reference,
            p.created_by AS "created_by!",
            p.created_at AS "created_at!",
            p.completed_at,
            u.id AS "operator_id?",
            u.display_name AS "operator_display_name?",
            pay.id AS "payment_id?",
            pay.doc_number AS "payment_doc_number?",
            COUNT(*) OVER () AS "row_total!"
        FROM purchases p
        LEFT JOIN suppliers s ON s.id = p.supplier_id
        LEFT JOIN users u ON u.id = COALESCE(p.completed_by, p.created_by)
        LEFT JOIN payments pay ON pay.purchase_id = p.id AND pay.kind = 'purchase_payment'
        WHERE ($1::text IS NULL OR p.status = $1)
          AND ($2::uuid IS NULL OR p.supplier_id = $2)
          AND public.search_matches(
              $3::text[],
              concat_ws(
                  ' ',
                  COALESCE(p.supplier_name, s.name),
                  CASE WHEN p.status = 'draft' THEN s.tax_id ELSE p.supplier_tax_id END,
                  p.external_reference
              )
          )
          AND public.search_matches(
              $4::text[],
              (
                  SELECT string_agg(
                      concat_ws(
                          ' ',
                          CASE WHEN p.status = 'draft' THEN pr.name ELSE pi.product_name END,
                          CASE WHEN p.status = 'draft' THEN pr.sku ELSE pi.sku END
                      ),
                      ' '
                  )
                  FROM purchase_items pi
                  JOIN products pr ON pr.id = pi.product_id
                  WHERE pi.purchase_id = p.id
              )
          )
        ORDER BY p.created_at DESC, p.id DESC
        LIMIT $5 OFFSET $6
        "#,
        status.map(PurchaseStatus::as_str),
        supplier_id,
        supplier_search,
        product_search,
        limit,
        offset,
    )
    .fetch_all(pool)
    .await?;

    let total = rows.first().map(|r| r.row_total).unwrap_or(-1);
    if rows.is_empty() {
        return Ok((Vec::new(), total));
    }

    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let item_rows = sqlx::query!(
        r#"
        SELECT
            pi.id,
            pi.purchase_id,
            pi.product_id,
            CASE WHEN p.status = 'draft' THEN pr.name ELSE pi.product_name END AS "product_name!",
            CASE WHEN p.status = 'draft' THEN pr.sku ELSE pi.sku END AS "product_sku?",
            CASE WHEN p.status = 'draft' THEN u.code ELSE pi.unit_code END AS "unit_code!",
            pr.cost AS catalog_cost,
            pi.quantity,
            pi.unit_cost
        FROM purchase_items pi
        JOIN purchases p ON p.id = pi.purchase_id
        JOIN products pr ON pr.id = pi.product_id
        JOIN product_units u ON u.id = pr.unit_id
        WHERE pi.purchase_id = ANY($1)
        ORDER BY pi.created_at ASC, pi.id ASC
        "#,
        &ids
    )
    .fetch_all(pool)
    .await?;

    let completed_ids: Vec<Uuid> = rows
        .iter()
        .filter(|r| r.status != PurchaseStatus::Draft)
        .map(|r| r.id)
        .collect();
    let mut payments_by_purchase = purchase_payments(pool, &completed_ids).await?;

    let mut items_by_purchase: HashMap<Uuid, Vec<PurchaseItem>> = HashMap::new();
    for item in item_rows {
        items_by_purchase
            .entry(item.purchase_id)
            .or_default()
            .push(PurchaseItem {
                id: item.id,
                product_id: item.product_id,
                product_name: item.product_name,
                product_sku: item.product_sku,
                unit_code: item.unit_code,
                catalog_cost: item.catalog_cost,
                quantity: item.quantity,
                unit_cost: item.unit_cost,
            });
    }

    let items = rows
        .into_iter()
        .map(|row| {
            let is_completed = row.status != PurchaseStatus::Draft;
            Purchase {
                id: row.id,
                status: row.status,
                doc_number: row.doc_number,
                items: items_by_purchase.remove(&row.id).unwrap_or_default(),
                frozen_total: if row.status == PurchaseStatus::Completed {
                    row.total
                } else {
                    None
                },
                supplier_id: row.supplier_id,
                supplier_name: row.supplier_name,
                supplier_tax_id: row.supplier_tax_id,
                purchase_date: row.purchase_date,
                due_date: row.due_date,
                note: row.note,
                external_reference: row.external_reference,
                created_by: row.created_by,
                created_at: row.created_at,
                completed_at: row.completed_at,
                operator: row
                    .operator_id
                    .zip(row.operator_display_name)
                    .map(|(id, display_name)| crate::auth::ActorRef { id, display_name }),
                payments: if is_completed {
                    payments_by_purchase.remove(&row.id).unwrap_or_default()
                } else {
                    Vec::new()
                },
                payment_id: if is_completed { row.payment_id } else { None },
                payment_doc_number: if is_completed {
                    row.payment_doc_number
                } else {
                    None
                },
            }
        })
        .collect();

    Ok((items, total))
}

pub async fn count_purchases(
    pool: &PgPool,
    status: Option<PurchaseStatus>,
    supplier_id: Option<Uuid>,
    supplier_search: Option<&[String]>,
    product_search: Option<&[String]>,
) -> Result<i64, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM purchases p
        LEFT JOIN suppliers s ON s.id = p.supplier_id
        WHERE ($1::text IS NULL OR p.status = $1)
          AND ($2::uuid IS NULL OR p.supplier_id = $2)
          AND public.search_matches(
              $3::text[],
              concat_ws(
                  ' ',
                  COALESCE(p.supplier_name, s.name),
                  CASE WHEN p.status = 'draft' THEN s.tax_id ELSE p.supplier_tax_id END,
                  p.external_reference
              )
          )
          AND public.search_matches(
              $4::text[],
              (
                  SELECT string_agg(
                      concat_ws(
                          ' ',
                          CASE WHEN p.status = 'draft' THEN pr.name ELSE pi.product_name END,
                          CASE WHEN p.status = 'draft' THEN pr.sku ELSE pi.sku END
                      ),
                      ' '
                  )
                  FROM purchase_items pi
                  JOIN products pr ON pr.id = pi.product_id
                  WHERE pi.purchase_id = p.id
              )
          )
        "#,
        status.map(PurchaseStatus::as_str),
        supplier_id,
        supplier_search,
        product_search,
    )
    .fetch_one(pool)
    .await?;

    Ok(row.count)
}

#[derive(Debug)]
pub struct CompletedPurchase {
    pub purchase_id: Uuid,
    pub doc_number: i64,
    pub total: Decimal,
    pub movement_ids: Vec<Uuid>,
    pub payment_movement_ids: Vec<Uuid>,
    pub payment_id: Option<Uuid>,
    pub payment_doc_number: Option<i64>,
    pub credit_applied: Decimal,
    pub completed_at: DateTime<Utc>,
    pub cost_changes: Vec<PurchaseCostChange>,
}

struct ResolvedPayment {
    payment_method_id: Uuid,
    wallet_id: Uuid,
    wallet_account_id: Uuid,
    amount: Decimal,
    reference_number: Option<String>,
    note: Option<String>,
}

async fn resolve_payments(
    conn: &mut sqlx::PgConnection,
    payments_input: &[PurchasePaymentInput],
    on_account: Decimal,
    total: Decimal,
) -> Result<Vec<ResolvedPayment>, RepoError> {
    if on_account.is_sign_negative() {
        return Err(RepoError::OnAccountNegative);
    }
    if on_account.round_dp(2) != on_account {
        return Err(RepoError::OnAccountPrecision);
    }
    if on_account > crate::money::MAX_AMOUNT {
        return Err(RepoError::OnAccountTooLarge);
    }

    let mut wallet_paid = Decimal::ZERO;
    let mut resolved = Vec::with_capacity(payments_input.len());

    for payment in payments_input {
        let reference_number = normalize_reference_number(payment.reference_number.as_deref())?;
        let note = normalize_tender_note(payment.note.as_deref())?;

        if payment.amount <= Decimal::ZERO {
            return Err(RepoError::PaymentAmountNotPositive);
        }
        if payment.amount.round_dp(2) != payment.amount {
            return Err(RepoError::PaymentAmountPrecision);
        }
        if payment.amount > crate::money::MAX_AMOUNT {
            return Err(RepoError::PaymentAmountTooLarge);
        }
        wallet_paid = crate::money::checked_add_amount(wallet_paid, payment.amount)
            .ok_or(RepoError::PaymentAmountTooLarge)?;

        let method = payments::find_method(&mut *conn, payment.payment_method_id)
            .await
            .map_err(map_payment_error)?
            .ok_or(RepoError::PaymentMethodUnavailable)?;

        if !method.is_active || !method.wallet_is_active {
            return Err(RepoError::PaymentMethodUnavailable);
        }

        resolved.push(ResolvedPayment {
            payment_method_id: method.id,
            wallet_id: method.wallet_id,
            wallet_account_id: method.wallet_account_id,
            amount: payment.amount,
            reference_number,
            note,
        });
    }

    let paid = crate::money::checked_add_amount(wallet_paid, on_account)
        .ok_or(RepoError::PaymentAmountTooLarge)?;
    if paid != total {
        return Err(RepoError::PaymentMismatch {
            total,
            paid,
            on_account,
        });
    }

    Ok(resolved)
}

fn map_payment_error(err: payments::RepoError) -> RepoError {
    match err {
        payments::RepoError::Database(sql) => RepoError::Database(sql),
        _ => RepoError::PaymentMethodUnavailable,
    }
}

fn map_operational_payment_error(err: OperationalPaymentError) -> RepoError {
    match err {
        OperationalPaymentError::InvalidText(text) => RepoError::InvalidPaymentText(text),
        OperationalPaymentError::TenderAmountNotPositive => RepoError::PaymentAmountNotPositive,
        OperationalPaymentError::TenderAmountPrecision => RepoError::PaymentAmountPrecision,
        OperationalPaymentError::AmountTooLarge => RepoError::PaymentAmountTooLarge,
        OperationalPaymentError::Database(sql) => RepoError::Database(sql),
        other => RepoError::Database(sqlx::Error::Protocol(format!(
            "operational payment write rejected validated purchase tenders: {other}"
        ))),
    }
}

fn map_authorize_error(err: crate::supplier_accounts::repository::RepoError) -> RepoError {
    use crate::supplier_accounts::repository::RepoError as AccountErr;
    match err {
        AccountErr::SupplierNotFound => RepoError::SupplierNotFound,
        AccountErr::SupplierInactive => RepoError::SupplierInactive,
        AccountErr::SupplierBusy => RepoError::SupplierAccountBusy,
        AccountErr::Database(sql) => RepoError::Database(sql),
        other => RepoError::Database(sqlx::Error::Protocol(format!(
            "supplier accounts authorize_credit: {other}"
        ))),
    }
}

fn map_account_write_error(err: crate::supplier_accounts::repository::RepoError) -> RepoError {
    use crate::supplier_accounts::repository::RepoError as AccountErr;
    match err {
        AccountErr::SupplierBusy => RepoError::SupplierAccountBusy,
        AccountErr::Database(sql) => RepoError::Database(sql),
        other => RepoError::Database(sqlx::Error::Protocol(format!(
            "supplier accounts ledger write: {other}"
        ))),
    }
}

/// The purchase row as completion locks it: the status decides replay vs fresh
/// completion, and the persisted fields rebuild the response on a keyed retry.
struct LockedPurchase {
    status: PurchaseStatus,
    doc_number: Option<i64>,
    supplier_id: Option<Uuid>,
    total: Option<Decimal>,
    completed_at: Option<DateTime<Utc>>,
    idempotency_key: Option<String>,
    purchase_order_id: Option<Uuid>,
}

/// Lock the purchase row and confirm the draft can still be completed.
async fn lock_draft(
    conn: &mut sqlx::PgConnection,
    purchase_id: Uuid,
) -> Result<LockedPurchase, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT status AS "status: PurchaseStatus", doc_number, supplier_id, total, completed_at,
               idempotency_key, purchase_order_id
        FROM purchases
        WHERE id = $1
        FOR UPDATE
        "#,
        purchase_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::NotFound)?;

    Ok(LockedPurchase {
        status: row.status,
        doc_number: row.doc_number,
        supplier_id: row.supplier_id,
        total: row.total,
        completed_at: row.completed_at,
        idempotency_key: row.idempotency_key,
        purchase_order_id: row.purchase_order_id,
    })
}

/// Transition the linked purchase order from confirmed to converted in the
/// completion transaction. The purchase-order trigger only permits this exact
/// transition with frozen fields unchanged; any other state rolls back.
async fn convert_linked_purchase_order(
    conn: &mut sqlx::PgConnection,
    purchase_order_id: Uuid,
) -> Result<(), RepoError> {
    let result = sqlx::query!(
        r#"
        UPDATE purchase_orders
        SET status = 'converted',
            converted_at = now()
        WHERE id = $1 AND status = 'confirmed'
        "#,
        purchase_order_id
    )
    .execute(&mut *conn)
    .await?;

    if result.rows_affected() != 1 {
        return Err(RepoError::LinkedPurchaseOrderNotConfirmed);
    }
    Ok(())
}

/// A line of the draft as completion reads it: how much stock arrives, at
/// the cost frozen when the line was added.
struct DraftLine {
    product_id: Uuid,
    quantity: Decimal,
    unit_cost: Decimal,
}

/// The draft's lines in product order, so the product locks below are
/// always acquired sorted by id.
async fn load_draft_lines(
    conn: &mut sqlx::PgConnection,
    purchase_id: Uuid,
) -> Result<Vec<DraftLine>, RepoError> {
    let items = sqlx::query!(
        r#"
        SELECT pi.product_id, pi.quantity, pi.unit_cost
        FROM purchase_items pi
        WHERE pi.purchase_id = $1
        ORDER BY pi.product_id
        "#,
        purchase_id
    )
    .fetch_all(&mut *conn)
    .await?;

    if items.is_empty() {
        return Err(RepoError::EmptyPurchase);
    }

    Ok(items
        .into_iter()
        .map(|item| DraftLine {
            product_id: item.product_id,
            quantity: item.quantity,
            unit_cost: item.unit_cost,
        })
        .collect())
}

/// Locked product pricing snapshot captured during pass 1 of completion.
struct LockedLineProduct {
    product_id: Uuid,
    name: String,
    sku: Option<String>,
    cost: Option<Decimal>,
    price: Option<Decimal>,
    unit_cost: Decimal,
    group_sync: Option<PurchaseCostChangeGroupSync>,
}

fn group_sync_for(
    group_id: Option<Uuid>,
    group_name: Option<String>,
    share_cost: Option<bool>,
    share_price: Option<bool>,
    sibling_count: i64,
) -> Option<PurchaseCostChangeGroupSync> {
    let share_cost = share_cost.unwrap_or(false);
    let share_price = share_price.unwrap_or(false);
    match (group_id, group_name) {
        (Some(group_id), Some(group_name)) if (share_cost || share_price) && sibling_count > 0 => {
            Some(PurchaseCostChangeGroupSync {
                group_id,
                group_name,
                sibling_count,
                share_cost,
                share_price,
            })
        }
        _ => None,
    }
}

/// Pass 1: lock each product, confirm still active and stock-tracked, compute total,
/// and capture the locked pricing/group snapshot for post-completion cost-change detection.
async fn lock_products_and_compute_total(
    conn: &mut sqlx::PgConnection,
    items: &[DraftLine],
) -> Result<(Decimal, Vec<LockedLineProduct>), RepoError> {
    let mut total = Decimal::ZERO;
    let mut snapshots = Vec::with_capacity(items.len());
    for item in items {
        let product = sqlx::query!(
            r#"
            SELECT
                p.kind AS "kind: ProductKind",
                p.is_active,
                p.name,
                p.sku,
                p.cost,
                p.price,
                p.group_id,
                g.name AS "group_name?",
                g.share_cost AS "group_share_cost?",
                g.share_price AS "group_share_price?",
                (
                    SELECT COUNT(*)
                    FROM products s
                    WHERE s.group_id = p.group_id
                      AND s.id <> p.id
                ) AS "sibling_count!"
            FROM products p
            LEFT JOIN product_groups g ON g.id = p.group_id
            WHERE p.id = $1
            FOR UPDATE OF p
            "#,
            item.product_id
        )
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(RepoError::ProductNotFound)?;

        if !product.is_active {
            return Err(RepoError::ProductInactive);
        }
        if !product.kind.tracks_stock() {
            return Err(RepoError::ProductDoesNotTrackStock);
        }

        let subtotal = crate::money::checked_line_subtotal(item.quantity, item.unit_cost)
            .ok_or(RepoError::TotalTooLarge)?;
        total =
            crate::money::checked_add_amount(total, subtotal).ok_or(RepoError::TotalTooLarge)?;

        let group_sync = group_sync_for(
            product.group_id,
            product.group_name,
            product.group_share_cost,
            product.group_share_price,
            product.sibling_count,
        );

        snapshots.push(LockedLineProduct {
            product_id: item.product_id,
            name: product.name,
            sku: product.sku,
            cost: product.cost,
            price: product.price,
            unit_cost: item.unit_cost,
            group_sync,
        });
    }

    Ok((total, snapshots))
}

/// Lock and validate the supplier and payments before any write.
///
/// Preserves the global lock order `purchases -> products -> [advisory lock] ->
/// suppliers`, while also preserving the baseline `409 SupplierInactive`
/// precedence over `422` payment errors on the cash path (`on_account == 0`).
async fn resolve_supplier_and_payments(
    conn: &mut sqlx::PgConnection,
    supplier_id: Uuid,
    payments_input: &[PurchasePaymentInput],
    on_account: Decimal,
    total: Decimal,
) -> Result<
    (
        Vec<ResolvedPayment>,
        String,
        Option<crate::supplier_accounts::repository::SupplierLock>,
    ),
    RepoError,
> {
    if on_account > Decimal::ZERO {
        let charges = resolve_payments(&mut *conn, payments_input, on_account, total).await?;

        let lock = crate::supplier_accounts::repository::lock_supplier(&mut *conn, supplier_id)
            .await
            .map_err(map_authorize_error)?;

        let supplier = sqlx::query!(
            "SELECT name, is_active FROM suppliers WHERE id = $1 FOR UPDATE",
            supplier_id
        )
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(RepoError::SupplierNotFound)?;

        if !supplier.is_active {
            return Err(RepoError::SupplierInactive);
        }

        Ok((charges, supplier.name, Some(lock)))
    } else {
        let lock = if total > Decimal::ZERO {
            Some(
                crate::supplier_accounts::repository::lock_supplier(&mut *conn, supplier_id)
                    .await
                    .map_err(map_authorize_error)?,
            )
        } else {
            None
        };

        let supplier = sqlx::query!(
            "SELECT name, is_active FROM suppliers WHERE id = $1 FOR UPDATE",
            supplier_id
        )
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(RepoError::SupplierNotFound)?;

        if !supplier.is_active {
            return Err(RepoError::SupplierInactive);
        }

        let charges = resolve_payments(&mut *conn, payments_input, on_account, total).await?;
        Ok((charges, supplier.name, lock))
    }
}

/// Pass 2: record stock inflows.
async fn insert_stock_movements(
    conn: &mut sqlx::PgConnection,
    purchase_id: Uuid,
    items: &[DraftLine],
    ledger_note: &str,
    actor: Uuid,
) -> Result<Vec<Uuid>, RepoError> {
    let mut movement_ids = Vec::with_capacity(items.len());
    let source = StockMovementSource::Purchase(purchase_id);
    for item in items {
        let movement_id = Uuid::now_v7();
        sqlx::query!(
            r#"
            INSERT INTO stock_movements
                (id, product_id, reason, quantity, unit_cost, note, created_by,
                 sale_id, purchase_id, credit_note_id, purchase_return_id)
            VALUES ($1, $2, 'purchase', $3, $4, $5, $6, $7, $8, $9, $10)
            "#,
            movement_id,
            item.product_id,
            item.quantity,
            Some(item.unit_cost),
            Some(ledger_note),
            actor,
            source.sale_id(),
            source.purchase_id(),
            source.credit_note_id(),
            source.purchase_return_id(),
        )
        .execute(&mut *conn)
        .await?;

        movement_ids.push(movement_id);
    }

    Ok(movement_ids)
}

#[derive(Debug)]
struct PostedPurchaseLedger {
    journal_entry_id: Option<Uuid>,
    payment_movement_ids: Vec<Uuid>,
    credit_applied: Decimal,
}

/// Post the balanced double-entry journal entry for a completed purchase under
/// Option A (ADR 0015), allocate upfront payments to the AP charge, and
/// auto-apply pre-existing supplier credit to any remaining `on_account` debt.
#[allow(clippy::too_many_arguments)]
async fn post_purchase_ledger_entry(
    conn: &mut sqlx::PgConnection,
    supplier_lock: Option<&crate::supplier_accounts::repository::SupplierLock>,
    purchase_id: Uuid,
    total: Decimal,
    charges: &[ResolvedPayment],
    on_account: Decimal,
    ledger_note: &str,
    actor: Uuid,
) -> Result<PostedPurchaseLedger, RepoError> {
    if on_account > Decimal::ZERO && supplier_lock.is_none() {
        return Err(RepoError::SettlementWithoutLock);
    }
    if total <= Decimal::ZERO {
        return Ok(PostedPurchaseLedger {
            journal_entry_id: None,
            payment_movement_ids: Vec::new(),
            credit_applied: Decimal::ZERO,
        });
    }

    let lock = supplier_lock.ok_or(RepoError::SettlementWithoutLock)?;

    let entry_id = Uuid::now_v7();
    let cost_line = NewJournalLine::debit(
        PURCHASES_COST_ACCOUNT_ID,
        JournalLineKind::PurchasesLeg,
        total,
    );
    let charge_line = NewJournalLine::credit(lock.account_id(), JournalLineKind::Charge, total);
    let charge_line_id = charge_line.id;

    let mut lines = Vec::with_capacity(2 + charges.len() * 2);
    lines.push(cost_line);
    lines.push(charge_line);

    let mut payment_movement_ids = Vec::with_capacity(charges.len());
    let mut allocs = Vec::with_capacity(charges.len());

    for charge in charges {
        let cash_line = NewJournalLine::credit(
            charge.wallet_account_id,
            JournalLineKind::CashLeg,
            charge.amount,
        )
        .with_payment_method(Some(charge.payment_method_id));
        let payment_line =
            NewJournalLine::debit(lock.account_id(), JournalLineKind::Payment, charge.amount)
                .with_counterpart(cash_line.id);

        payment_movement_ids.push(cash_line.id);
        allocs.push(NewAllocation {
            source_line_id: payment_line.id,
            target_line_id: charge_line_id,
            amount: charge.amount,
        });
        lines.push(cash_line);
        lines.push(payment_line);
    }

    ledger::post_entry(
        &mut *conn,
        NewJournalEntry {
            id: entry_id,
            entry_type: JournalEntryType::PurchaseCompletion,
            source: JournalEntrySource::Purchase(purchase_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some(ledger_note),
            created_by: actor,
            lines,
        },
    )
    .await?;

    ledger::insert_allocations(&mut *conn, &allocs).await?;

    let credit_applied = if on_account > Decimal::ZERO {
        crate::supplier_accounts::repository::apply_available_credit(
            &mut *conn,
            lock,
            charge_line_id,
            on_account,
        )
        .await
        .map_err(map_account_write_error)?
    } else {
        Decimal::ZERO
    };

    Ok(PostedPurchaseLedger {
        journal_entry_id: Some(entry_id),
        payment_movement_ids,
        credit_applied,
    })
}

/// Refresh each line's product snapshot from the locked live catalog rows
/// before the purchase closes. `purchases_closed_are_immutable` / `purchase_items`
/// triggers reject editing a closed purchase's lines, so the snapshot must be
/// written while the parent is still a draft, and the statement repeats the
/// `p.status = 'draft'` guard so a non-draft purchase matches zero rows and
/// lets `close_purchase` return `NotEditable` cleanly.
async fn freeze_item_snapshots(
    conn: &mut sqlx::PgConnection,
    purchase_id: Uuid,
) -> Result<(), RepoError> {
    sqlx::query!(
        r#"
        UPDATE purchase_items pi
        SET product_name = pr.name,
            sku = pr.sku,
            unit_code = u.code
        FROM purchases p, products pr
        JOIN product_units u ON u.id = pr.unit_id
        WHERE pi.purchase_id = $1
          AND p.id = pi.purchase_id
          AND p.status = 'draft'
          AND pr.id = pi.product_id
        "#,
        purchase_id
    )
    .execute(&mut *conn)
    .await?;

    Ok(())
}

/// Close the purchase and freeze supplier_name, supplier_tax_id and total in
/// the same statement.
///
/// `external_reference` is the three-state completion input: `None` keeps the
/// draft's reference untouched, `Some(Some(value))` overrides it, and
/// `Some(None)` clears it. One statement, because the trigger on closed
/// purchases refuses every later update.
///
/// The statement repeats the draft guard (`AND status = 'draft'`): a
/// purchase closed after `lock_draft` read it answers `NotEditable` here
/// instead of tripping that trigger, which stays the last line of defence.
#[allow(clippy::too_many_arguments)]
async fn close_purchase(
    conn: &mut sqlx::PgConnection,
    purchase_id: Uuid,
    total: Decimal,
    supplier_name: &str,
    actor: Uuid,
    note: Option<&str>,
    purchase_date: Option<NaiveDate>,
    external_reference: Option<Option<&str>>,
    due_date: Option<Option<NaiveDate>>,
    idempotency_key: Option<&str>,
) -> Result<(i64, DateTime<Utc>), RepoError> {
    let (replace_reference, reference) = match external_reference {
        Some(value) => (true, value),
        None => (false, None),
    };
    let (replace_due_date, due_date_value) = match due_date {
        Some(value) => (true, value),
        None => (false, None),
    };

    freeze_item_snapshots(conn, purchase_id).await?;

    let closed = sqlx::query!(
        r#"
        UPDATE purchases
        SET status        = 'completed',
            doc_number    = nextval('public.purchases_doc_number_seq'),
            total         = $2,
            supplier_name = $3,
            supplier_tax_id = (SELECT tax_id FROM suppliers WHERE id = purchases.supplier_id),
            completed_by  = $4,
            completed_at  = now(),
            idempotency_key = $11,
            note          = $5,
            purchase_date = COALESCE($6, purchase_date),
            external_reference = CASE WHEN $7::boolean THEN $8::text ELSE external_reference END,
            due_date      = CASE WHEN $9::boolean THEN $10::date ELSE due_date END
        WHERE id = $1 AND status = 'draft'
        RETURNING doc_number AS "doc_number!", completed_at AS "completed_at!"
        "#,
        purchase_id,
        total,
        supplier_name,
        actor,
        note,
        purchase_date,
        replace_reference,
        reference,
        replace_due_date,
        due_date_value,
        idempotency_key,
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(|err| {
        if violated_constraint(&err) == Some(PURCHASES_IDEMPOTENCY_KEY_UNIQUE) {
            RepoError::IdempotencyKeyConflict
        } else {
            RepoError::Database(err)
        }
    })?;

    match closed {
        Some(row) => Ok((row.doc_number, row.completed_at)),
        None => {
            // Either it does not exist, or it was no longer a draft: the
            // locked read in `complete` refuses that first, and this repeat
            // keeps a bypass inside the typed 409 instead of the trigger's
            // exception (500). Same probe as `cancel`.
            let exists = sqlx::query_scalar!("SELECT 1 FROM purchases WHERE id = $1", purchase_id)
                .fetch_optional(&mut *conn)
                .await?;
            Err(if exists.is_some() {
                RepoError::NotEditable
            } else {
                RepoError::NotFound
            })
        }
    }
}

/// Upsert per-supplier cost history for every completed line with positive
/// `unit_cost` and return each product's resulting `previous_cost` from this
/// supplier so cost-change proposals can surface it without extra reads.
///
/// Zero-cost lines (bonuses or free samples) are ignored. When a repeat
/// purchase carries the same `unit_cost` as `current_cost`, `previous_cost`
/// and `current_cost_updated_at` remain intact while `last_purchase_id`
/// advances to the latest purchase.
async fn upsert_product_supplier_costs(
    conn: &mut sqlx::PgConnection,
    supplier_id: Uuid,
    purchase_id: Uuid,
    completed_at: DateTime<Utc>,
    items: &[DraftLine],
) -> Result<HashMap<Uuid, Option<Decimal>>, RepoError> {
    let mut supplier_prev = HashMap::with_capacity(items.len());
    for item in items {
        if item.unit_cost <= Decimal::ZERO {
            continue;
        }
        let previous_cost = sqlx::query_scalar!(
            r#"
            INSERT INTO product_supplier_costs (
                product_id,
                supplier_id,
                current_cost,
                previous_cost,
                current_cost_updated_at,
                last_purchase_id
            )
            VALUES ($1, $2, $3, NULL, $4, $5)
            ON CONFLICT (product_id, supplier_id) DO UPDATE
            SET
                previous_cost = CASE
                    WHEN product_supplier_costs.current_cost <> EXCLUDED.current_cost
                    THEN product_supplier_costs.current_cost
                    ELSE product_supplier_costs.previous_cost
                END,
                current_cost_updated_at = CASE
                    WHEN product_supplier_costs.current_cost <> EXCLUDED.current_cost
                    THEN EXCLUDED.current_cost_updated_at
                    ELSE product_supplier_costs.current_cost_updated_at
                END,
                current_cost = EXCLUDED.current_cost,
                last_purchase_id = EXCLUDED.last_purchase_id
            RETURNING previous_cost
            "#,
            item.product_id,
            supplier_id,
            item.unit_cost,
            completed_at,
            purchase_id,
        )
        .fetch_one(&mut *conn)
        .await?;
        supplier_prev.insert(item.product_id, previous_cost);
    }
    Ok(supplier_prev)
}

/// Build the list of detected catalog cost changes for lines with `unit_cost > 0`
/// whose cost differs from `products.cost`.
fn detect_cost_changes(
    snapshots: Vec<LockedLineProduct>,
    supplier_prev: &HashMap<Uuid, Option<Decimal>>,
) -> Vec<PurchaseCostChange> {
    let mut changes = Vec::new();
    for snap in snapshots {
        if snap.unit_cost <= Decimal::ZERO {
            continue;
        }
        if snap.cost == Some(snap.unit_cost) {
            continue;
        }

        let (direction, change_percent) = match snap.cost {
            None => (CostChangeDirection::Initial, None),
            Some(old) if snap.unit_cost > old => (
                CostChangeDirection::Increase,
                crate::money::cost_change_percent(old, snap.unit_cost),
            ),
            Some(old) => (
                CostChangeDirection::Decrease,
                crate::money::cost_change_percent(old, snap.unit_cost),
            ),
        };

        let suggested_price = crate::catalog::service::suggest_price_for_cost_change(
            snap.cost,
            snap.price,
            snap.unit_cost,
        );

        changes.push(PurchaseCostChange {
            product_id: snap.product_id,
            product_name: snap.name,
            product_sku: snap.sku,
            current_cost: snap.cost,
            new_cost: snap.unit_cost,
            change_percent,
            direction,
            current_price: snap.price,
            suggested_price,
            supplier_previous_cost: supplier_prev.get(&snap.product_id).copied().flatten(),
            group_sync: snap.group_sync,
        });
    }

    changes.sort_by(|a, b| {
        a.product_name
            .to_lowercase()
            .cmp(&b.product_name.to_lowercase())
            .then_with(|| a.product_id.cmp(&b.product_id))
    });
    changes
}

/// Rebuild the completion response from persisted rows after a keyed retry.
///
/// `credit_applied` sums only allocations whose source entry predates the
/// `purchase_completion` entry (`source_entry.seq < je.seq`): those are the
/// pre-existing supplier credit sources consumed at completion, never later
/// supplier payments allocated to the same charge line afterwards.
/// `cost_changes` is recomputed from the completed lines and current catalog
/// state, so a retry before applying pricing still shows the pending review
/// and once applied returns empty.
async fn replay_cost_changes(
    conn: &mut sqlx::PgConnection,
    purchase_id: Uuid,
    supplier_id: Uuid,
) -> Result<Vec<PurchaseCostChange>, RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT pi.product_id,
               p.name,
               p.sku,
               p.cost,
               p.price,
               pi.unit_cost,
               p.group_id,
               g.name AS "group_name?",
               g.share_cost AS "group_share_cost?",
               g.share_price AS "group_share_price?",
               (
                   SELECT COUNT(*)
                   FROM products s
                   WHERE s.group_id = p.group_id
                     AND s.id <> p.id
               ) AS "sibling_count!",
               psc.previous_cost
        FROM purchase_items pi
        JOIN products p ON p.id = pi.product_id
        LEFT JOIN product_groups g ON g.id = p.group_id
        LEFT JOIN product_supplier_costs psc
          ON psc.product_id = p.id
         AND psc.supplier_id = $2
        WHERE pi.purchase_id = $1
          AND pi.unit_cost > 0
        ORDER BY pi.product_id
        "#,
        purchase_id,
        supplier_id,
    )
    .fetch_all(&mut *conn)
    .await?;

    let mut supplier_prev = HashMap::with_capacity(rows.len());
    let snapshots: Vec<LockedLineProduct> = rows
        .into_iter()
        .map(|row| {
            let group_sync = group_sync_for(
                row.group_id,
                row.group_name,
                row.group_share_cost,
                row.group_share_price,
                row.sibling_count,
            );
            supplier_prev.insert(row.product_id, row.previous_cost);
            LockedLineProduct {
                product_id: row.product_id,
                name: row.name,
                sku: row.sku,
                cost: row.cost,
                price: row.price,
                unit_cost: row.unit_cost,
                group_sync,
            }
        })
        .collect();

    Ok(detect_cost_changes(snapshots, &supplier_prev))
}

async fn reconstruct_completed_purchase(
    conn: &mut sqlx::PgConnection,
    purchase_id: Uuid,
    locked: &LockedPurchase,
) -> Result<CompletedPurchase, RepoError> {
    let missing = |field: &str| {
        RepoError::Database(sqlx::Error::Protocol(format!(
            "completed purchase {purchase_id} is missing {field}"
        )))
    };
    let doc_number = locked.doc_number.ok_or_else(|| missing("doc_number"))?;
    let total = locked.total.ok_or_else(|| missing("total"))?;
    let completed_at = locked.completed_at.ok_or_else(|| missing("completed_at"))?;
    let supplier_id = locked.supplier_id.ok_or_else(|| missing("supplier_id"))?;

    let movement_ids: Vec<Uuid> = sqlx::query_scalar!(
        r#"
        SELECT id
        FROM stock_movements
        WHERE purchase_id = $1
          AND reason = 'purchase'
        ORDER BY product_id ASC, id ASC
        "#,
        purchase_id
    )
    .fetch_all(&mut *conn)
    .await?;

    let payment_movement_ids: Vec<Uuid> = sqlx::query_scalar!(
        r#"
        SELECT jl.id
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        WHERE je.purchase_id = $1
          AND je.entry_type = 'purchase_completion'
          AND jl.line_kind = 'cash_leg'
        ORDER BY je.seq ASC, jl.line_no ASC
        "#,
        purchase_id
    )
    .fetch_all(&mut *conn)
    .await?;

    let credit_applied: Decimal = sqlx::query_scalar!(
        r#"
        SELECT COALESCE(SUM(la.amount), 0)::numeric(20,2) AS "credit_applied!"
        FROM journal_entries je
        JOIN journal_lines charge ON charge.entry_id = je.id AND charge.line_kind = 'charge'
        JOIN ledger_allocations la ON la.target_line_id = charge.id
        JOIN journal_lines source_line ON source_line.id = la.source_line_id
        JOIN journal_entries source_entry ON source_entry.id = source_line.entry_id
        WHERE je.purchase_id = $1
          AND je.entry_type = 'purchase_completion'
          AND source_entry.seq < je.seq
        "#,
        purchase_id
    )
    .fetch_one(&mut *conn)
    .await?;

    let payment = sqlx::query!(
        r#"
        SELECT id, doc_number
        FROM payments
        WHERE purchase_id = $1
          AND kind = 'purchase_payment'
        "#,
        purchase_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    let (payment_id, payment_doc_number) = payment
        .map(|p| (Some(p.id), Some(p.doc_number)))
        .unwrap_or((None, None));

    let cost_changes = replay_cost_changes(&mut *conn, purchase_id, supplier_id).await?;

    Ok(CompletedPurchase {
        purchase_id,
        doc_number,
        total,
        movement_ids,
        payment_movement_ids,
        payment_id,
        payment_doc_number,
        credit_applied,
        completed_at,
        cost_changes,
    })
}

/// Complete a draft purchase in one atomic transaction.
#[allow(clippy::too_many_arguments)]
pub async fn complete(
    pool: &PgPool,
    purchase_id: Uuid,
    actor: Uuid,
    payments_input: &[PurchasePaymentInput],
    on_account: Decimal,
    note: Option<&str>,
    purchase_date: Option<NaiveDate>,
    external_reference: Option<Option<&str>>,
    due_date: Option<Option<NaiveDate>>,
) -> Result<CompletedPurchase, RepoError> {
    complete_with_idempotency(
        pool,
        purchase_id,
        actor,
        payments_input,
        on_account,
        note,
        purchase_date,
        external_reference,
        due_date,
        None,
    )
    .await
}

/// Complete a draft purchase with an optional idempotency key.
#[allow(clippy::too_many_arguments)]
pub async fn complete_with_idempotency(
    pool: &PgPool,
    purchase_id: Uuid,
    actor: Uuid,
    payments_input: &[PurchasePaymentInput],
    on_account: Decimal,
    note: Option<&str>,
    purchase_date: Option<NaiveDate>,
    external_reference: Option<Option<&str>>,
    due_date: Option<Option<NaiveDate>>,
    idempotency_key: Option<&str>,
) -> Result<CompletedPurchase, RepoError> {
    let mut tx = pool.begin().await?;

    let locked = lock_draft(&mut tx, purchase_id).await?;
    match locked.status {
        PurchaseStatus::Completed => {
            if let (Some(requested), Some(stored)) =
                (idempotency_key, locked.idempotency_key.as_deref())
                && requested == stored
            {
                let completed =
                    reconstruct_completed_purchase(&mut tx, purchase_id, &locked).await?;
                tx.rollback().await?;
                return Ok(completed);
            }
            return Err(RepoError::NotEditable);
        }
        PurchaseStatus::Draft => {}
    }
    let supplier_id = locked.supplier_id.ok_or(RepoError::SupplierRequired)?;
    let items = load_draft_lines(&mut tx, purchase_id).await?;
    let (total, snapshots) = lock_products_and_compute_total(&mut tx, &items).await?;
    let (charges, supplier_name, supplier_lock) =
        resolve_supplier_and_payments(&mut tx, supplier_id, payments_input, on_account, total)
            .await?;

    let ledger_note = format!("Purchase {}", &purchase_id.to_string()[..8]);

    let movement_ids =
        insert_stock_movements(&mut tx, purchase_id, &items, &ledger_note, actor).await?;
    let (doc_number, completed_at) = match close_purchase(
        &mut tx,
        purchase_id,
        total,
        &supplier_name,
        actor,
        note,
        purchase_date,
        external_reference,
        due_date,
        idempotency_key,
    )
    .await
    {
        Ok(closed) => closed,
        Err(RepoError::IdempotencyKeyConflict) => {
            tx.rollback().await?;
            return Err(RepoError::IdempotencyKeyConflict);
        }
        Err(err) => return Err(err),
    };
    if let Some(purchase_order_id) = locked.purchase_order_id {
        convert_linked_purchase_order(&mut tx, purchase_order_id).await?;
    }
    let supplier_prev =
        upsert_product_supplier_costs(&mut tx, supplier_id, purchase_id, completed_at, &items)
            .await?;
    let posted = post_purchase_ledger_entry(
        &mut tx,
        supplier_lock.as_ref(),
        purchase_id,
        total,
        &charges,
        on_account,
        &ledger_note,
        actor,
    )
    .await?;

    let (payment_id, payment_doc_number) = if !charges.is_empty() {
        let journal_entry_id = posted.journal_entry_id.ok_or_else(|| {
            RepoError::Database(sqlx::Error::Protocol(format!(
                "completed purchase {purchase_id} posted tenders without a journal entry"
            )))
        })?;
        let tenders = charges
            .iter()
            .zip(posted.payment_movement_ids.iter())
            .map(|(charge, &journal_line_id)| NewPaymentTender {
                payment_method_id: charge.payment_method_id,
                wallet_id: charge.wallet_id,
                amount: charge.amount,
                journal_line_id,
                reference_number: charge.reference_number.clone(),
                note: charge.note.clone(),
            })
            .collect();
        let recorded = insert_operational_payment(
            &mut tx,
            NewOperationalPayment {
                kind: OperationalPaymentKind::PurchasePayment,
                journal_entry_id,
                customer_id: None,
                supplier_id: Some(supplier_id),
                sale_id: None,
                purchase_id: Some(purchase_id),
                credit_note_id: None,
                purchase_return_id: None,
                expense_id: None,
                payroll_profile_id: None,
                payroll_settlement_id: None,
                note: None,
                created_by: actor,
                tenders,
            },
        )
        .await
        .map_err(map_operational_payment_error)?;
        (Some(recorded.id), Some(recorded.doc_number))
    } else {
        (None, None)
    };

    tx.commit().await?;

    let cost_changes = detect_cost_changes(snapshots, &supplier_prev);

    Ok(CompletedPurchase {
        purchase_id,
        doc_number,
        total,
        movement_ids,
        payment_movement_ids: posted.payment_movement_ids,
        payment_id,
        payment_doc_number,
        credit_applied: posted.credit_applied,
        completed_at,
        cost_changes,
    })
}

#[cfg(test)]
mod settlement_lock_tests {
    use super::*;

    /// A decided on-account charge must carry the lock the credit gate
    /// took; `None` is refused, never skipped. The guard fires before any
    /// statement runs, so the test needs only a live connection, no
    /// fixtures — driving the private pass directly is the honest way to
    /// reach an invariant the public flow cannot express.
    #[sqlx::test]
    async fn a_decided_on_account_charge_without_a_lock_is_refused_not_skipped(pool: sqlx::PgPool) {
        let mut tx = pool.begin().await.unwrap();
        let err = post_purchase_ledger_entry(
            &mut tx,
            None,
            Uuid::now_v7(),
            Decimal::ONE,
            &[],
            Decimal::ONE,
            "Purchase test",
            Uuid::now_v7(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, RepoError::SettlementWithoutLock));
        tx.rollback().await.unwrap();
    }
}

#[cfg(test)]
mod close_guard_tests {
    use super::*;

    async fn seed_actor(pool: &sqlx::PgPool) -> Uuid {
        let actor = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO users (id, username, display_name, email, password_hash, role)
             VALUES ($1, $2, 'Close Guard', $3, '$argon2id$v=19$m=1,t=1,p=1$c2FsdA$aGFzaA', 'owner')",
        )
        .bind(actor)
        .bind(format!("close-guard-{actor}"))
        .bind(format!("close-guard-{actor}@example.com"))
        .execute(pool)
        .await
        .unwrap();
        actor
    }

    /// `close_purchase` repeats the draft guard in its own statement
    /// (issue #255): closing a draft still completes, and closing an
    /// already-closed purchase answers `NotEditable` instead of tripping
    /// the closed-purchases trigger. The public flow cannot express the
    /// second case — `lock_draft` holds `FOR UPDATE` until commit — so
    /// the private close is driven directly, on the same connection.
    #[sqlx::test]
    async fn close_purchase_repeats_the_draft_guard(pool: sqlx::PgPool) {
        let actor = seed_actor(&pool).await;
        let supplier_id = Uuid::now_v7();
        let ledger_account_id = crate::ledger::create_account(
            &mut pool.acquire().await.unwrap(),
            crate::ledger::LedgerAccountKind::SupplierAp,
        )
        .await
        .unwrap();
        sqlx::query("INSERT INTO suppliers (id, name, ledger_account_id) VALUES ($1, 'Close Guard Supplier', $2)")
            .bind(supplier_id)
            .bind(ledger_account_id)
            .execute(&pool)
            .await
            .unwrap();
        let purchase_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO purchases (id, status, supplier_id, created_by)
             VALUES ($1, 'draft', $2, $3)",
        )
        .bind(purchase_id)
        .bind(supplier_id)
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();

        let mut conn = pool.acquire().await.unwrap();
        let (doc_number, _) = close_purchase(
            &mut conn,
            purchase_id,
            Decimal::ONE,
            "Close Guard Supplier",
            actor,
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert!(doc_number > 0);
        let status: String = sqlx::query_scalar("SELECT status::text FROM purchases WHERE id = $1")
            .bind(purchase_id)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert_eq!(status, "completed");

        let err = close_purchase(
            &mut conn,
            purchase_id,
            Decimal::ONE,
            "Close Guard Supplier",
            actor,
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, RepoError::NotEditable),
            "expected NotEditable, got {err:?}"
        );
    }
}
