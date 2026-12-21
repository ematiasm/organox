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
    ReceiptLogAllocation, ReceiptLogItem, ReceivableCustomer, ReceivablesTotals, SaleOutstanding,
    StatementOrder,
};
use crate::ledger::{self, JournalLineKind};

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

pub async fn outstanding_by_sale_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
) -> Result<Vec<SaleOutstanding>, RepoError> {
    let Some(account_id) = customer_account_id_in(conn, customer_id).await? else {
        return Ok(Vec::new());
    };

    let rows = sqlx::query!(
        r#"
        SELECT je.sale_id AS "sale_id!: Uuid",
               s.doc_number,
               s.completed_at AS "completed_at!: DateTime<Utc>",
               s.due_date,
               jl.debit::numeric(14, 2) AS "charged!: Decimal",
               COALESCE(alloc.cancelled, 0)::numeric(14, 2) AS "cancelled!: Decimal",
               COALESCE(alloc.allocated, 0)::numeric(14, 2) AS "allocated!: Decimal",
               (jl.debit - COALESCE(alloc.cancelled, 0) - COALESCE(alloc.allocated, 0))
                   ::numeric(14, 2) AS "outstanding!: Decimal"
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        JOIN sales s ON s.id = je.sale_id
        LEFT JOIN LATERAL (
            SELECT
                SUM(CASE WHEN src.line_kind = 'return_credit' THEN a.amount ELSE 0 END) AS cancelled,
                SUM(CASE WHEN src.line_kind = 'payment' THEN a.amount ELSE 0 END) AS allocated
            FROM ledger_allocations a
            JOIN journal_lines src ON src.id = a.source_line_id
            WHERE a.target_line_id = jl.id
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = src.entry_id
              )
        ) alloc ON TRUE
        WHERE jl.account_id = $1
          AND jl.line_kind = 'charge'
          AND NOT EXISTS (
              SELECT 1
              FROM journal_entries rev
              WHERE rev.reverses_entry_id = je.id
          )
          AND jl.debit - COALESCE(alloc.cancelled, 0) - COALESCE(alloc.allocated, 0) > 0
        ORDER BY s.completed_at ASC, je.sale_id ASC
        "#,
        account_id
    )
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

