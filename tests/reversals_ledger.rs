//! Database trigger, ledger reversal engine, allocation unwinding,
//! return-ceiling, and stock-movement tests for Slice 6 (T1 / S1, S2).

use crate::common::seed_actor;

use organox::catalog::model::{MovementReason, ProductKind};
use organox::catalog::repository as catalog_repo;
use organox::catalog::service::{self as catalog_service, CreateProductInput, RecordMovementInput};
use organox::error::AppError;
use organox::ledger::{
    self, JournalEntrySource, JournalEntryType, JournalLineKind, LedgerAccountKind, NewAllocation,
    NewJournalEntry, NewJournalLine, NewReversal, PURCHASES_COST_ACCOUNT_ID, ReturnDocumentKind,
    ReversalError, SALES_REVENUE_ACCOUNT_ID,
};
use organox::payments::service::{self as payments_service, CreateMethodInput, CreateWalletInput};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use uuid::Uuid;

fn db_error_code(err: &sqlx::Error) -> Option<String> {
    match err {
        sqlx::Error::Database(db) => db.code().map(|c| c.into_owned()),
        _ => None,
    }
}

fn db_error_constraint(err: &sqlx::Error) -> Option<String> {
    match err {
        sqlx::Error::Database(db) => db.constraint().map(ToOwned::to_owned),
        _ => None,
    }
}

async fn seed_wallet_and_method(
    pool: &PgPool,
    wallet_name: &str,
    method_name: &str,
) -> (Uuid, Uuid, Uuid) {
    let wallet_id = payments_service::create_wallet(
        pool,
        CreateWalletInput {
            name: wallet_name.to_string(),
        },
    )
    .await
    .expect("create wallet");
    let wallet_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(pool)
            .await
            .expect("wallet ledger_account_id");
    let method_id = payments_service::create_method(
        pool,
        CreateMethodInput {
            name: method_name.to_string(),
            wallet_id,
        },
    )
    .await
    .expect("create method");
    (wallet_id, wallet_account_id, method_id)
}

async fn seed_customer(pool: &PgPool, name: &str) -> (Uuid, Uuid) {
    let mut tx = pool.begin().await.expect("begin");
    let account_id = ledger::create_account(&mut tx, LedgerAccountKind::CustomerAr)
        .await
        .expect("create customer_ar");
    let customer_id = Uuid::now_v7();
    sqlx::query("INSERT INTO customers (id, ledger_account_id, name) VALUES ($1, $2, $3)")
        .bind(customer_id)
        .bind(account_id)
        .bind(name)
        .execute(&mut *tx)
        .await
        .expect("insert customer");
    tx.commit().await.expect("commit");
    (customer_id, account_id)
}

async fn seed_supplier(pool: &PgPool, name: &str) -> (Uuid, Uuid) {
    let mut tx = pool.begin().await.expect("begin");
    let account_id = ledger::create_account(&mut tx, LedgerAccountKind::SupplierAp)
        .await
        .expect("create supplier_ap");
    let supplier_id = Uuid::now_v7();
    sqlx::query("INSERT INTO suppliers (id, ledger_account_id, name) VALUES ($1, $2, $3)")
        .bind(supplier_id)
        .bind(account_id)
        .bind(name)
        .execute(&mut *tx)
        .await
        .expect("insert supplier");
    tx.commit().await.expect("commit");
    (supplier_id, account_id)
}

async fn seed_product(pool: &PgPool, name: &str) -> Uuid {
    catalog_service::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: None,
            barcode: None,
            name: name.to_string(),
            description: None,
            cost: Some(dec!(25.00)),
            price: Some(dec!(50.00)),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect("create product")
}

async fn seed_completed_sale(
    pool: &PgPool,
    actor: Uuid,
    customer_id: Option<Uuid>,
    product_id: Uuid,
    qty: Decimal,
    unit_price: Decimal,
) -> (Uuid, Uuid) {
    let sale_id = Uuid::now_v7();
    let sale_item_id = Uuid::now_v7();
    let total = qty * unit_price;
    let doc_number: i64 = sqlx::query_scalar("SELECT nextval('public.sales_doc_number_seq')")
        .fetch_one(pool)
        .await
        .expect("sale doc_number");
    let customer_name = customer_id.map(|_| "Customer");

    let mut tx = pool.begin().await.expect("begin");
    sqlx::query(
        "INSERT INTO sales (id, status, customer_id, customer_name, created_by)
         VALUES ($1, 'draft', $2, $3, $4)",
    )
    .bind(sale_id)
    .bind(customer_id)
    .bind(customer_name)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert draft sale");

    sqlx::query(
        "INSERT INTO sale_items
            (id, sale_id, product_id, product_name, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, 'Item', 'unit', $4, $5)",
    )
    .bind(sale_item_id)
    .bind(sale_id)
    .bind(product_id)
    .bind(qty)
    .bind(unit_price)
    .execute(&mut *tx)
    .await
    .expect("insert sale item");

    sqlx::query(
        "UPDATE sales
         SET status = 'completed', doc_number = $2, total = $3,
             completed_by = $4, completed_at = now()
         WHERE id = $1",
    )
    .bind(sale_id)
    .bind(doc_number)
    .bind(total)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("complete sale");

    tx.commit().await.expect("commit");
    (sale_id, sale_item_id)
}

