//! Purchase-return data access and atomic transaction orchestration.
//!
//! Global lock ordering matches `purchases::complete` to guarantee deadlock
//! freedom across concurrent completions, returns, supplier payments, credit
//! refunds, sales, and deactivations:
//!
//! 1. `purchases FOR NO KEY UPDATE` — deliberately not `FOR UPDATE`: it must
//!    stay compatible with the `FOR KEY SHARE` lock a concurrent
//!    `supplier_accounts::record_payment` takes on the purchase while holding
//!    the supplier advisory lock, which the stronger mode would deadlock with
//!    (`Lock 1` below carries the full reasoning)
//! 2. `products FOR UPDATE` (ordered by `product_id ASC`)
//! 3. Supplier advisory lock (`hashtextextended(supplier_id::text, 1)`, 5s timeout)
//! 4. The supplier-account entries under that lock's proof
//!    (`record_purchase_return` / `record_purchase_return_credit`), which
//!    never re-take the advisory lock and never lock the `suppliers` row.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

use super::model::{
    CreatedPurchaseReturn, PurchaseReturn, PurchaseReturnDetail, PurchaseReturnItem,
    PurchaseReturnRefund, ReturnLine, ReturnableLine, SurplusMode, split_remaining_capacity,
};
use crate::catalog::model::{MovementReason, StockMovementSource};
use crate::db::violated_constraint;
use crate::ledger::{
    self, JournalEntrySource, JournalEntryType, JournalLineKind, NewAllocation, NewJournalEntry,
    NewJournalLine, PURCHASES_COST_ACCOUNT_ID, RefundableTender,
};
use crate::payments::operational::{
    NewOperationalPayment, NewPaymentTender, OperationalPaymentError, OperationalPaymentKind,
    insert_operational_payment,
};
use crate::purchases::model::PurchaseStatus;
use crate::supplier_accounts::repository as supplier_accounts;

const IDEMPOTENCY_KEY_UNIQUE: &str = "purchase_returns_purchase_idempotency_key_unique";

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("purchase not found")]
    PurchaseNotFound,

    #[error("the purchase is not completed")]
    PurchaseNotReturnable,

    #[error("the supplier account is busy, retry")]
    SupplierBusy,

    #[error("cannot leave credit on account for an inactive supplier")]
    SupplierInactive,

    #[error("the product {product_id} is not a line of this purchase")]
    ProductNotInPurchase { product_id: Uuid },

    #[error("the quantity must be a whole number: this product is measured in {unit}")]
    QuantityNotWhole { unit: String },

    #[error("cannot return {requested} of {product_name}: only {available} left to return")]
    ExceedsReturnable {
        product_name: String,
        available: Decimal,
        requested: Decimal,
    },

    #[error("insufficient stock for {product_name}: available {available}, requested {requested}")]
    InsufficientStock {
        product_name: String,
        available: Decimal,
        requested: Decimal,
    },

    #[error("a completed purchase has no stored total")]
    PurchaseTotalMissing,

    #[error("a completed purchase has no linked supplier")]
    PurchaseSupplierMissing,

    #[error("the purchase return total exceeds the allowed maximum")]
    TotalTooLarge,

    #[error(
        "the returns add up to {:.2} for a purchase of {:.2}: only {:.2} is left to return",
        already_returned.saturating_add(*requested),
        purchase_total,
        purchase_total.saturating_sub(*already_returned)
    )]
    ReturnExceedsPurchase {
        purchase_total: Decimal,
        already_returned: Decimal,
        requested: Decimal,
    },

    #[error(
        "cannot refund {:.2} to wallets: only {:.2} remains refundable from wallet payments on this purchase (use supplier_credit instead)",
        requested,
        available
    )]
    InsufficientWalletRefundCapacity {
        requested: Decimal,
        available: Decimal,
    },

    #[error("the return from a concurrent create is no longer available")]
    ConcurrentReplayMissing,

    #[error(
        "the wallet refund split did not add up to the surplus: surplus {surplus}, refunded {refunded}"
    )]
    RefundDoesNotAddUp { surplus: Decimal, refunded: Decimal },

    /// A settlement that decided a supplier-account write must carry the
    /// lock that serializes it. Reaching this is a broken invariant, not a
    /// client error: skipping the write would silently drop a decided
    /// ledger entry, and an append-only ledger can never audit back an
    /// entry that was never written.
    #[error("the settlement decided an account entry but holds no account lock")]
    SettlementWithoutLock,

    #[error(transparent)]
    Wallet(#[from] crate::payments::repository::RepoError),

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

pub struct NewPurchaseReturn<'a> {
    pub purchase_id: Uuid,
    /// Trimmed and non-empty when present; `None` records no reason.
    pub reason: Option<&'a str>,
    pub lines: &'a [ReturnLine],
    pub surplus_mode: SurplusMode,
    pub created_by: Uuid,
    pub idempotency_key: Option<&'a str>,
}

/// Summary returned by `GET /api/v1/purchases/{id}/returns`.
#[derive(Debug)]
pub struct PurchaseReturnsSummary {
    pub purchase_id: Uuid,
    pub purchase_doc_number: Option<i64>,
    pub purchase_status: PurchaseStatus,
    pub supplier_id: Option<Uuid>,
    pub supplier_name: Option<String>,
    /// Supplier tax ID snapshot frozen on the parent completed purchase.
    pub supplier_tax_id: Option<String>,
    pub purchase_total: Decimal,
    pub returned_total: Decimal,
    pub returnable_total: Decimal,
    pub purchase_outstanding: Decimal,
    pub wallet_refundable_capacity: Decimal,
    pub lines: Vec<ReturnableLine>,
    pub returns: Vec<PurchaseReturnDetail>,
}

struct StoredReturn {
    id: Uuid,
    doc_number: i64,
    purchase_id: Uuid,
    total: Decimal,
    surplus_mode: SurplusMode,
    reason: Option<String>,
    payment_id: Option<Uuid>,
    payment_doc_number: Option<i64>,
    is_reversed: bool,
    reversal_entry_id: Option<Uuid>,
    reversed_at: Option<DateTime<Utc>>,
    reversal_reason: Option<String>,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    operator: Option<crate::auth::ActorRef>,
}

fn map_account_error(err: supplier_accounts::RepoError) -> RepoError {
    match err {
        supplier_accounts::RepoError::SupplierBusy => RepoError::SupplierBusy,
        supplier_accounts::RepoError::SupplierInactive => RepoError::SupplierInactive,
        supplier_accounts::RepoError::Database(sql) => RepoError::Database(sql),
        other => RepoError::Database(sqlx::Error::Protocol(format!(
            "the supplier account refused a purchase return this transaction had validated: {other}"
        ))),
    }
}

