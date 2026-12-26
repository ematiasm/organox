//! Transactional contra-entry reversal for standalone operational account
//! payments (`customer_receipt`, `customer_credit_refund`, `supplier_payment`,
//! `supplier_credit_refund`) and expense payments (`expense_payment`).
//! Employee payroll payments (`employee_payment`) are rejected until their
//! owner-only reversal flow is wired.
//!
//! # Lock order
//!
//! Acquires the counterparty AR/AP or `expenses_payable` `ledger_account_id`
//! advisory lock (via [`crate::ledger::lock_account`] with
//! `SET LOCAL lock_timeout = '5s'`) before
//! checking idempotency, safety guards, and locking the target
//! `journal_entries` row `FOR UPDATE` inside [`crate::ledger::post_reversal`].
//! This strictly matches the global lock hierarchy
//! (`document -> products -> party ledger account -> journal entry`), preventing
//! deadlocks against concurrent checkouts, receipts, credit refunds, credit
//! notes, and purchase returns.

use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::operational::OperationalPaymentKind;
use super::operational_reads::{self, OperationalPaymentDetail};
use super::repository::RepoError;
use crate::ledger::{self, JournalEntryType, NewReversal, ReversalError};

#[derive(Debug, thiserror::Error)]
pub enum PaymentReversalError {
    #[error("operational payment not found")]
    PaymentNotFound,

    #[error("{0}")]
    PaymentNotReversible(&'static str),

    #[error("the counterparty account is busy, retry")]
    AccountBusy,

    #[error("this payment has already been reversed")]
    AlreadyReversed,

    #[error("this idempotency key was already used with a different reversal payload")]
    IdempotencyConflict,

    #[error(
        "cannot reverse payment because its credit has an active credit refund; reverse the credit refund first"
    )]
    DownstreamCreditRefundActive,

    #[error(
        "cannot reverse payment because its tender funded an active return refund; reverse the return first"
    )]
    ActiveReturnRefundConflict,

    #[error(transparent)]
    Internal(#[from] RepoError),
}

impl From<sqlx::Error> for PaymentReversalError {
    fn from(err: sqlx::Error) -> Self {
        Self::Internal(RepoError::Database(err))
    }
}

fn map_lock_error(err: sqlx::Error) -> PaymentReversalError {
    if let sqlx::Error::Database(ref db_err) = err
        && db_err.code().as_deref() == Some("55P03")
    {
        return PaymentReversalError::AccountBusy;
    }
    PaymentReversalError::Internal(RepoError::Database(err))
}

fn ensure_reversible_kind(kind: OperationalPaymentKind) -> Result<(), &'static str> {
    match kind {
        OperationalPaymentKind::CustomerReceipt
        | OperationalPaymentKind::CustomerCreditRefund
        | OperationalPaymentKind::SupplierPayment
        | OperationalPaymentKind::SupplierCreditRefund
        | OperationalPaymentKind::ExpensePayment => Ok(()),
        OperationalPaymentKind::SalePayment => Err(
            "sale payments cannot be reversed directly; issue a credit note to correct a completed sale",
        ),
        OperationalPaymentKind::PurchasePayment => Err(
            "purchase payments cannot be reversed directly; issue a purchase return to correct a completed purchase",
        ),
        OperationalPaymentKind::CreditNoteRefund => {
            Err("credit note refunds cannot be reversed directly; reverse the credit note instead")
        }
        OperationalPaymentKind::PurchaseReturnRefund => Err(
            "purchase return refunds cannot be reversed directly; reverse the purchase return instead",
        ),
        OperationalPaymentKind::EmployeePayment => {
            Err("employee payment reversals are not supported yet")
        }
    }
}

