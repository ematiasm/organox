//! Customer sub-ledger repository tests under the unified double-entry ledger.
//!
//! Exercises `customer_accounts::repository` directly against Postgres:
//! advisory locking (`lock_customer`), credit limit authorization
//! (`authorize_credit`), atomic receipts (`record_receipt`), oldest-first
//! credit auto-application (`apply_available_credit`), credit refunds with
//! same-wallet preference and cross-wallet attribution
//! (`record_credit_refund_with_key`), and agreement between `account_balances`,
//! `account_position`, and `outstanding_by_sale`.

use crate::common::seed_actor;
use organox::customer_accounts::repository::{
    self as repo, NewCreditRefund, NewReceipt, RepoError,
};
use organox::ledger::SALES_REVENUE_ACCOUNT_ID;
use organox::ledger::model::{
    JournalEntryType, JournalLineKind, LedgerAccountKind, NewJournalEntry, NewJournalLine,
};
use organox::ledger::repository as ledger;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use uuid::Uuid;

// --- Fixtures ------------------------------------------------------------

async fn seed_customer(pool: &PgPool, name: &str, credit_limit: Option<Decimal>) -> Uuid {
    let id = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin");
    let acct = ledger::create_account(&mut tx, LedgerAccountKind::CustomerAr)
        .await
        .expect("customer ledger account");
    sqlx::query(
        "INSERT INTO customers (id, ledger_account_id, name, credit_limit)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(id)
    .bind(acct)
    .bind(name)
    .bind(credit_limit)
    .execute(&mut *tx)
    .await
    .expect("customer");
    tx.commit().await.expect("commit");
    id
}

async fn set_credit_limit(pool: &PgPool, customer_id: Uuid, limit: Option<Decimal>) {
    sqlx::query("UPDATE customers SET credit_limit = $1 WHERE id = $2")
        .bind(limit)
        .bind(customer_id)
        .execute(pool)
        .await
        .expect("update credit limit");
}

async fn deactivate_customer(pool: &PgPool, customer_id: Uuid) {
    sqlx::query("UPDATE customers SET is_active = false WHERE id = $1")
        .bind(customer_id)
        .execute(pool)
        .await
        .expect("deactivate customer");
}

async fn seed_method(pool: &PgPool, name: &str) -> (Uuid, Uuid, Uuid) {
    let wallet_id = Uuid::now_v7();
    let method_id = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin");
    let wallet_account_id = ledger::create_account(&mut tx, LedgerAccountKind::Wallet)
        .await
        .expect("wallet ledger account");
    sqlx::query("INSERT INTO wallets (id, ledger_account_id, name) VALUES ($1, $2, $3)")
        .bind(wallet_id)
        .bind(wallet_account_id)
        .bind(format!("{name} Wallet"))
        .execute(&mut *tx)
        .await
        .expect("wallet");
    sqlx::query("INSERT INTO payment_methods (id, name, wallet_id) VALUES ($1, $2, $3)")
        .bind(method_id)
        .bind(name)
        .bind(wallet_id)
        .execute(&mut *tx)
        .await
        .expect("method");
    tx.commit().await.expect("commit");
    (method_id, wallet_id, wallet_account_id)
}

async fn seed_completed_sale(pool: &PgPool, customer_id: Uuid, total: Decimal) -> Uuid {
    let sale_id = Uuid::now_v7();
    let actor = seed_actor(pool, "sale-actor").await;
    let name: String = sqlx::query_scalar("SELECT name FROM customers WHERE id = $1")
        .bind(customer_id)
        .fetch_one(pool)
        .await
        .expect("customer name");
    sqlx::query(
        "INSERT INTO sales (id, status, doc_number, total, created_by, completed_by, completed_at,
                            customer_id, customer_name)
         VALUES ($1, 'completed', nextval('public.sales_doc_number_seq'), $2, $3, $3, now(), $4, $5)",
    )
    .bind(sale_id)
    .bind(total)
    .bind(actor)
    .bind(customer_id)
    .bind(name)
    .execute(pool)
    .await
    .expect("sale");
    sale_id
}

