//! Database-layer immutability, foreign-key restriction, and ledger ceiling
//! trigger tests (#112).
//!
//! These tests exercise raw SQL statements directly against Postgres so the
//! database invariants are verified independently of Rust application guards.

use crate::common::seed_actor;
use organox::ledger::JournalEntryType;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use uuid::Uuid;

fn db_error_code(err: &sqlx::Error) -> Option<String> {
    match err {
        sqlx::Error::Database(db_err) => db_err.code().map(|c| c.into_owned()),
        _ => None,
    }
}

fn db_error_constraint(err: &sqlx::Error) -> Option<String> {
    match err {
        sqlx::Error::Database(db_err) => db_err.constraint().map(str::to_string),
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

async fn seed_ledger_account(pool: &PgPool, kind: &str, normal_side: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO ledger_accounts (id, kind, normal_side)
         VALUES ($1, $2::ledger_account_kind, $3::posting_side)",
    )
    .bind(id)
    .bind(kind)
    .bind(normal_side)
    .execute(pool)
    .await
    .expect("seed ledger account");
    id
}

async fn seed_customer_with_account(pool: &PgPool, name: &str) -> (Uuid, Uuid) {
    let account_id = seed_ledger_account(pool, "customer_ar", "debit").await;
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO customers (id, ledger_account_id, name) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(account_id)
        .bind(name)
        .execute(pool)
        .await
        .expect("seed customer");
    (id, account_id)
}

async fn seed_customer(pool: &PgPool, name: &str) -> Uuid {
    seed_customer_with_account(pool, name).await.0
}

async fn seed_supplier_with_account(pool: &PgPool, name: &str) -> (Uuid, Uuid) {
    let account_id = seed_ledger_account(pool, "supplier_ap", "credit").await;
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO suppliers (id, ledger_account_id, name) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(account_id)
        .bind(name)
        .execute(pool)
        .await
        .expect("seed supplier");
    (id, account_id)
}

async fn seed_supplier(pool: &PgPool, name: &str) -> Uuid {
    seed_supplier_with_account(pool, name).await.0
}

async fn seed_wallet_and_method_with_account(
    pool: &PgPool,
    wallet_name: &str,
    method_name: &str,
) -> (Uuid, Uuid, Uuid) {
    let account_id = seed_ledger_account(pool, "wallet", "debit").await;
    let wallet_id = Uuid::now_v7();
    sqlx::query("INSERT INTO wallets (id, ledger_account_id, name) VALUES ($1, $2, $3)")
        .bind(wallet_id)
        .bind(account_id)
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

    (wallet_id, account_id, method_id)
}

async fn seed_completed_sale(pool: &PgPool, actor: Uuid, customer: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sales (id, status, doc_number, customer_id, customer_name, total, created_by, completed_by, completed_at)
         VALUES ($1, 'completed', nextval('public.sales_doc_number_seq'), $2, 'Customer', 100.00, $3, $3, now())",
    )
    .bind(id)
    .bind(customer)
    .bind(actor)
    .execute(pool)
    .await
    .expect("seed completed sale");
    id
}

async fn seed_completed_sale_with_item(
    pool: &PgPool,
    actor: Uuid,
    customer: Uuid,
    product: Uuid,
    quantity: Decimal,
    unit_price: Decimal,
    total: Decimal,
) -> (Uuid, Uuid) {
    let sale_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sales (id, customer_id, customer_name, created_by)
         VALUES ($1, $2, 'Customer', $3)",
    )
    .bind(sale_id)
    .bind(customer)
    .bind(actor)
    .execute(pool)
    .await
    .expect("seed draft sale");

    let item_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sale_items
            (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', $4, $5)",
    )
    .bind(item_id)
    .bind(sale_id)
    .bind(product)
    .bind(quantity)
    .bind(unit_price)
    .execute(pool)
    .await
    .expect("seed sale item");

    sqlx::query(
        "UPDATE sales
         SET status = 'completed', doc_number = nextval('public.sales_doc_number_seq'),
             total = $2, completed_by = $3, completed_at = now()
         WHERE id = $1",
    )
    .bind(sale_id)
    .bind(total)
    .bind(actor)
    .execute(pool)
    .await
    .expect("complete sale");
    (sale_id, item_id)
}

async fn seed_completed_purchase_with_item(
    pool: &PgPool,
    actor: Uuid,
    supplier: Uuid,
    product: Uuid,
    quantity: Decimal,
    unit_cost: Decimal,
    total: Decimal,
) -> (Uuid, Uuid) {
    let purchase_id = Uuid::now_v7();
    sqlx::query("INSERT INTO purchases (id, supplier_id, created_by) VALUES ($1, $2, $3)")
        .bind(purchase_id)
        .bind(supplier)
        .bind(actor)
        .execute(pool)
        .await
        .expect("seed draft purchase");

    let item_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_items
            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', $4, $5)",
    )
    .bind(item_id)
    .bind(purchase_id)
    .bind(product)
    .bind(quantity)
    .bind(unit_cost)
    .execute(pool)
    .await
    .expect("seed purchase item");

    let supplier_name: String = sqlx::query_scalar("SELECT name FROM suppliers WHERE id = $1")
        .bind(supplier)
        .fetch_one(pool)
        .await
        .expect("supplier name");
    sqlx::query(
        "UPDATE purchases
         SET status = 'completed', doc_number = nextval('public.purchases_doc_number_seq'),
             supplier_name = $2, total = $3,
             completed_by = $4, completed_at = now()
         WHERE id = $1",
    )
    .bind(purchase_id)
    .bind(supplier_name)
    .bind(total)
    .bind(actor)
    .execute(pool)
    .await
    .expect("complete purchase");
    (purchase_id, item_id)
}

#[sqlx::test]
async fn credit_notes_and_items_are_append_only_and_restrict_delete(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let product = seed_product(&pool, "Flour").await;
    let customer = seed_customer(&pool, "Alice").await;
    let (sale, sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(10),
        dec!(50.00),
        dec!(100.00),
    )
    .await;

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
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 50.00)",
    )
    .bind(item_id)
    .bind(note_id)
    .bind(sale)
    .bind(sale_item)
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
    let actor = seed_actor(&pool, "actor").await;
    let flour = seed_product(&pool, "Flour").await;
    let sugar = seed_product(&pool, "Sugar").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;

    // Seed a completed purchase first (completing it closes the draft so a
    // second open draft for the same operator can coexist afterwards), then
    // seed an open draft.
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
        "INSERT INTO purchase_items
            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 3, 50.00)",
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
         SET status = 'completed', doc_number = nextval('public.purchases_doc_number_seq'),
             supplier_name = 'Mill Co', total = 150.00,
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
        "INSERT INTO purchase_items
            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 2, 40.00)",
    )
    .bind(draft_item_id)
    .bind(draft_id)
    .bind(flour)
    .execute(&pool)
    .await
    .expect("seed draft purchase item");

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
        "INSERT INTO purchase_items
            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 9, 50.00)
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
        "INSERT INTO purchase_items
            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 1, 20.00)",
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

    // 3. Deleting a draft purchase with items succeeds and cascades its items.
    sqlx::query("DELETE FROM purchases WHERE id = $1")
        .bind(draft_id)
        .execute(&pool)
        .await
        .expect("deleting draft purchase with items must cascade and succeed");

    let remaining_items: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM purchase_items WHERE purchase_id = $1")
            .bind(draft_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(remaining_items, 0);

    // 5. Non-existent purchase_id surfaces FK violation 23503.
    let err = sqlx::query(
        "INSERT INTO purchase_items
            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 1, 10.00)",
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

const SALES_REVENUE_ACCOUNT: &str = "00000000-0000-4000-8000-000000000001";
const PURCHASES_COST_ACCOUNT: &str = "00000000-0000-4000-8000-000000000002";

#[sqlx::test]
async fn unified_ledger_tables_are_append_only_and_entity_accounts_are_pinned(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let (customer_id, ar_account) = seed_customer_with_account(&pool, "Alice").await;
    let (supplier_id, ap_account) = seed_supplier_with_account(&pool, "Mill Co").await;
    let (wallet_id, wallet_account, method_id) =
        seed_wallet_and_method_with_account(&pool, "Cash", "Cash Method").await;
    let sale = seed_completed_sale(&pool, actor, customer_id).await;
    let revenue_account = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();

    // 1. Entity tables reject mismatched ledger_account kinds on INSERT.
    let wrong_kind_account = seed_ledger_account(&pool, "supplier_ap", "credit").await;
    let err = sqlx::query(
        "INSERT INTO customers (id, ledger_account_id, name) VALUES ($1, $2, 'Wrong Kind')",
    )
    .bind(Uuid::now_v7())
    .bind(wrong_kind_account)
    .execute(&pool)
    .await
    .expect_err("customers must reject a non-customer_ar ledger account");
    assert!(
        err.to_string().contains("customer_ar"),
        "unexpected error: {err}"
    );

    // 2. Entity tables reject reassigning ledger_account_id on UPDATE.
    let spare_ar = seed_ledger_account(&pool, "customer_ar", "debit").await;
    let err = sqlx::query("UPDATE customers SET ledger_account_id = $1 WHERE id = $2")
        .bind(spare_ar)
        .bind(customer_id)
        .execute(&pool)
        .await
        .expect_err("customers.ledger_account_id must be immutable");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    let spare_ap = seed_ledger_account(&pool, "supplier_ap", "credit").await;
    let err = sqlx::query("UPDATE suppliers SET ledger_account_id = $1 WHERE id = $2")
        .bind(spare_ap)
        .bind(supplier_id)
        .execute(&pool)
        .await
        .expect_err("suppliers.ledger_account_id must be immutable");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    let spare_wallet = seed_ledger_account(&pool, "wallet", "debit").await;
    let err = sqlx::query("UPDATE wallets SET ledger_account_id = $1 WHERE id = $2")
        .bind(spare_wallet)
        .bind(wallet_id)
        .execute(&pool)
        .await
        .expect_err("wallets.ledger_account_id must be immutable");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    // 3. Seed one valid sale_completion entry (charge + revenue + cash_leg + payment) + allocation.
    let mut tx = pool.begin().await.expect("begin valid entry tx");
    let entry_id = Uuid::now_v7();
    let charge_line = Uuid::now_v7();
    let rev_line = Uuid::now_v7();
    let cash_line = Uuid::now_v7();
    let pay_line = Uuid::now_v7();
    let alloc_id = Uuid::now_v7();

    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, sale_id, created_by)
         VALUES ($1, 'sale_completion', $2, $3)",
    )
    .bind(entry_id)
    .bind(sale)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert journal entry");

    sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
         VALUES
           ($1, $5, 1, $6, 'charge',      100.00, 0.00,   NULL, NULL),
           ($2, $5, 2, $7, 'revenue_leg', 0.00,   100.00, NULL, NULL),
           ($3, $5, 3, $8, 'cash_leg',    100.00, 0.00,   $9,   NULL),
           ($4, $5, 4, $6, 'payment',     0.00,   100.00, NULL, $3)",
    )
    .bind(charge_line)
    .bind(rev_line)
    .bind(cash_line)
    .bind(pay_line)
    .bind(entry_id)
    .bind(ar_account)
    .bind(revenue_account)
    .bind(wallet_account)
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert journal lines");

    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 100.00)",
    )
    .bind(alloc_id)
    .bind(pay_line)
    .bind(charge_line)
    .execute(&mut *tx)
    .await
    .expect("insert ledger allocation");
    tx.commit().await.expect("commit balanced entry");

    // 4. All four ledger tables reject UPDATE and DELETE.
    let mutations: [(&str, &'static str, Uuid); 8] = [
        (
            "ledger_accounts UPDATE",
            "UPDATE ledger_accounts SET code = 'hacked' WHERE id = $1",
            ar_account,
        ),
        (
            "ledger_accounts DELETE",
            "DELETE FROM ledger_accounts WHERE id = $1",
            ap_account,
        ),
        (
            "journal_entries UPDATE",
            "UPDATE journal_entries SET note = 'tampered' WHERE id = $1",
            entry_id,
        ),
        (
            "journal_entries DELETE",
            "DELETE FROM journal_entries WHERE id = $1",
            entry_id,
        ),
        (
            "journal_lines UPDATE",
            "UPDATE journal_lines SET debit = 999.00 WHERE id = $1",
            charge_line,
        ),
        (
            "journal_lines DELETE",
            "DELETE FROM journal_lines WHERE id = $1",
            charge_line,
        ),
        (
            "ledger_allocations UPDATE",
            "UPDATE ledger_allocations SET amount = 50.00 WHERE id = $1",
            alloc_id,
        ),
        (
            "ledger_allocations DELETE",
            "DELETE FROM ledger_allocations WHERE id = $1",
            alloc_id,
        ),
    ];

    for (label, sql, id) in mutations {
        let err = sqlx::query(sql)
            .bind(id)
            .execute(&pool)
            .await
            .expect_err(&format!("{label} must be rejected"));
        assert!(
            err.to_string().contains("append-only"),
            "{label}: unexpected error: {err}"
        );
    }
}

#[sqlx::test]
async fn journal_entries_enforce_double_entry_balance_and_minimum_lines(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let (_, ar_account) = seed_customer_with_account(&pool, "Balance Check").await;
    let revenue_account = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();

    // 1. Entry with 0 lines fails at COMMIT.
    let mut tx = pool.begin().await.expect("begin tx");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'expense', $2)",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert header");
    let err = tx
        .commit()
        .await
        .expect_err("entry with 0 lines must fail at COMMIT");
    assert!(
        err.to_string().contains("at least 2 lines"),
        "unexpected error: {err}"
    );

    // 2. Entry with 1 line fails at COMMIT.
    let mut tx = pool.begin().await.expect("begin tx");
    let entry_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'expense', $2)",
    )
    .bind(entry_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert header");
    sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES ($1, $2, 1, $3, 'charge', 100.00, 0.00)",
    )
    .bind(Uuid::now_v7())
    .bind(entry_id)
    .bind(ar_account)
    .execute(&mut *tx)
    .await
    .expect("insert single line");
    let err = tx
        .commit()
        .await
        .expect_err("entry with 1 line must fail at COMMIT");
    assert!(
        err.to_string().contains("at least 2 lines"),
        "unexpected error: {err}"
    );

    // 3. Unbalanced 2-line entry fails at COMMIT.
    let mut tx = pool.begin().await.expect("begin tx");
    let entry_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'expense', $2)",
    )
    .bind(entry_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert header");
    sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $4, 'charge',      100.00, 0.00),
           ($2, $3, 2, $5, 'revenue_leg', 0.00,   99.99)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(entry_id)
    .bind(ar_account)
    .bind(revenue_account)
    .execute(&mut *tx)
    .await
    .expect("insert unbalanced lines");
    let err = tx
        .commit()
        .await
        .expect_err("unbalanced entry must fail at COMMIT");
    assert!(
        err.to_string().contains("unbalanced"),
        "unexpected error: {err}"
    );
}

#[sqlx::test]
async fn journal_reversals_must_mirror_original_and_be_unique(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let (_, ar_account) = seed_customer_with_account(&pool, "Reversal Customer").await;
    let revenue_account = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();

    // Seed original balanced entry: DR AR 50, CR Revenue 50.
    let orig_id = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin orig tx");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'expense', $2)",
    )
    .bind(orig_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert orig entry");
    sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $4, 'charge',      50.00, 0.00),
           ($2, $3, 2, $5, 'revenue_leg', 0.00,  50.00)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(orig_id)
    .bind(ar_account)
    .bind(revenue_account)
    .execute(&mut *tx)
    .await
    .expect("insert orig lines");
    tx.commit().await.expect("commit orig entry");

    // 1. Non-mirroring reversal (wrong amount 40 instead of 50) fails at COMMIT.
    let mut tx = pool.begin().await.expect("begin bad rev tx");
    let bad_rev_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by)
         VALUES ($1, 'reversal', $2, $3)",
    )
    .bind(bad_rev_id)
    .bind(orig_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert bad reversal header");
    sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $5, 'reversal_leg', 40.00, 0.00),
           ($2, $3, 2, $4, 'reversal_leg', 0.00,  40.00)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(bad_rev_id)
    .bind(ar_account)
    .bind(revenue_account)
    .execute(&mut *tx)
    .await
    .expect("insert bad reversal lines");
    let err = tx
        .commit()
        .await
        .expect_err("non-mirroring reversal must fail at COMMIT");
    assert!(
        err.to_string().contains("does not exactly mirror"),
        "unexpected error: {err}"
    );

    // 2. Exact mirror reversal (DR Revenue 50, CR AR 50) succeeds.
    let mut tx = pool.begin().await.expect("begin good rev tx");
    let good_rev_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by)
         VALUES ($1, 'reversal', $2, $3)",
    )
    .bind(good_rev_id)
    .bind(orig_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert good reversal header");
    sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $5, 'reversal_leg', 50.00, 0.00),
           ($2, $3, 2, $4, 'reversal_leg', 0.00,  50.00)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(good_rev_id)
    .bind(ar_account)
    .bind(revenue_account)
    .execute(&mut *tx)
    .await
    .expect("insert good reversal lines");
    tx.commit().await.expect("commit exact mirror reversal");

    // 3. Reversing the same entry twice fails with unique violation (23505).
    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by)
         VALUES ($1, 'reversal', $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(orig_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("reversing the same entry twice must fail");
    assert_eq!(
        db_error_code(&err).as_deref(),
        Some("23505"),
        "expected unique violation 23505, got: {err}"
    );
}

#[sqlx::test]
async fn journal_line_counterpart_and_allocations_enforce_bounds_and_kinds(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let (cust_a, ar_a) = seed_customer_with_account(&pool, "Customer A").await;
    let (cust_b, ar_b) = seed_customer_with_account(&pool, "Customer B").await;
    let (_, wallet_account, method_id) =
        seed_wallet_and_method_with_account(&pool, "Cash", "Cash").await;
    let sale = seed_completed_sale(&pool, actor, cust_a).await;
    let sale_b = seed_completed_sale(&pool, actor, cust_b).await;
    let revenue_account = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();

    // Seed charge 100.00 on cust_a and charge 100.00 on cust_b.
    let mut tx = pool.begin().await.expect("begin seed tx");
    let sale_entry = Uuid::now_v7();
    let charge_a = Uuid::now_v7();
    let charge_b = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, sale_id, created_by)
         VALUES ($1, 'sale_completion', $2, $3)",
    )
    .bind(sale_entry)
    .bind(sale)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert sale entry");
    sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $4, 'charge',      100.00, 0.00),
           ($2, $3, 2, $5, 'revenue_leg', 0.00,   100.00)",
    )
    .bind(charge_a)
    .bind(Uuid::now_v7())
    .bind(sale_entry)
    .bind(ar_a)
    .bind(revenue_account)
    .execute(&mut *tx)
    .await
    .expect("insert charge_a");

    let sale_entry_b = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, sale_id, created_by)
         VALUES ($1, 'sale_completion', $2, $3)",
    )
    .bind(sale_entry_b)
    .bind(sale_b)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert sale entry b");
    sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $4, 'charge',      100.00, 0.00),
           ($2, $3, 2, $5, 'revenue_leg', 0.00,   100.00)",
    )
    .bind(charge_b)
    .bind(Uuid::now_v7())
    .bind(sale_entry_b)
    .bind(ar_b)
    .bind(revenue_account)
    .execute(&mut *tx)
    .await
    .expect("insert charge_b");

    // Seed a 60.00 receipt on cust_a.
    let rcpt_entry = Uuid::now_v7();
    let rcpt_cash = Uuid::now_v7();
    let rcpt_pay = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'receipt', $2)",
    )
    .bind(rcpt_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert rcpt entry");
    sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg', 60.00, 0.00,  $6, NULL),
           ($2, $3, 2, $5, 'payment',  0.00,  60.00, NULL, $1)",
    )
    .bind(rcpt_cash)
    .bind(rcpt_pay)
    .bind(rcpt_entry)
    .bind(wallet_account)
    .bind(ar_a)
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert rcpt lines");
    tx.commit().await.expect("commit seed");

    // 1. Cross-account allocation rejected.
    let err = sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(rcpt_pay)
    .bind(charge_b)
    .execute(&pool)
    .await
    .expect_err("cross-account allocation must fail");
    assert!(
        err.to_string().contains("same account"),
        "unexpected error: {err}"
    );

    // 2. Invalid source line_kind (charge -> charge) rejected.
    let err = sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(charge_a)
    .bind(rcpt_pay)
    .execute(&pool)
    .await
    .expect_err("charge as allocation source must fail");
    assert!(
        err.to_string().contains("allocation source"),
        "unexpected error: {err}"
    );

    // 3. Over-allocating source line (60.01 > 60.00) fails at COMMIT.
    let mut tx = pool.begin().await.expect("begin over-source tx");
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 60.01)",
    )
    .bind(Uuid::now_v7())
    .bind(rcpt_pay)
    .bind(charge_a)
    .execute(&mut *tx)
    .await
    .expect("insert over-source alloc");
    let err = tx
        .commit()
        .await
        .expect_err("over-allocating source line must fail at COMMIT");
    assert!(
        err.to_string().contains("exceed line amount"),
        "unexpected error: {err}"
    );

    // 4. Mismatched counterpart amount rejected immediately BEFORE INSERT.
    let mut tx = pool.begin().await.expect("begin bad counterpart tx");
    let bad_entry = Uuid::now_v7();
    let bad_cash = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'receipt', $2)",
    )
    .bind(bad_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert bad entry");
    sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id)
         VALUES ($1, $2, 1, $3, 'cash_leg', 25.00, 0.00, $4)",
    )
    .bind(bad_cash)
    .bind(bad_entry)
    .bind(wallet_account)
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert cash_leg");
    let err = sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, counterpart_line_id)
         VALUES ($1, $2, 2, $3, 'payment', 0.00, 30.00, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(bad_entry)
    .bind(ar_a)
    .bind(bad_cash)
    .execute(&mut *tx)
    .await
    .expect_err("counterpart amount mismatch must fail");
    assert!(
        err.to_string().contains("counterpart"),
        "unexpected error: {err}"
    );
    tx.rollback().await.expect("rollback");
}

#[sqlx::test]
async fn refund_lines_must_be_fully_attributed_at_commit(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let (_, ar_account) = seed_customer_with_account(&pool, "Refund Attr").await;
    let (_, wallet_account, method_id) =
        seed_wallet_and_method_with_account(&pool, "Drawer", "Cash").await;

    // Seed a 50.00 unapplied receipt as credit source.
    let mut tx = pool.begin().await.expect("begin receipt tx");
    let rcpt_entry = Uuid::now_v7();
    let rcpt_cash = Uuid::now_v7();
    let rcpt_pay = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'receipt', $2)",
    )
    .bind(rcpt_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert rcpt");
    sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg', 50.00, 0.00,  $6, NULL),
           ($2, $3, 2, $5, 'payment',  0.00,  50.00, NULL, $1)",
    )
    .bind(rcpt_cash)
    .bind(rcpt_pay)
    .bind(rcpt_entry)
    .bind(wallet_account)
    .bind(ar_account)
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert rcpt lines");
    tx.commit().await.expect("commit receipt");

    // 1. credit_refund without allocation fails at COMMIT.
    let mut tx = pool.begin().await.expect("begin unattributed refund tx");
    let ref_entry = Uuid::now_v7();
    let ref_cash = Uuid::now_v7();
    let ref_line = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'credit_refund', $2)",
    )
    .bind(ref_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert refund entry");
    sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg',      0.00,  20.00, $6, NULL),
           ($2, $3, 2, $5, 'credit_refund', 20.00, 0.00,  NULL, $1)",
    )
    .bind(ref_cash)
    .bind(ref_line)
    .bind(ref_entry)
    .bind(wallet_account)
    .bind(ar_account)
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert refund lines");
    let err = tx
        .commit()
        .await
        .expect_err("unattributed credit_refund must fail at COMMIT");
    assert!(
        err.to_string().contains("fully attributed"),
        "unexpected error: {err}"
    );

    // 2. Partially attributed credit_refund (15.00 of 20.00) fails at COMMIT.
    let mut tx = pool.begin().await.expect("begin partial refund tx");
    let ref_entry = Uuid::now_v7();
    let ref_cash = Uuid::now_v7();
    let ref_line = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'credit_refund', $2)",
    )
    .bind(ref_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert refund entry");
    sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg',      0.00,  20.00, $6, NULL),
           ($2, $3, 2, $5, 'credit_refund', 20.00, 0.00,  NULL, $1)",
    )
    .bind(ref_cash)
    .bind(ref_line)
    .bind(ref_entry)
    .bind(wallet_account)
    .bind(ar_account)
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert refund lines");
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 15.00)",
    )
    .bind(Uuid::now_v7())
    .bind(rcpt_pay)
    .bind(ref_line)
    .execute(&mut *tx)
    .await
    .expect("insert partial alloc");
    let err = tx
        .commit()
        .await
        .expect_err("partially attributed credit_refund must fail at COMMIT");
    assert!(
        err.to_string().contains("fully attributed"),
        "unexpected error: {err}"
    );

    // 3. Fully attributed credit_refund (20.00 of 20.00) commits cleanly.
    let mut tx = pool.begin().await.expect("begin full refund tx");
    let ref_entry = Uuid::now_v7();
    let ref_cash = Uuid::now_v7();
    let ref_line = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'credit_refund', $2)",
    )
    .bind(ref_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert refund entry");
    sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg',      0.00,  20.00, $6, NULL),
           ($2, $3, 2, $5, 'credit_refund', 20.00, 0.00,  NULL, $1)",
    )
    .bind(ref_cash)
    .bind(ref_line)
    .bind(ref_entry)
    .bind(wallet_account)
    .bind(ar_account)
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert refund lines");
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 20.00)",
    )
    .bind(Uuid::now_v7())
    .bind(rcpt_pay)
    .bind(ref_line)
    .execute(&mut *tx)
    .await
    .expect("insert full alloc");
    tx.commit()
        .await
        .expect("fully attributed credit_refund must commit");

    // 4. return_refund cannot be funded by a receipt payment (must come from same-entry return_credit).
    let mut tx = pool.begin().await.expect("begin bad return_refund tx");
    let cn_entry = Uuid::now_v7();
    let cn_cash = Uuid::now_v7();
    let cn_refund = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'expense', $2)",
    )
    .bind(cn_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert cn entry");
    sqlx::query(
        "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg',      0.00,  10.00, $6, NULL),
           ($2, $3, 2, $5, 'return_refund', 10.00, 0.00,  NULL, $1)",
    )
    .bind(cn_cash)
    .bind(cn_refund)
    .bind(cn_entry)
    .bind(wallet_account)
    .bind(ar_account)
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert return_refund lines");
    let err = sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(rcpt_pay)
    .bind(cn_refund)
    .execute(&mut *tx)
    .await
    .expect_err("return_refund funded by payment must be rejected");
    assert!(
        err.to_string().contains("return_credit"),
        "unexpected error: {err}"
    );
    tx.rollback().await.expect("rollback");
}

#[sqlx::test]
async fn credit_notes_and_purchase_returns_total_ceiling_enforced_at_db_level(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let customer = seed_customer(&pool, "Ceiling Cust").await;
    let supplier = seed_supplier(&pool, "Ceiling Sup").await;
    let sale = seed_completed_sale(&pool, actor, customer).await; // total = 100.00

    let purchase = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchases (id, status, doc_number, supplier_id, supplier_name, total, created_by, completed_by, completed_at)
         VALUES ($1, 'completed', nextval('public.purchases_doc_number_seq'), $2, 'Ceiling Sup', 80.00, $3, $3, now())",
    )
    .bind(purchase)
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed completed purchase");

    // 1. Credit note exceeding sale total (100.01 > 100.00) fails at COMMIT.
    let err = sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, reason, created_by)
         VALUES ($1, $2, 100.01, 'Too big', $3)",
    )
    .bind(Uuid::now_v7())
    .bind(sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("credit note exceeding sale total must fail");
    assert!(
        err.to_string().contains("exceeds sale"),
        "unexpected error: {err}"
    );

    // 2. Purchase return exceeding purchase total (80.01 > 80.00) fails at COMMIT.
    let err = sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, reason, created_by)
         VALUES ($1, $2, 80.01, 'Too big', $3)",
    )
    .bind(Uuid::now_v7())
    .bind(purchase)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("purchase return exceeding purchase total must fail");
    assert!(
        err.to_string().contains("exceeds purchase"),
        "unexpected error: {err}"
    );

    // Confirm PURCHASES_COST_ACCOUNT seed exists in ledger_accounts.
    let purchases_cost_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM ledger_accounts WHERE id = $1 AND code = 'purchases_cost')",
    )
    .bind(Uuid::parse_str(PURCHASES_COST_ACCOUNT).unwrap())
    .fetch_one(&pool)
    .await
    .expect("check system purchases_cost account");
    assert!(purchases_cost_exists);
}

