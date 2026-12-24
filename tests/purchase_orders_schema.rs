//! Schema and invariant tests for migration 0003 (`migrations/0003_purchase_orders.sql`).
//!
//! The migration adds stock maximums, preferred suppliers, the purchase-order
//! settings fallback, the `purchase_orders` / `purchase_order_items` documents,
//! and the 1:1 link from purchases. These tests exercise the raw database
//! constraints and triggers so the invariants hold even when application code
//! is bypassed.

use crate::common::seed_actor;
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

fn assert_check_violation(err: &sqlx::Error, constraint: &str) {
    assert_eq!(
        db_error_code(err).as_deref(),
        Some("23514"),
        "expected check violation, got: {err}"
    );
    assert_eq!(
        db_error_constraint(err).as_deref(),
        Some(constraint),
        "unexpected constraint: {err}"
    );
}

async fn seed_supplier(pool: &PgPool, name: &str) -> Uuid {
    let account_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO ledger_accounts (id, kind, normal_side)
         VALUES ($1, 'supplier_ap', 'credit')",
    )
    .bind(account_id)
    .execute(pool)
    .await
    .expect("seed supplier ledger account");

    let id = Uuid::now_v7();
    let tax_id = format!("TAX-{id}");
    sqlx::query(
        "INSERT INTO suppliers (id, ledger_account_id, name, tax_id)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(id)
    .bind(account_id)
    .bind(name)
    .bind(tax_id)
    .execute(pool)
    .await
    .expect("seed supplier");
    id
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

async fn seed_product_in_unit(pool: &PgPool, name: &str, unit_code: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO products (id, kind, name, price, unit_id)
         VALUES ($1, 'product', $2, 100.00,
                 (SELECT id FROM product_units WHERE code = $3))",
    )
    .bind(id)
    .bind(name)
    .bind(unit_code)
    .execute(pool)
    .await
    .expect("seed product in unit");
    id
}

async fn seed_draft_order(pool: &PgPool, supplier: Uuid, actor: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_orders (id, supplier_id, created_by)
         VALUES ($1, $2, $3)",
    )
    .bind(id)
    .bind(supplier)
    .bind(actor)
    .execute(pool)
    .await
    .expect("seed draft purchase order");
    id
}

async fn seed_confirmed_order(pool: &PgPool, supplier: Uuid, actor: Uuid) -> (Uuid, i64) {
    let id = seed_draft_order(pool, supplier, actor).await;
    let doc_number: i64 =
        sqlx::query_scalar("SELECT nextval('public.purchase_orders_doc_number_seq')")
            .fetch_one(pool)
            .await
            .expect("next purchase order number");
    sqlx::query(
        "UPDATE purchase_orders
         SET status = 'confirmed', doc_number = $2,
             supplier_name = 'Supplier', total = 0.00,
             confirmed_by = $3, confirmed_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(doc_number)
    .bind(actor)
    .execute(pool)
    .await
    .expect("confirm purchase order");
    (id, doc_number)
}

async fn insert_item(
    pool: &PgPool,
    order: Uuid,
    product: Uuid,
    product_name: &str,
    quantity: Decimal,
    unit_cost: Decimal,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_order_items
            (id, purchase_order_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, NULL, 'unit', $5, $6)",
    )
    .bind(id)
    .bind(order)
    .bind(product)
    .bind(product_name)
    .bind(quantity)
    .bind(unit_cost)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_purchase_link(
    pool: &PgPool,
    actor: Uuid,
    purchase_order_id: Option<Uuid>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchases (id, created_by, purchase_order_id)
         VALUES ($1, $2, $3)",
    )
    .bind(id)
    .bind(actor)
    .bind(purchase_order_id)
    .execute(pool)
    .await?;
    Ok(id)
}

// --- Products.max_stock -------------------------------------------------

#[sqlx::test(migrations = false)]
async fn migration_0003_backfills_existing_products_and_applies_over_0001_0002(pool: PgPool) {
    let migrations = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let init =
        std::fs::read_to_string(migrations.join("0001_init.sql")).expect("read 0001_init.sql");
    let unaccent = std::fs::read_to_string(migrations.join("0002_unaccent_search.sql"))
        .expect("read 0002_unaccent_search.sql");
    let purchase_orders = std::fs::read_to_string(migrations.join("0003_purchase_orders.sql"))
        .expect("read 0003_purchase_orders.sql");

    let mut conn = pool.acquire().await.expect("acquire connection");
    sqlx::raw_sql(sqlx::AssertSqlSafe(init))
        .execute(&mut *conn)
        .await
        .expect("apply 0001_init.sql");
    sqlx::raw_sql(sqlx::AssertSqlSafe(unaccent))
        .execute(&mut *conn)
        .await
        .expect("apply 0002_unaccent_search.sql");

    // Pre-existing rows: one with a minimum stock, one without, and one in a
    // fractional unit. The backfill must mirror min_stock into max_stock only
    // where a minimum was configured.
    let with_min = Uuid::now_v7();
    let without_min = Uuid::now_v7();
    let fractional = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO products (id, kind, name, price, min_stock)
         VALUES ($1, 'product', 'Flour', 100.00, 7.000)",
    )
    .bind(with_min)
    .execute(&mut *conn)
    .await
    .expect("seed pre-migration product with min_stock");
    sqlx::query(
        "INSERT INTO products (id, kind, name, price, min_stock)
         VALUES ($1, 'product', 'Rice', 100.00, NULL)",
    )
    .bind(without_min)
    .execute(&mut *conn)
    .await
    .expect("seed pre-migration product without min_stock");
    sqlx::query(
        "INSERT INTO products (id, kind, name, price, min_stock, unit_id)
         VALUES ($1, 'product', 'Sugar', 100.00, 1.250,
                 (SELECT id FROM product_units WHERE code = 'g'))",
    )
    .bind(fractional)
    .execute(&mut *conn)
    .await
    .expect("seed pre-migration fractional product");

    sqlx::raw_sql(sqlx::AssertSqlSafe(purchase_orders))
        .execute(&mut *conn)
        .await
        .expect("apply 0003_purchase_orders.sql");

    let backfilled: Option<Decimal> =
        sqlx::query_scalar("SELECT max_stock FROM products WHERE id = $1")
            .bind(with_min)
            .fetch_one(&mut *conn)
            .await
            .expect("read backfilled max_stock");
    assert_eq!(backfilled, Some(dec!(7.000)));

    let untouched: Option<Decimal> =
        sqlx::query_scalar("SELECT max_stock FROM products WHERE id = $1")
            .bind(without_min)
            .fetch_one(&mut *conn)
            .await
            .expect("read unset max_stock");
    assert_eq!(untouched, None);

    let fractional_backfill: Option<Decimal> =
        sqlx::query_scalar("SELECT max_stock FROM products WHERE id = $1")
            .bind(fractional)
            .fetch_one(&mut *conn)
            .await
            .expect("read fractional backfill");
    assert_eq!(fractional_backfill, Some(dec!(1.250)));

    // The existing singleton settings row picks up the default without a new
    // row being inserted.
    let settings_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM app_settings")
        .fetch_one(&mut *conn)
        .await
        .expect("count app_settings rows");
    assert_eq!(settings_rows, 1);
    let fallback: String =
        sqlx::query_scalar("SELECT order_supplier_fallback FROM app_settings WHERE id = true")
            .fetch_one(&mut *conn)
            .await
            .expect("read fallback default");
    assert_eq!(fallback, "last_supplier");
}