async fn seed_completed_purchase(
    pool: &PgPool,
    actor: Uuid,
    supplier_id: Uuid,
    product_id: Uuid,
    qty: Decimal,
    unit_cost: Decimal,
) -> (Uuid, Uuid) {
    let purchase_id = Uuid::now_v7();
    let purchase_item_id = Uuid::now_v7();
    let total = qty * unit_cost;
    let doc_number: i64 = sqlx::query_scalar("SELECT nextval('public.purchases_doc_number_seq')")
        .fetch_one(pool)
        .await
        .expect("purchase doc_number");

    let mut tx = pool.begin().await.expect("begin");
    sqlx::query(
        "INSERT INTO purchases (id, status, supplier_id, supplier_name, created_by)
         VALUES ($1, 'draft', $2, 'Supplier', $3)",
    )
    .bind(purchase_id)
    .bind(supplier_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert draft purchase");

    sqlx::query(
        "INSERT INTO purchase_items
            (id, purchase_id, product_id, product_name, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, 'Item', 'unit', $4, $5)",
    )
    .bind(purchase_item_id)
    .bind(purchase_id)
    .bind(product_id)
    .bind(qty)
    .bind(unit_cost)
    .execute(&mut *tx)
    .await
    .expect("insert purchase item");

    sqlx::query(
        "UPDATE purchases
         SET status = 'completed', doc_number = $2, total = $3,
             completed_by = $4, completed_at = now()
         WHERE id = $1",
    )
    .bind(purchase_id)
    .bind(doc_number)
    .bind(total)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("complete purchase");

    tx.commit().await.expect("commit");
    (purchase_id, purchase_item_id)
}

#[sqlx::test]
async fn post_reversal_mirrors_multi_tender_entry_nets_balances_and_enforces_idempotency(
    pool: PgPool,
) {
    let actor = seed_actor(&pool, "rev_mirror").await;
    let (cash_wallet, cash_acct, cash_method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let (bank_wallet, bank_acct, bank_method) =
        seed_wallet_and_method(&pool, "Bank", "Wire Transfer").await;
    let (_customer_id, ar_acct) = seed_customer(&pool, "Alice").await;

    // Post a multi-tender customer receipt (4 lines: 2 cash legs + 2 AR payment legs).
    let orig_entry_id = Uuid::now_v7();
    let cash_leg = NewJournalLine::debit(cash_acct, JournalLineKind::CashLeg, dec!(60.00))
        .with_payment_method(Some(cash_method));
    let ar_cash = NewJournalLine::credit(ar_acct, JournalLineKind::Payment, dec!(60.00))
        .with_counterpart(cash_leg.id);
    let bank_leg = NewJournalLine::debit(bank_acct, JournalLineKind::CashLeg, dec!(40.00))
        .with_payment_method(Some(bank_method));
    let ar_bank = NewJournalLine::credit(ar_acct, JournalLineKind::Payment, dec!(40.00))
        .with_counterpart(bank_leg.id);

    let orig_line_ids = [cash_leg.id, ar_cash.id, bank_leg.id, ar_bank.id];

    let mut tx = pool.begin().await.expect("begin");
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: orig_entry_id,
            entry_type: JournalEntryType::Receipt,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("Duplicate receipt"),
            created_by: actor,
            lines: vec![cash_leg, ar_cash, bank_leg, ar_bank],
        },
    )
    .await
    .expect("post receipt");
    tx.commit().await.expect("commit receipt");

    assert_eq!(
        ledger::wallet_balance(&pool, cash_wallet).await.unwrap(),
        dec!(60.00)
    );
    assert_eq!(
        ledger::wallet_balance(&pool, bank_wallet).await.unwrap(),
        dec!(40.00)
    );
    let bal_before = ledger::party_balance(&pool, ar_acct).await.unwrap();
    assert_eq!(bal_before.balance, dec!(-100.00));
    assert_eq!(bal_before.available_credit, dec!(100.00));

    // Post reversal via shared engine with scoped idempotency.
    let scope = ar_acct;
    let mut tx = pool.begin().await.expect("begin reversal");
    let first = ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: orig_entry_id,
            idempotency_scope: Some(scope),
            idempotency_key: Some("rev-key-1"),
            idempotency_hash: Some("hash-a"),
            note: Some("  Entered twice  "),
            created_by: actor,
        },
    )
    .await
    .expect("post reversal");
    tx.commit().await.expect("commit reversal");

    assert!(!first.replayed);

    // Header metadata check.
    let (entry_type, rev_of, note): (JournalEntryType, Option<Uuid>, Option<String>) =
        sqlx::query_as(
            "SELECT entry_type, reverses_entry_id, note FROM journal_entries WHERE id = $1",
        )
        .bind(first.entry.id)
        .fetch_one(&pool)
        .await
        .expect("load reversal header");
    assert_eq!(entry_type, JournalEntryType::Reversal);
    assert_eq!(rev_of, Some(orig_entry_id));
    assert_eq!(note.as_deref(), Some("Entered twice"));

    // 1:1 mirrored lines in line_no order preserving account_id, payment_method_id, counterpart_line_id.
    #[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
    struct ReversalLineRow {
        line_no: i16,
        account_id: Uuid,
        line_kind: JournalLineKind,
        debit: Decimal,
        credit: Decimal,
        payment_method_id: Option<Uuid>,
        counterpart_line_id: Option<Uuid>,
    }

    let rev_lines: Vec<ReversalLineRow> = sqlx::query_as(
        "SELECT line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id
         FROM journal_lines
         WHERE entry_id = $1
         ORDER BY line_no ASC",
    )
    .bind(first.entry.id)
    .fetch_all(&pool)
    .await
    .expect("load reversal lines");

    assert_eq!(rev_lines.len(), 4);
    assert_eq!(
        rev_lines[0],
        ReversalLineRow {
            line_no: 1,
            account_id: cash_acct,
            line_kind: JournalLineKind::ReversalLeg,
            debit: dec!(0.00),
            credit: dec!(60.00),
            payment_method_id: Some(cash_method),
            counterpart_line_id: Some(orig_line_ids[0]),
        }
    );
    assert_eq!(
        rev_lines[1],
        ReversalLineRow {
            line_no: 2,
            account_id: ar_acct,
            line_kind: JournalLineKind::ReversalLeg,
            debit: dec!(60.00),
            credit: dec!(0.00),
            payment_method_id: None,
            counterpart_line_id: Some(orig_line_ids[1]),
        }
    );
    assert_eq!(
        rev_lines[2],
        ReversalLineRow {
            line_no: 3,
            account_id: bank_acct,
            line_kind: JournalLineKind::ReversalLeg,
            debit: dec!(0.00),
            credit: dec!(40.00),
            payment_method_id: Some(bank_method),
            counterpart_line_id: Some(orig_line_ids[2]),
        }
    );
    assert_eq!(
        rev_lines[3],
        ReversalLineRow {
            line_no: 4,
            account_id: ar_acct,
            line_kind: JournalLineKind::ReversalLeg,
            debit: dec!(40.00),
            credit: dec!(0.00),
            payment_method_id: None,
            counterpart_line_id: Some(orig_line_ids[3]),
        }
    );

    // Wallets, AR balance, and trial balance net to zero / remain balanced.
    assert_eq!(
        ledger::wallet_balance(&pool, cash_wallet).await.unwrap(),
        dec!(0.00)
    );
    assert_eq!(
        ledger::wallet_balance(&pool, bank_wallet).await.unwrap(),
        dec!(0.00)
    );
    let bal_after = ledger::party_balance(&pool, ar_acct).await.unwrap();
    assert_eq!(bal_after.balance, dec!(0.00));
    assert_eq!(bal_after.charged_total, dec!(0.00));
    assert_eq!(bal_after.credited_total, dec!(0.00));
    assert_eq!(bal_after.outstanding_total, dec!(0.00));
    assert_eq!(bal_after.available_credit, dec!(0.00));
    assert_eq!(
        bal_after.balance,
        bal_after.outstanding_total - bal_after.available_credit
    );

    let tb = ledger::trial_balance(&pool).await.expect("trial balance");
    assert!(tb.is_balanced);
    assert_eq!(tb.total_debit, tb.total_credit);
    assert_eq!(tb.total_debit, dec!(200.00));

    // Exact idempotent replay returns the original reversal without inserting again.
    let mut tx = pool.begin().await.expect("begin replay");
    let replay = ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: orig_entry_id,
            idempotency_scope: Some(scope),
            idempotency_key: Some("rev-key-1"),
            idempotency_hash: Some("hash-a"),
            note: Some("Entered twice"),
            created_by: actor,
        },
    )
    .await
    .expect("idempotent replay");
    tx.commit().await.expect("commit replay");
    assert!(replay.replayed);
    assert_eq!(replay.entry.id, first.entry.id);
    assert_eq!(replay.entry.seq, first.entry.seq);

    // Same key with a different payload hash yields IdempotencyConflict -> AppError::Conflict.
    let mut tx = pool.begin().await.expect("begin hash conflict");
    let err = ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: orig_entry_id,
            idempotency_scope: Some(scope),
            idempotency_key: Some("rev-key-1"),
            idempotency_hash: Some("hash-b"),
            note: Some("Different reason"),
            created_by: actor,
        },
    )
    .await
    .expect_err("hash mismatch must fail");
    assert!(matches!(err, ReversalError::IdempotencyConflict));
    assert!(matches!(AppError::from(err), AppError::Conflict(_)));
    tx.rollback().await.unwrap();

    // Fresh key (or no key) against an already-reversed entry yields AlreadyReversed.
    let mut tx = pool.begin().await.expect("begin double reversal");
    let err = ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: orig_entry_id,
            idempotency_scope: Some(scope),
            idempotency_key: Some("rev-key-2"),
            idempotency_hash: Some("hash-c"),
            note: None,
            created_by: actor,
        },
    )
    .await
    .expect_err("double reversal must fail");
    assert!(matches!(err, ReversalError::AlreadyReversed(id) if id == orig_entry_id));
    assert!(matches!(AppError::from(err), AppError::Conflict(_)));
    tx.rollback().await.unwrap();

    // Attempting to reverse the reversal entry itself yields TargetIsReversal.
    let mut tx = pool.begin().await.expect("begin reverse-of-reverse");
    let err = ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: first.entry.id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .expect_err("reversing a reversal must fail");
    assert!(matches!(err, ReversalError::TargetIsReversal(id) if id == first.entry.id));
    assert!(matches!(AppError::from(err), AppError::Conflict(_)));
    tx.rollback().await.unwrap();

    // Missing target entry yields TargetNotFound -> AppError::NotFound.
    let missing_id = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin missing");
    let err = ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: missing_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .expect_err("missing target must fail");
    assert!(matches!(err, ReversalError::TargetNotFound(id) if id == missing_id));
    assert!(matches!(AppError::from(err), AppError::NotFound));
    tx.rollback().await.unwrap();
}

