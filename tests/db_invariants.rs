//! Database-layer immutability, foreign-key restriction, and ledger ceiling
//! trigger tests (#112).
//!
//! These tests exercise raw SQL statements directly against Postgres so the
//! database invariants are verified independently of Rust application guards.

use rust_decimal_macros::dec;
use sqlx::PgPool;
use uuid::Uuid;

fn db_error_code(err: &sqlx::Error) -> Option<String> {
    match err {
        sqlx::Error::Database(db_err) => db_err.code().map(|c| c.into_owned()),
        _ => None,
    }
}

async fn seed_product(pool: &PgPool, name: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO products (id, kind, name, price) VALUES ($1, 'product', $2, 100.00)")
        .bind(id)
        .bind(name)
        .execute(pool)
        .await
        .expect("seed product");
    id
}

async fn seed_customer(pool: &PgPool, name: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO customers (id, name) VALUES ($1, $2)")
        .bind(id)
        .bind(name)
        .execute(pool)
        .await
        .expect("seed customer");
    id
}

async fn seed_supplier(pool: &PgPool, name: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO suppliers (id, name) VALUES ($1, $2)")
        .bind(id)
        .bind(name)
        .execute(pool)
        .await
        .expect("seed supplier");
    id
}

async fn seed_wallet_and_method(
    pool: &PgPool,
    wallet_name: &str,
    method_name: &str,
) -> (Uuid, Uuid) {
    let wallet_id = Uuid::now_v7();
    sqlx::query("INSERT INTO wallets (id, name) VALUES ($1, $2)")
        .bind(wallet_id)
        .bind(wallet_name)
        .execute(pool)
        .await
        .expect("seed wallet");

    let method_id = Uuid::now_v7();
    sqlx::query("INSERT INTO payment_methods (id, name, wallet_id) VALUES ($1, $2, $3)")
        .bind(method_id)
        .bind(method_name)
        .bind(wallet_id)
        .execute(pool)
        .await
        .expect("seed payment method");

    (wallet_id, method_id)
}

async fn seed_completed_sale(pool: &PgPool, actor: Uuid, customer: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sales (id, status, customer_id, customer_name, total, created_by, completed_by, completed_at)
         VALUES ($1, 'completed', $2, 'Customer', 100.00, $3, $3, now())",
    )
    .bind(id)
    .bind(customer)
    .bind(actor)
    .execute(pool)
    .await
    .expect("seed completed sale");
    id
}