fn map_operational_payment_error(err: OperationalPaymentError) -> RepoError {
    match err {
        OperationalPaymentError::Database(sql) => RepoError::Database(sql),
        other => RepoError::Database(sqlx::Error::Protocol(format!(
            "operational payment insert failed for validated purchase return refund: {other}"
        ))),
    }
}

/// Lines of the purchase with cumulative already-returned quantities.
pub async fn returnable_lines<'e, E>(
    executor: E,
    purchase_id: Uuid,
) -> Result<Vec<ReturnableLine>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let rows = sqlx::query!(
        r#"
        SELECT pi.id AS purchase_item_id,
               pi.product_id,
               pi.product_name AS "product_name!",
               pi.sku AS "product_sku?",
               pi.quantity,
               pi.unit_cost,
               pi.unit_code AS "unit_code!",
               u.allows_fractional AS "unit_allows_fractional!",
               COALESCE((
                   SELECT SUM(pri.quantity)
                   FROM purchase_return_items pri
                   WHERE pri.purchase_item_id = pi.id
                     AND NOT EXISTS (
                         SELECT 1
                         FROM journal_entries je
                         JOIN journal_entries rev ON rev.reverses_entry_id = je.id
                         WHERE je.purchase_return_id = pri.purchase_return_id
                           AND je.entry_type = 'purchase_return'
                     )
               ), 0) AS "returned_quantity!: Decimal"
        FROM purchase_items pi
        JOIN products p ON p.id = pi.product_id
        JOIN product_units u ON u.id = p.unit_id
        WHERE pi.purchase_id = $1
        ORDER BY pi.created_at, pi.id
        "#,
        purchase_id
    )
    .fetch_all(executor)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| ReturnableLine {
            purchase_item_id: row.purchase_item_id,
            product_id: row.product_id,
            product_name: row.product_name,
            product_sku: row.product_sku,
            quantity: row.quantity,
            unit_cost: row.unit_cost,
            returned_quantity: row.returned_quantity,
            unit_code: row.unit_code,
            unit_allows_fractional: row.unit_allows_fractional,
        })
        .collect())
}

/// Remaining cash-refundable capacity per `(wallet_id, payment_method_id)` for
/// this purchase under Option A: `payment` lines allocated to the purchase's
/// AP `charge` line (upfront and drawer payments alike), minus prior `cash_leg`
/// refunds on purchase returns of this purchase.
async fn remaining_tenders(
    conn: &mut sqlx::PgConnection,
    purchase_id: Uuid,
) -> Result<Vec<RefundableTender>, RepoError> {
    let return_ids: Vec<Uuid> = sqlx::query_scalar!(
        r#"
        SELECT pr.id
        FROM purchase_returns pr
        WHERE pr.purchase_id = $1
          AND NOT EXISTS (
              SELECT 1
              FROM journal_entries je
              JOIN journal_entries rev ON rev.reverses_entry_id = je.id
              WHERE je.purchase_return_id = pr.id
                AND je.entry_type = 'purchase_return'
          )
        "#,
        purchase_id
    )
    .fetch_all(&mut *conn)
    .await?;

    let charge_line_id: Option<Uuid> = sqlx::query_scalar!(
        r#"
        SELECT jl.id
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        WHERE jl.line_kind = 'charge'
          AND je.purchase_id = $1
          AND jl.credit > 0
        "#,
        purchase_id
    )
    .fetch_optional(&mut *conn)
    .await?;

    let Some(charge_line_id) = charge_line_id else {
        return Ok(Vec::new());
    };
    Ok(ledger::allocated_tenders_for_charge(
        &mut *conn,
        charge_line_id,
        ledger::ReturnDocumentKind::PurchaseReturn,
        &return_ids,
    )
    .await?)
}

async fn return_rows<'e, E>(
    executor: E,
    purchase_id: Uuid,
    idempotency_key: Option<&str>,
) -> Result<Vec<StoredReturn>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let rows: Vec<StoredReturn> = if let Some(key) = idempotency_key {
        sqlx::query!(
            r#"
            SELECT pr.id,
                   pr.doc_number,
                   pr.purchase_id,
                   pr.total,
                   pr.surplus_mode AS "surplus_mode: SurplusMode",
                   pr.reason,
                   p.id AS "payment_id?",
                   p.doc_number AS "payment_doc_number?",
                   (rev.id IS NOT NULL) AS "is_reversed!",
                   rev.id AS "reversal_entry_id?",
                   rev.posted_at AS "reversed_at?",
                   rev.note AS "reversal_reason?",
                   pr.created_by,
                   pr.created_at AS "created_at!",
                   u.id AS "operator_id?",
                   u.display_name AS "operator_display_name?"
            FROM purchase_returns pr
            LEFT JOIN payments p ON p.purchase_return_id = pr.id
            LEFT JOIN journal_entries pr_je
              ON pr_je.purchase_return_id = pr.id
             AND pr_je.entry_type = 'purchase_return'
            LEFT JOIN journal_entries rev ON rev.reverses_entry_id = pr_je.id
            LEFT JOIN users u ON u.id = pr.created_by
            WHERE pr.purchase_id = $1 AND pr.idempotency_key = $2
            ORDER BY pr.created_at, pr.id
            "#,
            purchase_id,
            key
        )
        .fetch_all(executor)
        .await?
        .into_iter()
        .map(|row| StoredReturn {
            id: row.id,
            doc_number: row.doc_number,
            purchase_id: row.purchase_id,
            total: row.total,
            surplus_mode: row.surplus_mode,
            reason: row.reason,
            payment_id: row.payment_id,
            payment_doc_number: row.payment_doc_number,
            is_reversed: row.is_reversed,
            reversal_entry_id: row.reversal_entry_id,
            reversed_at: row.reversed_at,
            reversal_reason: row.reversal_reason,
            created_by: row.created_by,
            created_at: row.created_at,
            operator: crate::auth::ActorRef::from_optional(
                row.operator_id,
                row.operator_display_name,
            ),
        })
        .collect()
    } else {
        sqlx::query!(
            r#"
            SELECT pr.id,
                   pr.doc_number,
                   pr.purchase_id,
                   pr.total,
                   pr.surplus_mode AS "surplus_mode: SurplusMode",
                   pr.reason,
                   p.id AS "payment_id?",
                   p.doc_number AS "payment_doc_number?",
                   (rev.id IS NOT NULL) AS "is_reversed!",
                   rev.id AS "reversal_entry_id?",
                   rev.posted_at AS "reversed_at?",
                   rev.note AS "reversal_reason?",
                   pr.created_by,
                   pr.created_at AS "created_at!",
                   u.id AS "operator_id?",
                   u.display_name AS "operator_display_name?"
            FROM purchase_returns pr
            LEFT JOIN payments p ON p.purchase_return_id = pr.id
            LEFT JOIN journal_entries pr_je
              ON pr_je.purchase_return_id = pr.id
             AND pr_je.entry_type = 'purchase_return'
            LEFT JOIN journal_entries rev ON rev.reverses_entry_id = pr_je.id
            LEFT JOIN users u ON u.id = pr.created_by
            WHERE pr.purchase_id = $1
            ORDER BY pr.created_at, pr.id
            "#,
            purchase_id
        )
        .fetch_all(executor)
        .await?
        .into_iter()
        .map(|row| StoredReturn {
            id: row.id,
            doc_number: row.doc_number,
            purchase_id: row.purchase_id,
            total: row.total,
            surplus_mode: row.surplus_mode,
            reason: row.reason,
            payment_id: row.payment_id,
            payment_doc_number: row.payment_doc_number,
            is_reversed: row.is_reversed,
            reversal_entry_id: row.reversal_entry_id,
            reversed_at: row.reversed_at,
            reversal_reason: row.reversal_reason,
            created_by: row.created_by,
            created_at: row.created_at,
            operator: crate::auth::ActorRef::from_optional(
                row.operator_id,
                row.operator_display_name,
            ),
        })
        .collect()
    };

    Ok(rows)
}