#[sqlx::test]
async fn account_and_sales_index_cleanup_holds(pool: PgPool) {
    let dropped: Vec<String> = sqlx::query_scalar(
        "SELECT indexname FROM pg_indexes WHERE indexname IN (
            'sale_items_sale_id_idx',
            'purchase_items_purchase_id_idx',
            'purchase_return_items_return_idx'
        )",
    )
    .fetch_all(&pool)
    .await
    .expect("query surviving dropped indexes");
    assert!(
        dropped.is_empty(),
        "redundant indexes must not survive: {dropped:?}"
    );

    let expected: [(&str, &str); 3] = [
        (
            "sales_completed_at_id_idx",
            "sales USING btree (completed_at DESC, id DESC) \
             WHERE (status = 'completed'::text)",
        ),
        (
            "journal_entries_idempotency_uniq",
            "journal_entries USING btree (idempotency_scope, idempotency_key)",
        ),
        (
            "journal_lines_account_entry_idx",
            "journal_lines USING btree (account_id, entry_id, line_no)",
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
    let first_actor = seed_actor(&pool, "buyer-a").await;
    let second_actor = seed_actor(&pool, "buyer-b").await;
    let mut ids = Vec::new();
    for actor in [first_actor, second_actor] {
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
         SET status = 'completed', doc_number = nextval('public.purchases_doc_number_seq'),
             total = 0.00, supplier_name = 'Invoice Co',
             completed_by = $2, completed_at = now()
         WHERE id = $1",
    )
    .bind(closed)
    .bind(first_actor)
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

// --- Product units and quantity rules (0016) ------------------------------
//
// The rules live in triggers, so they are exercised with raw SQL: the point is
// that the database refuses the row even when the application layer is
// bypassed, and that a concurrent writer cannot slip past a unit change.

async fn seed_service(pool: &PgPool, name: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO products (id, kind, name, price) VALUES ($1, 'service', $2, 100.00)")
        .bind(id)
        .bind(name)
        .execute(pool)
        .await
        .expect("seed service");
    id
}

async fn seed_product_in_unit(pool: &PgPool, name: &str, unit_code: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO products (id, kind, name, price, unit_id)
         VALUES ($1, 'product', $2, 100.00, (SELECT id FROM product_units WHERE code = $3))",
    )
    .bind(id)
    .bind(name)
    .bind(unit_code)
    .execute(pool)
    .await
    .expect("seed product in unit");
    id
}

async fn seed_draft_sale(pool: &PgPool, actor: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO sales (id, created_by) VALUES ($1, $2)")
        .bind(id)
        .bind(actor)
        .execute(pool)
        .await
        .expect("seed draft sale");
    id
}

async fn seed_draft_purchase(pool: &PgPool, actor: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO purchases (id, created_by) VALUES ($1, $2)")
        .bind(id)
        .bind(actor)
        .execute(pool)
        .await
        .expect("seed draft purchase");
    id
}

async fn seed_credit_note(pool: &PgPool, sale: Uuid, actor: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, reason, created_by)
         VALUES ($1, $2, 10.00, 'Damaged unit', $3)",
    )
    .bind(id)
    .bind(sale)
    .bind(actor)
    .execute(pool)
    .await
    .expect("seed credit note");
    id
}

async fn seed_purchase_return_on(pool: &PgPool, purchase: Uuid, actor: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, surplus_mode, reason, created_by)
         VALUES ($1, $2, 10.00, 'wallet_refund', 'Wrong item', $3)",
    )
    .bind(id)
    .bind(purchase)
    .bind(actor)
    .execute(pool)
    .await
    .expect("seed purchase return");
    id
}

async fn seed_stock_adjustment(pool: &PgPool) -> Uuid {
    let actor = seed_actor(pool, "movement-actor").await;
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO stock_adjustments (id, reason, note, created_by)
         VALUES ($1, 'count_correction', 'Test movement', $2)",
    )
    .bind(id)
    .bind(actor)
    .execute(pool)
    .await
    .expect("seed stock adjustment");
    id
}

async fn try_movement(
    pool: &PgPool,
    product: Uuid,
    quantity: rust_decimal::Decimal,
) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
    let adjustment = seed_stock_adjustment(pool).await;
    sqlx::query(
        "INSERT INTO stock_movements (id, product_id, reason, quantity, stock_adjustment_id)
         VALUES ($1, $2, 'adjustment', $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(product)
    .bind(quantity)
    .bind(adjustment)
    .execute(pool)
    .await
}

#[derive(Clone, Copy, Default)]
struct MovementSource {
    sale_id: Option<Uuid>,
    purchase_id: Option<Uuid>,
    credit_note_id: Option<Uuid>,
    purchase_return_id: Option<Uuid>,
}

impl MovementSource {
    fn sale(id: Uuid) -> Self {
        Self {
            sale_id: Some(id),
            ..Self::default()
        }
    }

    fn purchase(id: Uuid) -> Self {
        Self {
            purchase_id: Some(id),
            ..Self::default()
        }
    }

    fn credit_note(id: Uuid) -> Self {
        Self {
            credit_note_id: Some(id),
            ..Self::default()
        }
    }

    fn purchase_return(id: Uuid) -> Self {
        Self {
            purchase_return_id: Some(id),
            ..Self::default()
        }
    }
}

async fn try_sourced_movement(
    pool: &PgPool,
    product: Uuid,
    reason: &str,
    source: MovementSource,
) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
    sqlx::query(
        "INSERT INTO stock_movements
            (id, product_id, reason, quantity, sale_id, purchase_id, credit_note_id, purchase_return_id)
         VALUES ($1, $2, $3::movement_reason, 1, $4, $5, $6, $7)",
    )
    .bind(Uuid::now_v7())
    .bind(product)
    .bind(reason)
    .bind(source.sale_id)
    .bind(source.purchase_id)
    .bind(source.credit_note_id)
    .bind(source.purchase_return_id)
    .execute(pool)
    .await
}

async fn try_sale_item(
    pool: &PgPool,
    sale: Uuid,
    product: Uuid,
    quantity: Decimal,
) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
    sqlx::query(
        "INSERT INTO sale_items
            (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', $4, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(sale)
    .bind(product)
    .bind(quantity)
    .execute(pool)
    .await
}

async fn try_purchase_item(
    pool: &PgPool,
    purchase: Uuid,
    product: Uuid,
    quantity: Decimal,
) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
    sqlx::query(
        "INSERT INTO purchase_items
            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', $4, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(purchase)
    .bind(product)
    .bind(quantity)
    .execute(pool)
    .await
}

async fn try_credit_note_item(
    pool: &PgPool,
    note: Uuid,
    sale: Uuid,
    sale_item: Uuid,
    product: Uuid,
    quantity: Decimal,
) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
    sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', $6, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(note)
    .bind(sale)
    .bind(sale_item)
    .bind(product)
    .bind(quantity)
    .execute(pool)
    .await
}

