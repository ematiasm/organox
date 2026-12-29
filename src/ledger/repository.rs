//! Database access for the unified double-entry sub-ledger (ADR 0015).

use rust_decimal::Decimal;
use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use super::model::{
    AccountLock, IdempotentEntry, JournalEntrySource, JournalEntryType, JournalLineKind,
    LedgerAccountKind, NewAllocation, NewJournalEntry, NewJournalLine, NewReversal, OpenChargeLine,
    PartyBalance, PostedEntry, PostingSide, ReversalError, ReversalOutcome, TrialBalanceAccountRow,
    TrialBalanceReport,
};
use crate::accounts::UnappliedEntry;
use crate::error::AppError;

/// Domain tag mixed into the advisory lock key so ledger account locks never
/// collide with unrelated advisory lock namespaces.
const LEDGER_LOCK_SEED: u64 = 0x4C45_4447_4552_0001;

fn lock_key(account_id: Uuid) -> i64 {
    let bytes = account_id.as_bytes();
    let hi = u64::from_be_bytes(bytes[0..8].try_into().expect("8 bytes"));
    let lo = u64::from_be_bytes(bytes[8..16].try_into().expect("8 bytes"));
    (hi ^ lo.rotate_left(13) ^ LEDGER_LOCK_SEED) as i64
}

