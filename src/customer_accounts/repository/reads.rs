//! Read queries for customer accounts backed by the unified double-entry
//! sub-ledger (ADR 0015).

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::{PgConnection, PgPool};
use std::collections::HashMap;
use uuid::Uuid;

use super::{ExistingCreditRefund, ExistingReceipt, RepoError};
use crate::customer_accounts::model::{
    AccountPosition, AgingBuckets, CustomerAccountEntry, CustomerAccountEntryKind,
    ReceiptAllocationDetail, ReceiptDetail, ReceiptLogAllocation, ReceiptLogItem,
    ReceiptPriceAdjustment, ReceiptPriceAdjustmentItem, ReceivableCustomer, ReceivablesTotals,
    SaleOutstanding, StatementOrder, UnpaidSaleDebitNote, UnpaidSaleItem,
};
use crate::ledger::{self, JournalEntryType, JournalLineKind};

/// Resolve a customer's `ledger_account_id`, or `None` if unknown.
pub async fn customer_account_id_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
) -> Result<Option<Uuid>, RepoError> {
    Ok(sqlx::query_scalar!(
        "SELECT ledger_account_id FROM customers WHERE id = $1",
        customer_id
    )
    .fetch_optional(&mut *conn)
    .await?)
}

/// The customer's account as of now: balance, usable credit, what is owed.
pub async fn account_position(
    pool: &PgPool,
    customer_id: Uuid,
) -> Result<AccountPosition, RepoError> {
    let mut conn = pool.acquire().await?;
    account_position_in(&mut conn, customer_id).await
}

/// [`account_position`] inside an open transaction, reading from the
/// single-source `ledger_party_balances` view.
pub async fn account_position_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
) -> Result<AccountPosition, RepoError> {
    let Some(account_id) = customer_account_id_in(conn, customer_id).await? else {
        return Ok(AccountPosition {
            balance: Decimal::ZERO,
            available_credit: Decimal::ZERO,
            outstanding_total: Decimal::ZERO,
        });
    };

    let b = ledger::party_balance(&mut *conn, account_id).await?;
    Ok(AccountPosition {
        balance: b.balance,
        available_credit: b.available_credit,
        outstanding_total: b.outstanding_total,
    })
}

pub async fn account_balances(
    pool: &PgPool,
    customer_id: Uuid,
) -> Result<crate::accounts::AccountBalances, RepoError> {
    let mut conn = pool.acquire().await?;
    account_balances_in(&mut conn, customer_id).await
}

pub async fn account_balances_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
) -> Result<crate::accounts::AccountBalances, RepoError> {
    let pos = account_position_in(conn, customer_id).await?;
    Ok(crate::accounts::AccountBalances {
        balance: pos.balance,
        available_credit: pos.available_credit,
    })
}

/// Every sale of this customer that still owes money, oldest first.
pub async fn outstanding_by_sale(
    pool: &PgPool,
    customer_id: Uuid,
) -> Result<Vec<SaleOutstanding>, RepoError> {
    let mut conn = pool.acquire().await?;
    outstanding_by_sale_in(&mut conn, customer_id).await
}

#[derive(sqlx::FromRow)]
struct SaleOutstandingRow {
    sale_id: Uuid,
    doc_number: Option<i64>,
    completed_at: DateTime<Utc>,
    due_date: Option<chrono::NaiveDate>,
    charged: Decimal,
    cancelled: Decimal,
    allocated: Decimal,
    outstanding: Decimal,
}

pub async fn outstanding_by_sale_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
) -> Result<Vec<SaleOutstanding>, RepoError> {
    let Some(account_id) = customer_account_id_in(conn, customer_id).await? else {
        return Ok(Vec::new());
    };

    let rows: Vec<SaleOutstandingRow> = sqlx::query_as(
        r#"
        WITH sale_charges AS (
            SELECT s.id AS sale_id,
                   s.doc_number,
                   s.completed_at,
                   s.due_date,
                   jl.id AS charge_line_id,
                   jl.debit::numeric(20, 2) AS charged
            FROM journal_lines jl
            JOIN journal_entries je ON je.id = jl.entry_id
            LEFT JOIN debit_notes dn ON dn.id = je.debit_note_id
            JOIN sales s ON s.id = COALESCE(je.sale_id, dn.sale_id)
            WHERE jl.account_id = $1
              AND jl.line_kind = 'charge'
              AND (
                  (je.entry_type = 'sale_completion' AND je.sale_id = s.id)
                  OR (je.entry_type = 'debit_note' AND dn.sale_id = s.id)
              )
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = je.id
              )
        ),
        line_allocations AS (
            SELECT sc.sale_id,
                   sc.doc_number,
                   sc.completed_at,
                   sc.due_date,
                   sc.charged,
                   COALESCE(alloc.cancelled, 0) AS cancelled,
                   COALESCE(alloc.allocated, 0) AS allocated
            FROM sale_charges sc
            LEFT JOIN LATERAL (
                SELECT
                    SUM(CASE WHEN src.line_kind IN ('return_credit', 'price_credit')
                             THEN a.amount ELSE 0 END) AS cancelled,
                    SUM(CASE WHEN src.line_kind = 'payment'
                             THEN a.amount ELSE 0 END) AS allocated
                FROM ledger_allocations a
                JOIN journal_lines src ON src.id = a.source_line_id
                WHERE a.target_line_id = sc.charge_line_id
                  AND NOT EXISTS (
                      SELECT 1
                      FROM journal_entries rev
                      WHERE rev.reverses_entry_id = src.entry_id
                  )
            ) alloc ON TRUE
        )
        SELECT sale_id,
               doc_number,
               completed_at,
               due_date,
               SUM(charged)::numeric(20, 2) AS charged,
               SUM(cancelled)::numeric(20, 2) AS cancelled,
               SUM(allocated)::numeric(20, 2) AS allocated,
               (SUM(charged) - SUM(cancelled) - SUM(allocated))::numeric(20, 2)
                   AS outstanding
        FROM line_allocations
        GROUP BY sale_id, doc_number, completed_at, due_date
        HAVING SUM(charged) - SUM(cancelled) - SUM(allocated) > 0
        ORDER BY completed_at ASC, sale_id ASC
        "#,
    )
    .bind(account_id)
    .fetch_all(&mut *conn)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| SaleOutstanding {
            sale_id: row.sale_id,
            doc_number: row.doc_number,
            completed_at: row.completed_at,
            due_date: row.due_date,
            charged: row.charged,
            cancelled: row.cancelled,
            allocated: row.allocated,
            outstanding: row.outstanding,
        })
        .collect())
}

