//! Credit-note SQL.
//!
//! `create` is ONE transaction: the note, its lines, the stock movements and the
//! refund movements commit together or not at all. A note whose stock came back
//! but whose money did not would be worse than no note.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

use super::model::{
    CreatedCreditNote, CreditNote, CreditNoteDetail, CreditNoteItem, CreditNoteRefund,
    CreditNoteSurplusMode, CreditableLine, ReturnLine, split_cash_refund,
};
use crate::catalog::model::{MovementReason, StockMovementSource};
use crate::customer_accounts::repository as customer_accounts;
use crate::db::violated_constraint;
use crate::ledger::{
    self, JournalEntrySource, JournalEntryType, JournalLineKind, NewAllocation, NewJournalEntry,
    NewJournalLine, RefundableTender, SALES_REVENUE_ACCOUNT_ID,
};
use crate::payments::operational::{
    NewOperationalPayment, NewPaymentTender, OperationalPaymentError, OperationalPaymentKind,
    insert_operational_payment,
};
use crate::sales::model::SaleStatus;

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("sale not found")]
    SaleNotFound,

    #[error("the sale is not completed")]
    SaleNotCreditable,

    /// The customer's account is being written by somebody else. Retryable,
    /// never an internal failure: the same account answers the same way on the
    /// collection route.
    #[error("the customer account is busy, retry")]
    CustomerBusy,

    #[error("the product {product_id} is not a line of this sale")]
    ProductNotInSale { product_id: Uuid },

    #[error("the quantity must be a whole number: this product is measured in {unit}")]
    QuantityNotWhole { unit: String },

    #[error("cannot return {requested} of {product_name}: only {available} left to return")]
    ExceedsReturnable {
        product_name: String,
        available: Decimal,
        requested: Decimal,
    },

    /// A completed sale always has a frozen total. A NULL here would turn
    /// `already_refunded > NULL` into a silent no-op and let money escape.
    #[error("a completed sale has no stored total")]
    SaleTotalMissing,

    #[error("the credit note total exceeds the allowed maximum")]
    TotalTooLarge,

    #[error(
        "the returns add up to {:.2} for a sale of {:.2}: only {:.2} is left to refund",
        already_refunded.saturating_add(*requested),
        sale_total,
        sale_total.saturating_sub(*already_refunded)
    )]
    RefundExceedsSale {
        sale_total: Decimal,
        already_refunded: Decimal,
        requested: Decimal,
    },

    /// Walk-in sales have no customer account to hold credit on.
    #[error("customer credit surplus requires a sale with a customer")]
    CustomerRequiredForCredit,

    /// Requested wallet refund exceeds what this sale's wallets can still
    /// return (e.g. paid with customer credit or already refunded).
    #[error(
        "the wallet refund of {requested:.2} exceeds the {available:.2} refundable through this sale's wallets; use customer_credit instead"
    )]
    InsufficientWalletRefundCapacity {
        requested: Decimal,
        available: Decimal,
    },

    /// The concurrent insert won, but its note is gone. No delete path exists;
    /// reaching this is a broken invariant, not a client error.
    #[error("the note from a concurrent create is no longer available")]
    ConcurrentReplayMissing,

    /// The cash part of a note must be refunded by the tenders that collected
    /// money for the sale, to the cent. It is computed, never trusted, so a
    /// mismatch is a bug and must not reach the ledger.
    #[error("the refund does not add up to the note's cash part: cash {cash}, refunded {refunded}")]
    RefundDoesNotAddUp { cash: Decimal, refunded: Decimal },

    /// A settlement that decided a customer-account write must carry the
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

pub struct NewCreditNote<'a> {
    pub sale_id: Uuid,
    pub surplus_mode: CreditNoteSurplusMode,
    /// Trimmed and non-empty when present; `None` records no reason.
    pub reason: Option<&'a str>,
    pub lines: &'a [ReturnLine],
    pub created_by: Uuid,
    /// Trimmed by the service. A replay with the same key returns the first
    /// note instead of writing a second one.
    pub idempotency_key: Option<&'a str>,
}

/// `lock_customer` and `record_credit_note` re-validate, under the customer
/// lock this transaction already holds, facts it has just read or written
/// itself: the note belongs to this sale, the cancellation fits the
/// outstanding, the entry is new. A typed refusal from them is therefore an
/// invariant violation, not a client error, and surfaces as an internal
/// error the same way the completion's own re-validations do.
fn map_account_error(err: customer_accounts::RepoError) -> RepoError {
    match err {
        customer_accounts::RepoError::CustomerBusy => RepoError::CustomerBusy,
        customer_accounts::RepoError::Database(sql) => RepoError::Database(sql),
        other => RepoError::Database(sqlx::Error::Protocol(format!(
            "the customer account refused a note this transaction had validated: {other}"
        ))),
    }
}

fn map_operational_payment_error(err: OperationalPaymentError) -> RepoError {
    match err {
        OperationalPaymentError::Database(sql) => RepoError::Database(sql),
        other => RepoError::Database(sqlx::Error::Protocol(format!(
            "operational payment insert failed for validated credit note refund: {other}"
        ))),
    }
}

const IDEMPOTENCY_KEY_UNIQUE: &str = "credit_notes_sale_idempotency_key_unique";

/// Remaining cash-refundable capacity per `(wallet_id, payment_method_id)` for
/// this sale under Option A:
/// - Registered customer: `payment` lines allocated to any active `charge` line
///   of the sale — the original `sale_completion` charge and every active
///   linked debit-note charge (both upfront and drawer receipts) — minus prior
///   `cash_leg` refunds on credit notes of this sale.
/// - Walk-in sale: `cash_leg` debits on the sale's `sale_completion` journal
///   entry, minus prior `cash_leg` refunds on credit notes of this sale.
async fn remaining_tenders(
    conn: &mut sqlx::PgConnection,
    sale_id: Uuid,
    customer_id: Option<Uuid>,
) -> Result<Vec<RefundableTender>, RepoError> {
    let note_ids: Vec<Uuid> = sqlx::query_scalar!(
        r#"
        SELECT cn.id
        FROM credit_notes cn
        WHERE cn.sale_id = $1
          AND NOT EXISTS (
              SELECT 1
              FROM journal_entries je
              JOIN journal_entries rev ON rev.reverses_entry_id = je.id
              WHERE je.credit_note_id = cn.id
                AND je.entry_type = 'credit_note'
          )
        "#,
        sale_id
    )
    .fetch_all(&mut *conn)
    .await?;

    if customer_id.is_some() {
        Ok(
            crate::ledger::repository::allocated_tenders_for_sale(&mut *conn, sale_id, &note_ids)
                .await?,
        )
    } else {
        Ok(ledger::walkin_tenders_for_sale(&mut *conn, sale_id, &note_ids).await?)
    }
}