async fn try_purchase_return_item(
    pool: &PgPool,
    ret: Uuid,
    purchase: Uuid,
    purchase_item: Uuid,
    product: Uuid,
    quantity: Decimal,
) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
    sqlx::query(
        "INSERT INTO purchase_return_items
            (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', $6, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(ret)
    .bind(purchase)
    .bind(purchase_item)
    .bind(product)
    .bind(quantity)
    .execute(pool)
    .await
}

#[sqlx::test]
async fn a_service_cannot_receive_stock_movements(pool: PgPool) {
    let service = seed_service(&pool, "Delivery").await;

    let err = try_movement(&pool, service, dec!(1))
        .await
        .expect_err("a service has no stock");

    assert_eq!(
        db_error_code(&err).as_deref(),
        Some("23514"),
        "the database, not only the service layer, must refuse this"
    );
}

#[sqlx::test]
async fn a_service_cannot_be_a_quantity_line(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let service = seed_service(&pool, "Installation").await;
    let carrier = seed_product(&pool, "Carrier").await;
    let customer = seed_customer(&pool, "Alice").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let (completed_sale, completed_sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        carrier,
        dec!(1),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let note = seed_credit_note(&pool, completed_sale, actor).await;
    let draft_sale = seed_draft_sale(&pool, actor).await;
    let (completed_purchase, completed_purchase_item) = seed_completed_purchase_with_item(
        &pool,
        actor,
        supplier,
        carrier,
        dec!(1),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let purchase_return = seed_purchase_return_on(&pool, completed_purchase, actor).await;
    let draft_purchase = seed_draft_purchase(&pool, actor).await;

    let err = try_sale_item(&pool, draft_sale, service, dec!(1))
        .await
        .expect_err("a service produces no sale quantity row");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    let err = try_purchase_item(&pool, draft_purchase, service, dec!(1))
        .await
        .expect_err("a service produces no purchase quantity row");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    let err = try_credit_note_item(
        &pool,
        note,
        completed_sale,
        completed_sale_item,
        service,
        dec!(1),
    )
    .await
    .expect_err("a service produces no credit note quantity row");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    let err = try_purchase_return_item(
        &pool,
        purchase_return,
        completed_purchase,
        completed_purchase_item,
        service,
        dec!(1),
    )
    .await
    .expect_err("a service produces no purchase return quantity row");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
}

#[sqlx::test]
async fn whole_quantities_are_enforced_for_a_unit_product(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let bottle = seed_product(&pool, "Bottle of wine").await;
    let customer = seed_customer(&pool, "Alice").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let (completed_sale, completed_sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        bottle,
        dec!(1),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let note = seed_credit_note(&pool, completed_sale, actor).await;
    let draft_sale = seed_draft_sale(&pool, actor).await;
    let (completed_purchase, completed_purchase_item) = seed_completed_purchase_with_item(
        &pool,
        actor,
        supplier,
        bottle,
        dec!(1),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let purchase_return = seed_purchase_return_on(&pool, completed_purchase, actor).await;
    let draft_purchase = seed_draft_purchase(&pool, actor).await;

    let err = try_movement(&pool, bottle, dec!(1.5))
        .await
        .expect_err("1.5 bottles is not a quantity");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    let err = try_sale_item(&pool, draft_sale, bottle, dec!(1.5))
        .await
        .expect_err("1.5 bottles is not a sale line either");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    let err = try_purchase_item(&pool, draft_purchase, bottle, dec!(1.5))
        .await
        .expect_err("1.5 bottles is not a purchase line either");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    let err = try_credit_note_item(
        &pool,
        note,
        completed_sale,
        completed_sale_item,
        bottle,
        dec!(1.5),
    )
    .await
    .expect_err("1.5 bottles is not a credit note line either");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    let err = try_purchase_return_item(
        &pool,
        purchase_return,
        completed_purchase,
        completed_purchase_item,
        bottle,
        dec!(1.5),
    )
    .await
    .expect_err("1.5 bottles is not a purchase return line either");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    // Integral is integral whatever the scale the client typed: 2.000 is two.
    try_movement(&pool, bottle, dec!(2.000))
        .await
        .expect("2.000 is a whole quantity");
}

#[sqlx::test]
async fn a_measured_unit_allows_fractional_quantities(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let flour = seed_product_in_unit(&pool, "Flour", "g").await;
    let sale = seed_draft_sale(&pool, actor).await;

    try_movement(&pool, flour, dec!(1.5))
        .await
        .expect("grams are fractional by nature");
    try_sale_item(&pool, sale, flour, dec!(0.25))
        .await
        .expect("a sale line may weigh 250 milligrams");
}

#[sqlx::test]
async fn a_unit_change_cannot_orphan_fractional_history(pool: PgPool) {
    let flour = seed_product_in_unit(&pool, "Flour", "g").await;
    try_movement(&pool, flour, dec!(1.5)).await.expect("grams");

    let err = sqlx::query(
        "UPDATE products SET unit_id = (SELECT id FROM product_units WHERE code = 'unit')
         WHERE id = $1",
    )
    .bind(flour)
    .execute(&pool)
    .await
    .expect_err("the history is fractional");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    // No fractional history, no objection.
    let rice = seed_product_in_unit(&pool, "Rice", "g").await;
    try_movement(&pool, rice, dec!(2)).await.expect("grams");
    sqlx::query(
        "UPDATE products SET unit_id = (SELECT id FROM product_units WHERE code = 'unit')
         WHERE id = $1",
    )
    .bind(rice)
    .execute(&pool)
    .await
    .expect("whole history can move to a whole unit");
}

#[sqlx::test]
async fn a_product_with_quantity_history_cannot_become_a_service(pool: PgPool) {
    // A completed movement.
    let actor = seed_actor(&pool, "actor").await;
    let delivered = seed_product(&pool, "Delivered").await;
    try_movement(&pool, delivered, dec!(1))
        .await
        .expect("stock");
    let err = sqlx::query("UPDATE products SET kind = 'service' WHERE id = $1")
        .bind(delivered)
        .execute(&pool)
        .await
        .expect_err("the ledger already names it");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    // An open draft line: no movement yet, and it still counts (the symmetry
    // that keeps a draft from becoming unclosable).
    let drafted = seed_product(&pool, "Drafted").await;
    let sale = seed_draft_sale(&pool, actor).await;
    try_sale_item(&pool, sale, drafted, dec!(1))
        .await
        .expect("draft line");
    let err = sqlx::query("UPDATE products SET kind = 'service' WHERE id = $1")
        .bind(drafted)
        .execute(&pool)
        .await
        .expect_err("a draft already sells it");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    // Without history the conversion is fine.
    let untouched = seed_product(&pool, "Untouched").await;
    sqlx::query("UPDATE products SET kind = 'service' WHERE id = $1")
        .bind(untouched)
        .execute(&pool)
        .await
        .expect("a product with no history may become a service");
}

#[sqlx::test]
async fn fractional_min_stock_is_refused_on_a_unit_product(pool: PgPool) {
    let id = Uuid::now_v7();
    let err = sqlx::query(
        "INSERT INTO products (id, kind, name, price, min_stock, max_stock)
         VALUES ($1, 'product', 'Bottle', 100.00, 2.5, 5.0)",
    )
    .bind(id)
    .execute(&pool)
    .await
    .expect_err("2.5 bottles is not a minimum");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    sqlx::query(
        "INSERT INTO products (id, kind, name, price) VALUES ($1, 'product', 'Bottle', 100.00)",
    )
    .bind(id)
    .execute(&pool)
    .await
    .expect("seed bottle");
    let err = sqlx::query("UPDATE products SET min_stock = 2.5, max_stock = 5.0 WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .expect_err("2.5 bottles is not a minimum");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    // The same value is fine where fractions are allowed.
    let flour = seed_product_in_unit(&pool, "Flour", "g").await;
    sqlx::query("UPDATE products SET min_stock = 2.5, max_stock = 5.0 WHERE id = $1")
        .bind(flour)
        .execute(&pool)
        .await
        .expect("2500 g is a whole story");
}

#[sqlx::test]
async fn unit_identity_and_the_fallback_are_protected(pool: PgPool) {
    let err = sqlx::query("UPDATE product_units SET code = 'ud' WHERE code = 'unit'")
        .execute(&pool)
        .await
        .expect_err("the code is fixed at creation");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    let err = sqlx::query("UPDATE product_units SET allows_fractional = true WHERE code = 'unit'")
        .execute(&pool)
        .await
        .expect_err("the flag is fixed at creation");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    // The id is the unit's identity: rewriting it on an unreferenced row would
    // leave the products.unit_id default pointing at nothing.
    let err = sqlx::query("UPDATE product_units SET id = $1 WHERE code = 'g'")
        .bind(Uuid::now_v7())
        .execute(&pool)
        .await
        .expect_err("the id is fixed at creation");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    sqlx::query("UPDATE product_units SET name = 'Unit' WHERE code = 'unit'")
        .execute(&pool)
        .await
        .expect("the name is operator data");

    let err = sqlx::query("DELETE FROM product_units WHERE code = 'unit'")
        .execute(&pool)
        .await
        .expect_err("the fallback default cannot dangle");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    let err = sqlx::query("UPDATE product_units SET is_active = false WHERE code = 'unit'")
        .execute(&pool)
        .await
        .expect_err("new products need the fallback");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    let custom = Uuid::now_v7();
    sqlx::query("INSERT INTO product_units (id, code, name) VALUES ($1, 'dozen', 'Dozen')")
        .bind(custom)
        .execute(&pool)
        .await
        .expect("a unit the shop invents");
    sqlx::query("DELETE FROM product_units WHERE id = $1")
        .bind(custom)
        .execute(&pool)
        .await
        .expect("an unused custom unit can go");
}

#[sqlx::test]
async fn a_quantity_insert_waits_for_a_concurrent_unit_change(pool: PgPool) {
    // READ COMMITTED write skew: without FOR SHARE in the child trigger both
    // transactions read each other's previous state and both commit.
    let flour = seed_product_in_unit(&pool, "Flour", "g").await;

    let mut changer = pool.begin().await.expect("tx changer");
    sqlx::query(
        "UPDATE products SET unit_id = (SELECT id FROM product_units WHERE code = 'unit')
         WHERE id = $1",
    )
    .bind(flour)
    .execute(&mut *changer)
    .await
    .expect("the change itself is legal: no fractional history yet");

    let adjustment = seed_stock_adjustment(&pool).await;
    let mut writer = pool.begin().await.expect("tx writer");
    sqlx::query("SET LOCAL lock_timeout = '200ms'")
        .execute(&mut *writer)
        .await
        .expect("lock_timeout");
    let err = sqlx::query(
        "INSERT INTO stock_movements (id, product_id, reason, quantity, stock_adjustment_id)
         VALUES ($1, $2, 'adjustment', 1.5, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(flour)
    .bind(adjustment)
    .execute(&mut *writer)
    .await
    .expect_err("the writer must wait for the unit change");
    assert_eq!(
        db_error_code(&err).as_deref(),
        Some("55P03"),
        "a lock timeout proves the wait; a statement timeout would not"
    );
    drop(writer);

    changer.commit().await.expect("commit the unit change");

    // Once the change is committed, the same row is refused by the rule.
    let err = try_movement(&pool, flour, dec!(1.5))
        .await
        .expect_err("the unit is whole now");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));
}

#[sqlx::test]
async fn product_units_reactivation_never_collides(pool: PgPool) {
    // The unique indexes carry no `WHERE is_active` filter: an inactive unit
    // still owns its code and name, so reactivating it can never collide
    // with a newer unit that reused them.
    let original = Uuid::now_v7();
    sqlx::query("INSERT INTO product_units (id, code, name) VALUES ($1, 'BOX', 'Box')")
        .bind(original)
        .execute(&pool)
        .await
        .expect("seed unit");
    sqlx::query("UPDATE product_units SET is_active = false WHERE id = $1")
        .bind(original)
        .execute(&pool)
        .await
        .expect("deactivating the unit must succeed");

    let err =
        sqlx::query("INSERT INTO product_units (id, code, name) VALUES ($1, 'box', 'Parcel')")
            .bind(Uuid::now_v7())
            .execute(&pool)
            .await
            .expect_err("an inactive unit still owns its code, case-insensitively");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");
    assert!(
        err.to_string().contains("product_units_code_unique"),
        "unexpected error: {err}"
    );

    let err =
        sqlx::query("INSERT INTO product_units (id, code, name) VALUES ($1, 'parcel', 'BOX')")
            .bind(Uuid::now_v7())
            .execute(&pool)
            .await
            .expect_err("an inactive unit still owns its name, case-insensitively");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");
    assert!(
        err.to_string().contains("product_units_name_unique"),
        "unexpected error: {err}"
    );

    sqlx::query("UPDATE product_units SET is_active = true WHERE id = $1")
        .bind(original)
        .execute(&pool)
        .await
        .expect("reactivating the original unit must succeed");
    let is_active: bool = sqlx::query_scalar("SELECT is_active FROM product_units WHERE id = $1")
        .bind(original)
        .fetch_one(&pool)
        .await
        .expect("query reactivated unit");
    assert!(is_active, "the original unit must be active again");
}

#[sqlx::test]
async fn quantity_trigger_leaves_missing_products_to_the_fk(pool: PgPool) {
    // The quantity trigger's `NOT FOUND` branch returns the row untouched so
    // the foreign key, not a crash and not the quantity rule, rejects a
    // line naming a product that does not exist -- even a fractional one.
    let actor = seed_actor(&pool, "actor").await;
    let carrier = seed_product(&pool, "Carrier").await;
    let customer = seed_customer(&pool, "Alice").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let (completed_sale, completed_sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        carrier,
        dec!(1),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let note = seed_credit_note(&pool, completed_sale, actor).await;
    let draft_sale = seed_draft_sale(&pool, actor).await;
    let (completed_purchase, completed_purchase_item) = seed_completed_purchase_with_item(
        &pool,
        actor,
        supplier,
        carrier,
        dec!(1),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let purchase_return = seed_purchase_return_on(&pool, completed_purchase, actor).await;
    let draft_purchase = seed_draft_purchase(&pool, actor).await;
    let missing = Uuid::now_v7();

    let err = try_sale_item(&pool, draft_sale, missing, dec!(1.5))
        .await
        .expect_err("a missing product must fail the sale line foreign key");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    let err = try_purchase_item(&pool, draft_purchase, missing, dec!(1.5))
        .await
        .expect_err("a missing product must fail the purchase line foreign key");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    let err = try_credit_note_item(
        &pool,
        note,
        completed_sale,
        completed_sale_item,
        missing,
        dec!(1.5),
    )
    .await
    .expect_err("a missing product must fail the credit note line foreign key");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    let err = try_purchase_return_item(
        &pool,
        purchase_return,
        completed_purchase,
        completed_purchase_item,
        missing,
        dec!(1.5),
    )
    .await
    .expect_err("a missing product must fail the purchase return line foreign key");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    let err = try_movement(&pool, missing, dec!(1.5))
        .await
        .expect_err("a missing product must fail the foreign key");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");
}

#[sqlx::test]
async fn journal_entry_cannot_reverse_itself(pool: PgPool) {
    let entry_id = Uuid::now_v7();
    let actor = seed_actor(&pool, "actor").await;
    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by)
         VALUES ($1, 'reversal', $1, $2)",
    )
    .bind(entry_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("self-referencing reversal entry must fail check constraint");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert!(
        err.to_string()
            .contains("journal_entries_not_self_reversal"),
        "unexpected error: {err}"
    );
}

#[sqlx::test]
async fn credit_note_items_enforce_composite_sale_line_keys(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let product_a = seed_product(&pool, "Product A").await;
    let product_b = seed_product(&pool, "Product B").await;
    let customer = seed_customer(&pool, "Alice").await;
    let (sale_a, item_a) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product_a,
        dec!(10),
        dec!(5.00),
        dec!(100.00),
    )
    .await;
    let (sale_b, item_b) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product_b,
        dec!(10),
        dec!(5.00),
        dec!(100.00),
    )
    .await;
    let note = seed_credit_note(&pool, sale_a, actor).await;

    // A line matching the note's sale and the exact sale item succeeds.
    sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(note)
    .bind(sale_a)
    .bind(item_a)
    .bind(product_a)
    .execute(&pool)
    .await
    .expect("a matching sale line must insert");

    // A note from another sale cannot take a line paid through this sale.
    let err = sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(note)
    .bind(sale_b)
    .bind(item_b)
    .bind(product_b)
    .execute(&pool)
    .await
    .expect_err("credit note and item sale mismatch must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    // The sale must match the chosen sale item too.
    let err = sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(note)
    .bind(sale_a)
    .bind(item_b)
    .bind(product_b)
    .execute(&pool)
    .await
    .expect_err("sale item from another sale must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    // The product must be the sale item's product.
    let wrong_product_note = seed_credit_note(&pool, sale_a, actor).await;
    let err = sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(wrong_product_note)
    .bind(sale_a)
    .bind(item_a)
    .bind(product_b)
    .execute(&pool)
    .await
    .expect_err("wrong product for the sale item must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    // A sale item id that does not exist is rejected by the composite FK.
    let err = sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(note)
    .bind(sale_a)
    .bind(Uuid::now_v7())
    .bind(product_a)
    .execute(&pool)
    .await
    .expect_err("non-existent sale item must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    // One note may not name the same sale item twice.
    let err = sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(note)
    .bind(sale_a)
    .bind(item_a)
    .bind(product_a)
    .execute(&pool)
    .await
    .expect_err("duplicate sale item in one credit note must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");
}

#[sqlx::test]
async fn credit_note_items_enforce_price_and_quantity_ceiling(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let product = seed_product(&pool, "Flour").await;
    let customer = seed_customer(&pool, "Alice").await;
    let (sale, sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(10),
        dec!(5.00),
        dec!(100.00),
    )
    .await;

    let mismatch_note = seed_credit_note(&pool, sale, actor).await;
    let err = sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 4.99)",
    )
    .bind(Uuid::now_v7())
    .bind(mismatch_note)
    .bind(sale)
    .bind(sale_item)
    .bind(product)
    .execute(&pool)
    .await
    .expect_err("a mismatched unit_price must be rejected");
    assert!(
        err.to_string().contains("does not match sale item"),
        "unexpected error: {err}"
    );

    // A single note may not credit more than the sale line quantity.
    let too_much_note = seed_credit_note(&pool, sale, actor).await;
    let err = sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 11, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(too_much_note)
    .bind(sale)
    .bind(sale_item)
    .bind(product)
    .execute(&pool)
    .await
    .expect_err("crediting more than the sale line quantity must be rejected");
    assert!(
        err.to_string().contains("exceeds sale item"),
        "unexpected error: {err}"
    );

    // Cumulative credits across two notes are capped by the same ceiling.
    let first_note = seed_credit_note(&pool, sale, actor).await;
    sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 6, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(first_note)
    .bind(sale)
    .bind(sale_item)
    .bind(product)
    .execute(&pool)
    .await
    .expect("a partial credit note must insert");

    let second_note = seed_credit_note(&pool, sale, actor).await;
    let err = sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 5, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(second_note)
    .bind(sale)
    .bind(sale_item)
    .bind(product)
    .execute(&pool)
    .await
    .expect_err("cumulative credits exceeding the sale line must be rejected");
    assert!(
        err.to_string().contains("exceeds sale item"),
        "unexpected error: {err}"
    );

    // Reaching the ceiling exactly still succeeds.
    sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 4, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(second_note)
    .bind(sale)
    .bind(sale_item)
    .bind(product)
    .execute(&pool)
    .await
    .expect("credits reaching the exact sale line quantity must insert");
}

#[sqlx::test]
async fn credit_note_ceiling_is_checked_at_commit_not_insert(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let product = seed_product(&pool, "Flour").await;
    let customer = seed_customer(&pool, "Alice").await;
    let (sale, sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(5),
        dec!(5.00),
        dec!(25.00),
    )
    .await;
    let first_note = seed_credit_note(&pool, sale, actor).await;
    let second_note = seed_credit_note(&pool, sale, actor).await;

    // Both inserts individually fit the quantity-5 sale line; the cumulative
    // ceiling only trips when the deferred constraint trigger fires at COMMIT.
    let mut tx = pool.begin().await.expect("begin tx");
    for (note, quantity) in [(first_note, dec!(3)), (second_note, dec!(3))] {
        sqlx::query(
            "INSERT INTO credit_note_items
                (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
             VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', $6, 5.00)",
        )
        .bind(Uuid::now_v7())
        .bind(note)
        .bind(sale)
        .bind(sale_item)
        .bind(product)
        .bind(quantity)
        .execute(&mut *tx)
        .await
        .expect("each credit note item individually fits the sale line");
    }
    let err = tx
        .commit()
        .await
        .expect_err("cumulative credits exceeding the sale line must fail at COMMIT");
    assert!(
        err.to_string().contains("exceeds sale item"),
        "unexpected error: {err}"
    );
}

#[sqlx::test]
async fn purchase_return_items_enforce_composite_purchase_line_keys(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let product_a = seed_product(&pool, "Product A").await;
    let product_b = seed_product(&pool, "Product B").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let (purchase_a, item_a) = seed_completed_purchase_with_item(
        &pool,
        actor,
        supplier,
        product_a,
        dec!(10),
        dec!(5.00),
        dec!(100.00),
    )
    .await;
    let (purchase_b, item_b) = seed_completed_purchase_with_item(
        &pool,
        actor,
        supplier,
        product_b,
        dec!(10),
        dec!(5.00),
        dec!(100.00),
    )
    .await;
    let ret = seed_purchase_return_on(&pool, purchase_a, actor).await;

    // A line matching the return's purchase and the exact purchase item succeeds.
    sqlx::query(
        "INSERT INTO purchase_return_items
            (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(ret)
    .bind(purchase_a)
    .bind(item_a)
    .bind(product_a)
    .execute(&pool)
    .await
    .expect("a matching purchase line must insert");

    // A return from another purchase cannot take a line paid through this one.
    let err = sqlx::query(
        "INSERT INTO purchase_return_items
            (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(ret)
    .bind(purchase_b)
    .bind(item_b)
    .bind(product_b)
    .execute(&pool)
    .await
    .expect_err("purchase return and item purchase mismatch must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    // The purchase must match the chosen purchase item too.
    let err = sqlx::query(
        "INSERT INTO purchase_return_items
            (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(ret)
    .bind(purchase_a)
    .bind(item_b)
    .bind(product_b)
    .execute(&pool)
    .await
    .expect_err("purchase item from another purchase must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    // The product must be the purchase item's product.
    let wrong_product_return = seed_purchase_return_on(&pool, purchase_a, actor).await;
    let err = sqlx::query(
        "INSERT INTO purchase_return_items
            (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(wrong_product_return)
    .bind(purchase_a)
    .bind(item_a)
    .bind(product_b)
    .execute(&pool)
    .await
    .expect_err("wrong product for the purchase item must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    // A purchase item id that does not exist is rejected by the composite FK.
    let err = sqlx::query(
        "INSERT INTO purchase_return_items
            (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(ret)
    .bind(purchase_a)
    .bind(Uuid::now_v7())
    .bind(product_a)
    .execute(&pool)
    .await
    .expect_err("non-existent purchase item must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    // One return may not name the same purchase item twice.
    let err = sqlx::query(
        "INSERT INTO purchase_return_items
            (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(ret)
    .bind(purchase_a)
    .bind(item_a)
    .bind(product_a)
    .execute(&pool)
    .await
    .expect_err("duplicate purchase item in one return must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");
}

#[sqlx::test]
async fn purchase_return_items_enforce_cost_and_quantity_ceiling(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let product = seed_product(&pool, "Flour").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let (purchase, purchase_item) = seed_completed_purchase_with_item(
        &pool,
        actor,
        supplier,
        product,
        dec!(10),
        dec!(5.00),
        dec!(100.00),
    )
    .await;

    let mismatch_return = seed_purchase_return_on(&pool, purchase, actor).await;
    let err = sqlx::query(
        "INSERT INTO purchase_return_items
            (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 4.99)",
    )
    .bind(Uuid::now_v7())
    .bind(mismatch_return)
    .bind(purchase)
    .bind(purchase_item)
    .bind(product)
    .execute(&pool)
    .await
    .expect_err("a mismatched unit_cost must be rejected");
    assert!(
        err.to_string().contains("does not match purchase item"),
        "unexpected error: {err}"
    );

    // A single return may not exceed the purchase line quantity.
    let too_much_return = seed_purchase_return_on(&pool, purchase, actor).await;
    let err = sqlx::query(
        "INSERT INTO purchase_return_items
            (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 11, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(too_much_return)
    .bind(purchase)
    .bind(purchase_item)
    .bind(product)
    .execute(&pool)
    .await
    .expect_err("returning more than the purchase line quantity must be rejected");
    assert!(
        err.to_string().contains("exceeds purchase item"),
        "unexpected error: {err}"
    );

    // Cumulative returns across two documents share the same ceiling.
    let first_return = seed_purchase_return_on(&pool, purchase, actor).await;
    sqlx::query(
        "INSERT INTO purchase_return_items
            (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 6, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(first_return)
    .bind(purchase)
    .bind(purchase_item)
    .bind(product)
    .execute(&pool)
    .await
    .expect("a partial purchase return must insert");

    let second_return = seed_purchase_return_on(&pool, purchase, actor).await;
    let err = sqlx::query(
        "INSERT INTO purchase_return_items
            (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 5, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(second_return)
    .bind(purchase)
    .bind(purchase_item)
    .bind(product)
    .execute(&pool)
    .await
    .expect_err("cumulative returns exceeding the purchase line must be rejected");
    assert!(
        err.to_string().contains("exceeds purchase item"),
        "unexpected error: {err}"
    );

    // Reaching the ceiling exactly still succeeds.
    sqlx::query(
        "INSERT INTO purchase_return_items
            (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 4, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(second_return)
    .bind(purchase)
    .bind(purchase_item)
    .bind(product)
    .execute(&pool)
    .await
    .expect("returns reaching the exact purchase line quantity must insert");
}

#[sqlx::test]
async fn purchase_return_ceiling_is_checked_at_commit_not_insert(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let product = seed_product(&pool, "Flour").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let (purchase, purchase_item) = seed_completed_purchase_with_item(
        &pool,
        actor,
        supplier,
        product,
        dec!(5),
        dec!(5.00),
        dec!(25.00),
    )
    .await;
    let first_return = seed_purchase_return_on(&pool, purchase, actor).await;
    let second_return = seed_purchase_return_on(&pool, purchase, actor).await;

    // Both inserts individually fit the quantity-5 purchase line; the cumulative
    // ceiling only trips when the deferred constraint trigger fires at COMMIT.
    let mut tx = pool.begin().await.expect("begin tx");
    for (ret, quantity) in [(first_return, dec!(3)), (second_return, dec!(3))] {
        sqlx::query(
            "INSERT INTO purchase_return_items
                (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
             VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', $6, 5.00)",
        )
        .bind(Uuid::now_v7())
        .bind(ret)
        .bind(purchase)
        .bind(purchase_item)
        .bind(product)
        .bind(quantity)
        .execute(&mut *tx)
        .await
        .expect("each purchase return item individually fits the purchase line");
    }
    let err = tx
        .commit()
        .await
        .expect_err("cumulative returns exceeding the purchase line must fail at COMMIT");
    assert!(
        err.to_string().contains("exceeds purchase item"),
        "unexpected error: {err}"
    );
}

#[derive(Clone, Copy, Default)]
struct EntrySource {
    sale_id: Option<Uuid>,
    purchase_id: Option<Uuid>,
    credit_note_id: Option<Uuid>,
    purchase_return_id: Option<Uuid>,
    reverses_entry_id: Option<Uuid>,
}

impl EntrySource {
    fn sale(id: Uuid) -> Self {
        Self {
            sale_id: Some(id),
            ..Self::default()
        }
    }

    fn purchase(id: Uuid) -> Self {
        Self {
            purchase_id: Some(id),
            ..Self::default()
        }
    }

    fn credit_note(id: Uuid) -> Self {
        Self {
            credit_note_id: Some(id),
            ..Self::default()
        }
    }

    fn purchase_return(id: Uuid) -> Self {
        Self {
            purchase_return_id: Some(id),
            ..Self::default()
        }
    }
}

async fn try_insert_entry_header(
    pool: &PgPool,
    entry_type: JournalEntryType,
    source: EntrySource,
    actor: Uuid,
) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
    sqlx::query(
        "INSERT INTO journal_entries
            (id, entry_type, sale_id, purchase_id, credit_note_id, purchase_return_id,
             reverses_entry_id, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(Uuid::now_v7())
    .bind(entry_type)
    .bind(source.sale_id)
    .bind(source.purchase_id)
    .bind(source.credit_note_id)
    .bind(source.purchase_return_id)
    .bind(source.reverses_entry_id)
    .bind(actor)
    .execute(pool)
    .await
}

async fn seed_balanced_entry(
    pool: &PgPool,
    entry_type: JournalEntryType,
    source: EntrySource,
    actor: Uuid,
    ar_account: Uuid,
    revenue_account: Uuid,
) -> Uuid {
    let entry_id = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin balanced entry");
    sqlx::query(
        "INSERT INTO journal_entries
            (id, entry_type, sale_id, purchase_id, credit_note_id, purchase_return_id,
             reverses_entry_id, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(entry_id)
    .bind(entry_type)
    .bind(source.sale_id)
    .bind(source.purchase_id)
    .bind(source.credit_note_id)
    .bind(source.purchase_return_id)
    .bind(source.reverses_entry_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert balanced entry header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $4, 'charge', 10.00, 0.00),
           ($2, $3, 2, $5, 'revenue_leg', 0.00, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(entry_id)
    .bind(ar_account)
    .bind(revenue_account)
    .execute(&mut *tx)
    .await
    .expect("insert balanced entry lines");
    tx.commit().await.expect("commit balanced entry");
    entry_id
}

#[sqlx::test]
async fn journal_entries_enforce_typed_document_sources(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let product = seed_product(&pool, "Flour").await;
    let customer = seed_customer(&pool, "Alice").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let (sale, _) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(10),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let note = seed_credit_note(&pool, sale, actor).await;
    let (purchase, _) = seed_completed_purchase_with_item(
        &pool,
        actor,
        supplier,
        product,
        dec!(10),
        dec!(5.00),
        dec!(50.00),
    )
    .await;
    let purchase_return = seed_purchase_return_on(&pool, purchase, actor).await;
    let ar_account = seed_ledger_account(&pool, "customer_ar", "debit").await;
    let revenue_account = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();

    // More than one non-null source FK is rejected by the single-source CHECK.
    for (entry_type, source) in [
        (
            JournalEntryType::SaleCompletion,
            EntrySource {
                sale_id: Some(sale),
                purchase_id: Some(purchase),
                ..EntrySource::default()
            },
        ),
        (
            JournalEntryType::CreditNote,
            EntrySource {
                credit_note_id: Some(note),
                purchase_return_id: Some(purchase_return),
                ..EntrySource::default()
            },
        ),
    ] {
        let err = try_insert_entry_header(&pool, entry_type, source, actor)
            .await
            .expect_err("multiple document source FKs must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("journal_entries_single_source"),
            "{err}"
        );
    }

    // Missing or mismatched document FKs are rejected for every document type.
    for (entry_type, source) in [
        (JournalEntryType::SaleCompletion, EntrySource::default()),
        (JournalEntryType::PurchaseCompletion, EntrySource::default()),
        (JournalEntryType::CreditNote, EntrySource::default()),
        (JournalEntryType::PurchaseReturn, EntrySource::default()),
        (
            JournalEntryType::SaleCompletion,
            EntrySource::purchase(purchase),
        ),
        (
            JournalEntryType::PurchaseCompletion,
            EntrySource::sale(sale),
        ),
        (JournalEntryType::CreditNote, EntrySource::sale(sale)),
        (
            JournalEntryType::PurchaseReturn,
            EntrySource::purchase(purchase),
        ),
    ] {
        let err = try_insert_entry_header(&pool, entry_type, source, actor)
            .await
            .expect_err("missing or mismatched document source must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("journal_entries_source_matches_type"),
            "{err}"
        );
    }

    // Non-document entry types require all four source FKs to be NULL.
    let reversal_target = seed_balanced_entry(
        &pool,
        JournalEntryType::Expense,
        EntrySource::default(),
        actor,
        ar_account,
        revenue_account,
    )
    .await;
    let fk_sources = [
        EntrySource::sale(sale),
        EntrySource::purchase(purchase),
        EntrySource::credit_note(note),
        EntrySource::purchase_return(purchase_return),
    ];
    for entry_type in [
        JournalEntryType::Receipt,
        JournalEntryType::Payment,
        JournalEntryType::CreditRefund,
        JournalEntryType::Expense,
        JournalEntryType::WalletAdjustment,
    ] {
        for source in fk_sources {
            let err = try_insert_entry_header(&pool, entry_type, source, actor)
                .await
                .expect_err("non-document entry type must not carry a source FK");
            assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
            assert_eq!(
                db_error_constraint(&err).as_deref(),
                Some("journal_entries_source_matches_type"),
                "{err}"
            );
        }
    }
    for source in fk_sources {
        let reversal_source = EntrySource {
            reverses_entry_id: Some(reversal_target),
            ..source
        };
        let err =
            try_insert_entry_header(&pool, JournalEntryType::Reversal, reversal_source, actor)
                .await
                .expect_err("reversal entry must not carry a source FK");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("journal_entries_source_matches_type"),
            "{err}"
        );
    }
}

#[sqlx::test]
async fn journal_entries_one_per_document_unique_indexes(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let product = seed_product(&pool, "Flour").await;
    let customer = seed_customer(&pool, "Alice").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let (sale, _) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(10),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let note = seed_credit_note(&pool, sale, actor).await;
    let (purchase, _) = seed_completed_purchase_with_item(
        &pool,
        actor,
        supplier,
        product,
        dec!(10),
        dec!(5.00),
        dec!(50.00),
    )
    .await;
    let purchase_return = seed_purchase_return_on(&pool, purchase, actor).await;
    let ar_account = seed_ledger_account(&pool, "customer_ar", "debit").await;
    let revenue_account = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();

    for (entry_type, source, index) in [
        (
            JournalEntryType::SaleCompletion,
            EntrySource::sale(sale),
            "journal_entries_one_per_sale",
        ),
        (
            JournalEntryType::PurchaseCompletion,
            EntrySource::purchase(purchase),
            "journal_entries_one_per_purchase",
        ),
        (
            JournalEntryType::CreditNote,
            EntrySource::credit_note(note),
            "journal_entries_one_per_credit_note",
        ),
        (
            JournalEntryType::PurchaseReturn,
            EntrySource::purchase_return(purchase_return),
            "journal_entries_one_per_purchase_return",
        ),
    ] {
        seed_balanced_entry(
            &pool,
            entry_type,
            source,
            actor,
            ar_account,
            revenue_account,
        )
        .await;
        let err = try_insert_entry_header(&pool, entry_type, source, actor)
            .await
            .expect_err("a second journal entry for the same document must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some(index),
            "{index}: {err}"
        );
    }
}

#[sqlx::test]
async fn journal_entries_document_fks_reject_unknown_ids_and_block_deletes(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let unknown = Uuid::now_v7();
    let ar_account = seed_ledger_account(&pool, "customer_ar", "debit").await;
    let revenue_account = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();

    for (entry_type, source, constraint) in [
        (
            JournalEntryType::SaleCompletion,
            EntrySource::sale(unknown),
            "journal_entries_sale_id_fkey",
        ),
        (
            JournalEntryType::PurchaseCompletion,
            EntrySource::purchase(unknown),
            "journal_entries_purchase_id_fkey",
        ),
        (
            JournalEntryType::CreditNote,
            EntrySource::credit_note(unknown),
            "journal_entries_credit_note_id_fkey",
        ),
        (
            JournalEntryType::PurchaseReturn,
            EntrySource::purchase_return(unknown),
            "journal_entries_purchase_return_id_fkey",
        ),
    ] {
        let err = try_insert_entry_header(&pool, entry_type, source, actor)
            .await
            .expect_err("unknown document id must be rejected by its FK");
        assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some(constraint),
            "{constraint}: {err}"
        );
    }

    // Draft documents are deletable by their own triggers, so a referenced
    // draft isolates the ON DELETE RESTRICT foreign key.
    let draft_sale = seed_draft_sale(&pool, actor).await;
    seed_balanced_entry(
        &pool,
        JournalEntryType::SaleCompletion,
        EntrySource::sale(draft_sale),
        actor,
        ar_account,
        revenue_account,
    )
    .await;
    let err = sqlx::query("DELETE FROM sales WHERE id = $1")
        .bind(draft_sale)
        .execute(&pool)
        .await
        .expect_err("deleting a referenced sale must be blocked");
    assert_eq!(db_error_code(&err).as_deref(), Some("23001"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("journal_entries_sale_id_fkey"),
        "{err}"
    );
    let sale_exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM sales WHERE id = $1)")
        .bind(draft_sale)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(sale_exists, "draft sale must remain after rejected delete");

    let draft_purchase = seed_draft_purchase(&pool, actor).await;
    seed_balanced_entry(
        &pool,
        JournalEntryType::PurchaseCompletion,
        EntrySource::purchase(draft_purchase),
        actor,
        ar_account,
        revenue_account,
    )
    .await;
    let err = sqlx::query("DELETE FROM purchases WHERE id = $1")
        .bind(draft_purchase)
        .execute(&pool)
        .await
        .expect_err("deleting a referenced purchase must be blocked");
    assert_eq!(db_error_code(&err).as_deref(), Some("23001"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("journal_entries_purchase_id_fkey"),
        "{err}"
    );
    let purchase_exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM purchases WHERE id = $1)")
            .bind(draft_purchase)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        purchase_exists,
        "draft purchase must remain after rejected delete"
    );

    // Credit notes and purchase returns are append-only; deleting a referenced
    // one is blocked and must leave the row in place.
    let document_actor = seed_actor(&pool, "document-actor").await;
    let product = seed_product(&pool, "Flour").await;
    let customer = seed_customer(&pool, "Alice").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let (sale, _) = seed_completed_sale_with_item(
        &pool,
        document_actor,
        customer,
        product,
        dec!(10),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let note = seed_credit_note(&pool, sale, actor).await;
    let (purchase, _) = seed_completed_purchase_with_item(
        &pool,
        document_actor,
        supplier,
        product,
        dec!(10),
        dec!(5.00),
        dec!(50.00),
    )
    .await;
    let purchase_return = seed_purchase_return_on(&pool, purchase, actor).await;
    seed_balanced_entry(
        &pool,
        JournalEntryType::CreditNote,
        EntrySource::credit_note(note),
        actor,
        ar_account,
        revenue_account,
    )
    .await;
    seed_balanced_entry(
        &pool,
        JournalEntryType::PurchaseReturn,
        EntrySource::purchase_return(purchase_return),
        actor,
        ar_account,
        revenue_account,
    )
    .await;

    for (table, delete_sql, exists_sql, id) in [
        (
            "credit_notes",
            "DELETE FROM credit_notes WHERE id = $1",
            "SELECT EXISTS (SELECT 1 FROM credit_notes WHERE id = $1)",
            note,
        ),
        (
            "purchase_returns",
            "DELETE FROM purchase_returns WHERE id = $1",
            "SELECT EXISTS (SELECT 1 FROM purchase_returns WHERE id = $1)",
            purchase_return,
        ),
    ] {
        let err = sqlx::query(delete_sql)
            .bind(id)
            .execute(&pool)
            .await
            .expect_err("deleting a referenced document must be blocked");
        assert!(db_error_code(&err).is_some(), "{table}: {err}");
        let exists: bool = sqlx::query_scalar(exists_sql)
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(exists, "{table} must remain after rejected delete");
    }
}

#[sqlx::test]
async fn stock_movements_enforce_typed_document_sources(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let product = seed_product(&pool, "Flour").await;
    let customer = seed_customer(&pool, "Alice").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let (sale, _) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(10),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let note = seed_credit_note(&pool, sale, actor).await;
    let (purchase, _) = seed_completed_purchase_with_item(
        &pool,
        actor,
        supplier,
        product,
        dec!(10),
        dec!(5.00),
        dec!(50.00),
    )
    .await;
    let purchase_return = seed_purchase_return_on(&pool, purchase, actor).await;

    // Document-backed movements accept only their matching FK.
    for (reason, source) in [
        ("sale", MovementSource::sale(sale)),
        ("purchase", MovementSource::purchase(purchase)),
        ("return", MovementSource::credit_note(note)),
        (
            "purchase_return",
            MovementSource::purchase_return(purchase_return),
        ),
    ] {
        try_sourced_movement(&pool, product, reason, source)
            .await
            .unwrap_or_else(|err| {
                panic!("document-backed {reason} movement must be accepted: {err}")
            });
    }

    // More than one non-null source FK is rejected by the single-source CHECK.
    let multi_source: [(&str, MovementSource); 2] = [
        (
            "return",
            MovementSource {
                sale_id: Some(sale),
                credit_note_id: Some(note),
                ..MovementSource::default()
            },
        ),
        (
            "purchase_return",
            MovementSource {
                purchase_id: Some(purchase),
                purchase_return_id: Some(purchase_return),
                ..MovementSource::default()
            },
        ),
    ];
    for (reason, source) in multi_source {
        let err = try_sourced_movement(&pool, product, reason, source)
            .await
            .expect_err("multiple document source FKs must be rejected");
        assert_eq!(
            db_error_code(&err).as_deref(),
            Some("23514"),
            "{reason}: {err}"
        );
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("stock_movements_single_source"),
            "{reason}: {err}"
        );
    }

    // Reason and source FK must agree; these reasons are outside the
    // require-document-source constraint, so only `source_matches_reason` fires.
    let mismatches: [(&str, MovementSource); 4] = [
        ("return", MovementSource::default()),
        ("purchase_return", MovementSource::default()),
        ("credit_note_reversal", MovementSource::default()),
        ("purchase_return_reversal", MovementSource::default()),
    ];
    for (reason, source) in mismatches {
        let err = try_sourced_movement(&pool, product, reason, source)
            .await
            .expect_err("reason and source FK mismatch must be rejected");
        assert_eq!(
            db_error_code(&err).as_deref(),
            Some("23514"),
            "{reason}: {err}"
        );
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("stock_movements_source_matches_reason"),
            "{reason}: {err}"
        );
    }

    // Only the document-backed inserts above exist.
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM stock_movements")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 4);
}

#[sqlx::test]
async fn stock_movements_require_document_source_rejects_sourceless_inserts(pool: PgPool) {
    let actor = seed_actor(&pool, "require-source-actor").await;
    let product = seed_product(&pool, "Flour").await;

    for reason in ["sale", "purchase", "adjustment", "loss"] {
        let err = sqlx::query(
            "INSERT INTO stock_movements (id, product_id, reason, quantity, created_by)
             VALUES ($1, $2, $3::movement_reason, 1, $4)",
        )
        .bind(Uuid::now_v7())
        .bind(product)
        .bind(reason)
        .bind(actor)
        .execute(&pool)
        .await
        .expect_err("sourceless movement must be rejected");
        assert_eq!(
            db_error_code(&err).as_deref(),
            Some("23514"),
            "{reason}: {err}"
        );
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("stock_movements_require_document_source"),
            "{reason}: {err}"
        );
    }
}

#[sqlx::test]
async fn stock_movements_document_fks_reject_unknown_ids_and_block_deletes(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let product = seed_product(&pool, "Flour").await;
    let customer = seed_customer(&pool, "Alice").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let (sale, _) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(10),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let note = seed_credit_note(&pool, sale, actor).await;
    let (purchase, _) = seed_completed_purchase_with_item(
        &pool,
        actor,
        supplier,
        product,
        dec!(10),
        dec!(5.00),
        dec!(50.00),
    )
    .await;
    let purchase_return = seed_purchase_return_on(&pool, purchase, actor).await;
    let unknown = Uuid::now_v7();

    for (reason, constraint, source) in [
        (
            "sale",
            "stock_movements_sale_id_fkey",
            MovementSource::sale(unknown),
        ),
        (
            "purchase",
            "stock_movements_purchase_id_fkey",
            MovementSource::purchase(unknown),
        ),
        (
            "return",
            "stock_movements_credit_note_id_fkey",
            MovementSource::credit_note(unknown),
        ),
        (
            "purchase_return",
            "stock_movements_purchase_return_id_fkey",
            MovementSource::purchase_return(unknown),
        ),
    ] {
        let err = try_sourced_movement(&pool, product, reason, source)
            .await
            .expect_err("unknown document id must be rejected by its FK");
        assert_eq!(
            db_error_code(&err).as_deref(),
            Some("23503"),
            "{reason}: {err}"
        );
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some(constraint),
            "{reason}: {err}"
        );
    }

    // Valid document-backed rows for deletion probes.
    for (reason, source) in [
        ("sale", MovementSource::sale(sale)),
        ("purchase", MovementSource::purchase(purchase)),
        ("return", MovementSource::credit_note(note)),
        (
            "purchase_return",
            MovementSource::purchase_return(purchase_return),
        ),
    ] {
        try_sourced_movement(&pool, product, reason, source)
            .await
            .expect("valid document-backed movement must insert");
    }

    // Document tables are append-only and the FKs are ON DELETE RESTRICT, so
    // deleting any referenced document must fail and leave the row in place.
    let delete_probes: [(&str, &str, &str, Uuid); 4] = [
        (
            "sales",
            "DELETE FROM sales WHERE id = $1",
            "SELECT EXISTS (SELECT 1 FROM sales WHERE id = $1)",
            sale,
        ),
        (
            "purchases",
            "DELETE FROM purchases WHERE id = $1",
            "SELECT EXISTS (SELECT 1 FROM purchases WHERE id = $1)",
            purchase,
        ),
        (
            "credit_notes",
            "DELETE FROM credit_notes WHERE id = $1",
            "SELECT EXISTS (SELECT 1 FROM credit_notes WHERE id = $1)",
            note,
        ),
        (
            "purchase_returns",
            "DELETE FROM purchase_returns WHERE id = $1",
            "SELECT EXISTS (SELECT 1 FROM purchase_returns WHERE id = $1)",
            purchase_return,
        ),
    ];
    for (table, delete_sql, exists_sql, id) in delete_probes {
        let err = sqlx::query(delete_sql)
            .bind(id)
            .execute(&pool)
            .await
            .expect_err("deleting a referenced document must be blocked");
        assert!(db_error_code(&err).is_some(), "{table}: {err}");
        let exists: bool = sqlx::query_scalar(exists_sql)
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(exists, "{table} must remain after rejected delete");
    }
}

#[sqlx::test]
async fn actor_columns_reject_unknown_users(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let unknown = Uuid::now_v7();
    let product = seed_product(&pool, "Flour").await;
    let customer = seed_customer(&pool, "Alice").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let sale = seed_completed_sale(&pool, actor, customer).await;
    let (purchase, _) = seed_completed_purchase_with_item(
        &pool,
        actor,
        supplier,
        product,
        dec!(1),
        dec!(5.00),
        dec!(10.00),
    )
    .await;

    let err = sqlx::query("INSERT INTO sales (id, created_by) VALUES ($1, $2)")
        .bind(Uuid::now_v7())
        .bind(unknown)
        .execute(&pool)
        .await
        .expect_err("sales.created_by must reference an existing user");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    let err = sqlx::query("INSERT INTO sales (id, created_by, completed_by) VALUES ($1, $2, $3)")
        .bind(Uuid::now_v7())
        .bind(actor)
        .bind(unknown)
        .execute(&pool)
        .await
        .expect_err("sales.completed_by must reference an existing user");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    let err = sqlx::query("INSERT INTO purchases (id, created_by) VALUES ($1, $2)")
        .bind(Uuid::now_v7())
        .bind(unknown)
        .execute(&pool)
        .await
        .expect_err("purchases.created_by must reference an existing user");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    let err =
        sqlx::query("INSERT INTO purchases (id, created_by, completed_by) VALUES ($1, $2, $3)")
            .bind(Uuid::now_v7())
            .bind(actor)
            .bind(unknown)
            .execute(&pool)
            .await
            .expect_err("purchases.completed_by must reference an existing user");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    let err = sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, created_by) VALUES ($1, $2, 0.00, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(sale)
    .bind(unknown)
    .execute(&pool)
    .await
    .expect_err("credit_notes.created_by must reference an existing user");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    let err = sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, created_by)
         VALUES ($1, $2, 0.00, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(purchase)
    .bind(unknown)
    .execute(&pool)
    .await
    .expect_err("purchase_returns.created_by must reference an existing user");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    let err = sqlx::query(
        "INSERT INTO stock_movements (id, product_id, reason, quantity, purchase_id, created_by)
         VALUES ($1, $2, 'purchase', 1, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(product)
    .bind(purchase)
    .bind(unknown)
    .execute(&pool)
    .await
    .expect_err("stock_movements.created_by must reference an existing user");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'expense', $2)",
    )
    .bind(Uuid::now_v7())
    .bind(unknown)
    .execute(&pool)
    .await
    .expect_err("journal_entries.created_by must reference an existing user");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");
}

#[sqlx::test]
async fn referenced_users_cannot_be_deleted(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let product = seed_product(&pool, "Flour").await;
    let customer = seed_customer(&pool, "Alice").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let sale = seed_completed_sale(&pool, actor, customer).await;
    let (purchase, _) = seed_completed_purchase_with_item(
        &pool,
        actor,
        supplier,
        product,
        dec!(1),
        dec!(5.00),
        dec!(10.00),
    )
    .await;
    let ar_account = seed_ledger_account(&pool, "customer_ar", "debit").await;
    let revenue_account = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();

    for column in [
        "sales.created_by",
        "sales.completed_by",
        "purchases.created_by",
        "purchases.completed_by",
        "credit_notes.created_by",
        "purchase_returns.created_by",
        "stock_movements.created_by",
        "journal_entries.created_by",
    ] {
        let target = seed_actor(&pool, "target").await;
        match column {
            "sales.created_by" => {
                sqlx::query("INSERT INTO sales (id, created_by) VALUES ($1, $2)")
                    .bind(Uuid::now_v7())
                    .bind(target)
                    .execute(&pool)
                    .await
                    .expect("seed sale by target actor");
            }
            "sales.completed_by" => {
                sqlx::query("INSERT INTO sales (id, created_by, completed_by) VALUES ($1, $2, $3)")
                    .bind(Uuid::now_v7())
                    .bind(actor)
                    .bind(target)
                    .execute(&pool)
                    .await
                    .expect("seed sale completed by target actor");
            }
            "purchases.created_by" => {
                sqlx::query("INSERT INTO purchases (id, created_by) VALUES ($1, $2)")
                    .bind(Uuid::now_v7())
                    .bind(target)
                    .execute(&pool)
                    .await
                    .expect("seed purchase by target actor");
            }
            "purchases.completed_by" => {
                sqlx::query(
                    "INSERT INTO purchases (id, created_by, completed_by) VALUES ($1, $2, $3)",
                )
                .bind(Uuid::now_v7())
                .bind(actor)
                .bind(target)
                .execute(&pool)
                .await
                .expect("seed purchase completed by target actor");
            }
            "credit_notes.created_by" => {
                sqlx::query(
                    "INSERT INTO credit_notes (id, sale_id, total, created_by)
                     VALUES ($1, $2, 0.00, $3)",
                )
                .bind(Uuid::now_v7())
                .bind(sale)
                .bind(target)
                .execute(&pool)
                .await
                .expect("seed credit note by target actor");
            }
            "purchase_returns.created_by" => {
                sqlx::query(
                    "INSERT INTO purchase_returns (id, purchase_id, total, created_by)
                     VALUES ($1, $2, 0.00, $3)",
                )
                .bind(Uuid::now_v7())
                .bind(purchase)
                .bind(target)
                .execute(&pool)
                .await
                .expect("seed purchase return by target actor");
            }
            "stock_movements.created_by" => {
                sqlx::query(
                    "INSERT INTO stock_movements (id, product_id, reason, quantity, purchase_id, created_by)
                     VALUES ($1, $2, 'purchase', 1, $3, $4)",
                )
                .bind(Uuid::now_v7())
                .bind(product)
                .bind(purchase)
                .bind(target)
                .execute(&pool)
                .await
                .expect("seed stock movement by target actor");
            }
            "journal_entries.created_by" => {
                let entry_id = Uuid::now_v7();
                let mut tx = pool.begin().await.expect("begin journal entry tx");
                sqlx::query(
                    "INSERT INTO journal_entries (id, entry_type, created_by)
                     VALUES ($1, 'expense', $2)",
                )
                .bind(entry_id)
                .bind(target)
                .execute(&mut *tx)
                .await
                .expect("seed journal entry by target actor");
                sqlx::query(
                    "INSERT INTO journal_lines
                        (id, entry_id, line_no, account_id, line_kind, debit, credit)
                     VALUES
                       ($1, $3, 1, $4, 'charge',      1.00, 0.00),
                       ($2, $3, 2, $5, 'revenue_leg', 0.00, 1.00)",
                )
                .bind(Uuid::now_v7())
                .bind(Uuid::now_v7())
                .bind(entry_id)
                .bind(ar_account)
                .bind(revenue_account)
                .execute(&mut *tx)
                .await
                .expect("seed journal lines");
                tx.commit().await.expect("commit balanced journal entry");
            }
            other => panic!("unhandled actor column {other}"),
        }

        let err = sqlx::query("DELETE FROM users WHERE id = $1")
            .bind(target)
            .execute(&pool)
            .await
            .expect_err(&format!(
                "deleting a user referenced by {column} must be blocked"
            ));
        assert_eq!(
            db_error_code(&err).as_deref(),
            Some("23001"),
            "{column}: {err}"
        );
    }
}

/// The sale snapshot columns are guarded at the database layer: a customer
/// tax ID snapshot needs its customer, and the line snapshots cannot be blank.
#[sqlx::test]
async fn sale_snapshot_checks_reject_dangling_and_blank_values(pool: PgPool) {
    let actor = seed_actor(&pool, "snapshot-actor").await;
    let customer = seed_customer(&pool, "Snapshot Customer").await;
    let product = seed_product(&pool, "Snapshot Product").await;

    // 1. sales_customer_tax_id_needs_its_customer: a tax-ID snapshot on an
    //    anonymous sale is refused.
    let err = sqlx::query(
        "INSERT INTO sales (id, created_by, customer_tax_id)
         VALUES ($1, $2, 'TAX-1')",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("customer_tax_id without customer_id must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("sales_customer_tax_id_needs_its_customer"),
        "{err}"
    );

    // 2. sales_customer_tax_id_not_blank: blank tax IDs are refused even when
    //    the customer is attached, while a non-blank one is accepted.
    for blank in ["", "   "] {
        let err = sqlx::query(
            "INSERT INTO sales (id, created_by, customer_id, customer_tax_id)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(Uuid::now_v7())
        .bind(actor)
        .bind(customer)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank sales.customer_tax_id must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("sales_customer_tax_id_not_blank"),
            "{err}"
        );
    }
    let valid_sale = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sales (id, status, doc_number, total, completed_at, created_by, customer_id, customer_tax_id)
         VALUES ($1, 'completed', nextval('public.sales_doc_number_seq'), 0, now(), $2, $3, 'TAX-1')",
    )
    .bind(valid_sale)
    .bind(actor)
    .bind(customer)
    .execute(&pool)
    .await
    .expect("non-blank customer_tax_id with its customer must be accepted");

    // 3. sale_items snapshot not-blank checks reject empty and whitespace-only
    //    values, while a NULL sku is allowed.
    let sale = seed_draft_sale(&pool, actor).await;
    for blank in ["", "   "] {
        let err = sqlx::query(
            "INSERT INTO sale_items
                (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
             VALUES ($1, $2, $3, $4, NULL, 'unit', 1, 10.00)",
        )
        .bind(Uuid::now_v7())
        .bind(sale)
        .bind(product)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank sale_items.product_name must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("sale_items_product_name_not_blank"),
            "{err}"
        );

        let err = sqlx::query(
            "INSERT INTO sale_items
                (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
             VALUES ($1, $2, $3, 'Product', $4, 'unit', 1, 10.00)",
        )
        .bind(Uuid::now_v7())
        .bind(sale)
        .bind(product)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank sale_items.sku must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("sale_items_sku_not_blank"),
            "{err}"
        );

        let err = sqlx::query(
            "INSERT INTO sale_items
                (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
             VALUES ($1, $2, $3, 'Product', NULL, $4, 1, 10.00)",
        )
        .bind(Uuid::now_v7())
        .bind(sale)
        .bind(product)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank sale_items.unit_code must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("sale_items_unit_code_not_blank"),
            "{err}"
        );
    }

    sqlx::query(
        "INSERT INTO sale_items
            (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 1, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(sale)
    .bind(product)
    .execute(&pool)
    .await
    .expect("a sale item with NULL sku and non-blank snapshot text must be accepted");
}

/// The purchase snapshot columns are guarded at the database layer: a supplier
/// tax ID snapshot needs its supplier, and the line snapshots cannot be blank.
#[sqlx::test]
async fn purchase_snapshot_checks_reject_dangling_and_blank_values(pool: PgPool) {
    let actor = seed_actor(&pool, "purchase-snapshot-actor").await;
    let supplier = seed_supplier(&pool, "Snapshot Supplier").await;
    let product = seed_product(&pool, "Snapshot Product").await;

    // 1. purchases_supplier_tax_id_needs_its_supplier: a tax-ID snapshot
    //    without its supplier is refused.
    let err = sqlx::query(
        "INSERT INTO purchases (id, created_by, supplier_tax_id)
         VALUES ($1, $2, 'TAX-1')",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("supplier_tax_id without supplier_id must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("purchases_supplier_tax_id_needs_its_supplier"),
        "{err}"
    );

    // 2. purchases_supplier_tax_id_not_blank: blank tax IDs are refused even
    //    when the supplier is attached, while a non-blank one is accepted.
    for blank in ["", "   "] {
        let err = sqlx::query(
            "INSERT INTO purchases (id, created_by, supplier_id, supplier_tax_id)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(Uuid::now_v7())
        .bind(actor)
        .bind(supplier)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank purchases.supplier_tax_id must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("purchases_supplier_tax_id_not_blank"),
            "{err}"
        );
    }
    sqlx::query(
        "INSERT INTO purchases (id, status, doc_number, total, completed_at, created_by, supplier_id, supplier_name, supplier_tax_id)
         VALUES ($1, 'completed', nextval('public.purchases_doc_number_seq'), 0, now(), $2, $3, 'Snapshot Supplier', 'TAX-1')",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .bind(supplier)
    .execute(&pool)
    .await
    .expect("non-blank supplier_tax_id with its supplier must be accepted");

    // 3. purchase_items snapshot not-blank checks reject empty and
    //    whitespace-only values, while a NULL sku is allowed.
    let purchase = seed_draft_purchase(&pool, actor).await;
    for blank in ["", "   "] {
        let err = sqlx::query(
            "INSERT INTO purchase_items
                (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
             VALUES ($1, $2, $3, $4, NULL, 'unit', 1, 10.00)",
        )
        .bind(Uuid::now_v7())
        .bind(purchase)
        .bind(product)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank purchase_items.product_name must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("purchase_items_product_name_not_blank"),
            "{err}"
        );

        let err = sqlx::query(
            "INSERT INTO purchase_items
                (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
             VALUES ($1, $2, $3, 'Product', $4, 'unit', 1, 10.00)",
        )
        .bind(Uuid::now_v7())
        .bind(purchase)
        .bind(product)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank purchase_items.sku must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("purchase_items_sku_not_blank"),
            "{err}"
        );

        let err = sqlx::query(
            "INSERT INTO purchase_items
                (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
             VALUES ($1, $2, $3, 'Product', NULL, $4, 1, 10.00)",
        )
        .bind(Uuid::now_v7())
        .bind(purchase)
        .bind(product)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank purchase_items.unit_code must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("purchase_items_unit_code_not_blank"),
            "{err}"
        );
    }

    sqlx::query(
        "INSERT INTO purchase_items
            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 1, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(purchase)
    .bind(product)
    .execute(&pool)
    .await
    .expect("a purchase item with NULL sku and non-blank snapshot text must be accepted");
}

/// The return-line snapshot columns are guarded at the database layer: blank
/// product names, SKUs and unit codes are refused on both return item tables
/// while a NULL SKU stays accepted.
#[sqlx::test]
async fn return_snapshot_checks_reject_blank_values(pool: PgPool) {
    let actor = seed_actor(&pool, "return-snapshot-actor").await;
    let product = seed_product(&pool, "Snapshot Product").await;
    let customer = seed_customer(&pool, "Snapshot Customer").await;
    let supplier = seed_supplier(&pool, "Snapshot Supplier").await;
    let (sale, sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(10),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let note = seed_credit_note(&pool, sale, actor).await;
    let (purchase, purchase_item) = seed_completed_purchase_with_item(
        &pool,
        actor,
        supplier,
        product,
        dec!(10),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let purchase_return = seed_purchase_return_on(&pool, purchase, actor).await;

    for blank in ["", "   "] {
        let err = sqlx::query(
            "INSERT INTO credit_note_items
                (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
             VALUES ($1, $2, $3, $4, $5, $6, NULL, 'unit', 1, 10.00)",
        )
        .bind(Uuid::now_v7())
        .bind(note)
        .bind(sale)
        .bind(sale_item)
        .bind(product)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank credit_note_items.product_name must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("credit_note_items_product_name_not_blank"),
            "{err}"
        );

        let err = sqlx::query(
            "INSERT INTO credit_note_items
                (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
             VALUES ($1, $2, $3, $4, $5, 'Product', $6, 'unit', 1, 10.00)",
        )
        .bind(Uuid::now_v7())
        .bind(note)
        .bind(sale)
        .bind(sale_item)
        .bind(product)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank credit_note_items.sku must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("credit_note_items_sku_not_blank"),
            "{err}"
        );

        let err = sqlx::query(
            "INSERT INTO credit_note_items
                (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
             VALUES ($1, $2, $3, $4, $5, 'Product', NULL, $6, 1, 10.00)",
        )
        .bind(Uuid::now_v7())
        .bind(note)
        .bind(sale)
        .bind(sale_item)
        .bind(product)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank credit_note_items.unit_code must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("credit_note_items_unit_code_not_blank"),
            "{err}"
        );

        let err = sqlx::query(
            "INSERT INTO purchase_return_items
                (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
             VALUES ($1, $2, $3, $4, $5, $6, NULL, 'unit', 1, 10.00)",
        )
        .bind(Uuid::now_v7())
        .bind(purchase_return)
        .bind(purchase)
        .bind(purchase_item)
        .bind(product)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank purchase_return_items.product_name must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("purchase_return_items_product_name_not_blank"),
            "{err}"
        );

        let err = sqlx::query(
            "INSERT INTO purchase_return_items
                (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
             VALUES ($1, $2, $3, $4, $5, 'Product', $6, 'unit', 1, 10.00)",
        )
        .bind(Uuid::now_v7())
        .bind(purchase_return)
        .bind(purchase)
        .bind(purchase_item)
        .bind(product)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank purchase_return_items.sku must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("purchase_return_items_sku_not_blank"),
            "{err}"
        );

        let err = sqlx::query(
            "INSERT INTO purchase_return_items
                (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
             VALUES ($1, $2, $3, $4, $5, 'Product', NULL, $6, 1, 10.00)",
        )
        .bind(Uuid::now_v7())
        .bind(purchase_return)
        .bind(purchase)
        .bind(purchase_item)
        .bind(product)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank purchase_return_items.unit_code must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("purchase_return_items_unit_code_not_blank"),
            "{err}"
        );
    }

    sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(note)
    .bind(sale)
    .bind(sale_item)
    .bind(product)
    .execute(&pool)
    .await
    .expect("a credit note item with NULL sku and non-blank snapshot text must be accepted");

    sqlx::query(
        "INSERT INTO purchase_return_items
            (id, purchase_return_id, purchase_id, purchase_item_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(purchase_return)
    .bind(purchase)
    .bind(purchase_item)
    .bind(product)
    .execute(&pool)
    .await
    .expect("a purchase return item with NULL sku and non-blank snapshot text must be accepted");
}

/// Completion idempotency keys are guarded at the database layer: blank keys
/// are refused, a non-null key is only allowed on a completed document, and a
/// non-null key is unique per sales/purchases table while NULL stays reusable.
#[sqlx::test]
async fn completion_idempotency_key_checks_reject_invalid_and_duplicate_keys(pool: PgPool) {
    let actor = seed_actor(&pool, "idem-actor").await;
    let supplier = seed_supplier(&pool, "Idempotency Supplier").await;

    // 1. Blank keys are refused on completed documents.
    for blank in ["", "   "] {
        let err = sqlx::query(
            "INSERT INTO sales (id, status, doc_number, created_by, total, completed_at, idempotency_key)
             VALUES ($1, 'completed', nextval('public.sales_doc_number_seq'), $2, 0, now(), $3)",
        )
        .bind(Uuid::now_v7())
        .bind(actor)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank sales.idempotency_key must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("sales_idempotency_key_not_blank"),
            "{err}"
        );

        let err = sqlx::query(
            "INSERT INTO purchases
                (id, status, doc_number, created_by, supplier_id, supplier_name, total, completed_at, idempotency_key)
             VALUES ($1, 'completed', nextval('public.purchases_doc_number_seq'), $2, $3, 'Idempotency Supplier', 0, now(), $4)",
        )
        .bind(Uuid::now_v7())
        .bind(actor)
        .bind(supplier)
        .bind(blank)
        .execute(&pool)
        .await
        .expect_err("blank purchases.idempotency_key must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("purchases_idempotency_key_not_blank"),
            "{err}"
        );
    }

    // 2. A non-null key on a draft document is refused.
    let err = sqlx::query(
        "INSERT INTO sales (id, status, created_by, idempotency_key)
         VALUES ($1, 'draft', $2, 'sale-key')",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("a draft sale must not store an idempotency key");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("sales_idempotency_key_only_when_completed"),
        "{err}"
    );

    let err = sqlx::query(
        "INSERT INTO purchases (id, status, created_by, idempotency_key)
         VALUES ($1, 'draft', $2, 'purchase-key')",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("a draft purchase must not store an idempotency key");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("purchases_idempotency_key_only_when_completed"),
        "{err}"
    );

    // 3. Completed rows accept one keyed row per key and reject duplicates.
    sqlx::query(
        "INSERT INTO sales (id, status, doc_number, created_by, total, completed_at, idempotency_key)
         VALUES ($1, 'completed', nextval('public.sales_doc_number_seq'), $2, 0, now(), 'sale-key-1')",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .execute(&pool)
    .await
    .expect("a completed sale with a non-blank key must be accepted");

    let err = sqlx::query(
        "INSERT INTO sales (id, status, doc_number, created_by, total, completed_at, idempotency_key)
         VALUES ($1, 'completed', nextval('public.sales_doc_number_seq'), $2, 0, now(), 'sale-key-1')",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("a duplicate sale idempotency key must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("sales_idempotency_key_unique"),
        "{err}"
    );

    sqlx::query(
        "INSERT INTO purchases
            (id, status, doc_number, created_by, supplier_id, supplier_name, total, completed_at, idempotency_key)
         VALUES ($1, 'completed', nextval('public.purchases_doc_number_seq'), $2, $3, 'Idempotency Supplier', 0, now(), 'purchase-key-1')",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .bind(supplier)
    .execute(&pool)
    .await
    .expect("a completed purchase with a non-blank key must be accepted");

    let err = sqlx::query(
        "INSERT INTO purchases
            (id, status, doc_number, created_by, supplier_id, supplier_name, total, completed_at, idempotency_key)
         VALUES ($1, 'completed', nextval('public.purchases_doc_number_seq'), $2, $3, 'Idempotency Supplier', 0, now(), 'purchase-key-1')",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .bind(supplier)
    .execute(&pool)
    .await
    .expect_err("a duplicate purchase idempotency key must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("purchases_idempotency_key_unique"),
        "{err}"
    );

    // 4. NULL keys stay allowed on any number of completed rows.
    for _ in 0..2 {
        sqlx::query(
            "INSERT INTO sales (id, status, doc_number, created_by, total, completed_at)
             VALUES ($1, 'completed', nextval('public.sales_doc_number_seq'), $2, 0, now())",
        )
        .bind(Uuid::now_v7())
        .bind(actor)
        .execute(&pool)
        .await
        .expect("NULL sale idempotency keys must stay reusable");

        sqlx::query(
            "INSERT INTO purchases
                (id, status, doc_number, created_by, supplier_id, supplier_name, total, completed_at)
             VALUES ($1, 'completed', nextval('public.purchases_doc_number_seq'), $2, $3, 'Idempotency Supplier', 0, now())",
        )
        .bind(Uuid::now_v7())
        .bind(actor)
        .bind(supplier)
        .execute(&pool)
        .await
        .expect("NULL purchase idempotency keys must stay reusable");
    }
}

/// `sales.status` and `purchases.status` are TEXT guarded by CHECK constraints
/// (`draft`, `completed`), deleting a draft physically cascades its line items,
/// and `BEFORE DELETE` immutability triggers still block deleting any completed
/// sale or purchase with line items before FK cascade can run.
#[sqlx::test]
async fn status_check_and_draft_cascade_delete_enforced(pool: PgPool) {
    let actor = seed_actor(&pool, "status-check-actor").await;
    let supplier = seed_supplier(&pool, "Status Check Supplier").await;
    let product = seed_product(&pool, "Status Check Product").await;

    // 1. Invalid status values (including legacy `'cancelled'`) are rejected by CHECK.
    for invalid in ["cancelled", "open", "", "DRAFT", "COMPLETED"] {
        let err = sqlx::query(
            "INSERT INTO sales (id, status, created_by)
             VALUES ($1, $2, $3)",
        )
        .bind(Uuid::now_v7())
        .bind(invalid)
        .bind(actor)
        .execute(&pool)
        .await
        .expect_err("invalid sales.status must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("sales_status_valid"),
            "{err}"
        );

        let err = sqlx::query(
            "INSERT INTO purchases (id, status, created_by)
             VALUES ($1, $2, $3)",
        )
        .bind(Uuid::now_v7())
        .bind(invalid)
        .bind(actor)
        .execute(&pool)
        .await
        .expect_err("invalid purchases.status must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("purchases_status_valid"),
            "{err}"
        );
    }

    // 2. Deleting a draft sale with items succeeds and cascades `sale_items`.
    let draft_sale = seed_draft_sale(&pool, actor).await;
    sqlx::query(
        "INSERT INTO sale_items
            (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 2, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(draft_sale)
    .bind(product)
    .execute(&pool)
    .await
    .expect("seed draft sale item");

    sqlx::query("DELETE FROM sales WHERE id = $1")
        .bind(draft_sale)
        .execute(&pool)
        .await
        .expect("deleting draft sale with items must cascade and succeed");

    let sale_items_left: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sale_items WHERE sale_id = $1")
            .bind(draft_sale)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(sale_items_left, 0);

    // 3. Deleting a draft purchase with items succeeds and cascades `purchase_items`.
    let draft_purchase = seed_draft_purchase(&pool, actor).await;
    sqlx::query(
        "INSERT INTO purchase_items
            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 2, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(draft_purchase)
    .bind(product)
    .execute(&pool)
    .await
    .expect("seed draft purchase item");

    sqlx::query("DELETE FROM purchases WHERE id = $1")
        .bind(draft_purchase)
        .execute(&pool)
        .await
        .expect("deleting draft purchase with items must cascade and succeed");

    let purchase_items_left: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM purchase_items WHERE purchase_id = $1")
            .bind(draft_purchase)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(purchase_items_left, 0);

    // 4. Deleting a completed sale with items is rejected by BEFORE DELETE trigger
    //    and leaves both the sale and its items untouched.
    let completed_sale = seed_draft_sale(&pool, actor).await;
    sqlx::query(
        "INSERT INTO sale_items
            (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 1, 25.00)",
    )
    .bind(Uuid::now_v7())
    .bind(completed_sale)
    .bind(product)
    .execute(&pool)
    .await
    .expect("seed completed sale item");
    sqlx::query(
        "UPDATE sales SET status = 'completed', doc_number = nextval('public.sales_doc_number_seq'),
                          total = 25.00, completed_by = $2, completed_at = now()
         WHERE id = $1",
    )
    .bind(completed_sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("complete sale");

    let err = sqlx::query("DELETE FROM sales WHERE id = $1")
        .bind(completed_sale)
        .execute(&pool)
        .await
        .expect_err("deleting a completed sale with items must be rejected");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );
    let surviving_sale_items: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sale_items WHERE sale_id = $1")
            .bind(completed_sale)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(surviving_sale_items, 1);

    // 5. Deleting a completed purchase with items is rejected by BEFORE DELETE trigger
    //    and leaves both the purchase and its items untouched.
    let completed_purchase = seed_draft_purchase(&pool, actor).await;
    sqlx::query(
        "INSERT INTO purchase_items
            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 1, 25.00)",
    )
    .bind(Uuid::now_v7())
    .bind(completed_purchase)
    .bind(product)
    .execute(&pool)
    .await
    .expect("seed completed purchase item");
    sqlx::query(
        "UPDATE purchases
         SET status = 'completed', doc_number = nextval('public.purchases_doc_number_seq'),
             supplier_id = $2, supplier_name = 'Status Check Supplier',
             total = 25.00, completed_by = $3, completed_at = now()
         WHERE id = $1",
    )
    .bind(completed_purchase)
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("complete purchase");

    let err = sqlx::query("DELETE FROM purchases WHERE id = $1")
        .bind(completed_purchase)
        .execute(&pool)
        .await
        .expect_err("deleting a completed purchase with items must be rejected");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );
    let surviving_purchase_items: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM purchase_items WHERE purchase_id = $1")
            .bind(completed_purchase)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(surviving_purchase_items, 1);
}

/// `sales.doc_number` and `purchases.doc_number` are strictly coupled to
/// document status (NULL for `draft`, positive integer for `completed`),
/// unique per table when non-null, and frozen once completed.
#[sqlx::test]
async fn document_number_checks_and_uniqueness_enforced(pool: PgPool) {
    let actor = seed_actor(&pool, "doc-number-actor").await;
    let supplier = seed_supplier(&pool, "Doc Number Supplier").await;

    // 1. Draft rows must not carry a doc_number.
    let err = sqlx::query(
        "INSERT INTO sales (id, status, doc_number, created_by)
         VALUES ($1, 'draft', 1, $2)",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("draft sale with non-null doc_number must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("sales_doc_number_matches_status"),
        "{err}"
    );

    let err = sqlx::query(
        "INSERT INTO purchases (id, status, doc_number, created_by)
         VALUES ($1, 'draft', 1, $2)",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("draft purchase with non-null doc_number must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("purchases_doc_number_matches_status"),
        "{err}"
    );

    // 2. Completed rows must carry a non-null doc_number.
    let err = sqlx::query(
        "INSERT INTO sales (id, status, doc_number, total, created_by, completed_at)
         VALUES ($1, 'completed', NULL, 0, $2, now())",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("completed sale with NULL doc_number must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("sales_doc_number_matches_status"),
        "{err}"
    );

    let err = sqlx::query(
        "INSERT INTO purchases
            (id, status, doc_number, supplier_id, supplier_name, total, created_by, completed_at)
         VALUES ($1, 'completed', NULL, $2, 'Doc Number Supplier', 0, $3, now())",
    )
    .bind(Uuid::now_v7())
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("completed purchase with NULL doc_number must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("purchases_doc_number_matches_status"),
        "{err}"
    );

    // 3. Non-positive doc_number values (0, -5) are rejected.
    for non_positive in [0_i64, -5_i64] {
        let err = sqlx::query(
            "INSERT INTO sales (id, status, doc_number, total, created_by, completed_at)
             VALUES ($1, 'completed', $2, 0, $3, now())",
        )
        .bind(Uuid::now_v7())
        .bind(non_positive)
        .bind(actor)
        .execute(&pool)
        .await
        .expect_err("non-positive sales.doc_number must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("sales_doc_number_positive"),
            "{err}"
        );

        let err = sqlx::query(
            "INSERT INTO purchases
                (id, status, doc_number, supplier_id, supplier_name, total, created_by, completed_at)
             VALUES ($1, 'completed', $2, $3, 'Doc Number Supplier', 0, $4, now())",
        )
        .bind(Uuid::now_v7())
        .bind(non_positive)
        .bind(supplier)
        .bind(actor)
        .execute(&pool)
        .await
        .expect_err("non-positive purchases.doc_number must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("purchases_doc_number_positive"),
            "{err}"
        );
    }

    // 4. Duplicate doc_number values on completed documents are rejected, and
    //    immutability triggers prevent modifying doc_number after completion.
    let first_sale = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sales (id, status, doc_number, total, created_by, completed_at)
         VALUES ($1, 'completed', 42, 0, $2, now())",
    )
    .bind(first_sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("first completed sale with doc_number 42");

    let err = sqlx::query(
        "INSERT INTO sales (id, status, doc_number, total, created_by, completed_at)
         VALUES ($1, 'completed', 42, 0, $2, now())",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("duplicate sales.doc_number must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("sales_doc_number_unique"),
        "{err}"
    );

    let err = sqlx::query("UPDATE sales SET doc_number = 99 WHERE id = $1")
        .bind(first_sale)
        .execute(&pool)
        .await
        .expect_err("updating doc_number on completed sale must be rejected");
    assert!(
        err.to_string().contains("closed sales are immutable"),
        "unexpected error: {err}"
    );

    let first_purchase = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchases
            (id, status, doc_number, supplier_id, supplier_name, total, created_by, completed_at)
         VALUES ($1, 'completed', 42, $2, 'Doc Number Supplier', 0, $3, now())",
    )
    .bind(first_purchase)
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("first completed purchase with doc_number 42");

    let err = sqlx::query(
        "INSERT INTO purchases
            (id, status, doc_number, supplier_id, supplier_name, total, created_by, completed_at)
         VALUES ($1, 'completed', 42, $2, 'Doc Number Supplier', 0, $3, now())",
    )
    .bind(Uuid::now_v7())
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("duplicate purchases.doc_number must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("purchases_doc_number_unique"),
        "{err}"
    );

    let err = sqlx::query("UPDATE purchases SET doc_number = 99 WHERE id = $1")
        .bind(first_purchase)
        .execute(&pool)
        .await
        .expect_err("updating doc_number on completed purchase must be rejected");
    assert!(
        err.to_string().contains("closed purchases are immutable"),
        "unexpected error: {err}"
    );
}

/// `credit_notes.doc_number` and `purchase_returns.doc_number` default from
/// their dedicated sequences starting at 1, reject non-positive or duplicate
/// values, and stay immutable under the append-only triggers.
#[sqlx::test]
async fn return_document_number_checks_and_uniqueness_enforced(pool: PgPool) {
    let actor = seed_actor(&pool, "return-doc-num-actor").await;
    let supplier = seed_supplier(&pool, "Return Doc Num Supplier").await;

    let sale = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sales (id, status, doc_number, total, created_by, completed_at)
         VALUES ($1, 'completed', nextval('public.sales_doc_number_seq'), 100.00, $2, now())",
    )
    .bind(sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("completed sale");

    let purchase = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchases
            (id, status, doc_number, supplier_id, supplier_name, total, created_by, completed_at)
         VALUES ($1, 'completed', nextval('public.purchases_doc_number_seq'), $2, 'Return Doc Num Supplier', 100.00, $3, now())",
    )
    .bind(purchase)
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("completed purchase");

    // 1. Sequence defaults assign 1, 2, ... automatically.
    let cn1 = Uuid::now_v7();
    let cn1_num: i64 = sqlx::query_scalar(
        "INSERT INTO credit_notes (id, sale_id, total, created_by)
         VALUES ($1, $2, 10.00, $3)
         RETURNING doc_number",
    )
    .bind(cn1)
    .bind(sale)
    .bind(actor)
    .fetch_one(&pool)
    .await
    .expect("first credit note");
    assert_eq!(cn1_num, 1);

    let cn2_num: i64 = sqlx::query_scalar(
        "INSERT INTO credit_notes (id, sale_id, total, created_by)
         VALUES ($1, $2, 10.00, $3)
         RETURNING doc_number",
    )
    .bind(Uuid::now_v7())
    .bind(sale)
    .bind(actor)
    .fetch_one(&pool)
    .await
    .expect("second credit note");
    assert_eq!(cn2_num, 2);

    let pr1 = Uuid::now_v7();
    let pr1_num: i64 = sqlx::query_scalar(
        "INSERT INTO purchase_returns (id, purchase_id, total, created_by)
         VALUES ($1, $2, 10.00, $3)
         RETURNING doc_number",
    )
    .bind(pr1)
    .bind(purchase)
    .bind(actor)
    .fetch_one(&pool)
    .await
    .expect("first purchase return");
    assert_eq!(pr1_num, 1);

    let pr2_num: i64 = sqlx::query_scalar(
        "INSERT INTO purchase_returns (id, purchase_id, total, created_by)
         VALUES ($1, $2, 10.00, $3)
         RETURNING doc_number",
    )
    .bind(Uuid::now_v7())
    .bind(purchase)
    .bind(actor)
    .fetch_one(&pool)
    .await
    .expect("second purchase return");
    assert_eq!(pr2_num, 2);

    // 2. Non-positive doc_number values (0, -5) are rejected.
    for non_positive in [0_i64, -5_i64] {
        let err = sqlx::query(
            "INSERT INTO credit_notes (id, doc_number, sale_id, total, created_by)
             VALUES ($1, $2, $3, 10.00, $4)",
        )
        .bind(Uuid::now_v7())
        .bind(non_positive)
        .bind(sale)
        .bind(actor)
        .execute(&pool)
        .await
        .expect_err("non-positive credit_notes.doc_number must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("credit_notes_doc_number_positive"),
            "{err}"
        );

        let err = sqlx::query(
            "INSERT INTO purchase_returns (id, doc_number, purchase_id, total, created_by)
             VALUES ($1, $2, $3, 10.00, $4)",
        )
        .bind(Uuid::now_v7())
        .bind(non_positive)
        .bind(purchase)
        .bind(actor)
        .execute(&pool)
        .await
        .expect_err("non-positive purchase_returns.doc_number must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("purchase_returns_doc_number_positive"),
            "{err}"
        );
    }

    // 3. Duplicate doc_number values are rejected.
    let err = sqlx::query(
        "INSERT INTO credit_notes (id, doc_number, sale_id, total, created_by)
         VALUES ($1, $2, $3, 10.00, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(cn1_num)
    .bind(sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("duplicate credit_notes.doc_number must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("credit_notes_doc_number_unique"),
        "{err}"
    );

    let err = sqlx::query(
        "INSERT INTO purchase_returns (id, doc_number, purchase_id, total, created_by)
         VALUES ($1, $2, $3, 10.00, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(pr1_num)
    .bind(purchase)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("duplicate purchase_returns.doc_number must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("purchase_returns_doc_number_unique"),
        "{err}"
    );

    // 4. Append-only triggers block mutating doc_number after insert.
    let err = sqlx::query("UPDATE credit_notes SET doc_number = 99 WHERE id = $1")
        .bind(cn1)
        .execute(&pool)
        .await
        .expect_err("updating credit_notes.doc_number must be rejected");
    assert!(
        err.to_string().contains("append-only"),
        "unexpected error: {err}"
    );

    let err = sqlx::query("UPDATE purchase_returns SET doc_number = 99 WHERE id = $1")
        .bind(pr1)
        .execute(&pool)
        .await
        .expect_err("updating purchase_returns.doc_number must be rejected");
    assert!(
        err.to_string().contains("append-only"),
        "unexpected error: {err}"
    );
}

#[sqlx::test]
async fn operational_payments_check_constraints_and_shape_enforced(pool: PgPool) {
    let actor = seed_actor(&pool, "op-pay-checks-actor").await;
    let (customer_id, ar_account) = seed_customer_with_account(&pool, "Alice").await;
    let (supplier_id, ap_account) = seed_supplier_with_account(&pool, "Mill Co").await;
    let (wallet_id, wallet_account, method_id) =
        seed_wallet_and_method_with_account(&pool, "Cash", "Cash Method").await;
    let revenue_account = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();
    let purchases_account = Uuid::parse_str(PURCHASES_COST_ACCOUNT).unwrap();

    // Seed a walk-in completed sale + sale_completion entry (inflow 100.00).
    let walkin_sale = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sales (id, status, doc_number, total, created_by, completed_by, completed_at)
         VALUES ($1, 'completed', nextval('public.sales_doc_number_seq'), 100.00, $2, $2, now())",
    )
    .bind(walkin_sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed walk-in sale");

    let walkin_sale_entry = Uuid::now_v7();
    let walkin_sale_cash = Uuid::now_v7();
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, sale_id, created_by)
             VALUES ($1, 'sale_completion', $2, $3)",
        )
        .bind(walkin_sale_entry)
        .bind(walkin_sale)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id)
             VALUES
               ($1, $3, 1, $4, 'cash_leg',    100.00, 0.00,   $5),
               ($2, $3, 2, $6, 'revenue_leg', 0.00,   100.00, NULL)",
        )
        .bind(walkin_sale_cash)
        .bind(Uuid::now_v7())
        .bind(walkin_sale_entry)
        .bind(wallet_account)
        .bind(method_id)
        .bind(revenue_account)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    // Seed a walk-in credit note + credit_note entry (outflow 40.00).
    let walkin_cn = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, created_by)
         VALUES ($1, $2, 40.00, $3)",
    )
    .bind(walkin_cn)
    .bind(walkin_sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed walk-in credit note");

    let walkin_cn_entry = Uuid::now_v7();
    let walkin_cn_cash = Uuid::now_v7();
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, credit_note_id, created_by)
             VALUES ($1, 'credit_note', $2, $3)",
        )
        .bind(walkin_cn_entry)
        .bind(walkin_cn)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id)
             VALUES
               ($1, $3, 1, $4, 'revenue_leg', 40.00, 0.00,  NULL),
               ($2, $3, 2, $5, 'cash_leg',    0.00,  40.00, $6)",
        )
        .bind(Uuid::now_v7())
        .bind(walkin_cn_cash)
        .bind(walkin_cn_entry)
        .bind(revenue_account)
        .bind(wallet_account)
        .bind(method_id)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    // Seed a completed purchase + purchase_completion entry (outflow 80.00) and a purchase return.
    let purchase = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchases (id, status, doc_number, supplier_id, supplier_name, total, created_by, completed_by, completed_at)
         VALUES ($1, 'completed', nextval('public.purchases_doc_number_seq'), $2, 'Mill Co', 80.00, $3, $3, now())",
    )
    .bind(purchase)
    .bind(supplier_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed completed purchase");

    let purchase_entry = Uuid::now_v7();
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, purchase_id, created_by)
             VALUES ($1, 'purchase_completion', $2, $3)",
        )
        .bind(purchase_entry)
        .bind(purchase)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        let cash_line = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
             VALUES
               ($1, $5, 1, $6, 'purchases_leg', 80.00, 0.00,  NULL, NULL),
               ($2, $5, 2, $7, 'charge',        0.00,  80.00, NULL, NULL),
               ($3, $5, 3, $8, 'cash_leg',      0.00,  80.00, $9,   NULL),
               ($4, $5, 4, $7, 'payment',       80.00, 0.00,  NULL, $3)",
        )
        .bind(Uuid::now_v7())
        .bind(Uuid::now_v7())
        .bind(cash_line)
        .bind(Uuid::now_v7())
        .bind(purchase_entry)
        .bind(purchases_account)
        .bind(ap_account)
        .bind(wallet_account)
        .bind(method_id)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    let purchase_return = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, created_by)
         VALUES ($1, $2, 20.00, $3)",
    )
    .bind(purchase_return)
    .bind(purchase)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed purchase return");

    let receipt_entry = Uuid::now_v7();
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, created_by)
             VALUES ($1, 'receipt', $2)",
        )
        .bind(receipt_entry)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        let cash_line = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
             VALUES
               ($1, $3, 1, $4, 'cash_leg', 50.00, 0.00,  $5,   NULL),
               ($2, $3, 2, $6, 'payment',  0.00,  50.00, NULL, $1)",
        )
        .bind(cash_line)
        .bind(Uuid::now_v7())
        .bind(receipt_entry)
        .bind(wallet_account)
        .bind(method_id)
        .bind(ar_account)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    // 1. Happy path: walk-in sale_payment (customer_id IS NULL) commits cleanly.
    {
        let mut tx = pool.begin().await.unwrap();
        let payment_id = Uuid::now_v7();
        let doc_no: i64 = sqlx::query_scalar(
            "INSERT INTO payments (id, kind, direction, total, journal_entry_id, sale_id, created_by)
             VALUES ($1, 'sale_payment', 'inflow', 100.00, $2, $3, $4)
             RETURNING doc_number",
        )
        .bind(payment_id)
        .bind(walkin_sale_entry)
        .bind(walkin_sale)
        .bind(actor)
        .fetch_one(&mut *tx)
        .await
        .expect("walk-in sale_payment header must succeed");
        assert_eq!(doc_no, 1);

        sqlx::query(
            "INSERT INTO payment_tenders (id, payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id, reference_number, note)
             VALUES ($1, $2, 1, $3, $4, 100.00, $5, 'POS-001', 'Walk-in cash')",
        )
        .bind(Uuid::now_v7())
        .bind(payment_id)
        .bind(method_id)
        .bind(wallet_id)
        .bind(walkin_sale_cash)
        .execute(&mut *tx)
        .await
        .expect("walk-in sale_payment tender must succeed");
        tx.commit().await.expect("walk-in sale_payment must commit");
    }

    // 2. Happy path: walk-in credit_note_refund (customer_id IS NULL) commits cleanly.
    {
        let mut tx = pool.begin().await.unwrap();
        let payment_id = Uuid::now_v7();
        let doc_no: i64 = sqlx::query_scalar(
            "INSERT INTO payments (id, kind, direction, total, journal_entry_id, credit_note_id, created_by)
             VALUES ($1, 'credit_note_refund', 'outflow', 40.00, $2, $3, $4)
             RETURNING doc_number",
        )
        .bind(payment_id)
        .bind(walkin_cn_entry)
        .bind(walkin_cn)
        .bind(actor)
        .fetch_one(&mut *tx)
        .await
        .expect("walk-in credit_note_refund header must succeed");
        assert_eq!(doc_no, 2);

        sqlx::query(
            "INSERT INTO payment_tenders (id, payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id)
             VALUES ($1, $2, 1, $3, $4, 40.00, $5)",
        )
        .bind(Uuid::now_v7())
        .bind(payment_id)
        .bind(method_id)
        .bind(wallet_id)
        .bind(walkin_cn_cash)
        .execute(&mut *tx)
        .await
        .expect("walk-in credit_note_refund tender must succeed");
        tx.commit()
            .await
            .expect("walk-in credit_note_refund must commit");
    }

    // 3. Invalid kind, invalid direction, mismatched kind/direction, total <= 0,
    //    doc_number <= 0, blank note.
    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, created_by)
         VALUES ($1, 'expense', 'outflow', 10.00, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(receipt_entry)
    .bind(customer_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("invalid kind must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("payments_kind_valid"),
        "{err}"
    );

    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, created_by)
         VALUES ($1, 'customer_receipt', 'sideways', 10.00, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(receipt_entry)
    .bind(customer_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("invalid direction must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("payments_direction_valid"),
        "{err}"
    );

    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, created_by)
         VALUES ($1, 'customer_receipt', 'outflow', 50.00, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(receipt_entry)
    .bind(customer_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("mismatched kind/direction must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("payments_shape_matches_kind"),
        "{err}"
    );

    for bad_total in [dec!(0.00), dec!(-10.00)] {
        let err = sqlx::query(
            "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, created_by)
             VALUES ($1, 'customer_receipt', 'inflow', $2, $3, $4, $5)",
        )
        .bind(Uuid::now_v7())
        .bind(bad_total)
        .bind(receipt_entry)
        .bind(customer_id)
        .bind(actor)
        .execute(&pool)
        .await
        .expect_err("non-positive total must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("payments_total_positive"),
            "{err}"
        );
    }

    for bad_doc_num in [0_i64, -1_i64] {
        let err = sqlx::query(
            "INSERT INTO payments (id, doc_number, kind, direction, total, journal_entry_id, customer_id, created_by)
             VALUES ($1, $2, 'customer_receipt', 'inflow', 50.00, $3, $4, $5)",
        )
        .bind(Uuid::now_v7())
        .bind(bad_doc_num)
        .bind(receipt_entry)
        .bind(customer_id)
        .bind(actor)
        .execute(&pool)
        .await
        .expect_err("non-positive doc_number must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some("payments_doc_number_positive"),
            "{err}"
        );
    }

    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, note, created_by)
         VALUES ($1, 'customer_receipt', 'inflow', 50.00, $2, $3, '   ', $4)",
    )
    .bind(Uuid::now_v7())
    .bind(receipt_entry)
    .bind(customer_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("blank payment note must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("payments_note_not_blank"),
        "{err}"
    );

    // 4. Multiple parties, multiple docs, missing/forbidden party or doc,
    //    and supplier_id = NULL on purchase_payment / purchase_return_refund.
    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, supplier_id, created_by)
         VALUES ($1, 'customer_receipt', 'inflow', 50.00, $2, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(receipt_entry)
    .bind(customer_id)
    .bind(supplier_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("multiple parties must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("payments_single_party"),
        "{err}"
    );

    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, supplier_id, purchase_id, sale_id, created_by)
         VALUES ($1, 'purchase_payment', 'outflow', 80.00, $2, $3, $4, $5, $6)",
    )
    .bind(Uuid::now_v7())
    .bind(purchase_entry)
    .bind(supplier_id)
    .bind(purchase)
    .bind(walkin_sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("multiple document FKs must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("payments_single_document"),
        "{err}"
    );

    // Missing supplier_id on purchase_payment is rejected.
    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, purchase_id, created_by)
         VALUES ($1, 'purchase_payment', 'outflow', 80.00, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(purchase_entry)
    .bind(purchase)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("purchase_payment without supplier_id must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("payments_shape_matches_kind"),
        "{err}"
    );

    // Missing supplier_id on purchase_return_refund is rejected.
    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, purchase_return_id, created_by)
         VALUES ($1, 'purchase_return_refund', 'inflow', 20.00, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(purchase_entry)
    .bind(purchase_return)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("purchase_return_refund without supplier_id must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("payments_shape_matches_kind"),
        "{err}"
    );

    // Missing required customer_id on customer_receipt is rejected.
    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, created_by)
         VALUES ($1, 'customer_receipt', 'inflow', 50.00, $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(receipt_entry)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("customer_receipt without customer_id must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("payments_shape_matches_kind"),
        "{err}"
    );

    // Forbidden document FK on customer_receipt is rejected.
    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, sale_id, created_by)
         VALUES ($1, 'customer_receipt', 'inflow', 50.00, $2, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(receipt_entry)
    .bind(customer_id)
    .bind(walkin_sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("customer_receipt with sale_id must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("payments_shape_matches_kind"),
        "{err}"
    );

    // Forbidden supplier_id on sale_payment is rejected.
    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, supplier_id, sale_id, created_by)
         VALUES ($1, 'sale_payment', 'inflow', 100.00, $2, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(walkin_sale_entry)
    .bind(supplier_id)
    .bind(walkin_sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("sale_payment with supplier_id must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("payments_shape_matches_kind"),
        "{err}"
    );

    // 5. Tender CHECK constraints: blank reference_number, blank note, amount <= 0, line_no <= 0.
    let mut tx = pool.begin().await.unwrap();
    let payment_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, created_by)
         VALUES ($1, 'customer_receipt', 'inflow', 50.00, $2, $3, $4)",
    )
    .bind(payment_id)
    .bind(receipt_entry)
    .bind(customer_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .unwrap();

    let receipt_cash: Uuid = sqlx::query_scalar(
        "SELECT id FROM journal_lines WHERE entry_id = $1 AND line_kind = 'cash_leg'",
    )
    .bind(receipt_entry)
    .fetch_one(&mut *tx)
    .await
    .unwrap();

    for (label, line_no, amount, reference_number, note, expected_constraint) in [
        (
            "blank reference_number",
            1_i16,
            dec!(50.00),
            Some("   "),
            None,
            "payment_tenders_reference_number_not_blank",
        ),
        (
            "blank note",
            1_i16,
            dec!(50.00),
            None,
            Some("   "),
            "payment_tenders_note_not_blank",
        ),
        (
            "zero amount",
            1_i16,
            dec!(0.00),
            None,
            None,
            "payment_tenders_amount_positive",
        ),
        (
            "non-positive line_no",
            0_i16,
            dec!(50.00),
            None,
            None,
            "payment_tenders_line_no_positive",
        ),
    ] {
        sqlx::query("SAVEPOINT tender_check")
            .execute(&mut *tx)
            .await
            .unwrap();
        let err = sqlx::query(
            "INSERT INTO payment_tenders (id, payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id, reference_number, note)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(Uuid::now_v7())
        .bind(payment_id)
        .bind(line_no)
        .bind(method_id)
        .bind(wallet_id)
        .bind(amount)
        .bind(receipt_cash)
        .bind(reference_number)
        .bind(note)
        .execute(&mut *tx)
        .await
        .expect_err(&format!("{label} must be rejected"));
        assert_eq!(
            db_error_code(&err).as_deref(),
            Some("23514"),
            "{label}: {err}"
        );
        assert_eq!(
            db_error_constraint(&err).as_deref(),
            Some(expected_constraint),
            "{label}: {err}"
        );
        sqlx::query("ROLLBACK TO SAVEPOINT tender_check")
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.rollback().await.unwrap();
}

#[sqlx::test]
async fn operational_payments_before_insert_and_tender_parity_triggers_enforced(pool: PgPool) {
    let actor = seed_actor(&pool, "op-pay-parity-actor").await;
    let (customer_a, ar_a) = seed_customer_with_account(&pool, "Alice").await;
    let (customer_b, _) = seed_customer_with_account(&pool, "Bob").await;
    let (supplier_a, ap_a) = seed_supplier_with_account(&pool, "Mill A").await;
    let (supplier_b, _) = seed_supplier_with_account(&pool, "Mill B").await;
    let (wallet_a, wallet_acct_a, method_a) =
        seed_wallet_and_method_with_account(&pool, "Cash A", "Cash Method A").await;
    let (wallet_b, _wallet_acct_b, method_b) =
        seed_wallet_and_method_with_account(&pool, "Bank B", "Transfer B").await;
    let revenue_account = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();
    let purchases_account = Uuid::parse_str(PURCHASES_COST_ACCOUNT).unwrap();

    // Seed two sales (one for customer_a, one for customer_b), one purchase (supplier_a),
    // one credit note (on customer_a's sale), one purchase return (on supplier_a's purchase).
    let sale_a = seed_completed_sale(&pool, actor, customer_a).await;
    let sale_b = seed_completed_sale(&pool, actor, customer_b).await;

    let purchase_a = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchases (id, status, doc_number, supplier_id, supplier_name, total, created_by, completed_by, completed_at)
         VALUES ($1, 'completed', nextval('public.purchases_doc_number_seq'), $2, 'Mill A', 100.00, $3, $3, now())",
    )
    .bind(purchase_a)
    .bind(supplier_a)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();

    let cn_a = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, created_by)
         VALUES ($1, $2, 30.00, $3)",
    )
    .bind(cn_a)
    .bind(sale_a)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();

    let pr_a = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, created_by)
         VALUES ($1, $2, 25.00, $3)",
    )
    .bind(pr_a)
    .bind(purchase_a)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();

    // Post journal entries for sale_a, purchase_a, cn_a, pr_a, and a separate receipt entry.
    let sale_a_entry = Uuid::now_v7();
    let sale_a_cash = Uuid::now_v7();
    let sale_a_rev = Uuid::now_v7();
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, sale_id, created_by)
             VALUES ($1, 'sale_completion', $2, $3)",
        )
        .bind(sale_a_entry)
        .bind(sale_a)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
             VALUES
               ($1, $5, 1, $6, 'charge',      100.00, 0.00,   NULL, NULL),
               ($2, $5, 2, $7, 'revenue_leg', 0.00,   100.00, NULL, NULL),
               ($3, $5, 3, $8, 'cash_leg',    100.00, 0.00,   $9,   NULL),
               ($4, $5, 4, $6, 'payment',     0.00,   100.00, NULL, $3)",
        )
        .bind(Uuid::now_v7())
        .bind(sale_a_rev)
        .bind(sale_a_cash)
        .bind(Uuid::now_v7())
        .bind(sale_a_entry)
        .bind(ar_a)
        .bind(revenue_account)
        .bind(wallet_acct_a)
        .bind(method_a)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    let purchase_a_entry = Uuid::now_v7();
    let purchase_a_cash = Uuid::now_v7();
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, purchase_id, created_by)
             VALUES ($1, 'purchase_completion', $2, $3)",
        )
        .bind(purchase_a_entry)
        .bind(purchase_a)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
             VALUES
               ($1, $5, 1, $6, 'purchases_leg', 100.00, 0.00,   NULL, NULL),
               ($2, $5, 2, $7, 'charge',        0.00,   100.00, NULL, NULL),
               ($3, $5, 3, $8, 'cash_leg',      0.00,   100.00, $9,   NULL),
               ($4, $5, 4, $7, 'payment',       100.00, 0.00,   NULL, $3)",
        )
        .bind(Uuid::now_v7())
        .bind(Uuid::now_v7())
        .bind(purchase_a_cash)
        .bind(Uuid::now_v7())
        .bind(purchase_a_entry)
        .bind(purchases_account)
        .bind(ap_a)
        .bind(wallet_acct_a)
        .bind(method_a)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    let cn_a_entry = Uuid::now_v7();
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, credit_note_id, created_by)
             VALUES ($1, 'credit_note', $2, $3)",
        )
        .bind(cn_a_entry)
        .bind(cn_a)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        let rc_line = Uuid::now_v7();
        let cash_line = Uuid::now_v7();
        let rr_line = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
             VALUES
               ($1, $5, 1, $6, 'revenue_leg',   30.00, 0.00,  NULL, NULL),
               ($2, $5, 2, $7, 'return_credit', 0.00,  30.00, NULL, NULL),
               ($3, $5, 3, $8, 'cash_leg',      0.00,  30.00, $9,   NULL),
               ($4, $5, 4, $7, 'return_refund', 30.00, 0.00,  NULL, $3)",
        )
        .bind(Uuid::now_v7())
        .bind(rc_line)
        .bind(cash_line)
        .bind(rr_line)
        .bind(cn_a_entry)
        .bind(revenue_account)
        .bind(ar_a)
        .bind(wallet_acct_a)
        .bind(method_a)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
             VALUES ($1, $2, $3, 30.00)",
        )
        .bind(Uuid::now_v7())
        .bind(rc_line)
        .bind(rr_line)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    let pr_a_entry = Uuid::now_v7();
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, purchase_return_id, created_by)
             VALUES ($1, 'purchase_return', $2, $3)",
        )
        .bind(pr_a_entry)
        .bind(pr_a)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        let rc_line = Uuid::now_v7();
        let cash_line = Uuid::now_v7();
        let rr_line = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
             VALUES
               ($1, $5, 1, $6, 'purchases_leg', 0.00,  25.00, NULL, NULL),
               ($2, $5, 2, $7, 'return_credit', 25.00, 0.00,  NULL, NULL),
               ($3, $5, 3, $8, 'cash_leg',      25.00, 0.00,  $9,   NULL),
               ($4, $5, 4, $7, 'return_refund', 0.00,  25.00, NULL, $3)",
        )
        .bind(Uuid::now_v7())
        .bind(rc_line)
        .bind(cash_line)
        .bind(rr_line)
        .bind(pr_a_entry)
        .bind(purchases_account)
        .bind(ap_a)
        .bind(wallet_acct_a)
        .bind(method_a)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
             VALUES ($1, $2, $3, 25.00)",
        )
        .bind(Uuid::now_v7())
        .bind(rc_line)
        .bind(rr_line)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    // 1. Mismatched journal_entry_id entry_type is rejected.
    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, created_by)
         VALUES ($1, 'customer_receipt', 'inflow', 100.00, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(sale_a_entry)
    .bind(customer_a)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("mismatched journal entry_type must be rejected");
    assert!(
        err.to_string().contains("requires journal entry type"),
        "unexpected error: {err}"
    );

    // 2. Mismatched document FK (sale_b instead of sale_a) is rejected.
    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, sale_id, created_by)
         VALUES ($1, 'sale_payment', 'inflow', 100.00, $2, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(sale_a_entry)
    .bind(customer_b)
    .bind(sale_b)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("mismatched sale_id vs journal_entries.sale_id must be rejected");
    assert!(
        err.to_string().contains("document links must match"),
        "unexpected error: {err}"
    );

    // 3. Mismatched document party on sale_payment, purchase_payment,
    //    credit_note_refund, and purchase_return_refund.
    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, sale_id, created_by)
         VALUES ($1, 'sale_payment', 'inflow', 100.00, $2, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(sale_a_entry)
    .bind(customer_b)
    .bind(sale_a)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("mismatched sales.customer_id must be rejected");
    assert!(
        err.to_string().contains("does not match sale"),
        "unexpected error: {err}"
    );

    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, supplier_id, purchase_id, created_by)
         VALUES ($1, 'purchase_payment', 'outflow', 100.00, $2, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(purchase_a_entry)
    .bind(supplier_b)
    .bind(purchase_a)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("mismatched purchases.supplier_id must be rejected");
    assert!(
        err.to_string().contains("does not match purchase"),
        "unexpected error: {err}"
    );

    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, credit_note_id, created_by)
         VALUES ($1, 'credit_note_refund', 'outflow', 30.00, $2, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(cn_a_entry)
    .bind(customer_b)
    .bind(cn_a)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("mismatched credit_note sale customer_id must be rejected");
    assert!(
        err.to_string().contains("does not match credit note"),
        "unexpected error: {err}"
    );

    let err = sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, supplier_id, purchase_return_id, created_by)
         VALUES ($1, 'purchase_return_refund', 'inflow', 25.00, $2, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(pr_a_entry)
    .bind(supplier_b)
    .bind(pr_a)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("mismatched purchase_return supplier_id must be rejected");
    assert!(
        err.to_string().contains("does not match purchase return"),
        "unexpected error: {err}"
    );

    // 4. Tender BEFORE INSERT validation failures (inflow payment):
    //    different entry_id, non-cash_leg line, wrong payment_method_id, wrong wallet_id,
    //    wrong amount.
    let mut tx = pool.begin().await.unwrap();
    let sale_payment_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, sale_id, created_by)
         VALUES ($1, 'sale_payment', 'inflow', 100.00, $2, $3, $4, $5)",
    )
    .bind(sale_payment_id)
    .bind(sale_a_entry)
    .bind(customer_a)
    .bind(sale_a)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .unwrap();

    for (label, tender_method, tender_wallet, tender_amount, tender_jl, expected_msg) in [
        (
            "different entry_id",
            method_a,
            wallet_a,
            dec!(100.00),
            purchase_a_cash,
            "does not belong to payment journal_entry_id",
        ),
        (
            "non-cash_leg line",
            method_a,
            wallet_a,
            dec!(100.00),
            sale_a_rev,
            "must reference a cash_leg line",
        ),
        (
            "wrong payment_method_id",
            method_b,
            wallet_a,
            dec!(100.00),
            sale_a_cash,
            "does not match journal line",
        ),
        (
            "wrong wallet_id",
            method_a,
            wallet_b,
            dec!(100.00),
            sale_a_cash,
            "does not match journal line",
        ),
        (
            "wrong inflow amount",
            method_a,
            wallet_a,
            dec!(99.00),
            sale_a_cash,
            "inflow payment tender amount",
        ),
    ] {
        sqlx::query("SAVEPOINT tender_parity")
            .execute(&mut *tx)
            .await
            .unwrap();
        let err = sqlx::query(
            "INSERT INTO payment_tenders (id, payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id)
             VALUES ($1, $2, 1, $3, $4, $5, $6)",
        )
        .bind(Uuid::now_v7())
        .bind(sale_payment_id)
        .bind(tender_method)
        .bind(tender_wallet)
        .bind(tender_amount)
        .bind(tender_jl)
        .execute(&mut *tx)
        .await
        .expect_err(&format!("{label} must be rejected"));
        assert!(
            err.to_string().contains(expected_msg),
            "{label}: unexpected error: {err}"
        );
        sqlx::query("ROLLBACK TO SAVEPOINT tender_parity")
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.rollback().await.unwrap();

    // 5. Outflow side/amount check: a purchase_payment (outflow) rejects a wrong amount,
    //    and a debit cash_leg on a credit_refund (wrong side for customer_credit_refund outflow)
    //    is also rejected.
    let mut tx = pool.begin().await.unwrap();
    let purchase_payment_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, supplier_id, purchase_id, created_by)
         VALUES ($1, 'purchase_payment', 'outflow', 100.00, $2, $3, $4, $5)",
    )
    .bind(purchase_payment_id)
    .bind(purchase_a_entry)
    .bind(supplier_a)
    .bind(purchase_a)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .unwrap();

    let err = sqlx::query(
        "INSERT INTO payment_tenders (id, payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id)
         VALUES ($1, $2, 1, $3, $4, 90.00, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(purchase_payment_id)
    .bind(method_a)
    .bind(wallet_a)
    .bind(purchase_a_cash)
    .execute(&mut *tx)
    .await
    .expect_err("wrong outflow amount must be rejected");
    assert!(
        err.to_string().contains("outflow payment tender amount"),
        "unexpected error: {err}"
    );
    tx.rollback().await.unwrap();

    // Wrong side: supplier credit refund journal entry (debit cash_leg, inflow) paired with
    // customer_credit_refund (outflow) must be rejected on side mismatch.
    let sup_credit_entry = Uuid::now_v7();
    let sup_credit_cash = Uuid::now_v7();
    {
        let mut tx = pool.begin().await.unwrap();
        // Create unapplied debit (payment) on supplier_a so credit_refund can be attributed.
        let seed_pay_entry = Uuid::now_v7();
        let sup_pay_line = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, created_by)
             VALUES ($1, 'payment', $2)",
        )
        .bind(seed_pay_entry)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        let seed_cash = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
             VALUES
               ($1, $3, 1, $4, 'cash_leg', 0.00,  50.00, $5,   NULL),
               ($2, $3, 2, $6, 'payment',  50.00, 0.00,  NULL, $1)",
        )
        .bind(seed_cash)
        .bind(sup_pay_line)
        .bind(seed_pay_entry)
        .bind(wallet_acct_a)
        .bind(method_a)
        .bind(ap_a)
        .execute(&mut *tx)
        .await
        .unwrap();

        let cr_line = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, created_by)
             VALUES ($1, 'credit_refund', $2)",
        )
        .bind(sup_credit_entry)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
             VALUES
               ($1, $3, 1, $4, 'cash_leg',      50.00, 0.00,  $5,   NULL),
               ($2, $3, 2, $6, 'credit_refund', 0.00,  50.00, NULL, $1)",
        )
        .bind(sup_credit_cash)
        .bind(cr_line)
        .bind(sup_credit_entry)
        .bind(wallet_acct_a)
        .bind(method_a)
        .bind(ap_a)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
             VALUES ($1, $2, $3, 50.00)",
        )
        .bind(Uuid::now_v7())
        .bind(sup_pay_line)
        .bind(cr_line)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    let mut tx = pool.begin().await.unwrap();
    let wrong_side_pay = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, created_by)
         VALUES ($1, 'customer_credit_refund', 'outflow', 50.00, $2, $3, $4)",
    )
    .bind(wrong_side_pay)
    .bind(sup_credit_entry)
    .bind(customer_a)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .unwrap();
    let err = sqlx::query(
        "INSERT INTO payment_tenders (id, payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id)
         VALUES ($1, $2, 1, $3, $4, 50.00, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(wrong_side_pay)
    .bind(method_a)
    .bind(wallet_a)
    .bind(sup_credit_cash)
    .execute(&mut *tx)
    .await
    .expect_err("outflow tender linked to debit cash_leg must be rejected");
    assert!(
        err.to_string().contains("outflow payment tender amount"),
        "unexpected error: {err}"
    );
    tx.rollback().await.unwrap();
}

#[sqlx::test]
async fn operational_payments_deferred_consistency_and_append_only_enforced(pool: PgPool) {
    let actor = seed_actor(&pool, "op-pay-deferred-actor").await;
    let (customer_a, ar_a) = seed_customer_with_account(&pool, "Alice").await;
    let (customer_b, _) = seed_customer_with_account(&pool, "Bob").await;
    let (_, ap_a) = seed_supplier_with_account(&pool, "Mill A").await;
    let (supplier_b, _) = seed_supplier_with_account(&pool, "Mill B").await;
    let (wallet_a, wallet_acct_a, method_a) =
        seed_wallet_and_method_with_account(&pool, "Cash A", "Cash Method A").await;
    let (wallet_b, wallet_acct_b, method_b) =
        seed_wallet_and_method_with_account(&pool, "Card B", "Card Method B").await;
    let revenue_account = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();

    // Seed a 2-tender sale_completion journal entry (60 + 40 = 100).
    let sale = seed_completed_sale(&pool, actor, customer_a).await;
    let sale_entry = Uuid::now_v7();
    let sale_cash_1 = Uuid::now_v7();
    let sale_cash_2 = Uuid::now_v7();
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, sale_id, created_by)
             VALUES ($1, 'sale_completion', $2, $3)",
        )
        .bind(sale_entry)
        .bind(sale)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
             VALUES
               ($1, $7, 1, $8,  'charge',      100.00, 0.00,   NULL, NULL),
               ($2, $7, 2, $9,  'revenue_leg', 0.00,   100.00, NULL, NULL),
               ($3, $7, 3, $10, 'cash_leg',    60.00,  0.00,   $11,  NULL),
               ($4, $7, 4, $8,  'payment',     0.00,   60.00,  NULL, $3),
               ($5, $7, 5, $12, 'cash_leg',    40.00,  0.00,   $13,  NULL),
               ($6, $7, 6, $8,  'payment',     0.00,   40.00,  NULL, $5)",
        )
        .bind(Uuid::now_v7())
        .bind(Uuid::now_v7())
        .bind(sale_cash_1)
        .bind(Uuid::now_v7())
        .bind(sale_cash_2)
        .bind(Uuid::now_v7())
        .bind(sale_entry)
        .bind(ar_a)
        .bind(revenue_account)
        .bind(wallet_acct_a)
        .bind(method_a)
        .bind(wallet_acct_b)
        .bind(method_b)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    // 1. Payment with 0 tenders fails at COMMIT.
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, sale_id, created_by)
             VALUES ($1, 'sale_payment', 'inflow', 100.00, $2, $3, $4, $5)",
        )
        .bind(Uuid::now_v7())
        .bind(sale_entry)
        .bind(customer_a)
        .bind(sale)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        let err = tx
            .commit()
            .await
            .expect_err("payment with 0 tenders must fail at COMMIT");
        assert!(
            err.to_string().contains("at least 1 tender"),
            "unexpected error: {err}"
        );
    }

    // 2. Payment where SUM(tenders.amount) != payments.total fails at COMMIT.
    {
        let mut tx = pool.begin().await.unwrap();
        let pid = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, sale_id, created_by)
             VALUES ($1, 'sale_payment', 'inflow', 99.00, $2, $3, $4, $5)",
        )
        .bind(pid)
        .bind(sale_entry)
        .bind(customer_a)
        .bind(sale)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO payment_tenders (id, payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id)
             VALUES
               ($1, $3, 1, $4, $5, 60.00, $6),
               ($2, $3, 2, $7, $8, 40.00, $9)",
        )
        .bind(Uuid::now_v7())
        .bind(Uuid::now_v7())
        .bind(pid)
        .bind(method_a)
        .bind(wallet_a)
        .bind(sale_cash_1)
        .bind(method_b)
        .bind(wallet_b)
        .bind(sale_cash_2)
        .execute(&mut *tx)
        .await
        .unwrap();
        let err = tx
            .commit()
            .await
            .expect_err("SUM(tenders.amount) != payments.total must fail at COMMIT");
        assert!(
            err.to_string().contains("does not equal payment total"),
            "unexpected error: {err}"
        );
    }

    // 3. Payment where COUNT(tenders) != COUNT(cash_leg lines on entry) fails at COMMIT
    //    (even when payments.total equals the single inserted tender's amount).
    {
        let mut tx = pool.begin().await.unwrap();
        let pid = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, sale_id, created_by)
             VALUES ($1, 'sale_payment', 'inflow', 60.00, $2, $3, $4, $5)",
        )
        .bind(pid)
        .bind(sale_entry)
        .bind(customer_a)
        .bind(sale)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO payment_tenders (id, payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id)
             VALUES ($1, $2, 1, $3, $4, 60.00, $5)",
        )
        .bind(Uuid::now_v7())
        .bind(pid)
        .bind(method_a)
        .bind(wallet_a)
        .bind(sale_cash_1)
        .execute(&mut *tx)
        .await
        .unwrap();
        let err = tx
            .commit()
            .await
            .expect_err("missing second cash_leg tender must fail at COMMIT");
        assert!(
            err.to_string().contains("does not match cash_leg count"),
            "unexpected error: {err}"
        );
    }

    // 4. Party-only kinds referencing another party's journal entry fail at COMMIT:
    //    customer_receipt, supplier_payment, customer_credit_refund, supplier_credit_refund.
    let cust_receipt_entry = Uuid::now_v7();
    let cust_receipt_cash = Uuid::now_v7();
    let cust_pay_line = Uuid::now_v7();
    let sup_pay_entry = Uuid::now_v7();
    let sup_pay_cash = Uuid::now_v7();
    let sup_pay_line = Uuid::now_v7();
    let cust_cr_entry = Uuid::now_v7();
    let cust_cr_cash = Uuid::now_v7();
    let sup_cr_entry = Uuid::now_v7();
    let sup_cr_cash = Uuid::now_v7();
    {
        let mut tx = pool.begin().await.unwrap();
        // Customer A receipt (inflow 50)
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, created_by) VALUES ($1, 'receipt', $2)",
        )
        .bind(cust_receipt_entry)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
             VALUES
               ($1, $3, 1, $4, 'cash_leg', 50.00, 0.00,  $5,   NULL),
               ($2, $3, 2, $6, 'payment',  0.00,  50.00, NULL, $1)",
        )
        .bind(cust_receipt_cash)
        .bind(cust_pay_line)
        .bind(cust_receipt_entry)
        .bind(wallet_acct_a)
        .bind(method_a)
        .bind(ar_a)
        .execute(&mut *tx)
        .await
        .unwrap();

        // Customer A credit_refund (outflow 20)
        let cust_cr_line = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, created_by) VALUES ($1, 'credit_refund', $2)",
        )
        .bind(cust_cr_entry)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
             VALUES
               ($1, $3, 1, $4, 'cash_leg',      0.00,  20.00, $5,   NULL),
               ($2, $3, 2, $6, 'credit_refund', 20.00, 0.00,  NULL, $1)",
        )
        .bind(cust_cr_cash)
        .bind(cust_cr_line)
        .bind(cust_cr_entry)
        .bind(wallet_acct_a)
        .bind(method_a)
        .bind(ar_a)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
             VALUES ($1, $2, $3, 20.00)",
        )
        .bind(Uuid::now_v7())
        .bind(cust_pay_line)
        .bind(cust_cr_line)
        .execute(&mut *tx)
        .await
        .unwrap();

        // Supplier A payment (outflow 60)
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, created_by) VALUES ($1, 'payment', $2)",
        )
        .bind(sup_pay_entry)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
             VALUES
               ($1, $3, 1, $4, 'cash_leg', 0.00,  60.00, $5,   NULL),
               ($2, $3, 2, $6, 'payment',  60.00, 0.00,  NULL, $1)",
        )
        .bind(sup_pay_cash)
        .bind(sup_pay_line)
        .bind(sup_pay_entry)
        .bind(wallet_acct_a)
        .bind(method_a)
        .bind(ap_a)
        .execute(&mut *tx)
        .await
        .unwrap();

        // Supplier A credit_refund (inflow 15)
        let sup_cr_line = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, created_by) VALUES ($1, 'credit_refund', $2)",
        )
        .bind(sup_cr_entry)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id, counterpart_line_id)
             VALUES
               ($1, $3, 1, $4, 'cash_leg',      15.00, 0.00,  $5,   NULL),
               ($2, $3, 2, $6, 'credit_refund', 0.00,  15.00, NULL, $1)",
        )
        .bind(sup_cr_cash)
        .bind(sup_cr_line)
        .bind(sup_cr_entry)
        .bind(wallet_acct_a)
        .bind(method_a)
        .bind(ap_a)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
             VALUES ($1, $2, $3, 15.00)",
        )
        .bind(Uuid::now_v7())
        .bind(sup_pay_line)
        .bind(sup_cr_line)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    for (kind, direction, amount, entry_id, cash_line, cust, sup, expected_msg) in [
        (
            "customer_receipt",
            "inflow",
            dec!(50.00),
            cust_receipt_entry,
            cust_receipt_cash,
            Some(customer_b),
            None,
            "ledger account does not appear on journal entry",
        ),
        (
            "customer_credit_refund",
            "outflow",
            dec!(20.00),
            cust_cr_entry,
            cust_cr_cash,
            Some(customer_b),
            None,
            "ledger account does not appear on journal entry",
        ),
        (
            "supplier_payment",
            "outflow",
            dec!(60.00),
            sup_pay_entry,
            sup_pay_cash,
            None,
            Some(supplier_b),
            "ledger account does not appear on journal entry",
        ),
        (
            "supplier_credit_refund",
            "inflow",
            dec!(15.00),
            sup_cr_entry,
            sup_cr_cash,
            None,
            Some(supplier_b),
            "ledger account does not appear on journal entry",
        ),
    ] {
        let mut tx = pool.begin().await.unwrap();
        let pid = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, supplier_id, created_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(pid)
        .bind(kind)
        .bind(direction)
        .bind(amount)
        .bind(entry_id)
        .bind(cust)
        .bind(sup)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO payment_tenders (id, payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id)
             VALUES ($1, $2, 1, $3, $4, $5, $6)",
        )
        .bind(Uuid::now_v7())
        .bind(pid)
        .bind(method_a)
        .bind(wallet_a)
        .bind(amount)
        .bind(cash_line)
        .execute(&mut *tx)
        .await
        .unwrap();
        let err = tx
            .commit()
            .await
            .expect_err(&format!("{kind} with wrong party must fail at COMMIT"));
        assert!(
            err.to_string().contains(expected_msg),
            "{kind}: unexpected error: {err}"
        );
    }

    // 5. Commit a valid multi-tender payment, then verify append-only triggers
    //    reject UPDATE and DELETE on both `payments` and `payment_tenders`.
    let payment_id = Uuid::now_v7();
    let tender_id = Uuid::now_v7();
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO payments (id, kind, direction, total, journal_entry_id, customer_id, sale_id, created_by)
             VALUES ($1, 'sale_payment', 'inflow', 100.00, $2, $3, $4, $5)",
        )
        .bind(payment_id)
        .bind(sale_entry)
        .bind(customer_a)
        .bind(sale)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO payment_tenders (id, payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id)
             VALUES
               ($1, $3, 1, $4, $5, 60.00, $6),
               ($2, $3, 2, $7, $8, 40.00, $9)",
        )
        .bind(tender_id)
        .bind(Uuid::now_v7())
        .bind(payment_id)
        .bind(method_a)
        .bind(wallet_a)
        .bind(sale_cash_1)
        .bind(method_b)
        .bind(wallet_b)
        .bind(sale_cash_2)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit()
            .await
            .expect("valid multi-tender payment must commit");
    }

    for (label, sql, id) in [
        (
            "payments UPDATE",
            "UPDATE payments SET note = 'tampered' WHERE id = $1",
            payment_id,
        ),
        (
            "payments DELETE",
            "DELETE FROM payments WHERE id = $1",
            payment_id,
        ),
        (
            "payment_tenders UPDATE",
            "UPDATE payment_tenders SET note = 'tampered' WHERE id = $1",
            tender_id,
        ),
        (
            "payment_tenders DELETE",
            "DELETE FROM payment_tenders WHERE id = $1",
            tender_id,
        ),
    ] {
        let err = sqlx::query(sql)
            .bind(id)
            .execute(&pool)
            .await
            .expect_err(&format!("{label} must be rejected"));
        assert!(
            err.to_string().contains("append-only"),
            "{label}: unexpected error: {err}"
        );
    }
}