pub async fn customer_exists_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
) -> Result<bool, RepoError> {
    let found = sqlx::query!(
        r#"SELECT 1 AS found FROM customers WHERE id = $1"#,
        customer_id
    )
    .fetch_optional(&mut *conn)
    .await?;

    Ok(found.is_some())
}

#[derive(sqlx::FromRow)]
struct CustomerIdentityRow {
    name: String,
    tax_id: Option<String>,
}

/// Load a customer's public identity (`name`, `tax_id`) inside a transaction,
/// or `None` if the customer does not exist.
pub async fn customer_identity_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
) -> Result<Option<(String, Option<String>)>, RepoError> {
    let row: Option<CustomerIdentityRow> =
        sqlx::query_as(r#"SELECT name, tax_id FROM customers WHERE id = $1"#)
            .bind(customer_id)
            .fetch_optional(&mut *conn)
            .await?;

    Ok(row.map(|r| (r.name, r.tax_id)))
}

#[derive(sqlx::FromRow)]
struct UnpaidSaleItemRow {
    id: Uuid,
    sale_id: Uuid,
    product_id: Uuid,
    product_name: String,
    product_sku: Option<String>,
    unit_code: String,
    quantity: Decimal,
    unit_price: Decimal,
}

/// Load frozen product line items for a set of completed sales, preserving
/// their original line order (`created_at ASC, id ASC`).
pub async fn sale_items_for_sales_in(
    conn: &mut PgConnection,
    sale_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<UnpaidSaleItem>>, RepoError> {
    if sale_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let rows: Vec<UnpaidSaleItemRow> = sqlx::query_as(
        r#"
        SELECT si.id,
               si.sale_id,
               si.product_id,
               si.product_name,
               si.sku AS product_sku,
               si.unit_code,
               si.quantity,
               si.unit_price
        FROM sale_items si
        WHERE si.sale_id = ANY($1)
        ORDER BY si.created_at ASC, si.id ASC
        "#,
    )
    .bind(sale_ids)
    .fetch_all(&mut *conn)
    .await?;

    let mut by_sale: HashMap<Uuid, Vec<UnpaidSaleItem>> = HashMap::with_capacity(sale_ids.len());
    for row in rows {
        by_sale
            .entry(row.sale_id)
            .or_default()
            .push(UnpaidSaleItem {
                id: row.id,
                product_id: row.product_id,
                product_name: row.product_name,
                product_sku: row.product_sku,
                unit_code: row.unit_code,
                quantity: row.quantity,
                unit_price: row.unit_price,
            });
    }

    Ok(by_sale)
}

#[derive(sqlx::FromRow)]
struct UnpaidSaleDebitNoteRow {
    id: Uuid,
    sale_id: Uuid,
    doc_number: i64,
    created_at: DateTime<Utc>,
    unpaid_ratio: Decimal,
    total: Decimal,
}

/// Load active (non-reversed) debit notes and their frozen price-adjustment
/// items for a set of sales, ordered per sale by creation time and document
/// number.
pub async fn debit_notes_for_sales_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
    sale_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<UnpaidSaleDebitNote>>, RepoError> {
    if sale_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let rows: Vec<UnpaidSaleDebitNoteRow> = sqlx::query_as(
        r#"
        SELECT dn.id,
               dn.sale_id,
               dn.doc_number,
               dn.created_at,
               dn.unpaid_ratio,
               dn.total
        FROM debit_notes dn
        WHERE dn.customer_id = $1
          AND dn.sale_id = ANY($2)
          AND EXISTS (
              SELECT 1
              FROM journal_entries je
              WHERE je.debit_note_id = dn.id
                AND NOT EXISTS (
                    SELECT 1
                    FROM journal_entries rev
                    WHERE rev.reverses_entry_id = je.id
                )
          )
        ORDER BY dn.created_at ASC, dn.doc_number ASC
        "#,
    )
    .bind(customer_id)
    .bind(sale_ids)
    .fetch_all(&mut *conn)
    .await?;

    if rows.is_empty() {
        return Ok(HashMap::new());
    }

    let debit_note_ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
    let item_rows: Vec<ReceiptPriceAdjustmentItemRow> = sqlx::query_as(
        r#"
        SELECT debit_note_id,
               product_name,
               sku,
               unit_code,
               net_quantity,
               previous_unit_price,
               new_unit_price,
               delta_amount
        FROM debit_note_items
        WHERE debit_note_id = ANY($1)
        ORDER BY debit_note_id ASC, id ASC
        "#,
    )
    .bind(&debit_note_ids)
    .fetch_all(&mut *conn)
    .await?;

    let mut items_by_note: HashMap<Uuid, Vec<ReceiptPriceAdjustmentItem>> =
        HashMap::with_capacity(debit_note_ids.len());
    for item in item_rows {
        items_by_note
            .entry(item.debit_note_id)
            .or_default()
            .push(ReceiptPriceAdjustmentItem {
                product_name: item.product_name,
                sku: item.sku,
                unit_code: item.unit_code,
                net_quantity: item.net_quantity,
                previous_unit_price: item.previous_unit_price,
                new_unit_price: item.new_unit_price,
                delta_amount: item.delta_amount,
            });
    }

    let mut by_sale: HashMap<Uuid, Vec<UnpaidSaleDebitNote>> =
        HashMap::with_capacity(sale_ids.len());
    for row in rows {
        by_sale
            .entry(row.sale_id)
            .or_default()
            .push(UnpaidSaleDebitNote {
                id: row.id,
                doc_number: row.doc_number,
                created_at: row.created_at,
                unpaid_ratio: row.unpaid_ratio,
                total: row.total,
                items: items_by_note.remove(&row.id).unwrap_or_default(),
            });
    }

    Ok(by_sale)
}

/// A bounded window of AR ledger entries for a customer ordered strictly by
/// `(je.seq, jl.line_no)`, each carrying its running balance immediately after
/// it.
#[derive(sqlx::FromRow)]
struct RawEntryRow {
    id: Uuid,
    journal_entry_id: Uuid,
    seq: i64,
    line_no: i16,
    entry_type: JournalEntryType,
    line_kind: JournalLineKind,
    amount: Decimal,
    sale_id: Option<Uuid>,
    sale_doc_number: Option<i64>,
    credit_note_id: Option<Uuid>,
    debit_note_id: Option<Uuid>,
    debit_note_doc_number: Option<i64>,
    doc_number: Option<i64>,
    operational_payment_id: Option<Uuid>,
    reference_number: Option<String>,
    wallet_movement_id: Option<Uuid>,
    note: Option<String>,
    is_reversed: bool,
    reverses_entry_id: Option<Uuid>,
    reversal_entry_id: Option<Uuid>,
    reversed_at: Option<DateTime<Utc>>,
    reversal_reason: Option<String>,
    created_by: Uuid,
    operator_id: Option<Uuid>,
    operator_display_name: Option<String>,
    posted_at: DateTime<Utc>,
    running_balance: Decimal,
    entries_total: i64,
}

pub async fn list_entries_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
    order: StatementOrder,
    limit: i64,
    offset: i64,
) -> Result<(Vec<(CustomerAccountEntry, Decimal)>, i64), RepoError> {
    let Some(account_id) = customer_account_id_in(conn, customer_id).await? else {
        return Ok((Vec::new(), 0));
    };

    let order_sql = match order {
        StatementOrder::OldestFirst => "je.seq ASC, jl.line_no ASC",
        StatementOrder::NewestFirst => "je.seq DESC, jl.line_no DESC",
    };
    let sql = format!(
        r#"
        SELECT jl.id,
               je.id AS journal_entry_id,
               je.seq,
               jl.line_no,
               je.entry_type AS entry_type,
               jl.line_kind AS line_kind,
               (jl.debit - jl.credit)::numeric(20, 2) AS amount,
               CASE
                   WHEN COALESCE(je.sale_id, rev_orig_je.sale_id) IS NOT NULL
                       THEN COALESCE(je.sale_id, rev_orig_je.sale_id)
                   WHEN dn.id IS NOT NULL THEN dn.sale_id
                   WHEN cn.id IS NOT NULL THEN cn.sale_id
                   ELSE NULL
               END AS sale_id,
               s.doc_number AS sale_doc_number,
               COALESCE(je.credit_note_id, rev_orig_je.credit_note_id) AS credit_note_id,
               COALESCE(je.debit_note_id, rev_orig_je.debit_note_id) AS debit_note_id,
               dn.doc_number AS debit_note_doc_number,
               CASE
                   WHEN jl.line_kind = 'charge' THEN
                       CASE WHEN dn.id IS NOT NULL THEN dn.doc_number ELSE s.doc_number END
                   WHEN jl.line_kind = 'price_credit' THEN dn.doc_number
                   WHEN jl.line_kind IN ('return_credit', 'return_refund') THEN cn.doc_number
                   WHEN jl.line_kind IN ('payment', 'credit_refund') THEN p.doc_number
                   WHEN jl.line_kind = 'reversal_leg' THEN
                       CASE
                           WHEN rev_orig_jl.line_kind = 'charge' THEN
                               CASE WHEN dn.id IS NOT NULL THEN dn.doc_number ELSE s.doc_number END
                           WHEN rev_orig_jl.line_kind = 'price_credit' THEN dn.doc_number
                           WHEN rev_orig_jl.line_kind IN ('return_credit', 'return_refund') THEN cn.doc_number
                           WHEN rev_orig_jl.line_kind IN ('payment', 'credit_refund') THEN p.doc_number
                           ELSE NULL
                       END
                   ELSE NULL
               END AS doc_number,
               CASE
                   WHEN jl.line_kind IN ('payment', 'return_refund', 'credit_refund') THEN p.id
                   WHEN jl.line_kind = 'reversal_leg'
                    AND rev_orig_jl.line_kind IN ('payment', 'return_refund', 'credit_refund') THEN p.id
                   ELSE NULL
               END AS operational_payment_id,
               pt.reference_number AS reference_number,
               CASE
                   WHEN jl.line_kind = 'reversal_leg' THEN NULL
                   ELSE jl.counterpart_line_id
               END AS wallet_movement_id,
               je.note,
               (rev.id IS NOT NULL) AS is_reversed,
               je.reverses_entry_id,
               rev.id AS reversal_entry_id,
               rev.posted_at AS reversed_at,
               rev.note AS reversal_reason,
               je.created_by,
               u.id AS operator_id,
               u.display_name AS operator_display_name,
               je.posted_at,
               (SUM(jl.debit - jl.credit) OVER (
                   ORDER BY je.seq ASC, jl.line_no ASC
                   ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW
               ))::numeric(20, 2) AS running_balance,
               COUNT(*) OVER () AS entries_total
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        LEFT JOIN journal_entries rev ON rev.reverses_entry_id = je.id
        LEFT JOIN journal_entries rev_orig_je ON rev_orig_je.id = je.reverses_entry_id
        LEFT JOIN journal_lines rev_orig_jl
          ON rev_orig_jl.id = jl.counterpart_line_id
         AND jl.line_kind = 'reversal_leg'
        LEFT JOIN debit_notes dn
          ON dn.id = COALESCE(je.debit_note_id, rev_orig_je.debit_note_id)
        LEFT JOIN credit_notes cn
          ON cn.id = COALESCE(je.credit_note_id, rev_orig_je.credit_note_id)
        LEFT JOIN sales s
          ON s.id = COALESCE(je.sale_id, rev_orig_je.sale_id, dn.sale_id, cn.sale_id)
        LEFT JOIN payments p ON p.journal_entry_id = COALESCE(je.reverses_entry_id, je.id)
        LEFT JOIN payment_tenders pt
          ON pt.journal_line_id = jl.counterpart_line_id
         AND jl.line_kind <> 'reversal_leg'
        LEFT JOIN users u ON u.id = je.created_by
        WHERE jl.account_id = $1
        ORDER BY {order_sql}
        LIMIT $2 OFFSET $3
        "#
    );
    let rows: Vec<RawEntryRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(account_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(&mut *conn)
        .await?;

    let entries_total = rows.first().map(|r| r.entries_total).unwrap_or(-1);
    let entries = rows
        .into_iter()
        .map(|row| {
            let entry = CustomerAccountEntry {
                id: row.id,
                journal_entry_id: row.journal_entry_id,
                seq: row.seq,
                line_no: row.line_no,
                customer_id,
                kind: CustomerAccountEntryKind::from_entry_line(row.entry_type, row.line_kind),
                amount: row.amount,
                sale_id: row.sale_id,
                sale_doc_number: row.sale_doc_number,
                credit_note_id: row.credit_note_id,
                debit_note_id: row.debit_note_id,
                debit_note_doc_number: row.debit_note_doc_number,
                doc_number: row.doc_number,
                operational_payment_id: row.operational_payment_id,
                reference_number: row.reference_number,
                wallet_movement_id: row.wallet_movement_id,
                note: row.note,
                is_reversed: row.is_reversed,
                reverses_entry_id: row.reverses_entry_id,
                reversal_entry_id: row.reversal_entry_id,
                reversed_at: row.reversed_at,
                reversal_reason: row.reversal_reason,
                created_by: row.created_by,
                operator: crate::auth::ActorRef::from_optional(
                    row.operator_id,
                    row.operator_display_name,
                ),
                created_at: row.posted_at,
            };
            (entry, row.running_balance)
        })
        .collect();
    Ok((entries, entries_total))
}

pub async fn count_entries_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
) -> Result<i64, RepoError> {
    let Some(account_id) = customer_account_id_in(conn, customer_id).await? else {
        return Ok(0);
    };
    let count = sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "count!" FROM journal_lines WHERE account_id = $1"#,
        account_id
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(count)
}

#[derive(sqlx::FromRow)]
struct ReceiptAllocationRow {
    entry_id: Uuid,
    sale_id: Uuid,
    sale_doc_number: Option<i64>,
    amount: Decimal,
    created_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct ReceiptDetailAllocationRow {
    sale_id: Uuid,
    sale_doc_number: Option<i64>,
    debit_note_id: Option<Uuid>,
    debit_note_doc_number: Option<i64>,
    amount: Decimal,
    created_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct ReceiptPriceAdjustmentRow {
    id: Uuid,
    doc_number: i64,
    sale_id: Uuid,
    sale_doc_number: Option<i64>,
    unpaid_ratio: Decimal,
    total: Decimal,
}

#[derive(sqlx::FromRow)]
struct ReceiptPriceAdjustmentItemRow {
    debit_note_id: Uuid,
    product_name: String,
    sku: Option<String>,
    unit_code: String,
    net_quantity: Decimal,
    previous_unit_price: Decimal,
    new_unit_price: Decimal,
    delta_amount: Decimal,
}

/// Collection write log (`POST /customers/{id}/receipts`), newest first,
/// cursor-paged strictly by `(je.seq, jl.line_no)`.
pub async fn list_receipts_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
    limit: i64,
    before_id: Option<Uuid>,
) -> Result<Vec<ReceiptLogItem>, RepoError> {
    let Some(account_id) = customer_account_id_in(conn, customer_id).await? else {
        return Ok(Vec::new());
    };

    struct ReceiptPageRow {
        entry_id: Uuid,
        wallet_movement_id: Uuid,
        operational_payment_id: Option<Uuid>,
        doc_number: Option<i64>,
        wallet_id: Uuid,
        payment_method_id: Option<Uuid>,
        amount: Decimal,
        reference_number: Option<String>,
        note: Option<String>,
        is_reversed: bool,
        reversal_entry_id: Option<Uuid>,
        reversed_at: Option<DateTime<Utc>>,
        reversal_reason: Option<String>,
        created_by: Uuid,
        operator: Option<crate::auth::ActorRef>,
        created_at: DateTime<Utc>,
    }

    let rows: Vec<ReceiptPageRow> = match before_id {
        None => sqlx::query!(
            r#"
            SELECT jl.id AS entry_id,
                   cp.id AS wallet_movement_id,
                   p.id AS "operational_payment_id?",
                   p.doc_number AS "doc_number?",
                   w.id AS wallet_id,
                   cp.payment_method_id,
                   jl.credit::numeric(20, 2) AS "amount!: Decimal",
                   pt.reference_number AS "reference_number?",
                   je.note,
                   (rev.id IS NOT NULL) AS "is_reversed!",
                   rev.id AS "reversal_entry_id?",
                   rev.posted_at AS "reversed_at?",
                   rev.note AS "reversal_reason?",
                   je.created_by,
                   u.id AS "operator_id?",
                   u.display_name AS "operator_display_name?",
                   je.posted_at
            FROM journal_lines jl
            JOIN journal_entries je ON je.id = jl.entry_id
            JOIN journal_lines cp ON cp.id = jl.counterpart_line_id
            JOIN wallets w ON w.ledger_account_id = cp.account_id
            LEFT JOIN journal_entries rev ON rev.reverses_entry_id = je.id
            LEFT JOIN payments p ON p.journal_entry_id = je.id
            LEFT JOIN payment_tenders pt ON pt.journal_line_id = cp.id
            LEFT JOIN users u ON u.id = je.created_by
            WHERE jl.account_id = $1
              AND je.entry_type = 'receipt'
              AND jl.line_kind = 'payment'
            ORDER BY je.seq DESC, jl.line_no DESC
            LIMIT $2
            "#,
            account_id,
            limit
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|row| ReceiptPageRow {
            entry_id: row.entry_id,
            wallet_movement_id: row.wallet_movement_id,
            operational_payment_id: row.operational_payment_id,
            doc_number: row.doc_number,
            wallet_id: row.wallet_id,
            payment_method_id: row.payment_method_id,
            amount: row.amount,
            reference_number: row.reference_number,
            note: row.note,
            is_reversed: row.is_reversed,
            reversal_entry_id: row.reversal_entry_id,
            reversed_at: row.reversed_at,
            reversal_reason: row.reversal_reason,
            created_by: row.created_by,
            operator: crate::auth::ActorRef::from_optional(
                row.operator_id,
                row.operator_display_name,
            ),
            created_at: row.posted_at,
        })
        .collect(),

        Some(before_id) => {
            let Some(cursor) = sqlx::query!(
                r#"
                SELECT je.seq, jl.line_no
                FROM journal_lines jl
                JOIN journal_entries je ON je.id = jl.entry_id
                WHERE jl.id = $1
                  AND jl.account_id = $2
                  AND je.entry_type = 'receipt'
                  AND jl.line_kind = 'payment'
                "#,
                before_id,
                account_id,
            )
            .fetch_optional(&mut *conn)
            .await?
            else {
                return Ok(Vec::new());
            };

            sqlx::query!(
                r#"
                SELECT jl.id AS entry_id,
                       cp.id AS wallet_movement_id,
                       p.id AS "operational_payment_id?",
                       p.doc_number AS "doc_number?",
                       w.id AS wallet_id,
                       cp.payment_method_id,
                       jl.credit::numeric(20, 2) AS "amount!: Decimal",
                       pt.reference_number AS "reference_number?",
                       je.note,
                       (rev.id IS NOT NULL) AS "is_reversed!",
                       rev.id AS "reversal_entry_id?",
                       rev.posted_at AS "reversed_at?",
                       rev.note AS "reversal_reason?",
                       je.created_by,
                       u.id AS "operator_id?",
                       u.display_name AS "operator_display_name?",
                       je.posted_at
                FROM journal_lines jl
                JOIN journal_entries je ON je.id = jl.entry_id
                JOIN journal_lines cp ON cp.id = jl.counterpart_line_id
                JOIN wallets w ON w.ledger_account_id = cp.account_id
                LEFT JOIN journal_entries rev ON rev.reverses_entry_id = je.id
                LEFT JOIN payments p ON p.journal_entry_id = je.id
                LEFT JOIN payment_tenders pt ON pt.journal_line_id = cp.id
                LEFT JOIN users u ON u.id = je.created_by
                WHERE jl.account_id = $1
                  AND je.entry_type = 'receipt'
                  AND jl.line_kind = 'payment'
                  AND (je.seq, jl.line_no) < ($2, $3)
                ORDER BY je.seq DESC, jl.line_no DESC
                LIMIT $4
                "#,
                account_id,
                cursor.seq,
                cursor.line_no,
                limit
            )
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .map(|row| ReceiptPageRow {
                entry_id: row.entry_id,
                wallet_movement_id: row.wallet_movement_id,
                operational_payment_id: row.operational_payment_id,
                doc_number: row.doc_number,
                wallet_id: row.wallet_id,
                payment_method_id: row.payment_method_id,
                amount: row.amount,
                reference_number: row.reference_number,
                note: row.note,
                is_reversed: row.is_reversed,
                reversal_entry_id: row.reversal_entry_id,
                reversed_at: row.reversed_at,
                reversal_reason: row.reversal_reason,
                created_by: row.created_by,
                operator: crate::auth::ActorRef::from_optional(
                    row.operator_id,
                    row.operator_display_name,
                ),
                created_at: row.posted_at,
            })
            .collect()
        }
    };

    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let entry_ids: Vec<Uuid> = rows.iter().map(|row| row.entry_id).collect();
    let alloc_rows: Vec<ReceiptAllocationRow> = sqlx::query_as(
        r#"
        SELECT a.source_line_id AS entry_id,
               COALESCE(tgt_je.sale_id, dn.sale_id) AS sale_id,
               s.doc_number AS sale_doc_number,
               a.amount,
               a.created_at
        FROM ledger_allocations a
        JOIN journal_lines tgt ON tgt.id = a.target_line_id
        JOIN journal_entries tgt_je ON tgt_je.id = tgt.entry_id
        LEFT JOIN debit_notes dn ON dn.id = tgt_je.debit_note_id
        LEFT JOIN sales s ON s.id = COALESCE(tgt_je.sale_id, dn.sale_id)
        WHERE a.source_line_id = ANY($1)
          AND tgt.line_kind = 'charge'
        ORDER BY a.created_at ASC, a.id ASC
        "#,
    )
    .bind(&entry_ids)
    .fetch_all(&mut *conn)
    .await?;

    let mut by_entry: HashMap<Uuid, Vec<ReceiptLogAllocation>> = HashMap::new();
    for alloc in alloc_rows {
        by_entry
            .entry(alloc.entry_id)
            .or_default()
            .push(ReceiptLogAllocation {
                sale_id: alloc.sale_id,
                sale_doc_number: alloc.sale_doc_number,
                amount: alloc.amount,
                created_at: alloc.created_at,
            });
    }

    Ok(rows
        .into_iter()
        .map(|row| {
            let allocations = by_entry.remove(&row.entry_id).unwrap_or_default();
            let allocated_total = allocations.iter().map(|a| a.amount).sum();
            ReceiptLogItem {
                entry_id: row.entry_id,
                wallet_movement_id: row.wallet_movement_id,
                operational_payment_id: row.operational_payment_id,
                doc_number: row.doc_number,
                wallet_id: row.wallet_id,
                payment_method_id: row.payment_method_id,
                amount: row.amount,
                allocated_total,
                allocations,
                reference_number: row.reference_number,
                note: row.note,
                is_reversed: row.is_reversed,
                reversal_entry_id: row.reversal_entry_id,
                reversed_at: row.reversed_at,
                reversal_reason: row.reversal_reason,
                created_by: row.created_by,
                operator: row.operator,
                created_at: row.created_at,
            }
        })
        .collect())
}

/// One payment/receipt line by id (drawer receipt or upfront sale payment).
pub async fn find_receipt_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
    receipt_id: Uuid,
) -> Result<Option<ReceiptLogItem>, RepoError> {
    let Some(account_id) = customer_account_id_in(conn, customer_id).await? else {
        return Ok(None);
    };

    let Some(row) = sqlx::query!(
        r#"
        SELECT jl.id AS entry_id,
               cp.id AS wallet_movement_id,
               p.id AS "operational_payment_id?",
               p.doc_number AS "doc_number?",
               w.id AS wallet_id,
               cp.payment_method_id,
               jl.credit::numeric(20, 2) AS "amount!: Decimal",
               pt.reference_number AS "reference_number?",
               je.note,
               (rev.id IS NOT NULL) AS "is_reversed!",
               rev.id AS "reversal_entry_id?",
               rev.posted_at AS "reversed_at?",
               rev.note AS "reversal_reason?",
               je.created_by,
               u.id AS "operator_id?",
               u.display_name AS "operator_display_name?",
               je.posted_at
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        JOIN journal_lines cp ON cp.id = jl.counterpart_line_id
        JOIN wallets w ON w.ledger_account_id = cp.account_id
        LEFT JOIN journal_entries rev ON rev.reverses_entry_id = je.id
        LEFT JOIN payments p ON p.journal_entry_id = je.id
        LEFT JOIN payment_tenders pt ON pt.journal_line_id = cp.id
        LEFT JOIN users u ON u.id = je.created_by
        WHERE jl.id = $1
          AND jl.account_id = $2
          AND jl.line_kind = 'payment'
        "#,
        receipt_id,
        account_id,
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };

    let allocations: Vec<ReceiptLogAllocation> = sqlx::query_as::<_, ReceiptAllocationRow>(
        r#"
        SELECT a.source_line_id AS entry_id,
               COALESCE(tgt_je.sale_id, dn.sale_id) AS sale_id,
               s.doc_number AS sale_doc_number,
               a.amount,
               a.created_at
        FROM ledger_allocations a
        JOIN journal_lines tgt ON tgt.id = a.target_line_id
        JOIN journal_entries tgt_je ON tgt_je.id = tgt.entry_id
        LEFT JOIN debit_notes dn ON dn.id = tgt_je.debit_note_id
        LEFT JOIN sales s ON s.id = COALESCE(tgt_je.sale_id, dn.sale_id)
        WHERE a.source_line_id = $1
          AND tgt.line_kind = 'charge'
        ORDER BY a.created_at ASC, a.id ASC
        "#,
    )
    .bind(receipt_id)
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|alloc| ReceiptLogAllocation {
        sale_id: alloc.sale_id,
        sale_doc_number: alloc.sale_doc_number,
        amount: alloc.amount,
        created_at: alloc.created_at,
    })
    .collect();

    let allocated_total = allocations.iter().map(|a| a.amount).sum();
    Ok(Some(ReceiptLogItem {
        entry_id: row.entry_id,
        wallet_movement_id: row.wallet_movement_id,
        operational_payment_id: row.operational_payment_id,
        doc_number: row.doc_number,
        wallet_id: row.wallet_id,
        payment_method_id: row.payment_method_id,
        amount: row.amount,
        allocated_total,
        allocations,
        reference_number: row.reference_number,
        note: row.note,
        is_reversed: row.is_reversed,
        reversal_entry_id: row.reversal_entry_id,
        reversed_at: row.reversed_at,
        reversal_reason: row.reversal_reason,
        created_by: row.created_by,
        operator: crate::auth::ActorRef::from_optional(row.operator_id, row.operator_display_name),
        created_at: row.posted_at,
    }))
}