#[sqlx::test]
async fn db_triggers_reject_self_double_chain_reversals_and_allocations_on_reversed_entries(
    pool: PgPool,
) {
    let actor = seed_actor(&pool, "rev_db_guards").await;
    let (_wallet_id, wallet_acct, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let (customer_id, ar_acct) = seed_customer(&pool, "Bob").await;
    let product_id = seed_product(&pool, "Widget").await;
    let (sale_id, _sale_item_id) = seed_completed_sale(
        &pool,
        actor,
        Some(customer_id),
        product_id,
        dec!(1),
        dec!(50.00),
    )
    .await;

    // 1. Seed a sale charge and a receipt.
    let charge_entry_id = Uuid::now_v7();
    let charge_line = NewJournalLine::debit(ar_acct, JournalLineKind::Charge, dec!(50.00));
    let rev_line = NewJournalLine::credit(
        SALES_REVENUE_ACCOUNT_ID,
        JournalLineKind::RevenueLeg,
        dec!(50.00),
    );
    let charge_line_id = charge_line.id;

    let receipt_entry_id = Uuid::now_v7();
    let cash_leg = NewJournalLine::debit(wallet_acct, JournalLineKind::CashLeg, dec!(50.00))
        .with_payment_method(Some(method_id));
    let pay_line = NewJournalLine::credit(ar_acct, JournalLineKind::Payment, dec!(50.00))
        .with_counterpart(cash_leg.id);
    let pay_line_id = pay_line.id;

    let mut tx = pool.begin().await.expect("begin seed");
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: charge_entry_id,
            entry_type: JournalEntryType::SaleCompletion,
            source: JournalEntrySource::Sale(sale_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![charge_line, rev_line],
        },
    )
    .await
    .expect("post sale charge");
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: receipt_entry_id,
            entry_type: JournalEntryType::Receipt,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![cash_leg, pay_line],
        },
    )
    .await
    .expect("post receipt");
    tx.commit().await.expect("commit seed");

    // 2. Self-reversal is rejected by CHECK journal_entries_not_self_reversal.
    let self_id = Uuid::now_v7();
    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by)
         VALUES ($1, 'reversal', $1, $2)",
    )
    .bind(self_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("self-reversal must fail");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("journal_entries_not_self_reversal")
    );

    // 3. Valid reversal succeeds.
    let mut tx = pool.begin().await.expect("begin rev");
    let rev_outcome = ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: receipt_entry_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("Mistake"),
            created_by: actor,
        },
    )
    .await
    .expect("reverse receipt");
    tx.commit().await.expect("commit rev");

    // 4. Direct SQL double-reversal is rejected by UNIQUE journal_entries_reverses_entry_id_key.
    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by)
         VALUES ($1, 'reversal', $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(receipt_entry_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("double reversal must fail at DB");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"));
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("journal_entries_reverses_entry_id_key")
    );

    // 5. Direct SQL reversal-of-reversal is rejected by journal_entries_validate_trigger.
    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by)
         VALUES ($1, 'reversal', $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(rev_outcome.entry.id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("reversal-of-reversal must fail at DB");
    assert!(
        err.to_string()
            .contains("cannot reverse another reversal entry"),
        "unexpected error: {err}"
    );

    // 6. Allocating from a reversed source entry is rejected by ledger_allocations_validate_trigger.
    let err = sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 50.00)",
    )
    .bind(Uuid::now_v7())
    .bind(pay_line_id)
    .bind(charge_line_id)
    .execute(&pool)
    .await
    .expect_err("allocating from reversed source must fail");
    assert!(
        err.to_string().contains("allocation source journal entry"),
        "unexpected error: {err}"
    );

    // 7. Reverse the charge entry too and verify allocating TO a reversed target entry fails.
    let fresh_receipt_id = Uuid::now_v7();
    let fresh_cash = NewJournalLine::debit(wallet_acct, JournalLineKind::CashLeg, dec!(50.00))
        .with_payment_method(Some(method_id));
    let fresh_pay = NewJournalLine::credit(ar_acct, JournalLineKind::Payment, dec!(50.00))
        .with_counterpart(fresh_cash.id);
    let fresh_pay_id = fresh_pay.id;

    let mut tx = pool.begin().await.expect("begin fresh");
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: fresh_receipt_id,
            entry_type: JournalEntryType::Receipt,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![fresh_cash, fresh_pay],
        },
    )
    .await
    .expect("post fresh receipt");
    ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: charge_entry_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .expect("reverse charge");
    tx.commit().await.expect("commit fresh");

    let err = sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 50.00)",
    )
    .bind(Uuid::now_v7())
    .bind(fresh_pay_id)
    .bind(charge_line_id)
    .execute(&pool)
    .await
    .expect_err("allocating to reversed target must fail");
    assert!(
        err.to_string().contains("allocation target journal entry"),
        "unexpected error: {err}"
    );
}