#[sqlx::test]
async fn max_stock_column_and_named_constraints_exist(pool: PgPool) {
    let column: Option<(String, Option<i32>, Option<i32>, String)> = sqlx::query_as(
        "SELECT data_type::text, numeric_precision, numeric_scale, is_nullable::text
         FROM information_schema.columns
         WHERE table_schema = 'public'
           AND table_name = 'products'
           AND column_name = 'max_stock'",
    )
    .fetch_optional(&pool)
    .await
    .expect("query max_stock column");
    assert_eq!(
        column,
        Some(("numeric".to_string(), Some(12), Some(3), "YES".to_string())),
        "products.max_stock must be nullable numeric(12,3)"
    );

    for constraint in [
        "products_max_stock_not_negative",
        "products_stock_bounds_paired",
        "products_max_stock_gte_min_stock",
        "products_service_has_no_max_stock",
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*)
             FROM pg_constraint c
             JOIN pg_class tbl ON tbl.oid = c.conrelid
             WHERE tbl.relnamespace = 'public'::regnamespace
               AND tbl.relname = 'products'
               AND c.contype = 'c'
               AND c.conname = $1",
        )
        .bind(constraint)
        .fetch_one(&pool)
        .await
        .expect("query product max_stock constraints");
        assert_eq!(count, 1, "missing CHECK constraint {constraint}");
    }
}

#[sqlx::test]
async fn max_stock_constraints_enforce_pairing_bounds_and_services(pool: PgPool) {
    // Both absent is valid; both present with max >= min is valid.
    let unset = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO products (id, kind, name, price) VALUES ($1, 'product', 'Unset', 100.00)",
    )
    .bind(unset)
    .execute(&pool)
    .await
    .expect("product without stock bounds");
    let bounded = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO products (id, kind, name, price, min_stock, max_stock)
         VALUES ($1, 'product', 'Bounded', 100.00, 5.000, 10.000)",
    )
    .bind(bounded)
    .execute(&pool)
    .await
    .expect("product with valid stock bounds");
    let equal = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO products (id, kind, name, price, min_stock, max_stock)
         VALUES ($1, 'product', 'Equal', 100.00, 5.000, 5.000)",
    )
    .bind(equal)
    .execute(&pool)
    .await
    .expect("max_stock equal to min_stock is allowed");

    // One-sided bounds are rejected.
    let err = sqlx::query(
        "INSERT INTO products (id, kind, name, price, min_stock)
         VALUES ($1, 'product', 'Min Only', 100.00, 5.000)",
    )
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .expect_err("min_stock without max_stock must be rejected");
    assert_check_violation(&err, "products_stock_bounds_paired");

    let err = sqlx::query(
        "INSERT INTO products (id, kind, name, price, max_stock)
         VALUES ($1, 'product', 'Max Only', 100.00, 5.000)",
    )
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .expect_err("max_stock without min_stock must be rejected");
    assert_check_violation(&err, "products_stock_bounds_paired");

    // Updating only one side of an existing pair is rejected too.
    let err = sqlx::query("UPDATE products SET max_stock = NULL WHERE id = $1")
        .bind(bounded)
        .execute(&pool)
        .await
        .expect_err("clearing max_stock alone must be rejected");
    assert_check_violation(&err, "products_stock_bounds_paired");
    let err = sqlx::query("UPDATE products SET min_stock = NULL WHERE id = $1")
        .bind(bounded)
        .execute(&pool)
        .await
        .expect_err("clearing min_stock alone must be rejected");
    assert_check_violation(&err, "products_stock_bounds_paired");

    // max_stock below min_stock and negative max_stock are rejected.
    let err = sqlx::query(
        "INSERT INTO products (id, kind, name, price, min_stock, max_stock)
         VALUES ($1, 'product', 'Inverted', 100.00, 10.000, 5.000)",
    )
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .expect_err("max_stock below min_stock must be rejected");
    assert_check_violation(&err, "products_max_stock_gte_min_stock");

    let err = sqlx::query(
        "INSERT INTO products (id, kind, name, price, min_stock, max_stock)
         VALUES ($1, 'product', 'Negative', 100.00, 0.000, -1.000)",
    )
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .expect_err("negative max_stock must be rejected");
    assert_eq!(
        db_error_code(&err).as_deref(),
        Some("23514"),
        "unexpected error: {err}"
    );

    // Services keep both bounds NULL.
    let err = sqlx::query(
        "INSERT INTO products (id, kind, name, price, min_stock, max_stock)
         VALUES ($1, 'service', 'Delivery', 100.00, 1.000, 5.000)",
    )
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .expect_err("service with stock bounds must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    let err = sqlx::query(
        "INSERT INTO products (id, kind, name, price, max_stock)
         VALUES ($1, 'service', 'Delivery Max', 100.00, 5.000)",
    )
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .expect_err("service with max_stock must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));

    let service = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO products (id, kind, name, price) VALUES ($1, 'service', 'Ok', 100.00)",
    )
    .bind(service)
    .execute(&pool)
    .await
    .expect("service without bounds");
    let service_max: Option<Decimal> =
        sqlx::query_scalar("SELECT max_stock FROM products WHERE id = $1")
            .bind(service)
            .fetch_one(&pool)
            .await
            .expect("read service max_stock");
    assert_eq!(service_max, None);
}