/// The sale's lines with what each one has already given back.
///
/// Generic over the executor so the create transaction validates against the
/// same snapshot it writes to, and the read endpoint reuses it.
#[derive(sqlx::FromRow)]
struct CreditableLineRow {
    sale_item_id: Uuid,
    product_id: Uuid,
    product_name: String,
    product_sku: Option<String>,
    quantity: Decimal,
    base_unit_price: Decimal,
    unit_code: String,
    unit_allows_fractional: bool,
    credited_quantity: Decimal,
    credited_amount: Decimal,
    has_revalued_prior_credits: bool,
    active_item_deltas: Decimal,
}

pub async fn creditable_lines<'e, E>(
    executor: E,
    sale_id: Uuid,
) -> Result<Vec<CreditableLine>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let rows = sqlx::query_as::<_, CreditableLineRow>(
        r#"
        SELECT si.id AS sale_item_id,
               si.product_id,
               si.product_name,
               si.sku AS product_sku,
               si.quantity,
               si.unit_price AS base_unit_price,
               si.unit_code,
               u.allows_fractional AS unit_allows_fractional,
               COALESCE((
                   SELECT SUM(cni.quantity)
                   FROM credit_note_items cni
                   WHERE cni.sale_item_id = si.id
                     AND NOT EXISTS (
                         SELECT 1
                         FROM journal_entries je
                         JOIN journal_entries rev ON rev.reverses_entry_id = je.id
                         WHERE je.credit_note_id = cni.credit_note_id
                     )
               ), 0)::numeric(12, 3) AS credited_quantity,
               COALESCE((
                   SELECT SUM(COALESCE(cni.line_total, ROUND(cni.quantity * cni.unit_price, 2)))
                   FROM credit_note_items cni
                   WHERE cni.sale_item_id = si.id
                     AND NOT EXISTS (
                         SELECT 1
                         FROM journal_entries je
                         JOIN journal_entries rev ON rev.reverses_entry_id = je.id
                         WHERE je.credit_note_id = cni.credit_note_id
                     )
               ), 0)::numeric(20, 2) AS credited_amount,
               COALESCE((
                   SELECT BOOL_OR(cni.unit_price <> si.unit_price)
                   FROM credit_note_items cni
                   WHERE cni.sale_item_id = si.id
                     AND NOT EXISTS (SELECT 1 FROM journal_entries je JOIN journal_entries rev ON rev.reverses_entry_id = je.id WHERE je.credit_note_id = cni.credit_note_id)
               ), false) AS has_revalued_prior_credits,
               COALESCE((
                   SELECT SUM(dni.delta_amount)
                   FROM debit_note_items dni
                   JOIN debit_notes dn ON dn.id = dni.debit_note_id
                   JOIN journal_entries je ON je.debit_note_id = dn.id
                   WHERE dni.sale_item_id = si.id
                     AND dn.sale_id = si.sale_id
                     AND NOT EXISTS (
                         SELECT 1
                         FROM journal_entries rev
                         WHERE rev.reverses_entry_id = je.id
                     )
               ), 0)::numeric(20, 2) AS active_item_deltas
        FROM sale_items si
        JOIN products p ON p.id = si.product_id
        JOIN product_units u ON u.id = p.unit_id
        WHERE si.sale_id = $1
        ORDER BY si.created_at, si.id
        "#,
    )
    .bind(sale_id)
    .fetch_all(executor)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            let base_line_total = crate::money::round_money(row.base_unit_price * row.quantity);
            let line_effective_total = if row.active_item_deltas.is_zero() {
                base_line_total
            } else {
                (base_line_total + row.active_item_deltas).max(Decimal::ZERO)
            };
            let mut line = CreditableLine {
                sale_item_id: row.sale_item_id,
                product_id: row.product_id,
                product_name: row.product_name,
                product_sku: row.product_sku,
                quantity: row.quantity,
                unit_price: row.base_unit_price,
                credited_quantity: row.credited_quantity,
                credited_amount: row.credited_amount,
                active_item_deltas: row.active_item_deltas,
                has_revalued_prior_credits: row.has_revalued_prior_credits,
                line_effective_total,
                unit_code: row.unit_code,
                unit_allows_fractional: row.unit_allows_fractional,
            };
            let remaining_qty = line.returnable_quantity();
            line.unit_price = if remaining_qty > Decimal::ZERO {
                line.effective_unit_price_for(remaining_qty)
            } else if !row.active_item_deltas.is_zero() && row.quantity > Decimal::ZERO {
                crate::money::round_money(line.line_effective_total / row.quantity)
            } else {
                row.base_unit_price
            };
            line
        })
        .collect())
}

/// Sum of active (non-reversed) debit-note totals for a sale, matching the
/// reversal-exclusion predicate in `credit_notes_fit_sale_total()`.
async fn active_debit_notes_total<'e, E>(executor: E, sale_id: Uuid) -> Result<Decimal, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let total: Decimal = sqlx::query_scalar(
        r#"
        SELECT COALESCE(SUM(dn.total), 0)::numeric(20, 2)
        FROM debit_notes dn
        JOIN journal_entries je ON je.debit_note_id = dn.id
        WHERE dn.sale_id = $1
          AND NOT EXISTS (
              SELECT 1
              FROM journal_entries rev
              WHERE rev.reverses_entry_id = je.id
          )
        "#,
    )
    .bind(sale_id)
    .fetch_one(executor)
    .await?;
    Ok(total)
}

/// What the return screen needs for one sale: the charged lines with what is
/// left to return, and every note with its own lines and actual refunds.
#[derive(Debug)]
pub struct SaleCreditSummary {
    pub sale_id: Uuid,
    pub sale_doc_number: Option<i64>,
    pub sale_status: SaleStatus,
    pub customer_id: Option<Uuid>,
    pub customer_name: Option<String>,
    /// Customer tax ID snapshot frozen on the parent completed sale.
    pub customer_tax_id: Option<String>,
    pub sale_total: Decimal,
    pub refunded_total: Decimal,
    /// The money allowance create still enforces: what the sale charged minus
    /// what its notes already refunded, floored at zero. Once this reaches
    /// zero, further notes are refused even if units remain.
    pub refundable_total: Decimal,
    /// Remaining unpaid customer-account debt on this sale.
    pub sale_outstanding: Decimal,
    /// Maximum surplus still refundable to wallets on this sale, capped by
    /// `refundable_total`.
    pub wallet_refundable_capacity: Decimal,
    pub lines: Vec<CreditableLine>,
    pub notes: Vec<CreditNoteDetail>,
}