async fn post_sale_charge(
    pool: &PgPool,
    customer_id: Uuid,
    sale_id: Uuid,
    amount: Decimal,
) -> Uuid {
    let mut tx = pool.begin().await.expect("begin");
    let actor = seed_actor(pool, "ledger-actor").await;
    let lock = repo::lock_customer(&mut tx, customer_id)
        .await
        .expect("lock");
    let posted = ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::SaleCompletion,
            source: organox::ledger::JournalEntrySource::Sale(sale_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![
                NewJournalLine::debit(lock.account_id(), JournalLineKind::Charge, amount),
                NewJournalLine::credit(
                    SALES_REVENUE_ACCOUNT_ID,
                    JournalLineKind::RevenueLeg,
                    amount,
                ),
            ],
        },
    )
    .await
    .expect("post sale charge");
    let charge_line_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM journal_lines WHERE entry_id = $1 AND line_kind = 'charge'",
    )
    .bind(posted.id)
    .fetch_one(&mut *tx)
    .await
    .expect("charge line id");
    tx.commit().await.expect("commit");
    charge_line_id
}

// --- Advisory locking ----------------------------------------------------

#[sqlx::test]
async fn lock_customer_restores_the_sessions_lock_timeout_default(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana", None).await;
    let mut conn = pool.acquire().await.expect("conn");
    let before: String = sqlx::query_scalar("SHOW lock_timeout")
        .fetch_one(&mut *conn)
        .await
        .expect("show before");

    let mut tx = sqlx::Connection::begin(&mut *conn).await.expect("begin");
    let _lock = repo::lock_customer(&mut tx, customer).await.expect("lock");
    tx.commit().await.expect("commit");

    let after: String = sqlx::query_scalar("SHOW lock_timeout")
        .fetch_one(&mut *conn)
        .await
        .expect("show after");
    assert_eq!(after, before);
}

#[sqlx::test]
async fn lock_customer_maps_lock_timeout_to_customer_busy_and_aborts_tx(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana", None).await;

    let mut holder = pool.begin().await.expect("holder tx");
    let _held = repo::lock_customer(&mut holder, customer)
        .await
        .expect("holder lock");

    let mut waiter = pool.begin().await.expect("waiter tx");
    let err = repo::lock_customer(&mut waiter, customer)
        .await
        .expect_err("lock contention must return CustomerBusy");
    assert!(matches!(err, RepoError::CustomerBusy), "got {err:?}");

    // PostgreSQL marks the transaction aborted after lock_timeout (55P03).
    let probe = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&mut *waiter)
        .await;
    assert!(probe.is_err(), "aborted transaction must reject queries");

    waiter.rollback().await.expect("waiter rollback");
    holder.rollback().await.expect("holder rollback");
}

#[sqlx::test]
async fn one_advisory_lock_acquisition_holds_the_account_for_the_whole_transaction(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana", None).await;

    let mut holder = pool.begin().await.expect("holder tx");
    let lock = repo::lock_customer(&mut holder, customer)
        .await
        .expect("holder lock");

    // Re-acquiring on the same transaction succeeds (re-entrant xact advisory lock).
    let lock2 = repo::lock_customer(&mut holder, customer)
        .await
        .expect("re-entrant lock");
    assert_eq!(lock.account_id(), lock2.account_id());

    // Another session sees the lock held until commit.
    let mut other = pool.begin().await.expect("other tx");
    let busy = repo::lock_customer(&mut other, customer).await;
    assert!(matches!(busy, Err(RepoError::CustomerBusy)));
    other.rollback().await.expect("other rollback");

    holder.commit().await.expect("holder commit");

    // After commit, another session acquires immediately.
    let mut after = pool.begin().await.expect("after tx");
    repo::lock_customer(&mut after, customer)
        .await
        .expect("lock after release");
    after.commit().await.expect("after commit");
}

// --- Credit limit authorization ------------------------------------------