#[sqlx::test]
async fn max_stock_follows_unit_fraction_rules_and_preserves_min_stock(pool: PgPool) {
    // Fractional max_stock on the seeded whole-number unit is rejected with a
    // clear maximum-specific message; the existing minimum message is kept.
    let err = sqlx::query(
        "INSERT INTO products (id, kind, name, price, min_stock, max_stock)
         VALUES ($1, 'product', 'Crates', 100.00, 2.000, 5.500)",
    )
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .expect_err("fractional max_stock on a whole unit must fail");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));
    assert!(
        err.to_string()
            .contains("maximum stock must be a whole number in unit"),
        "unexpected error: {err}"
    );

    let err = sqlx::query(
        "INSERT INTO products (id, kind, name, price, min_stock, max_stock)
         VALUES ($1, 'product', 'Crates Min', 100.00, 2.500, 5.000)",
    )
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .expect_err("fractional min_stock on a whole unit must fail");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"));
    assert!(
        err.to_string()
            .contains("minimum stock must be a whole number in unit"),
        "unexpected error: {err}"
    );

    let whole = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO products (id, kind, name, price, min_stock, max_stock)
         VALUES ($1, 'product', 'Bottles', 100.00, 2.000, 5.000)",
    )
    .bind(whole)
    .execute(&pool)
    .await
    .expect("whole-number bounds");
    let err = sqlx::query("UPDATE products SET max_stock = 5.500 WHERE id = $1")
        .bind(whole)
        .execute(&pool)
        .await
        .expect_err("updating to fractional max_stock must fail");
    assert!(
        err.to_string()
            .contains("maximum stock must be a whole number in unit"),
        "unexpected error: {err}"
    );
    let err = sqlx::query("UPDATE products SET min_stock = 2.500 WHERE id = $1")
        .bind(whole)
        .execute(&pool)
        .await
        .expect_err("updating to fractional min_stock must fail");
    assert!(
        err.to_string()
            .contains("minimum stock must be a whole number in unit"),
        "unexpected error: {err}"
    );

    // A fractional unit accepts fractional bounds on insert and update.
    let grams = seed_product_in_unit(&pool, "Flour", "g").await;
    sqlx::query("UPDATE products SET min_stock = 1.250, max_stock = 3.750 WHERE id = $1")
        .bind(grams)
        .execute(&pool)
        .await
        .expect("grams accept fractional max_stock");
}

// --- Preferred supplier -------------------------------------------------

#[sqlx::test]
async fn preferred_supplier_is_boolean_defaulting_false_and_unique_per_product(pool: PgPool) {
    let column: Option<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT data_type::text, is_nullable::text, column_default
         FROM information_schema.columns
         WHERE table_schema = 'public'
           AND table_name = 'product_supplier_costs'
           AND column_name = 'is_preferred'",
    )
    .fetch_optional(&pool)
    .await
    .expect("query is_preferred column");
    assert_eq!(
        column,
        Some((
            "boolean".to_string(),
            "NO".to_string(),
            Some("false".to_string())
        )),
        "is_preferred must be boolean NOT NULL DEFAULT false"
    );

    let actor = seed_actor(&pool, "buyer").await;
    let product_a = seed_product(&pool, "Flour").await;
    let product_b = seed_product(&pool, "Rice").await;
    let supplier_a = seed_supplier(&pool, "Supplier A").await;
    let supplier_b = seed_supplier(&pool, "Supplier B").await;

    let purchase: Uuid =
        sqlx::query_scalar("INSERT INTO purchases (id, created_by) VALUES ($1, $2) RETURNING id")
            .bind(Uuid::now_v7())
            .bind(actor)
            .fetch_one(&pool)
            .await
            .expect("seed purchase for supplier cost FK");

    let insert_cost_sql = "INSERT INTO product_supplier_costs
        (product_id, supplier_id, current_cost, current_cost_updated_at, last_purchase_id)
        VALUES ($1, $2, 10.00, now(), $3)";
    sqlx::query(insert_cost_sql)
        .bind(product_a)
        .bind(supplier_a)
        .bind(purchase)
        .execute(&pool)
        .await
        .expect("insert first supplier cost");
    sqlx::query(insert_cost_sql)
        .bind(product_a)
        .bind(supplier_b)
        .bind(purchase)
        .execute(&pool)
        .await
        .expect("insert second supplier cost");
    sqlx::query(insert_cost_sql)
        .bind(product_b)
        .bind(supplier_a)
        .bind(purchase)
        .execute(&pool)
        .await
        .expect("insert cost for second product");

    let defaults: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT supplier_id, is_preferred FROM product_supplier_costs WHERE product_id = $1",
    )
    .bind(product_a)
    .fetch_all(&pool)
    .await
    .expect("read default is_preferred");
    assert_eq!(defaults.len(), 2);
    assert!(
        defaults.iter().all(|(_, preferred)| !*preferred),
        "is_preferred must default to false: {defaults:?}"
    );

    sqlx::query(
        "UPDATE product_supplier_costs SET is_preferred = true
         WHERE product_id = $1 AND supplier_id = $2",
    )
    .bind(product_a)
    .bind(supplier_a)
    .execute(&pool)
    .await
    .expect("mark first supplier preferred");

    let err = sqlx::query(
        "UPDATE product_supplier_costs SET is_preferred = true
         WHERE product_id = $1 AND supplier_id = $2",
    )
    .bind(product_a)
    .bind(supplier_b)
    .execute(&pool)
    .await
    .expect_err("a second preferred supplier for the same product must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");

    let preferred: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT supplier_id, is_preferred FROM product_supplier_costs
         WHERE product_id = $1 ORDER BY supplier_id",
    )
    .bind(product_a)
    .fetch_all(&pool)
    .await
    .expect("read preferred state after rejection");
    assert_eq!(
        preferred
            .iter()
            .filter(|(_, is_preferred)| *is_preferred)
            .count(),
        1,
        "rejection must leave exactly the original preferred supplier: {preferred:?}"
    );

    // The same supplier can be preferred for a different product.
    sqlx::query(
        "UPDATE product_supplier_costs SET is_preferred = true
         WHERE product_id = $1 AND supplier_id = $2",
    )
    .bind(product_b)
    .bind(supplier_a)
    .execute(&pool)
    .await
    .expect("different product may prefer its own supplier");

    // Inserting another preferred row for product_a also collides.
    let err = sqlx::query(
        "INSERT INTO product_supplier_costs
            (product_id, supplier_id, current_cost, current_cost_updated_at,
             last_purchase_id, is_preferred)
         VALUES ($1, $2, 10.00, now(), $3, true)",
    )
    .bind(product_a)
    .bind(supplier_b)
    .execute(&pool)
    .await
    .expect_err("inserting a second preferred row must collide");
    // product_a/supplier_b already exists, so the primary key or the
    // preferred index can win; the invariant is one preferred row per product.
    let existing_preferred: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM product_supplier_costs
         WHERE product_id = $1 AND is_preferred",
    )
    .bind(product_a)
    .fetch_one(&pool)
    .await
    .expect("count preferred rows");
    assert_eq!(existing_preferred, 1);
    let _ = err;
}

// --- Order supplier fallback setting -----------------------------------