/// Read a sale's credits.
///
/// The refunds come from the ledger rows that name each note, not from a
/// freshly computed split: the money that actually left the wallets is what
/// the customer was told, even if the original payment method changed.
pub async fn for_sale(
    pool: &PgPool,
    sale_id: Uuid,
) -> Result<Option<SaleCreditSummary>, RepoError> {
    // One read-only snapshot for the whole answer. The sale, its lines, the
    // notes, account effects, and refunds are separate queries; at the default
    // isolation a note committed between them would appear in the totals but
    // not in the returnable quantities.
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;

    let sale = sqlx::query!(
        r#"
        SELECT s.doc_number,
               s.status AS "status: SaleStatus",
               s.total,
               s.customer_id,
               COALESCE(s.customer_name, c.name) AS "customer_name?",
               s.customer_tax_id AS "customer_tax_id?"
        FROM sales s
        LEFT JOIN customers c ON c.id = s.customer_id
        WHERE s.id = $1
        "#,
        sale_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(sale) = sale else {
        tx.rollback().await?;
        return Ok(None);
    };

    let lines = creditable_lines(&mut *tx, sale_id).await?;
    // A draft need not have a frozen total. Sum rounded per-line subtotals
    // exactly like checkout does, so a draft and the sale it becomes never
    // disagree by a cent.
    let raw_sale_total = sale.total.unwrap_or_else(|| {
        lines
            .iter()
            .map(|line| crate::money::line_subtotal(line.quantity, line.unit_price))
            .sum::<Decimal>()
    });
    let active_debit_notes_total = active_debit_notes_total(&mut *tx, sale_id).await?;
    let sale_total = (raw_sale_total + active_debit_notes_total).max(Decimal::ZERO);

    let notes = load_notes_in(&mut tx, sale_id, None).await?;
    let refunded_total = notes
        .iter()
        .filter(|note| !note.note.is_reversed)
        .map(|note| note.note.total)
        .sum::<Decimal>();
    let refundable_total = (sale_total - refunded_total).max(Decimal::ZERO);

    let sale_outstanding = customer_accounts::outstanding_for_sale_in(&mut tx, sale_id)
        .await
        .map_err(map_account_error)?
        .max(Decimal::ZERO);

    let wallet_refundable_capacity = remaining_tenders(&mut tx, sale_id, sale.customer_id)
        .await?
        .into_iter()
        .map(|t| t.remaining)
        .sum::<Decimal>()
        .min(refundable_total);

    tx.commit().await?;

    Ok(Some(SaleCreditSummary {
        sale_id,
        sale_doc_number: sale.doc_number,
        sale_status: sale.status,
        customer_id: sale.customer_id,
        customer_name: sale.customer_name,
        customer_tax_id: sale.customer_tax_id,
        sale_total,
        refunded_total,
        refundable_total,
        sale_outstanding,
        wallet_refundable_capacity,
        lines,
        notes,
    }))
}

/// One note row, before its lines and refunds are attached.
struct StoredNote {
    id: Uuid,
    doc_number: i64,
    sale_id: Uuid,
    surplus_mode: CreditNoteSurplusMode,
    reason: Option<String>,
    total: Decimal,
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

/// The note rows of a sale, optionally narrowed to one idempotency key.
///
/// Generic over the executor like `creditable_lines`: the create pre-check
/// reads through its own transaction, so a keyed create holds one pool
/// connection, never two.
async fn note_rows<'e, E>(
    executor: E,
    sale_id: Uuid,
    idempotency_key: Option<&str>,
) -> Result<Vec<StoredNote>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let rows: Vec<StoredNote> = if let Some(key) = idempotency_key {
        sqlx::query!(
            r#"
            SELECT cn.id,
                   cn.doc_number,
                   cn.sale_id,
                   cn.surplus_mode AS "surplus_mode: CreditNoteSurplusMode",
                   cn.reason,
                   cn.total,
                   p.id AS "payment_id?",
                   p.doc_number AS "payment_doc_number?",
                   (rev.id IS NOT NULL) AS "is_reversed!",
                   rev.id AS "reversal_entry_id?",
                   rev.posted_at AS "reversed_at?",
                   rev.note AS "reversal_reason?",
                   cn.created_by,
                   cn.created_at AS "created_at!",
                   u.id AS "operator_id?",
                   u.display_name AS "operator_display_name?"
            FROM credit_notes cn
            LEFT JOIN payments p ON p.credit_note_id = cn.id
            LEFT JOIN journal_entries cn_je
              ON cn_je.credit_note_id = cn.id
             AND cn_je.entry_type = 'credit_note'
            LEFT JOIN journal_entries rev ON rev.reverses_entry_id = cn_je.id
            LEFT JOIN users u ON u.id = cn.created_by
            WHERE cn.sale_id = $1 AND cn.idempotency_key = $2
            ORDER BY cn.created_at, cn.id
            "#,
            sale_id,
            key
        )
        .fetch_all(executor)
        .await?
        .into_iter()
        .map(|row| StoredNote {
            id: row.id,
            doc_number: row.doc_number,
            sale_id: row.sale_id,
            surplus_mode: row.surplus_mode,
            reason: row.reason,
            total: row.total,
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
            SELECT cn.id,
                   cn.doc_number,
                   cn.sale_id,
                   cn.surplus_mode AS "surplus_mode: CreditNoteSurplusMode",
                   cn.reason,
                   cn.total,
                   p.id AS "payment_id?",
                   p.doc_number AS "payment_doc_number?",
                   (rev.id IS NOT NULL) AS "is_reversed!",
                   rev.id AS "reversal_entry_id?",
                   rev.posted_at AS "reversed_at?",
                   rev.note AS "reversal_reason?",
                   cn.created_by,
                   cn.created_at AS "created_at!",
                   u.id AS "operator_id?",
                   u.display_name AS "operator_display_name?"
            FROM credit_notes cn
            LEFT JOIN payments p ON p.credit_note_id = cn.id
            LEFT JOIN journal_entries cn_je
              ON cn_je.credit_note_id = cn.id
             AND cn_je.entry_type = 'credit_note'
            LEFT JOIN journal_entries rev ON rev.reverses_entry_id = cn_je.id
            LEFT JOIN users u ON u.id = cn.created_by
            WHERE cn.sale_id = $1
            ORDER BY cn.created_at, cn.id
            "#,
            sale_id
        )
        .fetch_all(executor)
        .await?
        .into_iter()
        .map(|row| StoredNote {
            id: row.id,
            doc_number: row.doc_number,
            sale_id: row.sale_id,
            surplus_mode: row.surplus_mode,
            reason: row.reason,
            total: row.total,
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

/// The lines of the given notes, grouped by note id. Rows arrive in display
/// order, so grouping only has to append them.
async fn item_rows<'e, E>(
    executor: E,
    note_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<CreditNoteItem>>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let mut items: HashMap<Uuid, Vec<CreditNoteItem>> = HashMap::new();
    if note_ids.is_empty() {
        return Ok(items);
    }

    let rows = sqlx::query!(
        r#"
        SELECT cni.id,
               cni.credit_note_id,
               cni.product_id,
               cni.product_name AS "product_name!",
               cni.sku AS "product_sku?",
               cni.unit_code AS "unit_code!",
               cni.quantity,
               cni.unit_price
        FROM credit_note_items cni
        WHERE cni.credit_note_id = ANY($1)
        ORDER BY cni.product_name, cni.id
        "#,
        note_ids
    )
    .fetch_all(executor)
    .await?;

    for row in rows {
        items
            .entry(row.credit_note_id)
            .or_default()
            .push(CreditNoteItem {
                id: row.id,
                product_id: row.product_id,
                product_name: row.product_name,
                product_sku: row.product_sku,
                unit_code: row.unit_code,
                quantity: row.quantity,
                unit_price: row.unit_price,
            });
    }

    Ok(items)
}

/// The refund movements that name the given notes, grouped by note id.
async fn refund_rows<'e, E>(
    executor: E,
    note_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<CreditNoteRefund>>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let mut refunds: HashMap<Uuid, Vec<CreditNoteRefund>> = HashMap::new();
    if note_ids.is_empty() {
        return Ok(refunds);
    }

    let rows = sqlx::query!(
        r#"
        SELECT je.credit_note_id AS "credit_note_id!: Uuid",
               w.id AS wallet_id,
               w.name AS "wallet_name!",
               jl.payment_method_id AS "payment_method_id!: Uuid",
               pm.name AS "payment_method_name!",
               jl.credit::numeric(20, 2) AS "amount!: Decimal"
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        JOIN wallets w ON w.ledger_account_id = jl.account_id
        JOIN payment_methods pm ON pm.id = jl.payment_method_id
        WHERE je.entry_type = 'credit_note'
          AND jl.line_kind = 'cash_leg'
          AND je.credit_note_id = ANY($1)
        ORDER BY je.seq ASC, jl.line_no ASC
        "#,
        note_ids
    )
    .fetch_all(executor)
    .await?;

    for row in rows {
        refunds
            .entry(row.credit_note_id)
            .or_default()
            .push(CreditNoteRefund {
                wallet_id: row.wallet_id,
                wallet_name: row.wallet_name,
                payment_method_id: row.payment_method_id,
                payment_method_name: row.payment_method_name,
                amount: row.amount,
            });
    }

    Ok(refunds)
}

#[derive(sqlx::FromRow)]
struct AccountEffectRow {
    credit_note_id: Uuid,
    debt_cancelled: Decimal,
    credit_granted: Decimal,
}

/// Debt cancelled on the originating sale and customer credit granted per
/// credit note id, derived from the unified `journal_lines` and
/// `ledger_allocations`. A charge target counts when it belongs to the sale
/// being credited, whether it is the original `sale_completion` charge or a
/// linked `debit_note` charge.
async fn account_effects<'e, E>(
    executor: E,
    note_ids: &[Uuid],
) -> Result<HashMap<Uuid, (Decimal, Decimal)>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let mut effects: HashMap<Uuid, (Decimal, Decimal)> = HashMap::new();
    if note_ids.is_empty() {
        return Ok(effects);
    }

    let rows = sqlx::query_as::<_, AccountEffectRow>(
        r#"
        SELECT cn.id AS credit_note_id,
               COALESCE(
                   SUM(
                       CASE
                           WHEN tgt.line_kind = 'charge'
                            AND COALESCE(tgt_dn.sale_id, tgt_je.sale_id) = cn.sale_id
                           THEN a.amount
                           ELSE 0
                       END
                   ),
                   0
               )::numeric(20, 2) AS debt_cancelled,
               GREATEST(
                   rc.credit
                       - COALESCE(
                           SUM(
                               CASE
                                   WHEN (tgt.line_kind = 'charge'
                                         AND COALESCE(tgt_dn.sale_id, tgt_je.sale_id) = cn.sale_id)
                                     OR tgt.line_kind = 'return_refund'
                                   THEN a.amount
                                   ELSE 0
                               END
                           ),
                           0
                       ),
                   0
               )::numeric(20, 2) AS credit_granted
        FROM credit_notes cn
        JOIN journal_entries rc_je
          ON rc_je.credit_note_id = cn.id
         AND rc_je.entry_type = 'credit_note'
        JOIN journal_lines rc
          ON rc.entry_id = rc_je.id
         AND rc.line_kind = 'return_credit'
        LEFT JOIN ledger_allocations a ON a.source_line_id = rc.id
        LEFT JOIN journal_lines tgt ON tgt.id = a.target_line_id
        LEFT JOIN journal_entries tgt_je ON tgt_je.id = tgt.entry_id
        LEFT JOIN debit_notes tgt_dn ON tgt_dn.id = tgt_je.debit_note_id
        WHERE cn.id = ANY($1)
        GROUP BY cn.id, rc.credit
        "#,
    )
    .bind(note_ids)
    .fetch_all(executor)
    .await?;

    for row in rows {
        effects.insert(row.credit_note_id, (row.debt_cancelled, row.credit_granted));
    }

    Ok(effects)
}

/// Attach the stored lines, refunds, and account effects to one note row.
fn attach_children(
    note: StoredNote,
    items: &mut HashMap<Uuid, Vec<CreditNoteItem>>,
    refunds: &mut HashMap<Uuid, Vec<CreditNoteRefund>>,
    effects: &mut HashMap<Uuid, (Decimal, Decimal)>,
) -> CreditNoteDetail {
    let (debt_cancelled, credit_granted) = effects
        .remove(&note.id)
        .unwrap_or((Decimal::ZERO, Decimal::ZERO));
    CreditNoteDetail {
        note: CreditNote {
            id: note.id,
            doc_number: note.doc_number,
            sale_id: note.sale_id,
            surplus_mode: note.surplus_mode,
            reason: note.reason,
            total: note.total,
            payment_id: note.payment_id,
            payment_doc_number: note.payment_doc_number,
            is_reversed: note.is_reversed,
            reversal_entry_id: note.reversal_entry_id,
            reversed_at: note.reversed_at,
            reversal_reason: note.reversal_reason,
            created_by: note.created_by,
            created_at: note.created_at,
            operator: note.operator,
        },
        debt_cancelled,
        credit_granted,
        items: items.remove(&note.id).unwrap_or_default(),
        refunds: refunds.remove(&note.id).unwrap_or_default(),
    }
}

/// Notes of a sale with their lines and actual refunds, optionally narrowed
/// to one idempotency key.
///
/// The read endpoint and a create replay go through the same queries and the
/// same assembly, so a replayed note is exactly the document a later GET
/// would return. Children are batched: one query each, whatever the number of
/// notes. The pool is enough here: a replay inside `create` reads through its
/// own transaction instead, so it never waits on a second checkout.
/// Same document assembly as `load_notes`, on a connection the caller already
/// owns: `for_sale` runs it inside one repeatable-read transaction, and the
/// create replay pre-check reads its keyed note through the same transaction,
/// so a keyed create holds one pool connection, never two.
async fn load_notes_in(
    conn: &mut sqlx::PgConnection,
    sale_id: Uuid,
    idempotency_key: Option<&str>,
) -> Result<Vec<CreditNoteDetail>, RepoError> {
    let notes = note_rows(&mut *conn, sale_id, idempotency_key).await?;
    let note_ids: Vec<Uuid> = notes.iter().map(|note| note.id).collect();
    let mut items = item_rows(&mut *conn, &note_ids).await?;
    let mut refunds = refund_rows(&mut *conn, &note_ids).await?;
    let mut effects = account_effects(&mut *conn, &note_ids).await?;

    Ok(notes
        .into_iter()
        .map(|note| attach_children(note, &mut items, &mut refunds, &mut effects))
        .collect())
}

/// Load a single credit note by id inside an existing transaction, reusing the
/// same projection as `for_sale` so reversal responses match `GET` byte for byte.
pub(super) async fn load_note_by_id_in(
    conn: &mut sqlx::PgConnection,
    credit_note_id: Uuid,
) -> Result<Option<CreditNoteDetail>, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT cn.id,
               cn.doc_number,
               cn.sale_id,
               cn.surplus_mode AS "surplus_mode: CreditNoteSurplusMode",
               cn.reason,
               cn.total,
               p.id AS "payment_id?",
               p.doc_number AS "payment_doc_number?",
               (rev.id IS NOT NULL) AS "is_reversed!",
               rev.id AS "reversal_entry_id?",
               rev.posted_at AS "reversed_at?",
               rev.note AS "reversal_reason?",
               cn.created_by,
               cn.created_at AS "created_at!",
               u.id AS "operator_id?",
               u.display_name AS "operator_display_name?"
        FROM credit_notes cn
        LEFT JOIN payments p ON p.credit_note_id = cn.id
        LEFT JOIN journal_entries cn_je
          ON cn_je.credit_note_id = cn.id
         AND cn_je.entry_type = 'credit_note'
        LEFT JOIN journal_entries rev ON rev.reverses_entry_id = cn_je.id
        LEFT JOIN users u ON u.id = cn.created_by
        WHERE cn.id = $1
        "#,
        credit_note_id
    )
    .fetch_optional(&mut *conn)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let note = StoredNote {
        id: row.id,
        doc_number: row.doc_number,
        sale_id: row.sale_id,
        surplus_mode: row.surplus_mode,
        reason: row.reason,
        total: row.total,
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

    let note_ids = [note.id];
    let mut items = item_rows(&mut *conn, &note_ids).await?;
    let mut refunds = refund_rows(&mut *conn, &note_ids).await?;
    let mut effects = account_effects(&mut *conn, &note_ids).await?;

    Ok(Some(attach_children(
        note,
        &mut items,
        &mut refunds,
        &mut effects,
    )))
}

