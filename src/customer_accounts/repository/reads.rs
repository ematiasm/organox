//! Every read of the customer account ledger: the position queries, the
//! entry and collection logs, the portfolio-wide receivables report, and
//! the replay lookups a writer consults under the customer lock before it
//! writes anything.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::{PgConnection, PgPool};
use std::collections::HashMap;
use uuid::Uuid;

use super::{ExistingCreditRefund, ExistingReceipt, RepoError};
use crate::customer_accounts::model::{
    AccountPosition, AgingBuckets, CustomerAccountEntry, CustomerAccountEntryKind,
    ReceiptLogAllocation, ReceiptLogItem, ReceivableCustomer, ReceivablesTotals, SaleOutstanding,
    StatementOrder,
};

/// The customer's account as of now: balance, usable credit, what is owed.
pub async fn account_position(
    pool: &PgPool,
    customer_id: Uuid,
) -> Result<AccountPosition, RepoError> {
    let mut conn = pool.acquire().await?;
    account_position_in(&mut conn, customer_id).await
}

/// [`account_position`] inside an open transaction.
///
/// One statement, one snapshot: the aggregates and `outstanding_total` are
/// read at the same moment of the ledger, so a position read outside the
/// customer lock can no longer show a balance from one instant and a debt
/// total from the next. The scalar subquery repeats the definition
/// [`outstanding_by_sale_in`] lists — per sale, charge minus cancelled minus
/// allocated, positive rows only — so the two surfaces cannot disagree.
///
/// Write guards never need the debt list: they read
/// [`account_balances_in`] instead, and this full scan stays for the
/// surfaces that actually report `outstanding_total` — and as the oracle
/// the lightweight read is pinned against.
pub async fn account_position_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
) -> Result<AccountPosition, RepoError> {
    let row = sqlx::query!(
        r#"
        WITH entries AS (
            SELECT COALESCE(SUM(amount), 0) AS balance,
                   COALESCE(SUM(CASE WHEN kind IN ('receipt', 'credit_note_credit') THEN -amount ELSE 0 END), 0)
                       AS received,
                   COALESCE(SUM(CASE WHEN kind = 'credit_refund' THEN amount ELSE 0 END), 0)
                       AS refunded
            FROM customer_account_entries
            WHERE customer_id = $1
        ),
        allocated AS (
            SELECT COALESCE(SUM(a.amount), 0) AS total
            FROM customer_account_allocations a
            JOIN customer_account_entries e ON e.id = a.entry_id
            WHERE e.customer_id = $1
        ),
        charges AS (
            SELECT sale_id, SUM(amount) AS charged
            FROM customer_account_entries
            WHERE customer_id = $1 AND kind = 'sale_charge'
            GROUP BY sale_id
        ),
        cancelled AS (
            SELECT sale_id, -SUM(amount) AS cancelled
            FROM customer_account_entries
            WHERE customer_id = $1 AND kind = 'credit_note'
            GROUP BY sale_id
        ),
        sale_allocated AS (
            SELECT a.sale_id, SUM(a.amount) AS allocated
            FROM customer_account_allocations a
            JOIN customer_account_entries e ON e.id = a.entry_id
            WHERE e.customer_id = $1
            GROUP BY a.sale_id
        ),
        debts AS (
            SELECT c.charged - COALESCE(x.cancelled, 0) - COALESCE(l.allocated, 0)
                AS outstanding
            FROM charges c
            LEFT JOIN cancelled x ON x.sale_id = c.sale_id
            LEFT JOIN sale_allocated l ON l.sale_id = c.sale_id
        )
        SELECT balance::numeric(14, 2)                       AS "balance!: Decimal",
               (received - refunded - allocated.total)::numeric(14, 2)
                                                             AS "available_credit!: Decimal",
               COALESCE((SELECT SUM(outstanding) FROM debts WHERE outstanding > 0), 0)
                   ::numeric(14, 2)                          AS "outstanding_total!: Decimal"
        FROM entries, allocated
        "#,
        customer_id
    )
    .fetch_one(&mut *conn)
    .await?;

    Ok(AccountPosition {
        balance: row.balance,
        available_credit: row.available_credit,
        outstanding_total: row.outstanding_total,
    })
}