#[sqlx::test]
async fn order_supplier_fallback_defaults_and_accepts_only_known_modes(pool: PgPool) {
    let column: Option<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT data_type::text, is_nullable::text, column_default
         FROM information_schema.columns
         WHERE table_schema = 'public'
           AND table_name = 'app_settings'
           AND column_name = 'order_supplier_fallback'",
    )
    .fetch_optional(&pool)
    .await
    .expect("query setting column");
    assert_eq!(
        column,
        Some((
            "text".to_string(),
            "NO".to_string(),
            Some("'last_supplier'::text".to_string())
        )),
        "order_supplier_fallback must be text NOT NULL DEFAULT 'last_supplier'"
    );

    let initial: String =
        sqlx::query_scalar("SELECT order_supplier_fallback FROM app_settings WHERE id = true")
            .fetch_one(&pool)
            .await
            .expect("read seeded default");
    assert_eq!(initial, "last_supplier");

    for mode in ["lowest_cost", "manual", "last_supplier"] {
        sqlx::query("UPDATE app_settings SET order_supplier_fallback = $1 WHERE id = true")
            .bind(mode)
            .execute(&pool)
            .await
            .unwrap_or_else(|err| panic!("mode {mode} must be accepted: {err}"));
        let stored: String =
            sqlx::query_scalar("SELECT order_supplier_fallback FROM app_settings WHERE id = true")
                .fetch_one(&pool)
                .await
                .expect("read stored mode");
        assert_eq!(stored, mode);
    }

    let err =
        sqlx::query("UPDATE app_settings SET order_supplier_fallback = 'cheapest' WHERE id = true")
            .execute(&pool)
            .await
            .expect_err("unknown fallback mode must be rejected");
    assert_check_violation(&err, "app_settings_order_supplier_fallback_check");

    let stored: String =
        sqlx::query_scalar("SELECT order_supplier_fallback FROM app_settings WHERE id = true")
            .fetch_one(&pool)
            .await
            .expect("read mode after rejected update");
    assert_eq!(
        stored, "last_supplier",
        "rejected mode must not change stored setting"
    );

    let err = sqlx::query("UPDATE app_settings SET order_supplier_fallback = NULL WHERE id = true")
        .execute(&pool)
        .await
        .expect_err("NULL fallback mode must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23502"), "{err}");
}

// --- Purchase order header constraints ---------------------------------