/// Load a single credit note by id through the same projection as `for_sale`.
pub async fn find_credit_note(
    pool: &PgPool,
    credit_note_id: Uuid,
) -> Result<Option<CreditNoteDetail>, RepoError> {
    let mut conn = pool.acquire().await?;
    load_note_by_id_in(&mut conn, credit_note_id).await
}

async fn load_notes(
    pool: &PgPool,
    sale_id: Uuid,
    idempotency_key: Option<&str>,
) -> Result<Vec<CreditNoteDetail>, RepoError> {
    let notes = note_rows(pool, sale_id, idempotency_key).await?;
    let note_ids: Vec<Uuid> = notes.iter().map(|note| note.id).collect();
    let mut items = item_rows(pool, &note_ids).await?;
    let mut refunds = refund_rows(pool, &note_ids).await?;
    let mut effects = account_effects(pool, &note_ids).await?;

    Ok(notes
        .into_iter()
        .map(|note| attach_children(note, &mut items, &mut refunds, &mut effects))
        .collect())
}

/// The sale row once `create` has locked it and confirmed it completed.
struct CompletedSale {
    total: Option<Decimal>,
    customer_id: Option<Uuid>,
}

/// Lock the sale row and confirm the sale can still be credited.
///
/// Lock 1: sale row `FOR NO KEY UPDATE` (never `FOR UPDATE`).
///
/// `FOR NO KEY UPDATE` still serializes concurrent `credit_notes::create`
/// and `sales::complete`/`sales::cancel` on the same sale, while remaining
/// compatible with PostgreSQL's `FOR KEY SHARE` FK RI lock acquired when a
/// concurrent `customer_accounts::service::collect` or
/// `customer_accounts::repository::allocate` inserts into
/// `customer_account_allocations (sale_id)` while holding the customer
/// advisory lock. Using `FOR UPDATE` here would AB-BA deadlock with
/// `collect`/`allocate` (sales lock <-> customer advisory lock).
async fn lock_completed_sale(
    conn: &mut sqlx::PgConnection,
    sale_id: Uuid,
) -> Result<CompletedSale, RepoError> {
    let sale = sqlx::query!(
        r#"
        SELECT status AS "status: SaleStatus", total, customer_id
        FROM sales
        WHERE id = $1
        FOR NO KEY UPDATE
        "#,
        sale_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::SaleNotFound)?;

    if sale.status != SaleStatus::Completed {
        return Err(RepoError::SaleNotCreditable);
    }

    Ok(CompletedSale {
        total: sale.total,
        customer_id: sale.customer_id,
    })
}