/// Acquire a transaction-scoped PostgreSQL advisory lock for one ledger
/// account, serializing all mutations and allocation decisions on that account.
pub async fn lock_account(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> Result<AccountLock, sqlx::Error> {
    sqlx::query!("SELECT pg_advisory_xact_lock($1)", lock_key(account_id))
        .execute(&mut *conn)
        .await?;
    Ok(AccountLock::new(account_id))
}

/// Create a new operational ledger account (`wallet`, `customer_ar`, or
/// `supplier_ap`) with its canonical normal side.
pub async fn create_account(
    conn: &mut PgConnection,
    kind: LedgerAccountKind,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    let normal_side = kind.normal_side();
    sqlx::query!(
        r#"
        INSERT INTO ledger_accounts (id, kind, normal_side)
        VALUES ($1, $2, $3)
        "#,
        id,
        kind as LedgerAccountKind,
        normal_side as PostingSide,
    )
    .execute(&mut *conn)
    .await?;
    Ok(id)
}

/// Insert one balanced journal entry header and all its lines with sequential
/// `line_no = 1..=N`. Commit-time database triggers enforce `>= 2` lines and
/// `SUM(debit) = SUM(credit)`.
pub async fn post_entry(
    conn: &mut PgConnection,
    entry: NewJournalEntry<'_>,
) -> Result<PostedEntry, sqlx::Error> {
    let (
        sale_id,
        purchase_id,
        credit_note_id,
        debit_note_id,
        purchase_return_id,
        expense_id,
        payroll_settlement_id,
    ) = match entry.source {
        JournalEntrySource::None => (None, None, None, None, None, None, None),
        JournalEntrySource::Sale(id) => (Some(id), None, None, None, None, None, None),
        JournalEntrySource::Purchase(id) => (None, Some(id), None, None, None, None, None),
        JournalEntrySource::CreditNote(id) => (None, None, Some(id), None, None, None, None),
        JournalEntrySource::DebitNote(id) => (None, None, None, Some(id), None, None, None),
        JournalEntrySource::PurchaseReturn(id) => (None, None, None, None, Some(id), None, None),
        JournalEntrySource::Expense(id) => (None, None, None, None, None, Some(id), None),
        JournalEntrySource::PayrollSettlement(id) => (None, None, None, None, None, None, Some(id)),
    };

    let header: (i64, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        r#"
        INSERT INTO journal_entries
            (id, entry_type, sale_id, purchase_id, credit_note_id, purchase_return_id,
             debit_note_id, expense_id, payroll_settlement_id, reverses_entry_id,
             idempotency_scope, idempotency_key, idempotency_hash, note, created_by)
        VALUES ($1, $2::journal_entry_type, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
                $14, $15)
        RETURNING seq, posted_at
        "#,
    )
    .bind(entry.id)
    .bind(entry.entry_type.as_str())
    .bind(sale_id)
    .bind(purchase_id)
    .bind(credit_note_id)
    .bind(purchase_return_id)
    .bind(debit_note_id)
    .bind(expense_id)
    .bind(payroll_settlement_id)
    .bind(entry.reverses_entry_id)
    .bind(entry.idempotency_scope)
    .bind(entry.idempotency_key)
    .bind(entry.idempotency_hash)
    .bind(entry.note)
    .bind(entry.created_by)
    .fetch_one(&mut *conn)
    .await?;

    for (idx, line) in entry.lines.into_iter().enumerate() {
        let line_no = i16::try_from(idx + 1).expect("journal entry line count fits i16");
        sqlx::query!(
            r#"
            INSERT INTO journal_lines
                (id, entry_id, line_no, account_id, line_kind, debit, credit,
                 payment_method_id, counterpart_line_id)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            "#,
            line.id,
            entry.id,
            line_no,
            line.account_id,
            line.line_kind as JournalLineKind,
            line.debit,
            line.credit,
            line.payment_method_id,
            line.counterpart_line_id,
        )
        .execute(&mut *conn)
        .await?;
    }

    Ok(PostedEntry {
        id: entry.id,
        seq: header.0,
        posted_at: header.1,
    })
}

fn violated_constraint(err: &sqlx::Error) -> Option<&str> {
    match err {
        sqlx::Error::Database(db) => db.constraint(),
        _ => None,
    }
}

/// Post a 1:1 mirrored contra-entry reversal for an existing journal entry.
///
/// Locks the target `journal_entries` row `FOR UPDATE`, supports scoped
/// idempotent retries with payload hash verification, rejects missing targets,
/// reversal-of-reversal attempts, and double reversals, and posts mirrored
/// `reversal_leg` lines with swapped debit/credit preserving `account_id`,
/// `payment_method_id`, and `counterpart_line_id = Some(original_line.id)`.
pub async fn post_reversal(
    conn: &mut PgConnection,
    reversal: NewReversal<'_>,
) -> Result<ReversalOutcome, ReversalError> {
    let target = sqlx::query!(
        r#"
        SELECT entry_type AS "entry_type: JournalEntryType"
        FROM journal_entries
        WHERE id = $1
        FOR UPDATE
        "#,
        reversal.reverses_entry_id,
    )
    .fetch_optional(&mut *conn)
    .await?;

    let Some(target) = target else {
        return Err(ReversalError::TargetNotFound(reversal.reverses_entry_id));
    };

    let (idem_scope, idem_key, idem_hash) = match (
        reversal.idempotency_scope,
        reversal
            .idempotency_key
            .map(str::trim)
            .filter(|key| !key.is_empty()),
    ) {
        (Some(scope), Some(key)) => (Some(scope), Some(key), reversal.idempotency_hash),
        _ => (None, None, None),
    };

    if let (Some(scope), Some(key)) = (idem_scope, idem_key) {
        let existing = sqlx::query!(
            r#"
            SELECT id,
                   seq,
                   posted_at,
                   entry_type AS "entry_type: JournalEntryType",
                   reverses_entry_id,
                   idempotency_hash
            FROM journal_entries
            WHERE idempotency_scope = $1
              AND idempotency_key = $2
            "#,
            scope,
            key,
        )
        .fetch_optional(&mut *conn)
        .await?;

        if let Some(existing) = existing {
            if existing.entry_type == JournalEntryType::Reversal
                && existing.reverses_entry_id == Some(reversal.reverses_entry_id)
                && existing.idempotency_hash.as_deref() == idem_hash
            {
                return Ok(ReversalOutcome {
                    entry: PostedEntry {
                        id: existing.id,
                        seq: existing.seq,
                        posted_at: existing.posted_at,
                    },
                    replayed: true,
                });
            }
            return Err(ReversalError::IdempotencyConflict);
        }
    }

    if target.entry_type == JournalEntryType::Reversal {
        return Err(ReversalError::TargetIsReversal(reversal.reverses_entry_id));
    }

    let already_reversed = sqlx::query_scalar!(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM journal_entries
            WHERE reverses_entry_id = $1
        ) AS "exists!"
        "#,
        reversal.reverses_entry_id,
    )
    .fetch_one(&mut *conn)
    .await?;

    if already_reversed {
        return Err(ReversalError::AlreadyReversed(reversal.reverses_entry_id));
    }

    let orig_lines = sqlx::query!(
        r#"
        SELECT id, account_id, debit, credit, payment_method_id
        FROM journal_lines
        WHERE entry_id = $1
        ORDER BY line_no ASC
        "#,
        reversal.reverses_entry_id,
    )
    .fetch_all(&mut *conn)
    .await?;

    let lines: Vec<NewJournalLine> = orig_lines
        .into_iter()
        .map(|orig| NewJournalLine {
            id: Uuid::now_v7(),
            account_id: orig.account_id,
            line_kind: JournalLineKind::ReversalLeg,
            debit: orig.credit,
            credit: orig.debit,
            payment_method_id: orig.payment_method_id,
            counterpart_line_id: Some(orig.id),
        })
        .collect();

    let trimmed_note = reversal.note.map(str::trim).filter(|s| !s.is_empty());

    let posted = post_entry(
        &mut *conn,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::Reversal,
            source: JournalEntrySource::None,
            reverses_entry_id: Some(reversal.reverses_entry_id),
            idempotency_scope: idem_scope,
            idempotency_key: idem_key,
            idempotency_hash: idem_hash,
            note: trimmed_note,
            created_by: reversal.created_by,
            lines,
        },
    )
    .await
    .map_err(|err| match violated_constraint(&err) {
        Some("journal_entries_reverses_entry_id_key") => {
            ReversalError::AlreadyReversed(reversal.reverses_entry_id)
        }
        Some("journal_entries_idempotency_uniq") => ReversalError::IdempotencyConflict,
        _ => ReversalError::Database(err),
    })?;

    Ok(ReversalOutcome {
        entry: posted,
        replayed: false,
    })
}