#[sqlx::test]
async fn insert_operational_payment_persists_single_and_multi_tender_payments_monotonically(
    pool: PgPool,
) {
    use organox::ledger::{JournalEntrySource, JournalLineKind, NewJournalEntry, NewJournalLine};
    use organox::payments::{
        NewOperationalPayment, NewPaymentTender, OperationalPaymentError, OperationalPaymentKind,
        PaymentDirection, insert_operational_payment,
    };

    let actor = seed_actor(&pool, "op-pay-helper-actor").await;
    let (customer_id, ar_account) = seed_customer_with_account(&pool, "Alice").await;
    let (wallet_cash, wallet_cash_acct, method_cash) =
        seed_wallet_and_method_with_account(&pool, "Cash Register", "Cash").await;
    let (wallet_bank, wallet_bank_acct, method_transfer) =
        seed_wallet_and_method_with_account(&pool, "Bank Account", "Bank Transfer").await;
    let revenue_account = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();
    let sale = seed_completed_sale(&pool, actor, customer_id).await;

    // 1. Single-tender customer_receipt via insert_operational_payment.
    let first = {
        let mut tx = pool.begin().await.unwrap();
        let entry_id = Uuid::now_v7();
        let cash_line =
            NewJournalLine::debit(wallet_cash_acct, JournalLineKind::CashLeg, dec!(75.50))
                .with_payment_method(Some(method_cash));
        let pay_line = NewJournalLine::credit(ar_account, JournalLineKind::Payment, dec!(75.50))
            .with_counterpart(cash_line.id);
        let cash_line_id = cash_line.id;

        organox::ledger::post_entry(
            &mut tx,
            NewJournalEntry {
                id: entry_id,
                entry_type: JournalEntryType::Receipt,
                source: JournalEntrySource::None,
                reverses_entry_id: None,
                idempotency_scope: None,
                idempotency_key: None,
                idempotency_hash: None,
                note: Some("Customer receipt"),
                created_by: actor,
                lines: vec![cash_line, pay_line],
            },
        )
        .await
        .expect("post receipt journal entry");

        let recorded = insert_operational_payment(
            &mut tx,
            NewOperationalPayment {
                kind: OperationalPaymentKind::CustomerReceipt,
                journal_entry_id: entry_id,
                customer_id: Some(customer_id),
                supplier_id: None,
                sale_id: None,
                purchase_id: None,
                credit_note_id: None,
                purchase_return_id: None,
                expense_id: None,
                payroll_profile_id: None,
                payroll_settlement_id: None,
                note: Some("  Customer receipt  ".to_string()),
                created_by: actor,
                tenders: vec![NewPaymentTender {
                    payment_method_id: method_cash,
                    wallet_id: wallet_cash,
                    amount: dec!(75.50),
                    journal_line_id: cash_line_id,
                    reference_number: Some("  REC-001  ".to_string()),
                    note: Some("   ".to_string()),
                }],
            },
        )
        .await
        .expect("insert single-tender operational payment");

        tx.commit().await.expect("commit single-tender payment");
        recorded
    };

    assert_eq!(first.doc_number, 1);
    assert_eq!(first.kind, OperationalPaymentKind::CustomerReceipt);
    assert_eq!(first.direction, PaymentDirection::Inflow);
    assert_eq!(first.total, dec!(75.50));
    assert_eq!(first.tenders.len(), 1);
    assert_eq!(first.tenders[0].line_no, 1);
    assert_eq!(
        first.tenders[0].reference_number.as_deref(),
        Some("REC-001")
    );
    assert_eq!(first.tenders[0].note, None);

    // 2. Multi-tender sale_payment via insert_operational_payment.
    let second = {
        let mut tx = pool.begin().await.unwrap();
        let entry_id = Uuid::now_v7();
        let charge_line = NewJournalLine::debit(ar_account, JournalLineKind::Charge, dec!(100.00));
        let rev_line =
            NewJournalLine::credit(revenue_account, JournalLineKind::RevenueLeg, dec!(100.00));
        let cash_1 = NewJournalLine::debit(wallet_cash_acct, JournalLineKind::CashLeg, dec!(40.00))
            .with_payment_method(Some(method_cash));
        let pay_1 = NewJournalLine::credit(ar_account, JournalLineKind::Payment, dec!(40.00))
            .with_counterpart(cash_1.id);
        let cash_2 = NewJournalLine::debit(wallet_bank_acct, JournalLineKind::CashLeg, dec!(60.00))
            .with_payment_method(Some(method_transfer));
        let pay_2 = NewJournalLine::credit(ar_account, JournalLineKind::Payment, dec!(60.00))
            .with_counterpart(cash_2.id);
        let cash_1_id = cash_1.id;
        let cash_2_id = cash_2.id;

        organox::ledger::post_entry(
            &mut tx,
            NewJournalEntry {
                id: entry_id,
                entry_type: JournalEntryType::SaleCompletion,
                source: JournalEntrySource::Sale(sale),
                reverses_entry_id: None,
                idempotency_scope: None,
                idempotency_key: None,
                idempotency_hash: None,
                note: None,
                created_by: actor,
                lines: vec![charge_line, rev_line, cash_1, pay_1, cash_2, pay_2],
            },
        )
        .await
        .expect("post sale_completion journal entry");

        let recorded = insert_operational_payment(
            &mut tx,
            NewOperationalPayment {
                kind: OperationalPaymentKind::SalePayment,
                journal_entry_id: entry_id,
                customer_id: Some(customer_id),
                supplier_id: None,
                sale_id: Some(sale),
                purchase_id: None,
                credit_note_id: None,
                purchase_return_id: None,
                expense_id: None,
                payroll_profile_id: None,
                payroll_settlement_id: None,
                note: Some("   ".to_string()),
                created_by: actor,
                tenders: vec![
                    NewPaymentTender {
                        payment_method_id: method_cash,
                        wallet_id: wallet_cash,
                        amount: dec!(40.00),
                        journal_line_id: cash_1_id,
                        reference_number: None,
                        note: Some("  Cash drawer  ".to_string()),
                    },
                    NewPaymentTender {
                        payment_method_id: method_transfer,
                        wallet_id: wallet_bank,
                        amount: dec!(60.00),
                        journal_line_id: cash_2_id,
                        reference_number: Some("  TRF-9001  ".to_string()),
                        note: Some("  Instant wire  ".to_string()),
                    },
                ],
            },
        )
        .await
        .expect("insert multi-tender operational payment");

        tx.commit().await.expect("commit multi-tender payment");
        recorded
    };

    assert_eq!(second.doc_number, 2);
    assert_eq!(second.kind, OperationalPaymentKind::SalePayment);
    assert_eq!(second.direction, PaymentDirection::Inflow);
    assert_eq!(second.total, dec!(100.00));
    assert_eq!(second.tenders.len(), 2);
    assert_eq!(second.tenders[0].line_no, 1);
    assert_eq!(second.tenders[0].amount, dec!(40.00));
    assert_eq!(second.tenders[0].reference_number, None);
    assert_eq!(second.tenders[0].note.as_deref(), Some("Cash drawer"));
    assert_eq!(second.tenders[1].line_no, 2);
    assert_eq!(second.tenders[1].amount, dec!(60.00));
    assert_eq!(
        second.tenders[1].reference_number.as_deref(),
        Some("TRF-9001")
    );
    assert_eq!(second.tenders[1].note.as_deref(), Some("Instant wire"));

    // Verify persisted rows in Postgres match returned metadata.
    let (db_doc_num, db_kind, db_dir, db_total, db_note): (
        i64,
        String,
        String,
        Decimal,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT doc_number, kind, direction, total, note FROM payments WHERE id = $1",
    )
    .bind(second.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(db_doc_num, 2);
    assert_eq!(db_kind, "sale_payment");
    assert_eq!(db_dir, "inflow");
    assert_eq!(db_total, dec!(100.00));
    assert_eq!(db_note, None);

    type TenderRow = (Uuid, i16, Decimal, Option<String>, Option<String>);
    let db_tenders: Vec<TenderRow> = sqlx::query_as(
        "SELECT id, line_no, amount, reference_number, note
         FROM payment_tenders
         WHERE payment_id = $1
         ORDER BY line_no",
    )
    .bind(second.id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(db_tenders.len(), 2);
    assert_eq!(db_tenders[0].0, second.tenders[0].id);
    assert_eq!(db_tenders[0].1, 1);
    assert_eq!(db_tenders[0].2, dec!(40.00));
    assert_eq!(db_tenders[0].3, None);
    assert_eq!(db_tenders[0].4.as_deref(), Some("Cash drawer"));
    assert_eq!(db_tenders[1].0, second.tenders[1].id);
    assert_eq!(db_tenders[1].1, 2);
    assert_eq!(db_tenders[1].2, dec!(60.00));
    assert_eq!(db_tenders[1].3.as_deref(), Some("TRF-9001"));
    assert_eq!(db_tenders[1].4.as_deref(), Some("Instant wire"));

    // 3. Helper validation rejects empty tenders and invalid amounts before touching Postgres.
    let mut tx = pool.begin().await.unwrap();
    let empty_err = insert_operational_payment(
        &mut tx,
        NewOperationalPayment {
            kind: OperationalPaymentKind::CustomerReceipt,
            journal_entry_id: Uuid::now_v7(),
            customer_id: Some(customer_id),
            supplier_id: None,
            sale_id: None,
            purchase_id: None,
            credit_note_id: None,
            purchase_return_id: None,
            expense_id: None,
            payroll_profile_id: None,
            payroll_settlement_id: None,
            note: None,
            created_by: actor,
            tenders: vec![],
        },
    )
    .await
    .expect_err("empty tenders must fail");
    assert!(matches!(empty_err, OperationalPaymentError::EmptyTenders));

    let zero_err = insert_operational_payment(
        &mut tx,
        NewOperationalPayment {
            kind: OperationalPaymentKind::CustomerReceipt,
            journal_entry_id: Uuid::now_v7(),
            customer_id: Some(customer_id),
            supplier_id: None,
            sale_id: None,
            purchase_id: None,
            credit_note_id: None,
            purchase_return_id: None,
            expense_id: None,
            payroll_profile_id: None,
            payroll_settlement_id: None,
            note: None,
            created_by: actor,
            tenders: vec![NewPaymentTender {
                payment_method_id: method_cash,
                wallet_id: wallet_cash,
                amount: dec!(0.00),
                journal_line_id: Uuid::now_v7(),
                reference_number: None,
                note: None,
            }],
        },
    )
    .await
    .expect_err("zero tender amount must fail");
    assert!(matches!(
        zero_err,
        OperationalPaymentError::TenderAmountNotPositive
    ));

    let precision_err = insert_operational_payment(
        &mut tx,
        NewOperationalPayment {
            kind: OperationalPaymentKind::CustomerReceipt,
            journal_entry_id: Uuid::now_v7(),
            customer_id: Some(customer_id),
            supplier_id: None,
            sale_id: None,
            purchase_id: None,
            credit_note_id: None,
            purchase_return_id: None,
            expense_id: None,
            payroll_profile_id: None,
            payroll_settlement_id: None,
            note: None,
            created_by: actor,
            tenders: vec![NewPaymentTender {
                payment_method_id: method_cash,
                wallet_id: wallet_cash,
                amount: dec!(10.005),
                journal_line_id: Uuid::now_v7(),
                reference_number: None,
                note: None,
            }],
        },
    )
    .await
    .expect_err("3-decimal tender amount must fail");
    assert!(matches!(
        precision_err,
        OperationalPaymentError::TenderAmountPrecision
    ));
    tx.rollback().await.unwrap();
}

async fn insert_debit_note_row(
    conn: &mut sqlx::PgConnection,
    actor: Uuid,
    sale: Uuid,
    customer: Uuid,
    total: Decimal,
) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO debit_notes
            (id, sale_id, customer_id, customer_name, total, unpaid_ratio,
             baseline_basket_total, new_basket_total, trigger_source, created_by)
         VALUES ($1, $2, $3, 'Customer', $4, 1.000000, 100.00, 120.00, 'manual_customer', $5)",
    )
    .bind(id)
    .bind(sale)
    .bind(customer)
    .bind(total)
    .bind(actor)
    .execute(&mut *conn)
    .await
    .expect("insert debit note header");
    id
}