/// What the sale's earlier non-reversed notes already refunded, read under the
/// sale lock this transaction holds.
async fn refunded_so_far(
    conn: &mut sqlx::PgConnection,
    sale_id: Uuid,
) -> Result<Decimal, RepoError> {
    let refunded = sqlx::query!(
        r#"
        SELECT COALESCE(SUM(cn.total), 0) AS "already_refunded!: Decimal"
        FROM credit_notes cn
        WHERE cn.sale_id = $1
          AND NOT EXISTS (
              SELECT 1
              FROM journal_entries je
              JOIN journal_entries rev ON rev.reverses_entry_id = je.id
              WHERE je.credit_note_id = cn.id
                AND je.entry_type = 'credit_note'
          )
        "#,
        sale_id
    )
    .fetch_one(&mut *conn)
    .await?;

    Ok(refunded.already_refunded)
}

/// One accepted return line: the sale line it returns from, how much, and the
/// effective unit price that line charges for that quantity.
struct AcceptedLine<'a> {
    line: &'a CreditableLine,
    quantity: Decimal,
    unit_price: Decimal,
    line_total: Option<Decimal>,
}

/// Pass 1: validate every line and compute the total from the sale's own
/// prices. Nothing is written, so a rejected line leaves no trace.
///
/// Returns the computed total and the accepted lines.
fn validate_lines<'a>(
    creditable: &'a [CreditableLine],
    requested: &[ReturnLine],
) -> Result<(Decimal, Vec<AcceptedLine<'a>>), RepoError> {
    let mut total = Decimal::ZERO;
    let mut accepted = Vec::with_capacity(requested.len());

    for line in requested {
        let sold = creditable
            .iter()
            .find(|sold| sold.product_id == line.product_id)
            .ok_or(RepoError::ProductNotInSale {
                product_id: line.product_id,
            })?;

        if !sold.unit_allows_fractional && !crate::catalog::validation::is_whole(line.quantity) {
            return Err(RepoError::QuantityNotWhole {
                unit: sold.unit_code.clone(),
            });
        }

        let available = sold.returnable_quantity();
        if line.quantity > available {
            return Err(RepoError::ExceedsReturnable {
                product_name: sold.product_name.clone(),
                available,
                requested: line.quantity,
            });
        }

        let (unit_price, explicit_line_total, subtotal) =
            sold.effective_line_pricing_for(line.quantity);
        let subtotal = if explicit_line_total.is_some() {
            subtotal
        } else {
            crate::money::checked_line_subtotal(line.quantity, unit_price)
                .ok_or(RepoError::TotalTooLarge)?
        };
        total =
            crate::money::checked_add_amount(total, subtotal).ok_or(RepoError::TotalTooLarge)?;
        accepted.push(AcceptedLine {
            line: sold,
            quantity: line.quantity,
            unit_price,
            line_total: explicit_line_total,
        });
    }

    Ok((total, accepted))
}