/// Returns `true` when any active (non-reversed) `credit_refund` journal entry
/// allocates from a credit source line belonging to `entry_id`.
pub async fn has_active_downstream_credit_refund<'e, E>(
    executor: E,
    entry_id: Uuid,
) -> Result<bool, AppError>
where
    E: PgExecutor<'e>,
{
    let active = sqlx::query_scalar!(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM ledger_allocations a
            JOIN journal_lines src ON src.id = a.source_line_id
            JOIN journal_lines tgt ON tgt.id = a.target_line_id
            WHERE src.entry_id = $1
              AND tgt.line_kind = 'credit_refund'
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = tgt.entry_id
              )
        ) AS "exists!"
        "#,
        entry_id,
    )
    .fetch_one(executor)
    .await
    .map_err(|err| {
        tracing::error!(
            error = %err,
            entry_id = %entry_id,
            "failed to check downstream credit refunds"
        );
        AppError::Internal("could not verify downstream credit refunds".into())
    })?;

    Ok(active)
}

/// Insert one or more append-only allocations linking credit source lines to
/// charge or refund target lines on the same AR/AP account.
pub async fn insert_allocations(
    conn: &mut PgConnection,
    allocs: &[NewAllocation],
) -> Result<(), sqlx::Error> {
    if allocs.is_empty() {
        return Ok(());
    }

    let mut ids = Vec::with_capacity(allocs.len());
    let mut source_ids = Vec::with_capacity(allocs.len());
    let mut target_ids = Vec::with_capacity(allocs.len());
    let mut amounts = Vec::with_capacity(allocs.len());

    for alloc in allocs {
        ids.push(Uuid::now_v7());
        source_ids.push(alloc.source_line_id);
        target_ids.push(alloc.target_line_id);
        amounts.push(alloc.amount);
    }

    sqlx::query!(
        r#"
        INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
        SELECT * FROM UNNEST($1::uuid[], $2::uuid[], $3::uuid[], $4::numeric[])
        "#,
        &ids,
        &source_ids,
        &target_ids,
        &amounts,
    )
    .execute(&mut *conn)
    .await?;

    Ok(())
}

/// Look up an existing journal entry by `(idempotency_scope, entry_type, key)`.
pub async fn find_idempotent_entry(
    conn: &mut PgConnection,
    scope: Uuid,
    entry_type: JournalEntryType,
    key: &str,
) -> Result<Option<IdempotentEntry>, sqlx::Error> {
    let row = sqlx::query!(
        r#"
        SELECT id, seq, idempotency_hash
        FROM journal_entries
        WHERE idempotency_scope = $1
          AND entry_type = $2
          AND idempotency_key = $3
        "#,
        scope,
        entry_type as JournalEntryType,
        key,
    )
    .fetch_optional(&mut *conn)
    .await?;

    Ok(row.map(|r| IdempotentEntry {
        id: r.id,
        seq: r.seq,
        idempotency_hash: r.idempotency_hash,
    }))
}

/// Read derived balances for one AR or AP account from the single-source view
/// `ledger_party_balances`.
pub async fn party_balance<'e, E>(
    executor: E,
    account_id: Uuid,
) -> Result<PartyBalance, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let row = sqlx::query!(
        r#"
        SELECT balance AS "balance!: Decimal",
               charged_total AS "charged_total!: Decimal",
               credited_total AS "credited_total!: Decimal",
               outstanding_total AS "outstanding_total!: Decimal",
               available_credit AS "available_credit!: Decimal"
        FROM ledger_party_balances
        WHERE account_id = $1
        "#,
        account_id,
    )
    .fetch_optional(executor)
    .await?;

    Ok(match row {
        Some(r) => PartyBalance {
            balance: r.balance,
            charged_total: r.charged_total,
            credited_total: r.credited_total,
            outstanding_total: r.outstanding_total,
            available_credit: r.available_credit,
        },
        None => PartyBalance {
            balance: Decimal::ZERO,
            charged_total: Decimal::ZERO,
            credited_total: Decimal::ZERO,
            outstanding_total: Decimal::ZERO,
            available_credit: Decimal::ZERO,
        },
    })
}