async fn item_rows<'e, E>(
    executor: E,
    return_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<PurchaseReturnItem>>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let mut items: HashMap<Uuid, Vec<PurchaseReturnItem>> = HashMap::new();
    if return_ids.is_empty() {
        return Ok(items);
    }

    let rows = sqlx::query!(
        r#"
        SELECT pri.id,
               pri.purchase_return_id,
               pri.product_id,
               pri.product_name AS "product_name!",
               pri.sku AS "product_sku?",
               pri.unit_code AS "unit_code!",
               pri.quantity,
               pri.unit_cost
        FROM purchase_return_items pri
        WHERE pri.purchase_return_id = ANY($1)
        ORDER BY pri.product_name, pri.id
        "#,
        return_ids
    )
    .fetch_all(executor)
    .await?;

    for row in rows {
        items
            .entry(row.purchase_return_id)
            .or_default()
            .push(PurchaseReturnItem {
                id: row.id,
                product_id: row.product_id,
                product_name: row.product_name,
                product_sku: row.product_sku,
                unit_code: row.unit_code,
                quantity: row.quantity,
                unit_cost: row.unit_cost,
            });
    }

    Ok(items)
}

async fn refund_rows<'e, E>(
    executor: E,
    return_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<PurchaseReturnRefund>>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let mut refunds: HashMap<Uuid, Vec<PurchaseReturnRefund>> = HashMap::new();
    if return_ids.is_empty() {
        return Ok(refunds);
    }

    let rows = sqlx::query!(
        r#"
        SELECT je.purchase_return_id AS "purchase_return_id!: Uuid",
               w.id AS wallet_id,
               w.name AS "wallet_name!",
               jl.payment_method_id AS "payment_method_id!: Uuid",
               pm.name AS "payment_method_name!",
               jl.debit::numeric(14, 2) AS "amount!: Decimal"
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        JOIN wallets w ON w.ledger_account_id = jl.account_id
        JOIN payment_methods pm ON pm.id = jl.payment_method_id
        WHERE je.entry_type = 'purchase_return'
          AND jl.line_kind = 'cash_leg'
          AND je.purchase_return_id = ANY($1)
        ORDER BY je.seq ASC, jl.line_no ASC
        "#,
        return_ids
    )
    .fetch_all(executor)
    .await?;

    for row in rows {
        refunds
            .entry(row.purchase_return_id)
            .or_default()
            .push(PurchaseReturnRefund {
                wallet_id: row.wallet_id,
                wallet_name: row.wallet_name,
                payment_method_id: row.payment_method_id,
                payment_method_name: row.payment_method_name,
                amount: row.amount,
            });
    }

    Ok(refunds)
}

/// Debt cancelled on the originating purchase and supplier credit granted per
/// return id, derived from the unified `journal_lines` and
/// `ledger_allocations`.
async fn account_effects<'e, E>(
    executor: E,
    return_ids: &[Uuid],
) -> Result<HashMap<Uuid, (Decimal, Decimal)>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let mut effects: HashMap<Uuid, (Decimal, Decimal)> = HashMap::new();
    if return_ids.is_empty() {
        return Ok(effects);
    }

    let rows = sqlx::query!(
        r#"
        SELECT pr.id AS "purchase_return_id!",
               COALESCE(
                   SUM(
                       CASE
                           WHEN tgt.line_kind = 'charge' AND tgt_je.purchase_id = pr.purchase_id
                           THEN a.amount
                           ELSE 0
                       END
                   ),
                   0
               )::numeric(14, 2) AS "debt_cancelled!: Decimal",
               GREATEST(
                   rc.debit
                       - COALESCE(
                           SUM(
                               CASE
                                   WHEN (tgt.line_kind = 'charge' AND tgt_je.purchase_id = pr.purchase_id)
                                     OR tgt.line_kind = 'return_refund'
                                   THEN a.amount
                                   ELSE 0
                               END
                           ),
                           0
                       ),
                   0
               )::numeric(14, 2) AS "credit_granted!: Decimal"
        FROM purchase_returns pr
        JOIN journal_entries pr_je
          ON pr_je.purchase_return_id = pr.id
         AND pr_je.entry_type = 'purchase_return'
        JOIN journal_lines rc
          ON rc.entry_id = pr_je.id
         AND rc.line_kind = 'return_credit'
        LEFT JOIN ledger_allocations a ON a.source_line_id = rc.id
        LEFT JOIN journal_lines tgt ON tgt.id = a.target_line_id
        LEFT JOIN journal_entries tgt_je ON tgt_je.id = tgt.entry_id
        WHERE pr.id = ANY($1)
        GROUP BY pr.id, rc.debit
        "#,
        return_ids
    )
    .fetch_all(executor)
    .await?;

    for row in rows {
        effects.insert(
            row.purchase_return_id,
            (row.debt_cancelled, row.credit_granted),
        );
    }

    Ok(effects)
}