/// One receipt by id with debit-note-aware allocations and the frozen price
/// adjustments of every debit note it allocated against.
pub async fn find_receipt_detail_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
    receipt_id: Uuid,
) -> Result<Option<ReceiptDetail>, RepoError> {
    let Some(receipt) = find_receipt_in(&mut *conn, customer_id, receipt_id).await? else {
        return Ok(None);
    };

    let allocations: Vec<ReceiptAllocationDetail> =
        sqlx::query_as::<_, ReceiptDetailAllocationRow>(
            r#"
        SELECT COALESCE(tgt_je.sale_id, dn.sale_id) AS sale_id,
               s.doc_number AS sale_doc_number,
               dn.id AS debit_note_id,
               dn.doc_number AS debit_note_doc_number,
               a.amount,
               a.created_at
        FROM ledger_allocations a
        JOIN journal_lines tgt ON tgt.id = a.target_line_id
        JOIN journal_entries tgt_je ON tgt_je.id = tgt.entry_id
        LEFT JOIN debit_notes dn ON dn.id = tgt_je.debit_note_id
        LEFT JOIN sales s ON s.id = COALESCE(tgt_je.sale_id, dn.sale_id)
        WHERE a.source_line_id = $1
          AND tgt.line_kind = 'charge'
        ORDER BY a.created_at ASC, a.id ASC
        "#,
        )
        .bind(receipt_id)
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|alloc| ReceiptAllocationDetail {
            sale_id: alloc.sale_id,
            sale_doc_number: alloc.sale_doc_number,
            debit_note_id: alloc.debit_note_id,
            debit_note_doc_number: alloc.debit_note_doc_number,
            amount: alloc.amount,
            created_at: alloc.created_at,
        })
        .collect();

    let adjustment_rows: Vec<ReceiptPriceAdjustmentRow> = sqlx::query_as(
        r#"
        SELECT dn.id,
               dn.doc_number,
               dn.sale_id,
               s.doc_number AS sale_doc_number,
               dn.unpaid_ratio,
               dn.total
        FROM debit_notes dn
        JOIN sales s ON s.id = dn.sale_id
        WHERE dn.customer_id = $2
          AND (
              EXISTS (
                  SELECT 1
                  FROM journal_entries je
                  JOIN journal_lines jl ON jl.entry_id = je.id AND jl.line_kind = 'charge'
                  JOIN ledger_allocations a ON a.target_line_id = jl.id
                  WHERE je.debit_note_id = dn.id
                    AND a.source_line_id = $1
              )
              OR EXISTS (
                  SELECT 1
                  FROM receipt_emitted_debit_notes redn
                  WHERE redn.debit_note_id = dn.id
                    AND redn.receipt_line_id = $1
              )
          )
        ORDER BY dn.doc_number ASC
        "#,
    )
    .bind(receipt_id)
    .bind(customer_id)
    .fetch_all(&mut *conn)
    .await?;

    let debit_note_ids: Vec<Uuid> = adjustment_rows.iter().map(|row| row.id).collect();
    let mut items_by_note: HashMap<Uuid, Vec<ReceiptPriceAdjustmentItem>> = HashMap::new();
    if !debit_note_ids.is_empty() {
        let item_rows: Vec<ReceiptPriceAdjustmentItemRow> = sqlx::query_as(
            r#"
            SELECT debit_note_id,
                   product_name,
                   sku,
                   unit_code,
                   net_quantity,
                   previous_unit_price,
                   new_unit_price,
                   delta_amount
            FROM debit_note_items
            WHERE debit_note_id = ANY($1)
            ORDER BY debit_note_id ASC, id ASC
            "#,
        )
        .bind(&debit_note_ids)
        .fetch_all(&mut *conn)
        .await?;
        for item in item_rows {
            items_by_note
                .entry(item.debit_note_id)
                .or_default()
                .push(ReceiptPriceAdjustmentItem {
                    product_name: item.product_name,
                    sku: item.sku,
                    unit_code: item.unit_code,
                    net_quantity: item.net_quantity,
                    previous_unit_price: item.previous_unit_price,
                    new_unit_price: item.new_unit_price,
                    delta_amount: item.delta_amount,
                });
        }
    }

    let price_adjustments = adjustment_rows
        .into_iter()
        .map(|row| ReceiptPriceAdjustment {
            id: row.id,
            doc_number: row.doc_number,
            sale_id: row.sale_id,
            sale_doc_number: row.sale_doc_number,
            unpaid_ratio: row.unpaid_ratio,
            total: row.total,
            items: items_by_note.remove(&row.id).unwrap_or_default(),
        })
        .collect();

    Ok(Some(ReceiptDetail {
        receipt,
        allocations,
        price_adjustments,
    }))
}