/// The per-product limit is not enough: rounding many small notes up can
/// return more money than the sale charged. The sale row is locked, so no
/// other note can move this sum between the read and the commit.
fn ensure_refund_within_sale(
    sale_total: Decimal,
    already_refunded: Decimal,
    requested: Decimal,
) -> Result<(), RepoError> {
    if already_refunded
        .checked_add(requested)
        .is_none_or(|sum| sum > sale_total)
    {
        return Err(RepoError::RefundExceedsSale {
            sale_total,
            already_refunded,
            requested,
        });
    }

    Ok(())
}

/// Insert the note row. Returns the raw database error so `create` can turn
/// the idempotency-key unique violation into a replay instead of a failed
/// second create.
async fn insert_note_header(
    conn: &mut sqlx::PgConnection,
    note_id: Uuid,
    new: &NewCreditNote<'_>,
    total: Decimal,
) -> Result<(i64, DateTime<Utc>), sqlx::Error> {
    let row = sqlx::query!(
        r#"
        INSERT INTO credit_notes (id, sale_id, total, surplus_mode, reason, created_by, idempotency_key)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING doc_number, created_at AS "created_at!"
        "#,
        note_id,
        new.sale_id,
        total,
        new.surplus_mode as CreditNoteSurplusMode,
        new.reason,
        new.created_by,
        new.idempotency_key,
    )
    .fetch_one(&mut *conn)
    .await?;

    Ok((row.doc_number, row.created_at))
}

/// The note's item rows and the stock movements that put the returned goods
/// back on the shelf, one pair per accepted line.
async fn insert_note_items_and_stock(
    conn: &mut sqlx::PgConnection,
    note_id: Uuid,
    accepted: Vec<AcceptedLine<'_>>,
    label: &str,
    new: &NewCreditNote<'_>,
) -> Result<Vec<CreditNoteItem>, RepoError> {
    let mut items = Vec::with_capacity(accepted.len());
    let source = StockMovementSource::CreditNote(note_id);

    for accepted_line in accepted {
        let sold = accepted_line.line;
        let quantity = accepted_line.quantity;
        let unit_price = accepted_line.unit_price;
        let line_total = accepted_line.line_total;
        let item_id = Uuid::now_v7();

        sqlx::query(
            r#"
            INSERT INTO credit_note_items
                (id, credit_note_id, sale_id, sale_item_id, product_id,
                 product_name, sku, unit_code, quantity, unit_price, line_total)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            "#,
        )
        .bind(item_id)
        .bind(note_id)
        .bind(new.sale_id)
        .bind(sold.sale_item_id)
        .bind(sold.product_id)
        .bind(sold.product_name.as_str())
        .bind(sold.product_sku.as_deref())
        .bind(sold.unit_code.as_str())
        .bind(quantity)
        .bind(unit_price)
        .bind(line_total)
        .execute(&mut *conn)
        .await?;

        // Carry the original sale movement's unit cost onto the return. A
        // legacy sale movement with NULL cost falls back to the live product
        // cost so the returned stock never loses its valuation snapshot.
        let unit_cost: Option<Decimal> = sqlx::query_scalar!(
            r#"
            SELECT COALESCE(
                (
                    SELECT sm.unit_cost
                    FROM stock_movements sm
                    WHERE sm.sale_id = $1
                      AND sm.product_id = $2
                      AND sm.reason = 'sale'
                    ORDER BY sm.created_at ASC, sm.id ASC
                    LIMIT 1
                ),
                p.cost
            ) AS "unit_cost?"
            FROM products p
            WHERE p.id = $2
            "#,
            new.sale_id,
            sold.product_id,
        )
        .fetch_one(&mut *conn)
        .await?;

        // Returned goods rejoin stock. Same append-only ledger as every other
        // movement; the reason carries the sign.
        sqlx::query!(
            r#"
            INSERT INTO stock_movements
                (id, product_id, reason, quantity, unit_cost, note, created_by,
                 sale_id, purchase_id, credit_note_id, purchase_return_id)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            "#,
            Uuid::now_v7(),
            sold.product_id,
            MovementReason::Return as MovementReason,
            quantity,
            unit_cost,
            label,
            new.created_by,
            source.sale_id(),
            source.purchase_id(),
            source.credit_note_id(),
            source.purchase_return_id(),
        )
        .execute(&mut *conn)
        .await?;

        items.push(CreditNoteItem {
            id: item_id,
            product_id: sold.product_id,
            product_name: sold.product_name.clone(),
            product_sku: sold.product_sku.clone(),
            unit_code: sold.unit_code.clone(),
            quantity,
            unit_price,
        });
    }

    Ok(items)
}

/// What the credit note's total does to the customer account and wallets,
/// decided under the customer advisory lock (when applicable) BEFORE any
/// note, line, or stock row is inserted. `lock` is the proof that decision
/// ran under: the account writers below demand it, so one acquisition
/// carries the whole settlement.
struct SettlementPlan {
    lock: Option<customer_accounts::CustomerLock>,
    debt_cancelled: Decimal,
    /// `(charge_line_id, amount)` allocations of the note's `return_credit`
    /// line, consumed in deterministic `(je.seq ASC, jl.line_no ASC)` order
    /// across the sale's original charge and its active debit-note charges.
    debt_allocations: Vec<(Uuid, Decimal)>,
    credit_granted: Decimal,
    planned_refunds: Vec<(RefundableTender, Decimal)>,
}