#[sqlx::test]
async fn authorize_credit_enforces_limit_existing_debt_zero_limit_and_inactive(pool: PgPool) {
    let unlimited = seed_customer(&pool, "Unlimited", None).await;
    let capped = seed_customer(&pool, "Capped", Some(dec!(100.00))).await;
    let cash_only = seed_customer(&pool, "CashOnly", Some(dec!(0.00))).await;
    let inactive = seed_customer(&pool, "Inactive", None).await;
    deactivate_customer(&pool, inactive).await;

    // Unlimited allows any positive amount.
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_customer(&mut tx, unlimited).await.unwrap();
    repo::authorize_credit(&mut tx, &lock, dec!(999_999.99))
        .await
        .expect("unlimited customer");
    tx.commit().await.unwrap();

    // Cash-only (limit 0) rejects any positive on_account, allows 0.
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_customer(&mut tx, cash_only).await.unwrap();
    repo::authorize_credit(&mut tx, &lock, Decimal::ZERO)
        .await
        .expect("zero on_account");
    let err = repo::authorize_credit(&mut tx, &lock, dec!(0.01))
        .await
        .expect_err("cash-only must reject positive charge");
    assert!(matches!(
        err,
        RepoError::CreditLimitExceeded {
            available,
            ..
        } if available == Decimal::ZERO
    ));
    tx.rollback().await.unwrap();

    // Negative amount is rejected even when limit is None.
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_customer(&mut tx, unlimited).await.unwrap();
    let err = repo::authorize_credit(&mut tx, &lock, dec!(-1.00))
        .await
        .expect_err("negative amount");
    assert!(matches!(err, RepoError::NonPositiveAmount));
    tx.rollback().await.unwrap();

    // Inactive customer is rejected even for zero on_account.
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_customer(&mut tx, inactive).await.unwrap();
    let err = repo::authorize_credit(&mut tx, &lock, dec!(10.00))
        .await
        .expect_err("inactive");
    assert!(matches!(err, RepoError::CustomerInactive));
    tx.rollback().await.unwrap();

    // Existing debt reduces available capacity accurately.
    let s1 = seed_completed_sale(&pool, capped, dec!(60.00)).await;
    post_sale_charge(&pool, capped, s1, dec!(60.00)).await;

    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_customer(&mut tx, capped).await.unwrap();
    repo::authorize_credit(&mut tx, &lock, dec!(40.00))
        .await
        .expect("exact remaining 40 fits");
    let err = repo::authorize_credit(&mut tx, &lock, dec!(40.01))
        .await
        .expect_err("exceeds remaining 40");
    assert!(matches!(
        err,
        RepoError::CreditLimitExceeded {
            requested,
            available,
        } if requested == dec!(40.01) && available == dec!(40.00)
    ));
    tx.rollback().await.unwrap();

    // Lowering limit below existing balance reports available == 0.00 and still allows 0 on_account.
    set_credit_limit(&pool, capped, Some(dec!(30.00))).await;
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_customer(&mut tx, capped).await.unwrap();
    repo::authorize_credit(&mut tx, &lock, Decimal::ZERO)
        .await
        .expect("0 on_account allowed even over lowered limit");
    let err = repo::authorize_credit(&mut tx, &lock, dec!(1.00))
        .await
        .expect_err("new credit blocked");
    assert!(matches!(
        err,
        RepoError::CreditLimitExceeded {
            available,
            ..
        } if available == Decimal::ZERO
    ));
    tx.rollback().await.unwrap();
}

// --- Receipts, allocations, position & light balances --------------------