pub async fn list_receivables(
    pool: &PgPool,
    pattern: Option<&[String]>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ReceivableCustomer>, ReceivablesTotals), RepoError> {
    let mut conn = pool.acquire().await?;
    list_receivables_in(&mut conn, pattern, limit, offset).await
}

pub async fn list_receivables_in(
    conn: &mut PgConnection,
    pattern: Option<&[String]>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ReceivableCustomer>, ReceivablesTotals), RepoError> {
    let (items, totals) = receivables_page(conn, pattern, limit, offset).await?;
    if items.is_empty() && offset > 0 {
        let (_, totals) = receivables_page(conn, pattern, 1, 0).await?;
        return Ok((Vec::new(), totals));
    }
    Ok((items, totals))
}

#[derive(sqlx::FromRow)]
struct ReceivableRow {
    customer_id: Uuid,
    customer_name: String,
    tax_id: Option<String>,
    is_active: bool,
    balance: Decimal,
    available_credit: Decimal,
    outstanding_total: Decimal,
    days_0_30: Decimal,
    days_31_60: Decimal,
    days_61_90: Decimal,
    days_90_plus: Decimal,
    items_total: i64,
    total_balance: Decimal,
    total_available_credit: Decimal,
    total_outstanding: Decimal,
    aging_days_0_30: Decimal,
    aging_days_31_60: Decimal,
    aging_days_61_90: Decimal,
    aging_days_90_plus: Decimal,
}

