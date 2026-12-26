//! Write operations for supplier accounts backed by the unified double-entry
//! sub-ledger (ADR 0015).

use rust_decimal::Decimal;
use sqlx::{PgConnection, Postgres, Transaction};
use std::collections::HashMap;
use uuid::Uuid;

use super::reads::account_balances_in;
use super::{
    NewSupplierCreditRefund, NewSupplierPayment, RecordedSupplierCreditRefund,
    RecordedSupplierPayment, RepoError,
};
use crate::accounts::{
    AccountBalances, AmountError, ensure_distinct_ids, plan_credit_application,
    plan_refund_attribution, refundable_credit, validate_amount,
};
use crate::db::violated_constraint;
use crate::ledger::{
    self, AccountLock, JournalEntrySource, JournalEntryType, JournalLineKind, NewAllocation,
    NewJournalEntry, NewJournalLine,
};
use crate::payments::operational::{
    NewOperationalPayment, NewPaymentTender, OperationalPaymentError, OperationalPaymentKind,
    insert_operational_payment, normalize_reference_number, normalize_tender_note,
};

/// Proof that the active transaction holds the advisory lock on a supplier's
/// AP `ledger_account_id`.
#[derive(Debug)]
pub struct SupplierLock {
    supplier_id: Uuid,
    account_lock: AccountLock,
}

impl SupplierLock {
    pub fn supplier_id(&self) -> Uuid {
        self.supplier_id
    }

    pub fn account_id(&self) -> Uuid {
        self.account_lock.account_id()
    }
}

fn map_lock_error(err: sqlx::Error) -> RepoError {
    if let sqlx::Error::Database(ref db_err) = err
        && db_err.code().as_deref() == Some("55P03")
    {
        return RepoError::SupplierBusy;
    }
    RepoError::Database(err)
}

/// Acquire the per-supplier transaction-scoped advisory lock with a 5-second
/// local lock timeout.
pub async fn lock_supplier(
    conn: &mut PgConnection,
    supplier_id: Uuid,
) -> Result<SupplierLock, RepoError> {
    sqlx::query!("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *conn)
        .await?;

    let account_id = sqlx::query_scalar!(
        "SELECT ledger_account_id FROM suppliers WHERE id = $1",
        supplier_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::SupplierNotFound)?;

    let account_lock = ledger::lock_account(&mut *conn, account_id)
        .await
        .map_err(map_lock_error)?;

    Ok(SupplierLock {
        supplier_id,
        account_lock,
    })
}

fn ensure_cents(amount: Decimal) -> Result<(), RepoError> {
    validate_amount(amount).map_err(|err| match err {
        AmountError::NonPositive => RepoError::NonPositiveAmount,
        AmountError::TooManyDecimals { amount } => RepoError::TooManyDecimals { amount },
        AmountError::TooLarge { max } => RepoError::AmountTooLarge { max },
    })
}

fn map_operational_payment_error(err: OperationalPaymentError) -> RepoError {
    match err {
        OperationalPaymentError::InvalidText(text) => RepoError::InvalidPaymentText(text),
        OperationalPaymentError::TenderAmountNotPositive => RepoError::NonPositiveAmount,
        OperationalPaymentError::AmountTooLarge => RepoError::AmountTooLarge {
            max: crate::money::MAX_AMOUNT,
        },
        OperationalPaymentError::Database(sql) => RepoError::Database(sql),
        other => RepoError::Database(sqlx::Error::Protocol(format!(
            "operational payment write rejected validated supplier account entry: {other}"
        ))),
    }
}

/// Verify the supplier is active before completing a purchase.
pub async fn ensure_active_supplier(
    conn: &mut PgConnection,
    lock: &SupplierLock,
) -> Result<(), RepoError> {
    let is_active = sqlx::query_scalar!(
        "SELECT is_active FROM suppliers WHERE id = $1",
        lock.supplier_id()
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::SupplierNotFound)?;

    if !is_active {
        return Err(RepoError::SupplierInactive);
    }
    Ok(())
}

/// Auto-apply oldest unapplied credit sources on the supplier's AP account to
/// a newly created purchase `charge` line up to `remaining_debt`.
pub async fn apply_available_credit(
    conn: &mut PgConnection,
    lock: &SupplierLock,
    charge_line_id: Uuid,
    remaining_debt: Decimal,
) -> Result<Decimal, RepoError> {
    if remaining_debt <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }

    let sources = ledger::unapplied_credit_sources(&mut *conn, lock.account_id(), None).await?;
    let total_available: Decimal = sources.iter().map(|s| s.available).sum();
    let to_apply = remaining_debt.min(total_available);
    if to_apply <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }

    let planned = plan_credit_application(sources, to_apply)
        .map_err(|_| RepoError::CreditApplicationBroken)?;

    let allocs: Vec<NewAllocation> = planned
        .entry_ids
        .into_iter()
        .zip(planned.amounts)
        .map(|(source_line_id, amount)| NewAllocation {
            source_line_id,
            target_line_id: charge_line_id,
            amount,
        })
        .collect();

    ledger::insert_allocations(&mut *conn, &allocs)
        .await
        .map_err(|_| RepoError::CreditApplicationBroken)?;

    Ok(planned.applied)
}