async fn insert_debit_note_item_row(
    conn: &mut sqlx::PgConnection,
    debit_note: Uuid,
    sale: Uuid,
    sale_item: Uuid,
    product: Uuid,
    delta: Decimal,
) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO debit_note_items
            (id, debit_note_id, sale_id, sale_item_id, product_id, product_name, sku,
             unit_code, net_quantity, previous_unit_price, new_unit_price, delta_amount)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', 1, 10.00, 12.00, $6)",
    )
    .bind(id)
    .bind(debit_note)
    .bind(sale)
    .bind(sale_item)
    .bind(product)
    .bind(delta)
    .execute(&mut *conn)
    .await
    .expect("insert debit note item");
    id
}

async fn seed_debit_note_with_item(
    pool: &PgPool,
    actor: Uuid,
    sale: Uuid,
    sale_item: Uuid,
    product: Uuid,
    customer: Uuid,
    delta: Decimal,
) -> (Uuid, Uuid) {
    let mut tx = pool.begin().await.expect("begin debit note seed");
    let note_id = insert_debit_note_row(&mut tx, actor, sale, customer, delta).await;
    let item_id =
        insert_debit_note_item_row(&mut tx, note_id, sale, sale_item, product, delta).await;
    tx.commit().await.expect("commit debit note seed");
    (note_id, item_id)
}