/// Returns `true` when reversing `entry_id` would reduce active allocated paid
/// tenders on any affected sale or purchase below active wallet refunds already
/// issued on that document for the same `(wallet, payment_method)` tender.
async fn has_active_return_tender_conflict(
    conn: &mut PgConnection,
    kind: OperationalPaymentKind,
    entry_id: Uuid,
) -> Result<bool, sqlx::Error> {
    match kind {
        OperationalPaymentKind::CustomerReceipt => {
            sqlx::query_scalar!(
                r#"
                WITH affected_tenders AS (
                    SELECT DISTINCT
                        tgt.id AS charge_line_id,
                        tgt_je.sale_id,
                        cp.account_id AS wallet_account_id,
                        cp.payment_method_id
                    FROM ledger_allocations a
                    JOIN journal_lines src ON src.id = a.source_line_id
                    JOIN journal_lines cp ON cp.id = src.counterpart_line_id
                    JOIN journal_lines tgt ON tgt.id = a.target_line_id
                    JOIN journal_entries tgt_je ON tgt_je.id = tgt.entry_id
                    WHERE src.entry_id = $1
                      AND src.line_kind = 'payment'
                      AND tgt.line_kind = 'charge'
                      AND tgt_je.sale_id IS NOT NULL
                      AND cp.payment_method_id IS NOT NULL
                      AND NOT EXISTS (
                          SELECT 1
                          FROM journal_entries rev
                          WHERE rev.reverses_entry_id = tgt_je.id
                      )
                )
                SELECT EXISTS (
                    SELECT 1
                    FROM affected_tenders at
                    WHERE COALESCE((
                        SELECT SUM(jl.debit + jl.credit)
                        FROM credit_notes cn
                        JOIN journal_entries cn_je
                          ON cn_je.credit_note_id = cn.id
                         AND cn_je.entry_type = 'credit_note'
                        JOIN journal_lines jl ON jl.entry_id = cn_je.id
                        WHERE cn.sale_id = at.sale_id
                          AND jl.line_kind = 'cash_leg'
                          AND jl.account_id = at.wallet_account_id
                          AND jl.payment_method_id = at.payment_method_id
                          AND NOT EXISTS (
                              SELECT 1
                              FROM journal_entries rev
                              WHERE rev.reverses_entry_id = cn_je.id
                          )
                    ), 0) > COALESCE((
                        SELECT SUM(a2.amount)
                        FROM ledger_allocations a2
                        JOIN journal_lines src2 ON src2.id = a2.source_line_id
                        JOIN journal_lines cp2 ON cp2.id = src2.counterpart_line_id
                        WHERE a2.target_line_id = at.charge_line_id
                          AND src2.line_kind = 'payment'
                          AND src2.entry_id <> $1
                          AND cp2.account_id = at.wallet_account_id
                          AND cp2.payment_method_id = at.payment_method_id
                          AND NOT EXISTS (
                              SELECT 1
                              FROM journal_entries rev
                              WHERE rev.reverses_entry_id = src2.entry_id
                          )
                    ), 0)
                ) AS "exists!"
                "#,
                entry_id
            )
            .fetch_one(&mut *conn)
            .await
        }
        OperationalPaymentKind::SupplierPayment => {
            sqlx::query_scalar!(
                r#"
                WITH affected_tenders AS (
                    SELECT DISTINCT
                        tgt.id AS charge_line_id,
                        tgt_je.purchase_id,
                        cp.account_id AS wallet_account_id,
                        cp.payment_method_id
                    FROM ledger_allocations a
                    JOIN journal_lines src ON src.id = a.source_line_id
                    JOIN journal_lines cp ON cp.id = src.counterpart_line_id
                    JOIN journal_lines tgt ON tgt.id = a.target_line_id
                    JOIN journal_entries tgt_je ON tgt_je.id = tgt.entry_id
                    WHERE src.entry_id = $1
                      AND src.line_kind = 'payment'
                      AND tgt.line_kind = 'charge'
                      AND tgt_je.purchase_id IS NOT NULL
                      AND cp.payment_method_id IS NOT NULL
                      AND NOT EXISTS (
                          SELECT 1
                          FROM journal_entries rev
                          WHERE rev.reverses_entry_id = tgt_je.id
                      )
                )
                SELECT EXISTS (
                    SELECT 1
                    FROM affected_tenders at
                    WHERE COALESCE((
                        SELECT SUM(jl.debit + jl.credit)
                        FROM purchase_returns pr
                        JOIN journal_entries pr_je
                          ON pr_je.purchase_return_id = pr.id
                         AND pr_je.entry_type = 'purchase_return'
                        JOIN journal_lines jl ON jl.entry_id = pr_je.id
                        WHERE pr.purchase_id = at.purchase_id
                          AND jl.line_kind = 'cash_leg'
                          AND jl.account_id = at.wallet_account_id
                          AND jl.payment_method_id = at.payment_method_id
                          AND NOT EXISTS (
                              SELECT 1
                              FROM journal_entries rev
                              WHERE rev.reverses_entry_id = pr_je.id
                          )
                    ), 0) > COALESCE((
                        SELECT SUM(a2.amount)
                        FROM ledger_allocations a2
                        JOIN journal_lines src2 ON src2.id = a2.source_line_id
                        JOIN journal_lines cp2 ON cp2.id = src2.counterpart_line_id
                        WHERE a2.target_line_id = at.charge_line_id
                          AND src2.line_kind = 'payment'
                          AND src2.entry_id <> $1
                          AND cp2.account_id = at.wallet_account_id
                          AND cp2.payment_method_id = at.payment_method_id
                          AND NOT EXISTS (
                              SELECT 1
                              FROM journal_entries rev
                              WHERE rev.reverses_entry_id = src2.entry_id
                          )
                    ), 0)
                ) AS "exists!"
                "#,
                entry_id
            )
            .fetch_one(&mut *conn)
            .await
        }
        _ => Ok(false),
    }
}