/// Auto-apply a newly created `return_credit` line (from a `supplier_credit`
/// purchase return) oldest-first across the supplier's open purchase `charge`
/// lines.
pub async fn apply_credit_line_to_open_purchases(
    conn: &mut PgConnection,
    lock: &SupplierLock,
    source_line_id: Uuid,
    max_amount: Decimal,
) -> Result<Decimal, RepoError> {
    if max_amount <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }

    let open_charges = open_charge_lines(&mut *conn, lock.account_id()).await?;
    let mut remaining = max_amount;
    let mut allocs = Vec::new();
    let mut applied = Decimal::ZERO;

    for charge in open_charges {
        if remaining <= Decimal::ZERO {
            break;
        }
        let take = remaining.min(charge.outstanding);
        if take > Decimal::ZERO {
            allocs.push(NewAllocation {
                source_line_id,
                target_line_id: charge.charge_line_id,
                amount: take,
            });
            applied += take;
            remaining -= take;
        }
    }

    if !allocs.is_empty() {
        ledger::insert_allocations(&mut *conn, &allocs).await?;
    }

    Ok(applied)
}

struct OpenChargeLine {
    purchase_id: Uuid,
    charge_line_id: Uuid,
    outstanding: Decimal,
}

async fn open_charge_lines(
    conn: &mut PgConnection,
    account_id: Uuid,
) -> Result<Vec<OpenChargeLine>, RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT jl.id AS charge_line_id,
               je.purchase_id AS "purchase_id!: Uuid",
               (jl.credit - COALESCE(a.used, 0))::numeric(14, 2) AS "outstanding!: Decimal"
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        JOIN purchases p ON p.id = je.purchase_id
        LEFT JOIN LATERAL (
            SELECT SUM(la.amount) AS used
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
          AND NOT EXISTS (
              SELECT 1
              FROM journal_entries rev
              WHERE rev.reverses_entry_id = je.id
          )
          AND jl.credit - COALESCE(a.used, 0) > 0
        ORDER BY p.completed_at ASC, je.purchase_id ASC
        "#,
        account_id
    )
    .fetch_all(&mut *conn)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| OpenChargeLine {
            purchase_id: r.purchase_id,
            charge_line_id: r.charge_line_id,
            outstanding: r.outstanding,
        })
        .collect())
}