/// Read derived balance for one wallet from `ledger_wallet_balances`.
pub async fn wallet_balance<'e, E>(executor: E, wallet_id: Uuid) -> Result<Decimal, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let balance = sqlx::query_scalar!(
        r#"
        SELECT balance AS "balance!: Decimal"
        FROM ledger_wallet_balances
        WHERE wallet_id = $1
        "#,
        wallet_id,
    )
    .fetch_optional(executor)
    .await?
    .unwrap_or(Decimal::ZERO);

    Ok(balance)
}

/// Unapplied credit sources (`payment` or `return_credit` lines with remaining
/// allocatable amount > 0) for one AR/AP account.
///
/// When `preferred_wallet_account_id` is supplied (used by credit refunds to
/// preserve physical wallet correspondence), sources backed by that wallet
/// appear first; ties break strictly by `(je.seq ASC, jl.line_no ASC)`.
pub async fn unapplied_credit_sources(
    conn: &mut PgConnection,
    account_id: Uuid,
    preferred_wallet_account_id: Option<Uuid>,
) -> Result<Vec<UnappliedEntry>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"
        SELECT jl.id AS entry_id,
               ((jl.debit + jl.credit) - COALESCE(a.used, 0))::numeric(14,2)
                   AS "available!: Decimal"
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        LEFT JOIN journal_lines cp ON cp.id = jl.counterpart_line_id
        LEFT JOIN LATERAL (
            SELECT SUM(la.amount) AS used
            FROM ledger_allocations la
            JOIN journal_lines tgt ON tgt.id = la.target_line_id
            WHERE la.source_line_id = jl.id
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = tgt.entry_id
              )
        ) a ON TRUE
        WHERE jl.account_id = $1
          AND jl.line_kind IN ('payment', 'return_credit')
          AND NOT EXISTS (
              SELECT 1
              FROM journal_entries rev
              WHERE rev.reverses_entry_id = je.id
          )
          AND (jl.debit + jl.credit) - COALESCE(a.used, 0) > 0
        ORDER BY
            CASE
                WHEN $2::uuid IS NOT NULL AND cp.account_id = $2::uuid THEN 0
                ELSE 1
            END ASC,
            je.seq ASC,
            jl.line_no ASC
        "#,
        account_id,
        preferred_wallet_account_id,
    )
    .fetch_all(&mut *conn)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| UnappliedEntry {
            entry_id: r.entry_id,
            available: r.available,
        })
        .collect())
}

/// Look up the `charge` line for a completed sale on an AR account,
/// returning `(charge_line_id, total_charge, already_allocated)`.
pub async fn charge_line_for_sale<'e, E>(
    executor: E,
    account_id: Uuid,
    sale_id: Uuid,
) -> Result<Option<(Uuid, Decimal, Decimal)>, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let row = sqlx::query!(
        r#"
        SELECT jl.id,
               (jl.debit + jl.credit)::numeric(14,2) AS "charged!: Decimal",
               COALESCE(a.allocated, 0)::numeric(14,2) AS "allocated!: Decimal"
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        LEFT JOIN LATERAL (
            SELECT SUM(la.amount) AS allocated
            FROM ledger_allocations la
            JOIN journal_lines src ON src.id = la.source_line_id
            WHERE la.target_line_id = jl.id
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = src.entry_id
              )
        ) a ON TRUE
        WHERE jl.account_id = $1
          AND jl.line_kind = 'charge'
          AND je.sale_id = $2
          AND NOT EXISTS (
              SELECT 1
              FROM journal_entries rev
              WHERE rev.reverses_entry_id = je.id
          )
        "#,
        account_id,
        sale_id,
    )
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|r| (r.id, r.charged, r.allocated)))
}