#[sqlx::test]
async fn reversing_receipt_and_supplier_payment_reopens_charges_and_allows_reallocation(
    pool: PgPool,
) {
    let actor = seed_actor(&pool, "rev_reopen").await;
    let (_wallet_id, wallet_acct, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let (customer_id, ar_acct) = seed_customer(&pool, "Clara").await;
    let (supplier_id, ap_acct) = seed_supplier(&pool, "Delta Supply").await;
    let product_id = seed_product(&pool, "Bolt").await;

    // --- Customer side ---
    let (sale_id, _) = seed_completed_sale(
        &pool,
        actor,
        Some(customer_id),
        product_id,
        dec!(2),
        dec!(50.00),
    )
    .await;

    let mut tx = pool.begin().await.expect("begin sale");
    let sale_charge = NewJournalLine::debit(ar_acct, JournalLineKind::Charge, dec!(100.00));
    let sale_charge_id = sale_charge.id;
    let sale_rev = NewJournalLine::credit(
        SALES_REVENUE_ACCOUNT_ID,
        JournalLineKind::RevenueLeg,
        dec!(100.00),
    );
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::SaleCompletion,
            source: JournalEntrySource::Sale(sale_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![sale_charge, sale_rev],
        },
    )
    .await
    .expect("post sale");

    let rcpt1_id = Uuid::now_v7();
    let rcpt1_cash = NewJournalLine::debit(wallet_acct, JournalLineKind::CashLeg, dec!(100.00))
        .with_payment_method(Some(method_id));
    let rcpt1_pay = NewJournalLine::credit(ar_acct, JournalLineKind::Payment, dec!(100.00))
        .with_counterpart(rcpt1_cash.id);
    let rcpt1_pay_id = rcpt1_pay.id;
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: rcpt1_id,
            entry_type: JournalEntryType::Receipt,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![rcpt1_cash, rcpt1_pay],
        },
    )
    .await
    .expect("post receipt 1");
    ledger::insert_allocations(
        &mut tx,
        &[NewAllocation {
            source_line_id: rcpt1_pay_id,
            target_line_id: sale_charge_id,
            amount: dec!(100.00),
        }],
    )
    .await
    .expect("allocate receipt 1");
    tx.commit().await.expect("commit customer setup");

    let bal = ledger::party_balance(&pool, ar_acct).await.unwrap();
    assert_eq!(bal.balance, dec!(0.00));
    assert_eq!(bal.outstanding_total, dec!(0.00));
    assert_eq!(bal.available_credit, dec!(0.00));
    assert_eq!(
        ledger::charge_line_for_sale(&pool, ar_acct, sale_id)
            .await
            .unwrap(),
        Some((sale_charge_id, dec!(100.00), dec!(100.00)))
    );

    // Reverse receipt 1 -> charge reopens to 100.00 outstanding.
    let mut tx = pool.begin().await.expect("begin reverse rcpt1");
    ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: rcpt1_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("Wrong amount"),
            created_by: actor,
        },
    )
    .await
    .expect("reverse receipt 1");
    tx.commit().await.expect("commit reverse rcpt1");

    let bal = ledger::party_balance(&pool, ar_acct).await.unwrap();
    assert_eq!(bal.balance, dec!(100.00));
    assert_eq!(bal.charged_total, dec!(100.00));
    assert_eq!(bal.credited_total, dec!(0.00));
    assert_eq!(bal.outstanding_total, dec!(100.00));
    assert_eq!(bal.available_credit, dec!(0.00));
    assert_eq!(bal.balance, bal.outstanding_total - bal.available_credit);
    assert_eq!(
        ledger::charge_line_for_sale(&pool, ar_acct, sale_id)
            .await
            .unwrap(),
        Some((sale_charge_id, dec!(100.00), dec!(0.00)))
    );
    assert!(
        ledger::allocated_tenders_for_charge(
            &pool,
            sale_charge_id,
            ReturnDocumentKind::CreditNote,
            &[],
        )
        .await
        .unwrap()
        .is_empty()
    );

    // New receipt allocates full 100.00 to the reopened charge (ledger_allocations_fit_bounds passes).
    let mut tx = pool.begin().await.expect("begin rcpt2");
    let rcpt2_cash = NewJournalLine::debit(wallet_acct, JournalLineKind::CashLeg, dec!(100.00))
        .with_payment_method(Some(method_id));
    let rcpt2_pay = NewJournalLine::credit(ar_acct, JournalLineKind::Payment, dec!(100.00))
        .with_counterpart(rcpt2_cash.id);
    let rcpt2_pay_id = rcpt2_pay.id;
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::Receipt,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![rcpt2_cash, rcpt2_pay],
        },
    )
    .await
    .expect("post receipt 2");
    ledger::insert_allocations(
        &mut tx,
        &[NewAllocation {
            source_line_id: rcpt2_pay_id,
            target_line_id: sale_charge_id,
            amount: dec!(100.00),
        }],
    )
    .await
    .expect("allocate receipt 2");
    tx.commit().await.expect("commit rcpt2");

    let bal = ledger::party_balance(&pool, ar_acct).await.unwrap();
    assert_eq!(bal.balance, dec!(0.00));
    assert_eq!(bal.outstanding_total, dec!(0.00));
    assert_eq!(bal.available_credit, dec!(0.00));

    // --- Supplier side ---
    let (purchase_id, _) =
        seed_completed_purchase(&pool, actor, supplier_id, product_id, dec!(4), dec!(50.00)).await;

    let mut tx = pool.begin().await.expect("begin purchase");
    let purch_charge = NewJournalLine::credit(ap_acct, JournalLineKind::Charge, dec!(200.00));
    let purch_charge_id = purch_charge.id;
    let purch_cost = NewJournalLine::debit(
        PURCHASES_COST_ACCOUNT_ID,
        JournalLineKind::PurchasesLeg,
        dec!(200.00),
    );
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::PurchaseCompletion,
            source: JournalEntrySource::Purchase(purchase_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![purch_cost, purch_charge],
        },
    )
    .await
    .expect("post purchase");

    let pay1_id = Uuid::now_v7();
    let pay1_cash = NewJournalLine::credit(wallet_acct, JournalLineKind::CashLeg, dec!(200.00))
        .with_payment_method(Some(method_id));
    let pay1_ap = NewJournalLine::debit(ap_acct, JournalLineKind::Payment, dec!(200.00))
        .with_counterpart(pay1_cash.id);
    let pay1_ap_id = pay1_ap.id;
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: pay1_id,
            entry_type: JournalEntryType::Payment,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![pay1_cash, pay1_ap],
        },
    )
    .await
    .expect("post payment 1");
    ledger::insert_allocations(
        &mut tx,
        &[NewAllocation {
            source_line_id: pay1_ap_id,
            target_line_id: purch_charge_id,
            amount: dec!(200.00),
        }],
    )
    .await
    .expect("allocate payment 1");
    tx.commit().await.expect("commit supplier setup");

    // Reverse supplier payment 1.
    let mut tx = pool.begin().await.expect("begin reverse pay1");
    ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: pay1_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .expect("reverse payment 1");
    tx.commit().await.expect("commit reverse pay1");

    let bal = ledger::party_balance(&pool, ap_acct).await.unwrap();
    assert_eq!(bal.balance, dec!(200.00));
    assert_eq!(bal.charged_total, dec!(200.00));
    assert_eq!(bal.credited_total, dec!(0.00));
    assert_eq!(bal.outstanding_total, dec!(200.00));
    assert_eq!(bal.available_credit, dec!(0.00));
    assert_eq!(bal.balance, bal.outstanding_total - bal.available_credit);
    assert_eq!(
        ledger::charge_line_for_purchase(&pool, ap_acct, purchase_id)
            .await
            .unwrap(),
        Some((purch_charge_id, dec!(200.00), dec!(0.00)))
    );

    // Reallocate with a new payment of 200.00.
    let mut tx = pool.begin().await.expect("begin pay2");
    let pay2_cash = NewJournalLine::credit(wallet_acct, JournalLineKind::CashLeg, dec!(200.00))
        .with_payment_method(Some(method_id));
    let pay2_ap = NewJournalLine::debit(ap_acct, JournalLineKind::Payment, dec!(200.00))
        .with_counterpart(pay2_cash.id);
    let pay2_ap_id = pay2_ap.id;
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::Payment,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![pay2_cash, pay2_ap],
        },
    )
    .await
    .expect("post payment 2");
    ledger::insert_allocations(
        &mut tx,
        &[NewAllocation {
            source_line_id: pay2_ap_id,
            target_line_id: purch_charge_id,
            amount: dec!(200.00),
        }],
    )
    .await
    .expect("allocate payment 2");
    tx.commit().await.expect("commit pay2");

    let bal = ledger::party_balance(&pool, ap_acct).await.unwrap();
    assert_eq!(bal.balance, dec!(0.00));
    assert_eq!(bal.outstanding_total, dec!(0.00));
}