fn attach_children(
    ret: StoredReturn,
    items: &mut HashMap<Uuid, Vec<PurchaseReturnItem>>,
    refunds: &mut HashMap<Uuid, Vec<PurchaseReturnRefund>>,
    effects: &mut HashMap<Uuid, (Decimal, Decimal)>,
) -> PurchaseReturnDetail {
    let (debt_cancelled, credit_granted) = effects
        .remove(&ret.id)
        .unwrap_or((Decimal::ZERO, Decimal::ZERO));
    PurchaseReturnDetail {
        ret: PurchaseReturn {
            id: ret.id,
            doc_number: ret.doc_number,
            purchase_id: ret.purchase_id,
            total: ret.total,
            surplus_mode: ret.surplus_mode,
            reason: ret.reason,
            payment_id: ret.payment_id,
            payment_doc_number: ret.payment_doc_number,
            is_reversed: ret.is_reversed,
            reversal_entry_id: ret.reversal_entry_id,
            reversed_at: ret.reversed_at,
            reversal_reason: ret.reversal_reason,
            created_by: ret.created_by,
            created_at: ret.created_at,
            operator: ret.operator,
        },
        debt_cancelled,
        credit_granted,
        items: items.remove(&ret.id).unwrap_or_default(),
        refunds: refunds.remove(&ret.id).unwrap_or_default(),
    }
}

async fn load_returns_in(
    conn: &mut sqlx::PgConnection,
    purchase_id: Uuid,
    idempotency_key: Option<&str>,
) -> Result<Vec<PurchaseReturnDetail>, RepoError> {
    let returns = return_rows(&mut *conn, purchase_id, idempotency_key).await?;
    let ids: Vec<Uuid> = returns.iter().map(|r| r.id).collect();
    let mut items = item_rows(&mut *conn, &ids).await?;
    let mut refunds = refund_rows(&mut *conn, &ids).await?;
    let mut effects = account_effects(&mut *conn, &ids).await?;

    Ok(returns
        .into_iter()
        .map(|ret| attach_children(ret, &mut items, &mut refunds, &mut effects))
        .collect())
}

/// Load a single purchase return by id inside an existing transaction, reusing
/// the same projection as `for_purchase` so reversal responses match `GET`
/// byte for byte.
pub(super) async fn load_return_by_id_in(
    conn: &mut sqlx::PgConnection,
    purchase_return_id: Uuid,
) -> Result<Option<PurchaseReturnDetail>, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT pr.id,
               pr.doc_number,
               pr.purchase_id,
               pr.total,
               pr.surplus_mode AS "surplus_mode: SurplusMode",
               pr.reason,
               p.id AS "payment_id?",
               p.doc_number AS "payment_doc_number?",
               (rev.id IS NOT NULL) AS "is_reversed!",
               rev.id AS "reversal_entry_id?",
               rev.posted_at AS "reversed_at?",
               rev.note AS "reversal_reason?",
               pr.created_by,
               pr.created_at AS "created_at!",
               u.id AS "operator_id?",
               u.display_name AS "operator_display_name?"
        FROM purchase_returns pr
        LEFT JOIN payments p ON p.purchase_return_id = pr.id
        LEFT JOIN journal_entries pr_je
          ON pr_je.purchase_return_id = pr.id
         AND pr_je.entry_type = 'purchase_return'
        LEFT JOIN journal_entries rev ON rev.reverses_entry_id = pr_je.id
        LEFT JOIN users u ON u.id = pr.created_by
        WHERE pr.id = $1
        "#,
        purchase_return_id
    )
    .fetch_optional(&mut *conn)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let ret = StoredReturn {
        id: row.id,
        doc_number: row.doc_number,
        purchase_id: row.purchase_id,
        total: row.total,
        surplus_mode: row.surplus_mode,
        reason: row.reason,
        payment_id: row.payment_id,
        payment_doc_number: row.payment_doc_number,
        is_reversed: row.is_reversed,
        reversal_entry_id: row.reversal_entry_id,
        reversed_at: row.reversed_at,
        reversal_reason: row.reversal_reason,
        created_by: row.created_by,
        created_at: row.created_at,
        operator: crate::auth::ActorRef::from_optional(row.operator_id, row.operator_display_name),
    };

    let return_ids = [ret.id];
    let mut items = item_rows(&mut *conn, &return_ids).await?;
    let mut refunds = refund_rows(&mut *conn, &return_ids).await?;
    let mut effects = account_effects(&mut *conn, &return_ids).await?;

    Ok(Some(attach_children(
        ret,
        &mut items,
        &mut refunds,
        &mut effects,
    )))
}

/// Load a single purchase return by id through the same projection as `for_purchase`.
pub async fn find_purchase_return(
    pool: &PgPool,
    purchase_return_id: Uuid,
) -> Result<Option<PurchaseReturnDetail>, RepoError> {
    let mut conn = pool.acquire().await?;
    load_return_by_id_in(&mut conn, purchase_return_id).await
}

async fn load_returns(
    pool: &PgPool,
    purchase_id: Uuid,
    idempotency_key: Option<&str>,
) -> Result<Vec<PurchaseReturnDetail>, RepoError> {
    let returns = return_rows(pool, purchase_id, idempotency_key).await?;
    let ids: Vec<Uuid> = returns.iter().map(|r| r.id).collect();
    let mut items = item_rows(pool, &ids).await?;
    let mut refunds = refund_rows(pool, &ids).await?;
    let mut effects = account_effects(pool, &ids).await?;

    Ok(returns
        .into_iter()
        .map(|ret| attach_children(ret, &mut items, &mut refunds, &mut effects))
        .collect())
}