/// Open `charge` lines for a sale's customer AR account, including the
/// original sale charge and every active linked debit-note charge, ordered
/// deterministically by `(je.seq ASC, jl.line_no ASC)`.
pub async fn open_charge_lines_for_sale<'e, E>(
    executor: E,
    sale_id: Uuid,
) -> Result<Vec<OpenChargeLine>, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    sqlx::query_as::<_, OpenChargeLine>(
        r#"
        SELECT jl.id AS line_id,
               je.id AS entry_id,
               je.entry_type AS entry_type,
               je.debit_note_id AS debit_note_id,
               (jl.debit + jl.credit)::numeric(14,2) AS charged,
               COALESCE(a.allocated, 0)::numeric(14,2) AS allocated,
               ((jl.debit + jl.credit) - COALESCE(a.allocated, 0))::numeric(14,2) AS outstanding,
               je.seq AS seq,
               jl.line_no AS line_no
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        LEFT JOIN debit_notes dn ON dn.id = je.debit_note_id
        LEFT JOIN LATERAL (
            SELECT SUM(la.amount) AS allocated
            FROM ledger_allocations la
            JOIN journal_lines src ON src.id = la.source_line_id
            WHERE la.target_line_id = jl.id
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = src.entry_id
              )
        ) a ON TRUE
        WHERE jl.line_kind = 'charge'
          AND (
              (je.entry_type = 'sale_completion' AND je.sale_id = $1)
              OR (je.entry_type = 'debit_note' AND dn.sale_id = $1)
          )
          AND NOT EXISTS (
              SELECT 1
              FROM journal_entries rev
              WHERE rev.reverses_entry_id = je.id
          )
          AND (jl.debit + jl.credit) - COALESCE(a.allocated, 0) > 0
        ORDER BY je.seq ASC, jl.line_no ASC
        "#,
    )
    .bind(sale_id)
    .fetch_all(executor)
    .await
}

/// Look up the `charge` line for a completed purchase on an AP account,
/// returning `(charge_line_id, total_charge, already_allocated)`.
pub async fn charge_line_for_purchase<'e, E>(
    executor: E,
    account_id: Uuid,
    purchase_id: Uuid,
) -> Result<Option<(Uuid, Decimal, Decimal)>, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let row = sqlx::query!(
        r#"
        SELECT jl.id,
               (jl.debit + jl.credit)::numeric(14,2) AS "charged!: Decimal",
               COALESCE(a.allocated, 0)::numeric(14,2) AS "allocated!: Decimal"
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        LEFT JOIN LATERAL (
            SELECT SUM(la.amount) AS allocated
            FROM ledger_allocations la
            JOIN journal_lines src ON src.id = la.source_line_id
            WHERE la.target_line_id = jl.id
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = src.entry_id
              )
        ) a ON TRUE
        WHERE jl.account_id = $1
          AND jl.line_kind = 'charge'
          AND je.purchase_id = $2
          AND NOT EXISTS (
              SELECT 1
              FROM journal_entries rev
              WHERE rev.reverses_entry_id = je.id
          )
        "#,
        account_id,
        purchase_id,
    )
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|r| (r.id, r.charged, r.allocated)))
}

/// Which typed return document owns the refund `cash_leg` lines that reduce a
/// tender's remaining refundable capacity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnDocumentKind {
    CreditNote,
    PurchaseReturn,
}

/// One cash tender that paid a sale or purchase (upfront or later from the
/// counterparty drawer — unified under Option A) with its remaining refundable
/// capacity.
#[derive(Debug, Clone)]
pub struct RefundableTender {
    pub wallet_id: Uuid,
    pub wallet_account_id: Uuid,
    pub wallet_name: String,
    pub payment_method_id: Uuid,
    pub payment_method_name: String,
    pub remaining: Decimal,
}