async fn seed_receipt_payment_line(
    pool: &PgPool,
    actor: Uuid,
    ar_account: Uuid,
    wallet_account: Uuid,
    method_id: Uuid,
    amount: Decimal,
) -> Uuid {
    let entry_id = Uuid::now_v7();
    let cash_line_id = Uuid::now_v7();
    let payment_line_id = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin receipt line seed");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)\n         VALUES ($1, 'receipt', $2)",
    )
    .bind(entry_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert receipt entry");
    sqlx::query(
        "INSERT INTO journal_lines\n            (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id)\n         VALUES ($1, $2, 1, $3, 'cash_leg', $5, 0.00, $4)",
    )
    .bind(cash_line_id)
    .bind(entry_id)
    .bind(wallet_account)
    .bind(method_id)
    .bind(amount)
    .execute(&mut *tx)
    .await
    .expect("insert receipt cash line");
    sqlx::query(
        "INSERT INTO journal_lines\n            (id, entry_id, line_no, account_id, line_kind, debit, credit, counterpart_line_id)\n         VALUES ($1, $2, 2, $3, 'payment', 0.00, $5, $4)",
    )
    .bind(payment_line_id)
    .bind(entry_id)
    .bind(ar_account)
    .bind(cash_line_id)
    .bind(amount)
    .execute(&mut *tx)
    .await
    .expect("insert receipt payment line");
    tx.commit().await.expect("commit receipt lines");
    payment_line_id
}