#[sqlx::test]
async fn credit_notes_and_items_are_append_only_and_restrict_delete(pool: PgPool) {
    let actor = Uuid::now_v7();
    let product = seed_product(&pool, "Flour").await;
    let customer = seed_customer(&pool, "Alice").await;
    let sale = seed_completed_sale(&pool, actor, customer).await;

    let note_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, reason, created_by)
         VALUES ($1, $2, 50.00, 'Damaged unit', $3)",
    )
    .bind(note_id)
    .bind(sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed credit note");

    let item_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credit_note_items (id, credit_note_id, product_id, quantity, unit_price)
         VALUES ($1, $2, $3, 1, 50.00)",
    )
    .bind(item_id)
    .bind(note_id)
    .bind(product)
    .execute(&pool)
    .await
    .expect("seed credit note item");

    // 1. UPDATE and DELETE on credit_notes are rejected by append-only trigger.
    let err = sqlx::query("UPDATE credit_notes SET reason = 'Tampered' WHERE id = $1")
        .bind(note_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject updating credit_notes");
    assert!(
        err.to_string().contains("append-only"),
        "unexpected error: {err}"
    );

    let err = sqlx::query("DELETE FROM credit_notes WHERE id = $1")
        .bind(note_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject deleting credit_notes");
    assert!(
        err.to_string().contains("append-only"),
        "unexpected error: {err}"
    );

    // 2. UPDATE and DELETE on credit_note_items are rejected by append-only trigger.
    let err = sqlx::query("UPDATE credit_note_items SET quantity = 2 WHERE id = $1")
        .bind(item_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject updating credit_note_items");
    assert!(
        err.to_string().contains("append-only"),
        "unexpected error: {err}"
    );

    let err = sqlx::query("DELETE FROM credit_note_items WHERE id = $1")
        .bind(item_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject deleting credit_note_items");
    assert!(
        err.to_string().contains("append-only"),
        "unexpected error: {err}"
    );

    // 3. Even if the append-only trigger on credit_notes is temporarily disabled,
    //    ON DELETE RESTRICT prevents cascading deletion of credit_note_items.
    let mut tx = pool.begin().await.expect("begin tx");
    sqlx::query("ALTER TABLE credit_notes DISABLE TRIGGER credit_notes_no_update")
        .execute(&mut *tx)
        .await
        .expect("disable credit_notes_no_update");
    let err = sqlx::query("DELETE FROM credit_notes WHERE id = $1")
        .bind(note_id)
        .execute(&mut *tx)
        .await
        .expect_err("ON DELETE RESTRICT must reject deleting credit_notes with items");
    assert_eq!(
        db_error_code(&err).as_deref(),
        Some("23001"),
        "expected RESTRICT violation 23001, got: {err}"
    );
    tx.rollback().await.expect("rollback");
}

#[sqlx::test]
async fn closed_purchases_and_items_are_immutable_and_restrict_delete(pool: PgPool) {
    let actor = Uuid::now_v7();
    let flour = seed_product(&pool, "Flour").await;
    let sugar = seed_product(&pool, "Sugar").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;

    // Seed a completed purchase first (completing it closes the draft so a
    // second open draft for the same operator can coexist afterwards), then
    // seed an open draft and a cancelled purchase.
    let completed_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchases (id, status, supplier_id, supplier_name, total, created_by, completed_by, completed_at)
         VALUES ($1, 'draft', $2, NULL, NULL, $3, NULL, NULL)",
    )
    .bind(completed_id)
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed purchase to complete");

    let completed_item_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_items (id, purchase_id, product_id, quantity, unit_cost)
         VALUES ($1, $2, $3, 3, 50.00)",
    )
    .bind(completed_item_id)
    .bind(completed_id)
    .bind(flour)
    .execute(&pool)
    .await
    .expect("seed item before completion");

    // Transitioning draft -> completed succeeds.
    sqlx::query(
        "UPDATE purchases
         SET status = 'completed', supplier_name = 'Mill Co', total = 150.00,
             completed_by = $2, completed_at = now()
         WHERE id = $1",
    )
    .bind(completed_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("completing draft purchase must succeed");

    let draft_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchases (id, status, supplier_id, created_by)
         VALUES ($1, 'draft', $2, $3)",
    )
    .bind(draft_id)
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed draft purchase");

    let draft_item_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_items (id, purchase_id, product_id, quantity, unit_cost)
         VALUES ($1, $2, $3, 2, 40.00)",
    )
    .bind(draft_item_id)
    .bind(draft_id)
    .bind(flour)
    .execute(&pool)
    .await
    .expect("seed draft purchase item");

    let cancelled_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchases (id, status, supplier_id, created_by)
         VALUES ($1, 'cancelled', $2, $3)",
    )
    .bind(cancelled_id)
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed cancelled purchase");

    // 1. Completed purchase cannot be updated or deleted.
    let err = sqlx::query("UPDATE purchases SET total = 999.00 WHERE id = $1")
        .bind(completed_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject updating a completed purchase");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    let err = sqlx::query("UPDATE purchases SET purchase_date = '2020-01-01' WHERE id = $1")
        .bind(completed_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject updating purchase_date on a completed purchase");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    let err = sqlx::query("DELETE FROM purchases WHERE id = $1")
        .bind(completed_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject deleting a completed purchase");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    let err = sqlx::query("UPDATE purchases SET status = 'draft' WHERE id = $1")
        .bind(completed_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject reopening a completed purchase to draft");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    // ON CONFLICT DO UPDATE against an existing item of a completed purchase is also blocked.
    let err = sqlx::query(
        "INSERT INTO purchase_items (id, purchase_id, product_id, quantity, unit_cost)
         VALUES ($1, $2, $3, 9, 50.00)
         ON CONFLICT (purchase_id, product_id) DO UPDATE SET quantity = EXCLUDED.quantity",
    )
    .bind(Uuid::now_v7())
    .bind(completed_id)
    .bind(flour)
    .execute(&pool)
    .await
    .expect_err("DB must reject upsert on completed purchase_items");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    // 2. Items of a completed purchase cannot be inserted, updated, deleted, or reparented.
    let err = sqlx::query(
        "INSERT INTO purchase_items (id, purchase_id, product_id, quantity, unit_cost)
         VALUES ($1, $2, $3, 1, 20.00)",
    )
    .bind(Uuid::now_v7())
    .bind(completed_id)
    .bind(sugar)
    .execute(&pool)
    .await
    .expect_err("DB must reject inserting an item into a completed purchase");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    let err = sqlx::query("UPDATE purchase_items SET quantity = 10 WHERE id = $1")
        .bind(completed_item_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject updating a completed purchase item");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    let err = sqlx::query("DELETE FROM purchase_items WHERE id = $1")
        .bind(completed_item_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject deleting a completed purchase item");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    let err = sqlx::query("UPDATE purchase_items SET purchase_id = $1 WHERE id = $2")
        .bind(completed_id)
        .bind(draft_item_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject moving a draft item into a completed purchase");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    let err = sqlx::query("UPDATE purchase_items SET purchase_id = $1 WHERE id = $2")
        .bind(draft_id)
        .bind(completed_item_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject moving a completed item into a draft purchase");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    // 3. Cancelled purchase and its items are also immutable.
    let err = sqlx::query("UPDATE purchases SET note = 'reopen' WHERE id = $1")
        .bind(cancelled_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject updating a cancelled purchase");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    let err = sqlx::query("DELETE FROM purchases WHERE id = $1")
        .bind(cancelled_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject deleting a cancelled purchase");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    let err = sqlx::query(
        "INSERT INTO purchase_items (id, purchase_id, product_id, quantity, unit_cost)
         VALUES ($1, $2, $3, 1, 20.00)",
    )
    .bind(Uuid::now_v7())
    .bind(cancelled_id)
    .bind(sugar)
    .execute(&pool)
    .await
    .expect_err("DB must reject inserting an item into a cancelled purchase");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    // 4. Deleting a draft purchase with items is blocked by ON DELETE RESTRICT (23001);
    //    once its items are removed, deleting the draft succeeds.
    let err = sqlx::query("DELETE FROM purchases WHERE id = $1")
        .bind(draft_id)
        .execute(&pool)
        .await
        .expect_err("ON DELETE RESTRICT must block deleting a purchase that still has items");
    assert_eq!(
        db_error_code(&err).as_deref(),
        Some("23001"),
        "expected RESTRICT violation 23001, got: {err}"
    );

    sqlx::query("DELETE FROM purchase_items WHERE id = $1")
        .bind(draft_item_id)
        .execute(&pool)
        .await
        .expect("deleting draft purchase item must succeed");
    sqlx::query("DELETE FROM purchases WHERE id = $1")
        .bind(draft_id)
        .execute(&pool)
        .await
        .expect("deleting empty draft purchase must succeed");

    // 5. Non-existent purchase_id surfaces FK violation 23503.
    let err = sqlx::query(
        "INSERT INTO purchase_items (id, purchase_id, product_id, quantity, unit_cost)
         VALUES ($1, $2, $3, 1, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(flour)
    .execute(&pool)
    .await
    .expect_err("non-existent purchase_id must fail FK check");
    assert_eq!(
        db_error_code(&err).as_deref(),
        Some("23503"),
        "expected FK violation 23503, got: {err}"
    );
}

#[sqlx::test]
async fn customer_account_credit_note_ceiling_rejects_over_cancellation(pool: PgPool) {
    let actor = Uuid::now_v7();
    let customer = seed_customer(&pool, "Bob").await;
    let (wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash Method").await;
    let sale = seed_completed_sale(&pool, actor, customer).await;

    // Charge 100.00 to the customer's account for this sale.
    sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, sale_id, created_by)
         VALUES ($1, $2, 'sale_charge', $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(customer)
    .bind(dec!(100.00))
    .bind(sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed sale_charge");

    // Collect a 60.00 receipt and allocate all 60.00 to the sale (outstanding = 40.00).
    let receipt_wm = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, payment_method_id, kind, amount, customer_id, created_by)
         VALUES ($1, $2, $3, 'account_payment', $4, $5, $6)",
    )
    .bind(receipt_wm)
    .bind(wallet)
    .bind(method)
    .bind(dec!(60.00))
    .bind(customer)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed receipt wallet movement");

    let receipt_entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, wallet_movement_id, created_by)
         VALUES ($1, $2, 'receipt', $3, $4, $5)",
    )
    .bind(receipt_entry)
    .bind(customer)
    .bind(dec!(-60.00))
    .bind(receipt_wm)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed receipt entry");

    sqlx::query(
        "INSERT INTO customer_account_allocations (id, entry_id, sale_id, amount)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(receipt_entry)
    .bind(sale)
    .bind(dec!(60.00))
    .execute(&pool)
    .await
    .expect("seed allocation");

    // Seed two credit notes referencing the sale.
    let note_over = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, reason, created_by)
         VALUES ($1, $2, 40.01, 'Over ceiling', $3)",
    )
    .bind(note_over)
    .bind(sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed over-ceiling note");

    // 1. Inserting a credit_note entry of -40.01 exceeds remaining 40.00 -> rejected at DB level.
    let err = sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, sale_id, credit_note_id, created_by)
         VALUES ($1, $2, 'credit_note', $3, $4, $5, $6)",
    )
    .bind(Uuid::now_v7())
    .bind(customer)
    .bind(dec!(-40.01))
    .bind(sale)
    .bind(note_over)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("DB must reject credit_note cancellation exceeding charged - allocated");
    assert!(
        err.to_string().contains("exceed the sale charge"),
        "unexpected error: {err}"
    );

    // 2. Inserting a credit_note entry of exactly -40.00 succeeds.
    let note_exact = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, reason, created_by)
         VALUES ($1, $2, 40.00, 'Exact ceiling', $3)",
    )
    .bind(note_exact)
    .bind(sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed exact-ceiling note");

    sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, sale_id, credit_note_id, created_by)
         VALUES ($1, $2, 'credit_note', $3, $4, $5, $6)",
    )
    .bind(Uuid::now_v7())
    .bind(customer)
    .bind(dec!(-40.00))
    .bind(sale)
    .bind(note_exact)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("exact credit_note cancellation up to charged - allocated must succeed");

    // 3. Any additional credit_note cancellation (-0.01) on the fully settled sale is rejected.
    let note_extra = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, reason, created_by)
         VALUES ($1, $2, 0.01, 'Extra penny', $3)",
    )
    .bind(note_extra)
    .bind(sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed extra note");

    let err = sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, sale_id, credit_note_id, created_by)
         VALUES ($1, $2, 'credit_note', $3, $4, $5, $6)",
    )
    .bind(Uuid::now_v7())
    .bind(customer)
    .bind(dec!(-0.01))
    .bind(sale)
    .bind(note_extra)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("DB must reject any credit_note cancellation once charged == cancelled + allocated");
    assert!(
        err.to_string().contains("exceed the sale charge"),
        "unexpected error: {err}"
    );

    // 4. A credit_note entry against a completed sale with no sale_charge (charged = 0) is rejected.
    let cash_sale = seed_completed_sale(&pool, actor, customer).await;
    let note_no_charge = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, reason, created_by)
         VALUES ($1, $2, 10.00, 'Cash sale with no account charge', $3)",
    )
    .bind(note_no_charge)
    .bind(cash_sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed note for cash sale");

    let err = sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, sale_id, credit_note_id, created_by)
         VALUES ($1, $2, 'credit_note', $3, $4, $5, $6)",
    )
    .bind(Uuid::now_v7())
    .bind(customer)
    .bind(dec!(-10.00))
    .bind(cash_sale)
    .bind(note_no_charge)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("DB must reject credit_note cancellation when sale has no sale_charge");
    assert!(
        err.to_string().contains("exceed the sale charge"),
        "unexpected error: {err}"
    );
}