#[sqlx::test]
async fn reversing_credit_refund_restores_credit_and_clears_downstream_guard(pool: PgPool) {
    let actor = seed_actor(&pool, "rev_credit_refund").await;
    let (_wallet_id, wallet_acct, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let (_customer_id, ar_acct) = seed_customer(&pool, "Diana").await;

    // 1. Advance receipt of 150.00 (pure available credit).
    let receipt_id = Uuid::now_v7();
    let rcpt_cash = NewJournalLine::debit(wallet_acct, JournalLineKind::CashLeg, dec!(150.00))
        .with_payment_method(Some(method_id));
    let rcpt_pay = NewJournalLine::credit(ar_acct, JournalLineKind::Payment, dec!(150.00))
        .with_counterpart(rcpt_cash.id);
    let rcpt_pay_id = rcpt_pay.id;

    // 2. Credit refund of 100.00 consuming 100.00 from the advance receipt.
    let refund_id = Uuid::now_v7();
    let refund_cash = NewJournalLine::credit(wallet_acct, JournalLineKind::CashLeg, dec!(100.00))
        .with_payment_method(Some(method_id));
    let refund_ar = NewJournalLine::debit(ar_acct, JournalLineKind::CreditRefund, dec!(100.00))
        .with_counterpart(refund_cash.id);
    let refund_ar_id = refund_ar.id;

    let mut tx = pool.begin().await.expect("begin seed");
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: receipt_id,
            entry_type: JournalEntryType::Receipt,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![rcpt_cash, rcpt_pay],
        },
    )
    .await
    .expect("post receipt");
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: refund_id,
            entry_type: JournalEntryType::CreditRefund,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![refund_cash, refund_ar],
        },
    )
    .await
    .expect("post credit refund");
    ledger::insert_allocations(
        &mut tx,
        &[NewAllocation {
            source_line_id: rcpt_pay_id,
            target_line_id: refund_ar_id,
            amount: dec!(100.00),
        }],
    )
    .await
    .expect("allocate credit refund");
    tx.commit().await.expect("commit seed");

    // Guard returns true while the downstream credit_refund is active.
    assert!(
        ledger::has_active_downstream_credit_refund(&pool, receipt_id)
            .await
            .unwrap()
    );
    let bal = ledger::party_balance(&pool, ar_acct).await.unwrap();
    assert_eq!(bal.balance, dec!(-50.00));
    assert_eq!(bal.available_credit, dec!(50.00));

    let mut conn = pool.acquire().await.unwrap();
    let sources = ledger::unapplied_credit_sources(&mut conn, ar_acct, None)
        .await
        .unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].entry_id, rcpt_pay_id);
    assert_eq!(sources[0].available, dec!(50.00));
    drop(conn);

    // Reverse the credit_refund -> guard clears and full 150.00 credit is restored.
    let mut tx = pool.begin().await.expect("begin reverse refund");
    ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: refund_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("Refund cancelled"),
            created_by: actor,
        },
    )
    .await
    .expect("reverse credit refund");
    tx.commit().await.expect("commit reverse refund");

    assert!(
        !ledger::has_active_downstream_credit_refund(&pool, receipt_id)
            .await
            .unwrap()
    );
    let bal = ledger::party_balance(&pool, ar_acct).await.unwrap();
    assert_eq!(bal.balance, dec!(-150.00));
    assert_eq!(bal.charged_total, dec!(0.00));
    assert_eq!(bal.credited_total, dec!(150.00));
    assert_eq!(bal.outstanding_total, dec!(0.00));
    assert_eq!(bal.available_credit, dec!(150.00));
    assert_eq!(bal.balance, bal.outstanding_total - bal.available_credit);

    let mut conn = pool.acquire().await.unwrap();
    let sources = ledger::unapplied_credit_sources(&mut conn, ar_acct, None)
        .await
        .unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].entry_id, rcpt_pay_id);
    assert_eq!(sources[0].available, dec!(150.00));
    drop(conn);

    // Re-allocate the full 150.00 from the same source line to a new credit_refund.
    let mut tx = pool.begin().await.expect("begin second refund");
    let refund2_cash = NewJournalLine::credit(wallet_acct, JournalLineKind::CashLeg, dec!(150.00))
        .with_payment_method(Some(method_id));
    let refund2_ar = NewJournalLine::debit(ar_acct, JournalLineKind::CreditRefund, dec!(150.00))
        .with_counterpart(refund2_cash.id);
    let refund2_ar_id = refund2_ar.id;
    let refund2_id = Uuid::now_v7();
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: refund2_id,
            entry_type: JournalEntryType::CreditRefund,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![refund2_cash, refund2_ar],
        },
    )
    .await
    .expect("post second refund");
    ledger::insert_allocations(
        &mut tx,
        &[NewAllocation {
            source_line_id: rcpt_pay_id,
            target_line_id: refund2_ar_id,
            amount: dec!(150.00),
        }],
    )
    .await
    .expect("reallocate full 150.00");
    tx.commit().await.expect("commit second refund");

    assert!(
        ledger::has_active_downstream_credit_refund(&pool, receipt_id)
            .await
            .unwrap()
    );
    let bal = ledger::party_balance(&pool, ar_acct).await.unwrap();
    assert_eq!(bal.balance, dec!(0.00));
    assert_eq!(bal.available_credit, dec!(0.00));
}