/// Plan financial settlement completely before inserting anything.
async fn plan_settlement(
    conn: &mut sqlx::PgConnection,
    customer_id: Option<Uuid>,
    total: Decimal,
    new: &NewCreditNote<'_>,
) -> Result<SettlementPlan, RepoError> {
    let mut plan = SettlementPlan {
        lock: None,
        debt_cancelled: Decimal::ZERO,
        debt_allocations: Vec::new(),
        credit_granted: Decimal::ZERO,
        planned_refunds: Vec::new(),
    };

    if total > Decimal::ZERO {
        let mut remaining_debt_cancellation = total;
        if let Some(customer) = customer_id {
            let lock = customer_accounts::lock_customer(&mut *conn, customer)
                .await
                .map_err(map_account_error)?;
            plan.lock = Some(lock);

            let open_charges =
                crate::ledger::repository::open_charge_lines_for_sale(&mut *conn, new.sale_id)
                    .await?;
            for charge in open_charges {
                if remaining_debt_cancellation <= Decimal::ZERO {
                    break;
                }
                let take = remaining_debt_cancellation.min(charge.outstanding);
                if take > Decimal::ZERO {
                    plan.debt_allocations.push((charge.line_id, take));
                    plan.debt_cancelled += take;
                    remaining_debt_cancellation -= take;
                }
            }
        }

        let surplus = total - plan.debt_cancelled;

        if surplus > Decimal::ZERO {
            match new.surplus_mode {
                CreditNoteSurplusMode::WalletRefund => {
                    plan.planned_refunds =
                        plan_wallet_refunds(&mut *conn, new.sale_id, customer_id, surplus).await?;
                }
                CreditNoteSurplusMode::CustomerCredit => {
                    plan.credit_granted = surplus;
                }
            }
        }
    }

    Ok(plan)
}

/// The `WalletRefund` arm of the settlement plan: split `surplus` across the
/// tenders that collected money for the sale, each capped at what it can still
/// hand back. Rejects with `InsufficientWalletRefundCapacity` (409) when the
/// sale's wallets cannot cover `surplus`.
async fn plan_wallet_refunds(
    conn: &mut sqlx::PgConnection,
    sale_id: Uuid,
    customer_id: Option<Uuid>,
    surplus: Decimal,
) -> Result<Vec<(RefundableTender, Decimal)>, RepoError> {
    let tenders = remaining_tenders(&mut *conn, sale_id, customer_id).await?;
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
    let shares = split_cash_refund(surplus, &caps);
    let refunded = shares
        .iter()
        .copied()
        .try_fold(Decimal::ZERO, Decimal::checked_add)
        .ok_or(RepoError::TotalTooLarge)?;
    if refunded != surplus || shares.iter().any(|share| *share < Decimal::ZERO) {
        return Err(RepoError::RefundDoesNotAddUp {
            cash: surplus,
            refunded,
        });
    }

    let mut planned = Vec::new();
    for (tender, share) in tenders.into_iter().zip(shares) {
        if share > Decimal::ZERO {
            planned.push((tender, share));
        }
    }

    Ok(planned)
}

#[derive(Debug)]
struct AppliedSettlement {
    debt_cancelled: Decimal,
    credit_granted: Decimal,
    refunds: Vec<CreditNoteRefund>,
    journal_entry_id: Option<Uuid>,
    tenders: Vec<NewPaymentTender>,
}