#[sqlx::test]
async fn receipts_allocations_position_and_light_balances_stay_consistent(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana", None).await;
    let other_customer = seed_customer(&pool, "Luis", None).await;
    let (method_id, wallet_id, wallet_acct) = seed_method(&pool, "Cash").await;
    let actor = seed_actor(&pool, "actor").await;

    let s1 = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let s2 = seed_completed_sale(&pool, customer, dec!(80.00)).await;
    let other_sale = seed_completed_sale(&pool, other_customer, dec!(50.00)).await;
    post_sale_charge(&pool, customer, s1, dec!(100.00)).await;
    post_sale_charge(&pool, customer, s2, dec!(80.00)).await;
    post_sale_charge(&pool, other_customer, other_sale, dec!(50.00)).await;

    // Guards: wrong customer, over-allocated, exceeding outstanding, duplicate sale.
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_customer(&mut tx, customer).await.unwrap();
    assert!(matches!(
        repo::record_receipt(
            &mut tx,
            &lock,
            NewReceipt {
                wallet_id,
                wallet_account_id: wallet_acct,
                payment_method_id: method_id,
                amount: dec!(50.00),
                allocations: &[(other_sale, dec!(50.00))],
                idempotency_key: None,
                idempotency_hash: None,
                reference_number: None,
                note: None,
                created_by: actor,
            },
        )
        .await,
        Err(RepoError::SaleOfAnotherCustomer)
    ));
    assert!(matches!(
        repo::record_receipt(
            &mut tx,
            &lock,
            NewReceipt {
                wallet_id,
                wallet_account_id: wallet_acct,
                payment_method_id: method_id,
                amount: dec!(50.00),
                allocations: &[(s1, dec!(60.00))],
                idempotency_key: None,
                idempotency_hash: None,
                reference_number: None,
                note: None,
                created_by: actor,
            },
        )
        .await,
        Err(RepoError::ReceiptOverAllocated { .. })
    ));
    assert!(matches!(
        repo::record_receipt(
            &mut tx,
            &lock,
            NewReceipt {
                wallet_id,
                wallet_account_id: wallet_acct,
                payment_method_id: method_id,
                amount: dec!(150.00),
                allocations: &[(s1, dec!(120.00))],
                idempotency_key: None,
                idempotency_hash: None,
                reference_number: None,
                note: None,
                created_by: actor,
            },
        )
        .await,
        Err(RepoError::OutstandingExceeded { .. })
    ));
    assert!(matches!(
        repo::record_receipt(
            &mut tx,
            &lock,
            NewReceipt {
                wallet_id,
                wallet_account_id: wallet_acct,
                payment_method_id: method_id,
                amount: dec!(50.00),
                allocations: &[(s1, dec!(10.00)), (s1, dec!(10.00))],
                idempotency_key: None,
                idempotency_hash: None,
                reference_number: None,
                note: None,
                created_by: actor,
            },
        )
        .await,
        Err(RepoError::DuplicateAllocation { sale_id }) if sale_id == s1
    ));
    tx.rollback().await.unwrap();

    // Receipt of 220.00 explicitly allocating 70.00 to s1 merges with FIFO
    // auto-allocation of the remaining open debt (30.00 on s1 + 80.00 on s2)
    // and leaves 40.00 as unapplied advance credit.
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_customer(&mut tx, customer).await.unwrap();
    let rec = repo::record_receipt(
        &mut tx,
        &lock,
        NewReceipt {
            wallet_id,
            wallet_account_id: wallet_acct,
            payment_method_id: method_id,
            amount: dec!(220.00),
            allocations: &[(s1, dec!(70.00))],
            idempotency_key: Some("rcpt-1"),
            idempotency_hash: Some("h1"),
            reference_number: Some("REF-RCPT-1"),
            note: Some("partial + fifo + advance"),
            created_by: actor,
        },
    )
    .await
    .expect("record receipt");
    assert_eq!(rec.allocated_sale_ids, vec![s1, s2]);
    assert!(rec.doc_number > 0);
    assert_eq!(rec.reference_number.as_deref(), Some("REF-RCPT-1"));
    tx.commit().await.unwrap();

    let pos = repo::account_position(&pool, customer).await.unwrap();
    let bal = repo::account_balances(&pool, customer).await.unwrap();
    let open = repo::outstanding_by_sale(&pool, customer).await.unwrap();
    let open_sum: Decimal = open.iter().map(|s| s.outstanding).sum();

    assert!(pos.is_consistent());
    assert_eq!(pos.balance, dec!(-40.00)); // 180 charged - 220 received
    assert_eq!(pos.outstanding_total, Decimal::ZERO); // both s1 and s2 settled
    assert_eq!(pos.available_credit, dec!(40.00)); // 220 - 180 unapplied
    assert_eq!(pos.outstanding_total, open_sum);
    assert_eq!(bal.balance, pos.balance);
    assert_eq!(bal.available_credit, pos.available_credit);
    assert_eq!(
        ledger::wallet_balance(&pool, wallet_id).await.unwrap(),
        dec!(220.00)
    );
}

// --- Oldest-first credit auto-application (>100 receipts) ----------------