async fn receivables_page(
    conn: &mut PgConnection,
    pattern: Option<&[String]>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ReceivableCustomer>, ReceivablesTotals), RepoError> {
    let rows: Vec<ReceivableRow> = sqlx::query_as(
        r#"
        WITH open_sales AS (
            SELECT
                jl.account_id,
                (jl.debit - COALESCE(alloc.used, 0)) AS outstanding,
                FLOOR(EXTRACT(EPOCH FROM (NOW() - s.completed_at)) / 86400)::bigint AS age_days
            FROM journal_lines jl
            JOIN journal_entries je ON je.id = jl.entry_id
            LEFT JOIN debit_notes dn ON dn.id = je.debit_note_id
            JOIN sales s ON s.id = COALESCE(je.sale_id, dn.sale_id)
            LEFT JOIN LATERAL (
                SELECT SUM(a.amount) AS used
                FROM ledger_allocations a
                JOIN journal_lines src ON src.id = a.source_line_id
                WHERE a.target_line_id = jl.id
                  AND NOT EXISTS (
                      SELECT 1
                      FROM journal_entries rev
                      WHERE rev.reverses_entry_id = src.entry_id
                  )
            ) alloc ON TRUE
            WHERE jl.line_kind = 'charge'
              AND (
                  (je.entry_type = 'sale_completion' AND je.sale_id = s.id)
                  OR (je.entry_type = 'debit_note' AND dn.sale_id = s.id)
              )
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = je.id
              )
              AND jl.debit - COALESCE(alloc.used, 0) > 0
        ),
        aging_by_account AS (
            SELECT
                account_id,
                COALESCE(SUM(outstanding), 0) AS outstanding_total,
                COALESCE(SUM(CASE WHEN age_days <= 30 THEN outstanding ELSE 0 END), 0) AS days_0_30,
                COALESCE(SUM(CASE WHEN age_days BETWEEN 31 AND 60 THEN outstanding ELSE 0 END), 0) AS days_31_60,
                COALESCE(SUM(CASE WHEN age_days BETWEEN 61 AND 90 THEN outstanding ELSE 0 END), 0) AS days_61_90,
                COALESCE(SUM(CASE WHEN age_days > 90 THEN outstanding ELSE 0 END), 0) AS days_90_plus
            FROM open_sales
            GROUP BY account_id
        )
        SELECT
            c.id AS customer_id,
            c.name AS customer_name,
            c.tax_id,
            c.is_active,
            b.balance::numeric(20, 2) AS balance,
            b.available_credit::numeric(20, 2) AS available_credit,
            COALESCE(ag.outstanding_total, 0)::numeric(20, 2) AS outstanding_total,
            COALESCE(ag.days_0_30, 0)::numeric(20, 2) AS days_0_30,
            COALESCE(ag.days_31_60, 0)::numeric(20, 2) AS days_31_60,
            COALESCE(ag.days_61_90, 0)::numeric(20, 2) AS days_61_90,
            COALESCE(ag.days_90_plus, 0)::numeric(20, 2) AS days_90_plus,
            COUNT(*) OVER () AS items_total,
            (SUM(b.balance) OVER ())::numeric AS total_balance,
            (SUM(b.available_credit) OVER ())::numeric AS total_available_credit,
            (SUM(COALESCE(ag.outstanding_total, 0)) OVER ())::numeric AS total_outstanding,
            (SUM(COALESCE(ag.days_0_30, 0)) OVER ())::numeric AS aging_days_0_30,
            (SUM(COALESCE(ag.days_31_60, 0)) OVER ())::numeric AS aging_days_31_60,
            (SUM(COALESCE(ag.days_61_90, 0)) OVER ())::numeric AS aging_days_61_90,
            (SUM(COALESCE(ag.days_90_plus, 0)) OVER ())::numeric AS aging_days_90_plus
        FROM customers c
        JOIN ledger_party_balances b ON b.account_id = c.ledger_account_id
        LEFT JOIN aging_by_account ag ON ag.account_id = c.ledger_account_id
        WHERE (b.balance <> 0 OR b.available_credit <> 0)
          AND public.search_matches($3::text[], concat_ws(' ', c.name, c.tax_id))
        ORDER BY b.balance DESC, lower(c.name) ASC, c.id ASC
        LIMIT $1 OFFSET $2
        "#,
    )
    .bind(limit)
    .bind(offset)
    .bind(pattern)
    .fetch_all(&mut *conn)
    .await?;

    let Some(first) = rows.first() else {
        return Ok((Vec::new(), ReceivablesTotals::default()));
    };

    let totals = ReceivablesTotals {
        items_total: first.items_total,
        total_balance: first.total_balance,
        total_available_credit: first.total_available_credit,
        total_outstanding: first.total_outstanding,
        aging: AgingBuckets {
            days_0_30: first.aging_days_0_30,
            days_31_60: first.aging_days_31_60,
            days_61_90: first.aging_days_61_90,
            days_90_plus: first.aging_days_90_plus,
        },
    };

    let items = rows
        .into_iter()
        .map(|row| ReceivableCustomer {
            customer_id: row.customer_id,
            customer_name: row.customer_name,
            tax_id: row.tax_id,
            is_active: row.is_active,
            balance: row.balance,
            available_credit: row.available_credit,
            outstanding_total: row.outstanding_total,
            aging: AgingBuckets {
                days_0_30: row.days_0_30,
                days_31_60: row.days_31_60,
                days_61_90: row.days_61_90,
                days_90_plus: row.days_90_plus,
            },
        })
        .collect();

    Ok((items, totals))
}