/// The customer's two balances as of now: the signed balance and the usable
/// credit, without the per-sale debt scan the full position pays for.
pub async fn account_balances(
    pool: &PgPool,
    customer_id: Uuid,
) -> Result<crate::accounts::AccountBalances, RepoError> {
    let mut conn = pool.acquire().await?;
    account_balances_in(&mut conn, customer_id).await
}

/// [`account_balances`] inside an open transaction.
///
/// The two sums every write guard gates on, and nothing else: no `GROUP BY`
/// per sale, no debt join — a guard never pays for the `outstanding_total`
/// it never reads. The columns are the first two of [`account_position_in`]
/// over the same rows, and `tests/customer_accounts.rs` pins the agreement
/// against that full query.
pub async fn account_balances_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
) -> Result<crate::accounts::AccountBalances, RepoError> {
    let row = sqlx::query!(
        r#"
        WITH entries AS (
            SELECT COALESCE(SUM(amount), 0) AS balance,
                   COALESCE(SUM(CASE WHEN kind IN ('receipt', 'credit_note_credit') THEN -amount ELSE 0 END), 0)
                       AS received,
                   COALESCE(SUM(CASE WHEN kind = 'credit_refund' THEN amount ELSE 0 END), 0)
                       AS refunded
            FROM customer_account_entries
            WHERE customer_id = $1
        ),
        allocated AS (
            SELECT COALESCE(SUM(a.amount), 0) AS total
            FROM customer_account_allocations a
            JOIN customer_account_entries e ON e.id = a.entry_id
            WHERE e.customer_id = $1
        )
        SELECT balance::numeric(14, 2)                       AS "balance!: Decimal",
               (received - refunded - allocated.total)::numeric(14, 2)
                                                             AS "available_credit!: Decimal"
        FROM entries, allocated
        "#,
        customer_id
    )
    .fetch_one(&mut *conn)
    .await?;

    Ok(crate::accounts::AccountBalances {
        balance: row.balance,
        available_credit: row.available_credit,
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

/// [`outstanding_by_sale`] inside an open transaction.
pub async fn outstanding_by_sale_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
) -> Result<Vec<SaleOutstanding>, RepoError> {
    let rows = sqlx::query!(
        r#"
        WITH charges AS (
            SELECT sale_id, SUM(amount) AS charged
            FROM customer_account_entries
            WHERE customer_id = $1 AND kind = 'sale_charge'
            GROUP BY sale_id
        ),
        cancelled AS (
            SELECT sale_id, -SUM(amount) AS cancelled
            FROM customer_account_entries
            WHERE customer_id = $1 AND kind = 'credit_note'
            GROUP BY sale_id
        ),
        allocated AS (
            SELECT a.sale_id, SUM(a.amount) AS allocated
            FROM customer_account_allocations a
            JOIN customer_account_entries e ON e.id = a.entry_id
            WHERE e.customer_id = $1
            GROUP BY a.sale_id
        )
        SELECT c.sale_id                             AS "sale_id!: Uuid",
               s.completed_at                        AS "completed_at!: DateTime<Utc>",
               s.due_date,
               c.charged::numeric(14, 2)             AS "charged!: Decimal",
               COALESCE(x.cancelled, 0)::numeric(14, 2) AS "cancelled!: Decimal",
               COALESCE(l.allocated, 0)::numeric(14, 2) AS "allocated!: Decimal",
               (c.charged
                    - COALESCE(x.cancelled, 0)
                    - COALESCE(l.allocated, 0))::numeric(14, 2) AS "outstanding!: Decimal"
        FROM charges c
        JOIN sales s ON s.id = c.sale_id
        LEFT JOIN cancelled x ON x.sale_id = c.sale_id
        LEFT JOIN allocated l ON l.sale_id = c.sale_id
        WHERE c.charged - COALESCE(x.cancelled, 0) - COALESCE(l.allocated, 0) > 0
        ORDER BY s.completed_at, c.sale_id
        "#,
        customer_id
    )
    .fetch_all(&mut *conn)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| SaleOutstanding {
            sale_id: row.sale_id,
            completed_at: row.completed_at,
            due_date: row.due_date,
            charged: row.charged,
            cancelled: row.cancelled,
            allocated: row.allocated,
            outstanding: row.outstanding,
        })
        .collect())
}