/// A bounded window of AR ledger entries for a customer ordered strictly by
/// `(je.seq, jl.line_no)`, each carrying its running balance immediately after
/// it.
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

    struct EntryPageRow {
        entry: CustomerAccountEntry,
        running_balance: Decimal,
        entries_total: i64,
    }

    let rows: Vec<EntryPageRow> = match order {
        StatementOrder::OldestFirst => sqlx::query!(
            r#"
            SELECT jl.id,
                   je.id AS journal_entry_id,
                   je.seq,
                   jl.line_no,
                   jl.line_kind AS "line_kind: JournalLineKind",
                   (jl.debit - jl.credit)::numeric(14, 2) AS "amount!: Decimal",
                   CASE
                       WHEN COALESCE(je.sale_id, rev_orig_je.sale_id) IS NOT NULL
                           THEN COALESCE(je.sale_id, rev_orig_je.sale_id)
                       WHEN COALESCE(je.credit_note_id, rev_orig_je.credit_note_id) IS NOT NULL
                           THEN cn.sale_id
                       ELSE NULL
                   END AS sale_id,
                   COALESCE(je.credit_note_id, rev_orig_je.credit_note_id) AS credit_note_id,
                   CASE
                       WHEN jl.line_kind = 'charge' THEN s.doc_number
                       WHEN jl.line_kind IN ('return_credit', 'return_refund') THEN cn.doc_number
                       WHEN jl.line_kind IN ('payment', 'credit_refund') THEN p.doc_number
                       WHEN jl.line_kind = 'reversal_leg' THEN
                           CASE
                               WHEN rev_orig_jl.line_kind = 'charge' THEN s.doc_number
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
                   pt.reference_number AS "reference_number?",
                   CASE
                       WHEN jl.line_kind = 'reversal_leg' THEN NULL
                       ELSE jl.counterpart_line_id
                   END AS wallet_movement_id,
                   je.note,
                   (rev.id IS NOT NULL) AS "is_reversed!",
                   je.reverses_entry_id,
                   je.created_by,
                   u.id AS "operator_id?",
                   u.display_name AS "operator_display_name?",
                   je.posted_at,
                   (SUM(jl.debit - jl.credit) OVER (
                       ORDER BY je.seq ASC, jl.line_no ASC
                       ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW
                   ))::numeric(14, 2) AS "running_balance!: Decimal",
                   COUNT(*) OVER () AS "entries_total!"
            FROM journal_lines jl
            JOIN journal_entries je ON je.id = jl.entry_id
            LEFT JOIN journal_entries rev ON rev.reverses_entry_id = je.id
            LEFT JOIN journal_entries rev_orig_je ON rev_orig_je.id = je.reverses_entry_id
            LEFT JOIN journal_lines rev_orig_jl
              ON rev_orig_jl.id = jl.counterpart_line_id
             AND jl.line_kind = 'reversal_leg'
            LEFT JOIN sales s ON s.id = COALESCE(je.sale_id, rev_orig_je.sale_id)
            LEFT JOIN credit_notes cn ON cn.id = COALESCE(je.credit_note_id, rev_orig_je.credit_note_id)
            LEFT JOIN payments p ON p.journal_entry_id = COALESCE(je.reverses_entry_id, je.id)
            LEFT JOIN payment_tenders pt
              ON pt.journal_line_id = jl.counterpart_line_id
             AND jl.line_kind <> 'reversal_leg'
            LEFT JOIN users u ON u.id = je.created_by
            WHERE jl.account_id = $1
            ORDER BY je.seq ASC, jl.line_no ASC
            LIMIT $2 OFFSET $3
            "#,
            account_id,
            limit,
            offset
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|row| EntryPageRow {
            entry: CustomerAccountEntry {
                id: row.id,
                journal_entry_id: row.journal_entry_id,
                seq: row.seq,
                line_no: row.line_no,
                customer_id,
                kind: CustomerAccountEntryKind::from_line_kind(row.line_kind),
                amount: row.amount,
                sale_id: row.sale_id,
                credit_note_id: row.credit_note_id,
                doc_number: row.doc_number,
                operational_payment_id: row.operational_payment_id,
                reference_number: row.reference_number,
                wallet_movement_id: row.wallet_movement_id,
                note: row.note,
                is_reversed: row.is_reversed,
                reverses_entry_id: row.reverses_entry_id,
                created_by: row.created_by,
                operator: crate::auth::ActorRef::from_optional(
                    row.operator_id,
                    row.operator_display_name,
                ),
                created_at: row.posted_at,
            },
            running_balance: row.running_balance,
            entries_total: row.entries_total,
        })
        .collect(),

        StatementOrder::NewestFirst => sqlx::query!(
            r#"
            SELECT jl.id,
                   je.id AS journal_entry_id,
                   je.seq,
                   jl.line_no,
                   jl.line_kind AS "line_kind: JournalLineKind",
                   (jl.debit - jl.credit)::numeric(14, 2) AS "amount!: Decimal",
                   CASE
                       WHEN COALESCE(je.sale_id, rev_orig_je.sale_id) IS NOT NULL
                           THEN COALESCE(je.sale_id, rev_orig_je.sale_id)
                       WHEN COALESCE(je.credit_note_id, rev_orig_je.credit_note_id) IS NOT NULL
                           THEN cn.sale_id
                       ELSE NULL
                   END AS sale_id,
                   COALESCE(je.credit_note_id, rev_orig_je.credit_note_id) AS credit_note_id,
                   CASE
                       WHEN jl.line_kind = 'charge' THEN s.doc_number
                       WHEN jl.line_kind IN ('return_credit', 'return_refund') THEN cn.doc_number
                       WHEN jl.line_kind IN ('payment', 'credit_refund') THEN p.doc_number
                       WHEN jl.line_kind = 'reversal_leg' THEN
                           CASE
                               WHEN rev_orig_jl.line_kind = 'charge' THEN s.doc_number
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
                   pt.reference_number AS "reference_number?",
                   CASE
                       WHEN jl.line_kind = 'reversal_leg' THEN NULL
                       ELSE jl.counterpart_line_id
                   END AS wallet_movement_id,
                   je.note,
                   (rev.id IS NOT NULL) AS "is_reversed!",
                   je.reverses_entry_id,
                   je.created_by,
                   u.id AS "operator_id?",
                   u.display_name AS "operator_display_name?",
                   je.posted_at,
                   (SUM(jl.debit - jl.credit) OVER (
                       ORDER BY je.seq ASC, jl.line_no ASC
                       ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW
                   ))::numeric(14, 2) AS "running_balance!: Decimal",
                   COUNT(*) OVER () AS "entries_total!"
            FROM journal_lines jl
            JOIN journal_entries je ON je.id = jl.entry_id
            LEFT JOIN journal_entries rev ON rev.reverses_entry_id = je.id
            LEFT JOIN journal_entries rev_orig_je ON rev_orig_je.id = je.reverses_entry_id
            LEFT JOIN journal_lines rev_orig_jl
              ON rev_orig_jl.id = jl.counterpart_line_id
             AND jl.line_kind = 'reversal_leg'
            LEFT JOIN sales s ON s.id = COALESCE(je.sale_id, rev_orig_je.sale_id)
            LEFT JOIN credit_notes cn ON cn.id = COALESCE(je.credit_note_id, rev_orig_je.credit_note_id)
            LEFT JOIN payments p ON p.journal_entry_id = COALESCE(je.reverses_entry_id, je.id)
            LEFT JOIN payment_tenders pt
              ON pt.journal_line_id = jl.counterpart_line_id
             AND jl.line_kind <> 'reversal_leg'
            LEFT JOIN users u ON u.id = je.created_by
            WHERE jl.account_id = $1
            ORDER BY je.seq DESC, jl.line_no DESC
            LIMIT $2 OFFSET $3
            "#,
            account_id,
            limit,
            offset
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|row| EntryPageRow {
            entry: CustomerAccountEntry {
                id: row.id,
                journal_entry_id: row.journal_entry_id,
                seq: row.seq,
                line_no: row.line_no,
                customer_id,
                kind: CustomerAccountEntryKind::from_line_kind(row.line_kind),
                amount: row.amount,
                sale_id: row.sale_id,
                credit_note_id: row.credit_note_id,
                doc_number: row.doc_number,
                operational_payment_id: row.operational_payment_id,
                reference_number: row.reference_number,
                wallet_movement_id: row.wallet_movement_id,
                note: row.note,
                is_reversed: row.is_reversed,
                reverses_entry_id: row.reverses_entry_id,
                created_by: row.created_by,
                operator: crate::auth::ActorRef::from_optional(
                    row.operator_id,
                    row.operator_display_name,
                ),
                created_at: row.posted_at,
            },
            running_balance: row.running_balance,
            entries_total: row.entries_total,
        })
        .collect(),
    };

    let entries_total = rows.first().map(|r| r.entries_total).unwrap_or(-1);
    let entries = rows
        .into_iter()
        .map(|r| (r.entry, r.running_balance))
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
                   jl.credit::numeric(14, 2) AS "amount!: Decimal",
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
                       jl.credit::numeric(14, 2) AS "amount!: Decimal",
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
    let alloc_rows = sqlx::query!(
        r#"
        SELECT a.source_line_id AS entry_id,
               tgt_je.sale_id AS "sale_id!: Uuid",
               s.doc_number AS sale_doc_number,
               a.amount,
               a.created_at
        FROM ledger_allocations a
        JOIN journal_lines tgt ON tgt.id = a.target_line_id
        JOIN journal_entries tgt_je ON tgt_je.id = tgt.entry_id
        LEFT JOIN sales s ON s.id = tgt_je.sale_id
        WHERE a.source_line_id = ANY($1)
          AND tgt.line_kind = 'charge'
        ORDER BY a.created_at ASC, a.id ASC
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
               jl.credit::numeric(14, 2) AS "amount!: Decimal",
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

    let allocations: Vec<ReceiptLogAllocation> = sqlx::query!(
        r#"
        SELECT tgt_je.sale_id AS "sale_id!: Uuid",
               s.doc_number AS sale_doc_number,
               a.amount,
               a.created_at
        FROM ledger_allocations a
        JOIN journal_lines tgt ON tgt.id = a.target_line_id
        JOIN journal_entries tgt_je ON tgt_je.id = tgt.entry_id
        LEFT JOIN sales s ON s.id = tgt_je.sale_id
        WHERE a.source_line_id = $1
          AND tgt.line_kind = 'charge'
        ORDER BY a.created_at ASC, a.id ASC
        "#,
        receipt_id,
    )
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

pub async fn list_receivables(
    pool: &PgPool,
    pattern: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ReceivableCustomer>, ReceivablesTotals), RepoError> {
    let mut conn = pool.acquire().await?;
    list_receivables_in(&mut conn, pattern, limit, offset).await
}

pub async fn list_receivables_in(
    conn: &mut PgConnection,
    pattern: Option<&str>,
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

async fn receivables_page(
    conn: &mut PgConnection,
    pattern: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ReceivableCustomer>, ReceivablesTotals), RepoError> {
    let rows = sqlx::query!(
        r#"
        WITH open_sales AS (
            SELECT
                jl.account_id,
                (jl.debit - COALESCE(alloc.used, 0)) AS outstanding,
                FLOOR(EXTRACT(EPOCH FROM (NOW() - s.completed_at)) / 86400)::bigint AS age_days
            FROM journal_lines jl
            JOIN journal_entries je ON je.id = jl.entry_id
            JOIN sales s ON s.id = je.sale_id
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
            c.id AS "customer_id!",
            c.name AS "customer_name!",
            c.tax_id,
            c.is_active AS "is_active!",
            b.balance::numeric(14, 2) AS "balance!: Decimal",
            b.available_credit::numeric(14, 2) AS "available_credit!: Decimal",
            COALESCE(ag.outstanding_total, 0)::numeric(14, 2) AS "outstanding_total!: Decimal",
            COALESCE(ag.days_0_30, 0)::numeric(14, 2) AS "days_0_30!: Decimal",
            COALESCE(ag.days_31_60, 0)::numeric(14, 2) AS "days_31_60!: Decimal",
            COALESCE(ag.days_61_90, 0)::numeric(14, 2) AS "days_61_90!: Decimal",
            COALESCE(ag.days_90_plus, 0)::numeric(14, 2) AS "days_90_plus!: Decimal",
            COUNT(*) OVER () AS "items_total!",
            (SUM(b.balance) OVER ())::numeric AS "total_balance!: Decimal",
            (SUM(b.available_credit) OVER ())::numeric AS "total_available_credit!: Decimal",
            (SUM(COALESCE(ag.outstanding_total, 0)) OVER ())::numeric AS "total_outstanding!: Decimal",
            (SUM(COALESCE(ag.days_0_30, 0)) OVER ())::numeric AS "aging_days_0_30!: Decimal",
            (SUM(COALESCE(ag.days_31_60, 0)) OVER ())::numeric AS "aging_days_31_60!: Decimal",
            (SUM(COALESCE(ag.days_61_90, 0)) OVER ())::numeric AS "aging_days_61_90!: Decimal",
            (SUM(COALESCE(ag.days_90_plus, 0)) OVER ())::numeric AS "aging_days_90_plus!: Decimal"
        FROM customers c
        JOIN ledger_party_balances b ON b.account_id = c.ledger_account_id
        LEFT JOIN aging_by_account ag ON ag.account_id = c.ledger_account_id
        WHERE (b.balance <> 0 OR b.available_credit <> 0)
          AND (
                $3::text IS NULL
                OR c.name ILIKE $3::text ESCAPE E'\\'
                OR c.tax_id ILIKE $3::text ESCAPE E'\\'
              )
        ORDER BY b.balance DESC, lower(c.name) ASC, c.id ASC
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

/// What one sale still owes on its customer AR `charge` line (or 0 if walk-in
/// / no charge).
pub async fn outstanding_for_sale_in(
    conn: &mut PgConnection,
    sale_id: Uuid,
) -> Result<Decimal, RepoError> {
    let outstanding = sqlx::query_scalar!(
        r#"
        SELECT COALESCE(
            (
                SELECT (jl.debit - COALESCE(alloc.used, 0))::numeric(14, 2)
                FROM journal_lines jl
                JOIN journal_entries je ON je.id = jl.entry_id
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
                  AND je.sale_id = $1
                  AND jl.debit > 0
                  AND NOT EXISTS (
                      SELECT 1
                      FROM journal_entries rev
                      WHERE rev.reverses_entry_id = je.id
                  )
            ),
            0
        )::numeric(14, 2) AS "outstanding!: Decimal"
        "#,
        sale_id
    )
    .fetch_one(&mut *conn)
    .await?;

    Ok(outstanding)
}

pub async fn receipt_by_key_in(
    conn: &mut PgConnection,
    customer_id: Uuid,
    idempotency_key: &str,
) -> Result<Option<ExistingReceipt>, RepoError> {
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
               je.idempotency_hash,
               COALESCE(
                   ARRAY_REMOVE(ARRAY_AGG(tgt_je.sale_id ORDER BY a.id), NULL),
                   '{}'
               ) AS "sale_ids!: Vec<Uuid>"
        FROM journal_entries je
        JOIN journal_lines jl ON jl.entry_id = je.id AND jl.account_id = $1 AND jl.line_kind = 'payment'
        LEFT JOIN payments p ON p.journal_entry_id = je.id
        LEFT JOIN payment_tenders pt ON pt.journal_line_id = jl.counterpart_line_id
        LEFT JOIN ledger_allocations a ON a.source_line_id = jl.id
        LEFT JOIN journal_lines tgt ON tgt.id = a.target_line_id AND tgt.line_kind = 'charge'
        LEFT JOIN journal_entries tgt_je ON tgt_je.id = tgt.entry_id
        WHERE je.idempotency_scope = $1
          AND je.idempotency_key = $2
          AND je.entry_type = 'receipt'
        GROUP BY jl.id, jl.counterpart_line_id, p.id, p.doc_number, pt.reference_number, je.idempotency_hash
        "#,
        account_id,
        idempotency_key,
    )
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