/// Remaining cash-refundable capacity per `(wallet, payment_method)` for a
/// registered counterparty's sale or purchase `charge` line.
///
/// Under Option A, both upfront payments and later drawer receipts/payments
/// land as `payment` lines allocated to the `charge` line and linked 1:1 via
/// `counterpart_line_id` to their wallet `cash_leg`. Prior `return_refund`
/// cash legs on return documents belonging to the same sale/purchase are
/// subtracted per tender.
pub async fn allocated_tenders_for_charge<'e, E>(
    executor: E,
    charge_line_id: Uuid,
    return_document_kind: ReturnDocumentKind,
    return_ids: &[Uuid],
) -> Result<Vec<RefundableTender>, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let rows = match return_document_kind {
        ReturnDocumentKind::CreditNote => sqlx::query!(
            r#"
            WITH paid_by_tender AS (
                SELECT w.id AS wallet_id,
                       w.ledger_account_id AS wallet_account_id,
                       cp.payment_method_id,
                       SUM(a.amount) AS paid,
                       MIN(je.seq) AS first_seq,
                       MIN(jl.line_no) AS first_line_no
                FROM ledger_allocations a
                JOIN journal_lines jl ON jl.id = a.source_line_id
                JOIN journal_lines tgt ON tgt.id = a.target_line_id
                JOIN journal_entries je ON je.id = jl.entry_id
                JOIN journal_lines cp ON cp.id = jl.counterpart_line_id
                JOIN wallets w ON w.ledger_account_id = cp.account_id
                WHERE a.target_line_id = $1
                  AND jl.line_kind = 'payment'
                  AND cp.payment_method_id IS NOT NULL
                  AND NOT EXISTS (
                      SELECT 1
                      FROM journal_entries rev
                      WHERE rev.reverses_entry_id = je.id
                  )
                  AND NOT EXISTS (
                      SELECT 1
                      FROM journal_entries rev
                      WHERE rev.reverses_entry_id = tgt.entry_id
                  )
                GROUP BY w.id, w.ledger_account_id, cp.payment_method_id
            ),
            refunded_by_tender AS (
                SELECT w.id AS wallet_id,
                       jl.payment_method_id,
                       SUM(jl.debit + jl.credit) AS refunded
                FROM journal_lines jl
                JOIN journal_entries je ON je.id = jl.entry_id
                JOIN wallets w ON w.ledger_account_id = jl.account_id
                WHERE jl.line_kind = 'cash_leg'
                  AND je.credit_note_id = ANY($2::uuid[])
                  AND jl.payment_method_id IS NOT NULL
                  AND NOT EXISTS (
                      SELECT 1
                      FROM journal_entries rev
                      WHERE rev.reverses_entry_id = je.id
                  )
                GROUP BY w.id, jl.payment_method_id
            )
            SELECT p.wallet_id AS "wallet_id!: Uuid",
                   p.wallet_account_id AS "wallet_account_id!: Uuid",
                   w.name AS "wallet_name!",
                   p.payment_method_id AS "payment_method_id!: Uuid",
                   pm.name AS "payment_method_name!",
                   GREATEST(p.paid - COALESCE(r.refunded, 0), 0)::numeric(14,2)
                       AS "remaining!: Decimal"
            FROM paid_by_tender p
            JOIN wallets w ON w.id = p.wallet_id
            JOIN payment_methods pm ON pm.id = p.payment_method_id
            LEFT JOIN refunded_by_tender r
                   ON r.wallet_id = p.wallet_id
                  AND r.payment_method_id = p.payment_method_id
            WHERE p.paid - COALESCE(r.refunded, 0) > 0
            ORDER BY p.first_seq ASC, p.first_line_no ASC, p.wallet_id ASC, p.payment_method_id ASC
            "#,
            charge_line_id,
            return_ids,
        )
        .fetch_all(executor)
        .await?
        .into_iter()
        .map(|r| RefundableTender {
            wallet_id: r.wallet_id,
            wallet_account_id: r.wallet_account_id,
            wallet_name: r.wallet_name,
            payment_method_id: r.payment_method_id,
            payment_method_name: r.payment_method_name,
            remaining: r.remaining,
        })
        .collect(),
        ReturnDocumentKind::PurchaseReturn => sqlx::query!(
            r#"
            WITH paid_by_tender AS (
                SELECT w.id AS wallet_id,
                       w.ledger_account_id AS wallet_account_id,
                       cp.payment_method_id,
                       SUM(a.amount) AS paid,
                       MIN(je.seq) AS first_seq,
                       MIN(jl.line_no) AS first_line_no
                FROM ledger_allocations a
                JOIN journal_lines jl ON jl.id = a.source_line_id
                JOIN journal_lines tgt ON tgt.id = a.target_line_id
                JOIN journal_entries je ON je.id = jl.entry_id
                JOIN journal_lines cp ON cp.id = jl.counterpart_line_id
                JOIN wallets w ON w.ledger_account_id = cp.account_id
                WHERE a.target_line_id = $1
                  AND jl.line_kind = 'payment'
                  AND cp.payment_method_id IS NOT NULL
                  AND NOT EXISTS (
                      SELECT 1
                      FROM journal_entries rev
                      WHERE rev.reverses_entry_id = je.id
                  )
                  AND NOT EXISTS (
                      SELECT 1
                      FROM journal_entries rev
                      WHERE rev.reverses_entry_id = tgt.entry_id
                  )
                GROUP BY w.id, w.ledger_account_id, cp.payment_method_id
            ),
            refunded_by_tender AS (
                SELECT w.id AS wallet_id,
                       jl.payment_method_id,
                       SUM(jl.debit + jl.credit) AS refunded
                FROM journal_lines jl
                JOIN journal_entries je ON je.id = jl.entry_id
                JOIN wallets w ON w.ledger_account_id = jl.account_id
                WHERE jl.line_kind = 'cash_leg'
                  AND je.purchase_return_id = ANY($2::uuid[])
                  AND jl.payment_method_id IS NOT NULL
                  AND NOT EXISTS (
                      SELECT 1
                      FROM journal_entries rev
                      WHERE rev.reverses_entry_id = je.id
                  )
                GROUP BY w.id, jl.payment_method_id
            )
            SELECT p.wallet_id AS "wallet_id!: Uuid",
                   p.wallet_account_id AS "wallet_account_id!: Uuid",
                   w.name AS "wallet_name!",
                   p.payment_method_id AS "payment_method_id!: Uuid",
                   pm.name AS "payment_method_name!",
                   GREATEST(p.paid - COALESCE(r.refunded, 0), 0)::numeric(14,2)
                       AS "remaining!: Decimal"
            FROM paid_by_tender p
            JOIN wallets w ON w.id = p.wallet_id
            JOIN payment_methods pm ON pm.id = p.payment_method_id
            LEFT JOIN refunded_by_tender r
                   ON r.wallet_id = p.wallet_id
                  AND r.payment_method_id = p.payment_method_id
            WHERE p.paid - COALESCE(r.refunded, 0) > 0
            ORDER BY p.first_seq ASC, p.first_line_no ASC, p.wallet_id ASC, p.payment_method_id ASC
            "#,
            charge_line_id,
            return_ids,
        )
        .fetch_all(executor)
        .await?
        .into_iter()
        .map(|r| RefundableTender {
            wallet_id: r.wallet_id,
            wallet_account_id: r.wallet_account_id,
            wallet_name: r.wallet_name,
            payment_method_id: r.payment_method_id,
            payment_method_name: r.payment_method_name,
            remaining: r.remaining,
        })
        .collect(),
    };

    Ok(rows)
}