/// Read the purchase's returnable state and issued returns in one
/// `REPEATABLE READ, READ ONLY` snapshot.
pub async fn for_purchase(
    pool: &PgPool,
    purchase_id: Uuid,
) -> Result<Option<PurchaseReturnsSummary>, RepoError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;

    let purchase = sqlx::query!(
        r#"
        SELECT p.doc_number,
               p.status AS "status!: PurchaseStatus",
               p.total,
               p.supplier_id,
               COALESCE(p.supplier_name, s.name) AS supplier_name,
               p.supplier_tax_id AS "supplier_tax_id?"
        FROM purchases p
        LEFT JOIN suppliers s ON s.id = p.supplier_id
        WHERE p.id = $1
        "#,
        purchase_id
    )
    .fetch_optional(&mut *tx)
    .await?;

    let Some(purchase) = purchase else {
        tx.rollback().await?;
        return Ok(None);
    };

    let lines = returnable_lines(&mut *tx, purchase_id).await?;
    let purchase_total = purchase.total.unwrap_or_else(|| {
        lines
            .iter()
            .map(|line| crate::money::line_subtotal(line.quantity, line.unit_cost))
            .sum::<Decimal>()
    });

    let returns = load_returns_in(&mut tx, purchase_id, None).await?;
    let returned_total = returns
        .iter()
        .filter(|r| !r.ret.is_reversed)
        .map(|r| r.ret.total)
        .sum::<Decimal>();
    let returnable_total = (purchase_total - returned_total).max(Decimal::ZERO);

    let purchase_outstanding = supplier_accounts::outstanding_for_purchase_in(&mut tx, purchase_id)
        .await
        .map_err(map_account_error)?
        .max(Decimal::ZERO);

    let wallet_refundable_capacity = remaining_tenders(&mut tx, purchase_id)
        .await?
        .into_iter()
        .map(|t| t.remaining)
        .sum::<Decimal>()
        .min(returnable_total);

    tx.commit().await?;

    Ok(Some(PurchaseReturnsSummary {
        purchase_id,
        purchase_doc_number: purchase.doc_number,
        purchase_status: purchase.status,
        supplier_id: purchase.supplier_id,
        supplier_name: purchase.supplier_name,
        supplier_tax_id: purchase.supplier_tax_id,
        purchase_total,
        returned_total,
        returnable_total,
        purchase_outstanding,
        wallet_refundable_capacity,
        lines,
        returns,
    }))
}

/// The purchase row once `create` has locked it and confirmed it completed.
struct CompletedPurchase {
    total: Option<Decimal>,
    supplier_id: Option<Uuid>,
}

/// Lock the purchase row and confirm the purchase can still be returned.
///
/// Lock 1: purchase row `FOR NO KEY UPDATE` (never `FOR UPDATE`).
///
/// `FOR NO KEY UPDATE` still serializes concurrent `purchase_returns::create`,
/// `purchases::complete`, and `purchases::cancel` on the same purchase, while
/// remaining compatible with PostgreSQL's `FOR KEY SHARE` FK RI lock acquired
/// when a concurrent `supplier_accounts::record_payment` / `allocate` inserts
/// into `supplier_account_allocations (purchase_id)` while holding the
/// supplier advisory lock. Using `FOR UPDATE` here would AB-BA deadlock with
/// `record_payment` (purchases lock <-> supplier advisory lock).
async fn lock_completed_purchase(
    conn: &mut sqlx::PgConnection,
    purchase_id: Uuid,
) -> Result<CompletedPurchase, RepoError> {
    let purchase = sqlx::query!(
        r#"
        SELECT status AS "status: PurchaseStatus", total, supplier_id
        FROM purchases
        WHERE id = $1
        FOR NO KEY UPDATE
        "#,
        purchase_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::PurchaseNotFound)?;

    if purchase.status != PurchaseStatus::Completed {
        return Err(RepoError::PurchaseNotReturnable);
    }

    Ok(CompletedPurchase {
        total: purchase.total,
        supplier_id: purchase.supplier_id,
    })
}

/// What the purchase's earlier non-reversed returns already handed back, read
/// under the purchase lock this transaction holds.
async fn returned_so_far(
    conn: &mut sqlx::PgConnection,
    purchase_id: Uuid,
) -> Result<Decimal, RepoError> {
    let returned = sqlx::query!(
        r#"
        SELECT COALESCE(SUM(pr.total), 0) AS "already_returned!: Decimal"
        FROM purchase_returns pr
        WHERE pr.purchase_id = $1
          AND NOT EXISTS (
              SELECT 1
              FROM journal_entries je
              JOIN journal_entries rev ON rev.reverses_entry_id = je.id
              WHERE je.purchase_return_id = pr.id
                AND je.entry_type = 'purchase_return'
          )
        "#,
        purchase_id
    )
    .fetch_one(&mut *conn)
    .await?;

    Ok(returned.already_returned)
}

/// One accepted return line: the purchase line it returns from, and how much.
type AcceptedLine<'a> = (&'a ReturnableLine, Decimal);

/// Pass 1: validate every requested line against the purchase's own lines
/// and frozen unit costs. Nothing is written yet.
///
/// Returns the computed total and the accepted lines.
fn validate_lines<'a>(
    returnable: &'a [ReturnableLine],
    requested: &[ReturnLine],
) -> Result<(Decimal, Vec<AcceptedLine<'a>>), RepoError> {
    let mut total = Decimal::ZERO;
    let mut accepted = Vec::with_capacity(requested.len());

    for line in requested {
        let purchased = returnable
            .iter()
            .find(|p| p.product_id == line.product_id)
            .ok_or(RepoError::ProductNotInPurchase {
                product_id: line.product_id,
            })?;

        if !purchased.unit_allows_fractional && !crate::catalog::validation::is_whole(line.quantity)
        {
            return Err(RepoError::QuantityNotWhole {
                unit: purchased.unit_code.clone(),
            });
        }

        let available = purchased.returnable_quantity();
        if line.quantity > available {
            return Err(RepoError::ExceedsReturnable {
                product_name: purchased.product_name.clone(),
                available,
                requested: line.quantity,
            });
        }

        let subtotal = crate::money::checked_line_subtotal(line.quantity, purchased.unit_cost)
            .ok_or(RepoError::TotalTooLarge)?;
        total =
            crate::money::checked_add_amount(total, subtotal).ok_or(RepoError::TotalTooLarge)?;
        accepted.push((purchased, line.quantity));
    }

    Ok((total, accepted))
}

/// The per-line returnable limits are not enough: the returns together must
/// not add up past what the purchase charged.
fn ensure_return_within_purchase(
    purchase_total: Decimal,
    already_returned: Decimal,
    requested: Decimal,
) -> Result<(), RepoError> {
    if already_returned
        .checked_add(requested)
        .is_none_or(|sum| sum > purchase_total)
    {
        return Err(RepoError::ReturnExceedsPurchase {
            purchase_total,
            already_returned,
            requested,
        });
    }

    Ok(())
}

