//! Write operations for customer accounts backed by the unified double-entry
//! sub-ledger (ADR 0015).

use rust_decimal::Decimal;
use sqlx::PgConnection;
use std::collections::HashMap;
use uuid::Uuid;

use super::reads::account_balances_in;
use super::{NewCreditRefund, NewReceipt, RecordedReceipt, RepoError};
use crate::accounts::{
    AccountBalances, AmountError, ensure_distinct_ids, plan_credit_application,
    plan_refund_attribution, refundable_credit, validate_amount,
};
use crate::db::violated_constraint;
use crate::ledger::{
    self, AccountLock, JournalEntrySource, JournalEntryType, JournalLineKind, NewAllocation,
    NewJournalEntry, NewJournalLine,
};

/// Proof that the active transaction holds the advisory lock on a customer's
/// AR `ledger_account_id`.
#[derive(Debug)]
pub struct CustomerLock {
    customer_id: Uuid,
    account_lock: AccountLock,
}

impl CustomerLock {
    pub fn customer_id(&self) -> Uuid {
        self.customer_id
    }

    pub fn account_id(&self) -> Uuid {
        self.account_lock.account_id()
    }
}

fn map_lock_error(err: sqlx::Error) -> RepoError {
    if let sqlx::Error::Database(ref db_err) = err
        && db_err.code().as_deref() == Some("55P03")
    {
        return RepoError::CustomerBusy;
    }
    RepoError::Database(err)
}