/// Execute the validated settlement plan as one balanced double-entry journal
/// entry under Option A (ADR 0015), plus allocations and (for `CustomerCredit`)
/// automatic oldest-first application to other open sales.
async fn apply_settlement(
    conn: &mut sqlx::PgConnection,
    lock: Option<&customer_accounts::CustomerLock>,
    note_id: Uuid,
    total: Decimal,
    label: &str,
    new: &NewCreditNote<'_>,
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

    let entry_id = Uuid::now_v7();
    let mut refunds = Vec::with_capacity(plan.planned_refunds.len());
    let mut tenders = Vec::with_capacity(plan.planned_refunds.len());

    if let Some(lock) = lock {
        let revenue_line =
            NewJournalLine::debit(SALES_REVENUE_ACCOUNT_ID, JournalLineKind::RevenueLeg, total);
        let return_credit_line =
            NewJournalLine::credit(lock.account_id(), JournalLineKind::ReturnCredit, total);
        let return_credit_id = return_credit_line.id;

        let mut lines = Vec::with_capacity(2 + plan.planned_refunds.len() * 2);
        lines.push(revenue_line);
        lines.push(return_credit_line);

        let mut allocs = Vec::new();
        if plan.debt_cancelled > Decimal::ZERO {
            if plan.debt_allocations.is_empty() {
                return Err(RepoError::Database(sqlx::Error::Protocol(
                    "missing AR charge line for sale with open debt".into(),
                )));
            }
            for (target_line_id, amount) in plan.debt_allocations {
                allocs.push(NewAllocation {
                    source_line_id: return_credit_id,
                    target_line_id,
                    amount,
                });
            }
        }

        for (tender, share) in plan.planned_refunds {
            let cash_line =
                NewJournalLine::credit(tender.wallet_account_id, JournalLineKind::CashLeg, share)
                    .with_payment_method(Some(tender.payment_method_id));
            let cash_line_id = cash_line.id;
            let refund_line =
                NewJournalLine::debit(lock.account_id(), JournalLineKind::ReturnRefund, share)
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
            refunds.push(CreditNoteRefund {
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
                entry_type: JournalEntryType::CreditNote,
                source: JournalEntrySource::CreditNote(note_id),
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
            customer_accounts::apply_credit_line_to_open_sales(
                &mut *conn,
                lock,
                return_credit_id,
                plan.credit_granted,
            )
            .await
            .map_err(map_account_error)?;
        }
    } else {
        // Walk-in sale refund: Dr SalesRevenue(revenue_leg) / Cr Wallet(cash_leg).
        let mut lines = Vec::with_capacity(1 + plan.planned_refunds.len());
        lines.push(NewJournalLine::debit(
            SALES_REVENUE_ACCOUNT_ID,
            JournalLineKind::RevenueLeg,
            total,
        ));

        for (tender, share) in plan.planned_refunds {
            let cash_line =
                NewJournalLine::credit(tender.wallet_account_id, JournalLineKind::CashLeg, share)
                    .with_payment_method(Some(tender.payment_method_id));
            let cash_line_id = cash_line.id;
            lines.push(cash_line);

            tenders.push(NewPaymentTender {
                payment_method_id: tender.payment_method_id,
                wallet_id: tender.wallet_id,
                amount: share,
                journal_line_id: cash_line_id,
                reference_number: None,
                note: None,
            });
            refunds.push(CreditNoteRefund {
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
                entry_type: JournalEntryType::CreditNote,
                source: JournalEntrySource::CreditNote(note_id),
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
    }

    Ok(AppliedSettlement {
        debt_cancelled: plan.debt_cancelled,
        credit_granted: plan.credit_granted,
        refunds,
        journal_entry_id: Some(entry_id),
        tenders,
    })
}

/// Issue a credit note: validate against the sale, plan settlement under locks,
/// then write the document, stock movements, and financial ledgers.
///
/// The sale row is locked `FOR NO KEY UPDATE` first. Two cashiers returning
/// the last unit at the same time would otherwise both pass the "still
/// returnable" check and both write the return; serializing on the sale makes
/// the second one see the first one's note, while staying compatible with
/// PostgreSQL's `FOR KEY SHARE` FK checks from concurrent receipt allocations.
///
/// Products are locked `FOR SHARE` in `product_id ASC` order before acquiring
/// the customer advisory lock inside `plan_settlement`. The `BEFORE INSERT`
/// trigger `product_quantities_are_valid()` on `credit_note_items` and
/// `stock_movements` acquires `FOR SHARE OF p` on every inserted line; taking
/// those shared locks up front in `product_id ASC` order keeps `create` on the
/// exact global lock hierarchy (`document -> products -> party ledger account`)
/// without blocking concurrent `credit_notes::create` calls, preventing AB-BA
/// deadlocks (`40P01`) against concurrent `credit_notes::reversals` and
/// `sales::complete` on the same customer and product.
pub async fn create(pool: &PgPool, new: NewCreditNote<'_>) -> Result<CreatedCreditNote, RepoError> {
    let mut tx = pool.begin().await?;

    let sale = lock_completed_sale(&mut tx, new.sale_id).await?;

    // A retry returns the first note, whatever the rest of the request says:
    // the caller did not get its answer, not a new return to record.
    //
    // The pre-check reads through the open transaction, not the pool: a keyed
    // create holds ONE pool connection while it owns the sale lock, so a
    // saturated pool cannot turn a retry into a 500 with the lock held.
    if let Some(key) = new.idempotency_key
        && let Some(detail) = load_notes_in(&mut tx, new.sale_id, Some(key))
            .await?
            .into_iter()
            .next()
    {
        tx.rollback().await?;
        return Ok(CreatedCreditNote {
            detail,
            replayed: true,
        });
    }

    if new.surplus_mode == CreditNoteSurplusMode::CustomerCredit && sale.customer_id.is_none() {
        return Err(RepoError::CustomerRequiredForCredit);
    }

    let sale_total = sale.total.ok_or(RepoError::SaleTotalMissing)?;
    let active_debit_notes_total = active_debit_notes_total(&mut *tx, new.sale_id).await?;
    let allowed_total = (sale_total + active_debit_notes_total).max(Decimal::ZERO);
    let already_refunded = refunded_so_far(&mut tx, new.sale_id).await?;
    let creditable = creditable_lines(&mut *tx, new.sale_id).await?;

    let (total, accepted) = validate_lines(&creditable, new.lines)?;
    ensure_refund_within_sale(allowed_total, already_refunded, total)?;

    // Lock 2: affected products `FOR SHARE` in deterministic `product_id ASC`
    // order before acquiring the customer advisory lock inside `plan_settlement`.
    let mut product_ids: Vec<Uuid> = accepted
        .iter()
        .map(|accepted| accepted.line.product_id)
        .collect();
    product_ids.sort_unstable();
    product_ids.dedup();
    for product_id in product_ids {
        sqlx::query_scalar!(
            "SELECT id FROM products WHERE id = $1 FOR SHARE",
            product_id
        )
        .fetch_optional(&mut *tx)
        .await?;
    }

    // Plan financial settlement under the customer lock (when total > 0 and a
    // customer is linked) BEFORE inserting the note, items, or stock movements.
    let mut plan = plan_settlement(&mut tx, sale.customer_id, total, &new).await?;

    // Pass 2: the document.
    let note_id = Uuid::now_v7();
    let insert = insert_note_header(&mut tx, note_id, &new, total).await;

    let (doc_number, created_at): (i64, DateTime<Utc>) = match insert {
        Ok(row) => row,
        Err(err) if violated_constraint(&err) == Some(IDEMPOTENCY_KEY_UNIQUE) => {
            tx.rollback().await?;
            let detail = load_notes(pool, new.sale_id, new.idempotency_key)
                .await?
                .into_iter()
                .next()
                .ok_or(RepoError::ConcurrentReplayMissing)?;
            return Ok(CreatedCreditNote {
                detail,
                replayed: true,
            });
        }
        Err(err) => return Err(err.into()),
    };

    // The ledger rows point at the document by id, so a reader can always tell
    // why the stock or the money moved.
    let label = match new.reason {
        Some(reason) => format!("credit note {note_id}: {reason}"),
        None => format!("credit note {note_id}"),
    };

    let items = insert_note_items_and_stock(&mut tx, note_id, accepted, &label, &new).await?;
    let lock = plan.lock.take();
    let settlement =
        apply_settlement(&mut tx, lock.as_ref(), note_id, total, &label, &new, plan).await?;

    let (payment_id, payment_doc_number) = if !settlement.tenders.is_empty() {
        let journal_entry_id = settlement.journal_entry_id.ok_or_else(|| {
            RepoError::Database(sqlx::Error::Protocol(format!(
                "credit note {note_id} posted wallet refunds without a journal entry"
            )))
        })?;
        let recorded = insert_operational_payment(
            &mut tx,
            NewOperationalPayment {
                kind: OperationalPaymentKind::CreditNoteRefund,
                journal_entry_id,
                customer_id: sale.customer_id,
                supplier_id: None,
                sale_id: None,
                purchase_id: None,
                credit_note_id: Some(note_id),
                purchase_return_id: None,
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

    Ok(CreatedCreditNote {
        detail: CreditNoteDetail {
            note: CreditNote {
                id: note_id,
                doc_number,
                sale_id: new.sale_id,
                surplus_mode: new.surplus_mode,
                reason: new.reason.map(str::to_string),
                total,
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

    /// A settlement that decided a customer-account write must carry the
    /// lock; `None` is refused, never skipped. The guard fires before any
    /// statement runs, so the test needs only a live connection, no
    /// fixtures — driving the private pass directly is the honest way to
    /// reach an invariant the public flow cannot express.
    #[sqlx::test]
    async fn a_decided_settlement_write_without_a_lock_is_refused_not_skipped(pool: sqlx::PgPool) {
        let mut tx = pool.begin().await.unwrap();
        let new = NewCreditNote {
            sale_id: Uuid::now_v7(),
            surplus_mode: CreditNoteSurplusMode::CustomerCredit,
            reason: Some("invariant probe"),
            lines: &[],
            created_by: Uuid::now_v7(),
            idempotency_key: None,
        };
        let plan = SettlementPlan {
            lock: None,
            debt_cancelled: dec!(10.00),
            debt_allocations: vec![(Uuid::now_v7(), dec!(10.00))],
            credit_granted: Decimal::ZERO,
            planned_refunds: Vec::new(),
        };
        let err = apply_settlement(
            &mut tx,
            None,
            Uuid::now_v7(),
            dec!(10.00),
            "credit note probe",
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
            debt_allocations: Vec::new(),
            credit_granted: dec!(10.00),
            planned_refunds: Vec::new(),
        };
        let err = apply_settlement(
            &mut tx,
            None,
            Uuid::now_v7(),
            dec!(10.00),
            "credit note probe",
            &new,
            plan,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, RepoError::SettlementWithoutLock));

        tx.rollback().await.unwrap();
    }
}
