//! Ledger-level tests for `supplier_accounts` (migrations 0025–0029 and
//! `src/supplier_accounts/repository.rs`).

use organox::payments::model::WalletMovementKind;
use organox::payments::repository::{self as wallets, NewMethod, NewWalletMovement};
use organox::supplier_accounts::repository::{
    self as ledger, NewSupplierCreditRefund, NewSupplierPayment, RepoError,
};
use organox::supplier_accounts::service;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::{Connection, PgPool};
use uuid::Uuid;

fn setup_actor() -> Uuid {
    Uuid::now_v7()
}

async fn setup_supplier(pool: &PgPool, name: &str, credit_limit: Option<Decimal>) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO suppliers (id, name, credit_limit) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(name)
        .bind(credit_limit)
        .execute(pool)
        .await
        .unwrap();
    id
}

async fn setup_completed_purchase(
    pool: &PgPool,
    supplier_id: Uuid,
    supplier_name: &str,
    total: Decimal,
    actor: Uuid,
) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchases (id, status, supplier_id, supplier_name, total, created_by, completed_by, completed_at)
         VALUES ($1, 'completed', $2, $3, $4, $5, $5, now())",
    )
    .bind(id)
    .bind(supplier_id)
    .bind(supplier_name)
    .bind(total)
    .bind(actor)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn setup_method(pool: &PgPool, name: &str) -> (Uuid, Uuid) {
    let wallet = wallets::create_wallet(pool, &format!("{name} wallet"))
        .await
        .unwrap();
    let method = wallets::create_method(
        pool,
        NewMethod {
            name,
            wallet_id: wallet,
        },
    )
    .await
    .unwrap();
    (wallet, method)
}

async fn insert_supplier_movement(
    pool: &PgPool,
    wallet_id: Uuid,
    method_id: Uuid,
    supplier_id: Uuid,
    kind: WalletMovementKind,
    amount: Decimal,
    actor: Uuid,
) -> Uuid {
    wallets::insert_movement(
        pool,
        NewWalletMovement {
            wallet_id,
            kind,
            amount,
            sale_id: None,
            purchase_id: None,
            payment_method_id: Some(method_id),
            credit_note_id: None,
            purchase_return_id: None,
            customer_id: None,
            supplier_id: Some(supplier_id),
            note: Some("ledger test"),
            created_by: Some(actor),
        },
    )
    .await
    .unwrap()
}