async fn seed_debit_note_entry(
    pool: &PgPool,
    actor: Uuid,
    debit_note: Uuid,
    ar_account: Uuid,
    amount: Decimal,
    upward: bool,
) -> (Uuid, Uuid) {
    let entry_id = Uuid::now_v7();
    let ar_line_id = Uuid::now_v7();
    let revenue_line_id = Uuid::now_v7();
    let revenue_account = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();

    let mut tx = pool.begin().await.expect("begin debit note entry seed");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, debit_note_id, created_by)
         VALUES ($1, 'debit_note', $2, $3)",
    )
    .bind(entry_id)
    .bind(debit_note)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert debit note journal entry");

    if upward {
        sqlx::query(
            "INSERT INTO journal_lines
                (id, entry_id, line_no, account_id, line_kind, debit, credit)
             VALUES
               ($1, $3, 1, $4, 'charge', $5, 0.00),
               ($2, $3, 2, $6, 'revenue_leg', 0.00, $5)",
        )
        .bind(ar_line_id)
        .bind(revenue_line_id)
        .bind(entry_id)
        .bind(ar_account)
        .bind(amount)
        .bind(revenue_account)
        .execute(&mut *tx)
        .await
        .expect("insert upward debit note lines");
    } else {
        sqlx::query(
            "INSERT INTO journal_lines
                (id, entry_id, line_no, account_id, line_kind, debit, credit)
             VALUES
               ($1, $3, 1, $4, 'price_credit', 0.00, $5),
               ($2, $3, 2, $6, 'revenue_leg', $5, 0.00)",
        )
        .bind(ar_line_id)
        .bind(revenue_line_id)
        .bind(entry_id)
        .bind(ar_account)
        .bind(amount)
        .bind(revenue_account)
        .execute(&mut *tx)
        .await
        .expect("insert downward debit note lines");
    }

    tx.commit().await.expect("commit debit note journal entry");
    (entry_id, ar_line_id)
}

async fn seed_sale_completion_entry(
    pool: &PgPool,
    actor: Uuid,
    sale: Uuid,
    ar_account: Uuid,
    amount: Decimal,
) -> (Uuid, Uuid) {
    let entry_id = Uuid::now_v7();
    let charge_line_id = Uuid::now_v7();
    let revenue_line_id = Uuid::now_v7();
    let revenue_account = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();

    let mut tx = pool.begin().await.expect("begin sale entry seed");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, sale_id, created_by)
         VALUES ($1, 'sale_completion', $2, $3)",
    )
    .bind(entry_id)
    .bind(sale)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert sale completion entry");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $4, 'charge', $5, 0.00),
           ($2, $3, 2, $6, 'revenue_leg', 0.00, $5)",
    )
    .bind(charge_line_id)
    .bind(revenue_line_id)
    .bind(entry_id)
    .bind(ar_account)
    .bind(amount)
    .bind(revenue_account)
    .execute(&mut *tx)
    .await
    .expect("insert sale completion lines");
    tx.commit().await.expect("commit sale completion entry");
    (entry_id, charge_line_id)
}

async fn try_insert_credit_note_header(
    pool: &PgPool,
    sale: Uuid,
    actor: Uuid,
    total: Decimal,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, reason, created_by)
         VALUES ($1, $2, $3, 'Return', $4)",
    )
    .bind(id)
    .bind(sale)
    .bind(total)
    .bind(actor)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn try_insert_credit_note_item(
    pool: &PgPool,
    note: Uuid,
    sale: Uuid,
    sale_item: Uuid,
    product: Uuid,
    quantity: Decimal,
    unit_price: Decimal,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO credit_note_items
            (id, credit_note_id, sale_id, sale_item_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, $4, $5, 'Product', NULL, 'unit', $6, $7)",
    )
    .bind(Uuid::now_v7())
    .bind(note)
    .bind(sale)
    .bind(sale_item)
    .bind(product)
    .bind(quantity)
    .bind(unit_price)
    .execute(pool)
    .await?;
    Ok(())
}

#[sqlx::test]
async fn app_settings_unpaid_sale_price_update_defaults_and_checks(pool: PgPool) {
    let (enabled, timing, direction, allow_waive): (bool, String, String, bool) = sqlx::query_as(
        "SELECT unpaid_sale_price_update_enabled,
                unpaid_sale_price_update_timing,
                unpaid_sale_price_update_direction,
                unpaid_sale_price_update_allow_waive
         FROM app_settings WHERE id = true",
    )
    .fetch_one(&pool)
    .await
    .expect("read app_settings price update defaults");

    assert!(!enabled);
    assert_eq!(timing, "immediately");
    assert_eq!(direction, "up_only");
    assert!(allow_waive);

    sqlx::query(
        "UPDATE app_settings
         SET unpaid_sale_price_update_enabled = true,
             unpaid_sale_price_update_timing = 'after_due_date',
             unpaid_sale_price_update_direction = 'both',
             unpaid_sale_price_update_allow_waive = false
         WHERE id = true",
    )
    .execute(&pool)
    .await
    .expect("valid price update settings must persist");

    for sql in [
        "UPDATE app_settings SET unpaid_sale_price_update_timing = 'late' WHERE id = true",
        "UPDATE app_settings SET unpaid_sale_price_update_direction = 'down_only' WHERE id = true",
    ] {
        let err = sqlx::query(sql)
            .execute(&pool)
            .await
            .expect_err("invalid price update setting must fail CHECK");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    }
}

#[sqlx::test]
async fn debit_notes_and_items_are_append_only(pool: PgPool) {
    let actor = seed_actor(&pool, "debit-append-actor").await;
    let product = seed_product(&pool, "Flour").await;
    let customer = seed_customer(&pool, "Alice").await;
    let (sale, sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(10),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let (note_id, item_id) = seed_debit_note_with_item(
        &pool,
        actor,
        sale,
        sale_item,
        product,
        customer,
        dec!(20.00),
    )
    .await;

    for sql in [
        "UPDATE debit_notes SET note = 'Tampered' WHERE id = $1",
        "DELETE FROM debit_notes WHERE id = $1",
    ] {
        let err = sqlx::query(sql)
            .bind(note_id)
            .execute(&pool)
            .await
            .expect_err("debit_notes must be append-only");
        assert!(
            err.to_string().contains("append-only"),
            "unexpected error: {err}"
        );
    }

    for sql in [
        "UPDATE debit_note_items SET net_quantity = 2 WHERE id = $1",
        "DELETE FROM debit_note_items WHERE id = $1",
    ] {
        let err = sqlx::query(sql)
            .bind(item_id)
            .execute(&pool)
            .await
            .expect_err("debit_note_items must be append-only");
        assert!(
            err.to_string().contains("append-only"),
            "unexpected error: {err}"
        );
    }
}

#[sqlx::test]
async fn receipt_emitted_debit_notes_is_append_only_and_validates_receipt_lines(pool: PgPool) {
    let actor = seed_actor(&pool, "receipt-bridge-actor").await;
    let product = seed_product(&pool, "Flour").await;
    let (customer_a, ar_a) = seed_customer_with_account(&pool, "Alice").await;
    let (_customer_b, ar_b) = seed_customer_with_account(&pool, "Bob").await;
    let (sale, sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer_a,
        product,
        dec!(10),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let (_, charge_line) = seed_sale_completion_entry(&pool, actor, sale, ar_a, dec!(100.00)).await;
    let (debit_note, _) = seed_debit_note_with_item(
        &pool,
        actor,
        sale,
        sale_item,
        product,
        customer_a,
        dec!(20.00),
    )
    .await;
    let (_wallet_id, wallet_account, method_id) =
        seed_wallet_and_method_with_account(&pool, "Cash", "Cash Method").await;
    let receipt_line_a =
        seed_receipt_payment_line(&pool, actor, ar_a, wallet_account, method_id, dec!(100.00))
            .await;
    let receipt_line_b =
        seed_receipt_payment_line(&pool, actor, ar_b, wallet_account, method_id, dec!(100.00))
            .await;

    let err = sqlx::query(
        "INSERT INTO receipt_emitted_debit_notes (receipt_line_id, debit_note_id) VALUES ($1, $2)",
    )
    .bind(charge_line)
    .bind(debit_note)
    .execute(&pool)
    .await
    .expect_err("non-payment line must be rejected");
    assert!(
        err.to_string().contains("payment"),
        "unexpected error: {err}"
    );

    let err = sqlx::query(
        "INSERT INTO receipt_emitted_debit_notes (receipt_line_id, debit_note_id) VALUES ($1, $2)",
    )
    .bind(receipt_line_b)
    .bind(debit_note)
    .execute(&pool)
    .await
    .expect_err("mismatched customer payment line must be rejected");
    assert!(
        err.to_string().contains("customer does not match"),
        "unexpected error: {err}"
    );

    sqlx::query(
        "INSERT INTO receipt_emitted_debit_notes (receipt_line_id, debit_note_id) VALUES ($1, $2)",
    )
    .bind(receipt_line_a)
    .bind(debit_note)
    .execute(&pool)
    .await
    .expect("matching customer payment line must be accepted");

    for sql in [
        "UPDATE receipt_emitted_debit_notes SET created_at = now()\n         WHERE receipt_line_id = $1 AND debit_note_id = $2",
        "DELETE FROM receipt_emitted_debit_notes\n         WHERE receipt_line_id = $1 AND debit_note_id = $2",
    ] {
        let err = sqlx::query(sql)
            .bind(receipt_line_a)
            .bind(debit_note)
            .execute(&pool)
            .await
            .expect_err("receipt_emitted_debit_notes must be append-only");
        assert!(
            err.to_string().contains("append-only"),
            "unexpected error: {err}"
        );
    }
}

#[sqlx::test]
async fn debit_notes_enforce_item_completeness_and_sale_consistency(pool: PgPool) {
    let actor = seed_actor(&pool, "debit-invariant-actor").await;
    let product = seed_product(&pool, "Flour").await;
    let customer_a = seed_customer(&pool, "Alice").await;
    let customer_b = seed_customer(&pool, "Bob").await;
    let (sale, sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer_a,
        product,
        dec!(10),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let (other_sale, other_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer_a,
        product,
        dec!(2),
        dec!(10.00),
        dec!(20.00),
    )
    .await;

    // Header without items fails at COMMIT.
    let mut tx = pool.begin().await.expect("begin no-items tx");
    insert_debit_note_row(&mut tx, actor, sale, customer_a, dec!(20.00)).await;
    let err = tx
        .commit()
        .await
        .expect_err("debit note must require at least one item");
    assert!(
        err.to_string().contains("at least 1 item"),
        "unexpected error: {err}"
    );

    // Item delta sum mismatch fails at COMMIT.
    let mut tx = pool.begin().await.expect("begin sum mismatch tx");
    let note = insert_debit_note_row(&mut tx, actor, sale, customer_a, dec!(20.00)).await;
    insert_debit_note_item_row(&mut tx, note, sale, sale_item, product, dec!(19.00)).await;
    let err = tx
        .commit()
        .await
        .expect_err("debit note item delta sum mismatch must fail");
    assert!(
        err.to_string().contains("does not match total"),
        "unexpected error: {err}"
    );

    // Item sale_id must match the debit note's sale_id.
    let mut tx = pool.begin().await.expect("begin item sale mismatch tx");
    let note = insert_debit_note_row(&mut tx, actor, sale, customer_a, dec!(20.00)).await;
    insert_debit_note_item_row(&mut tx, note, other_sale, sale_item, product, dec!(20.00)).await;
    let err = tx
        .commit()
        .await
        .expect_err("item sale_id mismatch must fail");
    assert!(
        err.to_string().contains("does not match header sale"),
        "unexpected error: {err}"
    );

    // Item sale_item_id must belong to the same sale.
    let mut tx = pool
        .begin()
        .await
        .expect("begin item sale_item mismatch tx");
    let note = insert_debit_note_row(&mut tx, actor, sale, customer_a, dec!(20.00)).await;
    insert_debit_note_item_row(&mut tx, note, sale, other_item, product, dec!(20.00)).await;
    let err = tx
        .commit()
        .await
        .expect_err("sale item from another sale must fail");
    assert!(
        err.to_string().contains("does not belong to sale"),
        "unexpected error: {err}"
    );

    // Draft sale is not eligible for a debit note.
    let draft_sale = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sales (id, customer_id, customer_name, created_by)
         VALUES ($1, $2, 'Customer', $3)",
    )
    .bind(draft_sale)
    .bind(customer_a)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed draft sale with customer");
    let draft_item = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sale_items
            (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 2, 10.00)",
    )
    .bind(draft_item)
    .bind(draft_sale)
    .bind(product)
    .execute(&pool)
    .await
    .expect("seed draft sale item");
    let mut tx = pool.begin().await.expect("begin draft sale tx");
    let note = insert_debit_note_row(&mut tx, actor, draft_sale, customer_a, dec!(20.00)).await;
    insert_debit_note_item_row(&mut tx, note, draft_sale, draft_item, product, dec!(20.00)).await;
    let err = tx
        .commit()
        .await
        .expect_err("debit note on a draft sale must fail");
    assert!(
        err.to_string().contains("completed sale"),
        "unexpected error: {err}"
    );

    // Customer must match the sale's customer.
    let mut tx = pool.begin().await.expect("begin customer mismatch tx");
    let note = insert_debit_note_row(&mut tx, actor, sale, customer_b, dec!(20.00)).await;
    insert_debit_note_item_row(&mut tx, note, sale, sale_item, product, dec!(20.00)).await;
    let err = tx
        .commit()
        .await
        .expect_err("debit note customer mismatch must fail");
    assert!(
        err.to_string().contains("customer does not match sale"),
        "unexpected error: {err}"
    );
}

#[sqlx::test]
async fn journal_entries_enforce_debit_note_source_uniqueness_and_balance(pool: PgPool) {
    let actor = seed_actor(&pool, "debit-entry-actor").await;
    let product = seed_product(&pool, "Flour").await;
    let (customer, ar_account) = seed_customer_with_account(&pool, "Alice").await;
    let (sale, sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(10),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let (debit_note, _) = seed_debit_note_with_item(
        &pool,
        actor,
        sale,
        sale_item,
        product,
        customer,
        dec!(20.00),
    )
    .await;
    let (second_note, _) = seed_debit_note_with_item(
        &pool,
        actor,
        sale,
        sale_item,
        product,
        customer,
        dec!(30.00),
    )
    .await;
    let revenue_account = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();

    // Missing source is rejected by source_matches_type.
    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'debit_note', $2)",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("debit_note entry requires debit_note_id");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("journal_entries_source_matches_type"),
        "{err}"
    );

    // More than one source FK is rejected by single_source.
    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, debit_note_id, sale_id, created_by)
         VALUES ($1, 'debit_note', $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(debit_note)
    .bind(sale)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("debit_note entry cannot carry another source");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("journal_entries_single_source"),
        "{err}"
    );

    // Non-document entry carrying debit_note_id is rejected.
    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, debit_note_id, created_by)
         VALUES ($1, 'receipt', $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(debit_note)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("receipt entry cannot carry debit_note_id");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("journal_entries_source_matches_type"),
        "{err}"
    );

    // Unbalanced debit note journal entry fails at COMMIT.
    let mut tx = pool.begin().await.expect("begin unbalanced debit entry tx");
    let bad_entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, debit_note_id, created_by)
         VALUES ($1, 'debit_note', $2, $3)",
    )
    .bind(bad_entry)
    .bind(second_note)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert unbalanced debit note header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $4, 'charge', 30.00, 0.00),
           ($2, $3, 2, $5, 'revenue_leg', 0.00, 29.00)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(bad_entry)
    .bind(ar_account)
    .bind(revenue_account)
    .execute(&mut *tx)
    .await
    .expect("insert unbalanced debit note lines");
    let err = tx
        .commit()
        .await
        .expect_err("unbalanced debit note entry must fail");
    assert!(
        err.to_string().contains("unbalanced"),
        "unexpected error: {err}"
    );

    // Valid balanced upward debit note entry commits and is unique per debit note.
    seed_debit_note_entry(&pool, actor, debit_note, ar_account, dec!(20.00), true).await;
    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, debit_note_id, created_by)
         VALUES ($1, 'debit_note', $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(debit_note)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("a second journal entry for the same debit note must fail");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("journal_entries_one_per_debit_note"),
        "{err}"
    );

    let (balance, outstanding): (Decimal, Decimal) = sqlx::query_as(
        "SELECT balance, outstanding_total
         FROM ledger_party_balances
         WHERE account_id = $1",
    )
    .bind(ar_account)
    .fetch_one(&pool)
    .await
    .expect("read ledger_party_balances");
    assert_eq!(balance, dec!(20.00));
    assert_eq!(outstanding, dec!(20.00));
}

#[sqlx::test]
async fn price_credit_lines_allocate_against_sale_charges_and_affect_party_balances(pool: PgPool) {
    let actor = seed_actor(&pool, "price-credit-actor").await;
    let product = seed_product(&pool, "Flour").await;
    let (customer, ar_account) = seed_customer_with_account(&pool, "Alice").await;
    let (_, _, method_id) = seed_wallet_and_method_with_account(&pool, "Cash", "Cash Method").await;
    let (sale, sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(10),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let (_, charge_line) =
        seed_sale_completion_entry(&pool, actor, sale, ar_account, dec!(100.00)).await;

    let (debit_note, _) = seed_debit_note_with_item(
        &pool,
        actor,
        sale,
        sale_item,
        product,
        customer,
        dec!(-20.00),
    )
    .await;
    let (validation_note, _) = seed_debit_note_with_item(
        &pool,
        actor,
        sale,
        sale_item,
        product,
        customer,
        dec!(-5.00),
    )
    .await;

    // price_credit must post to credit.
    let mut tx = pool.begin().await.expect("begin price_credit debit tx");
    let entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, debit_note_id, created_by)
         VALUES ($1, 'debit_note', $2, $3)",
    )
    .bind(entry)
    .bind(validation_note)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert validation entry");
    let err = sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES ($1, $2, 1, $3, 'price_credit', 5.00, 0.00)",
    )
    .bind(Uuid::now_v7())
    .bind(entry)
    .bind(ar_account)
    .execute(&mut *tx)
    .await
    .expect_err("price_credit must post to credit");
    assert!(
        err.to_string().contains("must post to credit"),
        "unexpected error: {err}"
    );
    tx.rollback().await.expect("rollback price_credit debit tx");

    // price_credit must not set counterpart_line_id.
    let mut tx = pool
        .begin()
        .await
        .expect("begin price_credit counterpart tx");
    let entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, debit_note_id, created_by)
         VALUES ($1, 'debit_note', $2, $3)",
    )
    .bind(entry)
    .bind(validation_note)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert validation entry");
    let err = sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit, counterpart_line_id)
         VALUES ($1, $2, 1, $3, 'price_credit', 0.00, 5.00, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(entry)
    .bind(ar_account)
    .bind(charge_line)
    .execute(&mut *tx)
    .await
    .expect_err("price_credit must not set counterpart_line_id");
    assert!(
        err.to_string().contains("counterpart_line_id"),
        "unexpected error: {err}"
    );
    tx.rollback()
        .await
        .expect("rollback price_credit counterpart tx");

    // price_credit must not set payment_method_id.
    let mut tx = pool.begin().await.expect("begin price_credit method tx");
    let entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, debit_note_id, created_by)
         VALUES ($1, 'debit_note', $2, $3)",
    )
    .bind(entry)
    .bind(validation_note)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert validation entry");
    let err = sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id)
         VALUES ($1, $2, 1, $3, 'price_credit', 0.00, 5.00, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(entry)
    .bind(ar_account)
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect_err("price_credit must not set payment_method_id");
    assert!(
        err.to_string().contains("payment_method_id"),
        "unexpected error: {err}"
    );
    tx.rollback()
        .await
        .expect("rollback price_credit method tx");

    // Valid downward debit note entry posts price_credit on customer_ar.
    let (debit_entry, price_credit_line) =
        seed_debit_note_entry(&pool, actor, debit_note, ar_account, dec!(20.00), false).await;

    let balances: (Decimal, Decimal, Decimal, Decimal, Decimal) = sqlx::query_as(
        "SELECT balance, charged_total, credited_total, outstanding_total, available_credit
         FROM ledger_party_balances
         WHERE account_id = $1",
    )
    .bind(ar_account)
    .fetch_one(&pool)
    .await
    .expect("read balances before allocation");
    assert_eq!(
        balances,
        (
            dec!(80.00),
            dec!(100.00),
            dec!(20.00),
            dec!(100.00),
            dec!(20.00)
        )
    );
    assert_eq!(balances.0, balances.3 - balances.4);

    // price_credit cancels open debt on the sale charge.
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 20.00)",
    )
    .bind(Uuid::now_v7())
    .bind(price_credit_line)
    .bind(charge_line)
    .execute(&pool)
    .await
    .expect("price_credit allocation must commit");

    let balances: (Decimal, Decimal, Decimal, Decimal, Decimal) = sqlx::query_as(
        "SELECT balance, charged_total, credited_total, outstanding_total, available_credit
         FROM ledger_party_balances
         WHERE account_id = $1",
    )
    .bind(ar_account)
    .fetch_one(&pool)
    .await
    .expect("read balances after allocation");
    assert_eq!(
        balances,
        (
            dec!(80.00),
            dec!(100.00),
            dec!(20.00),
            dec!(80.00),
            dec!(0.00)
        )
    );
    assert_eq!(balances.0, balances.3 - balances.4);

    // A second charge on the same account lets us probe over-allocation bounds.
    let (second_sale, _) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(5),
        dec!(10.00),
        dec!(50.00),
    )
    .await;
    let (_, second_charge) =
        seed_sale_completion_entry(&pool, actor, second_sale, ar_account, dec!(50.00)).await;
    let mut tx = pool.begin().await.expect("begin over-allocation tx");
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 1.00)",
    )
    .bind(Uuid::now_v7())
    .bind(price_credit_line)
    .bind(second_charge)
    .execute(&mut *tx)
    .await
    .expect("insert over-allocation");
    let err = tx
        .commit()
        .await
        .expect_err("over-allocating a price_credit source must fail");
    assert!(
        err.to_string().contains("exceed line amount"),
        "unexpected error: {err}"
    );

    // Reversing the debit note entry excludes its price_credit from balances.
    let mut tx = pool.begin().await.expect("begin debit note reversal tx");
    let reversal_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by)
         VALUES ($1, 'reversal', $2, $3)",
    )
    .bind(reversal_id)
    .bind(debit_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert debit note reversal header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $4, 'reversal_leg', 20.00, 0.00),
           ($2, $3, 2, $5, 'reversal_leg', 0.00, 20.00)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(reversal_id)
    .bind(ar_account)
    .bind(Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap())
    .execute(&mut *tx)
    .await
    .expect("insert debit note reversal lines");
    tx.commit().await.expect("commit debit note reversal");

    let balances: (Decimal, Decimal, Decimal, Decimal, Decimal) = sqlx::query_as(
        "SELECT balance, charged_total, credited_total, outstanding_total, available_credit
         FROM ledger_party_balances
         WHERE account_id = $1",
    )
    .bind(ar_account)
    .fetch_one(&pool)
    .await
    .expect("read balances after reversal");
    assert_eq!(
        balances,
        (
            dec!(150.00),
            dec!(150.00),
            dec!(0.00),
            dec!(150.00),
            dec!(0.00)
        )
    );
    assert_eq!(balances.0, balances.3 - balances.4);
}