#[sqlx::test]
async fn reversing_credit_note_and_purchase_return_frees_db_ceilings_and_tender_capacity(
    pool: PgPool,
) {
    let actor = seed_actor(&pool, "rev_returns").await;
    let (_wallet_id, wallet_acct, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let (customer_id, ar_acct) = seed_customer(&pool, "Eva").await;
    let (supplier_id, ap_acct) = seed_supplier(&pool, "Fenix Wholesale").await;
    let product_id = seed_product(&pool, "Bearing").await;

    // --- 1. Credit note on a partially paid customer sale ---
    let (sale_id, sale_item_id) = seed_completed_sale(
        &pool,
        actor,
        Some(customer_id),
        product_id,
        dec!(5),
        dec!(20.00),
    )
    .await;

    let mut tx = pool.begin().await.expect("begin sale");
    let sale_charge = NewJournalLine::debit(ar_acct, JournalLineKind::Charge, dec!(100.00));
    let sale_charge_id = sale_charge.id;
    let sale_rev = NewJournalLine::credit(
        SALES_REVENUE_ACCOUNT_ID,
        JournalLineKind::RevenueLeg,
        dec!(100.00),
    );
    let upfront_cash = NewJournalLine::debit(wallet_acct, JournalLineKind::CashLeg, dec!(60.00))
        .with_payment_method(Some(method_id));
    let upfront_pay = NewJournalLine::credit(ar_acct, JournalLineKind::Payment, dec!(60.00))
        .with_counterpart(upfront_cash.id);
    let upfront_pay_id = upfront_pay.id;
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::SaleCompletion,
            source: JournalEntrySource::Sale(sale_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![sale_charge, sale_rev, upfront_cash, upfront_pay],
        },
    )
    .await
    .expect("post sale");
    ledger::insert_allocations(
        &mut tx,
        &[NewAllocation {
            source_line_id: upfront_pay_id,
            target_line_id: sale_charge_id,
            amount: dec!(60.00),
        }],
    )
    .await
    .expect("allocate upfront");

    // Issue full credit note (qty 5, total 100.00: 40.00 debt cancellation + 60.00 wallet_refund).
    let cn1_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, surplus_mode, created_by)
         VALUES ($1, $2, 100.00, 'wallet_refund', $3)",
    )
    .bind(cn1_id)
    .bind(sale_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert cn1");
    sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Bearing', 'unit', 5, 20.00)",
    )
    .bind(Uuid::now_v7())
    .bind(cn1_id)
    .bind(sale_id)
    .bind(sale_item_id)
    .bind(product_id)
    .execute(&mut *tx)
    .await
    .expect("insert cn1 item");

    let cn1_entry_id = Uuid::now_v7();
    let cn1_rev = NewJournalLine::debit(
        SALES_REVENUE_ACCOUNT_ID,
        JournalLineKind::RevenueLeg,
        dec!(100.00),
    );
    let cn1_credit = NewJournalLine::credit(ar_acct, JournalLineKind::ReturnCredit, dec!(100.00));
    let cn1_credit_id = cn1_credit.id;
    let cn1_cash = NewJournalLine::credit(wallet_acct, JournalLineKind::CashLeg, dec!(60.00))
        .with_payment_method(Some(method_id));
    let cn1_refund = NewJournalLine::debit(ar_acct, JournalLineKind::ReturnRefund, dec!(60.00))
        .with_counterpart(cn1_cash.id);
    let cn1_refund_id = cn1_refund.id;
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: cn1_entry_id,
            entry_type: JournalEntryType::CreditNote,
            source: JournalEntrySource::CreditNote(cn1_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![cn1_rev, cn1_credit, cn1_cash, cn1_refund],
        },
    )
    .await
    .expect("post cn1 entry");
    ledger::insert_allocations(
        &mut tx,
        &[
            NewAllocation {
                source_line_id: cn1_credit_id,
                target_line_id: sale_charge_id,
                amount: dec!(40.00),
            },
            NewAllocation {
                source_line_id: cn1_credit_id,
                target_line_id: cn1_refund_id,
                amount: dec!(60.00),
            },
        ],
    )
    .await
    .expect("allocate cn1");
    tx.commit().await.expect("commit cn1");

    // While cn1 is active, ceiling rejects another credit note and tender capacity is 0.
    let err = sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, surplus_mode, created_by)
         VALUES ($1, $2, 20.00, 'wallet_refund', $3)",
    )
    .bind(Uuid::now_v7())
    .bind(sale_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("exceeding sale total must fail while cn1 is active");
    assert!(
        err.to_string().contains("credit notes total"),
        "unexpected error: {err}"
    );
    assert!(
        ledger::allocated_tenders_for_charge(
            &pool,
            sale_charge_id,
            ReturnDocumentKind::CreditNote,
            &[cn1_id],
        )
        .await
        .unwrap()
        .is_empty()
    );

    // Reverse cn1's journal entry.
    let mut tx = pool.begin().await.expect("begin reverse cn1");
    ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: cn1_entry_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("Issued in error"),
            created_by: actor,
        },
    )
    .await
    .expect("reverse cn1");
    tx.commit().await.expect("commit reverse cn1");

    // Party balance restores to 40.00 open debt and identity holds.
    let bal = ledger::party_balance(&pool, ar_acct).await.unwrap();
    assert_eq!(bal.balance, dec!(40.00));
    assert_eq!(bal.charged_total, dec!(100.00));
    assert_eq!(bal.credited_total, dec!(60.00));
    assert_eq!(bal.outstanding_total, dec!(40.00));
    assert_eq!(bal.available_credit, dec!(0.00));
    assert_eq!(bal.balance, bal.outstanding_total - bal.available_credit);

    // Tender refundable capacity restores to 60.00 even when cn1_id is still passed in return_ids.
    let tenders = ledger::allocated_tenders_for_charge(
        &pool,
        sale_charge_id,
        ReturnDocumentKind::CreditNote,
        &[cn1_id],
    )
    .await
    .unwrap();
    assert_eq!(tenders.len(), 1);
    assert_eq!(tenders[0].remaining, dec!(60.00));

    // A replacement credit note for the full qty 5 / total 100.00 now passes BOTH DB ceiling triggers!
    let cn2_id = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin cn2");
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, surplus_mode, created_by)
         VALUES ($1, $2, 100.00, 'customer_credit', $3)",
    )
    .bind(cn2_id)
    .bind(sale_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert cn2 header");
    sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Bearing', 'unit', 5, 20.00)",
    )
    .bind(Uuid::now_v7())
    .bind(cn2_id)
    .bind(sale_id)
    .bind(sale_item_id)
    .bind(product_id)
    .execute(&mut *tx)
    .await
    .expect("insert cn2 item");
    tx.commit()
        .await
        .expect("cn2 must pass total and per-line ceilings after cn1 reversal");

    // --- 2. Walk-in sale credit note reversal restores walkin_tenders_for_sale ---
    let (walkin_sale_id, _) =
        seed_completed_sale(&pool, actor, None, product_id, dec!(1), dec!(30.00)).await;
    let walkin_cn_id = Uuid::now_v7();
    let walkin_cn_entry_id = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin walkin");
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::SaleCompletion,
            source: JournalEntrySource::Sale(walkin_sale_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![
                NewJournalLine::debit(wallet_acct, JournalLineKind::CashLeg, dec!(30.00))
                    .with_payment_method(Some(method_id)),
                NewJournalLine::credit(
                    SALES_REVENUE_ACCOUNT_ID,
                    JournalLineKind::RevenueLeg,
                    dec!(30.00),
                ),
            ],
        },
    )
    .await
    .expect("post walkin sale");
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, surplus_mode, created_by)
         VALUES ($1, $2, 30.00, 'wallet_refund', $3)",
    )
    .bind(walkin_cn_id)
    .bind(walkin_sale_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert walkin cn");
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: walkin_cn_entry_id,
            entry_type: JournalEntryType::CreditNote,
            source: JournalEntrySource::CreditNote(walkin_cn_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![
                NewJournalLine::debit(
                    SALES_REVENUE_ACCOUNT_ID,
                    JournalLineKind::RevenueLeg,
                    dec!(30.00),
                ),
                NewJournalLine::credit(wallet_acct, JournalLineKind::CashLeg, dec!(30.00))
                    .with_payment_method(Some(method_id)),
            ],
        },
    )
    .await
    .expect("post walkin cn entry");
    tx.commit().await.expect("commit walkin");

    assert!(
        ledger::walkin_tenders_for_sale(&pool, walkin_sale_id, &[walkin_cn_id])
            .await
            .unwrap()
            .is_empty()
    );
    let mut tx = pool.begin().await.expect("begin reverse walkin cn");
    ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: walkin_cn_entry_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .expect("reverse walkin cn");
    tx.commit().await.expect("commit reverse walkin cn");

    let walkin_tenders = ledger::walkin_tenders_for_sale(&pool, walkin_sale_id, &[walkin_cn_id])
        .await
        .unwrap();
    assert_eq!(walkin_tenders.len(), 1);
    assert_eq!(walkin_tenders[0].remaining, dec!(30.00));

    // --- 3. Purchase return on a partially paid supplier purchase ---
    let (purchase_id, purchase_item_id) =
        seed_completed_purchase(&pool, actor, supplier_id, product_id, dec!(4), dec!(25.00)).await;

    let mut tx = pool.begin().await.expect("begin purchase");
    let purch_cost = NewJournalLine::debit(
        PURCHASES_COST_ACCOUNT_ID,
        JournalLineKind::PurchasesLeg,
        dec!(100.00),
    );
    let purch_charge = NewJournalLine::credit(ap_acct, JournalLineKind::Charge, dec!(100.00));
    let purch_charge_id = purch_charge.id;
    let purch_cash = NewJournalLine::credit(wallet_acct, JournalLineKind::CashLeg, dec!(60.00))
        .with_payment_method(Some(method_id));
    let purch_pay = NewJournalLine::debit(ap_acct, JournalLineKind::Payment, dec!(60.00))
        .with_counterpart(purch_cash.id);
    let purch_pay_id = purch_pay.id;
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::PurchaseCompletion,
            source: JournalEntrySource::Purchase(purchase_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![purch_cost, purch_charge, purch_cash, purch_pay],
        },
    )
    .await
    .expect("post purchase");
    ledger::insert_allocations(
        &mut tx,
        &[NewAllocation {
            source_line_id: purch_pay_id,
            target_line_id: purch_charge_id,
            amount: dec!(60.00),
        }],
    )
    .await
    .expect("allocate upfront purchase pay");

    let pr1_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, surplus_mode, created_by)
         VALUES ($1, $2, 100.00, 'wallet_refund', $3)",
    )
    .bind(pr1_id)
    .bind(purchase_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert pr1");
    sqlx::query(
        "INSERT INTO purchase_return_items
            (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Bearing', 'unit', 4, 25.00)",
    )
    .bind(Uuid::now_v7())
    .bind(pr1_id)
    .bind(purchase_id)
    .bind(purchase_item_id)
    .bind(product_id)
    .execute(&mut *tx)
    .await
    .expect("insert pr1 item");

    let pr1_entry_id = Uuid::now_v7();
    let pr1_cost = NewJournalLine::credit(
        PURCHASES_COST_ACCOUNT_ID,
        JournalLineKind::PurchasesLeg,
        dec!(100.00),
    );
    let pr1_credit = NewJournalLine::debit(ap_acct, JournalLineKind::ReturnCredit, dec!(100.00));
    let pr1_credit_id = pr1_credit.id;
    let pr1_cash = NewJournalLine::debit(wallet_acct, JournalLineKind::CashLeg, dec!(60.00))
        .with_payment_method(Some(method_id));
    let pr1_refund = NewJournalLine::credit(ap_acct, JournalLineKind::ReturnRefund, dec!(60.00))
        .with_counterpart(pr1_cash.id);
    let pr1_refund_id = pr1_refund.id;
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: pr1_entry_id,
            entry_type: JournalEntryType::PurchaseReturn,
            source: JournalEntrySource::PurchaseReturn(pr1_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![pr1_cost, pr1_credit, pr1_cash, pr1_refund],
        },
    )
    .await
    .expect("post pr1 entry");
    ledger::insert_allocations(
        &mut tx,
        &[
            NewAllocation {
                source_line_id: pr1_credit_id,
                target_line_id: purch_charge_id,
                amount: dec!(40.00),
            },
            NewAllocation {
                source_line_id: pr1_credit_id,
                target_line_id: pr1_refund_id,
                amount: dec!(60.00),
            },
        ],
    )
    .await
    .expect("allocate pr1");
    tx.commit().await.expect("commit pr1");

    // Ceiling rejects another return while pr1 is active.
    let err = sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, surplus_mode, created_by)
         VALUES ($1, $2, 25.00, 'wallet_refund', $3)",
    )
    .bind(Uuid::now_v7())
    .bind(purchase_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("exceeding purchase total must fail while pr1 is active");
    assert!(
        err.to_string().contains("purchase returns total"),
        "unexpected error: {err}"
    );

    // Reverse pr1's journal entry.
    let mut tx = pool.begin().await.expect("begin reverse pr1");
    ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: pr1_entry_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("Supplier rejected return"),
            created_by: actor,
        },
    )
    .await
    .expect("reverse pr1");
    tx.commit().await.expect("commit reverse pr1");

    // AP party balance restores to 40.00 open payable and identity holds.
    let bal = ledger::party_balance(&pool, ap_acct).await.unwrap();
    assert_eq!(bal.balance, dec!(40.00));
    assert_eq!(bal.charged_total, dec!(100.00));
    assert_eq!(bal.credited_total, dec!(60.00));
    assert_eq!(bal.outstanding_total, dec!(40.00));
    assert_eq!(bal.available_credit, dec!(0.00));
    assert_eq!(bal.balance, bal.outstanding_total - bal.available_credit);

    let tenders = ledger::allocated_tenders_for_charge(
        &pool,
        purch_charge_id,
        ReturnDocumentKind::PurchaseReturn,
        &[pr1_id],
    )
    .await
    .unwrap();
    assert_eq!(tenders.len(), 1);
    assert_eq!(tenders[0].remaining, dec!(60.00));

    // A replacement purchase return for full qty 4 / total 100.00 now passes BOTH DB ceiling triggers!
    let pr2_id = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin pr2");
    sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, surplus_mode, created_by)
         VALUES ($1, $2, 100.00, 'supplier_credit', $3)",
    )
    .bind(pr2_id)
    .bind(purchase_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert pr2 header");
    sqlx::query(
        "INSERT INTO purchase_return_items
            (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Bearing', 'unit', 4, 25.00)",
    )
    .bind(Uuid::now_v7())
    .bind(pr2_id)
    .bind(purchase_id)
    .bind(purchase_item_id)
    .bind(product_id)
    .execute(&mut *tx)
    .await
    .expect("insert pr2 item");
    tx.commit()
        .await
        .expect("pr2 must pass total and per-line ceilings after pr1 reversal");
}

#[sqlx::test]
async fn stock_movements_reversal_reasons_enforce_fks_and_update_stock_queries(pool: PgPool) {
    let actor = seed_actor(&pool, "rev_stock").await;
    let (customer_id, _ar_acct) = seed_customer(&pool, "Grace").await;
    let (supplier_id, _ap_acct) = seed_supplier(&pool, "Harbor Parts").await;
    let product_id = seed_product(&pool, "Gasket").await;

    let (sale_id, _) = seed_completed_sale(
        &pool,
        actor,
        Some(customer_id),
        product_id,
        dec!(3),
        dec!(50.00),
    )
    .await;
    let (purchase_id, _) =
        seed_completed_purchase(&pool, actor, supplier_id, product_id, dec!(10), dec!(25.00)).await;

    let cn_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, created_by) VALUES ($1, $2, 50.00, $3)",
    )
    .bind(cn_id)
    .bind(sale_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed cn");

    let pr_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, created_by) VALUES ($1, $2, 50.00, $3)",
    )
    .bind(pr_id)
    .bind(purchase_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed pr");

    // Manual record_movement rejects both reversal reasons.
    for reason in [
        MovementReason::CreditNoteReversal,
        MovementReason::PurchaseReturnReversal,
    ] {
        let err = catalog_service::record_movement(
            &pool,
            RecordMovementInput {
                product_id,
                reason,
                quantity: dec!(1),
                unit_cost: None,
                note: None,
                actor_id: actor,
            },
        )
        .await
        .expect_err("manual reversal movement must fail");
        assert!(matches!(AppError::from(err), AppError::Validation(_)));
    }

    // Mismatched / missing FKs are rejected by DB CHECK constraints.
    let err = sqlx::query(
        "INSERT INTO stock_movements (id, product_id, reason, quantity, created_by)
         VALUES ($1, $2, 'credit_note_reversal', 1, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(product_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("credit_note_reversal without credit_note_id must fail");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("stock_movements_source_matches_reason")
    );

    let err = sqlx::query(
        "INSERT INTO stock_movements (id, product_id, reason, quantity, purchase_return_id, created_by)
         VALUES ($1, $2, 'credit_note_reversal', 1, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(product_id)
    .bind(pr_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("credit_note_reversal with purchase_return_id must fail");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("stock_movements_source_matches_reason")
    );

    let err = sqlx::query(
        "INSERT INTO stock_movements (id, product_id, reason, quantity, created_by)
         VALUES ($1, $2, 'purchase_return_reversal', 1, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(product_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("purchase_return_reversal without purchase_return_id must fail");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("stock_movements_source_matches_reason")
    );

    let err = sqlx::query(
        "INSERT INTO stock_movements (id, product_id, reason, quantity, credit_note_id, created_by)
         VALUES ($1, $2, 'purchase_return_reversal', 1, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(product_id)
    .bind(cn_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("purchase_return_reversal with credit_note_id must fail");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("stock_movements_source_matches_reason")
    );

    let err = sqlx::query(
        "INSERT INTO stock_movements (id, product_id, reason, quantity, sale_id, credit_note_id, created_by)
         VALUES ($1, $2, 'credit_note_reversal', 1, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(product_id)
    .bind(sale_id)
    .bind(cn_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("multiple FKs on credit_note_reversal must fail");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("stock_movements_single_source")
    );

    // Seed stock: +10 purchase, +3 return, -2 credit_note_reversal, -4 purchase_return, +4 purchase_return_reversal
    // Net expected stock: 10 + 3 - 2 - 4 + 4 = 11.
    catalog_service::record_movement(
        &pool,
        RecordMovementInput {
            product_id,
            reason: MovementReason::Purchase,
            quantity: dec!(10),
            unit_cost: Some(dec!(25.00)),
            note: None,
            actor_id: actor,
        },
    )
    .await
    .expect("initial stock");

    sqlx::query(
        "INSERT INTO stock_movements (id, product_id, reason, quantity, credit_note_id, created_by)
         VALUES ($1, $2, 'return', 3, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(product_id)
    .bind(cn_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("return movement");

    sqlx::query(
        "INSERT INTO stock_movements (id, product_id, reason, quantity, credit_note_id, created_by)
         VALUES ($1, $2, 'credit_note_reversal', 2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(product_id)
    .bind(cn_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("credit_note_reversal movement");

    sqlx::query(
        "INSERT INTO stock_movements (id, product_id, reason, quantity, purchase_return_id, created_by)
         VALUES ($1, $2, 'purchase_return', 4, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(product_id)
    .bind(pr_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("purchase_return movement");

    sqlx::query(
        "INSERT INTO stock_movements (id, product_id, reason, quantity, purchase_return_id, created_by)
         VALUES ($1, $2, 'purchase_return_reversal', 4, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(product_id)
    .bind(pr_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("purchase_return_reversal movement");

    // Verify catalog stock queries reflect both signs accurately.
    let stock = catalog_repo::current_stock(&pool, product_id)
        .await
        .expect("current_stock");
    assert_eq!(stock, dec!(11));

    let product = catalog_service::get_product(&pool, product_id)
        .await
        .expect("get_product");
    assert_eq!(product.stock, Some(dec!(11)));

    let movements = catalog_repo::list_movements(&pool, product_id, 20)
        .await
        .expect("list_movements");
    let cn_rev = movements
        .iter()
        .find(|m| m.reason == MovementReason::CreditNoteReversal)
        .expect("credit_note_reversal movement");
    assert_eq!(cn_rev.signed_quantity, dec!(-2));

    let pr_rev = movements
        .iter()
        .find(|m| m.reason == MovementReason::PurchaseReturnReversal)
        .expect("purchase_return_reversal movement");
    assert_eq!(pr_rev.signed_quantity, dec!(4));

    // Verify manual sale outflow uses the updated stock-sum query in catalog::service:
    // selling 11 succeeds (brings stock to 0), selling 1 more fails with insufficient stock.
    catalog_service::record_movement(
        &pool,
        RecordMovementInput {
            product_id,
            reason: MovementReason::Sale,
            quantity: dec!(11),
            unit_cost: None,
            note: None,
            actor_id: actor,
        },
    )
    .await
    .expect("selling exact available stock 11 must succeed");

    let err = catalog_service::record_movement(
        &pool,
        RecordMovementInput {
            product_id,
            reason: MovementReason::Sale,
            quantity: dec!(1),
            unit_cost: None,
            note: None,
            actor_id: actor,
        },
    )
    .await
    .expect_err("selling beyond 0 stock must fail");
    assert!(matches!(AppError::from(err), AppError::Conflict(_)));
}