/// Whether the customer row exists. Read endpoints answer `404` when it does
/// not, without taking any write lock.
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

/// A bounded window of ledger entries for a customer, each carrying the running
/// balance after it.
///
/// `order` chooses which end of the ledger the window starts from:
/// `oldest_first` counts up from the first entry, `newest_first` counts down
/// from the last one, so a screen opens on the latest activity in one request.
/// The descending order matches `customer_account_entries_customer_created_id_idx`
/// and the ascending order the account index, so both directions stay an index
/// range instead of a sort of the whole ledger.
///
/// The running balance is a window over the whole ledger, not over the page and
/// never over the requested order: `limit`/`offset` only choose which entries
/// come back, so a later page still reports the balance the account really had
/// at that entry instead of restarting from zero.
///
/// The `id` tie-breaker (UUIDv7) keeps the order deterministic when two entries
/// share the same database timestamp.
pub async fn list_entries_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
    order: StatementOrder,
    limit: i64,
    offset: i64,
) -> Result<(Vec<(CustomerAccountEntry, Decimal)>, i64), RepoError> {
    let rows: Vec<EntryPageRow> = match order {
        StatementOrder::OldestFirst => sqlx::query!(
            r#"
        SELECT e.id,
               e.customer_id,
               e.kind AS "kind: CustomerAccountEntryKind",
               e.amount,
               e.sale_id,
               e.credit_note_id,
               e.wallet_movement_id,
               e.note,
               e.created_by,
               u.id AS "operator_id?",
               u.display_name AS "operator_display_name?",
               e.created_at,
               (SUM(e.amount) OVER (
                   ORDER BY e.created_at ASC, e.id ASC
                   ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW
               ))::numeric AS "running_balance!: Decimal",
               COUNT(*) OVER () AS "entries_total!"
        FROM customer_account_entries e
        LEFT JOIN users u ON u.id = e.created_by
        WHERE e.customer_id = $1
        ORDER BY e.created_at ASC, e.id ASC
        LIMIT $2 OFFSET $3
        "#,
            customer_id,
            limit,
            offset
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|row| EntryPageRow {
            entry: CustomerAccountEntry {
                id: row.id,
                customer_id: row.customer_id,
                kind: row.kind,
                amount: row.amount,
                sale_id: row.sale_id,
                credit_note_id: row.credit_note_id,
                wallet_movement_id: row.wallet_movement_id,
                note: row.note,
                created_by: row.created_by,
                operator: crate::auth::ActorRef::from_optional(
                    row.operator_id,
                    row.operator_display_name,
                ),
                created_at: row.created_at,
            },
            running_balance: row.running_balance,
            entries_total: row.entries_total,
        })
        .collect(),

        StatementOrder::NewestFirst => sqlx::query!(
            r#"
        SELECT e.id,
               e.customer_id,
               e.kind AS "kind: CustomerAccountEntryKind",
               e.amount,
               e.sale_id,
               e.credit_note_id,
               e.wallet_movement_id,
               e.note,
               e.created_by,
               u.id AS "operator_id?",
               u.display_name AS "operator_display_name?",
               e.created_at,
               (SUM(e.amount) OVER (
                   ORDER BY e.created_at ASC, e.id ASC
                   ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW
               ))::numeric AS "running_balance!: Decimal",
               COUNT(*) OVER () AS "entries_total!"
        FROM customer_account_entries e
        LEFT JOIN users u ON u.id = e.created_by
        WHERE e.customer_id = $1
        ORDER BY e.created_at DESC, e.id DESC
        LIMIT $2 OFFSET $3
        "#,
            customer_id,
            limit,
            offset
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|row| EntryPageRow {
            entry: CustomerAccountEntry {
                id: row.id,
                customer_id: row.customer_id,
                kind: row.kind,
                amount: row.amount,
                sale_id: row.sale_id,
                credit_note_id: row.credit_note_id,
                wallet_movement_id: row.wallet_movement_id,
                note: row.note,
                created_by: row.created_by,
                operator: crate::auth::ActorRef::from_optional(
                    row.operator_id,
                    row.operator_display_name,
                ),
                created_at: row.created_at,
            },
            running_balance: row.running_balance,
            entries_total: row.entries_total,
        })
        .collect(),
    };

    let entries_total = rows.first().map(|row| row.entries_total).unwrap_or(-1);
    let entries = rows
        .into_iter()
        .map(|row| (row.entry, row.running_balance))
        .collect();

    Ok((entries, entries_total))
}

