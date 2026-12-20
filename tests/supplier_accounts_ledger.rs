//! Supplier sub-ledger repository tests under the unified double-entry ledger.
//!
//! Exercises `supplier_accounts::repository` directly against Postgres:
//! advisory locking (`lock_supplier`), informational credit limit & inactive
//! guard (`ensure_active_supplier`), atomic payments (`record_payment`),
//! oldest-first credit auto-application (`apply_available_credit`), credit
//! refunds with same-wallet preference and cross-wallet attribution
//! (`record_credit_refund`), and agreement between `account_balances`,
//! `account_position`, and `outstanding_by_purchase`.

use crate::common::seed_actor;
use organox::ledger::PURCHASES_COST_ACCOUNT_ID;
use organox::ledger::model::{
    JournalEntryType, JournalLineKind, LedgerAccountKind, NewJournalEntry, NewJournalLine,
};
use organox::ledger::repository as ledger;
use organox::supplier_accounts::repository::{
    self as repo, NewSupplierCreditRefund, NewSupplierPayment, RepoError,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use uuid::Uuid;

// --- Fixtures ------------------------------------------------------------

async fn seed_supplier(pool: &PgPool, name: &str, credit_limit: Option<Decimal>) -> Uuid {
    let id = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin");
    let acct = ledger::create_account(&mut tx, LedgerAccountKind::SupplierAp)
        .await
        .expect("supplier ledger account");
    sqlx::query(
        "INSERT INTO suppliers (id, ledger_account_id, name, credit_limit)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(id)
    .bind(acct)
    .bind(name)
    .bind(credit_limit)
    .execute(&mut *tx)
    .await
    .expect("supplier");
    tx.commit().await.expect("commit");
    id
}

async fn deactivate_supplier(pool: &PgPool, supplier_id: Uuid) {
    sqlx::query("UPDATE suppliers SET is_active = false WHERE id = $1")
        .bind(supplier_id)
        .execute(pool)
        .await
        .expect("deactivate supplier");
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

async fn seed_completed_purchase(pool: &PgPool, supplier_id: Uuid, total: Decimal) -> Uuid {
    let purchase_id = Uuid::now_v7();
    let actor = seed_actor(pool, "purchase-actor").await;
    let name: String = sqlx::query_scalar("SELECT name FROM suppliers WHERE id = $1")
        .bind(supplier_id)
        .fetch_one(pool)
        .await
        .expect("supplier name");
    sqlx::query(
        "INSERT INTO purchases (id, status, doc_number, supplier_id, supplier_name, total,
                                created_by, completed_by, completed_at)
         VALUES ($1, 'completed', nextval('public.purchases_doc_number_seq'), $2, $3, $4, $5, $5, now())",
    )
    .bind(purchase_id)
    .bind(supplier_id)
    .bind(name)
    .bind(total)
    .bind(actor)
    .execute(pool)
    .await
    .expect("purchase");
    purchase_id
}

async fn post_purchase_charge(
    pool: &PgPool,
    supplier_id: Uuid,
    purchase_id: Uuid,
    amount: Decimal,
) -> Uuid {
    let mut tx = pool.begin().await.expect("begin");
    let actor = seed_actor(pool, "ledger-actor").await;
    let lock = repo::lock_supplier(&mut tx, supplier_id)
        .await
        .expect("lock");
    let posted = ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::PurchaseCompletion,
            source: organox::ledger::JournalEntrySource::Purchase(purchase_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![
                NewJournalLine::debit(
                    PURCHASES_COST_ACCOUNT_ID,
                    JournalLineKind::PurchasesLeg,
                    amount,
                ),
                NewJournalLine::credit(lock.account_id(), JournalLineKind::Charge, amount),
            ],
        },
    )
    .await
    .expect("post purchase charge");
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
async fn lock_supplier_restores_the_sessions_lock_timeout_default(pool: PgPool) {
    let supplier = seed_supplier(&pool, "Mill", None).await;
    let mut conn = pool.acquire().await.expect("conn");
    let before: String = sqlx::query_scalar("SHOW lock_timeout")
        .fetch_one(&mut *conn)
        .await
        .expect("show before");

    let mut tx = sqlx::Connection::begin(&mut *conn).await.expect("begin");
    let _lock = repo::lock_supplier(&mut tx, supplier).await.expect("lock");
    tx.commit().await.expect("commit");

    let after: String = sqlx::query_scalar("SHOW lock_timeout")
        .fetch_one(&mut *conn)
        .await
        .expect("show after");
    assert_eq!(after, before);
}

#[sqlx::test]
async fn lock_supplier_maps_lock_timeout_to_supplier_busy_and_aborts_tx(pool: PgPool) {
    let supplier = seed_supplier(&pool, "Mill", None).await;

    let mut holder = pool.begin().await.expect("holder tx");
    let _held = repo::lock_supplier(&mut holder, supplier)
        .await
        .expect("holder lock");

    let mut waiter = pool.begin().await.expect("waiter tx");
    let err = repo::lock_supplier(&mut waiter, supplier)
        .await
        .expect_err("lock contention must return SupplierBusy");
    assert!(matches!(err, RepoError::SupplierBusy), "got {err:?}");

    let probe = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&mut *waiter)
        .await;
    assert!(probe.is_err(), "aborted transaction must reject queries");

    waiter.rollback().await.expect("waiter rollback");
    holder.rollback().await.expect("holder rollback");
}

#[sqlx::test]
async fn one_advisory_lock_acquisition_holds_the_account_for_the_whole_transaction(pool: PgPool) {
    let supplier = seed_supplier(&pool, "Mill", None).await;

    let mut holder = pool.begin().await.expect("holder tx");
    let lock = repo::lock_supplier(&mut holder, supplier)
        .await
        .expect("holder lock");
    let lock2 = repo::lock_supplier(&mut holder, supplier)
        .await
        .expect("re-entrant lock");
    assert_eq!(lock.account_id(), lock2.account_id());

    let mut other = pool.begin().await.expect("other tx");
    assert!(matches!(
        repo::lock_supplier(&mut other, supplier).await,
        Err(RepoError::SupplierBusy)
    ));
    other.rollback().await.expect("other rollback");
    holder.commit().await.expect("holder commit");

    let mut after = pool.begin().await.expect("after tx");
    repo::lock_supplier(&mut after, supplier)
        .await
        .expect("lock after release");
    after.commit().await.expect("after commit");
}

// --- Active supplier & informational credit limit ------------------------

#[sqlx::test]
async fn ensure_active_supplier_allows_over_cap_and_blocks_inactive(pool: PgPool) {
    let capped = seed_supplier(&pool, "Capped Mill", Some(dec!(50.00))).await;
    let inactive = seed_supplier(&pool, "Inactive Mill", None).await;
    deactivate_supplier(&pool, inactive).await;

    let p = seed_completed_purchase(&pool, capped, dec!(500.00)).await;
    post_purchase_charge(&pool, capped, p, dec!(500.00)).await;

    // Supplier credit limits are informational: exceeding 50.00 still succeeds.
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_supplier(&mut tx, capped).await.unwrap();
    repo::ensure_active_supplier(&mut tx, &lock)
        .await
        .expect("active supplier allowed even above informational credit limit");
    tx.commit().await.unwrap();

    // Deactivated supplier is refused.
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_supplier(&mut tx, inactive).await.unwrap();
    let err = repo::ensure_active_supplier(&mut tx, &lock)
        .await
        .expect_err("inactive supplier must be rejected");
    assert!(matches!(err, RepoError::SupplierInactive));
    tx.rollback().await.unwrap();
}

// --- Payments, allocations, position & light balances --------------------

#[sqlx::test]
async fn payments_allocations_position_and_light_balances_stay_consistent(pool: PgPool) {
    let supplier = seed_supplier(&pool, "Mill A", None).await;
    let other_supplier = seed_supplier(&pool, "Mill B", None).await;
    let (method_id, wallet_id, wallet_acct) = seed_method(&pool, "Bank").await;
    let actor = seed_actor(&pool, "actor").await;

    let p1 = seed_completed_purchase(&pool, supplier, dec!(100.00)).await;
    let p2 = seed_completed_purchase(&pool, supplier, dec!(80.00)).await;
    let other_p = seed_completed_purchase(&pool, other_supplier, dec!(50.00)).await;
    post_purchase_charge(&pool, supplier, p1, dec!(100.00)).await;
    post_purchase_charge(&pool, supplier, p2, dec!(80.00)).await;
    post_purchase_charge(&pool, other_supplier, other_p, dec!(50.00)).await;

    // Guards: wrong supplier, over-allocated, exceeding outstanding, duplicate purchase.
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_supplier(&mut tx, supplier).await.unwrap();
    assert!(matches!(
        repo::record_payment(
            &mut tx,
            &lock,
            NewSupplierPayment {
                wallet_id,
                wallet_account_id: wallet_acct,
                payment_method_id: method_id,
                amount: dec!(50.00),
                allocations: &[(other_p, dec!(50.00))],
                idempotency_key: None,
                idempotency_hash: None,
                reference_number: None,
                note: None,
                created_by: actor,
            },
        )
        .await,
        Err(RepoError::PurchaseOfAnotherSupplier)
    ));
    assert!(matches!(
        repo::record_payment(
            &mut tx,
            &lock,
            NewSupplierPayment {
                wallet_id,
                wallet_account_id: wallet_acct,
                payment_method_id: method_id,
                amount: dec!(50.00),
                allocations: &[(p1, dec!(60.00))],
                idempotency_key: None,
                idempotency_hash: None,
                reference_number: None,
                note: None,
                created_by: actor,
            },
        )
        .await,
        Err(RepoError::PaymentOverAllocated { .. })
    ));
    assert!(matches!(
        repo::record_payment(
            &mut tx,
            &lock,
            NewSupplierPayment {
                wallet_id,
                wallet_account_id: wallet_acct,
                payment_method_id: method_id,
                amount: dec!(150.00),
                allocations: &[(p1, dec!(120.00))],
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
        repo::record_payment(
            &mut tx,
            &lock,
            NewSupplierPayment {
                wallet_id,
                wallet_account_id: wallet_acct,
                payment_method_id: method_id,
                amount: dec!(50.00),
                allocations: &[(p1, dec!(10.00)), (p1, dec!(10.00))],
                idempotency_key: None,
                idempotency_hash: None,
                reference_number: None,
                note: None,
                created_by: actor,
            },
        )
        .await,
        Err(RepoError::DuplicateAllocation { purchase_id }) if purchase_id == p1
    ));
    tx.rollback().await.unwrap();

    // Payment of 220.00 explicitly allocating 70.00 to p1 merges with FIFO
    // auto-allocation of the remaining open payables (30.00 on p1 + 80.00 on p2)
    // and leaves 40.00 as unapplied advance credit.
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_supplier(&mut tx, supplier).await.unwrap();
    let pay = repo::record_payment(
        &mut tx,
        &lock,
        NewSupplierPayment {
            wallet_id,
            wallet_account_id: wallet_acct,
            payment_method_id: method_id,
            amount: dec!(220.00),
            allocations: &[(p1, dec!(70.00))],
            idempotency_key: Some("pay-1"),
            idempotency_hash: Some("ph-1"),
            reference_number: None,
            note: Some("partial + fifo + advance"),
            created_by: actor,
        },
    )
    .await
    .expect("record payment");
    assert_eq!(pay.allocated_purchase_ids, vec![p1, p2]);
    tx.commit().await.unwrap();

    let pos = repo::account_position(&pool, supplier).await.unwrap();
    let bal = repo::account_balances(&pool, supplier).await.unwrap();
    let open = repo::outstanding_by_purchase(&pool, supplier)
        .await
        .unwrap();
    let open_sum: Decimal = open.iter().map(|p| p.outstanding).sum();

    assert!(pos.is_consistent());
    assert_eq!(pos.balance, dec!(-40.00)); // 180 payable - 220 paid
    assert_eq!(pos.outstanding_total, Decimal::ZERO); // both p1 and p2 settled
    assert_eq!(pos.available_credit, dec!(40.00)); // 220 - 180 unapplied
    assert_eq!(pos.outstanding_total, open_sum);
    assert_eq!(bal.balance, pos.balance);
    assert_eq!(bal.available_credit, pos.available_credit);
    assert_eq!(
        ledger::wallet_balance(&pool, wallet_id).await.unwrap(),
        dec!(-220.00)
    );
}

// --- Oldest-first credit auto-application (>100 payments) ----------------

#[sqlx::test]
async fn apply_available_credit_consumes_more_than_100_payments_oldest_first(pool: PgPool) {
    let supplier = seed_supplier(&pool, "ManyPayments", None).await;
    let (method_id, wallet_id, wallet_acct) = seed_method(&pool, "Bank").await;
    let actor = seed_actor(&pool, "actor").await;

    let mut payment_ids = Vec::with_capacity(105);
    for _ in 0..105 {
        let mut tx = pool.begin().await.unwrap();
        let lock = repo::lock_supplier(&mut tx, supplier).await.unwrap();
        let p = repo::record_payment(
            &mut tx,
            &lock,
            NewSupplierPayment {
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
        payment_ids.push(p.entry_id);
    }

    let purchase = seed_completed_purchase(&pool, supplier, dec!(102.50)).await;
    let charge_line = post_purchase_charge(&pool, supplier, purchase, dec!(102.50)).await;

    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_supplier(&mut tx, supplier).await.unwrap();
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
        assert_eq!(src, payment_ids[i]);
        assert_eq!(amt, dec!(1.00));
    }
    assert_eq!(allocs[102], (payment_ids[102], dec!(0.50)));

    let pos = repo::account_position(&pool, supplier).await.unwrap();
    assert!(pos.is_consistent());
    assert_eq!(pos.balance, dec!(-2.50));
    assert_eq!(pos.available_credit, dec!(2.50));
    assert_eq!(pos.outstanding_total, Decimal::ZERO);
}

// --- Credit refund attribution (same-wallet + cross-wallet + guard) ------

#[sqlx::test]
async fn credit_refund_prefers_same_wallet_splits_cross_wallet_and_matches_position(pool: PgPool) {
    let supplier = seed_supplier(&pool, "RefundMill", None).await;
    let (cash_method, cash_wallet, cash_acct) = seed_method(&pool, "Cash").await;
    let (bank_method, bank_wallet, bank_acct) = seed_method(&pool, "Bank").await;
    let actor = seed_actor(&pool, "actor").await;

    // Older payment from Bank ($50), newer payment from Cash ($30).
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_supplier(&mut tx, supplier).await.unwrap();
    let bank_pay = repo::record_payment(
        &mut tx,
        &lock,
        NewSupplierPayment {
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
    let cash_pay = repo::record_payment(
        &mut tx,
        &lock,
        NewSupplierPayment {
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

    // Refunding $40 into Cash consumes the $30 Cash payment first, then $10 from Bank.
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_supplier(&mut tx, supplier).await.unwrap();
    let recorded_refund = repo::record_credit_refund(
        &mut tx,
        &lock,
        NewSupplierCreditRefund {
            wallet_id: cash_wallet,
            wallet_account_id: cash_acct,
            payment_method_id: cash_method,
            amount: dec!(40.00),
            idempotency_key: Some("sref-1"),
            idempotency_hash: Some("srh-1"),
            reference_number: None,
            note: Some("partial supplier refund"),
            created_by: actor,
        },
    )
    .await
    .expect("supplier credit refund");
    let refund_line = recorded_refund.entry_id;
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
            (cash_pay.entry_id, dec!(30.00)),
            (bank_pay.entry_id, dec!(10.00)),
        ]
    );

    let pos = repo::account_position(&pool, supplier).await.unwrap();
    let bal = repo::account_balances(&pool, supplier).await.unwrap();
    assert!(pos.is_consistent());
    assert_eq!(pos.balance, dec!(-40.00));
    assert_eq!(pos.available_credit, dec!(40.00));
    assert_eq!(bal.balance, pos.balance);
    assert_eq!(bal.available_credit, pos.available_credit);
    assert_eq!(
        ledger::wallet_balance(&pool, cash_wallet).await.unwrap(),
        dec!(10.00)
    );
    assert_eq!(
        ledger::wallet_balance(&pool, bank_wallet).await.unwrap(),
        dec!(-50.00)
    );

    // Trying to refund more than remaining $40 is rejected cleanly.
    let mut tx = pool.begin().await.unwrap();
    let lock = repo::lock_supplier(&mut tx, supplier).await.unwrap();
    let err = repo::record_credit_refund(
        &mut tx,
        &lock,
        NewSupplierCreditRefund {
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