#[sqlx::test]
async fn account_unapplied_credit_cannot_go_negative_at_db_level(pool: PgPool) {
    let actor = Uuid::now_v7();
    let (wallet, method) = seed_wallet_and_method(&pool, "Main Cash", "Cash").await;

    // --- Customer side ---
    let customer = seed_customer(&pool, "Carol").await;
    let sale = seed_completed_sale(&pool, actor, customer).await;
    sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, sale_id, created_by)
         VALUES ($1, $2, 'sale_charge', 100.00, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(customer)
    .bind(sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed sale_charge");

    let receipt_wm = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, payment_method_id, kind, amount, customer_id, created_by)
         VALUES ($1, $2, $3, 'account_payment', 50.00, $4, $5)",
    )
    .bind(receipt_wm)
    .bind(wallet)
    .bind(method)
    .bind(customer)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed customer receipt wm");

    let receipt_entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, wallet_movement_id, created_by)
         VALUES ($1, $2, 'receipt', -50.00, $3, $4)",
    )
    .bind(receipt_entry)
    .bind(customer)
    .bind(receipt_wm)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed customer receipt");

    // Allocating 50.01 against a 50.00 receipt is rejected.
    let err = sqlx::query(
        "INSERT INTO customer_account_allocations (id, entry_id, sale_id, amount)
         VALUES ($1, $2, $3, 50.01)",
    )
    .bind(Uuid::now_v7())
    .bind(receipt_entry)
    .bind(sale)
    .execute(&pool)
    .await
    .expect_err("over-allocating a customer receipt must fail at DB level");
    assert!(
        err.to_string()
            .contains("exceed the money the receipt collected"),
        "unexpected error: {err}"
    );

    // Allocate 30.00 (20.00 unapplied remains).
    sqlx::query(
        "INSERT INTO customer_account_allocations (id, entry_id, sale_id, amount)
         VALUES ($1, $2, $3, 30.00)",
    )
    .bind(Uuid::now_v7())
    .bind(receipt_entry)
    .bind(sale)
    .execute(&pool)
    .await
    .expect("allocate 30.00");

    // Attempting to refund 20.01 (even with attribution) exceeds remaining 20.00 -> rejected.
    let mut tx = pool.begin().await.expect("begin customer over-refund tx");
    let refund_wm = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, payment_method_id, kind, amount, customer_id, created_by)
         VALUES ($1, $2, $3, 'account_payment_refund', 20.01, $4, $5)",
    )
    .bind(refund_wm)
    .bind(wallet)
    .bind(method)
    .bind(customer)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("seed refund wm");
    let refund_entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, wallet_movement_id, created_by)
         VALUES ($1, $2, 'credit_refund', 20.01, $3, $4)",
    )
    .bind(refund_entry)
    .bind(customer)
    .bind(refund_wm)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert refund entry");
    sqlx::query(
        "INSERT INTO customer_account_credit_refund_allocations (id, refund_entry_id, receipt_entry_id, amount)
         VALUES ($1, $2, $3, 20.01)",
    )
    .bind(Uuid::now_v7())
    .bind(refund_entry)
    .bind(receipt_entry)
    .execute(&mut *tx)
    .await
    .expect("insert refund attribution");
    let err = tx
        .commit()
        .await
        .expect_err("refunding past remaining unapplied credit must fail at commit");
    assert!(
        err.to_string()
            .contains("exceed the money the receipt collected"),
        "unexpected error: {err}"
    );

    // --- Supplier side ---
    let supplier = seed_supplier(&pool, "Grain Co").await;
    let purchase = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchases (id, status, supplier_id, supplier_name, total, created_by, completed_by, completed_at)
         VALUES ($1, 'completed', $2, 'Grain Co', 100.00, $3, $3, now())",
    )
    .bind(purchase)
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed completed purchase");

    sqlx::query(
        "INSERT INTO supplier_account_entries (id, supplier_id, kind, amount, purchase_id, created_by)
         VALUES ($1, $2, 'purchase_charge', 100.00, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(supplier)
    .bind(purchase)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed purchase_charge");

    let pay_wm = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, payment_method_id, kind, amount, supplier_id, created_by)
         VALUES ($1, $2, $3, 'supplier_account_payment', 50.00, $4, $5)",
    )
    .bind(pay_wm)
    .bind(wallet)
    .bind(method)
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed supplier payment wm");

    let pay_entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO supplier_account_entries (id, supplier_id, kind, amount, wallet_movement_id, created_by)
         VALUES ($1, $2, 'payment', -50.00, $3, $4)",
    )
    .bind(pay_entry)
    .bind(supplier)
    .bind(pay_wm)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed supplier payment");

    // Allocate 30.00 (20.00 unapplied remains), then attempt to refund 20.01 -> rejected.
    sqlx::query(
        "INSERT INTO supplier_account_allocations (id, entry_id, purchase_id, amount)
         VALUES ($1, $2, $3, 30.00)",
    )
    .bind(Uuid::now_v7())
    .bind(pay_entry)
    .bind(purchase)
    .execute(&pool)
    .await
    .expect("allocate supplier 30.00");

    let mut tx = pool.begin().await.expect("begin supplier over-refund tx");
    let sup_refund_wm = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, payment_method_id, kind, amount, supplier_id, created_by)
         VALUES ($1, $2, $3, 'supplier_account_refund', 20.01, $4, $5)",
    )
    .bind(sup_refund_wm)
    .bind(wallet)
    .bind(method)
    .bind(supplier)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("seed supplier refund wm");
    let sup_refund_entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO supplier_account_entries (id, supplier_id, kind, amount, wallet_movement_id, created_by)
         VALUES ($1, $2, 'credit_refund', 20.01, $3, $4)",
    )
    .bind(sup_refund_entry)
    .bind(supplier)
    .bind(sup_refund_wm)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert supplier refund entry");
    sqlx::query(
        "INSERT INTO supplier_account_credit_refund_allocations (id, refund_entry_id, source_entry_id, amount)
         VALUES ($1, $2, $3, 20.01)",
    )
    .bind(Uuid::now_v7())
    .bind(sup_refund_entry)
    .bind(pay_entry)
    .execute(&mut *tx)
    .await
    .expect("insert supplier refund attribution");
    let err = tx
        .commit()
        .await
        .expect_err("supplier refund past remaining unapplied credit must fail at commit");
    assert!(
        err.to_string().contains("exceed"),
        "unexpected error: {err}"
    );

    // Direct unattributed credit_refund (no attribution rows) is rejected on both ledgers.
    let unattr_cust_wm = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, payment_method_id, kind, amount, customer_id, created_by)
         VALUES ($1, $2, $3, 'account_payment_refund', 10.00, $4, $5)",
    )
    .bind(unattr_cust_wm)
    .bind(wallet)
    .bind(method)
    .bind(customer)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed unattributed customer refund wm");
    let err = sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, wallet_movement_id, created_by)
         VALUES ($1, $2, 'credit_refund', 10.00, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(customer)
    .bind(unattr_cust_wm)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("unattributed customer credit_refund must fail at DB level");
    assert!(
        err.to_string().contains("attributed"),
        "unexpected error: {err}"
    );

    let unattr_sup_wm = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, payment_method_id, kind, amount, supplier_id, created_by)
         VALUES ($1, $2, $3, 'supplier_account_refund', 10.00, $4, $5)",
    )
    .bind(unattr_sup_wm)
    .bind(wallet)
    .bind(method)
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed unattributed supplier refund wm");
    let err = sqlx::query(
        "INSERT INTO supplier_account_entries (id, supplier_id, kind, amount, wallet_movement_id, created_by)
         VALUES ($1, $2, 'credit_refund', 10.00, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(supplier)
    .bind(unattr_sup_wm)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("unattributed supplier credit_refund must fail at DB level");
    assert!(
        err.to_string().contains("attributed"),
        "unexpected error: {err}"
    );
}

#[sqlx::test]
async fn account_ledgers_reject_manual_adjustment_kinds_at_db_level(pool: PgPool) {
    let actor = Uuid::now_v7();
    let customer = seed_customer(&pool, "Adj Guard Customer").await;
    let supplier = seed_supplier(&pool, "Adj Guard Supplier").await;

    for (kind, amount) in [("adjustment_in", "10.00"), ("adjustment_out", "-10.00")] {
        let err = sqlx::query(
            "INSERT INTO customer_account_entries (id, customer_id, kind, amount, note, created_by)
             VALUES ($1, $2, $3::text::customer_account_entry_kind, $4::numeric, 'note', $5)",
        )
        .bind(Uuid::now_v7())
        .bind(customer)
        .bind(kind)
        .bind(amount)
        .bind(actor)
        .execute(&pool)
        .await
        .expect_err("customer account must reject adjustment enum kinds");
        assert!(
            err.to_string().contains("invalid input value for enum"),
            "unexpected customer error: {err}"
        );

        let err = sqlx::query(
            "INSERT INTO supplier_account_entries (id, supplier_id, kind, amount, note, created_by)
             VALUES ($1, $2, $3::text::supplier_account_entry_kind, $4::numeric, 'note', $5)",
        )
        .bind(Uuid::now_v7())
        .bind(supplier)
        .bind(kind)
        .bind(amount)
        .bind(actor)
        .execute(&pool)
        .await
        .expect_err("supplier account must reject adjustment enum kinds");
        assert!(
            err.to_string().contains("invalid input value for enum"),
            "unexpected supplier error: {err}"
        );
    }
}

#[sqlx::test]
async fn credit_note_split_unique_indexes_and_idempotency_hash_check_hold(pool: PgPool) {
    let actor = Uuid::now_v7();
    let customer = seed_customer(&pool, "Split Note Customer").await;
    let supplier = seed_supplier(&pool, "Split Note Supplier").await;
    let sale = seed_completed_sale(&pool, actor, customer).await;

    // Charge 100.00 to the customer's account for this sale.
    sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, sale_id, created_by)
         VALUES ($1, $2, 'sale_charge', 100.00, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(customer)
    .bind(sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed sale_charge");

    let note_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, surplus_mode, reason, created_by)
         VALUES ($1, $2, 100.00, 'customer_credit', 'Partial debt + credit', $3)",
    )
    .bind(note_id)
    .bind(sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed credit_note");

    // One credit note may carry BOTH one `credit_note` (debt cancel) AND one
    // `credit_note_credit` (surplus credit) entry.
    sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, sale_id, credit_note_id, created_by)
         VALUES ($1, $2, 'credit_note', -40.00, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(customer)
    .bind(sale)
    .bind(note_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("insert credit_note entry");

    sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, credit_note_id, created_by)
         VALUES ($1, $2, 'credit_note_credit', -60.00, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(customer)
    .bind(note_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("insert credit_note_credit entry alongside credit_note");

    // Duplicate `credit_note` on the same note is rejected.
    let dup_cancel = sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, sale_id, credit_note_id, created_by)
         VALUES ($1, $2, 'credit_note', -10.00, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(customer)
    .bind(sale)
    .bind(note_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("duplicate credit_note entry must fail unique index");
    assert_eq!(db_error_code(&dup_cancel).as_deref(), Some("23505"));

    // Duplicate `credit_note_credit` on the same note is rejected.
    let dup_credit = sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, credit_note_id, created_by)
         VALUES ($1, $2, 'credit_note_credit', -10.00, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(customer)
    .bind(note_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("duplicate credit_note_credit entry must fail unique index");
    assert_eq!(db_error_code(&dup_credit).as_deref(), Some("23505"));

    // `idempotency_hash` without `idempotency_key` is rejected on both ledgers.
    let (wallet, method) = seed_wallet_and_method(&pool, "Hash Wallet", "Hash Method").await;
    let c_wm = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, payment_method_id, kind, amount, customer_id, created_by)
         VALUES ($1, $2, $3, 'account_payment', 10.00, $4, $5)",
    )
    .bind(c_wm)
    .bind(wallet)
    .bind(method)
    .bind(customer)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed customer wm");
    let err = sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, wallet_movement_id, idempotency_hash, created_by)
         VALUES ($1, $2, 'receipt', -10.00, $3, 'deadbeef', $4)",
    )
    .bind(Uuid::now_v7())
    .bind(customer)
    .bind(c_wm)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("customer idempotency_hash without key must fail CHECK");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    let s_wm = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, payment_method_id, kind, amount, supplier_id, created_by)
         VALUES ($1, $2, $3, 'supplier_account_payment', 10.00, $4, $5)",
    )
    .bind(s_wm)
    .bind(wallet)
    .bind(method)
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed supplier wm");
    let err = sqlx::query(
        "INSERT INTO supplier_account_entries (id, supplier_id, kind, amount, wallet_movement_id, idempotency_hash, created_by)
         VALUES ($1, $2, 'payment', -10.00, $3, 'deadbeef', $4)",
    )
    .bind(Uuid::now_v7())
    .bind(supplier)
    .bind(s_wm)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("supplier idempotency_hash without key must fail CHECK");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));
}