/// Lock 2: lock products in deterministic `product_id ASC` order and verify
/// sufficient available stock before any write.
///
/// Sorts the accepted lines into that order as part of the step, so the
/// caller writes them in the same order it locked them.
async fn lock_products_and_check_stock(
    conn: &mut sqlx::PgConnection,
    accepted: &mut [AcceptedLine<'_>],
) -> Result<(), RepoError> {
    accepted.sort_by_key(|(purchased, _)| purchased.product_id);

    for (purchased, quantity) in accepted.iter() {
        sqlx::query_scalar!(
            "SELECT id FROM products WHERE id = $1 FOR UPDATE",
            purchased.product_id
        )
        .fetch_optional(&mut *conn)
        .await?;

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
            purchased.product_id
        )
        .fetch_one(&mut *conn)
        .await?;

        if available < *quantity {
            return Err(RepoError::InsufficientStock {
                product_name: purchased.product_name.clone(),
                available,
                requested: *quantity,
            });
        }
    }

    Ok(())
}

/// What the return's total does to the supplier's side of the ledger,
/// decided under the supplier advisory lock before anything is written:
/// debt cancelled on the purchase, credit left with the supplier, and the
/// wallet refunds the surplus mode allows. `lock` is the proof that decision
/// ran under: the account writers below demand it, so one acquisition
/// carries the whole settlement.
struct SettlementPlan {
    lock: Option<supplier_accounts::SupplierLock>,
    debt_cancelled: Decimal,
    credit_granted: Decimal,
    planned_refunds: Vec<(RefundableTender, Decimal)>,
}

/// Lock 3 (& optional Lock 4): supplier advisory lock (seed 1), then
/// validate financial settlement completely before writing anything.
///
/// Debt is cancelled first; only the surplus is disposed of, through the
/// wallets that paid (`WalletRefund`) or as supplier credit
/// (`SupplierCredit`). Returns the decided plan, proof included; nothing is
/// written yet.
async fn plan_settlement(
    conn: &mut sqlx::PgConnection,
    supplier_id: Uuid,
    total: Decimal,
    new: &NewPurchaseReturn<'_>,
) -> Result<SettlementPlan, RepoError> {
    let mut plan = SettlementPlan {
        lock: None,
        debt_cancelled: Decimal::ZERO,
        credit_granted: Decimal::ZERO,
        planned_refunds: Vec::new(),
    };

    if total > Decimal::ZERO {
        let lock = supplier_accounts::lock_supplier(&mut *conn, supplier_id)
            .await
            .map_err(map_account_error)?;
        plan.lock = Some(lock);

        let outstanding =
            supplier_accounts::outstanding_for_purchase_in(&mut *conn, new.purchase_id)
                .await
                .map_err(map_account_error)?
                .max(Decimal::ZERO);

        plan.debt_cancelled = total.min(outstanding);
        let surplus = total - plan.debt_cancelled;

        if surplus > Decimal::ZERO {
            match new.surplus_mode {
                SurplusMode::WalletRefund => {
                    plan.planned_refunds =
                        plan_wallet_refunds(&mut *conn, new.purchase_id, surplus).await?;
                }
                SurplusMode::SupplierCredit => {
                    // Allow granting supplier_credit even if the supplier has
                    // since been deactivated: a purchase settled via prior
                    // return credit has zero wallet refund capacity, so
                    // blocking supplier_credit on inactive suppliers would
                    // leave the purchase unreturnable. Any resulting credit
                    // remains visible in payables and can be refunded out via
                    // `POST /suppliers/{id}/credit-refunds`.
                    plan.credit_granted = surplus;
                }
            }
        }
    }

    Ok(plan)
}

/// The `WalletRefund` arm of the settlement plan: split the surplus across
/// the tenders that paid for the purchase, each capped at what it can still
/// hand back.
async fn plan_wallet_refunds(
    conn: &mut sqlx::PgConnection,
    purchase_id: Uuid,
    surplus: Decimal,
) -> Result<Vec<(RefundableTender, Decimal)>, RepoError> {
    let tenders = remaining_tenders(&mut *conn, purchase_id).await?;
    let capacity = tenders
        .iter()
        .try_fold(Decimal::ZERO, |acc, t| acc.checked_add(t.remaining))
        .ok_or(RepoError::TotalTooLarge)?;
    if surplus > capacity {
        return Err(RepoError::InsufficientWalletRefundCapacity {
            requested: surplus,
            available: capacity,
        });
    }

    let caps: Vec<Decimal> = tenders.iter().map(|t| t.remaining).collect();
    let shares = split_remaining_capacity(surplus, &caps);
    let refunded = shares
        .iter()
        .copied()
        .try_fold(Decimal::ZERO, Decimal::checked_add)
        .ok_or(RepoError::TotalTooLarge)?;
    if refunded != surplus || shares.iter().any(|s| *s < Decimal::ZERO) {
        return Err(RepoError::RefundDoesNotAddUp { surplus, refunded });
    }

    let mut planned_refunds: Vec<(RefundableTender, Decimal)> = Vec::new();
    for (tender, share) in tenders.into_iter().zip(shares) {
        if share > Decimal::ZERO {
            planned_refunds.push((tender, share));
        }
    }

    Ok(planned_refunds)
}

/// Insert the return header row. Returns the raw database error so `create`
/// can turn the idempotency-key unique violation into a replay instead of a
/// failed second create.
async fn insert_return_header(
    conn: &mut sqlx::PgConnection,
    return_id: Uuid,
    new: &NewPurchaseReturn<'_>,
    total: Decimal,
) -> Result<(i64, DateTime<Utc>), sqlx::Error> {
    let row = sqlx::query!(
        r#"
        INSERT INTO purchase_returns
            (id, purchase_id, total, surplus_mode, reason, idempotency_key, created_by)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING doc_number, created_at AS "created_at!"
        "#,
        return_id,
        new.purchase_id,
        total,
        new.surplus_mode as SurplusMode,
        new.reason,
        new.idempotency_key,
        new.created_by,
    )
    .fetch_one(&mut *conn)
    .await?;

    Ok((row.doc_number, row.created_at))
}