/// Acquire the per-customer transaction-scoped advisory lock with a 5-second
/// local lock timeout.
pub async fn lock_customer(
    conn: &mut PgConnection,
    customer_id: Uuid,
) -> Result<CustomerLock, RepoError> {
    sqlx::query!("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *conn)
        .await?;

    let account_id = sqlx::query_scalar!(
        "SELECT ledger_account_id FROM customers WHERE id = $1",
        customer_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::CustomerNotFound)?;

    let account_lock = ledger::lock_account(&mut *conn, account_id)
        .await
        .map_err(map_lock_error)?;

    Ok(CustomerLock {
        customer_id,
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

/// Verify the customer is active and, when `on_account > 0`, that their
/// balance after the unpaid portion stays within `credit_limit` (if set).
pub async fn authorize_credit(
    conn: &mut PgConnection,
    lock: &CustomerLock,
    on_account: Decimal,
) -> Result<(), RepoError> {
    if on_account < Decimal::ZERO {
        return Err(RepoError::NonPositiveAmount);
    }

    let customer = sqlx::query!(
        r#"
        SELECT is_active, credit_limit AS "credit_limit?: Decimal"
        FROM customers
        WHERE id = $1
        "#,
        lock.customer_id()
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::CustomerNotFound)?;

    if !customer.is_active {
        return Err(RepoError::CustomerInactive);
    }

    if on_account > Decimal::ZERO
        && let Some(limit) = customer.credit_limit
    {
        let balances = account_balances_in(&mut *conn, lock.customer_id()).await?;
        let projected = balances.balance + on_account;
        if projected > limit {
            let available = (limit - balances.balance).max(Decimal::ZERO);
            return Err(RepoError::CreditLimitExceeded {
                requested: on_account,
                available,
            });
        }
    }

    Ok(())
}

/// Auto-apply oldest unapplied credit sources on the customer's AR account to
/// a newly created sale `charge` line up to `remaining_debt`.
pub async fn apply_available_credit(
    conn: &mut PgConnection,
    lock: &CustomerLock,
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

/// Auto-apply a newly created `return_credit` line (from a `customer_credit`
/// credit note) oldest-first across the customer's open sale `charge` lines.
pub async fn apply_credit_line_to_open_sales(
    conn: &mut PgConnection,
    lock: &CustomerLock,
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
    sale_id: Uuid,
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
               je.sale_id AS "sale_id!: Uuid",
               (jl.debit - COALESCE(a.used, 0))::numeric(14, 2) AS "outstanding!: Decimal"
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        JOIN sales s ON s.id = je.sale_id
        LEFT JOIN LATERAL (
            SELECT SUM(amount) AS used
            FROM ledger_allocations
            WHERE target_line_id = jl.id
        ) a ON TRUE
        WHERE jl.account_id = $1
          AND jl.line_kind = 'charge'
          AND jl.debit - COALESCE(a.used, 0) > 0
        ORDER BY s.completed_at ASC, je.sale_id ASC
        "#,
        account_id
    )
    .fetch_all(&mut *conn)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| OpenChargeLine {
            sale_id: r.sale_id,
            charge_line_id: r.charge_line_id,
            outstanding: r.outstanding,
        })
        .collect())
}

/// Record a customer receipt as one atomic double-entry journal entry
/// (`Dr Wallet(cash_leg)` / `Cr CustomerAR(payment)`) plus explicit and
/// automatic oldest-first allocations to open sale charges.
pub async fn record_receipt(
    conn: &mut PgConnection,
    lock: &CustomerLock,
    receipt: NewReceipt<'_>,
) -> Result<RecordedReceipt, RepoError> {
    ensure_cents(receipt.amount)?;
    ensure_distinct_ids(receipt.allocations)
        .map_err(|sale_id| RepoError::DuplicateAllocation { sale_id })?;

    let mut explicit_sum = Decimal::ZERO;
    for &(sale_id, amount) in receipt.allocations {
        ensure_cents(amount)?;

        let sale = sqlx::query!(
            r#"
            SELECT customer_id, status::text AS "status!"
            FROM sales
            WHERE id = $1
            "#,
            sale_id
        )
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(RepoError::SaleNotFound)?;

        if sale.customer_id != Some(lock.customer_id()) {
            return Err(RepoError::SaleOfAnotherCustomer);
        }
        if sale.status != "completed" {
            return Err(RepoError::SaleNotChargeable);
        }

        let Some((_, charged, used)) =
            ledger::charge_line_for_sale(&mut *conn, lock.account_id(), sale_id).await?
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
    if explicit_sum > receipt.amount {
        return Err(RepoError::ReceiptOverAllocated {
            allocated: explicit_sum,
            collected: receipt.amount,
        });
    }

    let open_charges = open_charge_lines(&mut *conn, lock.account_id()).await?;
    let charge_line_by_sale: HashMap<Uuid, Uuid> = open_charges
        .iter()
        .map(|c| (c.sale_id, c.charge_line_id))
        .collect();
    let merged = crate::money::allocate_oldest_first(
        receipt.amount,
        receipt.allocations,
        open_charges.iter().map(|c| (c.sale_id, c.outstanding)),
    );

    let cash_line = NewJournalLine::debit(
        receipt.wallet_account_id,
        JournalLineKind::CashLeg,
        receipt.amount,
    )
    .with_payment_method(Some(receipt.payment_method_id));
    let payment_line =
        NewJournalLine::credit(lock.account_id(), JournalLineKind::Payment, receipt.amount)
            .with_counterpart(cash_line.id);

    let cash_line_id = cash_line.id;
    let payment_line_id = payment_line.id;

    let mut allocs: Vec<NewAllocation> = Vec::with_capacity(merged.len());
    let mut allocated_sale_ids: Vec<Uuid> = Vec::with_capacity(merged.len());
    for (sale_id, amount) in merged {
        let charge_line_id = charge_line_by_sale[&sale_id];
        allocs.push(NewAllocation {
            source_line_id: payment_line_id,
            target_line_id: charge_line_id,
            amount,
        });
        allocated_sale_ids.push(sale_id);
    }

    ledger::post_entry(
        &mut *conn,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::Receipt,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: receipt.idempotency_key.map(|_| lock.account_id()),
            idempotency_key: receipt.idempotency_key,
            idempotency_hash: receipt.idempotency_hash,
            note: receipt.note,
            created_by: receipt.created_by,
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

    ledger::insert_allocations(&mut *conn, &allocs).await?;

    Ok(RecordedReceipt {
        entry_id: payment_line_id,
        wallet_movement_id: cash_line_id,
        allocated_sale_ids,
    })
}

/// Record an explicit customer credit refund as one atomic double-entry
/// journal entry (`Cr Wallet(cash_leg)` / `Dr CustomerAR(credit_refund)`) and
/// attribute it to unapplied credit sources (same-wallet first, then oldest
/// `seq`).
pub async fn record_credit_refund_with_key(
    conn: &mut PgConnection,
    lock: &CustomerLock,
    refund: NewCreditRefund<'_>,
) -> Result<(Uuid, Uuid, AccountBalances), RepoError> {
    ensure_cents(refund.amount)?;

    let balances = account_balances_in(&mut *conn, lock.customer_id()).await?;
    let available = refundable_credit(&balances);
    if refund.amount > available {
        return Err(RepoError::CreditRefundExceedsCredit {
            requested: refund.amount,
            available,
        });
    }

    let sources = ledger::unapplied_credit_sources(
        &mut *conn,
        lock.account_id(),
        Some(refund.wallet_account_id),
    )
    .await?;

    let cash_line = NewJournalLine::credit(
        refund.wallet_account_id,
        JournalLineKind::CashLeg,
        refund.amount,
    )
    .with_payment_method(Some(refund.payment_method_id));
    let refund_line = NewJournalLine::debit(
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

    ledger::post_entry(
        &mut *conn,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::CreditRefund,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: refund.idempotency_key.map(|_| lock.account_id()),
            idempotency_key: refund.idempotency_key,
            idempotency_hash: refund.idempotency_hash,
            note: refund.note,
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

    ledger::insert_allocations(&mut *conn, &allocs).await?;

    Ok((
        refund_line_id,
        cash_line_id,
        AccountBalances {
            balance: balances.balance + refund.amount,
            available_credit: balances.available_credit - refund.amount,
        },
    ))
}