/// One statement page row, before the window count is split from the entry.
struct EntryPageRow {
    entry: CustomerAccountEntry,
    running_balance: Decimal,
    entries_total: i64,
}

/// Total number of ledger entries for a customer.
///
/// `list_entries_in` reports the count in each row, so this only runs when the
/// requested window is past the end and the page query returns nothing.
pub async fn count_entries_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
) -> Result<i64, RepoError> {
    let count = sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "count!" FROM customer_account_entries WHERE customer_id = $1"#,
        customer_id
    )
    .fetch_one(&mut *conn)
    .await?;

    Ok(count)
}

/// One receipts-log page row before its allocations are attached.
///
/// Both page statements — first and cursor — select these columns, so the
/// allocation follow-up and the item mapping below run once, on whichever
/// page the caller asked for.
struct ReceiptPageRow {
    entry_id: Uuid,
    wallet_movement_id: Uuid,
    wallet_id: Uuid,
    payment_method_id: Option<Uuid>,
    amount: Decimal,
    note: Option<String>,
    created_by: Uuid,
    operator: Option<crate::auth::ActorRef>,
    created_at: DateTime<Utc>,
}

/// Collection write log (`kind = 'receipt'`), newest first, paged by keyset
/// cursor, with each receipt's linked wallet movement and allocations.
///
/// `before_id` is the id of the last row the caller received. It is resolved
/// first by one primary-key probe carrying both the customer predicate and
/// this log's own `kind = 'receipt'` filter: a cursor naming another
/// customer's row, an entry of another log of this customer, or no row at
/// all resolves to nothing, and the answer is an empty page, which is the
/// honest answer: the caller is holding a position this log does not
/// contain.
///
/// The page statements then compare the row constructor `(created_at, id)`
/// against the resolved pair as two scalar parameters. That form is an index
/// range on `customer_account_entries_customer_created_id_idx` in a custom
/// or a generic plan alike — an `OFFSET` would rescan every row above the
/// cursor, and a subquery behind an `IS NULL OR` guard cannot be
/// constant-folded in a cached generic plan, so the deep page would filter
/// from the customer's newest row again.
pub async fn list_receipts_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
    limit: i64,
    before_id: Option<Uuid>,
) -> Result<Vec<ReceiptLogItem>, RepoError> {
    let rows: Vec<ReceiptPageRow> = match before_id {
        // First page: no cursor in the WHERE at all.
        None => sqlx::query!(
            r#"
            SELECT e.id AS entry_id,
                   e.wallet_movement_id AS "wallet_movement_id!: Uuid",
                   wm.wallet_id,
                   wm.payment_method_id,
                   (-e.amount)::numeric(14, 2) AS "amount!: Decimal",
                   wm.note,
                   e.created_by,
                   u.id AS "operator_id?",
                   u.display_name AS "operator_display_name?",
                   e.created_at
            FROM customer_account_entries e
            JOIN wallet_movements wm ON wm.id = e.wallet_movement_id
            LEFT JOIN users u ON u.id = e.created_by
            WHERE e.customer_id = $1
              AND e.kind = 'receipt'
            ORDER BY e.created_at DESC, e.id DESC
            LIMIT $2
            "#,
            customer_id,
            limit
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|row| ReceiptPageRow {
            entry_id: row.entry_id,
            wallet_movement_id: row.wallet_movement_id,
            wallet_id: row.wallet_id,
            payment_method_id: row.payment_method_id,
            amount: row.amount,
            note: row.note,
            created_by: row.created_by,
            operator: crate::auth::ActorRef::from_optional(
                row.operator_id,
                row.operator_display_name,
            ),
            created_at: row.created_at,
        })
        .collect(),

        // Cursor page: `before_id` is resolved first by one primary-key
        // probe carrying the customer predicate and this log's own kind
        // filter, so a row of another customer, an entry of another log of
        // this customer, or no row at all resolves to nothing — and the
        // answer is an empty page, not a page.
        Some(before_id) => {
            let Some(cursor) = sqlx::query!(
                r#"
                SELECT created_at, id
                FROM customer_account_entries
                WHERE id = $1 AND customer_id = $2 AND kind = 'receipt'
                "#,
                before_id,
                customer_id,
            )
            .fetch_optional(&mut *conn)
            .await?
            else {
                return Ok(Vec::new());
            };

            sqlx::query!(
                r#"
                SELECT e.id AS entry_id,
                       e.wallet_movement_id AS "wallet_movement_id!: Uuid",
                       wm.wallet_id,
                       wm.payment_method_id,
                       (-e.amount)::numeric(14, 2) AS "amount!: Decimal",
                       wm.note,
                       e.created_by,
                       u.id AS "operator_id?",
                       u.display_name AS "operator_display_name?",
                       e.created_at
                FROM customer_account_entries e
                JOIN wallet_movements wm ON wm.id = e.wallet_movement_id
                LEFT JOIN users u ON u.id = e.created_by
                WHERE e.customer_id = $1
                  AND e.kind = 'receipt'
                  AND (e.created_at, e.id) < ($2, $3)
                ORDER BY e.created_at DESC, e.id DESC
                LIMIT $4
                "#,
                customer_id,
                cursor.created_at,
                cursor.id,
                limit
            )
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .map(|row| ReceiptPageRow {
                entry_id: row.entry_id,
                wallet_movement_id: row.wallet_movement_id,
                wallet_id: row.wallet_id,
                payment_method_id: row.payment_method_id,
                amount: row.amount,
                note: row.note,
                created_by: row.created_by,
                operator: crate::auth::ActorRef::from_optional(
                    row.operator_id,
                    row.operator_display_name,
                ),
                created_at: row.created_at,
            })
            .collect()
        }
    };

    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let entry_ids: Vec<Uuid> = rows.iter().map(|row| row.entry_id).collect();
    let alloc_rows = sqlx::query!(
        r#"
        SELECT entry_id, sale_id, amount, created_at
        FROM customer_account_allocations
        WHERE entry_id = ANY($1)
        ORDER BY created_at ASC, id ASC
        "#,
        &entry_ids
    )
    .fetch_all(&mut *conn)
    .await?;

    let mut by_entry: HashMap<Uuid, Vec<ReceiptLogAllocation>> = HashMap::new();
    for alloc in alloc_rows {
        by_entry
            .entry(alloc.entry_id)
            .or_default()
            .push(ReceiptLogAllocation {
                sale_id: alloc.sale_id,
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
                wallet_id: row.wallet_id,
                payment_method_id: row.payment_method_id,
                amount: row.amount,
                allocated_total,
                allocations,
                note: row.note,
                created_by: row.created_by,
                operator: row.operator,
                created_at: row.created_at,
            }
        })
        .collect())
}