/// Pass 3: insert return lines and stock outflows (with frozen unit_cost).
///
/// Returns the return's items in display order.
async fn insert_return_items_and_stock(
    conn: &mut sqlx::PgConnection,
    return_id: Uuid,
    accepted: Vec<AcceptedLine<'_>>,
    label: &str,
    new: &NewPurchaseReturn<'_>,
) -> Result<Vec<PurchaseReturnItem>, RepoError> {
    let mut items = Vec::with_capacity(accepted.len());
    let source = StockMovementSource::PurchaseReturn(return_id);

    for (purchased, quantity) in accepted {
        let item_id = Uuid::now_v7();

        sqlx::query!(
            r#"
            INSERT INTO purchase_return_items
                (id, purchase_return_id, purchase_id, purchase_item_id, product_id,
                 product_name, sku, unit_code, quantity, unit_cost)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            "#,
            item_id,
            return_id,
            new.purchase_id,
            purchased.purchase_item_id,
            purchased.product_id,
            purchased.product_name.as_str(),
            purchased.product_sku.as_deref(),
            purchased.unit_code.as_str(),
            quantity,
            purchased.unit_cost,
        )
        .execute(&mut *conn)
        .await?;

        sqlx::query!(
            r#"
            INSERT INTO stock_movements
                (id, product_id, reason, quantity, unit_cost, note, created_by,
                 sale_id, purchase_id, credit_note_id, purchase_return_id)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            "#,
            Uuid::now_v7(),
            purchased.product_id,
            MovementReason::PurchaseReturn as MovementReason,
            quantity,
            purchased.unit_cost,
            label,
            new.created_by,
            source.sale_id(),
            source.purchase_id(),
            source.credit_note_id(),
            source.purchase_return_id(),
        )
        .execute(&mut *conn)
        .await?;

        items.push(PurchaseReturnItem {
            id: item_id,
            product_id: purchased.product_id,
            product_name: purchased.product_name.clone(),
            product_sku: purchased.product_sku.clone(),
            unit_code: purchased.unit_code.clone(),
            quantity,
            unit_cost: purchased.unit_cost,
        });
    }

    items.sort_by(|a, b| a.product_name.cmp(&b.product_name).then(a.id.cmp(&b.id)));

    Ok(items)
}

#[derive(Debug)]
struct AppliedSettlement {
    debt_cancelled: Decimal,
    credit_granted: Decimal,
    refunds: Vec<PurchaseReturnRefund>,
    journal_entry_id: Option<Uuid>,
    tenders: Vec<NewPaymentTender>,
}