#[sqlx::test]
async fn apply_available_credit_consumes_more_than_100_receipts_oldest_first(pool: PgPool) {
    let customer = seed_customer(&pool, "ManyReceipts", None).await;
    let (method_id, wallet_id, wallet_acct) = seed_method(&pool, "Cash").await;
    let actor = seed_actor(&pool, "actor").await;

    let mut receipt_ids = Vec::with_capacity(105);
    for _ in 0..105 {
        let mut tx = pool.begin().await.unwrap();
        let lock = repo::lock_customer(&mut tx, customer).await.unwrap();
        let r = repo::record_receipt(
            &mut tx,
            &lock,
            NewReceipt {
                wallet_id,
                wallet_account_id: wallet_acct,
                payment_method_id: method_id,
                amount: dec!(1.00),
                allocations: &[],
                idempotency_key: None,
                idempotency_hash: None,
                reference_number: None,
                note: None,
                created_by: actor,
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        receipt_ids.push(r.entry_id);
    }

    let sale = seed_completed_sale(&pool, customer, dec!(102.50)).await;
    let charge_line = post_sale_charge(&pool, customer, sale, dec!(102.50)).await;

    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_customer(&mut tx, customer).await.unwrap();
    let applied = repo::apply_available_credit(&mut tx, &lock, charge_line, dec!(102.50))
        .await
        .expect("apply credit");
    tx.commit().await.unwrap();
    assert_eq!(applied, dec!(102.50));

    let allocs: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT source_line_id, amount
         FROM ledger_allocations
         WHERE target_line_id = $1
         ORDER BY created_at ASC, id ASC",
    )
    .bind(charge_line)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(allocs.len(), 103);
    for (i, &(src, amt)) in allocs[..102].iter().enumerate() {
        assert_eq!(src, receipt_ids[i]);
        assert_eq!(amt, dec!(1.00));
    }
    assert_eq!(allocs[102], (receipt_ids[102], dec!(0.50)));

    let pos = repo::account_position(&pool, customer).await.unwrap();
    assert!(pos.is_consistent());
    assert_eq!(pos.balance, dec!(-2.50));
    assert_eq!(pos.available_credit, dec!(2.50));
    assert_eq!(pos.outstanding_total, Decimal::ZERO);
}

// --- Credit refund attribution (same-wallet + cross-wallet + idempotency) -

#[sqlx::test]
async fn credit_refund_prefers_same_wallet_splits_cross_wallet_and_matches_position(pool: PgPool) {
    let customer = seed_customer(&pool, "RefundCo", None).await;
    let (cash_method, cash_wallet, cash_acct) = seed_method(&pool, "Cash").await;
    let (bank_method, bank_wallet, bank_acct) = seed_method(&pool, "Bank").await;
    let actor = seed_actor(&pool, "actor").await;

    // Older receipt in Bank ($50), newer receipt in Cash ($30).
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_customer(&mut tx, customer).await.unwrap();
    let bank_rcpt = repo::record_receipt(
        &mut tx,
        &lock,
        NewReceipt {
            wallet_id: bank_wallet,
            wallet_account_id: bank_acct,
            payment_method_id: bank_method,
            amount: dec!(50.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            reference_number: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap();
    let cash_rcpt = repo::record_receipt(
        &mut tx,
        &lock,
        NewReceipt {
            wallet_id: cash_wallet,
            wallet_account_id: cash_acct,
            payment_method_id: cash_method,
            amount: dec!(30.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            reference_number: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Refunding $40 from Cash must consume the $30 Cash receipt FIRST (same-wallet preference),
    // then $10 from the older Bank receipt.
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_customer(&mut tx, customer).await.unwrap();
    let recorded_refund = repo::record_credit_refund_with_key(
        &mut tx,
        &lock,
        NewCreditRefund {
            wallet_id: cash_wallet,
            wallet_account_id: cash_acct,
            payment_method_id: cash_method,
            amount: dec!(40.00),
            idempotency_key: Some("ref-1"),
            idempotency_hash: Some("rh-1"),
            reference_number: Some("REF-CR-1"),
            note: Some("partial refund"),
            created_by: actor,
        },
    )
    .await
    .expect("credit refund");
    let refund_line = recorded_refund.entry_id;
    assert!(recorded_refund.doc_number > 0);
    assert_eq!(
        recorded_refund.reference_number.as_deref(),
        Some("REF-CR-1")
    );
    tx.commit().await.unwrap();

    let attrs: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT source_line_id, amount
         FROM ledger_allocations
         WHERE target_line_id = $1
         ORDER BY created_at ASC, id ASC",
    )
    .bind(refund_line)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        attrs,
        vec![
            (cash_rcpt.entry_id, dec!(30.00)),
            (bank_rcpt.entry_id, dec!(10.00)),
        ]
    );

    // Balances & wallets match.
    let pos = repo::account_position(&pool, customer).await.unwrap();
    let bal = repo::account_balances(&pool, customer).await.unwrap();
    assert!(pos.is_consistent());
    assert_eq!(pos.balance, dec!(-40.00));
    assert_eq!(pos.available_credit, dec!(40.00));
    assert_eq!(bal.balance, pos.balance);
    assert_eq!(bal.available_credit, pos.available_credit);
    assert_eq!(
        ledger::wallet_balance(&pool, cash_wallet).await.unwrap(),
        dec!(-10.00)
    );
    assert_eq!(
        ledger::wallet_balance(&pool, bank_wallet).await.unwrap(),
        dec!(50.00)
    );

    // Trying to refund more than the remaining $40 is rejected cleanly.
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_customer(&mut tx, customer).await.unwrap();
    let err = repo::record_credit_refund_with_key(
        &mut tx,
        &lock,
        NewCreditRefund {
            wallet_id: bank_wallet,
            wallet_account_id: bank_acct,
            payment_method_id: bank_method,
            amount: dec!(40.01),
            idempotency_key: None,
            idempotency_hash: None,
            reference_number: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .expect_err("exceeds available credit");
    assert!(matches!(
        err,
        RepoError::CreditRefundExceedsCredit {
            requested,
            available,
        } if requested == dec!(40.01) && available == dec!(40.00)
    ));
    tx.rollback().await.unwrap();
}