/// Remaining cash-refundable capacity per `(wallet, payment_method)` for a
/// registered customer's sale, aggregating payments allocated to the sale's
/// original `sale_completion` charge and every active linked debit-note charge.
/// Prior `return_refund` cash legs on credit notes of the same sale are
/// subtracted per tender.
pub async fn allocated_tenders_for_sale<'e, E>(
    executor: E,
    sale_id: Uuid,
    credit_note_ids: &[Uuid],
) -> Result<Vec<RefundableTender>, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let rows: Vec<(Uuid, Uuid, String, Uuid, String, Decimal)> = sqlx::query_as(
        r#"
        WITH sale_charge_lines AS (
            SELECT jl.id AS line_id
            FROM journal_lines jl
            JOIN journal_entries je ON je.id = jl.entry_id
            LEFT JOIN debit_notes dn ON dn.id = je.debit_note_id
            WHERE jl.line_kind = 'charge'
              AND jl.debit > 0
              AND (
                  (je.entry_type = 'sale_completion' AND je.sale_id = $1)
                  OR (je.entry_type = 'debit_note' AND dn.sale_id = $1)
              )
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = je.id
              )
        ),
        paid_by_tender AS (
            SELECT w.id AS wallet_id,
                   w.ledger_account_id AS wallet_account_id,
                   cp.payment_method_id,
                   SUM(a.amount) AS paid,
                   MIN(je.seq) AS first_seq,
                   MIN(jl.line_no) AS first_line_no
            FROM ledger_allocations a
            JOIN sale_charge_lines scl ON scl.line_id = a.target_line_id
            JOIN journal_lines jl ON jl.id = a.source_line_id
            JOIN journal_entries je ON je.id = jl.entry_id
            JOIN journal_lines cp ON cp.id = jl.counterpart_line_id
            JOIN wallets w ON w.ledger_account_id = cp.account_id
            WHERE jl.line_kind = 'payment'
              AND cp.payment_method_id IS NOT NULL
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = je.id
              )
            GROUP BY w.id, w.ledger_account_id, cp.payment_method_id
        ),
        refunded_by_tender AS (
            SELECT w.id AS wallet_id,
                   jl.payment_method_id,
                   SUM(jl.debit + jl.credit) AS refunded
            FROM journal_lines jl
            JOIN journal_entries je ON je.id = jl.entry_id
            JOIN wallets w ON w.ledger_account_id = jl.account_id
            WHERE jl.line_kind = 'cash_leg'
              AND je.credit_note_id = ANY($2::uuid[])
              AND jl.payment_method_id IS NOT NULL
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = je.id
              )
            GROUP BY w.id, jl.payment_method_id
        )
        SELECT p.wallet_id,
               p.wallet_account_id,
               w.name,
               p.payment_method_id,
               pm.name,
               GREATEST(p.paid - COALESCE(r.refunded, 0), 0)::numeric(14,2)
        FROM paid_by_tender p
        JOIN wallets w ON w.id = p.wallet_id
        JOIN payment_methods pm ON pm.id = p.payment_method_id
        LEFT JOIN refunded_by_tender r
               ON r.wallet_id = p.wallet_id
              AND r.payment_method_id = p.payment_method_id
        WHERE p.paid - COALESCE(r.refunded, 0) > 0
        ORDER BY p.first_seq ASC, p.first_line_no ASC, p.wallet_id ASC, p.payment_method_id ASC
        "#,
    )
    .bind(sale_id)
    .bind(credit_note_ids)
    .fetch_all(executor)
    .await?;

    Ok(rows
        .into_iter()
        .map(
            |(
                wallet_id,
                wallet_account_id,
                wallet_name,
                payment_method_id,
                payment_method_name,
                remaining,
            )| RefundableTender {
                wallet_id,
                wallet_account_id,
                wallet_name,
                payment_method_id,
                payment_method_name,
                remaining,
            },
        )
        .collect())
}