// `0043_account_and_sales_indexes.sql` drops five redundant indexes and adds
// three missing ones (#165). Reading `pg_indexes` pins the cleanup: a dropped
// index that comes back or an added index that disappears fails the suite.
#[sqlx::test]
async fn account_and_sales_index_cleanup_holds(pool: PgPool) {
    // The five redundant indexes are gone from every table that had them.
    let dropped: Vec<String> = sqlx::query_scalar(
        "SELECT indexname FROM pg_indexes WHERE indexname IN (
            'sale_items_sale_id_idx',
            'purchase_items_purchase_id_idx',
            'purchase_return_items_return_idx',
            'customer_account_entries_customer_idx',
            'supplier_account_entries_supplier_idx'
        )",
    )
    .fetch_all(&pool)
    .await
    .expect("query surviving dropped indexes");
    assert!(
        dropped.is_empty(),
        "indexes dropped by 0043 must not survive: {dropped:?}"
    );

    // The three added indexes exist with the expected shape. The sales index
    // is partial: its definition must carry the completed-only predicate.
    let expected: [(&str, &str); 3] = [
        (
            "sales_completed_at_id_idx",
            "sales USING btree (completed_at DESC, id DESC) \
             WHERE (status = 'completed'::sale_status)",
        ),
        (
            "customer_account_entries_customer_kind_created_id_idx",
            "customer_account_entries USING btree \
             (customer_id, kind, created_at DESC, id DESC)",
        ),
        (
            "supplier_account_entries_supplier_kind_created_id_idx",
            "supplier_account_entries USING btree \
             (supplier_id, kind, created_at DESC, id DESC)",
        ),
    ];
    for (name, fragment) in expected {
        let indexdef: String =
            sqlx::query_scalar("SELECT indexdef FROM pg_indexes WHERE indexname = $1")
                .bind(name)
                .fetch_one(&pool)
                .await
                .unwrap_or_else(|_| panic!("index {name} must exist"));
        assert!(
            indexdef.contains(fragment),
            "index {name} must match `{fragment}`, got: {indexdef}"
        );
    }
}