/// Reverse one standalone operational payment atomically and return its updated
/// [`OperationalPaymentDetail`] projection.
pub async fn reverse_operational_payment(
    pool: &PgPool,
    payment_id: Uuid,
    reason: &str,
    idempotency_key: Option<&str>,
    actor_id: Uuid,
) -> Result<OperationalPaymentDetail, PaymentReversalError> {
    let mut tx = pool.begin().await?;

    let payment = sqlx::query!(
        r#"
        SELECT p.kind,
               p.journal_entry_id,
               COALESCE(c.ledger_account_id, s.ledger_account_id) AS "party_account_id?"
        FROM payments p
        LEFT JOIN customers c ON c.id = p.customer_id
        LEFT JOIN suppliers s ON s.id = p.supplier_id
        WHERE p.id = $1
        "#,
        payment_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(PaymentReversalError::PaymentNotFound)?;

    let kind: OperationalPaymentKind = payment
        .kind
        .parse()
        .map_err(|err| PaymentReversalError::Internal(RepoError::InvalidPaymentData(err)))?;
    ensure_reversible_kind(kind).map_err(PaymentReversalError::PaymentNotReversible)?;

    let party_account_id = match kind {
        OperationalPaymentKind::ExpensePayment => crate::ledger::EXPENSES_PAYABLE_ACCOUNT_ID,
        _ => payment.party_account_id.ok_or_else(|| {
            PaymentReversalError::Internal(RepoError::Database(sqlx::Error::Protocol(format!(
                "standalone operational payment {payment_id} has no counterparty ledger account"
            ))))
        })?,
    };

    sqlx::query!("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await?;
    let _account_lock = ledger::lock_account(&mut tx, party_account_id)
        .await
        .map_err(map_lock_error)?;

    let idempotency_hash = idempotency_key
        .map(|_| ledger::reversal_idempotency_hash(payment.journal_entry_id, reason));

    // Check scoped idempotent replay before already-reversed or safety guards so
    // an identical retry always returns 200 OK with the reversed payment detail.
    if let Some(key) = idempotency_key
        && let Some(existing) = ledger::find_idempotent_entry(
            &mut tx,
            payment.journal_entry_id,
            JournalEntryType::Reversal,
            key,
        )
        .await?
    {
        if existing.idempotency_hash.as_deref() != idempotency_hash.as_deref() {
            return Err(PaymentReversalError::IdempotencyConflict);
        }
        let detail = operational_reads::get_operational_payment_in(&mut tx, payment_id)
            .await?
            .ok_or(PaymentReversalError::PaymentNotFound)?;
        tx.commit().await?;
        return Ok(detail);
    }

    let already_reversed = sqlx::query_scalar!(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM journal_entries
            WHERE reverses_entry_id = $1
        ) AS "exists!"
        "#,
        payment.journal_entry_id
    )
    .fetch_one(&mut *tx)
    .await?;

    if already_reversed {
        return Err(PaymentReversalError::AlreadyReversed);
    }

    if matches!(
        kind,
        OperationalPaymentKind::CustomerReceipt | OperationalPaymentKind::SupplierPayment
    ) {
        let has_credit_refund =
            ledger::has_active_downstream_credit_refund(&mut *tx, payment.journal_entry_id)
                .await
                .map_err(|err| {
                    PaymentReversalError::Internal(RepoError::Database(sqlx::Error::Protocol(
                        err.to_string(),
                    )))
                })?;
        if has_credit_refund {
            return Err(PaymentReversalError::DownstreamCreditRefundActive);
        }

        if has_active_return_tender_conflict(&mut tx, kind, payment.journal_entry_id).await? {
            return Err(PaymentReversalError::ActiveReturnRefundConflict);
        }
    }

    ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: payment.journal_entry_id,
            idempotency_scope: idempotency_key.map(|_| payment.journal_entry_id),
            idempotency_key,
            idempotency_hash: idempotency_hash.as_deref(),
            note: Some(reason),
            created_by: actor_id,
        },
    )
    .await
    .map_err(|err| match err {
        ReversalError::TargetNotFound(_) => PaymentReversalError::PaymentNotFound,
        ReversalError::TargetIsReversal(_) => {
            PaymentReversalError::PaymentNotReversible("a reversal entry cannot be reversed")
        }
        ReversalError::AlreadyReversed(_) => PaymentReversalError::AlreadyReversed,
        ReversalError::IdempotencyConflict => PaymentReversalError::IdempotencyConflict,
        ReversalError::Database(sql) => PaymentReversalError::Internal(RepoError::Database(sql)),
    })?;

    let detail = operational_reads::get_operational_payment_in(&mut tx, payment_id)
        .await?
        .ok_or(PaymentReversalError::PaymentNotFound)?;
    tx.commit().await?;
    Ok(detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_kinds_are_reversible_and_document_coupled_kinds_are_rejected() {
        for allowed in [
            OperationalPaymentKind::CustomerReceipt,
            OperationalPaymentKind::CustomerCreditRefund,
            OperationalPaymentKind::SupplierPayment,
            OperationalPaymentKind::SupplierCreditRefund,
            OperationalPaymentKind::ExpensePayment,
        ] {
            assert!(
                ensure_reversible_kind(allowed).is_ok(),
                "{allowed} must be reversible"
            );
        }

        for rejected in [
            OperationalPaymentKind::SalePayment,
            OperationalPaymentKind::PurchasePayment,
            OperationalPaymentKind::CreditNoteRefund,
            OperationalPaymentKind::PurchaseReturnRefund,
            OperationalPaymentKind::EmployeePayment,
        ] {
            assert!(
                ensure_reversible_kind(rejected).is_err(),
                "{rejected} must be rejected"
            );
        }
    }
}