/// What one sale still owes across its original customer AR `charge` line and
/// any active linked debit-note charge lines (or 0 if walk-in / no charge).
pub async fn outstanding_for_sale_in(
    conn: &mut PgConnection,
    sale_id: Uuid,
) -> Result<Decimal, RepoError> {
    let outstanding: Decimal = sqlx::query_scalar(
        r#"
        SELECT COALESCE(
            SUM(jl.debit - COALESCE(alloc.used, 0)),
            0
        )::numeric(20, 2)
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        LEFT JOIN debit_notes dn ON dn.id = je.debit_note_id
        LEFT JOIN LATERAL (
            SELECT SUM(a.amount) AS used
            FROM ledger_allocations a
            JOIN journal_lines src ON src.id = a.source_line_id
            WHERE a.target_line_id = jl.id
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = src.entry_id
              )
        ) alloc ON TRUE
        WHERE jl.line_kind = 'charge'
          AND (
              (je.entry_type = 'sale_completion' AND je.sale_id = $1)
              OR (je.entry_type = 'debit_note' AND dn.sale_id = $1)
          )
          AND jl.debit > 0
          AND NOT EXISTS (
              SELECT 1
              FROM journal_entries rev
              WHERE rev.reverses_entry_id = je.id
          )
        "#,
    )
    .bind(sale_id)
    .fetch_one(&mut *conn)
    .await?;

    Ok(outstanding)
}