#[sqlx::test]
async fn purchase_triggers_stay_enabled_after_all_migrations(pool: PgPool) {
    // Regression probe (S1): migration 0008 disables purchases triggers inside its
    // backfill transaction and must never leave them disabled afterward.
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT tgname::text, tgenabled::text FROM pg_trigger
         WHERE tgrelid = 'public.purchases'::regclass AND NOT tgisinternal
         ORDER BY tgname",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            ("purchases_prevent_closed_mutation".into(), "O".into()),
            ("purchases_set_updated_at".into(), "O".into()),
        ]
    );
}

/// S1: `purchases.external_reference` is optional free text, duplicable per
/// supplier, indexed for substring search, and frozen once the purchase is
/// closed.
#[sqlx::test]
async fn purchase_external_reference_is_optional_duplicable_and_frozen(pool: PgPool) {
    // The column is nullable `text`: no purchase is forced to carry one.
    let column: Option<(String, String)> = sqlx::query_as(
        "SELECT data_type::text, is_nullable::text
         FROM information_schema.columns
         WHERE table_schema = 'public'
           AND table_name = 'purchases'
           AND column_name = 'external_reference'",
    )
    .fetch_optional(&pool)
    .await
    .expect("query purchases.external_reference");
    assert_eq!(
        column,
        Some(("text".to_string(), "YES".to_string())),
        "external_reference must exist as nullable text"
    );

    // The column carries a comment describing what it holds.
    let comment: Option<String> = sqlx::query_scalar(
        "SELECT col_description('public.purchases'::regclass, attnum)
         FROM pg_attribute
         WHERE attrelid = 'public.purchases'::regclass
           AND attname = 'external_reference'",
    )
    .fetch_one(&pool)
    .await
    .expect("query column comment");
    let comment = comment.expect("external_reference must carry a column comment");
    assert!(
        comment.contains("supplier"),
        "the column comment must describe the supplier document, got: {comment}"
    );

    // Substring search is backed by a partial trigram GIN index.
    let indexdef: String = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes
         WHERE schemaname = 'public'
           AND tablename = 'purchases'
           AND indexname = 'purchases_external_reference_trgm_idx'",
    )
    .fetch_one(&pool)
    .await
    .expect("purchases_external_reference_trgm_idx must exist");
    assert!(
        indexdef.contains("USING gin (external_reference gin_trgm_ops)"),
        "the index must be a trigram GIN, got: {indexdef}"
    );
    assert!(
        indexdef.contains("WHERE (external_reference IS NOT NULL)"),
        "the index must stay partial, got: {indexdef}"
    );

    // No unique index or constraint covers the column: duplicates are allowed.
    let unique_indexes: i64 = sqlx::query_scalar(
        "SELECT count(*)
         FROM pg_index i
         JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY (i.indkey)
         WHERE i.indrelid = 'public.purchases'::regclass
           AND i.indisunique
           AND a.attname = 'external_reference'",
    )
    .fetch_one(&pool)
    .await
    .expect("query unique indexes on external_reference");
    assert_eq!(
        unique_indexes, 0,
        "external_reference must not be unique: a supplier may reuse a number"
    );

    // Two purchases of the same supplier may carry the same reference.
    let supplier = seed_supplier(&pool, "Invoice Co").await;
    let mut ids = Vec::new();
    for actor in [Uuid::now_v7(), Uuid::now_v7()] {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO purchases (id, status, supplier_id, external_reference, created_by)
             VALUES ($1, 'draft', $2, 'A 001-000456', $3)",
        )
        .bind(id)
        .bind(supplier)
        .bind(actor)
        .execute(&pool)
        .await
        .expect("the same reference must be storable twice for one supplier");
        ids.push(id);
    }

    // Closing a purchase freezes the reference with the rest of the row.
    let closed = ids[0];
    sqlx::query(
        "UPDATE purchases
         SET status = 'completed', total = 0.00, supplier_name = 'Invoice Co',
             completed_by = $2, completed_at = now()
         WHERE id = $1",
    )
    .bind(closed)
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .expect("closing a draft purchase must succeed");

    let err = sqlx::query("UPDATE purchases SET external_reference = 'rewritten' WHERE id = $1")
        .bind(closed)
        .execute(&pool)
        .await
        .expect_err("a closed purchase must reject an external_reference change");
    assert!(
        err.to_string().contains("closed purchases are immutable"),
        "unexpected error: {err}"
    );

    let stored: Option<String> =
        sqlx::query_scalar("SELECT external_reference FROM purchases WHERE id = $1")
            .bind(closed)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored.as_deref(), Some("A 001-000456"));
}