/// One receipt by ledger entry id, scoped by customer and kind.
///
/// The collection log is bounded, so a document older than the newest page is
/// not there to be found; this answers it directly. A row of another customer,
/// or of another kind of entry on this account, never resolves.
pub async fn find_receipt_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
    receipt_id: Uuid,
) -> Result<Option<ReceiptLogItem>, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT e.id AS entry_id,
               e.wallet_movement_id AS "wallet_movement_id!: Uuid",
               wm.wallet_id,
               wm.payment_method_id,
               (-e.amount)::numeric(14, 2) AS "amount!: Decimal",
               wm.note,
               e.created_by,
               u.id AS "operator_id?",
               u.display_name AS "operator_display_name?",
               e.created_at
        FROM customer_account_entries e
        JOIN wallet_movements wm ON wm.id = e.wallet_movement_id
        LEFT JOIN users u ON u.id = e.created_by
        WHERE e.customer_id = $1
          AND e.id = $2
          AND e.kind = 'receipt'
        "#,
        customer_id,
        receipt_id
    )
    .fetch_optional(&mut *conn)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let allocations = sqlx::query!(
        r#"
        SELECT sale_id, amount, created_at
        FROM customer_account_allocations
        WHERE entry_id = $1
        ORDER BY created_at ASC, id ASC
        "#,
        row.entry_id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|alloc| ReceiptLogAllocation {
        sale_id: alloc.sale_id,
        amount: alloc.amount,
        created_at: alloc.created_at,
    })
    .collect::<Vec<_>>();
    let allocated_total = allocations.iter().map(|alloc| alloc.amount).sum();

    Ok(Some(ReceiptLogItem {
        entry_id: row.entry_id,
        wallet_movement_id: row.wallet_movement_id,
        wallet_id: row.wallet_id,
        payment_method_id: row.payment_method_id,
        amount: row.amount,
        allocated_total,
        allocations,
        note: row.note,
        created_by: row.created_by,
        operator: crate::auth::ActorRef::from_optional(row.operator_id, row.operator_display_name),
        created_at: row.created_at,
    }))
}