#[sqlx::test]
async fn credit_note_effective_price_accepts_revalued_line_and_caps_total(pool: PgPool) {
    let actor = seed_actor(&pool, "credit-price-100-actor").await;
    let product = seed_product(&pool, "Flour").await;
    let (customer, ar_account) = seed_customer_with_account(&pool, "Alice").await;
    let (sale, sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(10),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let (debit_note, _) = seed_debit_note_with_item(
        &pool,
        actor,
        sale,
        sale_item,
        product,
        customer,
        dec!(20.00),
    )
    .await;
    seed_debit_note_entry(&pool, actor, debit_note, ar_account, dec!(20.00), true).await;

    // Original unit price is no longer accepted while the debit note is active.
    let wrong_note = try_insert_credit_note_header(&pool, sale, actor, dec!(0.00))
        .await
        .expect("insert zero-total credit note header");
    let err = try_insert_credit_note_item(
        &pool,
        wrong_note,
        sale,
        sale_item,
        product,
        dec!(1),
        dec!(10.00),
    )
    .await
    .expect_err("original price must be rejected after revaluation");
    assert!(
        err.to_string().contains("does not match sale item"),
        "unexpected error: {err}"
    );

    // Effective unit price (10 * 10 + 20) / 10 = 12.00 is accepted.
    let good_note = try_insert_credit_note_header(&pool, sale, actor, dec!(24.00))
        .await
        .expect("insert effective-price credit note");
    try_insert_credit_note_item(
        &pool,
        good_note,
        sale,
        sale_item,
        product,
        dec!(2),
        dec!(12.00),
    )
    .await
    .expect("effective unit price must be accepted");

    // Cumulative credit note total is capped at 100 + 20 = 120.
    let over = try_insert_credit_note_header(&pool, sale, actor, dec!(97.00))
        .await
        .expect_err("over-crediting effective total must be rejected");
    assert!(
        over.to_string().contains("exceeds sale"),
        "unexpected error: {over}"
    );
    try_insert_credit_note_header(&pool, sale, actor, dec!(96.00))
        .await
        .expect("credit notes up to the effective total must be accepted");
}

#[sqlx::test]
async fn credit_note_effective_price_supports_partially_paid_sale(pool: PgPool) {
    let actor = seed_actor(&pool, "credit-price-50-actor").await;
    let product = seed_product(&pool, "Flour").await;
    let (customer, ar_account) = seed_customer_with_account(&pool, "Alice").await;
    let (sale, sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(4),
        dec!(10.00),
        dec!(40.00),
    )
    .await;
    let (debit_note, _) =
        seed_debit_note_with_item(&pool, actor, sale, sale_item, product, customer, dec!(4.00))
            .await;
    seed_debit_note_entry(&pool, actor, debit_note, ar_account, dec!(4.00), true).await;

    let wrong_note = try_insert_credit_note_header(&pool, sale, actor, dec!(0.00))
        .await
        .expect("insert zero-total credit note header");
    let err = try_insert_credit_note_item(
        &pool,
        wrong_note,
        sale,
        sale_item,
        product,
        dec!(1),
        dec!(12.00),
    )
    .await
    .expect_err("original-update price must not be used for a partially paid sale");
    assert!(
        err.to_string().contains("does not match sale item"),
        "unexpected error: {err}"
    );

    // Effective price for the 50% unpaid delta = (4 * 10 + 4) / 4 = 11.00.
    let good_note = try_insert_credit_note_header(&pool, sale, actor, dec!(11.00))
        .await
        .expect("insert partial-payment credit note");
    try_insert_credit_note_item(
        &pool,
        good_note,
        sale,
        sale_item,
        product,
        dec!(1),
        dec!(11.00),
    )
    .await
    .expect("partial-payment effective unit price must be accepted");

    // Cap is 40 + 4 = 44; existing 11, so 33 more is fine and 33.01 is not.
    let over = try_insert_credit_note_header(&pool, sale, actor, dec!(33.01))
        .await
        .expect_err("over-crediting partial-payment effective total must be rejected");
    assert!(
        over.to_string().contains("exceeds sale"),
        "unexpected error: {over}"
    );
    try_insert_credit_note_header(&pool, sale, actor, dec!(33.00))
        .await
        .expect("credit notes up to the partial-payment effective total must be accepted");
}

#[sqlx::test]
async fn debit_note_reversal_restores_original_credit_note_price_and_cap(pool: PgPool) {
    let actor = seed_actor(&pool, "credit-reversal-actor").await;
    let product = seed_product(&pool, "Flour").await;
    let (customer, ar_account) = seed_customer_with_account(&pool, "Alice").await;
    let (sale, sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(10),
        dec!(10.00),
        dec!(100.00),
    )
    .await;
    let (debit_note, _) = seed_debit_note_with_item(
        &pool,
        actor,
        sale,
        sale_item,
        product,
        customer,
        dec!(20.00),
    )
    .await;
    let (debit_entry, _) =
        seed_debit_note_entry(&pool, actor, debit_note, ar_account, dec!(20.00), true).await;

    let effective_note = try_insert_credit_note_header(&pool, sale, actor, dec!(12.00))
        .await
        .expect("insert effective-price credit note before reversal");
    try_insert_credit_note_item(
        &pool,
        effective_note,
        sale,
        sale_item,
        product,
        dec!(1),
        dec!(12.00),
    )
    .await
    .expect("effective price accepted before reversal");

    let mut tx = pool.begin().await.expect("begin reversal tx");
    let reversal_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by)
         VALUES ($1, 'reversal', $2, $3)",
    )
    .bind(reversal_id)
    .bind(debit_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert reversal header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $4, 'reversal_leg', 0.00, 20.00),
           ($2, $3, 2, $5, 'reversal_leg', 20.00, 0.00)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(reversal_id)
    .bind(ar_account)
    .bind(Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap())
    .execute(&mut *tx)
    .await
    .expect("insert reversal lines");
    tx.commit().await.expect("commit reversal");

    // After reversing the +20.00 debit note, 1 unit was already credited at the
    // revalued 12.00 price, leaving 88.00 of effective value across 9 units, so
    // the reconciled unit-price range is [9.77, 9.78].
    let wrong_note = try_insert_credit_note_header(&pool, sale, actor, dec!(0.00))
        .await
        .expect("insert zero-total credit note header for rejected prices");
    let err = try_insert_credit_note_item(
        &pool,
        wrong_note,
        sale,
        sale_item,
        product,
        dec!(1),
        dec!(12.00),
    )
    .await
    .expect_err("revalued price must be rejected after reversal");
    assert!(
        err.to_string().contains("does not match sale item"),
        "unexpected error: {err}"
    );

    let err = try_insert_credit_note_item(
        &pool,
        wrong_note,
        sale,
        sale_item,
        product,
        dec!(1),
        dec!(10.00),
    )
    .await
    .expect_err("original base price must be rejected while a prior revalued credit exists");
    assert!(
        err.to_string().contains("does not match sale item"),
        "unexpected error: {err}"
    );

    let restored_note = try_insert_credit_note_header(&pool, sale, actor, dec!(9.78))
        .await
        .expect("insert reconciled-price credit note");
    try_insert_credit_note_item(
        &pool,
        restored_note,
        sale,
        sale_item,
        product,
        dec!(1),
        dec!(9.78),
    )
    .await
    .expect("reconciled remaining-value price must be accepted after reversal");

    // Existing notes now total 21.78 (12.00 + 9.78), so 78.23 overflows the
    // 100.00 ceiling while 78.22 reaches it exactly.
    let over = try_insert_credit_note_header(&pool, sale, actor, dec!(78.23))
        .await
        .expect_err("over-crediting restored total must be rejected");
    assert!(
        over.to_string().contains("exceeds sale"),
        "unexpected error: {over}"
    );
    try_insert_credit_note_header(&pool, sale, actor, dec!(78.22))
        .await
        .expect("credit notes up to the restored total must be accepted");

    // With no prior revalued credit notes, reversing a debit note restores the
    // exact original base price 10.00 under Case 1.
    let (base_sale, base_sale_item) = seed_completed_sale_with_item(
        &pool,
        actor,
        customer,
        product,
        dec!(4),
        dec!(10.00),
        dec!(40.00),
    )
    .await;
    let base_prior = try_insert_credit_note_header(&pool, base_sale, actor, dec!(10.00))
        .await
        .expect("insert base-price credit note before debit note");
    try_insert_credit_note_item(
        &pool,
        base_prior,
        base_sale,
        base_sale_item,
        product,
        dec!(1),
        dec!(10.00),
    )
    .await
    .expect("base price accepted before debit note");

    let (base_debit_note, _) = seed_debit_note_with_item(
        &pool,
        actor,
        base_sale,
        base_sale_item,
        product,
        customer,
        dec!(10.00),
    )
    .await;
    let (base_debit_entry, _) =
        seed_debit_note_entry(&pool, actor, base_debit_note, ar_account, dec!(10.00), true).await;

    let mut tx = pool.begin().await.expect("begin base reversal tx");
    let base_reversal_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by)
         VALUES ($1, 'reversal', $2, $3)",
    )
    .bind(base_reversal_id)
    .bind(base_debit_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert base reversal header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $4, 'reversal_leg', 0.00, 10.00),
           ($2, $3, 2, $5, 'reversal_leg', 10.00, 0.00)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(base_reversal_id)
    .bind(ar_account)
    .bind(Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap())
    .execute(&mut *tx)
    .await
    .expect("insert base reversal lines");
    tx.commit().await.expect("commit base reversal");

    let base_wrong = try_insert_credit_note_header(&pool, base_sale, actor, dec!(0.00))
        .await
        .expect("insert zero-total credit note header for rejected base price");
    let err = try_insert_credit_note_item(
        &pool,
        base_wrong,
        base_sale,
        base_sale_item,
        product,
        dec!(1),
        dec!(12.00),
    )
    .await
    .expect_err("non-base price must be rejected after base debit-note reversal");
    assert!(
        err.to_string().contains("does not match sale item"),
        "unexpected error: {err}"
    );

    let base_restored = try_insert_credit_note_header(&pool, base_sale, actor, dec!(10.00))
        .await
        .expect("insert base-price restored credit note");
    try_insert_credit_note_item(
        &pool,
        base_restored,
        base_sale,
        base_sale_item,
        product,
        dec!(1),
        dec!(10.00),
    )
    .await
    .expect("exact original base price must be accepted after base debit-note reversal");
}

#[rustfmt::skip]
async fn reverse_entry(pool: &PgPool, actor: Uuid, entry: Uuid, ar: Uuid, ar_debit: Decimal, ar_credit: Decimal) -> Result<(), sqlx::Error> {
    let rev = Uuid::now_v7();
    let revenue = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();
    let sql = format!("INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by) VALUES ('{rev}', 'reversal', '{entry}', '{actor}'); INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit) VALUES (gen_random_uuid(), '{rev}', 1, '{ar}', 'reversal_leg', {ar_debit}, {ar_credit}), (gen_random_uuid(), '{rev}', 2, '{revenue}', 'reversal_leg', {ar_credit}, {ar_debit});");
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(pool).await.map(|_| ())
}

#[sqlx::test]
#[rustfmt::skip]
async fn credit_note_item_allows_odd_cent_cap_without_overcredit(pool: PgPool) {
    let actor = seed_actor(&pool, "odd-cent-actor").await;
    let product = seed_product(&pool, "Flour").await;
    let (customer, ar_account) = seed_customer_with_account(&pool, "Alice").await;
    let (sale, item) = seed_completed_sale_with_item(&pool, actor, customer, product, dec!(2), dec!(10.00), dec!(20.00)).await;
    let (dn, _) = seed_debit_note_with_item(&pool, actor, sale, item, product, customer, dec!(0.01)).await;
    seed_debit_note_entry(&pool, actor, dn, ar_account, dec!(0.01), true).await;
    let rejected = try_insert_credit_note_header(&pool, sale, actor, dec!(0.00)).await.unwrap();
    let err = try_insert_credit_note_item(&pool, rejected, sale, item, product, dec!(2), dec!(10.01)).await.unwrap_err();
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    let first = try_insert_credit_note_header(&pool, sale, actor, dec!(10.01)).await.unwrap();
    try_insert_credit_note_item(&pool, first, sale, item, product, dec!(1), dec!(10.01)).await.unwrap();
    let second = try_insert_credit_note_header(&pool, sale, actor, dec!(10.00)).await.unwrap();
    try_insert_credit_note_item(&pool, second, sale, item, product, dec!(1), dec!(10.00)).await.unwrap();
}

#[sqlx::test]
#[rustfmt::skip]
async fn credit_note_item_credits_remaining_value_after_prior_return_and_debit_note(pool: PgPool) {
    let actor = seed_actor(&pool, "return-before-dn-actor").await;
    let product = seed_product(&pool, "Flour").await;
    let (customer, ar_account) = seed_customer_with_account(&pool, "Alice").await;
    let (sale, item) = seed_completed_sale_with_item(&pool, actor, customer, product, dec!(2), dec!(10.00), dec!(20.00)).await;
    let first = try_insert_credit_note_header(&pool, sale, actor, dec!(10.00)).await.unwrap();
    try_insert_credit_note_item(&pool, first, sale, item, product, dec!(1), dec!(10.00)).await.unwrap();
    let (dn, _) = seed_debit_note_with_item(&pool, actor, sale, item, product, customer, dec!(2.00)).await;
    seed_debit_note_entry(&pool, actor, dn, ar_account, dec!(2.00), true).await;
    let second = try_insert_credit_note_header(&pool, sale, actor, dec!(12.00)).await.unwrap();
    try_insert_credit_note_item(&pool, second, sale, item, product, dec!(1), dec!(12.00)).await.unwrap();
}

#[sqlx::test]
#[rustfmt::skip]
async fn debit_note_reversal_rejects_active_credit_notes_above_restored_cap(pool: PgPool) {
    let actor = seed_actor(&pool, "reversal-cap-actor").await;
    let product = seed_product(&pool, "Flour").await;
    let (customer, ar_account) = seed_customer_with_account(&pool, "Alice").await;
    let (sale, item) = seed_completed_sale_with_item(&pool, actor, customer, product, dec!(1), dec!(100.00), dec!(100.00)).await;
    let (dn, _) = seed_debit_note_with_item(&pool, actor, sale, item, product, customer, dec!(20.00)).await;
    let (dn_entry, _) = seed_debit_note_entry(&pool, actor, dn, ar_account, dec!(20.00), true).await;
    let cn = try_insert_credit_note_header(&pool, sale, actor, dec!(120.00)).await.unwrap();
    try_insert_credit_note_item(&pool, cn, sale, item, product, dec!(1), dec!(120.00)).await.unwrap();

    let err = reverse_entry(&pool, actor, dn_entry, ar_account, dec!(0.00), dec!(20.00)).await.unwrap_err();
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    let (cn_entry, rev) = (Uuid::now_v7(), Uuid::now_v7());
    let revenue = Uuid::parse_str(SALES_REVENUE_ACCOUNT).unwrap();
    let sql = format!("INSERT INTO journal_entries (id, entry_type, credit_note_id, created_by) VALUES ('{cn_entry}', 'credit_note', '{cn}', '{actor}'); INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit) VALUES (gen_random_uuid(), '{cn_entry}', 1, '{revenue}', 'revenue_leg', 120.00, 0.00), (gen_random_uuid(), '{cn_entry}', 2, '{ar_account}', 'return_credit', 0.00, 120.00); INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by) VALUES ('{rev}', 'reversal', '{cn_entry}', '{actor}'); INSERT INTO journal_lines (id, entry_id, line_no, account_id, line_kind, debit, credit) VALUES (gen_random_uuid(), '{rev}', 1, '{revenue}', 'reversal_leg', 0.00, 120.00), (gen_random_uuid(), '{rev}', 2, '{ar_account}', 'reversal_leg', 120.00, 0.00);");
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&pool).await.unwrap();

    reverse_entry(&pool, actor, dn_entry, ar_account, dec!(0.00), dec!(20.00)).await.unwrap();
}

#[sqlx::test]
async fn stock_movements_signed_quantity_covers_every_reason(pool: PgPool) {
    let actor = seed_actor(&pool, "signed-qty-actor").await;
    let product = seed_product(&pool, "Flour").await;
    let customer = seed_customer(&pool, "Alice").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let sale = seed_completed_sale(&pool, actor, customer).await;
    let (purchase, _) = seed_completed_purchase_with_item(
        &pool,
        actor,
        supplier,
        product,
        dec!(1),
        dec!(5.00),
        dec!(10.00),
    )
    .await;
    let cn = seed_credit_note(&pool, sale, actor).await;
    let pr = seed_purchase_return_on(&pool, purchase, actor).await;
    let adj = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO stock_adjustments (id, reason, note, created_by)
         VALUES ($1, 'count_correction', 'Cycle count', $2)",
    )
    .bind(adj)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed stock adjustment");

    type SignedQuantityCase = (
        &'static str,
        Decimal,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
    );
    let cases: &[SignedQuantityCase] = &[
        (
            "purchase",
            dec!(2.000),
            None,
            Some(purchase),
            None,
            None,
            None,
        ),
        ("return", dec!(2.000), None, None, Some(cn), None, None),
        (
            "purchase_return_reversal",
            dec!(2.000),
            None,
            None,
            None,
            Some(pr),
            None,
        ),
        ("adjustment", dec!(2.000), None, None, None, None, Some(adj)),
        (
            "loss_reversal",
            dec!(2.000),
            None,
            None,
            None,
            None,
            Some(adj),
        ),
        (
            "adjustment_out_reversal",
            dec!(2.000),
            None,
            None,
            None,
            None,
            Some(adj),
        ),
        ("sale", dec!(-2.000), Some(sale), None, None, None, None),
        (
            "purchase_return",
            dec!(-2.000),
            None,
            None,
            None,
            Some(pr),
            None,
        ),
        (
            "credit_note_reversal",
            dec!(-2.000),
            None,
            None,
            Some(cn),
            None,
            None,
        ),
        ("loss", dec!(-2.000), None, None, None, None, Some(adj)),
        (
            "adjustment_out",
            dec!(-2.000),
            None,
            None,
            None,
            None,
            Some(adj),
        ),
        (
            "adjustment_reversal",
            dec!(-2.000),
            None,
            None,
            None,
            None,
            Some(adj),
        ),
    ];

    for &(reason, expected_signed, sale_id, purchase_id, cn_id, pr_id, adj_id) in cases {
        let signed: Decimal = sqlx::query_scalar(
            "INSERT INTO stock_movements
                (id, product_id, reason, quantity, sale_id, purchase_id, credit_note_id, purchase_return_id, stock_adjustment_id)
             VALUES ($1, $2, $3::movement_reason, 2.000, $4, $5, $6, $7, $8)
             RETURNING signed_quantity",
        )
        .bind(Uuid::now_v7())
        .bind(product)
        .bind(reason)
        .bind(sale_id)
        .bind(purchase_id)
        .bind(cn_id)
        .bind(pr_id)
        .bind(adj_id)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|e| panic!("insert movement for {reason}: {e}"));
        assert_eq!(
            signed, expected_signed,
            "wrong signed_quantity for {reason}"
        );
    }
}

#[sqlx::test]
async fn stock_adjustments_invariants_enforce_direction_immutability_and_source(pool: PgPool) {
    let actor = seed_actor(&pool, "adj-inv-actor").await;
    let product = seed_product(&pool, "Flour").await;

    // Blank note is rejected.
    let err = sqlx::query(
        "INSERT INTO stock_adjustments (id, reason, note, created_by)
         VALUES ($1, 'damage', '   ', $2)",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("blank adjustment note must fail");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    // Loss/damage/expiration headers reject `in` items.
    for reason in ["damage", "expiration", "loss"] {
        let adj = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO stock_adjustments (id, reason, note, created_by)
             VALUES ($1, $2::stock_adjustment_reason, 'Broken bottle', $3)",
        )
        .bind(adj)
        .bind(reason)
        .bind(actor)
        .execute(&pool)
        .await
        .expect("seed loss-like adjustment");

        let err = sqlx::query(
            "INSERT INTO stock_adjustment_items (id, adjustment_id, product_id, direction, quantity)
             VALUES ($1, $2, $3, 'in', 1)",
        )
        .bind(Uuid::now_v7())
        .bind(adj)
        .bind(product)
        .execute(&pool)
        .await
        .expect_err("loss-like adjustment must reject `in` item");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

        // `out` item succeeds and is append-only.
        let item = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO stock_adjustment_items (id, adjustment_id, product_id, direction, quantity)
             VALUES ($1, $2, $3, 'out', 1)",
        )
        .bind(item)
        .bind(adj)
        .bind(product)
        .execute(&pool)
        .await
        .expect("out item must succeed");

        let err = sqlx::query("UPDATE stock_adjustment_items SET quantity = 2 WHERE id = $1")
            .bind(item)
            .execute(&pool)
            .await
            .expect_err("stock_adjustment_items must reject UPDATE");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

        // Rewriting header note is rejected; single reversal transition succeeds; second transition fails.
        let err = sqlx::query("UPDATE stock_adjustments SET note = 'Changed' WHERE id = $1")
            .bind(adj)
            .execute(&pool)
            .await
            .expect_err("stock_adjustments must reject header rewrite");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

        sqlx::query(
            "UPDATE stock_adjustments
             SET reversed_at = now(), reversed_by = $2, reversal_reason = 'Entered in error'
             WHERE id = $1",
        )
        .bind(adj)
        .bind(actor)
        .execute(&pool)
        .await
        .expect("single reversal transition must succeed");

        let err =
            sqlx::query("UPDATE stock_adjustments SET reversal_reason = 'Edited' WHERE id = $1")
                .bind(adj)
                .execute(&pool)
                .await
                .expect_err("already reversed stock_adjustment must reject UPDATE");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    }

    // New adjustment/reversal movement reasons require stock_adjustment_id.
    for reason in [
        "adjustment_out",
        "adjustment_reversal",
        "adjustment_out_reversal",
        "loss_reversal",
    ] {
        let err = sqlx::query(
            "INSERT INTO stock_movements (id, product_id, reason, quantity)
             VALUES ($1, $2, $3::movement_reason, 1)",
        )
        .bind(Uuid::now_v7())
        .bind(product)
        .bind(reason)
        .execute(&pool)
        .await
        .expect_err("new adjustment/reversal reasons must require stock_adjustment_id");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    }
}

#[sqlx::test]
async fn stock_adjustment_items_reject_inserts_into_reversed_adjustment(pool: PgPool) {
    let actor = seed_actor(&pool, "reversed-adj-actor").await;
    let product = seed_product(&pool, "Sugar").await;
    let adj = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO stock_adjustments (id, reason, note, created_by)
         VALUES ($1, 'count_correction', 'Cycle count', $2)",
    )
    .bind(adj)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed stock adjustment");
    sqlx::query(
        "UPDATE stock_adjustments
         SET reversed_at = now(), reversed_by = $2, reversal_reason = 'Entered in error'
         WHERE id = $1",
    )
    .bind(adj)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("reverse stock adjustment");

    let err = sqlx::query(
        "INSERT INTO stock_adjustment_items (id, adjustment_id, product_id, direction, quantity)
         VALUES ($1, $2, $3, 'in', 1)",
    )
    .bind(Uuid::now_v7())
    .bind(adj)
    .bind(product)
    .execute(&pool)
    .await
    .expect_err("reversed stock adjustment must reject new items");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    assert!(err.to_string().contains("reversed"), "{err}");
}

#[sqlx::test]
async fn stock_adjustments_block_deletes_multi_source_and_unit_violations(pool: PgPool) {
    let actor = seed_actor(&pool, "adj-extra-actor").await;
    let product = seed_product(&pool, "Sugar").await;
    let customer = seed_customer(&pool, "Bob").await;
    let sale = seed_completed_sale(&pool, actor, customer).await;

    let service_id = Uuid::now_v7();
    sqlx::query("INSERT INTO products (id, kind, name) VALUES ($1, 'service', 'Delivery')")
        .bind(service_id)
        .execute(&pool)
        .await
        .expect("seed service");

    let adj = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO stock_adjustments (id, reason, note, created_by)
         VALUES ($1, 'count_correction', 'Physical count', $2)",
    )
    .bind(adj)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("seed stock adjustment");

    // Services cannot appear in stock_adjustment_items.
    let err = sqlx::query(
        "INSERT INTO stock_adjustment_items (id, adjustment_id, product_id, direction, quantity)
         VALUES ($1, $2, $3, 'in', 1)",
    )
    .bind(Uuid::now_v7())
    .bind(adj)
    .bind(service_id)
    .execute(&pool)
    .await
    .expect_err("service in stock_adjustment_items must fail");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    // Whole-unit product rejects fractional quantity in stock_adjustment_items.
    let err = sqlx::query(
        "INSERT INTO stock_adjustment_items (id, adjustment_id, product_id, direction, quantity)
         VALUES ($1, $2, $3, 'in', 1.500)",
    )
    .bind(Uuid::now_v7())
    .bind(adj)
    .bind(product)
    .execute(&pool)
    .await
    .expect_err("fractional quantity on whole-unit product must fail");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    let item = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO stock_adjustment_items (id, adjustment_id, product_id, direction, quantity)
         VALUES ($1, $2, $3, 'in', 1)",
    )
    .bind(item)
    .bind(adj)
    .bind(product)
    .execute(&pool)
    .await
    .expect("seed valid adjustment item");

    // A product referenced by stock_adjustment_items cannot turn into a service.
    let err = sqlx::query("UPDATE products SET kind = 'service' WHERE id = $1")
        .bind(product)
        .execute(&pool)
        .await
        .expect_err("product with stock_adjustment_items cannot become service");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    // Append-only DELETE guards on items and header.
    let err = sqlx::query("DELETE FROM stock_adjustment_items WHERE id = $1")
        .bind(item)
        .execute(&pool)
        .await
        .expect_err("items DELETE must fail");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    let err = sqlx::query("DELETE FROM stock_adjustments WHERE id = $1")
        .bind(adj)
        .execute(&pool)
        .await
        .expect_err("header DELETE must fail");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    // single_source rejects stock_adjustment_id paired with another source FK.
    let err = sqlx::query(
        "INSERT INTO stock_movements (id, product_id, reason, quantity, sale_id, stock_adjustment_id)
         VALUES ($1, $2, 'adjustment', 1, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(product)
    .bind(sale)
    .bind(adj)
    .execute(&pool)
    .await
    .expect_err("stock_adjustment_id + sale_id must fail");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("stock_movements_single_source"),
        "{err}"
    );
}