/// S1: the `0009` down script really undoes the up script, and the up script
/// can re-apply it: the partial trigram index and the commented nullable column
/// disappear and come back, with no leftover state and no failed statement.
#[sqlx::test]
async fn migration_0009_external_reference_down_and_up_roundtrip(pool: PgPool) {
    async fn column(pool: &PgPool) -> Option<(String, String, Option<String>)> {
        sqlx::query_as(
            "SELECT atttypid::regtype::text AS data_type,
                    CASE WHEN attnotnull THEN 'NO' ELSE 'YES' END AS is_nullable,
                    col_description('public.purchases'::regclass, attnum) AS comment
             FROM pg_attribute
             WHERE attrelid = 'public.purchases'::regclass
               AND attname = 'external_reference'
               AND NOT attisdropped",
        )
        .fetch_optional(pool)
        .await
        .expect("query purchases.external_reference")
    }

    async fn index(pool: &PgPool) -> Option<String> {
        sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes
             WHERE schemaname = 'public'
               AND tablename = 'purchases'
               AND indexname = 'purchases_external_reference_trgm_idx'",
        )
        .fetch_optional(pool)
        .await
        .expect("query purchases_external_reference_trgm_idx")
    }

    // The migrations ran when the test database was created.
    assert!(
        column(&pool).await.is_some(),
        "migration 0009 must have created external_reference"
    );
    assert!(
        index(&pool).await.is_some(),
        "migration 0009 must have created the partial trigram index"
    );

    // Down: drops the index and the column, leaving nothing behind.
    sqlx::raw_sql(include_str!(
        "../migrations/0009_add_purchase_external_reference.down.sql"
    ))
    .execute(&pool)
    .await
    .expect("the 0009 down migration must apply cleanly");
    assert!(
        column(&pool).await.is_none(),
        "the down migration must drop external_reference"
    );
    assert!(
        index(&pool).await.is_none(),
        "the down migration must drop purchases_external_reference_trgm_idx"
    );

    // Up: re-creates the nullable column, its comment, and the partial GIN index.
    sqlx::raw_sql(include_str!(
        "../migrations/0009_add_purchase_external_reference.up.sql"
    ))
    .execute(&pool)
    .await
    .expect("the 0009 up migration must re-apply cleanly");

    let (data_type, is_nullable, comment) = column(&pool)
        .await
        .expect("the up migration must re-create external_reference");
    assert_eq!((data_type.as_str(), is_nullable.as_str()), ("text", "YES"));
    let comment = comment.expect("the up migration must re-create the column comment");
    assert!(
        comment.contains("supplier"),
        "the re-created comment must describe the supplier document, got: {comment}"
    );

    let indexdef = index(&pool)
        .await
        .expect("the up migration must re-create purchases_external_reference_trgm_idx");
    assert!(
        indexdef.contains("USING gin (external_reference gin_trgm_ops)"),
        "the re-created index must be a trigram GIN, got: {indexdef}"
    );
    assert!(
        indexdef.contains("WHERE (external_reference IS NOT NULL)"),
        "the re-created index must stay partial, got: {indexdef}"
    );

    // Down is idempotent: re-running it on a fresh column is not an error.
    sqlx::raw_sql(include_str!(
        "../migrations/0009_add_purchase_external_reference.down.sql"
    ))
    .execute(&pool)
    .await
    .expect("the 0009 down migration must be repeatable");
    assert!(
        column(&pool).await.is_none(),
        "a repeated down migration must leave no column behind"
    );
}