/// Portfolio-wide receivables report: one row per customer with an open
/// position (`balance != 0` or `available_credit != 0`), plus totals over the
/// whole matching report.
///
/// `pattern` is a finished `LIKE` pattern built by [`crate::search::contains`]
/// and matched against the customer name or tax id, so a search box reaches a
/// customer who is not on the loaded page. `limit`/`offset` choose which
/// customers come back; the totals are window aggregates over the filtered
/// set, so they describe every matching customer no matter which page the
/// caller asked for.
///
/// Elapsed whole days `floor((now - completed_at) / 86400)` partition every
/// open sale into exactly one bucket (`<= 30`, `31..=60`, `61..=90`, `> 90`),
/// so the four buckets always sum to `outstanding_total`.
pub async fn list_receivables(
    pool: &PgPool,
    pattern: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ReceivableCustomer>, ReceivablesTotals), RepoError> {
    let mut conn = pool.acquire().await?;
    list_receivables_in(&mut conn, pattern, limit, offset).await
}

/// [`list_receivables`] inside an open transaction (such as a `REPEATABLE READ,
/// READ ONLY` snapshot).
pub async fn list_receivables_in(
    conn: &mut PgConnection,
    pattern: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ReceivableCustomer>, ReceivablesTotals), RepoError> {
    let (items, totals) = receivables_page(conn, pattern, limit, offset).await?;

    // A window past the end has no rows to carry the aggregates, and answering
    // zeroed totals for a report that has customers would be a lie. Only
    // re-read when `offset > 0` (an empty first page proves the report is empty)
    // and bound the fallback to `LIMIT 1` so window totals come back in one row.
    if items.is_empty() && offset > 0 {
        let (_, totals) = receivables_page(conn, pattern, 1, 0).await?;
        return Ok((Vec::new(), totals));
    }

    Ok((items, totals))
}