#[sqlx::test]
async fn purchase_order_sequence_columns_defaults_and_checks(pool: PgPool) {
    let sequence: Option<(String, i64, i64)> = sqlx::query_as(
        "SELECT data_type::text, start_value, increment_by
         FROM pg_sequences
         WHERE schemaname = 'public'
           AND sequencename = 'purchase_orders_doc_number_seq'",
    )
    .fetch_optional(&pool)
    .await
    .expect("query purchase order sequence");
    assert_eq!(
        sequence,
        Some(("bigint".to_string(), 1, 1)),
        "purchase_orders_doc_number_seq must be bigint starting at 1 stepping by 1"
    );

    let owned: i64 = sqlx::query_scalar(
        "SELECT count(*)
         FROM pg_depend d
         JOIN pg_class seq ON seq.oid = d.objid
         JOIN pg_class tbl ON tbl.oid = d.refobjid
         JOIN pg_attribute a ON a.attrelid = tbl.oid AND a.attnum = d.refobjsubid
         WHERE seq.relnamespace = 'public'::regnamespace
           AND seq.relname = 'purchase_orders_doc_number_seq'
           AND tbl.relnamespace = 'public'::regnamespace
           AND tbl.relname = 'purchase_orders'
           AND a.attname = 'doc_number'
           AND d.deptype = 'a'",
    )
    .fetch_one(&pool)
    .await
    .expect("query sequence ownership");
    assert!(
        owned > 0,
        "sequence must be owned by purchase_orders.doc_number"
    );

    let actor = seed_actor(&pool, "buyer").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;

    // A minimal draft uses status/doc_number/total defaults and timestamps.
    let draft = seed_draft_order(&pool, supplier, actor).await;
    let draft_row: (String, Option<i64>, Decimal, Option<String>, bool, bool) = sqlx::query_as(
        "SELECT status, doc_number, total, note,
                created_at IS NOT NULL, updated_at IS NOT NULL
         FROM purchase_orders WHERE id = $1",
    )
    .bind(draft)
    .fetch_one(&pool)
    .await
    .expect("read draft defaults");
    assert_eq!(draft_row.0, "draft");
    assert_eq!(draft_row.1, None);
    assert_eq!(draft_row.2, dec!(0.00));
    assert_eq!(draft_row.3, None);
    assert!(draft_row.4 && draft_row.5);

    // Draft cannot carry a number, total cannot be negative, snapshots cannot
    // be blank, and status must be one of the four known values.
    let err = sqlx::query(
        "INSERT INTO purchase_orders (id, status, doc_number, supplier_id, created_by)
         VALUES ($1, 'draft', 1, $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("draft with doc_number must be rejected");
    assert_check_violation(&err, "purchase_orders_doc_number_matches_status");

    for invalid in [
        "INSERT INTO purchase_orders (id, supplier_id, total, created_by)
         VALUES ($1, $2, -0.01, $3)",
        "INSERT INTO purchase_orders (id, supplier_id, supplier_name, created_by)
         VALUES ($1, $2, '   ', $3)",
        "INSERT INTO purchase_orders (id, supplier_id, supplier_tax_id, created_by)
         VALUES ($1, $2, '   ', $3)",
    ] {
        let err = sqlx::query(invalid)
            .bind(Uuid::now_v7())
            .bind(supplier)
            .bind(actor)
            .execute(&pool)
            .await
            .expect_err("invalid draft values must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    }

    let err = sqlx::query(
        "INSERT INTO purchase_orders (id, status, doc_number, supplier_name, supplier_id, created_by)
         VALUES ($1, 'open', 300, 'Mill Co', $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("unknown status must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    let status_constraint: i64 = sqlx::query_scalar(
        "SELECT count(*)
         FROM pg_constraint c
         JOIN pg_class tbl ON tbl.oid = c.conrelid
         WHERE tbl.relnamespace = 'public'::regnamespace
           AND tbl.relname = 'purchase_orders'
           AND c.contype = 'c'
           AND c.conname = 'purchase_orders_status_valid'",
    )
    .fetch_one(&pool)
    .await
    .expect("query status constraint");
    assert_eq!(status_constraint, 1);

    // Non-draft statuses require a supplier name, a positive doc_number and
    // their confirmation audit fields.
    let insert_confirmed = |overrides: &'static str| {
        format!(
            "INSERT INTO purchase_orders
                (id, status, doc_number, supplier_id, supplier_name, total, created_by,
                 confirmed_by, confirmed_at, cancelled_by, cancelled_at, converted_at)
             VALUES ($1, 'confirmed', 100, $2, {overrides})"
        )
    };
    let invalid_confirmed = [
        insert_confirmed("NULL, 0.00, $3, $4, now(), NULL, NULL, NULL"),
        insert_confirmed("'Mill Co', 0.00, $3, NULL, now(), NULL, NULL, NULL"),
        insert_confirmed("'Mill Co', 0.00, $3, $4, NULL, NULL, NULL, NULL"),
        insert_confirmed("'Mill Co', 0.00, $3, $4, now(), $4, now(), NULL"),
        insert_confirmed("'Mill Co', 0.00, $3, $4, now(), NULL, NULL, now()"),
    ];
    for sql in invalid_confirmed {
        let has_fourth = sql.contains("$4");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(Uuid::now_v7())
            .bind(supplier)
            .bind(actor);
        if has_fourth {
            query = query.bind(actor);
        }
        let err = query
            .execute(&pool)
            .await
            .expect_err("confirmed row with missing/inconsistent fields must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    }

    // doc_number must be positive and unique among non-null values.
    for bad_number in [0_i64, -5_i64] {
        let err = sqlx::query(
            "INSERT INTO purchase_orders
                (id, status, doc_number, supplier_id, supplier_name, total, created_by,
                 confirmed_by, confirmed_at)
             VALUES ($1, 'confirmed', $2, $3, 'Mill Co', 0.00, $4, $4, now())",
        )
        .bind(Uuid::now_v7())
        .bind(bad_number)
        .bind(supplier)
        .bind(actor)
        .execute(&pool)
        .await
        .expect_err("non-positive doc_number must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    }

    let (first, first_number) = seed_confirmed_order(&pool, supplier, actor).await;
    let err = sqlx::query(
        "INSERT INTO purchase_orders
            (id, status, doc_number, supplier_id, supplier_name, total, created_by,
             confirmed_by, confirmed_at)
         VALUES ($1, 'confirmed', $2, $3, 'Mill Co', 0.00, $4, $4, now())",
    )
    .bind(Uuid::now_v7())
    .bind(first_number)
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("duplicate doc_number must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");
    let first_status: String =
        sqlx::query_scalar("SELECT status FROM purchase_orders WHERE id = $1")
            .bind(first)
            .fetch_one(&pool)
            .await
            .expect("read first order");
    assert_eq!(first_status, "confirmed");

    // Draft audit fields and confirmed/cancelled/converted shape checks.
    let audit_rows = [
        // draft with confirmation audit fields
        "INSERT INTO purchase_orders
            (id, supplier_id, created_by, confirmed_by, confirmed_at)
         VALUES ($1, $2, $3, $3, now())",
        // draft with cancel fields
        "INSERT INTO purchase_orders
            (id, supplier_id, created_by, cancelled_by, cancelled_at)
         VALUES ($1, $2, $3, $3, now())",
        // draft with conversion timestamp
        "INSERT INTO purchase_orders
            (id, supplier_id, created_by, converted_at)
         VALUES ($1, $2, $3, now())",
        // converted missing converted_at
        "INSERT INTO purchase_orders
            (id, status, doc_number, supplier_id, supplier_name, created_by,
             confirmed_by, confirmed_at)
         VALUES ($1, 'converted', 200, $2, 'Mill Co', $3, $3, now())",
        // converted with cancel fields
        "INSERT INTO purchase_orders
            (id, status, doc_number, supplier_id, supplier_name, created_by,
             confirmed_by, confirmed_at, converted_at, cancelled_by, cancelled_at)
         VALUES ($1, 'converted', 201, $2, 'Mill Co', $3, $3, now(), now(), $3, now())",
        // cancelled missing cancelled_by
        "INSERT INTO purchase_orders
            (id, status, doc_number, supplier_id, supplier_name, created_by,
             confirmed_by, confirmed_at, cancelled_at)
         VALUES ($1, 'cancelled', 202, $2, 'Mill Co', $3, $3, now(), now())",
        // cancelled missing confirmed fields
        "INSERT INTO purchase_orders
            (id, status, doc_number, supplier_id, supplier_name, created_by,
             cancelled_by, cancelled_at)
         VALUES ($1, 'cancelled', 203, $2, 'Mill Co', $3, $3, now())",
        // cancelled with converted_at
        "INSERT INTO purchase_orders
            (id, status, doc_number, supplier_id, supplier_name, created_by,
             confirmed_by, confirmed_at, cancelled_by, cancelled_at, converted_at)
         VALUES ($1, 'cancelled', 204, $2, 'Mill Co', $3, $3, now(), $3, now(), now())",
    ];
    for sql in audit_rows {
        let err = sqlx::query(sql)
            .bind(Uuid::now_v7())
            .bind(supplier)
            .bind(actor)
            .execute(&pool)
            .await
            .expect_err("status/audit inconsistency must be rejected");
        assert_eq!(
            db_error_code(&err).as_deref(),
            Some("23514"),
            "{sql}: {err}"
        );
    }
}

// --- Purchase order lifecycle & immutability ---------------------------

#[sqlx::test]
async fn purchase_order_headers_allow_only_permitted_lifecycle_transitions(pool: PgPool) {
    let actor = seed_actor(&pool, "buyer").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;

    // Draft business fields are editable; draft can be deleted.
    let draft = seed_draft_order(&pool, supplier, actor).await;
    sqlx::query(
        "UPDATE purchase_orders
         SET supplier_name = 'Draft Supplier', supplier_tax_id = 'DRAFT-TAX',
             total = 12.34, note = 'editable'
         WHERE id = $1",
    )
    .bind(draft)
    .execute(&pool)
    .await
    .expect("draft fields must remain editable");

    let to_delete = seed_draft_order(&pool, supplier, actor).await;
    sqlx::query("DELETE FROM purchase_orders WHERE id = $1")
        .bind(to_delete)
        .execute(&pool)
        .await
        .expect("draft purchase order must be deletable");

    // draft -> confirmed is allowed and assigns the number/audit fields.
    let number: i64 = sqlx::query_scalar("SELECT nextval('public.purchase_orders_doc_number_seq')")
        .fetch_one(&pool)
        .await
        .expect("next number");
    sqlx::query(
        "UPDATE purchase_orders
         SET status = 'confirmed', doc_number = $2,
             supplier_name = 'Mill Co', supplier_tax_id = 'SUP-TAX-001',
             total = 50.00, confirmed_by = $3, confirmed_at = now()
         WHERE id = $1",
    )
    .bind(draft)
    .bind(number)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("draft -> confirmed must succeed");

    // Confirmed headers are frozen: no business edits and no delete.
    for sql in [
        "UPDATE purchase_orders SET total = 99.00 WHERE id = $1",
        "UPDATE purchase_orders SET note = 'tampered' WHERE id = $1",
        "UPDATE purchase_orders SET supplier_name = 'Other' WHERE id = $1",
        "UPDATE purchase_orders SET doc_number = doc_number + 1 WHERE id = $1",
        "UPDATE purchase_orders SET status = 'draft' WHERE id = $1",
        "DELETE FROM purchase_orders WHERE id = $1",
    ] {
        let err = sqlx::query(sql)
            .bind(draft)
            .execute(&pool)
            .await
            .expect_err("confirmed header mutation must be rejected");
        assert!(
            err.to_string().contains("immutable"),
            "unexpected error: {err}"
        );
    }
    let still_confirmed: String =
        sqlx::query_scalar("SELECT status FROM purchase_orders WHERE id = $1")
            .bind(draft)
            .fetch_one(&pool)
            .await
            .expect("confirmed order survives rejected updates");
    assert_eq!(still_confirmed, "confirmed");

    // confirmed -> converted is allowed, then converted is terminal.
    sqlx::query(
        "UPDATE purchase_orders
         SET status = 'converted', converted_at = now()
         WHERE id = $1",
    )
    .bind(draft)
    .execute(&pool)
    .await
    .expect("confirmed -> converted must succeed");
    let converted_status: String =
        sqlx::query_scalar("SELECT status FROM purchase_orders WHERE id = $1")
            .bind(draft)
            .fetch_one(&pool)
            .await
            .expect("read converted status");
    assert_eq!(converted_status, "converted");
    for sql in [
        "UPDATE purchase_orders SET note = 'after conversion' WHERE id = $1",
        "UPDATE purchase_orders SET status = 'confirmed' WHERE id = $1",
        "UPDATE purchase_orders SET status = 'cancelled',
             cancelled_by = '00000000-0000-4000-8000-000000000000', cancelled_at = now()
         WHERE id = $1",
        "DELETE FROM purchase_orders WHERE id = $1",
    ] {
        let err = sqlx::query(sql)
            .bind(draft)
            .execute(&pool)
            .await
            .expect_err("converted header mutation must be rejected");
        assert!(
            err.to_string().contains("immutable") || err.to_string().contains("transition"),
            "unexpected error: {err}"
        );
    }

    // confirmed -> cancelled is allowed, then cancelled is terminal.
    let (to_cancel, _) = seed_confirmed_order(&pool, supplier, actor).await;
    sqlx::query(
        "UPDATE purchase_orders
         SET status = 'cancelled', cancelled_by = $2, cancelled_at = now()
         WHERE id = $1",
    )
    .bind(to_cancel)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("confirmed -> cancelled must succeed");
    let cancelled_status: String =
        sqlx::query_scalar("SELECT status FROM purchase_orders WHERE id = $1")
            .bind(to_cancel)
            .fetch_one(&pool)
            .await
            .expect("read cancelled status");
    assert_eq!(cancelled_status, "cancelled");
    for sql in [
        "UPDATE purchase_orders SET note = 'after cancel' WHERE id = $1",
        "UPDATE purchase_orders SET status = 'confirmed' WHERE id = $1",
        "DELETE FROM purchase_orders WHERE id = $1",
    ] {
        let err = sqlx::query(sql)
            .bind(to_cancel)
            .execute(&pool)
            .await
            .expect_err("cancelled header mutation must be rejected");
        assert!(
            err.to_string().contains("immutable"),
            "unexpected error: {err}"
        );
    }

    // Invalid transitions out of draft are rejected and leave status intact.
    let draft_to_convert = seed_draft_order(&pool, supplier, actor).await;
    let next_number: i64 =
        sqlx::query_scalar("SELECT nextval('public.purchase_orders_doc_number_seq')")
            .fetch_one(&pool)
            .await
            .expect("next number");
    let err = sqlx::query(
        "UPDATE purchase_orders
         SET status = 'converted', doc_number = $2, supplier_name = 'Mill Co',
             confirmed_by = $3, confirmed_at = now(), converted_at = now()
         WHERE id = $1",
    )
    .bind(draft_to_convert)
    .bind(next_number)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("draft -> converted must be rejected");
    assert!(
        err.to_string().contains("transition"),
        "unexpected error: {err}"
    );

    let draft_to_cancel = seed_draft_order(&pool, supplier, actor).await;
    let next_number: i64 =
        sqlx::query_scalar("SELECT nextval('public.purchase_orders_doc_number_seq')")
            .fetch_one(&pool)
            .await
            .expect("next number");
    let err = sqlx::query(
        "UPDATE purchase_orders
         SET status = 'cancelled', doc_number = $2, supplier_name = 'Mill Co',
             confirmed_by = $3, confirmed_at = now(),
             cancelled_by = $3, cancelled_at = now()
         WHERE id = $1",
    )
    .bind(draft_to_cancel)
    .bind(next_number)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("draft -> cancelled must be rejected");
    assert!(
        err.to_string().contains("transition"),
        "unexpected error: {err}"
    );

    // Confirmed -> converted without converted_at is rejected by the CHECK.
    let (needs_timestamp, _) = seed_confirmed_order(&pool, supplier, actor).await;
    let err = sqlx::query("UPDATE purchase_orders SET status = 'converted' WHERE id = $1")
        .bind(needs_timestamp)
        .execute(&pool)
        .await
        .expect_err("converted without converted_at must fail");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    let status: String = sqlx::query_scalar("SELECT status FROM purchase_orders WHERE id = $1")
        .bind(needs_timestamp)
        .fetch_one(&pool)
        .await
        .expect("status after failed conversion");
    assert_eq!(status, "confirmed");

    // confirmed -> cancelled without cancelled_by is rejected by the CHECK.
    let (needs_cancel_actor, _) = seed_confirmed_order(&pool, supplier, actor).await;
    let err = sqlx::query(
        "UPDATE purchase_orders
         SET status = 'cancelled', cancelled_at = now()
         WHERE id = $1",
    )
    .bind(needs_cancel_actor)
    .execute(&pool)
    .await
    .expect_err("cancelled without cancelled_by must fail");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
}

// --- Purchase order items ----------------------------------------------

#[sqlx::test]
async fn purchase_order_items_enforce_snapshots_quantities_costs_and_uniqueness(pool: PgPool) {
    let actor = seed_actor(&pool, "buyer").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let order = seed_draft_order(&pool, supplier, actor).await;
    let other_order = seed_draft_order(&pool, supplier, actor).await;
    let flour = seed_product(&pool, "Flour").await;
    let sugar = seed_product(&pool, "Sugar").await;
    let grams = seed_product_in_unit(&pool, "Grams", "g").await;

    // Valid line and default timestamp.
    let item_id = insert_item(&pool, order, flour, "Flour", dec!(2.000), dec!(10.00))
        .await
        .expect("insert valid draft item");
    let created: bool =
        sqlx::query_scalar("SELECT created_at IS NOT NULL FROM purchase_order_items WHERE id = $1")
            .bind(item_id)
            .fetch_one(&pool)
            .await
            .expect("read item created_at");
    assert!(created);

    // Snapshot non-blank checks.
    for (product_name, sku, unit_code) in [
        ("   ", None, "unit"),
        ("Flour", Some("   "), "unit"),
        ("Flour", None, "   "),
    ] {
        let err = sqlx::query(
            "INSERT INTO purchase_order_items
                (id, purchase_order_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
             VALUES ($1, $2, $3, $4, $5, $6, 1.000, 10.00)",
        )
        .bind(Uuid::now_v7())
        .bind(order)
        .bind(sugar)
        .bind(product_name)
        .bind(sku)
        .bind(unit_code)
        .execute(&pool)
        .await
        .expect_err("blank item snapshot must be rejected");
        assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");
    }

    // quantity > 0 and unit_cost > 0.
    for (quantity, unit_cost, constraint) in [
        (
            dec!(0.000),
            dec!(10.00),
            "purchase_order_items_quantity_positive",
        ),
        (
            dec!(-1.000),
            dec!(10.00),
            "purchase_order_items_quantity_positive",
        ),
        (
            dec!(1.000),
            dec!(0.00),
            "purchase_order_items_unit_cost_positive",
        ),
        (
            dec!(1.000),
            dec!(-0.01),
            "purchase_order_items_unit_cost_positive",
        ),
    ] {
        let err = sqlx::query(
            "INSERT INTO purchase_order_items
                (id, purchase_order_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
             VALUES ($1, $2, $3, 'Sugar', NULL, 'unit', $4, $5)",
        )
        .bind(Uuid::now_v7())
        .bind(order)
        .bind(sugar)
        .bind(quantity)
        .bind(unit_cost)
        .execute(&pool)
        .await
        .expect_err("non-positive quantity/unit_cost must be rejected");
        assert_check_violation(&err, constraint);
    }

    // One line per product per order, while another order may repeat it.
    let err = sqlx::query(
        "INSERT INTO purchase_order_items
            (id, purchase_order_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, 'Flour', NULL, 'unit', 1.000, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(order)
    .bind(flour)
    .execute(&pool)
    .await
    .expect_err("duplicate product on same order must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("purchase_order_items_unique_product"),
        "{err}"
    );
    insert_item(&pool, other_order, flour, "Flour", dec!(1.000), dec!(9.00))
        .await
        .expect("same product on another order is allowed");

    // The product quantity rule mirrors purchase_items: services and
    // fractional quantities on whole-number units are rejected; measured
    // units accept fractions.
    let service = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO products (id, kind, name, price) VALUES ($1, 'service', 'Delivery', 100.00)",
    )
    .bind(service)
    .execute(&pool)
    .await
    .expect("seed service");
    let err = insert_item(
        &pool,
        other_order,
        service,
        "Delivery",
        dec!(1.000),
        dec!(10.00),
    )
    .await
    .expect_err("service item must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    let err = insert_item(&pool, other_order, sugar, "Sugar", dec!(1.500), dec!(10.00))
        .await
        .expect_err("fractional quantity on whole unit must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23514"), "{err}");

    insert_item(&pool, other_order, grams, "Grams", dec!(1.500), dec!(10.00))
        .await
        .expect("fractional quantity on measured unit must be accepted");

    // Deleting a draft order cascades its items.
    let cascade_order = seed_draft_order(&pool, supplier, actor).await;
    insert_item(
        &pool,
        cascade_order,
        sugar,
        "Sugar",
        dec!(1.000),
        dec!(10.00),
    )
    .await
    .expect("insert item for cascade check");
    sqlx::query("DELETE FROM purchase_orders WHERE id = $1")
        .bind(cascade_order)
        .execute(&pool)
        .await
        .expect("delete draft order with item");
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM purchase_order_items WHERE purchase_order_id = $1",
    )
    .bind(cascade_order)
    .fetch_one(&pool)
    .await
    .expect("count cascaded items");
    assert_eq!(remaining, 0);
}

#[sqlx::test]
async fn purchase_order_items_are_mutable_only_while_parent_is_draft(pool: PgPool) {
    let actor = seed_actor(&pool, "buyer").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let flour = seed_product(&pool, "Flour").await;
    let sugar = seed_product(&pool, "Sugar").await;

    let confirmed = seed_draft_order(&pool, supplier, actor).await;
    let confirmed_item = insert_item(&pool, confirmed, flour, "Flour", dec!(2.000), dec!(10.00))
        .await
        .expect("seed item before confirm");
    let draft = seed_draft_order(&pool, supplier, actor).await;
    let draft_item = insert_item(&pool, draft, sugar, "Sugar", dec!(1.000), dec!(5.00))
        .await
        .expect("seed draft item");

    sqlx::query(
        "UPDATE purchase_orders
         SET status = 'confirmed', doc_number = nextval('public.purchase_orders_doc_number_seq'),
             supplier_name = 'Mill Co', confirmed_by = $2, confirmed_at = now()
         WHERE id = $1",
    )
    .bind(confirmed)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("confirm parent order");

    // Inserting, updating, deleting, or reparenting confirmed items is rejected.
    let err = sqlx::query(
        "INSERT INTO purchase_order_items
            (id, purchase_order_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, 'Sugar', NULL, 'unit', 1.000, 5.00)",
    )
    .bind(Uuid::now_v7())
    .bind(confirmed)
    .bind(sugar)
    .execute(&pool)
    .await
    .expect_err("insert into confirmed order must be rejected");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    for sql in [
        "UPDATE purchase_order_items SET quantity = 9.000 WHERE id = $1",
        "UPDATE purchase_order_items SET unit_cost = 99.00 WHERE id = $1",
        "DELETE FROM purchase_order_items WHERE id = $1",
        "UPDATE purchase_order_items SET purchase_order_id = '00000000-0000-4000-8000-000000000000' WHERE id = $1",
    ] {
        let err = sqlx::query(sql)
            .bind(confirmed_item)
            .execute(&pool)
            .await
            .expect_err("item mutation after parent confirmation must be rejected");
        assert!(
            err.to_string().contains("immutable"),
            "unexpected error: {err}"
        );
    }

    // Moving a draft item into a confirmed order is rejected.
    let err = sqlx::query("UPDATE purchase_order_items SET purchase_order_id = $1 WHERE id = $2")
        .bind(confirmed)
        .bind(draft_item)
        .execute(&pool)
        .await
        .expect_err("moving draft item into confirmed order must be rejected");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    // The draft item remains mutable and the confirmed item unchanged.
    sqlx::query("UPDATE purchase_order_items SET quantity = 3.000 WHERE id = $1")
        .bind(draft_item)
        .execute(&pool)
        .await
        .expect("draft item remains editable");
    let confirmed_quantity: Decimal =
        sqlx::query_scalar("SELECT quantity FROM purchase_order_items WHERE id = $1")
            .bind(confirmed_item)
            .fetch_one(&pool)
            .await
            .expect("read confirmed item quantity");
    assert_eq!(confirmed_quantity, dec!(2.000));

    // Deleting the confirmed header is blocked too, so its items stay put.
    let err = sqlx::query("DELETE FROM purchase_orders WHERE id = $1")
        .bind(confirmed)
        .execute(&pool)
        .await
        .expect_err("confirmed order must not be deletable");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );
}

// --- Purchase link -----------------------------------------------------

#[sqlx::test]
async fn purchases_link_is_optional_unique_and_restricts_order_delete(pool: PgPool) {
    let actor = seed_actor(&pool, "buyer").await;
    let supplier = seed_supplier(&pool, "Mill Co").await;
    let order_a = seed_draft_order(&pool, supplier, actor).await;
    let order_b = seed_draft_order(&pool, supplier, actor).await;

    let actor_a = seed_actor(&pool, "buyer-a").await;
    let actor_b = seed_actor(&pool, "buyer-b").await;
    let actor_c = seed_actor(&pool, "buyer-c").await;
    let actor_d = seed_actor(&pool, "buyer-d").await;
    let actor_e = seed_actor(&pool, "buyer-e").await;
    let actor_f = seed_actor(&pool, "buyer-f").await;

    // Existing behavior: purchases still accept no order link, multiple nulls
    // allowed, and default to draft.
    let unlinked_a = seed_purchase_link(&pool, actor_a, None)
        .await
        .expect("seed unlinked purchase");
    let unlinked_b = seed_purchase_link(&pool, actor_b, None)
        .await
        .expect("seed second unlinked purchase");
    let unlinked_status: String =
        sqlx::query_scalar("SELECT status FROM purchases WHERE id IN ($1, $2) LIMIT 1")
            .bind(unlinked_a)
            .bind(unlinked_b)
            .fetch_one(&pool)
            .await
            .expect("read default purchase status");
    assert_eq!(unlinked_status, "draft");

    // One linked purchase per order, and an order link may be reused only
    // once (unique partial index).
    let linked = seed_purchase_link(&pool, actor_c, Some(order_a))
        .await
        .expect("first linked purchase");
    let err = seed_purchase_link(&pool, actor_d, Some(order_a))
        .await
        .expect_err("second purchase for same order must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");

    let linked_other = seed_purchase_link(&pool, actor_e, Some(order_b))
        .await
        .expect("another order may have its own purchase");
    assert_ne!(linked, linked_other);

    // FK rejects a dangling order reference.
    let err = seed_purchase_link(&pool, actor_f, Some(Uuid::now_v7()))
        .await
        .expect_err("unknown purchase_order_id must fail FK");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"), "{err}");

    // ON DELETE RESTRICT prevents deleting the order while a linked purchase
    // exists, even though the order itself is still a deletable draft.
    let err = sqlx::query("DELETE FROM purchase_orders WHERE id = $1")
        .bind(order_a)
        .execute(&pool)
        .await
        .expect_err("deleting an order with a linked purchase must be restricted");
    assert_eq!(db_error_code(&err).as_deref(), Some("23001"), "{err}");
    let still_there: i64 = sqlx::query_scalar("SELECT count(*) FROM purchase_orders WHERE id = $1")
        .bind(order_a)
        .fetch_one(&pool)
        .await
        .expect("count restricted order");
    assert_eq!(still_there, 1);
    let link_after: Option<Uuid> =
        sqlx::query_scalar("SELECT purchase_order_id FROM purchases WHERE id = $1")
            .bind(linked)
            .fetch_one(&pool)
            .await
            .expect("read surviving link");
    assert_eq!(link_after, Some(order_a));

    // Removing the linked purchase draft frees the order for deletion.
    sqlx::query("DELETE FROM purchases WHERE id = $1")
        .bind(linked)
        .execute(&pool)
        .await
        .expect("delete linked purchase draft");
    sqlx::query("DELETE FROM purchase_orders WHERE id = $1")
        .bind(order_a)
        .execute(&pool)
        .await
        .expect("order deletion succeeds once link is gone");
}

// --- Manual and linked draft coexistence (migration 0004) --------------

#[sqlx::test]
async fn manual_and_linked_drafts_coexist_and_manual_index_scopes_to_unlinked(pool: PgPool) {
    let actor = seed_actor(&pool, "draft-coexist").await;
    let other_actor = seed_actor(&pool, "draft-coexist-other").await;
    let supplier = seed_supplier(&pool, "Draft Coexist Mill").await;
    let order_a = seed_confirmed_order(&pool, supplier, actor).await.0;
    let order_b = seed_confirmed_order(&pool, supplier, actor).await.0;

    let manual = seed_purchase_link(&pool, actor, None)
        .await
        .expect("manual draft");
    let linked_a = seed_purchase_link(&pool, actor, Some(order_a))
        .await
        .expect("linked draft coexists with the operator's manual draft");
    let linked_b = seed_purchase_link(&pool, actor, Some(order_b))
        .await
        .expect("multiple linked drafts for different orders are allowed");
    assert_ne!(manual, linked_a);
    assert_ne!(linked_a, linked_b);

    // The per-user open-draft index covers unlinked manual drafts only.
    let predicate: Option<String> = sqlx::query_scalar(
        "SELECT pg_get_expr(i.indpred, i.indrelid)
         FROM pg_index i
         JOIN pg_class idx ON idx.oid = i.indexrelid
         WHERE idx.relnamespace = 'public'::regnamespace
           AND idx.relname = 'purchases_one_open_draft_per_user_idx'
           AND i.indisunique
           AND i.indisvalid",
    )
    .fetch_optional(&pool)
    .await
    .expect("query manual draft index predicate");
    let predicate = predicate.expect("purchases_one_open_draft_per_user_idx must exist");
    assert!(
        predicate.contains("status = 'draft'"),
        "index predicate: {predicate}"
    );
    assert!(
        predicate.contains("purchase_order_id IS NULL"),
        "index predicate must exclude linked drafts: {predicate}"
    );

    // A second unlinked manual draft for the same actor remains rejected.
    let err = seed_purchase_link(&pool, actor, None)
        .await
        .expect_err("second manual draft must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("purchases_one_open_draft_per_user_idx"),
        "{err}"
    );

    // A second linked draft for the same order remains rejected.
    let err = seed_purchase_link(&pool, other_actor, Some(order_a))
        .await
        .expect_err("second purchase for the same order must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23505"), "{err}");

    let linked_drafts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM purchases
         WHERE created_by = $1 AND status = 'draft' AND purchase_order_id IS NOT NULL",
    )
    .bind(actor)
    .fetch_one(&pool)
    .await
    .expect("count linked drafts");
    assert_eq!(linked_drafts, 2);
    let manual_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM purchases
         WHERE id = $1 AND status = 'draft' AND purchase_order_id IS NULL",
    )
    .bind(manual)
    .fetch_one(&pool)
    .await
    .expect("manual draft row");
    assert_eq!(manual_rows, 1);
}