/// Remaining cash-refundable capacity per `(wallet, payment_method)` for an
/// anonymous walk-in sale (no AR `charge` line).
pub async fn walkin_tenders_for_sale<'e, E>(
    executor: E,
    sale_id: Uuid,
    credit_note_ids: &[Uuid],
) -> Result<Vec<RefundableTender>, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let rows = sqlx::query!(
        r#"
        WITH paid_by_tender AS (
            SELECT w.id AS wallet_id,
                   w.ledger_account_id AS wallet_account_id,
                   jl.payment_method_id,
                   SUM(jl.debit) AS paid,
                   MIN(je.seq) AS first_seq,
                   MIN(jl.line_no) AS first_line_no
            FROM journal_lines jl
            JOIN journal_entries je ON je.id = jl.entry_id
            JOIN wallets w ON w.ledger_account_id = jl.account_id
            WHERE je.entry_type = 'sale_completion'
              AND je.sale_id = $1
              AND jl.line_kind = 'cash_leg'
              AND jl.payment_method_id IS NOT NULL
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = je.id
              )
            GROUP BY w.id, w.ledger_account_id, jl.payment_method_id
        ),
        refunded_by_tender AS (
            SELECT w.id AS wallet_id,
                   jl.payment_method_id,
                   SUM(jl.credit) AS refunded
            FROM journal_lines jl
            JOIN journal_entries je ON je.id = jl.entry_id
            JOIN wallets w ON w.ledger_account_id = jl.account_id
            WHERE jl.line_kind = 'cash_leg'
              AND je.credit_note_id = ANY($2::uuid[])
              AND jl.payment_method_id IS NOT NULL
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = je.id
              )
            GROUP BY w.id, jl.payment_method_id
        )
        SELECT p.wallet_id AS "wallet_id!: Uuid",
               p.wallet_account_id AS "wallet_account_id!: Uuid",
               w.name AS "wallet_name!",
               p.payment_method_id AS "payment_method_id!: Uuid",
               pm.name AS "payment_method_name!",
               GREATEST(p.paid - COALESCE(r.refunded, 0), 0)::numeric(14,2)
                   AS "remaining!: Decimal"
        FROM paid_by_tender p
        JOIN wallets w ON w.id = p.wallet_id
        JOIN payment_methods pm ON pm.id = p.payment_method_id
        LEFT JOIN refunded_by_tender r
               ON r.wallet_id = p.wallet_id
              AND r.payment_method_id = p.payment_method_id
        WHERE p.paid - COALESCE(r.refunded, 0) > 0
        ORDER BY p.first_seq ASC, p.first_line_no ASC, p.wallet_id ASC, p.payment_method_id ASC
        "#,
        sale_id,
        credit_note_ids,
    )
    .fetch_all(executor)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| RefundableTender {
            wallet_id: r.wallet_id,
            wallet_account_id: r.wallet_account_id,
            wallet_name: r.wallet_name,
            payment_method_id: r.payment_method_id,
            payment_method_name: r.payment_method_name,
            remaining: r.remaining,
        })
        .collect())
}

/// Global trial balance summed by ledger account kind.
pub async fn trial_balance(pool: &PgPool) -> Result<TrialBalanceReport, sqlx::Error> {
    let rows = sqlx::query!(
        r#"
        SELECT la.kind AS "kind!: LedgerAccountKind",
               COALESCE(SUM(jl.debit), 0)::numeric(14,2) AS "total_debit!: Decimal",
               COALESCE(SUM(jl.credit), 0)::numeric(14,2) AS "total_credit!: Decimal"
        FROM ledger_accounts la
        LEFT JOIN journal_lines jl ON jl.account_id = la.id
        GROUP BY la.kind
        ORDER BY la.kind ASC
        "#
    )
    .fetch_all(pool)
    .await?;

    let mut total_debit = Decimal::ZERO;
    let mut total_credit = Decimal::ZERO;
    let accounts: Vec<TrialBalanceAccountRow> = rows
        .into_iter()
        .map(|r| {
            total_debit += r.total_debit;
            total_credit += r.total_credit;
            TrialBalanceAccountRow {
                kind: r.kind,
                total_debit: r.total_debit,
                total_credit: r.total_credit,
            }
        })
        .collect();

    Ok(TrialBalanceReport {
        total_debit,
        total_credit,
        is_balanced: total_debit == total_credit,
        accounts,
    })
}