async fn receivables_page(
    conn: &mut PgConnection,
    pattern: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ReceivableCustomer>, ReceivablesTotals), RepoError> {
    let rows = sqlx::query!(
        r#"
        WITH entry_totals AS (
            SELECT
                customer_id,
                COALESCE(SUM(amount), 0) AS balance,
                COALESCE(SUM(CASE WHEN kind IN ('receipt', 'credit_note_credit') THEN -amount ELSE 0 END), 0) AS received,
                COALESCE(SUM(CASE WHEN kind = 'credit_refund' THEN amount ELSE 0 END), 0)
                    AS refunded
            FROM customer_account_entries
            GROUP BY customer_id
        ),
        customer_allocated AS (
            SELECT e.customer_id, COALESCE(SUM(a.amount), 0) AS total
            FROM customer_account_allocations a
            JOIN customer_account_entries e ON e.id = a.entry_id
            GROUP BY e.customer_id
        ),
        charges AS (
            SELECT customer_id, sale_id, SUM(amount) AS charged
            FROM customer_account_entries
            WHERE kind = 'sale_charge'
            GROUP BY customer_id, sale_id
        ),
        cancelled AS (
            SELECT customer_id, sale_id, -SUM(amount) AS cancelled
            FROM customer_account_entries
            WHERE kind = 'credit_note'
            GROUP BY customer_id, sale_id
        ),
        sale_allocated AS (
            SELECT e.customer_id, a.sale_id, SUM(a.amount) AS allocated
            FROM customer_account_allocations a
            JOIN customer_account_entries e ON e.id = a.entry_id
            GROUP BY e.customer_id, a.sale_id
        ),
        open_sales AS (
            SELECT
                ch.customer_id,
                (ch.charged - COALESCE(cx.cancelled, 0) - COALESCE(sa.allocated, 0))
                    AS outstanding,
                FLOOR(EXTRACT(EPOCH FROM (NOW() - s.completed_at)) / 86400)::bigint AS age_days
            FROM charges ch
            JOIN sales s ON s.id = ch.sale_id
            LEFT JOIN cancelled cx
                   ON cx.customer_id = ch.customer_id AND cx.sale_id = ch.sale_id
            LEFT JOIN sale_allocated sa
                   ON sa.customer_id = ch.customer_id AND sa.sale_id = ch.sale_id
            WHERE ch.charged - COALESCE(cx.cancelled, 0) - COALESCE(sa.allocated, 0) > 0
        ),
        aging_by_customer AS (
            SELECT
                customer_id,
                COALESCE(SUM(outstanding), 0) AS outstanding_total,
                COALESCE(SUM(CASE WHEN age_days <= 30 THEN outstanding ELSE 0 END), 0)
                    AS days_0_30,
                COALESCE(SUM(CASE WHEN age_days BETWEEN 31 AND 60 THEN outstanding ELSE 0 END), 0)
                    AS days_31_60,
                COALESCE(SUM(CASE WHEN age_days BETWEEN 61 AND 90 THEN outstanding ELSE 0 END), 0)
                    AS days_61_90,
                COALESCE(SUM(CASE WHEN age_days > 90 THEN outstanding ELSE 0 END), 0)
                    AS days_90_plus
            FROM open_sales
            GROUP BY customer_id
        )
        SELECT
            c.id AS "customer_id!",
            c.name AS "customer_name!",
            c.tax_id,
            c.is_active AS "is_active!",
            et.balance::numeric(14, 2) AS "balance!: Decimal",
            (et.received - et.refunded - COALESCE(ca.total, 0))::numeric(14, 2)
                AS "available_credit!: Decimal",
            COALESCE(ag.outstanding_total, 0)::numeric(14, 2) AS "outstanding_total!: Decimal",
            COALESCE(ag.days_0_30, 0)::numeric(14, 2) AS "days_0_30!: Decimal",
            COALESCE(ag.days_31_60, 0)::numeric(14, 2) AS "days_31_60!: Decimal",
            COALESCE(ag.days_61_90, 0)::numeric(14, 2) AS "days_61_90!: Decimal",
            COALESCE(ag.days_90_plus, 0)::numeric(14, 2) AS "days_90_plus!: Decimal",
            COUNT(*) OVER () AS "items_total!",
            (SUM(et.balance) OVER ())::numeric AS "total_balance!: Decimal",
            (SUM(et.received - et.refunded - COALESCE(ca.total, 0)) OVER ())
                ::numeric AS "total_available_credit!: Decimal",
            (SUM(COALESCE(ag.outstanding_total, 0)) OVER ())::numeric
                AS "total_outstanding!: Decimal",
            (SUM(COALESCE(ag.days_0_30, 0)) OVER ())::numeric
                AS "aging_days_0_30!: Decimal",
            (SUM(COALESCE(ag.days_31_60, 0)) OVER ())::numeric
                AS "aging_days_31_60!: Decimal",
            (SUM(COALESCE(ag.days_61_90, 0)) OVER ())::numeric
                AS "aging_days_61_90!: Decimal",
            (SUM(COALESCE(ag.days_90_plus, 0)) OVER ())::numeric
                AS "aging_days_90_plus!: Decimal"
        FROM entry_totals et
        JOIN customers c ON c.id = et.customer_id
        LEFT JOIN customer_allocated ca ON ca.customer_id = et.customer_id
        LEFT JOIN aging_by_customer ag ON ag.customer_id = et.customer_id
        WHERE (
                et.balance <> 0
                OR (et.received - et.refunded - COALESCE(ca.total, 0)) <> 0
              )
          -- One box at the counter: a name or a document fragment both count.
          AND (
                $3::text IS NULL
                OR c.name ILIKE $3::text ESCAPE E'\\'
                OR c.tax_id ILIKE $3::text ESCAPE E'\\'
              )
        ORDER BY et.balance DESC, lower(c.name) ASC, c.id ASC
        LIMIT $1 OFFSET $2
        "#,
        limit,
        offset,
        pattern
    )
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

/// What one sale still owes, on the same definition [`outstanding_by_sale_in`]
/// lists: its charge, minus the notes that cancelled part of it, minus the
/// receipts allocated to it. Derived per sale, because a writer has to check
/// one allocation without reading the customer's whole debt list.
pub async fn outstanding_for_sale_in(
    conn: &mut PgConnection,
    sale_id: Uuid,
) -> Result<Decimal, RepoError> {
    let outstanding = sqlx::query_scalar!(
        r#"
        WITH charge AS (
            SELECT COALESCE(SUM(amount), 0) AS charged
            FROM customer_account_entries
            WHERE sale_id = $1 AND kind = 'sale_charge'
        ),
        cancelled AS (
            SELECT COALESCE(-SUM(amount), 0) AS cancelled
            FROM customer_account_entries
            WHERE sale_id = $1 AND kind = 'credit_note'
        ),
        allocated AS (
            SELECT COALESCE(SUM(amount), 0) AS allocated
            FROM customer_account_allocations
            WHERE sale_id = $1
        )
        SELECT (charge.charged - cancelled.cancelled - allocated.allocated)::numeric(14, 2)
               AS "outstanding!: Decimal"
        FROM charge, cancelled, allocated
        "#,
        sale_id
    )
    .fetch_one(&mut *conn)
    .await?;

    Ok(outstanding)
}

/// The receipt an idempotency key already collected, or none. One small read,
/// meant to run under the customer lock and before anything is written: the
/// lock is what makes the lookup race-free, and answering a replay without
/// writing is the whole point of the key. The kind is pinned to `receipt`
/// because only a receipt carries a key today, and an idempotency key found
/// on any other kind would be a bug worth refusing rather than replaying.
pub async fn receipt_by_key_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
    idempotency_key: &str,
) -> Result<Option<ExistingReceipt>, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT e.id                                AS "entry_id!: Uuid",
               e.wallet_movement_id               AS "wallet_movement_id!: Uuid",
               e.idempotency_hash,
               COALESCE(
                   ARRAY_REMOVE(ARRAY_AGG(a.sale_id ORDER BY a.id), NULL),
                   '{}'
               )                                  AS "sale_ids!: Vec<Uuid>"
        FROM customer_account_entries e
        LEFT JOIN customer_account_allocations a ON a.entry_id = e.id
        WHERE e.customer_id = $1 AND e.idempotency_key = $2 AND e.kind = 'receipt'
        GROUP BY e.id, e.wallet_movement_id, e.idempotency_hash
        "#,
        customer_id,
        idempotency_key,
    )
    .fetch_optional(&mut *conn)
    .await?;

    Ok(row.map(|row| ExistingReceipt {
        entry_id: row.entry_id,
        wallet_movement_id: row.wallet_movement_id,
        idempotency_hash: row.idempotency_hash,
        sale_ids: row.sale_ids,
    }))
}

/// Look up an existing credit refund by `(customer_id, idempotency_key)` under
/// the customer lock before writing anything. Pinned to `credit_refund` so a
/// key already used by a `receipt` is refused by the unique index rather than
/// replayed across kinds.
pub async fn credit_refund_by_key_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
    idempotency_key: &str,
) -> Result<Option<ExistingCreditRefund>, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT id                 AS "entry_id!: Uuid",
               wallet_movement_id AS "wallet_movement_id!: Uuid",
               idempotency_hash
        FROM customer_account_entries
        WHERE customer_id = $1 AND idempotency_key = $2 AND kind = 'credit_refund'
        "#,
        customer_id,
        idempotency_key,
    )
    .fetch_optional(&mut *conn)
    .await?;

    Ok(row.map(|row| ExistingCreditRefund {
        entry_id: row.entry_id,
        wallet_movement_id: row.wallet_movement_id,
        idempotency_hash: row.idempotency_hash,
    }))
}