#[sqlx::test]
async fn migration_0010_app_settings_invariants_and_round_trip(pool: PgPool) {
    // Seeded singleton row exists with defaults.
    let (tz, locale): (String, String) =
        sqlx::query_as("SELECT timezone, locale FROM app_settings WHERE id = true")
            .fetch_one(&pool)
            .await
            .expect("app_settings singleton row must be seeded");
    assert_eq!((tz.as_str(), locale.as_str()), ("UTC", "en"));

    // Singleton CHECK (id) rejects a second row with id = false (23514 check_violation).
    let err =
        sqlx::query("INSERT INTO app_settings (id, timezone, locale) VALUES (false, 'UTC', 'en')")
            .execute(&pool)
            .await
            .expect_err("singleton check must reject id = false");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    // Locale CHECK rejects unsupported locales (23514 check_violation).
    let err = sqlx::query("UPDATE app_settings SET locale = 'fr' WHERE id = true")
        .execute(&pool)
        .await
        .expect_err("locale check must reject unsupported values");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    // Down + up + repeated down round-trip.
    sqlx::raw_sql(include_str!("../migrations/0010_add_app_settings.down.sql"))
        .execute(&pool)
        .await
        .expect("0010 down migration must succeed");

    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.tables WHERE table_schema = 'public' AND table_name = 'app_settings')",
    )
    .fetch_one(&pool)
    .await
    .expect("check table absence");
    assert!(!exists, "0010 down must drop app_settings");

    sqlx::raw_sql(include_str!("../migrations/0010_add_app_settings.up.sql"))
        .execute(&pool)
        .await
        .expect("0010 up migration must re-apply cleanly");

    let (tz, locale): (String, String) =
        sqlx::query_as("SELECT timezone, locale FROM app_settings WHERE id = true")
            .fetch_one(&pool)
            .await
            .expect("0010 up must re-seed default row");
    assert_eq!((tz.as_str(), locale.as_str()), ("UTC", "en"));
}