/// Record a supplier payment as one atomic double-entry journal entry
/// (`Cr Wallet(cash_leg)` / `Dr SupplierAP(payment)`), its explicit and
/// automatic oldest-first allocations to open purchase charges, and its
/// unified `payments` + `payment_tenders` rows.
pub async fn record_payment(
    tx: &mut Transaction<'_, Postgres>,
    lock: &SupplierLock,
    payment: NewSupplierPayment<'_>,
) -> Result<RecordedSupplierPayment, RepoError> {
    ensure_cents(payment.amount)?;
    let reference_number = normalize_reference_number(payment.reference_number)?;
    let note = normalize_tender_note(payment.note)?;
    ensure_distinct_ids(payment.allocations)
        .map_err(|purchase_id| RepoError::DuplicateAllocation { purchase_id })?;

    let mut explicit_sum = Decimal::ZERO;
    for &(purchase_id, amount) in payment.allocations {
        ensure_cents(amount)?;

        let purchase = sqlx::query!(
            r#"
            SELECT supplier_id, status::text AS "status!"
            FROM purchases
            WHERE id = $1
            "#,
            purchase_id
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(RepoError::PurchaseNotFound)?;

        if purchase.supplier_id != Some(lock.supplier_id()) {
            return Err(RepoError::PurchaseOfAnotherSupplier);
        }
        if purchase.status != "completed" {
            return Err(RepoError::PurchaseNotChargeable);
        }

        let Some((_, charged, used)) =
            ledger::charge_line_for_purchase(&mut **tx, lock.account_id(), purchase_id).await?
        else {
            return Err(RepoError::OutstandingExceeded {
                requested: amount,
                outstanding: Decimal::ZERO,
            });
        };

        let outstanding = charged - used;
        if amount > outstanding {
            return Err(RepoError::OutstandingExceeded {
                requested: amount,
                outstanding,
            });
        }

        explicit_sum = crate::money::checked_add_amount(explicit_sum, amount).ok_or(
            RepoError::AmountTooLarge {
                max: crate::money::MAX_AMOUNT,
            },
        )?;
    }
    if explicit_sum > payment.amount {
        return Err(RepoError::PaymentOverAllocated {
            allocated: explicit_sum,
            paid: payment.amount,
        });
    }

    let open_charges = open_charge_lines(tx, lock.account_id()).await?;
    let charge_line_by_purchase: HashMap<Uuid, Uuid> = open_charges
        .iter()
        .map(|c| (c.purchase_id, c.charge_line_id))
        .collect();
    let merged = crate::money::allocate_oldest_first(
        payment.amount,
        payment.allocations,
        open_charges.iter().map(|c| (c.purchase_id, c.outstanding)),
    );

    let cash_line = NewJournalLine::credit(
        payment.wallet_account_id,
        JournalLineKind::CashLeg,
        payment.amount,
    )
    .with_payment_method(Some(payment.payment_method_id));
    let payment_line =
        NewJournalLine::debit(lock.account_id(), JournalLineKind::Payment, payment.amount)
            .with_counterpart(cash_line.id);

    let cash_line_id = cash_line.id;
    let payment_line_id = payment_line.id;

    let mut allocs: Vec<NewAllocation> = Vec::with_capacity(merged.len());
    let mut allocated_purchase_ids: Vec<Uuid> = Vec::with_capacity(merged.len());
    for (purchase_id, amount) in merged {
        let charge_line_id = charge_line_by_purchase[&purchase_id];
        allocs.push(NewAllocation {
            source_line_id: payment_line_id,
            target_line_id: charge_line_id,
            amount,
        });
        allocated_purchase_ids.push(purchase_id);
    }

    let journal_entry_id = Uuid::now_v7();
    ledger::post_entry(
        tx,
        NewJournalEntry {
            id: journal_entry_id,
            entry_type: JournalEntryType::Payment,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: payment.idempotency_key.map(|_| lock.account_id()),
            idempotency_key: payment.idempotency_key,
            idempotency_hash: payment.idempotency_hash,
            note: note.as_deref(),
            created_by: payment.created_by,
            lines: vec![cash_line, payment_line],
        },
    )
    .await
    .map_err(|err| {
        if violated_constraint(&err) == Some("journal_entries_idempotency_uniq") {
            RepoError::AlreadyRecorded
        } else {
            RepoError::Database(err)
        }
    })?;

    ledger::insert_allocations(tx, &allocs).await?;

    let recorded_payment = insert_operational_payment(
        tx,
        NewOperationalPayment {
            kind: OperationalPaymentKind::SupplierPayment,
            journal_entry_id,
            customer_id: None,
            supplier_id: Some(lock.supplier_id()),
            sale_id: None,
            purchase_id: None,
            credit_note_id: None,
            purchase_return_id: None,
            expense_id: None,
            payroll_profile_id: None,
            payroll_settlement_id: None,
            note,
            created_by: payment.created_by,
            tenders: vec![NewPaymentTender {
                payment_method_id: payment.payment_method_id,
                wallet_id: payment.wallet_id,
                amount: payment.amount,
                journal_line_id: cash_line_id,
                reference_number,
                note: None,
            }],
        },
    )
    .await
    .map_err(map_operational_payment_error)?;

    let reference_number = recorded_payment
        .tenders
        .into_iter()
        .next()
        .and_then(|tender| tender.reference_number);

    Ok(RecordedSupplierPayment {
        entry_id: payment_line_id,
        wallet_movement_id: cash_line_id,
        operational_payment_id: recorded_payment.id,
        doc_number: recorded_payment.doc_number,
        reference_number,
        allocated_purchase_ids,
    })
}

/// Record an explicit supplier credit refund as one atomic double-entry
/// journal entry (`Dr Wallet(cash_leg)` / `Cr SupplierAP(credit_refund)`),
/// attribute it to unapplied credit sources (same-wallet first, then oldest
/// `seq`), and persist its unified `payments` + `payment_tenders` rows.
pub async fn record_credit_refund(
    tx: &mut Transaction<'_, Postgres>,
    lock: &SupplierLock,
    refund: NewSupplierCreditRefund<'_>,
) -> Result<RecordedSupplierCreditRefund, RepoError> {
    ensure_cents(refund.amount)?;
    let reference_number = normalize_reference_number(refund.reference_number)?;
    let note = normalize_tender_note(refund.note)?;

    let balances = account_balances_in(tx, lock.supplier_id()).await?;
    let available = refundable_credit(&balances);
    if refund.amount > available {
        return Err(RepoError::CreditRefundExceedsCredit {
            requested: refund.amount,
            available,
        });
    }

    let sources =
        ledger::unapplied_credit_sources(tx, lock.account_id(), Some(refund.wallet_account_id))
            .await?;

    let cash_line = NewJournalLine::debit(
        refund.wallet_account_id,
        JournalLineKind::CashLeg,
        refund.amount,
    )
    .with_payment_method(Some(refund.payment_method_id));
    let refund_line = NewJournalLine::credit(
        lock.account_id(),
        JournalLineKind::CreditRefund,
        refund.amount,
    )
    .with_counterpart(cash_line.id);

    let cash_line_id = cash_line.id;
    let refund_line_id = refund_line.id;

    let planned = plan_refund_attribution(sources, refund.amount).map_err(|_| {
        RepoError::CreditRefundExceedsCredit {
            requested: refund.amount,
            available,
        }
    })?;

    let allocs: Vec<NewAllocation> = planned
        .into_iter()
        .map(|(source_line_id, amount)| NewAllocation {
            source_line_id,
            target_line_id: refund_line_id,
            amount,
        })
        .collect();

    let journal_entry_id = Uuid::now_v7();
    ledger::post_entry(
        tx,
        NewJournalEntry {
            id: journal_entry_id,
            entry_type: JournalEntryType::CreditRefund,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: refund.idempotency_key.map(|_| lock.account_id()),
            idempotency_key: refund.idempotency_key,
            idempotency_hash: refund.idempotency_hash,
            note: note.as_deref(),
            created_by: refund.created_by,
            lines: vec![cash_line, refund_line],
        },
    )
    .await
    .map_err(|err| {
        if violated_constraint(&err) == Some("journal_entries_idempotency_uniq") {
            RepoError::AlreadyRecorded
        } else {
            RepoError::Database(err)
        }
    })?;

    ledger::insert_allocations(tx, &allocs).await?;

    let recorded_payment = insert_operational_payment(
        tx,
        NewOperationalPayment {
            kind: OperationalPaymentKind::SupplierCreditRefund,
            journal_entry_id,
            customer_id: None,
            supplier_id: Some(lock.supplier_id()),
            sale_id: None,
            purchase_id: None,
            credit_note_id: None,
            purchase_return_id: None,
            expense_id: None,
            payroll_profile_id: None,
            payroll_settlement_id: None,
            note,
            created_by: refund.created_by,
            tenders: vec![NewPaymentTender {
                payment_method_id: refund.payment_method_id,
                wallet_id: refund.wallet_id,
                amount: refund.amount,
                journal_line_id: cash_line_id,
                reference_number,
                note: None,
            }],
        },
    )
    .await
    .map_err(map_operational_payment_error)?;

    let reference_number = recorded_payment
        .tenders
        .into_iter()
        .next()
        .and_then(|tender| tender.reference_number);

    Ok(RecordedSupplierCreditRefund {
        entry_id: refund_line_id,
        wallet_movement_id: cash_line_id,
        operational_payment_id: recorded_payment.id,
        doc_number: recorded_payment.doc_number,
        reference_number,
        balances: AccountBalances {
            balance: balances.balance + refund.amount,
            available_credit: balances.available_credit - refund.amount,
        },
    })
}