#[sqlx::test]
async fn charge_payment_allocation_and_invariant_hold(pool: PgPool) {
    let actor = setup_actor();
    let supplier = setup_supplier(&pool, "Acme", None).await;
    let p1 = setup_completed_purchase(&pool, supplier, "Acme", dec!(200.00), actor).await;
    let p2 = setup_completed_purchase(&pool, supplier, "Acme", dec!(100.00), actor).await;
    let (wallet, method) = setup_method(&pool, "Bank").await;

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    ledger::record_charge(&mut tx, &lock_supplier, p1, dec!(200.00), actor)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // Pay 250 against p1 (200): 200 closes p1, surplus 50 becomes available
    // credit. Sent through the service, which owns the idempotency replay.
    let rec = service::record_payment(
        &pool,
        supplier,
        service::RecordPaymentInput {
            payment_method_id: method,
            amount: dec!(250.00),
            allocations: &[(p1, dec!(200.00))],
            idempotency_key: Some("pay-1"),
            note: None,
            actor,
        },
    )
    .await
    .unwrap();
    assert!(!rec.replayed);

    // Replay answers with the same entry without rewriting it.
    let replay = service::record_payment(
        &pool,
        supplier,
        service::RecordPaymentInput {
            payment_method_id: method,
            amount: dec!(250.00),
            allocations: &[(p1, dec!(200.00))],
            idempotency_key: Some("pay-1"),
            note: None,
            actor,
        },
    )
    .await
    .unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.entry_id, rec.entry_id);

    let payments: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM supplier_account_entries WHERE supplier_id = $1 AND kind = 'payment'",
    )
    .bind(supplier)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(payments, 1);

    // The service owns the replay; the repository underneath keeps only the
    // constraint backstop, so a duplicate key that bypasses the service is
    // refused instead of silently answered.
    let mv = insert_supplier_movement(
        &pool,
        wallet,
        method,
        supplier,
        WalletMovementKind::SupplierAccountPayment,
        dec!(250.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let result = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: mv,
            amount: dec!(250.00),
            allocations: &[],
            idempotency_key: Some("pay-1"),
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await;
    tx.rollback().await.unwrap();
    assert!(matches!(result, Err(RepoError::AlreadyRecorded)));

    let pos = ledger::account_position(&pool, supplier).await.unwrap();
    assert_eq!(pos.balance, dec!(-50.00));
    assert_eq!(pos.available_credit, dec!(50.00));
    assert_eq!(pos.outstanding_total, dec!(0.00));
    assert!(pos.is_consistent());

    // Now charge p2 (100) and apply available credit (50) automatically to p2.
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    ledger::record_charge(&mut tx, &lock_supplier, p2, dec!(100.00), actor)
        .await
        .unwrap();
    let balances = ledger::account_balances_in(&mut tx, supplier)
        .await
        .unwrap();
    let applied = ledger::apply_available_credit(
        &mut tx,
        &lock_supplier,
        p2,
        dec!(100.00),
        balances.available_credit,
    )
    .await
    .unwrap();
    assert_eq!(applied, dec!(50.00));
    tx.commit().await.unwrap();

    let pos = ledger::account_position(&pool, supplier).await.unwrap();
    assert_eq!(pos.balance, dec!(50.00));
    assert_eq!(pos.available_credit, dec!(0.00));
    assert_eq!(pos.outstanding_total, dec!(50.00));
    assert!(pos.is_consistent());
}

#[sqlx::test]
async fn credit_limit_authorization_allows_over_cap_and_blocks_inactive_suppliers(pool: PgPool) {
    let actor = setup_actor();
    let zero_cap = setup_supplier(&pool, "ZeroCap", Some(dec!(0.00))).await;
    let capped = setup_supplier(&pool, "Capped", Some(dec!(100.00))).await;
    let unlimited = setup_supplier(&pool, "Unlimited", None).await;

    // Informational credit_limit (including 0.00 and positive caps) never blocks
    // recording received purchases and real payables.
    let mut tx = pool.begin().await.unwrap();
    let lock_zero_cap = ledger::lock_supplier(&mut tx, zero_cap)
        .await
        .expect("lock");
    assert!(
        ledger::authorize_credit(&mut tx, &lock_zero_cap, dec!(0.00))
            .await
            .is_ok()
    );
    assert!(
        ledger::authorize_credit(&mut tx, &lock_zero_cap, dec!(1.00))
            .await
            .is_ok()
    );
    tx.rollback().await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    let lock_capped = ledger::lock_supplier(&mut tx, capped).await.expect("lock");
    assert!(
        ledger::authorize_credit(&mut tx, &lock_capped, dec!(100.00))
            .await
            .is_ok()
    );
    assert!(
        ledger::authorize_credit(&mut tx, &lock_capped, dec!(100.01))
            .await
            .is_ok()
    );
    tx.rollback().await.unwrap();

    // Unlimited allows large amount.
    let mut tx = pool.begin().await.unwrap();
    let lock_unlimited = ledger::lock_supplier(&mut tx, unlimited)
        .await
        .expect("lock");
    assert!(
        ledger::authorize_credit(&mut tx, &lock_unlimited, dec!(999999.00))
            .await
            .is_ok()
    );
    tx.rollback().await.unwrap();

    // Inactive supplier is still rejected.
    sqlx::query("UPDATE suppliers SET is_active = false WHERE id = $1")
        .bind(unlimited)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let lock_unlimited = ledger::lock_supplier(&mut tx, unlimited)
        .await
        .expect("lock");
    let err = ledger::authorize_credit(&mut tx, &lock_unlimited, dec!(10.00))
        .await
        .unwrap_err();
    assert!(matches!(err, RepoError::SupplierInactive));
    let _ = actor;
}

#[sqlx::test]
async fn credit_refund_enforces_guards(pool: PgPool) {
    let actor = setup_actor();
    let supplier = setup_supplier(&pool, "RefundCo", None).await;
    let (wallet, method) = setup_method(&pool, "Cash").await;

    // Prepay 100 without allocations -> balance -100, available_credit 100.
    let pay_mv = insert_supplier_movement(
        &pool,
        wallet,
        method,
        supplier,
        WalletMovementKind::SupplierAccountPayment,
        dec!(100.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: pay_mv,
            amount: dec!(100.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Supplier refunds 60 back into wallet.
    let ref_mv = insert_supplier_movement(
        &pool,
        wallet,
        method,
        supplier,
        WalletMovementKind::SupplierAccountRefund,
        dec!(60.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    ledger::record_credit_refund(
        &mut tx,
        &lock_supplier,
        NewSupplierCreditRefund {
            wallet_movement_id: ref_mv,
            amount: dec!(60.00),
            idempotency_key: Some("ref-1"),
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let pos = ledger::account_position(&pool, supplier).await.unwrap();
    assert_eq!(pos.balance, dec!(-40.00));
    assert_eq!(pos.available_credit, dec!(40.00));
    assert!(pos.is_consistent());

    // Wallet net balance: -100 + 60 = -40.
    let wb = wallets::get_wallet(&pool, wallet).await.unwrap().balance;
    assert_eq!(wb, dec!(-40.00));

    // Trying to refund 50 (> 40 remaining) fails.
    let over_mv = insert_supplier_movement(
        &pool,
        wallet,
        method,
        supplier,
        WalletMovementKind::SupplierAccountRefund,
        dec!(50.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let err = ledger::record_credit_refund(
        &mut tx,
        &lock_supplier,
        NewSupplierCreditRefund {
            wallet_movement_id: over_mv,
            amount: dec!(50.00),
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(
        err,
        RepoError::CreditRefundExceedsCredit {
            requested,
            available
        } if requested == dec!(50.00) && available == dec!(40.00)
    ));
}

#[sqlx::test]
async fn append_only_and_wallet_exclusivity_triggers_hold(pool: PgPool) {
    let actor = setup_actor();
    let supplier = setup_supplier(&pool, "AppendCo", None).await;
    let p = setup_completed_purchase(&pool, supplier, "AppendCo", dec!(50.00), actor).await;

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let entry_id = ledger::record_charge(&mut tx, &lock_supplier, p, dec!(50.00), actor)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // Append-only refuses UPDATE and DELETE.
    let upd = sqlx::query("UPDATE supplier_account_entries SET amount = 10.00 WHERE id = $1")
        .bind(entry_id)
        .execute(&pool)
        .await;
    assert!(upd.is_err());

    let del = sqlx::query("DELETE FROM supplier_account_entries WHERE id = $1")
        .bind(entry_id)
        .execute(&pool)
        .await;
    assert!(del.is_err());

    // Cross-column exclusivity rejects setting both purchase_id and supplier_id.
    let (wallet, method) = setup_method(&pool, "Cash2").await;
    let bad = sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, kind, amount, purchase_id, supplier_id, payment_method_id)
         VALUES ($1, $2, 'supplier_account_payment', 10.00, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(wallet)
    .bind(p)
    .bind(supplier)
    .bind(method)
    .execute(&pool)
    .await;
    assert!(bad.is_err());
}

#[sqlx::test]
async fn write_guards_reject_invalid_backing_charges_payments_allocations_and_adjustments(
    pool: PgPool,
) {
    let actor = setup_actor();
    let supplier = setup_supplier(&pool, "GuardCo", None).await;
    let other_supplier = setup_supplier(&pool, "OtherCo", None).await;
    let (wallet, method) = setup_method(&pool, "Bank").await;

    // --- record_charge guards: upfront-paid bound and duplicate charge ---
    let p_partial = setup_completed_purchase(&pool, supplier, "GuardCo", dec!(100.00), actor).await;
    wallets::insert_movement(
        &pool,
        NewWalletMovement {
            wallet_id: wallet,
            kind: WalletMovementKind::PurchasePayment,
            amount: dec!(40.00),
            sale_id: None,
            purchase_id: Some(p_partial),
            payment_method_id: Some(method),
            credit_note_id: None,
            purchase_return_id: None,
            customer_id: None,
            supplier_id: None,
            note: Some("upfront cash"),
            created_by: Some(actor),
        },
    )
    .await
    .unwrap();

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let err = ledger::record_charge(&mut tx, &lock_supplier, p_partial, dec!(60.01), actor)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        RepoError::ChargeExceedsPurchaseTotal {
            requested,
            available
        } if requested == dec!(60.01) && available == dec!(60.00)
    ));
    tx.rollback().await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let charge_entry_id =
        ledger::record_charge(&mut tx, &lock_supplier, p_partial, dec!(60.00), actor)
            .await
            .unwrap();
    tx.commit().await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let err = ledger::record_charge(&mut tx, &lock_supplier, p_partial, dec!(10.00), actor)
        .await
        .unwrap_err();
    assert!(matches!(err, RepoError::AlreadyCharged));
    tx.rollback().await.unwrap();

    // --- ensure_movement_backing: missing, amount mismatch, wrong kind, wrong supplier ---
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let err = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: Uuid::now_v7(),
            amount: dec!(10.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .err()
    .expect("missing movement must fail");
    assert!(matches!(err, RepoError::MovementNotFound));
    tx.rollback().await.unwrap();

    let pay_mv_100 = insert_supplier_movement(
        &pool,
        wallet,
        method,
        supplier,
        WalletMovementKind::SupplierAccountPayment,
        dec!(100.00),
        actor,
    )
    .await;

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let err = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: pay_mv_100,
            amount: dec!(50.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .err()
    .expect("amount mismatch must fail");
    assert!(matches!(
        err,
        RepoError::EntryDoesNotMatchMovement { movement, entry }
            if movement == dec!(100.00) && entry == dec!(50.00)
    ));
    tx.rollback().await.unwrap();

    let refund_mv_10 = insert_supplier_movement(
        &pool,
        wallet,
        method,
        supplier,
        WalletMovementKind::SupplierAccountRefund,
        dec!(10.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let err = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: refund_mv_10,
            amount: dec!(10.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .err()
    .expect("wrong movement kind must fail");
    assert!(matches!(
        err,
        RepoError::MovementNotFromSupplierAccount { ref kind } if kind == "supplier_account_refund"
    ));
    tx.rollback().await.unwrap();

    let other_mv_10 = insert_supplier_movement(
        &pool,
        wallet,
        method,
        other_supplier,
        WalletMovementKind::SupplierAccountPayment,
        dec!(10.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let err = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: other_mv_10,
            amount: dec!(10.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .err()
    .expect("movement of another supplier must fail");
    assert!(matches!(err, RepoError::MovementOfAnotherSupplier));
    tx.rollback().await.unwrap();

    // --- record_payment guards: duplicate allocation, per-purchase outstanding, over-allocation, AlreadyRecorded ---
    let p_second = setup_completed_purchase(&pool, supplier, "GuardCo", dec!(80.00), actor).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    ledger::record_charge(&mut tx, &lock_supplier, p_second, dec!(80.00), actor)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let err = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: pay_mv_100,
            amount: dec!(100.00),
            allocations: &[(p_partial, dec!(10.00)), (p_partial, dec!(10.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .err()
    .expect("duplicate allocation must fail");
    assert!(matches!(
        err,
        RepoError::DuplicateAllocation { purchase_id } if purchase_id == p_partial
    ));
    tx.rollback().await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let err = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: pay_mv_100,
            amount: dec!(100.00),
            allocations: &[(p_partial, dec!(60.01))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .err()
    .expect("exceeding purchase outstanding must fail");
    assert!(matches!(
        err,
        RepoError::OutstandingExceeded {
            requested,
            outstanding
        } if requested == dec!(60.01) && outstanding == dec!(60.00)
    ));
    tx.rollback().await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let err = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: pay_mv_100,
            amount: dec!(100.00),
            allocations: &[(p_partial, dec!(60.00)), (p_second, dec!(50.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .err()
    .expect("over-allocation must fail");
    assert!(matches!(
        err,
        RepoError::PaymentOverAllocated { allocated, paid }
            if allocated == dec!(110.00) && paid == dec!(100.00)
    ));
    tx.rollback().await.unwrap();

    // Commit pay_mv_100 (allocated to p_partial), then reuse the same wallet_movement_id -> AlreadyRecorded.
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let pay_entry_id = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: pay_mv_100,
            amount: dec!(100.00),
            allocations: &[(p_partial, dec!(60.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    tx.commit().await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let err = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: pay_mv_100,
            amount: dec!(100.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .err()
    .expect("reusing wallet_movement_id must fail");
    assert!(matches!(err, RepoError::AlreadyRecorded));
    tx.rollback().await.unwrap();

    // --- allocate guards: NotAPayment, AllocationExceedsPayment, AllocationExceedsCredit ---
    let mut tx = pool.begin().await.unwrap();
    let err = ledger::allocate(&mut tx, charge_entry_id, p_second, dec!(10.00))
        .await
        .unwrap_err();
    assert!(matches!(err, RepoError::NotAPayment));
    tx.rollback().await.unwrap();

    // pay_entry_id has all 100 allocated (60 explicit on p_partial + 40 FIFO on p_second)
    // -> allocating 40.01 exceeds the payment itself.
    let mut tx = pool.begin().await.unwrap();
    let err = ledger::allocate(&mut tx, pay_entry_id, p_second, dec!(40.01))
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        RepoError::AllocationExceedsPayment { paid, allocated }
            if paid == dec!(100.00) && allocated == dec!(100.00)
    ));
    tx.rollback().await.unwrap();

    // Trigger AllocationExceedsCredit: a fresh supplier prepays 100, receives a 60 credit refund
    // (leaving unapplied_credit = 40 while the payment entry still has 100 unallocated), then
    // tries to allocate 50 to an open purchase.
    let credit_supplier = setup_supplier(&pool, "CreditBoundCo", None).await;
    let prepay_mv = insert_supplier_movement(
        &pool,
        wallet,
        method,
        credit_supplier,
        WalletMovementKind::SupplierAccountPayment,
        dec!(100.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_credit_supplier = ledger::lock_supplier(&mut tx, credit_supplier)
        .await
        .expect("lock");
    let prepay_entry_id = ledger::record_payment(
        &mut tx,
        &lock_credit_supplier,
        NewSupplierPayment {
            wallet_movement_id: prepay_mv,
            amount: dec!(100.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    tx.commit().await.unwrap();

    let ref_mv = insert_supplier_movement(
        &pool,
        wallet,
        method,
        credit_supplier,
        WalletMovementKind::SupplierAccountRefund,
        dec!(60.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_credit_supplier = ledger::lock_supplier(&mut tx, credit_supplier)
        .await
        .expect("lock");
    ledger::record_credit_refund(
        &mut tx,
        &lock_credit_supplier,
        NewSupplierCreditRefund {
            wallet_movement_id: ref_mv,
            amount: dec!(60.00),
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let p_credit =
        setup_completed_purchase(&pool, credit_supplier, "CreditBoundCo", dec!(80.00), actor).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_credit_supplier = ledger::lock_supplier(&mut tx, credit_supplier)
        .await
        .expect("lock");
    ledger::record_charge(&mut tx, &lock_credit_supplier, p_credit, dec!(80.00), actor)
        .await
        .unwrap();
    let err = ledger::allocate(&mut tx, prepay_entry_id, p_credit, dec!(50.00))
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        RepoError::AllocationExceedsCredit {
            requested,
            available
        } if requested == dec!(50.00) && available == dec!(40.00)
    ));
    tx.rollback().await.unwrap();
}

#[sqlx::test]
async fn lock_supplier_maps_lock_timeout_to_supplier_busy_and_aborts_tx(pool: PgPool) {
    let supplier = setup_supplier(&pool, "BusyLedgerCo", None).await;

    // Another transaction holds the supplier advisory lock (seed 1).
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 1))")
        .bind(supplier.to_string())
        .execute(&mut *holder)
        .await
        .unwrap();

    let mut waiter = pool.begin().await.unwrap();
    let err = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        ledger::lock_supplier(&mut waiter, supplier),
    )
    .await
    .expect("lock_supplier did not time out within the bound")
    .unwrap_err();
    assert!(matches!(err, RepoError::SupplierBusy));

    // PostgreSQL marks the timed-out transaction as aborted (25P02: rollback-only).
    let follow_up = sqlx::query("SELECT 1").execute(&mut *waiter).await;
    assert!(matches!(
        follow_up,
        Err(sqlx::Error::Database(ref db)) if db.code().as_deref() == Some("25P02")
    ));

    waiter.rollback().await.unwrap();
    holder.rollback().await.unwrap();
}

#[sqlx::test]
async fn purchase_return_and_return_credit_preserve_invariants_and_apply_to_future_purchases(
    pool: PgPool,
) {
    let actor = setup_actor();
    let supplier = setup_supplier(&pool, "ReturnLedgerCo", None).await;
    let p1 = setup_completed_purchase(&pool, supplier, "ReturnLedgerCo", dec!(200.00), actor).await;
    let p2 = setup_completed_purchase(&pool, supplier, "ReturnLedgerCo", dec!(100.00), actor).await;
    let (wallet, method) = setup_method(&pool, "Bank").await;

    // Charge p1 (200) on account.
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    ledger::record_charge(&mut tx, &lock_supplier, p1, dec!(200.00), actor)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // Insert a purchase_return document for 120 (80 debt cancel + 40 return credit
    // in separate steps, proving both ledger entry kinds and append-only triggers).
    let ret1 = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, surplus_mode, reason, created_by)
         VALUES ($1, $2, 120.00, 'supplier_credit', 'Damaged batch', $3)",
    )
    .bind(ret1)
    .bind(p1)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();

    // Append-only trigger blocks UPDATE and DELETE on purchase_returns.
    assert!(
        sqlx::query("UPDATE purchase_returns SET reason = 'edited' WHERE id = $1")
            .bind(ret1)
            .execute(&pool)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM purchase_returns WHERE id = $1")
            .bind(ret1)
            .execute(&pool)
            .await
            .is_err()
    );

    // Cancel 80 of p1's 200 debt and grant 40 as supplier return credit.
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    ledger::record_purchase_return(
        &mut tx,
        &lock_supplier,
        p1,
        ret1,
        dec!(80.00),
        Some("ret1"),
        actor,
    )
    .await
    .unwrap();
    ledger::record_purchase_return_credit(
        &mut tx,
        &lock_supplier,
        ret1,
        dec!(40.00),
        Some("ret1 credit"),
        actor,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Position: p1 had 200 charged - 80 cancelled = 120 open; the 40 return credit
    // auto-allocates FIFO onto p1, leaving balance = 80, available_credit = 0,
    // outstanding(p1) = 80.
    let pos = ledger::account_position(&pool, supplier).await.unwrap();
    assert_eq!(pos.balance, dec!(80.00));
    assert_eq!(pos.available_credit, dec!(0.00));
    assert_eq!(pos.outstanding_total, dec!(80.00));
    assert!(pos.is_consistent());

    let open = ledger::outstanding_by_purchase(&pool, supplier)
        .await
        .unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].purchase_id, p1);
    assert_eq!(open[0].charged, dec!(200.00));
    assert_eq!(open[0].cancelled, dec!(80.00));
    assert_eq!(open[0].allocated, dec!(40.00));
    assert_eq!(open[0].outstanding, dec!(80.00));

    // Trying to allocate 80.01 to p1 fails both in Rust and at the DB ceiling.
    let pay_mv = insert_supplier_movement(
        &pool,
        wallet,
        method,
        supplier,
        WalletMovementKind::SupplierAccountPayment,
        dec!(150.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let err = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: pay_mv,
            amount: dec!(150.00),
            allocations: &[(p1, dec!(80.01))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .err()
    .expect("over-allocation past return cancellation must fail");
    assert!(matches!(
        err,
        RepoError::OutstandingExceeded { requested, outstanding }
            if requested == dec!(80.01) && outstanding == dec!(80.00)
    ));
    tx.rollback().await.unwrap();

    // Charge p2 (100) on account: return credit was already consumed on p1, so 0 left to apply.
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    ledger::record_charge(&mut tx, &lock_supplier, p2, dec!(100.00), actor)
        .await
        .unwrap();
    let balances = ledger::account_balances_in(&mut tx, supplier)
        .await
        .unwrap();
    let applied = ledger::apply_available_credit(
        &mut tx,
        &lock_supplier,
        p2,
        dec!(100.00),
        balances.available_credit,
    )
    .await
    .unwrap();
    assert_eq!(applied, dec!(0.00));
    tx.commit().await.unwrap();

    let pos = ledger::account_position(&pool, supplier).await.unwrap();
    assert_eq!(pos.balance, dec!(180.00));
    assert_eq!(pos.available_credit, dec!(0.00));
    assert_eq!(pos.outstanding_total, dec!(180.00));
    assert!(pos.is_consistent());

    // Raw DB deferred trigger refuses a purchase_return entry exceeding charged - allocated (100.00).
    let ret2 = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, surplus_mode, reason, created_by)
         VALUES ($1, $2, 110.00, 'supplier_credit', 'Over-cancel trigger test', $3)",
    )
    .bind(ret2)
    .bind(p2)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO supplier_account_entries
            (id, supplier_id, kind, amount, purchase_id, purchase_return_id, created_by)
         VALUES ($1, $2, 'purchase_return', -100.01, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(supplier)
    .bind(p2)
    .bind(ret2)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(tx.commit().await.is_err());
}

#[sqlx::test]
async fn credit_refund_attribution_blocks_manual_allocate_handles_return_credits_and_enforces_triggers(
    pool: PgPool,
) {
    let actor = setup_actor();
    let (wallet_a, method_a) = setup_method(&pool, "Cash A").await;
    let (wallet_b, method_b) = setup_method(&pool, "Bank B").await;
    let supplier = setup_supplier(&pool, "RefundAttrCo", None).await;

    // Case 1: Payment 1 ($100, Wallet A) refunded in full, then Payment 2 ($50, Wallet B).
    let mv_p1 = insert_supplier_movement(
        &pool,
        wallet_a,
        method_a,
        supplier,
        WalletMovementKind::SupplierAccountPayment,
        dec!(100.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let p1 = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: mv_p1,
            amount: dec!(100.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    tx.commit().await.unwrap();

    let mv_ref1 = insert_supplier_movement(
        &pool,
        wallet_a,
        method_a,
        supplier,
        WalletMovementKind::SupplierAccountRefund,
        dec!(100.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let (ref1, _) = ledger::record_credit_refund(
        &mut tx,
        &lock_supplier,
        NewSupplierCreditRefund {
            wallet_movement_id: mv_ref1,
            amount: dec!(100.00),
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("full refund"),
            created_by: actor,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let mv_p2 = insert_supplier_movement(
        &pool,
        wallet_b,
        method_b,
        supplier,
        WalletMovementKind::SupplierAccountPayment,
        dec!(50.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let p2 = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: mv_p2,
            amount: dec!(50.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    tx.commit().await.unwrap();

    let purchase1 =
        setup_completed_purchase(&pool, supplier, "RefundAttrCo", dec!(50.00), actor).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    ledger::record_charge(&mut tx, &lock_supplier, purchase1, dec!(50.00), actor)
        .await
        .unwrap();

    // Direct allocate on refunded Payment 1 fails with available = 0.
    let err = ledger::allocate(&mut tx, p1, purchase1, dec!(50.00))
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        RepoError::AllocationExceedsCredit {
            requested,
            available
        } if requested == dec!(50.00) && available == Decimal::ZERO
    ));

    // Direct SQL insert on refunded Payment 1 fails at COMMIT via trigger.
    sqlx::query(
        "INSERT INTO supplier_account_allocations (id, entry_id, purchase_id, amount) VALUES ($1, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(p1)
    .bind(purchase1)
    .bind(dec!(50.00))
    .execute(&mut *tx)
    .await
    .unwrap();
    let commit_err = tx.commit().await.unwrap_err();
    assert!(
        commit_err
            .to_string()
            .contains("allocations (50.00) plus refunds (100.00) exceed"),
        "expected payment ceiling trigger error, got: {commit_err}"
    );

    // Append-only trigger on supplier_account_credit_refund_allocations.
    let del_err = sqlx::query(
        "DELETE FROM supplier_account_credit_refund_allocations WHERE refund_entry_id = $1",
    )
    .bind(ref1)
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(
        del_err.to_string().contains("append-only"),
        "expected append-only error, got: {del_err}"
    );

    // Unattributed credit_refund raw SQL insert fails at COMMIT via completeness trigger.
    let mv_orphan = insert_supplier_movement(
        &pool,
        wallet_b,
        method_b,
        supplier,
        WalletMovementKind::SupplierAccountRefund,
        dec!(10.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO supplier_account_entries (id, supplier_id, kind, amount, wallet_movement_id, created_by)
         VALUES ($1, $2, 'credit_refund', $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(supplier)
    .bind(dec!(10.00))
    .bind(mv_orphan)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .unwrap();
    let orphan_err = tx.commit().await.unwrap_err();
    assert!(
        orphan_err.to_string().contains("must be fully attributed"),
        "expected completeness trigger error, got: {orphan_err}"
    );

    // apply_available_credit on purchase1 consumes Payment 2 ($50).
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    ledger::record_charge(&mut tx, &lock_supplier, purchase1, dec!(50.00), actor)
        .await
        .unwrap();
    let balances = ledger::account_balances_in(&mut tx, supplier)
        .await
        .unwrap();
    let applied = ledger::apply_available_credit(
        &mut tx,
        &lock_supplier,
        purchase1,
        dec!(50.00),
        balances.available_credit,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(applied, dec!(50.00));

    let allocs1: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT entry_id, amount FROM supplier_account_allocations WHERE purchase_id = $1",
    )
    .bind(purchase1)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(allocs1, vec![(p2, dec!(50.00))]);

    // Case 2: Both a purchase_return_credit ($60, no wallet) and a payment ($50, Wallet B) exist.
    // Refunding $50 into Wallet B consumes the Wallet B payment first (same wallet), then
    // refunding $20 into Wallet A consumes $20 of the purchase_return_credit, leaving $40.
    let ret = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, surplus_mode, reason, created_by)
         VALUES ($1, $2, 60.00, 'supplier_credit', 'Supplier credit probe', $3)",
    )
    .bind(ret)
    .bind(purchase1)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();
    let mv_p3 = insert_supplier_movement(
        &pool,
        wallet_b,
        method_b,
        supplier,
        WalletMovementKind::SupplierAccountPayment,
        dec!(50.00),
        actor,
    )
    .await;

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let rc_id = ledger::record_purchase_return_credit(
        &mut tx,
        &lock_supplier,
        ret,
        dec!(60.00),
        Some("return credit"),
        actor,
    )
    .await
    .unwrap();
    let p3 = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: mv_p3,
            amount: dec!(50.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    tx.commit().await.unwrap();

    let mv_ref_b = insert_supplier_movement(
        &pool,
        wallet_b,
        method_b,
        supplier,
        WalletMovementKind::SupplierAccountRefund,
        dec!(50.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let (ref_b, _) = ledger::record_credit_refund(
        &mut tx,
        &lock_supplier,
        NewSupplierCreditRefund {
            wallet_movement_id: mv_ref_b,
            amount: dec!(50.00),
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("refund bank"),
            created_by: actor,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let consumed_b: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT source_entry_id, amount FROM supplier_account_credit_refund_allocations WHERE refund_entry_id = $1",
    )
    .bind(ref_b)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(consumed_b, vec![(p3, dec!(50.00))]);

    let mv_ref_a = insert_supplier_movement(
        &pool,
        wallet_a,
        method_a,
        supplier,
        WalletMovementKind::SupplierAccountRefund,
        dec!(20.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    ledger::record_credit_refund(
        &mut tx,
        &lock_supplier,
        NewSupplierCreditRefund {
            wallet_movement_id: mv_ref_a,
            amount: dec!(20.00),
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("partial refund of return credit"),
            created_by: actor,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let purchase2 =
        setup_completed_purchase(&pool, supplier, "RefundAttrCo", dec!(60.00), actor).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    ledger::record_charge(&mut tx, &lock_supplier, purchase2, dec!(60.00), actor)
        .await
        .unwrap();
    let balances = ledger::account_balances_in(&mut tx, supplier)
        .await
        .unwrap();
    let applied2 = ledger::apply_available_credit(
        &mut tx,
        &lock_supplier,
        purchase2,
        dec!(60.00),
        balances.available_credit,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(applied2, dec!(40.00));

    let allocs2: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT entry_id, amount FROM supplier_account_allocations WHERE purchase_id = $1",
    )
    .bind(purchase2)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(allocs2, vec![(rc_id, dec!(40.00))]);
}

#[sqlx::test]
async fn credit_refund_attribution_spans_two_wallets_one_row_each_in_plan_order(pool: PgPool) {
    let actor = setup_actor();
    let (wallet_a, method_a) = setup_method(&pool, "Cash Span A").await;
    let (wallet_b, method_b) = setup_method(&pool, "Bank Span B").await;
    let supplier = setup_supplier(&pool, "RefundSpanCo", None).await;

    // Payment 1 ($100, Wallet A) and Payment 2 ($30, Wallet B): the refund
    // below must consume both, crossing the wallet-preference boundary.
    let mv_p1 = insert_supplier_movement(
        &pool,
        wallet_a,
        method_a,
        supplier,
        WalletMovementKind::SupplierAccountPayment,
        dec!(100.00),
        actor,
    )
    .await;
    let mv_p2 = insert_supplier_movement(
        &pool,
        wallet_b,
        method_b,
        supplier,
        WalletMovementKind::SupplierAccountPayment,
        dec!(30.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let p1 = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: mv_p1,
            amount: dec!(100.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    let p2 = ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: mv_p2,
            amount: dec!(30.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    tx.commit().await.unwrap();

    // Refunding $120 into Wallet A prefers the same wallet's Payment 1 in
    // full ($100), then the remainder ($20) from Payment 2.
    let mv_ref = insert_supplier_movement(
        &pool,
        wallet_a,
        method_a,
        supplier,
        WalletMovementKind::SupplierAccountRefund,
        dec!(120.00),
        actor,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let (refund_entry, _) = ledger::record_credit_refund(
        &mut tx,
        &lock_supplier,
        NewSupplierCreditRefund {
            wallet_movement_id: mv_ref,
            amount: dec!(120.00),
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("cross-wallet span"),
            created_by: actor,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // What this observes: one allocation row per consumed payment, the
    // planner's amounts, ids ascending in plan order, and the 0033
    // completeness trigger satisfied at commit (the sum equals the refund).
    // What it cannot observe: whether one statement or several wrote the
    // rows — a per-row loop produces the same table state.
    let rows: Vec<(Uuid, Uuid, Decimal)> = sqlx::query_as(
        "SELECT id, source_entry_id, amount FROM supplier_account_credit_refund_allocations WHERE refund_entry_id = $1 ORDER BY id",
    )
    .bind(refund_entry)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2, "one allocation row per payment consumed");
    assert_eq!((rows[0].1, rows[0].2), (p1, dec!(100.00)));
    assert_eq!((rows[1].1, rows[1].2), (p2, dec!(20.00)));
    assert!(rows[0].0 < rows[1].0, "allocation ids ascend in plan order");
    assert_eq!(rows.iter().map(|row| row.2).sum::<Decimal>(), dec!(120.00));
}

#[sqlx::test]
async fn applying_credit_consumes_more_than_100_payments_oldest_first(pool: PgPool) {
    let actor = setup_actor();
    let supplier = setup_supplier(&pool, "BatchCreditCo", None).await;
    let (wallet, method) = setup_method(&pool, "Bank").await;
    let purchase =
        setup_completed_purchase(&pool, supplier, "BatchCreditCo", dec!(120.50), actor).await;

    for _ in 0..125 {
        let mv = insert_supplier_movement(
            &pool,
            wallet,
            method,
            supplier,
            WalletMovementKind::SupplierAccountPayment,
            dec!(1.00),
            actor,
        )
        .await;
        let mut tx = pool.begin().await.unwrap();
        let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
            .await
            .expect("lock");
        ledger::record_payment(
            &mut tx,
            &lock_supplier,
            NewSupplierPayment {
                wallet_movement_id: mv,
                amount: dec!(1.00),
                allocations: &[],
                idempotency_key: None,
                idempotency_hash: None,
                note: None,
                created_by: actor,
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    ledger::record_charge(&mut tx, &lock_supplier, purchase, dec!(120.50), actor)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let ordered_payments: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM supplier_account_entries
         WHERE supplier_id = $1 AND kind IN ('payment', 'purchase_return_credit')
         ORDER BY created_at, id",
    )
    .bind(supplier)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(ordered_payments.len(), 125);

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier).await.unwrap();
    let balances = ledger::account_balances_in(&mut tx, supplier)
        .await
        .unwrap();
    let applied = ledger::apply_available_credit(
        &mut tx,
        &lock_supplier,
        purchase,
        dec!(120.50),
        balances.available_credit,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    assert_eq!(applied, dec!(120.50));

    let allocs: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT a.entry_id, a.amount
         FROM supplier_account_allocations a
         JOIN supplier_account_entries e ON e.id = a.entry_id
         WHERE a.purchase_id = $1
         ORDER BY e.created_at, e.id",
    )
    .bind(purchase)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(allocs.len(), 121);
    let expected: Vec<(Uuid, Decimal)> = ordered_payments[..120]
        .iter()
        .map(|&id| (id, dec!(1.00)))
        .chain(std::iter::once((ordered_payments[120], dec!(0.50))))
        .collect();
    assert_eq!(allocs, expected);

    let position = ledger::account_position(&pool, supplier).await.unwrap();
    assert_eq!(position.available_credit, dec!(4.50));
    assert_eq!(position.outstanding_total, Decimal::ZERO);
    assert_eq!(position.balance, dec!(-4.50));
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn a_purchase_return_must_belong_to_the_purchase_it_cancels(pool: PgPool) {
    let actor = setup_actor();
    let supplier = setup_supplier(&pool, "MismatchSupplier", None).await;
    let first =
        setup_completed_purchase(&pool, supplier, "MismatchSupplier", dec!(100.00), actor).await;
    let other =
        setup_completed_purchase(&pool, supplier, "MismatchSupplier", dec!(100.00), actor).await;

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    ledger::record_charge(&mut tx, &lock_supplier, first, dec!(100.00), actor)
        .await
        .unwrap();
    ledger::record_charge(&mut tx, &lock_supplier, other, dec!(100.00), actor)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let ret = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, surplus_mode, reason, created_by)
         VALUES ($1, $2, 30.00, 'supplier_credit', 'Defective batch', $3)",
    )
    .bind(ret)
    .bind(first)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    let result = ledger::record_purchase_return(
        &mut tx,
        &lock_supplier,
        other,
        ret,
        dec!(30.00),
        None,
        actor,
    )
    .await;
    assert!(matches!(result, Err(RepoError::PurchaseReturnMismatch)));
    tx.rollback().await.unwrap();

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM supplier_account_entries
         WHERE supplier_id = $1 AND kind = 'purchase_return'",
    )
    .bind(supplier)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test]
async fn a_purchase_return_cannot_cancel_or_credit_more_than_it_carries(pool: PgPool) {
    let actor = setup_actor();
    let supplier = setup_supplier(&pool, "CapSupplier", None).await;
    let other_supplier = setup_supplier(&pool, "OtherCapSupplier", None).await;
    let purchase =
        setup_completed_purchase(&pool, supplier, "CapSupplier", dec!(100.00), actor).await;

    let ret = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, surplus_mode, reason, created_by)
         VALUES ($1, $2, 20.00, 'supplier_credit', 'Partial return', $3)",
    )
    .bind(ret)
    .bind(purchase)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier)
        .await
        .expect("lock");
    ledger::record_charge(&mut tx, &lock_supplier, purchase, dec!(100.00), actor)
        .await
        .unwrap();

    // Missing purchase_return -> PurchaseReturnNotFound.
    let missing = ledger::record_purchase_return(
        &mut tx,
        &lock_supplier,
        purchase,
        Uuid::now_v7(),
        dec!(10.00),
        None,
        actor,
    )
    .await;
    assert!(matches!(missing, Err(RepoError::PurchaseReturnNotFound)));

    // Cancelling 30 against a 20 return -> PurchaseReturnExceeded.
    let exceeded = ledger::record_purchase_return(
        &mut tx,
        &lock_supplier,
        purchase,
        ret,
        dec!(30.00),
        None,
        actor,
    )
    .await;
    assert!(matches!(
        exceeded,
        Err(RepoError::PurchaseReturnExceeded { requested, available })
            if requested == dec!(30.00) && available == dec!(20.00)
    ));

    // Crediting 25 against a 20 return -> PurchaseReturnExceeded.
    let credit_exceeded = ledger::record_purchase_return_credit(
        &mut tx,
        &lock_supplier,
        ret,
        dec!(25.00),
        None,
        actor,
    )
    .await;
    assert!(matches!(
        credit_exceeded,
        Err(RepoError::PurchaseReturnExceeded { requested, available })
            if requested == dec!(25.00) && available == dec!(20.00)
    ));

    // Crediting another supplier for this return -> PurchaseOfAnotherSupplier.
    let lock_other_supplier = ledger::lock_supplier(&mut tx, other_supplier)
        .await
        .expect("lock");
    let wrong_supplier = ledger::record_purchase_return_credit(
        &mut tx,
        &lock_other_supplier,
        ret,
        dec!(10.00),
        None,
        actor,
    )
    .await;
    assert!(matches!(
        wrong_supplier,
        Err(RepoError::PurchaseOfAnotherSupplier)
    ));

    // Missing return on credit -> PurchaseReturnNotFound.
    let missing_credit = ledger::record_purchase_return_credit(
        &mut tx,
        &lock_supplier,
        Uuid::now_v7(),
        dec!(10.00),
        None,
        actor,
    )
    .await;
    assert!(matches!(
        missing_credit,
        Err(RepoError::PurchaseReturnNotFound)
    ));

    tx.rollback().await.unwrap();
}

/// `lock_supplier`'s bounded wait exists only for the advisory lock: once
/// the lock is held, the parameter goes back on the default the session
/// STARTED with instead of being forced to `0`. Postgres resets to the
/// database/role configuration, never to a `SET` the session made later, so
/// the test raises the startup default for its own throwaway database and
/// opens a fresh connection to inherit it; a forced
/// `SET LOCAL lock_timeout = 0` would still report `0` here.
#[sqlx::test]
async fn lock_supplier_restores_the_sessions_lock_timeout_default(pool: PgPool) {
    let supplier = setup_supplier(&pool, "TimeoutDefaultCo", None).await;

    let db: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"ALTER DATABASE "{db}" SET lock_timeout = '250ms'"#
    )))
    .execute(&pool)
    .await
    .unwrap();

    // The test database is dropped when the test ends, so the setting never
    // leaks. A connection opened after the ALTER is the one whose startup
    // default differs from `0`.
    let mut conn = sqlx::postgres::PgConnection::connect_with(&*pool.connect_options())
        .await
        .unwrap();
    let startup: String = sqlx::query_scalar("SHOW lock_timeout")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(startup, "250ms");

    let mut tx = conn.begin().await.unwrap();
    let _lock = ledger::lock_supplier(&mut tx, supplier).await.unwrap();

    let after: String = sqlx::query_scalar("SHOW lock_timeout")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(after, "250ms");

    tx.rollback().await.unwrap();
}

/// `allocate` is the one balance-changing writer that still acquires the
/// advisory lock itself: while another transaction holds the account, it
/// must answer the busy variant instead of writing unguarded.
#[sqlx::test]
async fn allocate_acquires_the_advisory_lock_and_answers_busy_when_the_account_is_held(
    pool: PgPool,
) {
    let actor = setup_actor();
    let supplier = setup_supplier(&pool, "HeldAccountCo", None).await;
    let purchase =
        setup_completed_purchase(&pool, supplier, "HeldAccountCo", dec!(100.00), actor).await;
    let (wallet, method) = setup_method(&pool, "Bank").await;
    let pay_mv = insert_supplier_movement(
        &pool,
        wallet,
        method,
        supplier,
        WalletMovementKind::SupplierAccountPayment,
        dec!(50.00),
        actor,
    )
    .await;

    // A payment to spend, seeded the way every real payment is: through the
    // proof-taking writer, in its own committed transaction.
    let mut seed_tx = pool.begin().await.unwrap();
    let lock = ledger::lock_supplier(&mut seed_tx, supplier).await.unwrap();
    let payment = ledger::record_payment(
        &mut seed_tx,
        &lock,
        NewSupplierPayment {
            wallet_movement_id: pay_mv,
            amount: dec!(50.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    seed_tx.commit().await.unwrap();

    // Another transaction holds the supplier advisory lock (seed 1).
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 1))")
        .bind(supplier.to_string())
        .execute(&mut *holder)
        .await
        .unwrap();

    let mut waiter = pool.begin().await.unwrap();
    let err = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        ledger::allocate(&mut waiter, payment, purchase, dec!(10.00)),
    )
    .await
    .expect("allocate did not time out within the bound")
    .unwrap_err();
    assert!(matches!(err, RepoError::SupplierBusy));

    // PostgreSQL marks the timed-out transaction as aborted (25P02:
    // rollback-only), and the ledger shows the allocation never happened.
    let follow_up = sqlx::query("SELECT 1").execute(&mut *waiter).await;
    assert!(matches!(
        follow_up,
        Err(sqlx::Error::Database(ref db)) if db.code().as_deref() == Some("25P02")
    ));
    waiter.rollback().await.unwrap();
    holder.rollback().await.unwrap();

    let allocations: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM supplier_account_allocations WHERE entry_id = $1")
            .bind(payment)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(allocations, 0);
}

/// One acquisition holds the account for the whole transaction: the same
/// advisory lock (seed 1) taken before the first writer is still held at
/// the last one, a concurrent transaction cannot take it in between
/// (`pg_try_advisory_xact_lock` answers immediately, so the probe is
/// deterministic), and the several writers below compose correctly under
/// it. It does NOT pin the absence of a reentrant re-lock inside a writer:
/// advisory locks are reentrant within one transaction, so a redundant
/// re-lock would pass this test — that property is enforced by the
/// proof-taking signatures, which leave no writer callable without a
/// lock in scope.
#[sqlx::test]
async fn one_advisory_lock_acquisition_holds_the_account_for_the_whole_transaction(pool: PgPool) {
    let actor = setup_actor();
    let supplier = setup_supplier(&pool, "OneLockCo", Some(dec!(500.00))).await;
    let p1 = setup_completed_purchase(&pool, supplier, "OneLockCo", dec!(100.00), actor).await;
    let p2 = setup_completed_purchase(&pool, supplier, "OneLockCo", dec!(60.00), actor).await;
    let p3 = setup_completed_purchase(&pool, supplier, "OneLockCo", dec!(50.00), actor).await;
    let (wallet, method) = setup_method(&pool, "Bank").await;
    let pay_mv = insert_supplier_movement(
        &pool,
        wallet,
        method,
        supplier,
        WalletMovementKind::SupplierAccountPayment,
        dec!(250.00),
        actor,
    )
    .await;

    let mut tx = pool.begin().await.unwrap();
    let lock = ledger::lock_supplier(&mut tx, supplier).await.unwrap();

    // Mid-flight probe: the one acquisition already excludes every other
    // writer on the account, before any writer below has run.
    let mut probe = pool.begin().await.unwrap();
    let held: bool =
        sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 1))")
            .bind(supplier.to_string())
            .fetch_one(&mut *probe)
            .await
            .unwrap();
    assert!(
        !held,
        "the single acquisition must already hold the account"
    );
    probe.rollback().await.unwrap();

    // Every balance-changing step a purchase-shaped transaction takes, all
    // under the same proof: authorize, charge, pay, charge once more, and
    // the automatic credit application.
    ledger::authorize_credit(&mut tx, &lock, dec!(210.00))
        .await
        .unwrap();
    ledger::record_charge(&mut tx, &lock, p1, dec!(100.00), actor)
        .await
        .unwrap();
    ledger::record_charge(&mut tx, &lock, p2, dec!(60.00), actor)
        .await
        .unwrap();
    ledger::record_payment(
        &mut tx,
        &lock,
        NewSupplierPayment {
            wallet_movement_id: pay_mv,
            amount: dec!(250.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap();
    ledger::record_charge(&mut tx, &lock, p3, dec!(50.00), actor)
        .await
        .unwrap();
    let balances = ledger::account_balances_in(&mut tx, supplier)
        .await
        .unwrap();
    let applied =
        ledger::apply_available_credit(&mut tx, &lock, p3, dec!(90.00), balances.available_credit)
            .await
            .unwrap();
    tx.commit().await.unwrap();

    // The payment paid the first two purchases in full and left 40 usable;
    // the third charge took all of it, so nothing was applied beyond it.
    assert_eq!(applied, dec!(50.00));

    let pos = ledger::account_position(&pool, supplier).await.unwrap();
    assert_eq!(pos.balance, dec!(-40.00));
    assert_eq!(pos.available_credit, dec!(40.00));
    assert_eq!(pos.outstanding_total, Decimal::ZERO);
    assert!(pos.is_consistent());
}

// --- The lightweight balances read --------------------------------------

/// The two-CTE read every write guard uses must agree with the full five-CTE
/// position on exactly the two fields it answers. The ledger below carries
/// every balance-moving kind — charges, a payment with allocations, a credit
/// refund, a purchase return, a purchase return whose paid surplus is kept as
/// supplier credit, and a purchase the remaining credit was applied to — plus
/// a fully settled purchase the debt list's `> 0` filter drops.
/// (A purchase over-allocated into a negative outstanding cannot exist: the
/// deferred `supplier_account_allocations_fit_the_purchase` ceiling refuses
/// it at commit.)
#[sqlx::test]
async fn the_light_balances_read_agrees_with_the_full_position_query(pool: PgPool) {
    let actor = setup_actor();
    let supplier = setup_supplier(&pool, "Luz S.A.", None).await;
    let name = "Luz S.A.";
    let p1 = setup_completed_purchase(&pool, supplier, name, dec!(100.00), actor).await;
    let p2 = setup_completed_purchase(&pool, supplier, name, dec!(100.00), actor).await;
    let (wallet, method) = setup_method(&pool, "Bank").await;
    let paid = insert_supplier_movement(
        &pool,
        wallet,
        method,
        supplier,
        WalletMovementKind::SupplierAccountPayment,
        dec!(150.00),
        actor,
    )
    .await;
    let refunded_mv = insert_supplier_movement(
        &pool,
        wallet,
        method,
        supplier,
        WalletMovementKind::SupplierAccountRefund,
        dec!(20.00),
        actor,
    )
    .await;

    // A purchase-return document for the cancellation below, seeded before
    // the transaction so the entry writer can read it inside its snapshot.
    let ret = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, surplus_mode, reason, created_by)
         VALUES ($1, $2, 30.00, 'supplier_credit', 'Damaged batch', $3)",
    )
    .bind(ret)
    .bind(p2)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();
    // A second return large enough that its surplus outlives the purchase's
    // debt: it cancels the remaining 40.00 and keeps 20.00 as advance credit.
    let ret_surplus = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, surplus_mode, reason, created_by)
         VALUES ($1, $2, 60.00, 'supplier_credit', 'Damaged batch', $3)",
    )
    .bind(ret_surplus)
    .bind(p2)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier).await.unwrap();
    ledger::record_charge(&mut tx, &lock_supplier, p1, dec!(100.00), actor)
        .await
        .unwrap();
    ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: paid,
            amount: dec!(150.00),
            allocations: &[(p1, dec!(100.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap();
    ledger::record_credit_refund(
        &mut tx,
        &lock_supplier,
        NewSupplierCreditRefund {
            wallet_movement_id: refunded_mv,
            amount: dec!(20.00),
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("supplier returned the advance"),
            created_by: actor,
        },
    )
    .await
    .unwrap();

    // The second charge mirrors a checkout: one balances read gates it, and
    // that same reading caps the automatic credit application.
    let balances = ledger::account_balances_in(&mut tx, supplier)
        .await
        .unwrap();
    ledger::record_charge(&mut tx, &lock_supplier, p2, dec!(100.00), actor)
        .await
        .unwrap();
    let applied = ledger::apply_available_credit(
        &mut tx,
        &lock_supplier,
        p2,
        dec!(100.00),
        balances.available_credit,
    )
    .await
    .unwrap();
    assert_eq!(applied, balances.available_credit);

    ledger::record_purchase_return(
        &mut tx,
        &lock_supplier,
        p2,
        ret,
        dec!(30.00),
        Some("ret"),
        actor,
    )
    .await
    .unwrap();

    // A purchase return whose surplus becomes supplier credit, written the
    // way the purchase-return slice writes it: the return cancels the rest
    // of the purchase's debt, then the paid surplus is kept as advance
    // credit — the `purchase_return_credit` kind the light query counts
    // specially.
    ledger::record_purchase_return(
        &mut tx,
        &lock_supplier,
        p2,
        ret_surplus,
        dec!(40.00),
        Some("ret"),
        actor,
    )
    .await
    .unwrap();
    ledger::record_purchase_return_credit(
        &mut tx,
        &lock_supplier,
        ret_surplus,
        dec!(20.00),
        Some("surplus kept as credit"),
        actor,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // The ledger really carries every kind the two sums count.
    let kinds: Vec<(String, i64)> = sqlx::query_as(
        "SELECT kind::text, COUNT(*) FROM supplier_account_entries WHERE supplier_id = $1 GROUP BY kind ORDER BY kind",
    )
    .bind(supplier)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        kinds,
        vec![
            ("credit_refund".into(), 1),
            ("payment".into(), 1),
            ("purchase_charge".into(), 2),
            ("purchase_return".into(), 2),
            ("purchase_return_credit".into(), 1),
        ]
    );

    // The agreement: the lightweight read and the full query, one snapshot.
    let mut tx = pool.begin().await.unwrap();
    let light = ledger::account_balances_in(&mut tx, supplier)
        .await
        .unwrap();
    let full = ledger::account_position_in(&mut tx, supplier)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    assert_eq!(light.balance, full.balance);
    assert_eq!(light.available_credit, full.available_credit);
    assert!(full.is_consistent());

    // The statement service answers its position from the same single query
    // the full read runs — not from the open purchases it lists — so the two
    // surfaces cannot disagree; pin it end to end, the supplier mirror of
    // the customer oracle.
    let statement = service::account_statement(
        &pool,
        supplier,
        organox::supplier_accounts::model::StatementOrder::OldestFirst,
        100,
        0,
    )
    .await
    .unwrap();
    assert_eq!(statement.position.outstanding_total, full.outstanding_total);
    assert_eq!(statement.position.balance, full.balance);
    assert_eq!(statement.position.available_credit, full.available_credit);
}

/// What a refund answers must be what the ledger says on the next, separate
/// read — and joined with the outstanding it cannot have changed, it must
/// satisfy the ledger's invariant.
#[sqlx::test]
async fn a_credit_refund_answers_with_a_state_the_next_read_confirms(pool: PgPool) {
    let actor = setup_actor();
    let supplier = setup_supplier(&pool, "Rosa S.A.", None).await;
    let p1 = setup_completed_purchase(&pool, supplier, "Rosa S.A.", dec!(100.00), actor).await;
    let (wallet, method) = setup_method(&pool, "Bank").await;
    let paid = insert_supplier_movement(
        &pool,
        wallet,
        method,
        supplier,
        WalletMovementKind::SupplierAccountPayment,
        dec!(150.00),
        actor,
    )
    .await;

    let mut tx = pool.begin().await.unwrap();
    let lock_supplier = ledger::lock_supplier(&mut tx, supplier).await.unwrap();
    ledger::record_charge(&mut tx, &lock_supplier, p1, dec!(100.00), actor)
        .await
        .unwrap();
    ledger::record_payment(
        &mut tx,
        &lock_supplier,
        NewSupplierPayment {
            wallet_movement_id: paid,
            amount: dec!(150.00),
            allocations: &[(p1, dec!(100.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let before = ledger::account_position(&pool, supplier).await.unwrap();

    let refunded = service::refund_credit(
        &pool,
        supplier,
        service::RefundCreditInput {
            payment_method_id: method,
            amount: dec!(20.00),
            note: "credit back",
            idempotency_key: None,
            actor,
        },
    )
    .await
    .unwrap();

    // A fresh read in its own transaction confirms the returned state.
    let after = ledger::account_position(&pool, supplier).await.unwrap();
    assert_eq!(refunded.balance, after.balance);
    assert_eq!(refunded.available_credit, after.available_credit);

    // The refund moved no document's debt: outstanding is what it was.
    assert_eq!(after.outstanding_total, before.outstanding_total);

    // What the response carries, joined with the outstanding it cannot have
    // changed, satisfies the ledger's invariant.
    let answered = organox::supplier_accounts::model::SupplierAccountPosition {
        balance: refunded.balance,
        available_credit: refunded.available_credit,
        outstanding_total: after.outstanding_total,
    };
    assert!(answered.is_consistent());
}