#[derive(sqlx::FromRow)]
struct ExistingReceiptRow {
    entry_id: Uuid,
    wallet_movement_id: Uuid,
    operational_payment_id: Option<Uuid>,
    doc_number: Option<i64>,
    reference_number: Option<String>,
    idempotency_hash: Option<String>,
    sale_ids: Vec<Uuid>,
}

pub async fn receipt_by_key_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
    idempotency_key: &str,
) -> Result<Option<ExistingReceipt>, RepoError> {
    let Some(account_id) = customer_account_id_in(conn, customer_id).await? else {
        return Ok(None);
    };

    let row: Option<ExistingReceiptRow> = sqlx::query_as(
        r#"
        SELECT jl.id AS entry_id,
               jl.counterpart_line_id AS wallet_movement_id,
               p.id AS operational_payment_id,
               p.doc_number,
               pt.reference_number,
               je.idempotency_hash,
               COALESCE(
                   (
                       SELECT ARRAY_AGG(x.sale_id ORDER BY x.first_created, x.first_id)
                       FROM (
                           SELECT COALESCE(tgt_je.sale_id, dn.sale_id) AS sale_id,
                                  MIN(a.created_at) AS first_created,
                                  MIN(a.id::text) AS first_id
                           FROM ledger_allocations a
                           JOIN journal_lines tgt
                             ON tgt.id = a.target_line_id
                            AND tgt.line_kind = 'charge'
                           JOIN journal_entries tgt_je ON tgt_je.id = tgt.entry_id
                           LEFT JOIN debit_notes dn ON dn.id = tgt_je.debit_note_id
                           WHERE a.source_line_id = jl.id
                             AND COALESCE(tgt_je.sale_id, dn.sale_id) IS NOT NULL
                           GROUP BY COALESCE(tgt_je.sale_id, dn.sale_id)
                       ) x
                   ),
                   '{}'::uuid[]
               ) AS sale_ids
        FROM journal_entries je
        JOIN journal_lines jl ON jl.entry_id = je.id AND jl.account_id = $1 AND jl.line_kind = 'payment'
        LEFT JOIN payments p ON p.journal_entry_id = je.id
        LEFT JOIN payment_tenders pt ON pt.journal_line_id = jl.counterpart_line_id
        WHERE je.idempotency_scope = $1
          AND je.idempotency_key = $2
          AND je.entry_type = 'receipt'
        "#,
    )
    .bind(account_id)
    .bind(idempotency_key)
    .fetch_optional(&mut *conn)
    .await?;

    Ok(row.map(|row| ExistingReceipt {
        entry_id: row.entry_id,
        wallet_movement_id: row.wallet_movement_id,
        operational_payment_id: row.operational_payment_id,
        doc_number: row.doc_number,
        reference_number: row.reference_number,
        idempotency_hash: row.idempotency_hash,
        sale_ids: row.sale_ids,
    }))
}

