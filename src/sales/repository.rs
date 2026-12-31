//! Sales persistence.
//!
//! The draft and its items are written in the same transaction that validates
//! stock, as in the stock ledger: separate reads and writes allow the same unit
//! to be sold twice.

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

use super::model::{Sale, SaleItem, SalePayment, SalePaymentInput, SaleStatus};
use crate::catalog::model::StockMovementSource;
use crate::db::violated_constraint;
use crate::ledger::{
    self, JournalEntrySource, JournalEntryType, JournalLineKind, NewAllocation, NewJournalEntry,
    NewJournalLine, SALES_REVENUE_ACCOUNT_ID,
};
use crate::payments::operational::{
    NewOperationalPayment, NewPaymentTender, OperationalPaymentError, OperationalPaymentKind,
    PaymentTextError, insert_operational_payment, normalize_reference_number,
    normalize_tender_note,
};
use crate::payments::repository as payments;

const SALES_IDEMPOTENCY_KEY_UNIQUE: &str = "sales_idempotency_key_unique";

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("sale not found")]
    NotFound,

    #[error("product not found")]
    ProductNotFound,

    #[error("the product {name} is deactivated and cannot be sold")]
    ProductInactive { name: String },

    #[error("the product does not sell stock (it is a service)")]
    ProductDoesNotTrackStock,

    #[error("the product has no price")]
    ProductHasNoPrice,

    #[error("insufficient stock")]
    InsufficientStock {
        product_name: String,
        available: Decimal,
        requested: Decimal,
    },

    #[error("the sale is no longer editable")]
    NotEditable,

    #[error("this idempotency key was already used by another sale")]
    IdempotencyKeyConflict,

    #[error("the sale is empty")]
    EmptySale,

    #[error("the quantity must be greater than zero")]
    QuantityNotPositive,

    #[error("the quantity cannot be negative")]
    QuantityNegative,

    #[error("the quantity has more than 3 decimal places")]
    QuantityPrecision,

    #[error("the quantity exceeds the allowed maximum")]
    QuantityTooLarge,

    #[error("the quantity must be a whole number: this product is measured in {unit}")]
    QuantityNotWhole { unit: String },

    #[error("the sale total exceeds the allowed maximum")]
    TotalTooLarge,

    #[error("the payment amount must be greater than zero")]
    PaymentAmountNotPositive,

    #[error("the payment amount has more than 2 decimal places")]
    PaymentAmountPrecision,

    #[error("the payment amount exceeds the allowed maximum")]
    PaymentAmountTooLarge,

    #[error("the payments do not add up to the sale total")]
    PaymentMismatch {
        total: Decimal,
        paid: Decimal,
        on_account: Decimal,
    },

    #[error("the on-account amount cannot be negative")]
    OnAccountNegative,

    #[error("the on-account amount has more than 2 decimal places")]
    OnAccountPrecision,

    #[error("the on-account amount exceeds the allowed maximum")]
    OnAccountTooLarge,

    #[error("an on-account amount needs a customer on the sale")]
    OnAccountNeedsCustomer,

    #[error("an on-account amount needs an active customer")]
    OnAccountNeedsActiveCustomer,

    #[error("the on-account amount exceeds the {available} the customer still has available")]
    OnAccountExceedsCreditLimit { available: Decimal },

    #[error("the settlement decided an account entry but holds no account lock")]
    SettlementWithoutLock,

    #[error("the customer account is busy, retry")]
    CustomerAccountBusy,

    #[error("the payment method is unknown or inactive")]
    PaymentMethodUnavailable,

    #[error("the customer is deactivated and cannot be attached to a sale")]
    CustomerInactive,

    #[error(transparent)]
    InvalidPaymentText(#[from] PaymentTextError),

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Reuse the operator's open draft, or create a new empty draft without racing
/// against concurrent `open_draft` calls.
///
/// Backed by the `sales_one_open_draft_per_user_idx` partial unique index:
/// when concurrent callers race past the fast-path lookup, `ON CONFLICT ...
/// DO NOTHING` lets one insert win (`reused = false`) while losers reload the
/// winning draft (`reused = true`).
pub async fn open_or_find_draft(pool: &PgPool, user_id: Uuid) -> Result<(Uuid, bool), RepoError> {
    if let Some(existing) = find_open_draft_for_user(pool, user_id).await? {
        return Ok((existing, true));
    }

    for _ in 0..3 {
        let candidate_id = Uuid::now_v7();
        let inserted = sqlx::query_scalar!(
            r#"
            INSERT INTO sales (id, status, created_by)
            VALUES ($1, 'draft', $2)
            ON CONFLICT (created_by) WHERE status = 'draft' DO NOTHING
            RETURNING id
            "#,
            candidate_id,
            user_id,
        )
        .fetch_optional(pool)
        .await?;

        if let Some(id) = inserted {
            return Ok((id, false));
        }

        if let Some(existing) = find_open_draft_for_user(pool, user_id).await? {
            return Ok((existing, true));
        }
    }

    Err(RepoError::Database(sqlx::Error::Protocol(
        "concurrent draft state changed repeatedly while opening sale draft".to_string(),
    )))
}

/// Recalculate the draft total from its items.
///
/// Always recalculated on the server: the client's total is only for display.
/// Returning a browser-calculated total would trust the browser to charge.
/// Runs inside the caller's transaction (which already holds `FOR UPDATE` on
/// the `sales` row) and keeps `AND status = 'draft'` as defense-in-depth.
async fn refresh_total(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    sale_id: Uuid,
) -> Result<Decimal, RepoError> {
    let total = sqlx::query_scalar!(
        r#"
        UPDATE sales
        SET total = COALESCE((
            SELECT SUM(ROUND(quantity * unit_price, 2)) FROM sale_items WHERE sale_id = $1
        ), 0)
        WHERE id = $1 AND status = 'draft'
        RETURNING COALESCE(total, 0) AS "total!"
        "#,
        sale_id
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(RepoError::NotEditable)?;

    Ok(total)
}

/// Add a product to the draft.
///
/// Runs in a transaction that locks the `sales` row `FOR UPDATE` so completion
/// or cancellation cannot commit between the status check and the item write.
/// If already present, ADD the quantity. Uniqueness is guaranteed by the
/// `(sale_id, product_id)` index with `ON CONFLICT`, not a prior read: two
/// concurrent requests from the same cashier (double-clicking "add") must not
/// create two rows.
pub async fn upsert_item(
    pool: &PgPool,
    sale_id: Uuid,
    product_id: Uuid,
    quantity: Decimal,
) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let sale_status = sqlx::query_scalar!(
        r#"SELECT status AS "status: SaleStatus" FROM sales WHERE id = $1 FOR UPDATE"#,
        sale_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if !sale_status.is_editable() {
        return Err(RepoError::NotEditable);
    }

    // Take the product price NOW and freeze it in the item. The joined unit
    // rides along so the whole-quantity rule is judged on the row already
    // loaded here.
    let product = sqlx::query!(
        r#"
        SELECT p.kind AS "kind: crate::catalog::model::ProductKind", p.name, p.sku, p.price, u.code AS "unit_code!", u.allows_fractional AS "unit_allows_fractional!"
        FROM products p
        JOIN product_units u ON u.id = p.unit_id
        WHERE p.id = $1 AND p.is_active = true
        "#,
        product_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::ProductNotFound)?;

    if !product.kind.tracks_stock() {
        return Err(RepoError::ProductDoesNotTrackStock);
    }

    // A product without a price cannot be charged. Reject it here instead of
    // assuming 0, which is what the customer would otherwise be charged.
    let unit_price = product.price.ok_or(RepoError::ProductHasNoPrice)?;

    if quantity <= Decimal::ZERO {
        return Err(RepoError::QuantityNotPositive);
    }
    if quantity.round_dp(3) != quantity {
        return Err(RepoError::QuantityPrecision);
    }
    if quantity > crate::money::MAX_QUANTITY {
        return Err(RepoError::QuantityTooLarge);
    }
    if !product.unit_allows_fractional && !crate::catalog::validation::is_whole(quantity) {
        return Err(RepoError::QuantityNotWhole {
            unit: product.unit_code.clone(),
        });
    }

    // Validate the summed line quantity (`numeric(12, 3)`) and projected sale
    // total (`numeric(14, 2)`) under the `sales FOR UPDATE` lock before writing,
    // turning Postgres `22003` numeric overflows into a typed 422 rejection.
    let existing_items = sqlx::query!(
        r#"
        SELECT product_id, quantity, unit_price
        FROM sale_items
        WHERE sale_id = $1
        "#,
        sale_id
    )
    .fetch_all(&mut *tx)
    .await?;

    let mut found = false;
    let mut projected = Vec::with_capacity(existing_items.len() + 1);
    for item in existing_items {
        if item.product_id == product_id {
            let new_qty = crate::money::checked_add_quantity(item.quantity, quantity)
                .ok_or(RepoError::QuantityTooLarge)?;
            projected.push((new_qty, item.unit_price));
            found = true;
        } else {
            projected.push((item.quantity, item.unit_price));
        }
    }
    if !found {
        projected.push((quantity, unit_price));
    }
    crate::money::checked_document_total(projected).ok_or(RepoError::TotalTooLarge)?;

    sqlx::query!(
        r#"
        INSERT INTO sale_items
            (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        ON CONFLICT (sale_id, product_id) DO UPDATE
        SET quantity = sale_items.quantity + EXCLUDED.quantity,
            product_name = EXCLUDED.product_name,
            sku = EXCLUDED.sku,
            unit_code = EXCLUDED.unit_code
        "#,
        Uuid::now_v7(),
        sale_id,
        product_id,
        product.name,
        product.sku,
        product.unit_code,
        quantity,
        unit_price,
    )
    .execute(&mut *tx)
    .await?;

    refresh_total(&mut tx, sale_id).await?;
    tx.commit().await?;
    Ok(())
}

/// Set an item's quantity. Quantity 0 removes it.
///
/// Locks the `sales` row `FOR UPDATE` in a transaction so completion or
/// cancellation cannot race between the draft check, item mutation, and total
/// recalculation.
pub async fn set_item_quantity(
    pool: &PgPool,
    sale_id: Uuid,
    product_id: Uuid,
    quantity: Decimal,
) -> Result<(), RepoError> {
    if quantity < Decimal::ZERO {
        return Err(RepoError::QuantityNegative);
    }
    if quantity > Decimal::ZERO {
        if quantity.round_dp(3) != quantity {
            return Err(RepoError::QuantityPrecision);
        }
        if quantity > crate::money::MAX_QUANTITY {
            return Err(RepoError::QuantityTooLarge);
        }
    }

    let mut tx = pool.begin().await?;

    let sale_status = sqlx::query_scalar!(
        r#"SELECT status AS "status: SaleStatus" FROM sales WHERE id = $1 FOR UPDATE"#,
        sale_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if !sale_status.is_editable() {
        return Err(RepoError::NotEditable);
    }

    if quantity == Decimal::ZERO {
        sqlx::query!(
            "DELETE FROM sale_items WHERE sale_id = $1 AND product_id = $2",
            sale_id,
            product_id
        )
        .execute(&mut *tx)
        .await?;
    } else {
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
            SELECT product_id, quantity, unit_price
            FROM sale_items
            WHERE sale_id = $1
            "#,
            sale_id
        )
        .fetch_all(&mut *tx)
        .await?;

        let mut found = false;
        let mut projected = Vec::with_capacity(existing_items.len());
        for item in existing_items {
            if item.product_id == product_id {
                projected.push((quantity, item.unit_price));
                found = true;
            } else {
                projected.push((item.quantity, item.unit_price));
            }
        }
        if !found {
            return Err(RepoError::ProductNotFound);
        }
        crate::money::checked_document_total(projected).ok_or(RepoError::TotalTooLarge)?;

        sqlx::query!(
            "UPDATE sale_items SET quantity = $3 WHERE sale_id = $1 AND product_id = $2",
            sale_id,
            product_id,
            quantity
        )
        .execute(&mut *tx)
        .await?;
    }

    refresh_total(&mut tx, sale_id).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn remove_item(pool: &PgPool, sale_id: Uuid, product_id: Uuid) -> Result<(), RepoError> {
    set_item_quantity(pool, sale_id, product_id, Decimal::ZERO).await
}

/// Attach or clear the sale's customer inside a single transaction.
///
/// Locks the `sales` row (`FOR NO KEY UPDATE`) before locking the `customers`
fn add_term_days(base: NaiveDate, days: i32) -> Option<NaiveDate> {
    u64::try_from(days)
        .ok()
        .and_then(|d| base.checked_add_days(chrono::Days::new(d)))
}

/// row (`FOR SHARE`), matching `complete()`'s lock order to prevent deadlocks
/// while serializing against concurrent customer deactivation. Automatically
/// sets `due_date = business_today + customer.payment_term_days` (or clears it
/// to `NULL` when the customer is cleared or has no default term).
pub async fn set_customer(
    pool: &PgPool,
    sale_id: Uuid,
    customer_id: Option<Uuid>,
) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let status = sqlx::query_scalar!(
        r#"SELECT status AS "status: SaleStatus" FROM sales WHERE id = $1 FOR NO KEY UPDATE"#,
        sale_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if !status.is_editable() {
        return Err(RepoError::NotEditable);
    }

    let due_date = if let Some(cid) = customer_id {
        let customer = sqlx::query!(
            r#"SELECT is_active, payment_term_days FROM customers WHERE id = $1 FOR SHARE"#,
            cid
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(RepoError::NotFound)?;

        if !customer.is_active {
            return Err(RepoError::CustomerInactive);
        }

        if let Some(days) = customer.payment_term_days {
            let today = crate::settings::repository::business_today(&mut *tx).await?;
            add_term_days(today, days)
        } else {
            None
        }
    } else {
        None
    };

    sqlx::query!(
        "UPDATE sales SET customer_id = $2, due_date = $3 WHERE id = $1",
        sale_id,
        customer_id,
        due_date,
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

/// Set or clear the payment due date on a draft sale.
pub async fn set_due_date(
    pool: &PgPool,
    sale_id: Uuid,
    due_date: Option<NaiveDate>,
) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;

    let status = sqlx::query_scalar!(
        r#"SELECT status AS "status: SaleStatus" FROM sales WHERE id = $1 FOR NO KEY UPDATE"#,
        sale_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    if !status.is_editable() {
        return Err(RepoError::NotEditable);
    }

    sqlx::query!(
        "UPDATE sales SET due_date = $2 WHERE id = $1",
        sale_id,
        due_date,
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

/// Discard a draft by physically deleting it (its draft line items cascade).
/// Does not touch the stock or accounting ledgers because a draft never did.
pub async fn cancel(pool: &PgPool, sale_id: Uuid) -> Result<(), RepoError> {
    let result = sqlx::query!(
        "DELETE FROM sales WHERE id = $1 AND status = 'draft'",
        sale_id
    )
    .execute(pool)
    .await?;

    if result.rows_affected() == 0 {
        // Either it does not exist, or it was already completed.
        let exists = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM sales WHERE id = $1) AS "exists!""#,
            sale_id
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

pub async fn find_sale(pool: &PgPool, sale_id: Uuid) -> Result<Option<Sale>, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT s.id, s.status AS "status: SaleStatus", s.doc_number, s.total, s.created_by, s.created_at, s.completed_at,
               -- Name precedence: a completed sale carries the frozen snapshot
               -- (non-NULL), which wins; a draft has none yet, so the joined
               -- live name shows and still tracks a rename.
               COALESCE(s.customer_name, c.name) AS "customer_name?",
               -- Tax ID precedence: drafts read the live customer, closed sales
               -- read the frozen snapshot even when it is NULL, so a tax ID
               -- added later never leaks onto a historical sale.
               CASE WHEN s.status = 'draft' THEN c.tax_id ELSE s.customer_tax_id END AS "customer_tax_id?",
                s.customer_id,
                s.due_date,
                u.id AS "operator_id?",
                u.display_name AS "operator_display_name?",
                pay.id AS "payment_id?",
                pay.doc_number AS "payment_doc_number?"
        FROM sales s
        LEFT JOIN customers c ON c.id = s.customer_id
        LEFT JOIN users u ON u.id = COALESCE(s.completed_by, s.created_by)
        LEFT JOIN payments pay ON pay.sale_id = s.id AND pay.kind = 'sale_payment'
        WHERE s.id = $1
        "#,
        sale_id
    )
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else { return Ok(None) };

    let items = sqlx::query!(
        r#"
        SELECT si.id, si.product_id,
               CASE WHEN s.status = 'draft' THEN p.name ELSE si.product_name END AS "product_name!",
               CASE WHEN s.status = 'draft' THEN p.sku ELSE si.sku END AS "product_sku?",
               CASE WHEN s.status = 'draft' THEN u.code ELSE si.unit_code END AS "unit_code!",
               si.quantity, si.unit_price, p.unit_id, u.name AS "unit_name!", u.allows_fractional AS "unit_allows_fractional!"
        FROM sale_items si
        JOIN sales s ON s.id = si.sale_id
        JOIN products p ON p.id = si.product_id
        JOIN product_units u ON u.id = p.unit_id
        WHERE si.sale_id = $1
        ORDER BY si.created_at, si.id
        "#,
        sale_id
    )
    .fetch_all(pool)
    .await?;

    let frozen_total = if row.status == SaleStatus::Completed {
        row.total
    } else {
        None
    };

    // Status and tenders are read in separate statements, so a completion can
    // commit between them. Skipping tenders only when the observed row is a
    // draft keeps a stale draft response from mixing a concurrent completion's
    // tenders while preserving persisted history for every other status.
    let (payments, payment_id, payment_doc_number) = if row.status != SaleStatus::Draft {
        let tenders = sale_payments(pool, &[sale_id])
            .await?
            .remove(&sale_id)
            .unwrap_or_default();
        (tenders, row.payment_id, row.payment_doc_number)
    } else {
        (Vec::new(), None, None)
    };

    Ok(Some(Sale {
        id: row.id,
        status: row.status,
        doc_number: row.doc_number,
        frozen_total,
        created_by: row.created_by,
        created_at: row.created_at,
        completed_at: row.completed_at,
        customer_id: row.customer_id,
        customer_name: row.customer_name,
        customer_tax_id: row.customer_tax_id,
        due_date: row.due_date,
        operator: crate::auth::ActorRef::from_optional(row.operator_id, row.operator_display_name),
        items: items
            .into_iter()
            .map(|i| SaleItem {
                id: i.id,
                product_id: i.product_id,
                product_name: i.product_name,
                product_sku: i.product_sku,
                unit_code: i.unit_code.clone(),
                unit: crate::catalog::model::ProductUnitSummary {
                    id: i.unit_id,
                    code: i.unit_code,
                    name: i.unit_name,
                    allows_fractional: i.unit_allows_fractional,
                },
                quantity: i.quantity,
                unit_price: i.unit_price,
            })
            .collect(),
        payments,
        payment_id,
        payment_doc_number,
    }))
}

/// A user's open draft, if any.
///
/// A cashier has **one** draft at a time: opening another would leave two live
/// carts and stock reserved twice in the cashier's mind.
pub async fn find_open_draft_for_user(
    pool: &PgPool,
    user_id: Uuid,
) -> Result<Option<Uuid>, RepoError> {
    let id = sqlx::query_scalar!(
        r#"
        SELECT id FROM sales
        WHERE status = 'draft' AND created_by = $1
        ORDER BY created_at DESC
        LIMIT 1
        "#,
        user_id
    )
    .fetch_optional(pool)
    .await?;

    Ok(id)
}

/// Tenders collected at checkout for each sale in `sale_ids`, keyed by sale and
/// ordered by `payment_tenders.line_no` (falling back to `journal_lines.line_no`).
///
/// Queries the ledger `cash_leg` lines and `LEFT JOIN`s `payment_tenders` on
/// `journal_line_id` so newly completed sales expose `reference_number` and
/// `note` while any baseline completed sale lacking an operational `payments`
/// header still reports its exact collected tenders and `on_account` balance.
async fn sale_payments(
    pool: &PgPool,
    sale_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<SalePayment>>, RepoError> {
    if sale_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let rows = sqlx::query!(
        r#"
        SELECT je.sale_id AS "sale_id!",
               jl.payment_method_id AS "payment_method_id!",
               pm.name AS "payment_method_name!",
               w.id AS "wallet_id!",
               w.name AS "wallet_name!",
               jl.debit::numeric(20,2) AS "amount!: Decimal",
               pt.reference_number,
               pt.note
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        LEFT JOIN payment_tenders pt ON pt.journal_line_id = jl.id
        JOIN payment_methods pm ON pm.id = jl.payment_method_id
        JOIN wallets w ON w.ledger_account_id = jl.account_id
        WHERE je.entry_type = 'sale_completion'
          AND je.sale_id = ANY($1)
          AND jl.line_kind = 'cash_leg'
          AND jl.payment_method_id IS NOT NULL
        ORDER BY je.sale_id, je.seq, COALESCE(pt.line_no, jl.line_no), jl.line_no
        "#,
        sale_ids
    )
    .fetch_all(pool)
    .await?;

    let mut by_sale: HashMap<Uuid, Vec<SalePayment>> = HashMap::new();
    for row in rows {
        by_sale.entry(row.sale_id).or_default().push(SalePayment {
            payment_method_id: row.payment_method_id,
            payment_method_name: row.payment_method_name,
            wallet_id: row.wallet_id,
            wallet_name: row.wallet_name,
            amount: row.amount,
            reference_number: row.reference_number,
            note: row.note,
        });
    }

    Ok(by_sale)
}

#[derive(Debug)]
pub struct CompletedSale {
    pub sale_id: Uuid,
    pub doc_number: i64,
    pub total: Decimal,
    /// How much of the on-account part the customer's available credit paid
    /// at completion. `on_account - credit_applied` is the debt the sale
    /// actually added.
    pub credit_applied: Decimal,
    pub movement_ids: Vec<Uuid>,
    pub payment_movement_ids: Vec<Uuid>,
    pub payment_id: Option<Uuid>,
    pub payment_doc_number: Option<i64>,
    pub completed_at: DateTime<Utc>,
}

/// One payment resolved against its method: which wallet it pays into, the
/// validated amount, and normalized optional reference/note metadata.
struct ResolvedCharge {
    payment_method_id: Uuid,
    wallet_id: Uuid,
    wallet_account_id: Uuid,
    amount: Decimal,
    reference_number: Option<String>,
    note: Option<String>,
}

/// Check the payments against the total and resolve each one to its wallet.
///
/// Runs inside the sale transaction on purpose: the method and its wallet are
/// read from the same snapshot the charge uses, so a re-pointing committed
/// mid-charge cannot split the money from the total.
async fn resolve_payments(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    payments_input: &[SalePaymentInput],
    on_account: Decimal,
    total: Decimal,
) -> Result<Vec<ResolvedCharge>, RepoError> {
    // No empty-list rejection here on purpose: a zero-total sale (a sample, a
    // warranty replacement) has no money to route, and the sum check below
    // already rejects an empty list whenever there IS something to collect
    // (at the till or on account).
    let mut paid = Decimal::ZERO;
    let mut resolved = Vec::with_capacity(payments_input.len());

    for payment in payments_input {
        let reference_number = normalize_reference_number(payment.reference_number.as_deref())?;
        let note = normalize_tender_note(payment.note.as_deref())?;

        if payment.amount <= Decimal::ZERO {
            return Err(RepoError::PaymentAmountNotPositive);
        }
        // Rejected, not silently rounded: a client that sends 100.005 is asking
        // for something the column cannot hold, and charging it as 100.00 would
        // quietly change the request. Same rule the catalog applies to prices.
        if payment.amount.round_dp(2) != payment.amount {
            return Err(RepoError::PaymentAmountPrecision);
        }
        if payment.amount > crate::money::MAX_AMOUNT {
            return Err(RepoError::PaymentAmountTooLarge);
        }
        paid = crate::money::checked_add_amount(paid, payment.amount)
            .ok_or(RepoError::PaymentAmountTooLarge)?;
        let amount = payment.amount;

        let method = payments::find_method(&mut **tx, payment.payment_method_id)
            .await
            .map_err(map_payment_error)?
            .ok_or(RepoError::PaymentMethodUnavailable)?;

        // A deactivated method or a deactivated wallet accepts no new money.
        if !method.is_active || !method.wallet_is_active {
            return Err(RepoError::PaymentMethodUnavailable);
        }

        resolved.push(ResolvedCharge {
            payment_method_id: method.id,
            wallet_id: method.wallet_id,
            wallet_account_id: method.wallet_account_id,
            amount,
            reference_number,
            note,
        });
    }

    // The completion invariant: what the wallets collect plus what the
    // account takes must equal the total the server computed, exactly.
    // `paid` carries both parts together, so the rejection names the amount
    // the request actually covered; `on_account` travels separately because
    // only a request that used the account may mention it in the message.
    let covered = crate::money::checked_add_amount(paid, on_account)
        .ok_or(RepoError::PaymentAmountTooLarge)?;
    if covered != total {
        return Err(RepoError::PaymentMismatch {
            total,
            paid: covered,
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
            "operational payment write rejected validated sale tenders: {other}"
        ))),
    }
}

/// `authorize_credit` re-runs, under the customer's lock, what this
/// transaction is about to act on. Its typed refusals keep the answers the
/// completion already gives: an inactive customer stays the 422 it has
/// always been, and a limit rejection joins the stock conflict as a 409 that
/// names what is left. The busy lock and database errors pass through.
fn map_authorize_error(err: crate::customer_accounts::repository::RepoError) -> RepoError {
    use crate::customer_accounts::repository::RepoError as AuthorizeError;
    match err {
        AuthorizeError::Database(sql) => RepoError::Database(sql),
        AuthorizeError::CustomerBusy => RepoError::CustomerAccountBusy,
        AuthorizeError::CustomerInactive => RepoError::OnAccountNeedsActiveCustomer,
        AuthorizeError::CreditLimitExceeded { available, .. } => {
            RepoError::OnAccountExceedsCreditLimit { available }
        }
        other => RepoError::Database(sqlx::Error::Protocol(format!(
            "authorize_credit refused a charge the completion had validated: {other}"
        ))),
    }
}

/// `apply_available_credit` spends money this transaction already proved the
/// account holds, on the sale it just charged, within caps it re-derives from
/// the same rows: a guard firing inside it means those caps disagree, which is
/// a bug, so it surfaces as an internal error and the whole completion dies
/// rather than committing a charge its own payment could not cover.
fn map_apply_error(err: crate::customer_accounts::repository::RepoError) -> RepoError {
    use crate::customer_accounts::repository::RepoError as ApplyError;
    match err {
        ApplyError::Database(sql) => RepoError::Database(sql),
        ApplyError::CustomerBusy => RepoError::CustomerAccountBusy,
        ApplyError::CreditApplicationBroken => RepoError::Database(sqlx::Error::Protocol(
            "the credit application disagreed with the ledger's own guards".into(),
        )),
        other => RepoError::Database(sqlx::Error::Protocol(format!(
            "apply_available_credit refused an allocation the completion had validated: {other}"
        ))),
    }
}

/// The account takes debt, it does not give change: a negative amount is a
/// request to mint credit, not a payment. And a third decimal is something
/// `numeric(14,2)` cannot hold — rejected, never rounded, the same rule the
/// payments follow. Checked before anything is read: neither depends on
/// the sale, and rejecting here leaves nothing to roll back.
fn validate_on_account(on_account: Decimal) -> Result<(), RepoError> {
    if on_account < Decimal::ZERO {
        return Err(RepoError::OnAccountNegative);
    }
    if on_account.round_dp(2) != on_account {
        return Err(RepoError::OnAccountPrecision);
    }
    if on_account > crate::money::MAX_AMOUNT {
        return Err(RepoError::OnAccountTooLarge);
    }

    Ok(())
}

/// The sale row as completion locks it: the status decides replay vs fresh
/// completion, and the persisted fields rebuild the response on a keyed retry.
struct LockedSale {
    status: SaleStatus,
    doc_number: Option<i64>,
    customer_id: Option<Uuid>,
    total: Option<Decimal>,
    completed_at: Option<DateTime<Utc>>,
    idempotency_key: Option<String>,
}

/// Lock the sale row and confirm the draft can still be completed. Returns
/// the locked row so completion can tell a fresh draft from a keyed replay.
async fn lock_draft(conn: &mut sqlx::PgConnection, sale_id: Uuid) -> Result<LockedSale, RepoError> {
    let row = sqlx::query!(
        r#"SELECT status AS "status: SaleStatus", doc_number, customer_id, total, completed_at,
                  idempotency_key
           FROM sales WHERE id = $1 FOR UPDATE"#,
        sale_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::NotFound)?;

    Ok(LockedSale {
        status: row.status,
        doc_number: row.doc_number,
        customer_id: row.customer_id,
        total: row.total,
        completed_at: row.completed_at,
        idempotency_key: row.idempotency_key,
    })
}

/// Rebuild the completion response from persisted rows after a keyed retry.
///
/// The persisted sale row owns `total` and `completed_at`; its stock movements
/// and the `sale_completion` journal entry own the IDs. Completion-time
/// `credit_applied` sums only allocations whose source entry predates the
/// sale entry (`source_entry.seq < je.seq`): those are the pre-existing credit
/// sources consumed at checkout, never later receipts or return credits
/// allocated to the same charge line afterwards.
async fn reconstruct_completed_sale(
    conn: &mut sqlx::PgConnection,
    sale_id: Uuid,
    locked: &LockedSale,
) -> Result<CompletedSale, RepoError> {
    let missing = |field: &str| {
        RepoError::Database(sqlx::Error::Protocol(format!(
            "completed sale {sale_id} is missing {field}"
        )))
    };
    let doc_number = locked.doc_number.ok_or_else(|| missing("doc_number"))?;
    let total = locked.total.ok_or_else(|| missing("total"))?;
    let completed_at = locked.completed_at.ok_or_else(|| missing("completed_at"))?;

    let movement_ids: Vec<Uuid> = sqlx::query_scalar!(
        r#"
        SELECT id
        FROM stock_movements
        WHERE sale_id = $1
          AND reason = 'sale'
        ORDER BY product_id ASC, id ASC
        "#,
        sale_id
    )
    .fetch_all(&mut *conn)
    .await?;

    let payment_movement_ids: Vec<Uuid> = sqlx::query_scalar!(
        r#"
        SELECT jl.id
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        WHERE je.sale_id = $1
          AND je.entry_type = 'sale_completion'
          AND jl.line_kind = 'cash_leg'
        ORDER BY je.seq ASC, jl.line_no ASC
        "#,
        sale_id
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
        WHERE je.sale_id = $1
          AND je.entry_type = 'sale_completion'
          AND source_entry.seq < je.seq
        "#,
        sale_id
    )
    .fetch_one(&mut *conn)
    .await?;

    let payment = sqlx::query!(
        r#"
        SELECT id, doc_number
        FROM payments
        WHERE sale_id = $1
          AND kind = 'sale_payment'
        "#,
        sale_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    let (payment_id, payment_doc_number) = payment
        .map(|p| (Some(p.id), Some(p.doc_number)))
        .unwrap_or((None, None));

    Ok(CompletedSale {
        sale_id,
        doc_number,
        total,
        credit_applied,
        movement_ids,
        payment_movement_ids,
        payment_id,
        payment_doc_number,
        completed_at,
    })
}

/// A line of the draft as completion reads it: what to deduct, at the price
/// frozen when the line was added, plus the name `InsufficientStock`
/// reports.
struct DraftLine {
    product_id: Uuid,
    quantity: Decimal,
    unit_price: Decimal,
    name: String,
}

/// The draft's lines in product order, so the product locks below are
/// always acquired sorted by id.
async fn load_draft_lines(
    conn: &mut sqlx::PgConnection,
    sale_id: Uuid,
) -> Result<Vec<DraftLine>, RepoError> {
    let items = sqlx::query!(
        r#"
        SELECT si.product_id, si.quantity, si.unit_price, p.name
        FROM sale_items si
        JOIN products p ON p.id = si.product_id
        WHERE si.sale_id = $1
        ORDER BY si.product_id
        "#,
        sale_id
    )
    .fetch_all(&mut *conn)
    .await?;

    if items.is_empty() {
        return Err(RepoError::EmptySale);
    }

    Ok(items
        .into_iter()
        .map(|item| DraftLine {
            product_id: item.product_id,
            quantity: item.quantity,
            unit_price: item.unit_price,
            name: item.name,
        })
        .collect())
}

/// Pass 1: lock each product, check stock and compute the total. Nothing is
/// written yet, so a rejected payment leaves no trace at all. When the store
/// allows selling without stock, the check is skipped and the balance may go
/// negative; the product locks still serialize concurrent sales.
async fn lock_products_and_check_stock(
    conn: &mut sqlx::PgConnection,
    items: &[DraftLine],
    allow_out_of_stock_sales: bool,
) -> Result<(Decimal, HashMap<Uuid, Option<Decimal>>), RepoError> {
    let mut total = Decimal::ZERO;
    let mut unit_costs: HashMap<Uuid, Option<Decimal>> = HashMap::with_capacity(items.len());

    for item in items {
        // Lock the product row: serialize concurrent outflows for this product,
        // as in the stock ledger. The lock also freezes the product's active
        // state and cost snapshot for the rest of the completion transaction.
        let product = sqlx::query!(
            r#"
            SELECT is_active, cost, name
            FROM products
            WHERE id = $1
            FOR UPDATE
            "#,
            item.product_id
        )
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(RepoError::ProductNotFound)?;

        if !product.is_active {
            return Err(RepoError::ProductInactive { name: product.name });
        }
        unit_costs.insert(item.product_id, product.cost);

        let available: Decimal = sqlx::query_scalar!(
            r#"
            SELECT COALESCE(SUM(signed_quantity), 0) AS "stock!"
            FROM stock_movements
            WHERE product_id = $1
            "#,
            item.product_id
        )
        .fetch_one(&mut *conn)
        .await?;

        if !allow_out_of_stock_sales && available < item.quantity {
            return Err(RepoError::InsufficientStock {
                product_name: item.name.clone(),
                available,
                requested: item.quantity,
            });
        }

        let subtotal = crate::money::checked_line_subtotal(item.quantity, item.unit_price)
            .ok_or(RepoError::TotalTooLarge)?;
        total =
            crate::money::checked_add_amount(total, subtotal).ok_or(RepoError::TotalTooLarge)?;
    }

    Ok((total, unit_costs))
}

/// Acquire the customer's advisory lock whenever a registered customer
/// completes a positive-total sale (Option A), and run the credit gate
/// (`is_active` + `credit_limit`) whenever `on_account > 0`.
async fn lock_and_authorize_customer(
    conn: &mut sqlx::PgConnection,
    customer_id: Option<Uuid>,
    total: Decimal,
    on_account: Decimal,
) -> Result<Option<crate::customer_accounts::repository::CustomerLock>, RepoError> {
    if on_account > Decimal::ZERO {
        let customer_id = customer_id.ok_or(RepoError::OnAccountNeedsCustomer)?;
        let lock = crate::customer_accounts::repository::lock_customer(&mut *conn, customer_id)
            .await
            .map_err(map_authorize_error)?;
        crate::customer_accounts::repository::authorize_credit(&mut *conn, &lock, on_account)
            .await
            .map_err(map_authorize_error)?;
        Ok(Some(lock))
    } else if total > Decimal::ZERO
        && let Some(customer_id) = customer_id
    {
        let lock = crate::customer_accounts::repository::lock_customer(&mut *conn, customer_id)
            .await
            .map_err(map_authorize_error)?;
        Ok(Some(lock))
    } else {
        Ok(None)
    }
}

/// Pass 2: the stock movements. This ledger is the ONLY thing that deducts:
/// the `sales` table has no stock column.
async fn insert_stock_movements(
    conn: &mut sqlx::PgConnection,
    sale_id: Uuid,
    items: &[DraftLine],
    unit_costs: &HashMap<Uuid, Option<Decimal>>,
    note: &str,
    actor: Uuid,
) -> Result<Vec<Uuid>, RepoError> {
    let mut movement_ids = Vec::with_capacity(items.len());
    let source = StockMovementSource::Sale(sale_id);
    for item in items {
        // The stock movement is the ONLY thing that deducts: the `sales` table
        // has no stock column, and the ledger remains the source of truth.
        let movement_id = Uuid::now_v7();
        let unit_cost = unit_costs.get(&item.product_id).copied().flatten();
        sqlx::query!(
            r#"
            INSERT INTO stock_movements
                (id, product_id, reason, quantity, unit_cost, note, created_by,
                 sale_id, purchase_id, credit_note_id, purchase_return_id)
            VALUES ($1, $2, 'sale', $3, $4, $5, $6, $7, $8, $9, $10)
            "#,
            movement_id,
            item.product_id,
            item.quantity,
            unit_cost,
            Some(note),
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
struct PostedSaleLedger {
    journal_entry_id: Option<Uuid>,
    payment_movement_ids: Vec<Uuid>,
    credit_applied: Decimal,
}

/// Post the balanced double-entry journal entry for a completed sale under
/// Option A (ADR 0015), allocate upfront payments to the AR charge, and
/// auto-apply pre-existing customer credit to any remaining `on_account` debt.
#[allow(clippy::too_many_arguments)]
async fn post_sale_ledger_entry(
    conn: &mut sqlx::PgConnection,
    customer_lock: Option<&crate::customer_accounts::repository::CustomerLock>,
    sale_id: Uuid,
    total: Decimal,
    charges: &[ResolvedCharge],
    on_account: Decimal,
    note: &str,
    actor: Uuid,
) -> Result<PostedSaleLedger, RepoError> {
    if on_account > Decimal::ZERO && customer_lock.is_none() {
        return Err(RepoError::SettlementWithoutLock);
    }
    if total <= Decimal::ZERO {
        return Ok(PostedSaleLedger {
            journal_entry_id: None,
            payment_movement_ids: Vec::new(),
            credit_applied: Decimal::ZERO,
        });
    }

    let entry_id = Uuid::now_v7();
    let mut payment_movement_ids = Vec::with_capacity(charges.len());

    if let Some(lock) = customer_lock {
        let charge_line = NewJournalLine::debit(lock.account_id(), JournalLineKind::Charge, total);
        let charge_line_id = charge_line.id;
        let revenue_line =
            NewJournalLine::credit(SALES_REVENUE_ACCOUNT_ID, JournalLineKind::RevenueLeg, total);

        let mut lines = Vec::with_capacity(2 + charges.len() * 2);
        lines.push(charge_line);
        lines.push(revenue_line);

        let mut allocs = Vec::with_capacity(charges.len());
        for charge in charges {
            let cash_line = NewJournalLine::debit(
                charge.wallet_account_id,
                JournalLineKind::CashLeg,
                charge.amount,
            )
            .with_payment_method(Some(charge.payment_method_id));
            let payment_line =
                NewJournalLine::credit(lock.account_id(), JournalLineKind::Payment, charge.amount)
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
                entry_type: JournalEntryType::SaleCompletion,
                source: JournalEntrySource::Sale(sale_id),
                reverses_entry_id: None,
                idempotency_scope: None,
                idempotency_key: None,
                idempotency_hash: None,
                note: Some(note),
                created_by: actor,
                lines,
            },
        )
        .await?;

        ledger::insert_allocations(&mut *conn, &allocs).await?;

        let credit_applied = if on_account > Decimal::ZERO {
            crate::customer_accounts::repository::apply_available_credit(
                &mut *conn,
                lock,
                charge_line_id,
                on_account,
            )
            .await
            .map_err(map_apply_error)?
        } else {
            Decimal::ZERO
        };

        Ok(PostedSaleLedger {
            journal_entry_id: Some(entry_id),
            payment_movement_ids,
            credit_applied,
        })
    } else {
        // Anonymous walk-in sale: Dr Wallet(cash_leg) / Cr SalesRevenue(revenue_leg).
        let mut lines = Vec::with_capacity(charges.len() + 1);
        for charge in charges {
            let cash_line = NewJournalLine::debit(
                charge.wallet_account_id,
                JournalLineKind::CashLeg,
                charge.amount,
            )
            .with_payment_method(Some(charge.payment_method_id));
            payment_movement_ids.push(cash_line.id);
            lines.push(cash_line);
        }
        lines.push(NewJournalLine::credit(
            SALES_REVENUE_ACCOUNT_ID,
            JournalLineKind::RevenueLeg,
            total,
        ));

        ledger::post_entry(
            &mut *conn,
            NewJournalEntry {
                id: entry_id,
                entry_type: JournalEntryType::SaleCompletion,
                source: JournalEntrySource::Sale(sale_id),
                reverses_entry_id: None,
                idempotency_scope: None,
                idempotency_key: None,
                idempotency_hash: None,
                note: Some(note),
                created_by: actor,
                lines,
            },
        )
        .await?;

        Ok(PostedSaleLedger {
            journal_entry_id: Some(entry_id),
            payment_movement_ids,
            credit_applied: Decimal::ZERO,
        })
    }
}

/// Refresh each line's product snapshot from the locked live catalog rows
/// before the sale closes. `sales_closed_are_immutable` / `sale_items`
/// triggers reject editing a closed sale's lines, so the snapshot must be
/// written while the parent is still a draft, and the statement repeats the
/// `s.status = 'draft'` guard so a non-draft sale matches zero rows and lets
/// `close_sale` return `NotEditable` cleanly.
async fn freeze_item_snapshots(
    conn: &mut sqlx::PgConnection,
    sale_id: Uuid,
) -> Result<(), RepoError> {
    sqlx::query!(
        r#"
        UPDATE sale_items si
        SET product_name = p.name,
            sku = p.sku,
            unit_code = u.code
        FROM sales s, products p
        JOIN product_units u ON u.id = p.unit_id
        WHERE si.sale_id = $1
          AND s.id = si.sale_id
          AND s.status = 'draft'
          AND p.id = si.product_id
        "#,
        sale_id
    )
    .execute(&mut *conn)
    .await?;

    Ok(())
}

/// Close the sale: the status flip, the frozen total and the customer
/// name/tax-ID snapshots are one statement, so they commit together. The
/// statement repeats the draft guard (`AND status = 'draft'`): a sale closed
/// after `lock_draft` read it answers `NotEditable` here instead of tripping
/// the closed-sales trigger, which stays the last line of defence.
async fn close_sale(
    conn: &mut sqlx::PgConnection,
    sale_id: Uuid,
    total: Decimal,
    actor: Uuid,
    due_date: Option<Option<NaiveDate>>,
    idempotency_key: Option<&str>,
) -> Result<(i64, DateTime<Utc>), RepoError> {
    let (replace_due_date, due_date_value) = match due_date {
        Some(value) => (true, value),
        None => (false, None),
    };

    freeze_item_snapshots(conn, sale_id).await?;

    let closed = sqlx::query!(
        r#"
        UPDATE sales
        SET status = 'completed',
            doc_number = nextval('public.sales_doc_number_seq'),
            total = $2, completed_by = $3, completed_at = now(),
            idempotency_key = $6,
            -- Freeze the customer name and tax ID in the SAME statement that
            -- closes the sale: the snapshots and the status flip commit
            -- together, so a rename or tax-ID edit racing the checkout cannot
            -- slip in between. A sale without a customer stays NULL (the
            -- subquery matches no row), and a customer deactivated after the
            -- attach does NOT block the sale: the goods already left, and the
            -- snapshots are still taken.
            customer_name = (SELECT name FROM customers WHERE id = sales.customer_id),
            customer_tax_id = (SELECT tax_id FROM customers WHERE id = sales.customer_id),
            due_date = CASE WHEN $4::boolean THEN $5::date ELSE due_date END
        WHERE id = $1 AND status = 'draft'
        RETURNING doc_number AS "doc_number!", completed_at AS "completed_at!"
        "#,
        sale_id,
        total,
        actor,
        replace_due_date,
        due_date_value,
        idempotency_key,
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(|err| {
        if violated_constraint(&err) == Some(SALES_IDEMPOTENCY_KEY_UNIQUE) {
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
            let exists = sqlx::query_scalar!("SELECT 1::bool FROM sales WHERE id = $1", sale_id)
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

/// Complete the sale: validate stock, write movements, charge the account
/// part and close it.
///
/// All in ONE transaction with `SELECT ... FOR UPDATE` per product. This is the
/// same discipline as `record_movement`: otherwise two registers can sell the
/// last unit at the same time.
///
/// `on_account` is the part of the total charged to the customer's account
/// instead of the wallets: zero for an ordinary cash sale, at most the total,
/// and written as one `sale_charge` in the customer's ledger inside this same
/// transaction.
pub async fn complete(
    pool: &PgPool,
    sale_id: Uuid,
    actor: Uuid,
    payments_input: &[SalePaymentInput],
    on_account: Decimal,
    due_date: Option<Option<NaiveDate>>,
) -> Result<CompletedSale, RepoError> {
    complete_with_idempotency(
        pool,
        sale_id,
        actor,
        payments_input,
        on_account,
        due_date,
        None,
    )
    .await
}

/// Complete the sale with an optional idempotency key.
///
/// A completed sale carrying the same key is replayed from its persisted rows
/// (the lock transaction rolls back with no second write); a completed sale
/// without a matching key stays `NotEditable`; a key already owned by another
/// completed sale maps the partial unique index violation to
/// [`RepoError::IdempotencyKeyConflict`], rolling back the whole transaction.
#[allow(clippy::too_many_arguments)]
pub async fn complete_with_idempotency(
    pool: &PgPool,
    sale_id: Uuid,
    actor: Uuid,
    payments_input: &[SalePaymentInput],
    on_account: Decimal,
    due_date: Option<Option<NaiveDate>>,
    idempotency_key: Option<&str>,
) -> Result<CompletedSale, RepoError> {
    let mut tx = pool.begin().await?;

    let locked = lock_draft(&mut tx, sale_id).await?;
    match locked.status {
        SaleStatus::Completed => {
            if let (Some(requested), Some(stored)) =
                (idempotency_key, locked.idempotency_key.as_deref())
                && requested == stored
            {
                let completed = reconstruct_completed_sale(&mut tx, sale_id, &locked).await?;
                tx.rollback().await?;
                return Ok(completed);
            }
            return Err(RepoError::NotEditable);
        }
        SaleStatus::Draft => {}
    }
    validate_on_account(on_account)?;
    let customer_id = locked.customer_id;
    let items = load_draft_lines(&mut tx, sale_id).await?;
    // Read inside the transaction: the sale completes under the policy in
    // force at completion, not when the draft was opened.
    let allow_out_of_stock_sales = crate::settings::repository::get(&mut *tx)
        .await?
        .allow_out_of_stock_sales;
    let (total, unit_costs) =
        lock_products_and_check_stock(&mut tx, &items, allow_out_of_stock_sales).await?;

    // The money must add up to the total the server computed — the wallets'
    // part plus the account's part — and every method must still be usable.
    // Checked before any write.
    let charges = resolve_payments(&mut tx, payments_input, on_account, total).await?;

    let customer_lock =
        lock_and_authorize_customer(&mut tx, customer_id, total, on_account).await?;

    let note = format!("Sale {}", &sale_id.to_string()[..8]);

    let movement_ids =
        insert_stock_movements(&mut tx, sale_id, &items, &unit_costs, &note, actor).await?;
    let (doc_number, completed_at) =
        match close_sale(&mut tx, sale_id, total, actor, due_date, idempotency_key).await {
            Ok(closed) => closed,
            Err(RepoError::IdempotencyKeyConflict) => {
                tx.rollback().await?;
                return Err(RepoError::IdempotencyKeyConflict);
            }
            Err(err) => return Err(err),
        };
    let posted = post_sale_ledger_entry(
        &mut tx,
        customer_lock.as_ref(),
        sale_id,
        total,
        &charges,
        on_account,
        &note,
        actor,
    )
    .await?;

    let (payment_id, payment_doc_number) = if !charges.is_empty() {
        let journal_entry_id = posted.journal_entry_id.ok_or_else(|| {
            RepoError::Database(sqlx::Error::Protocol(format!(
                "completed sale {sale_id} posted tenders without a journal entry"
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
                kind: OperationalPaymentKind::SalePayment,
                journal_entry_id,
                customer_id,
                supplier_id: None,
                sale_id: Some(sale_id),
                purchase_id: None,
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

    Ok(CompletedSale {
        sale_id,
        doc_number,
        total,
        credit_applied: posted.credit_applied,
        movement_ids,
        payment_movement_ids: posted.payment_movement_ids,
        payment_id,
        payment_doc_number,
        completed_at,
    })
}

/// Completed sales, most recent first, plus the total number of completed
/// sales.
///
/// Items are fetched for every sale on the page in one `ANY($1)` query and
/// re-assembled in memory: a per-row `find_sale` would cost `1 + 2N` queries.
/// Completed sales and their lines are immutable, so the two statements stay
/// consistent without holding a snapshot transaction.
pub async fn list_completed(
    pool: &PgPool,
    limit: i64,
    offset: i64,
) -> Result<(Vec<Sale>, i64), RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT s.id, s.status AS "status: SaleStatus", s.doc_number, s.total, s.created_by,
               s.created_at, s.completed_at,
               COALESCE(s.customer_name, c.name) AS "customer_name?",
               CASE WHEN s.status = 'draft' THEN c.tax_id ELSE s.customer_tax_id END AS "customer_tax_id?",
                s.customer_id,
                s.due_date,
                u.id AS "operator_id?",
                u.display_name AS "operator_display_name?",
                pay.id AS "payment_id?",
                pay.doc_number AS "payment_doc_number?",
                COUNT(*) OVER () AS "row_total!"
        FROM sales s
        LEFT JOIN customers c ON c.id = s.customer_id
        LEFT JOIN users u ON u.id = COALESCE(s.completed_by, s.created_by)
        LEFT JOIN payments pay ON pay.sale_id = s.id AND pay.kind = 'sale_payment'
        WHERE s.status = 'completed'
        ORDER BY s.completed_at DESC, s.id DESC
        LIMIT $1 OFFSET $2
        "#,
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
        SELECT si.id, si.sale_id, si.product_id,
               CASE WHEN s.status = 'draft' THEN p.name ELSE si.product_name END AS "product_name!",
               CASE WHEN s.status = 'draft' THEN p.sku ELSE si.sku END AS "product_sku?",
               CASE WHEN s.status = 'draft' THEN u.code ELSE si.unit_code END AS "unit_code!",
               si.quantity, si.unit_price, p.unit_id, u.name AS "unit_name!", u.allows_fractional AS "unit_allows_fractional!"
        FROM sale_items si
        JOIN sales s ON s.id = si.sale_id
        JOIN products p ON p.id = si.product_id
        JOIN product_units u ON u.id = p.unit_id
        WHERE si.sale_id = ANY($1)
        ORDER BY si.created_at, si.id
        "#,
        &ids
    )
    .fetch_all(pool)
    .await?;

    let mut payments_by_sale = sale_payments(pool, &ids).await?;

    let mut items_by_sale: HashMap<Uuid, Vec<SaleItem>> = HashMap::new();
    for item in item_rows {
        items_by_sale
            .entry(item.sale_id)
            .or_default()
            .push(SaleItem {
                id: item.id,
                product_id: item.product_id,
                product_name: item.product_name,
                product_sku: item.product_sku,
                unit_code: item.unit_code.clone(),
                unit: crate::catalog::model::ProductUnitSummary {
                    id: item.unit_id,
                    code: item.unit_code,
                    name: item.unit_name,
                    allows_fractional: item.unit_allows_fractional,
                },
                quantity: item.quantity,
                unit_price: item.unit_price,
            });
    }

    let sales = rows
        .into_iter()
        .map(|row| Sale {
            id: row.id,
            status: row.status,
            doc_number: row.doc_number,
            items: items_by_sale.remove(&row.id).unwrap_or_default(),
            frozen_total: if row.status == SaleStatus::Completed {
                row.total
            } else {
                None
            },
            created_by: row.created_by,
            created_at: row.created_at,
            completed_at: row.completed_at,
            customer_id: row.customer_id,
            customer_name: row.customer_name,
            customer_tax_id: row.customer_tax_id,
            due_date: row.due_date,
            operator: crate::auth::ActorRef::from_optional(
                row.operator_id,
                row.operator_display_name,
            ),
            payments: payments_by_sale.remove(&row.id).unwrap_or_default(),
            payment_id: row.payment_id,
            payment_doc_number: row.payment_doc_number,
        })
        .collect();

    Ok((sales, total))
}

/// Total number of completed sales.
///
/// `list_completed` reports the count in each row, so this only runs when the
/// requested page is past the end and the window query returns nothing.
pub async fn count_completed(pool: &PgPool) -> Result<i64, RepoError> {
    let count =
        sqlx::query_scalar!(r#"SELECT COUNT(*) AS "count!" FROM sales WHERE status = 'completed'"#)
            .fetch_one(pool)
            .await?;

    Ok(count)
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
        let err = post_sale_ledger_entry(
            &mut tx,
            None,
            Uuid::now_v7(),
            Decimal::ONE,
            &[],
            Decimal::ONE,
            "Sale test",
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

    /// `close_sale` repeats the draft guard in its own statement (issue
    /// #255): closing a draft still completes, and closing an
    /// already-closed sale answers `NotEditable` instead of tripping the
    /// closed-sales trigger. The public flow cannot express the second
    /// case — `lock_draft` holds `FOR UPDATE` until commit — so the
    /// private close is driven directly, on the same connection.
    #[sqlx::test]
    async fn close_sale_repeats_the_draft_guard(pool: sqlx::PgPool) {
        let actor = seed_actor(&pool).await;
        let sale_id = Uuid::now_v7();
        sqlx::query("INSERT INTO sales (id, status, created_by) VALUES ($1, 'draft', $2)")
            .bind(sale_id)
            .bind(actor)
            .execute(&pool)
            .await
            .unwrap();

        let mut conn = pool.acquire().await.unwrap();
        let (doc_number, _) = close_sale(&mut conn, sale_id, Decimal::ONE, actor, None, None)
            .await
            .unwrap();
        assert!(doc_number > 0);
        let status: String = sqlx::query_scalar("SELECT status::text FROM sales WHERE id = $1")
            .bind(sale_id)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert_eq!(status, "completed");

        let err = close_sale(&mut conn, sale_id, Decimal::ONE, actor, None, None)
            .await
            .unwrap_err();
        assert!(
            matches!(err, RepoError::NotEditable),
            "expected NotEditable, got {err:?}"
        );
    }
}