/// Pass 4: post the balanced double-entry journal entry for this purchase
/// return under Option A (ADR 0015), insert allocations, and (for
/// `SupplierCredit`) auto-apply to other open purchases oldest-first.
async fn apply_settlement(
    conn: &mut sqlx::PgConnection,
    lock: Option<&supplier_accounts::SupplierLock>,
    return_id: Uuid,
    total: Decimal,
    label: &str,
    new: &NewPurchaseReturn<'_>,
    plan: SettlementPlan,
) -> Result<AppliedSettlement, RepoError> {
    if (plan.debt_cancelled > Decimal::ZERO || plan.credit_granted > Decimal::ZERO)
        && lock.is_none()
    {
        return Err(RepoError::SettlementWithoutLock);
    }

    if total <= Decimal::ZERO {
        return Ok(AppliedSettlement {
            debt_cancelled: Decimal::ZERO,
            credit_granted: Decimal::ZERO,
            refunds: Vec::new(),
            journal_entry_id: None,
            tenders: Vec::new(),
        });
    }

    let lock = lock.ok_or(RepoError::SettlementWithoutLock)?;

    let entry_id = Uuid::now_v7();
    let cost_line = NewJournalLine::credit(
        PURCHASES_COST_ACCOUNT_ID,
        JournalLineKind::PurchasesLeg,
        total,
    );
    let return_credit_line =
        NewJournalLine::debit(lock.account_id(), JournalLineKind::ReturnCredit, total);
    let return_credit_id = return_credit_line.id;

    let mut lines = Vec::with_capacity(2 + plan.planned_refunds.len() * 2);
    lines.push(cost_line);
    lines.push(return_credit_line);

    let mut allocs = Vec::new();
    if plan.debt_cancelled > Decimal::ZERO {
        let (charge_line_id, _, _) =
            ledger::charge_line_for_purchase(&mut *conn, lock.account_id(), new.purchase_id)
                .await?
                .ok_or_else(|| {
                    RepoError::Database(sqlx::Error::Protocol(
                        "missing AP charge line for purchase with open debt".into(),
                    ))
                })?;
        allocs.push(NewAllocation {
            source_line_id: return_credit_id,
            target_line_id: charge_line_id,
            amount: plan.debt_cancelled,
        });
    }

    let mut refunds = Vec::with_capacity(plan.planned_refunds.len());
    let mut tenders = Vec::with_capacity(plan.planned_refunds.len());
    for (tender, share) in plan.planned_refunds {
        let cash_line =
            NewJournalLine::debit(tender.wallet_account_id, JournalLineKind::CashLeg, share)
                .with_payment_method(Some(tender.payment_method_id));
        let cash_line_id = cash_line.id;
        let refund_line =
            NewJournalLine::credit(lock.account_id(), JournalLineKind::ReturnRefund, share)
                .with_counterpart(cash_line_id);

        allocs.push(NewAllocation {
            source_line_id: return_credit_id,
            target_line_id: refund_line.id,
            amount: share,
        });
        lines.push(cash_line);
        lines.push(refund_line);

        tenders.push(NewPaymentTender {
            payment_method_id: tender.payment_method_id,
            wallet_id: tender.wallet_id,
            amount: share,
            journal_line_id: cash_line_id,
            reference_number: None,
            note: None,
        });
        refunds.push(PurchaseReturnRefund {
            wallet_id: tender.wallet_id,
            wallet_name: tender.wallet_name,
            payment_method_id: tender.payment_method_id,
            payment_method_name: tender.payment_method_name,
            amount: share,
        });
    }

    ledger::post_entry(
        &mut *conn,
        NewJournalEntry {
            id: entry_id,
            entry_type: JournalEntryType::PurchaseReturn,
            source: JournalEntrySource::PurchaseReturn(return_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some(label),
            created_by: new.created_by,
            lines,
        },
    )
    .await?;

    ledger::insert_allocations(&mut *conn, &allocs).await?;

    if plan.credit_granted > Decimal::ZERO {
        supplier_accounts::apply_credit_line_to_open_purchases(
            &mut *conn,
            lock,
            return_credit_id,
            plan.credit_granted,
        )
        .await
        .map_err(map_account_error)?;
    }

    Ok(AppliedSettlement {
        debt_cancelled: plan.debt_cancelled,
        credit_granted: plan.credit_granted,
        refunds,
        journal_entry_id: Some(entry_id),
        tenders,
    })
}

/// Issue a purchase return atomically across `purchase_returns`,
/// `purchase_return_items`, `stock_movements`, `supplier_account_entries`, and
/// `wallet_movements`.
pub async fn create(
    pool: &PgPool,
    new: NewPurchaseReturn<'_>,
) -> Result<CreatedPurchaseReturn, RepoError> {
    let mut tx = pool.begin().await?;

    let purchase = lock_completed_purchase(&mut tx, new.purchase_id).await?;

    // Idempotent replay pre-check on the open transaction before doing work.
    if let Some(key) = new.idempotency_key
        && let Some(detail) = load_returns_in(&mut tx, new.purchase_id, Some(key))
            .await?
            .into_iter()
            .next()
    {
        tx.rollback().await?;
        return Ok(CreatedPurchaseReturn {
            detail,
            replayed: true,
        });
    }

    let purchase_total = purchase.total.ok_or(RepoError::PurchaseTotalMissing)?;
    let supplier_id = purchase
        .supplier_id
        .ok_or(RepoError::PurchaseSupplierMissing)?;

    let already_returned = returned_so_far(&mut tx, new.purchase_id).await?;
    let returnable = returnable_lines(&mut *tx, new.purchase_id).await?;

    let (total, mut accepted) = validate_lines(&returnable, new.lines)?;
    ensure_return_within_purchase(purchase_total, already_returned, total)?;

    lock_products_and_check_stock(&mut tx, &mut accepted).await?;

    let mut plan = plan_settlement(&mut tx, supplier_id, total, &new).await?;

    // Pass 2: insert the return header.
    let return_id = Uuid::now_v7();
    let insert = insert_return_header(&mut tx, return_id, &new, total).await;

    let (doc_number, created_at): (i64, DateTime<Utc>) = match insert {
        Ok(row) => row,
        Err(err) if violated_constraint(&err) == Some(IDEMPOTENCY_KEY_UNIQUE) => {
            tx.rollback().await?;
            let detail = load_returns(pool, new.purchase_id, new.idempotency_key)
                .await?
                .into_iter()
                .next()
                .ok_or(RepoError::ConcurrentReplayMissing)?;
            return Ok(CreatedPurchaseReturn {
                detail,
                replayed: true,
            });
        }
        Err(err) => return Err(err.into()),
    };

    let label = match new.reason {
        Some(reason) => format!("purchase return {return_id}: {reason}"),
        None => format!("purchase return {return_id}"),
    };

    // Pass 3: insert return lines and stock outflows (with frozen unit_cost).
    let items = insert_return_items_and_stock(&mut tx, return_id, accepted, &label, &new).await?;

    // Pass 4: post balanced double-entry journal entry and allocations.
    let lock = plan.lock.take();
    let settlement =
        apply_settlement(&mut tx, lock.as_ref(), return_id, total, &label, &new, plan).await?;

    let (payment_id, payment_doc_number) = if !settlement.tenders.is_empty() {
        let journal_entry_id = settlement.journal_entry_id.ok_or_else(|| {
            RepoError::Database(sqlx::Error::Protocol(format!(
                "purchase return {return_id} posted wallet refunds without a journal entry"
            )))
        })?;
        let recorded = insert_operational_payment(
            &mut tx,
            NewOperationalPayment {
                kind: OperationalPaymentKind::PurchaseReturnRefund,
                journal_entry_id,
                customer_id: None,
                supplier_id: Some(supplier_id),
                sale_id: None,
                purchase_id: None,
                credit_note_id: None,
                purchase_return_id: Some(return_id),
                expense_id: None,
                payroll_profile_id: None,
                payroll_settlement_id: None,
                note: None,
                created_by: new.created_by,
                tenders: settlement.tenders,
            },
        )
        .await
        .map_err(map_operational_payment_error)?;
        (Some(recorded.id), Some(recorded.doc_number))
    } else {
        (None, None)
    };

    let operator = crate::auth::repository::find_actor_ref(&mut *tx, new.created_by)
        .await
        .map_err(|err| match err {
            crate::auth::repository::RepoError::Database(db) => RepoError::Database(db),
            other => RepoError::Database(sqlx::Error::Protocol(other.to_string())),
        })?;

    tx.commit().await?;

    Ok(CreatedPurchaseReturn {
        detail: PurchaseReturnDetail {
            ret: PurchaseReturn {
                id: return_id,
                doc_number,
                purchase_id: new.purchase_id,
                total,
                surplus_mode: new.surplus_mode,
                reason: new.reason.map(str::to_string),
                payment_id,
                payment_doc_number,
                is_reversed: false,
                reversal_entry_id: None,
                reversed_at: None,
                reversal_reason: None,
                created_by: new.created_by,
                created_at,
                operator,
            },
            debt_cancelled: settlement.debt_cancelled,
            credit_granted: settlement.credit_granted,
            items,
            refunds: settlement.refunds,
        },
        replayed: false,
    })
}

#[cfg(test)]
mod settlement_lock_tests {
    use super::*;
    use rust_decimal_macros::dec;

    /// A settlement that decided a supplier-account write must carry the
    /// lock; `None` is refused, never skipped. The guard fires before any
    /// statement runs, so the test needs only a live connection, no
    /// fixtures — driving the private pass directly is the honest way to
    /// reach an invariant the public flow cannot express.
    #[sqlx::test]
    async fn a_decided_settlement_write_without_a_lock_is_refused_not_skipped(pool: sqlx::PgPool) {
        let mut tx = pool.begin().await.unwrap();
        let new = NewPurchaseReturn {
            purchase_id: Uuid::now_v7(),
            reason: Some("invariant probe"),
            lines: &[],
            surplus_mode: SurplusMode::SupplierCredit,
            created_by: Uuid::now_v7(),
            idempotency_key: None,
        };
        let plan = SettlementPlan {
            lock: None,
            debt_cancelled: dec!(10.00),
            credit_granted: Decimal::ZERO,
            planned_refunds: Vec::new(),
        };
        let err = apply_settlement(
            &mut tx,
            None,
            Uuid::now_v7(),
            dec!(10.00),
            "purchase return probe",
            &new,
            plan,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, RepoError::SettlementWithoutLock));

        // The credit-grant half refuses the same impossible state.
        let plan = SettlementPlan {
            lock: None,
            debt_cancelled: Decimal::ZERO,
            credit_granted: dec!(10.00),
            planned_refunds: Vec::new(),
        };
        let err = apply_settlement(
            &mut tx,
            None,
            Uuid::now_v7(),
            dec!(10.00),
            "purchase return probe",
            &new,
            plan,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, RepoError::SettlementWithoutLock));

        tx.rollback().await.unwrap();
    }
}