#[sqlx::test]
async fn migration_0012_time_format_invariants_and_round_trip(pool: PgPool) {
    // The seeded row carries the new column with `auto`, the locale convention.
    let time_format: String =
        sqlx::query_scalar("SELECT time_format FROM app_settings WHERE id = true")
            .fetch_one(&pool)
            .await
            .expect("app_settings must carry the 0012 column");
    assert_eq!(time_format, "auto");

    // CHECK rejects anything outside the three supported values (23514 check_violation).
    for bad in ["h24", "24", "am-pm"] {
        let err = sqlx::query("UPDATE app_settings SET time_format = $1 WHERE id = true")
            .bind(bad)
            .execute(&pool)
            .await
            .expect_err("time_format check must reject unsupported values");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"));
    }

    // Down drops only the column; the settings row and its other values survive.
    sqlx::raw_sql(include_str!("../migrations/0012_add_time_format.down.sql"))
        .execute(&pool)
        .await
        .expect("0012 down migration must succeed");

    let column_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = 'public' AND table_name = 'app_settings' AND column_name = 'time_format')",
    )
    .fetch_one(&pool)
    .await
    .expect("check column absence");
    assert!(
        !column_exists,
        "0012 down must drop app_settings.time_format"
    );

    let timezone: String = sqlx::query_scalar("SELECT timezone FROM app_settings WHERE id = true")
        .fetch_one(&pool)
        .await
        .expect("0012 down must keep the settings row");
    assert_eq!(timezone, "UTC");

    // Up re-applies cleanly and backfills the existing row with the default.
    sqlx::raw_sql(include_str!("../migrations/0012_add_time_format.up.sql"))
        .execute(&pool)
        .await
        .expect("0012 up migration must re-apply cleanly");

    let time_format: String =
        sqlx::query_scalar("SELECT time_format FROM app_settings WHERE id = true")
            .fetch_one(&pool)
            .await
            .expect("0012 up must restore the column");
    assert_eq!(time_format, "auto");
}

#[sqlx::test]
async fn migration_0011_due_dates_and_payment_terms_invariants_and_round_trip(pool: PgPool) {
    // customers.payment_term_days CHECK rejects negative and > 3650 (23514).
    for bad in [-1_i32, 3651_i32] {
        let err = sqlx::query(
            "INSERT INTO customers (id, name, payment_term_days) VALUES ($1, 'Bad', $2)",
        )
        .bind(Uuid::now_v7())
        .bind(bad)
        .execute(&pool)
        .await
        .expect_err("customers payment_term_days CHECK must reject out-of-range");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

        let err = sqlx::query(
            "INSERT INTO suppliers (id, name, payment_term_days) VALUES ($1, 'Bad', $2)",
        )
        .bind(Uuid::now_v7())
        .bind(bad)
        .execute(&pool)
        .await
        .expect_err("suppliers payment_term_days CHECK must reject out-of-range");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"));
    }

    // Partial due_date indexes exist on purchases and sales.
    for idx in ["purchases_due_date_idx", "sales_due_date_idx"] {
        let indexdef: Option<String> = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1",
        )
        .bind(idx)
        .fetch_optional(&pool)
        .await
        .expect("query pg_indexes");
        let def = indexdef.unwrap_or_else(|| panic!("missing index {idx}"));
        assert!(
            def.contains("WHERE (due_date IS NOT NULL)"),
            "{idx} must stay partial, got: {def}"
        );
    }

    // Clean down -> verify absence -> up round-trip.
    sqlx::raw_sql(include_str!(
        "../migrations/0011_add_due_dates_and_payment_terms.down.sql"
    ))
    .execute(&pool)
    .await
    .expect("0011 down migration must succeed");

    let remaining: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM information_schema.columns
         WHERE table_schema = 'public'
           AND ((table_name IN ('customers', 'suppliers') AND column_name = 'payment_term_days')
             OR (table_name IN ('purchases', 'sales') AND column_name = 'due_date'))",
    )
    .fetch_one(&pool)
    .await
    .expect("check columns dropped");
    assert_eq!(remaining, 0, "0011 down must drop all 4 columns");

    sqlx::raw_sql(include_str!(
        "../migrations/0011_add_due_dates_and_payment_terms.up.sql"
    ))
    .execute(&pool)
    .await
    .expect("0011 up migration must re-apply cleanly");

    let restored: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM information_schema.columns
         WHERE table_schema = 'public'
           AND ((table_name IN ('customers', 'suppliers') AND column_name = 'payment_term_days')
             OR (table_name IN ('purchases', 'sales') AND column_name = 'due_date'))",
    )
    .fetch_one(&pool)
    .await
    .expect("check columns restored");
    assert_eq!(restored, 4, "0011 up must restore all 4 columns");
}