pub async fn credit_refund_by_key_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
    idempotency_key: &str,
) -> Result<Option<ExistingCreditRefund>, RepoError> {
    let Some(account_id) = customer_account_id_in(conn, customer_id).await? else {
        return Ok(None);
    };

    let row = sqlx::query!(
        r#"
        SELECT jl.id AS "entry_id!: Uuid",
               jl.counterpart_line_id AS "wallet_movement_id!: Uuid",
               p.id AS "operational_payment_id?",
               p.doc_number AS "doc_number?",
               pt.reference_number AS "reference_number?",
               je.idempotency_hash
        FROM journal_entries je
        JOIN journal_lines jl ON jl.entry_id = je.id AND jl.account_id = $1 AND jl.line_kind = 'credit_refund'
        LEFT JOIN payments p ON p.journal_entry_id = je.id
        LEFT JOIN payment_tenders pt ON pt.journal_line_id = jl.counterpart_line_id
        WHERE je.idempotency_scope = $1
          AND je.idempotency_key = $2
          AND je.entry_type = 'credit_refund'
        "#,
        account_id,
        idempotency_key,
    )
    .fetch_optional(&mut *conn)
    .await?;

    Ok(row.map(|row| ExistingCreditRefund {
        entry_id: row.entry_id,
        wallet_movement_id: row.wallet_movement_id,
        operational_payment_id: row.operational_payment_id,
        doc_number: row.doc_number,
        reference_number: row.reference_number,
        idempotency_hash: row.idempotency_hash,
    }))
}
