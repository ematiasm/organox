//! Purchase-orders (Pedidos) integration tests for T4.
//!
//! Covers supplier resolution, generation preview eligibility/pending logic,
//! draft creation from preview lines, reads, validation, authentication, and
//! the guarantee that Pedidos never move stock or the ledger.

use crate::common::{app, seed_user_with_password};

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, TimeZone, Utc};
use organox::auth::model::Role;
use organox::catalog::model::ProductKind;
use organox::catalog::service::{self as catalog, CreateProductInput};
use organox::settings::model::OrderSupplierFallback;
use organox::settings::repository as settings_repo;
use organox::suppliers::service::{self as suppliers, CreateSupplierInput};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

async fn login_cookie(pool: &PgPool, username: &str, password: &str) -> String {
    let response = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "username": username, "password": password }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "login must succeed");
    response
        .headers()
        .get(header::SET_COOKIE)
        .expect("Set-Cookie header")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

async fn send(
    pool: &PgPool,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, String, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    let request = match body {
        Some(value) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(value.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = app(pool.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, content_type, parsed)
}

async fn seed_product(
    pool: &PgPool,
    name: &str,
    sku: Option<&str>,
    cost: Option<Decimal>,
    min_stock: Option<Decimal>,
    max_stock: Option<Decimal>,
) -> Uuid {
    catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: sku.map(str::to_string),
            barcode: None,
            name: name.to_string(),
            description: None,
            price: Some(dec!(100.00)),
            cost,
            markup_percent: None,
            min_stock,
            max_stock,
        },
    )
    .await
    .expect("seed product")
}

async fn seed_service(pool: &PgPool, name: &str) -> Uuid {
    catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Service,
            sku: None,
            barcode: None,
            name: name.to_string(),
            description: None,
            price: Some(dec!(100.00)),
            cost: None,
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect("seed service")
}

async fn assign_unit_and_bounds(
    pool: &PgPool,
    product_id: Uuid,
    unit_code: &str,
    min_stock: Option<Decimal>,
    max_stock: Option<Decimal>,
) {
    let unit_id: Uuid = sqlx::query_scalar("SELECT id FROM product_units WHERE code = $1")
        .bind(unit_code)
        .fetch_one(pool)
        .await
        .expect("unit id");
    sqlx::query("UPDATE products SET unit_id = $2, min_stock = $3, max_stock = $4 WHERE id = $1")
        .bind(product_id)
        .bind(unit_id)
        .bind(min_stock)
        .bind(max_stock)
        .execute(pool)
        .await
        .expect("assign unit and bounds");
}

async fn seed_supplier(pool: &PgPool, name: &str, tax_id: Option<&str>) -> Uuid {
    suppliers::create_supplier(
        pool,
        CreateSupplierInput {
            name: name.to_string(),
            tax_id: tax_id.map(str::to_string),
            email: None,
            phone: None,
            credit_limit: None,
            payment_term_days: None,
        },
    )
    .await
    .expect("seed supplier")
}

async fn deactivate_supplier_direct(pool: &PgPool, supplier_id: Uuid) {
    sqlx::query("UPDATE suppliers SET is_active = false WHERE id = $1")
        .bind(supplier_id)
        .execute(pool)
        .await
        .expect("deactivate supplier");
}

async fn deactivate_product_direct(pool: &PgPool, product_id: Uuid) {
    sqlx::query("UPDATE products SET is_active = false WHERE id = $1")
        .bind(product_id)
        .execute(pool)
        .await
        .expect("deactivate product");
}

async fn add_stock(pool: &PgPool, product_id: Uuid, quantity: Decimal) {
    sqlx::query(
        "INSERT INTO stock_movements (id, product_id, reason, quantity)
         VALUES ($1, $2, 'adjustment', $3)",
    )
    .bind(Uuid::now_v7())
    .bind(product_id)
    .bind(quantity)
    .execute(pool)
    .await
    .expect("seed stock movement");
}

#[allow(clippy::too_many_arguments)]
async fn seed_completed_purchase_at(
    pool: &PgPool,
    actor: Uuid,
    supplier_id: Uuid,
    supplier_name: &str,
    product_id: Uuid,
    product_name: &str,
    unit_cost: Decimal,
    completed_at: DateTime<Utc>,
) -> Uuid {
    let purchase_id = Uuid::now_v7();
    let doc_number: i64 = sqlx::query_scalar("SELECT nextval('public.purchases_doc_number_seq')")
        .fetch_one(pool)
        .await
        .expect("purchase doc number");
    sqlx::query(
        "INSERT INTO purchases (id, status, supplier_id, created_by)
         VALUES ($1, 'draft', $2, $3)",
    )
    .bind(purchase_id)
    .bind(supplier_id)
    .bind(actor)
    .execute(pool)
    .await
    .expect("seed draft purchase");
    sqlx::query(
        "INSERT INTO purchase_items
            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, NULL, 'unit', 1, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(purchase_id)
    .bind(product_id)
    .bind(product_name)
    .bind(unit_cost)
    .execute(pool)
    .await
    .expect("seed draft purchase item");
    sqlx::query(
        "UPDATE purchases
         SET status = 'completed', doc_number = $2, supplier_name = $3,
             total = $4, completed_by = $5, completed_at = $6
         WHERE id = $1",
    )
    .bind(purchase_id)
    .bind(doc_number)
    .bind(supplier_name)
    .bind(unit_cost)
    .bind(actor)
    .bind(completed_at)
    .execute(pool)
    .await
    .expect("complete seeded purchase");
    purchase_id
}

#[allow(clippy::too_many_arguments)]
async fn link_supplier_cost(
    pool: &PgPool,
    actor: Uuid,
    product_id: Uuid,
    product_name: &str,
    supplier_id: Uuid,
    supplier_name: &str,
    cost: Decimal,
    preferred: bool,
    completed_at: DateTime<Utc>,
) {
    let purchase_id = seed_completed_purchase_at(
        pool,
        actor,
        supplier_id,
        supplier_name,
        product_id,
        product_name,
        cost,
        completed_at,
    )
    .await;
    sqlx::query(
        "INSERT INTO product_supplier_costs
            (product_id, supplier_id, current_cost, previous_cost,
             current_cost_updated_at, last_purchase_id, is_preferred)
         VALUES ($1, $2, $3, NULL, $4, $5, $6)",
    )
    .bind(product_id)
    .bind(supplier_id)
    .bind(cost)
    .bind(completed_at)
    .bind(purchase_id)
    .bind(preferred)
    .execute(pool)
    .await
    .expect("seed product supplier cost");
}

async fn seed_order_with_item(
    pool: &PgPool,
    actor: Uuid,
    supplier_id: Uuid,
    product_id: Uuid,
    product_name: &str,
    quantity: Decimal,
    status: &str,
) -> Uuid {
    let order_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_orders (id, supplier_id, created_by)
         VALUES ($1, $2, $3)",
    )
    .bind(order_id)
    .bind(supplier_id)
    .bind(actor)
    .execute(pool)
    .await
    .expect("seed draft order");

    sqlx::query(
        "INSERT INTO purchase_order_items
            (id, purchase_order_id, product_id, product_name, sku, unit_code,
             quantity, unit_cost)
         VALUES ($1, $2, $3, $4, NULL, 'unit', $5, 1.00)",
    )
    .bind(Uuid::now_v7())
    .bind(order_id)
    .bind(product_id)
    .bind(product_name)
    .bind(quantity)
    .execute(pool)
    .await
    .expect("seed order item");

    match status {
        "draft" => {}
        "confirmed" | "converted" | "cancelled" => {
            let doc_number: i64 =
                sqlx::query_scalar("SELECT nextval('public.purchase_orders_doc_number_seq')")
                    .fetch_one(pool)
                    .await
                    .expect("order doc number");
            sqlx::query(
                "UPDATE purchase_orders
                 SET status = 'confirmed', doc_number = $2, supplier_name = 'Supplier',
                     total = 0.00, confirmed_by = $3, confirmed_at = now()
                 WHERE id = $1",
            )
            .bind(order_id)
            .bind(doc_number)
            .bind(actor)
            .execute(pool)
            .await
            .expect("seed confirmed order");
            match status {
                "converted" => {
                    sqlx::query(
                        "UPDATE purchase_orders
                         SET status = 'converted', converted_at = now()
                         WHERE id = $1",
                    )
                    .bind(order_id)
                    .execute(pool)
                    .await
                    .expect("seed converted order");
                }
                "cancelled" => {
                    sqlx::query(
                        "UPDATE purchase_orders
                         SET status = 'cancelled', cancelled_by = $2, cancelled_at = now()
                         WHERE id = $1",
                    )
                    .bind(order_id)
                    .bind(actor)
                    .execute(pool)
                    .await
                    .expect("seed cancelled order");
                }
                _ => {}
            }
        }
        other => panic!("unexpected status {other}"),
    }
    order_id
}

async fn counts(pool: &PgPool) -> (i64, i64, i64, i64) {
    let orders: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM purchase_orders")
        .fetch_one(pool)
        .await
        .unwrap();
    let items: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM purchase_order_items")
        .fetch_one(pool)
        .await
        .unwrap();
    let movements: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM stock_movements")
        .fetch_one(pool)
        .await
        .unwrap();
    let entries: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries")
        .fetch_one(pool)
        .await
        .unwrap();
    (orders, items, movements, entries)
}

fn find_line(lines: &[Value], product_id: Uuid) -> &Value {
    lines
        .iter()
        .find(|line| line["product_id"] == product_id.to_string())
        .unwrap_or_else(|| panic!("missing preview line for product {product_id}"))
}

// --- Authentication -----------------------------------------------------

#[sqlx::test]
async fn purchase_order_routes_require_authentication(pool: PgPool) {
    for (method, uri, body) in [
        ("GET", "/api/v1/purchase-orders/generation-preview", None),
        ("GET", "/api/v1/purchase-orders", None),
        (
            "GET",
            "/api/v1/purchase-orders/00000000-0000-0000-0000-000000000000",
            None,
        ),
        ("POST", "/api/v1/purchase-orders", Some(json!([]))),
    ] {
        let (status, content_type, body) = send(&pool, method, uri, None, body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
        assert!(
            content_type.starts_with("application/problem+json"),
            "{method} {uri} must answer problem+json, body: {body}"
        );
    }
}

// --- Generation preview -------------------------------------------------

#[sqlx::test]
async fn preview_eligibility_stock_and_pending_subtraction(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "preview_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "preview_owner", &password).await;
    let supplier = seed_supplier(&pool, "Pending Supplier", None).await;
    let other_supplier = seed_supplier(&pool, "Other Supplier", None).await;

    let at_min = seed_product(
        &pool,
        "At Min",
        None,
        Some(dec!(10.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    add_stock(&pool, at_min, dec!(5)).await;

    let below_min = seed_product(
        &pool,
        "Below Min",
        Some("BELOW"),
        Some(dec!(10.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    add_stock(&pool, below_min, dec!(3)).await;

    let pending_product = seed_product(
        &pool,
        "Pending Product",
        None,
        Some(dec!(10.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    add_stock(&pool, pending_product, dec!(2)).await;
    // Pending sums draft + confirmed across suppliers; converted, cancelled
    // and purchase drafts do not count.
    seed_order_with_item(
        &pool,
        actor,
        supplier,
        pending_product,
        "Pending Product",
        dec!(2),
        "draft",
    )
    .await;
    seed_order_with_item(
        &pool,
        actor,
        other_supplier,
        pending_product,
        "Pending Product",
        dec!(2),
        "confirmed",
    )
    .await;
    seed_order_with_item(
        &pool,
        actor,
        supplier,
        pending_product,
        "Pending Product",
        dec!(4),
        "converted",
    )
    .await;
    seed_order_with_item(
        &pool,
        actor,
        supplier,
        pending_product,
        "Pending Product",
        dec!(3),
        "cancelled",
    )
    .await;
    // A purchase draft with the same product must not count as pending.
    let purchase_draft = Uuid::now_v7();
    sqlx::query("INSERT INTO purchases (id, status, created_by) VALUES ($1, 'draft', $2)")
        .bind(purchase_draft)
        .bind(actor)
        .execute(&pool)
        .await
        .expect("seed purchase draft");
    sqlx::query(
        "INSERT INTO purchase_items
            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, 'Pending Product', NULL, 'unit', 5, 1.00)",
    )
    .bind(Uuid::now_v7())
    .bind(purchase_draft)
    .bind(pending_product)
    .execute(&pool)
    .await
    .expect("seed purchase draft item");

    let covered = seed_product(
        &pool,
        "Covered By Pending",
        None,
        Some(dec!(10.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    add_stock(&pool, covered, dec!(5)).await;
    seed_order_with_item(
        &pool,
        actor,
        supplier,
        covered,
        "Covered By Pending",
        dec!(5),
        "draft",
    )
    .await;

    let above_min = seed_product(
        &pool,
        "Above Min",
        None,
        Some(dec!(10.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    add_stock(&pool, above_min, dec!(6)).await;

    let no_bounds = seed_product(&pool, "No Bounds", None, Some(dec!(10.00)), None, None).await;
    add_stock(&pool, no_bounds, dec!(1)).await;

    let inactive = seed_product(
        &pool,
        "Inactive",
        None,
        Some(dec!(10.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    deactivate_product_direct(&pool, inactive).await;

    let fractional = seed_product(&pool, "Fractional", None, None, None, None).await;
    assign_unit_and_bounds(&pool, fractional, "g", Some(dec!(2.5)), Some(dec!(5))).await;
    add_stock(&pool, fractional, dec!(1)).await;

    let zero_min = seed_product(&pool, "Zero Min", None, None, Some(dec!(0)), Some(dec!(4))).await;

    let before = counts(&pool).await;
    let after_stock_entries: (i64, i64) = {
        let movements: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM stock_movements")
            .fetch_one(&pool)
            .await
            .unwrap();
        let entries: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries")
            .fetch_one(&pool)
            .await
            .unwrap();
        (movements, entries)
    };

    let (status, _, body) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders/generation-preview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "preview must answer 200: {body}");
    let lines = body["lines"].as_array().expect("preview lines array");
    let line_ids: Vec<&str> = lines
        .iter()
        .map(|line| line["product_id"].as_str().unwrap())
        .collect();

    let at_min_line = find_line(lines, at_min);
    assert_eq!(at_min_line["product_name"], "At Min");
    assert_eq!(at_min_line["unit_code"], "unit");
    assert_eq!(at_min_line["current_stock"], "5");
    assert_eq!(at_min_line["min_stock"], "5");
    assert_eq!(at_min_line["max_stock"], "10");
    assert_eq!(at_min_line["pending_quantity"], "0");
    assert_eq!(at_min_line["suggested_quantity"], "5");
    assert_eq!(at_min_line["supplier_id"], Value::Null);
    assert_eq!(at_min_line["supplier_name"], Value::Null);
    assert_eq!(at_min_line["resolution_reason"], "no_active_supplier");
    assert_eq!(at_min_line["estimated_unit_cost"], "10.00");

    let below_line = find_line(lines, below_min);
    assert_eq!(below_line["current_stock"], "3");
    assert_eq!(below_line["suggested_quantity"], "7");
    assert_eq!(below_line["product_sku"], "BELOW");

    let pending_line = find_line(lines, pending_product);
    assert_eq!(pending_line["current_stock"], "2");
    assert_eq!(pending_line["pending_quantity"], "4");
    assert_eq!(pending_line["suggested_quantity"], "4");

    let fractional_line = find_line(lines, fractional);
    assert_eq!(fractional_line["unit_code"], "g");
    assert_eq!(fractional_line["current_stock"], "1");
    assert_eq!(fractional_line["min_stock"], "2.5");
    assert_eq!(fractional_line["max_stock"], "5");
    assert_eq!(fractional_line["suggested_quantity"], "4");
    assert_eq!(fractional_line["estimated_unit_cost"], Value::Null);

    let zero_line = find_line(lines, zero_min);
    assert_eq!(zero_line["suggested_quantity"], "4");
    assert_eq!(zero_line["estimated_unit_cost"], Value::Null);

    for excluded in [covered, above_min, no_bounds, inactive] {
        assert!(
            !line_ids.contains(&excluded.to_string().as_str()),
            "product {excluded} must not appear in preview"
        );
    }

    let after = counts(&pool).await;
    assert_eq!(
        before, after,
        "preview must not create orders or mutate stock/ledger"
    );
    let (movements, entries) = after_stock_entries;
    let now_movements: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM stock_movements")
        .fetch_one(&pool)
        .await
        .unwrap();
    let now_entries: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!((movements, entries), (now_movements, now_entries));
}

// --- Supplier resolver --------------------------------------------------

#[sqlx::test]
async fn preview_resolver_preferred_sole_inactive_last_and_tie(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "resolver_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "resolver_owner", &password).await;
    let t1 = Utc.with_ymd_and_hms(2026, 1, 10, 10, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 1, 11, 10, 0, 0).unwrap();

    // Preferred wins over fallback/latest.
    let preferred_product = seed_product(
        &pool,
        "Preferred Product",
        None,
        Some(dec!(50.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    let s1 = seed_supplier(&pool, "Supplier One", None).await;
    let s2 = seed_supplier(&pool, "Supplier Two", None).await;
    link_supplier_cost(
        &pool,
        actor,
        preferred_product,
        "Preferred Product",
        s1,
        "Supplier One",
        dec!(100.00),
        true,
        t1,
    )
    .await;
    link_supplier_cost(
        &pool,
        actor,
        preferred_product,
        "Preferred Product",
        s2,
        "Supplier Two",
        dec!(50.00),
        false,
        t2,
    )
    .await;

    // Inactive preferred is excluded; sole active supplier wins.
    let sole_product = seed_product(
        &pool,
        "Sole Product",
        None,
        Some(dec!(40.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    let inactive_preferred = seed_supplier(&pool, "Inactive Preferred", None).await;
    let active_sole = seed_supplier(&pool, "Active Sole", None).await;
    link_supplier_cost(
        &pool,
        actor,
        sole_product,
        "Sole Product",
        inactive_preferred,
        "Inactive Preferred",
        dec!(80.00),
        true,
        t1,
    )
    .await;
    link_supplier_cost(
        &pool,
        actor,
        sole_product,
        "Sole Product",
        active_sole,
        "Active Sole",
        dec!(60.00),
        false,
        t2,
    )
    .await;
    deactivate_supplier_direct(&pool, inactive_preferred).await;

    // No active candidates at all.
    let none_product = seed_product(
        &pool,
        "No Active Product",
        None,
        Some(dec!(45.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    let only_inactive = seed_supplier(&pool, "Only Inactive", None).await;
    link_supplier_cost(
        &pool,
        actor,
        none_product,
        "No Active Product",
        only_inactive,
        "Only Inactive",
        dec!(70.00),
        false,
        t1,
    )
    .await;
    deactivate_supplier_direct(&pool, only_inactive).await;

    // Last supplier (default): latest completed purchase wins.
    let last_product = seed_product(
        &pool,
        "Last Supplier Product",
        None,
        Some(dec!(30.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    let last_old = seed_supplier(&pool, "Last Old", None).await;
    let last_new = seed_supplier(&pool, "Last New", None).await;
    link_supplier_cost(
        &pool,
        actor,
        last_product,
        "Last Supplier Product",
        last_old,
        "Last Old",
        dec!(10.00),
        false,
        t1,
    )
    .await;
    link_supplier_cost(
        &pool,
        actor,
        last_product,
        "Last Supplier Product",
        last_new,
        "Last New",
        dec!(20.00),
        false,
        t2,
    )
    .await;

    // Exact tie in latest completed purchase -> unassigned.
    let tie_product = seed_product(
        &pool,
        "Tie Product",
        None,
        Some(dec!(30.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    let tie_a = seed_supplier(&pool, "Tie A", None).await;
    let tie_b = seed_supplier(&pool, "Tie B", None).await;
    link_supplier_cost(
        &pool,
        actor,
        tie_product,
        "Tie Product",
        tie_a,
        "Tie A",
        dec!(10.00),
        false,
        t2,
    )
    .await;
    link_supplier_cost(
        &pool,
        actor,
        tie_product,
        "Tie Product",
        tie_b,
        "Tie B",
        dec!(20.00),
        false,
        t2,
    )
    .await;

    // No product_supplier_costs rows.
    let no_suppliers = seed_product(
        &pool,
        "No Suppliers",
        None,
        None,
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;

    let pref_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM product_supplier_costs WHERE is_preferred")
            .fetch_one(&pool)
            .await
            .unwrap();

    let (status, _, body) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders/generation-preview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "preview failed: {body}");
    let lines = body["lines"].as_array().expect("lines");

    let preferred_line = find_line(lines, preferred_product);
    assert_eq!(preferred_line["supplier_id"], s1.to_string());
    assert_eq!(preferred_line["supplier_name"], "Supplier One");
    assert_eq!(preferred_line["resolution_reason"], "preferred");
    assert_eq!(preferred_line["estimated_unit_cost"], "100.00");

    let sole_line = find_line(lines, sole_product);
    assert_eq!(sole_line["supplier_id"], active_sole.to_string());
    assert_eq!(sole_line["supplier_name"], "Active Sole");
    assert_eq!(sole_line["resolution_reason"], "only_active_supplier");
    assert_eq!(sole_line["estimated_unit_cost"], "60.00");

    let none_line = find_line(lines, none_product);
    assert_eq!(none_line["supplier_id"], Value::Null);
    assert_eq!(none_line["resolution_reason"], "no_active_supplier");
    assert_eq!(none_line["estimated_unit_cost"], "45.00");

    let last_line = find_line(lines, last_product);
    assert_eq!(last_line["supplier_id"], last_new.to_string());
    assert_eq!(last_line["supplier_name"], "Last New");
    assert_eq!(last_line["resolution_reason"], "last_supplier");
    assert_eq!(last_line["estimated_unit_cost"], "20.00");

    let tie_line = find_line(lines, tie_product);
    assert_eq!(tie_line["supplier_id"], Value::Null);
    assert_eq!(tie_line["supplier_name"], Value::Null);
    assert_eq!(tie_line["resolution_reason"], "tie");
    assert_eq!(tie_line["estimated_unit_cost"], "30.00");

    let no_suppliers_line = find_line(lines, no_suppliers);
    assert_eq!(no_suppliers_line["supplier_id"], Value::Null);
    assert_eq!(no_suppliers_line["resolution_reason"], "no_active_supplier");
    assert_eq!(no_suppliers_line["estimated_unit_cost"], Value::Null);

    // Fallback never persists is_preferred: the seeded explicit preferences
    // (even the inactive one) stay as they were and no fallback row flips.
    let pref_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM product_supplier_costs WHERE is_preferred")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(pref_before, 2);
    assert_eq!(pref_after, pref_before);
    let s2_still_not_preferred: bool = sqlx::query_scalar(
        "SELECT NOT is_preferred FROM product_supplier_costs
         WHERE product_id = $1 AND supplier_id = $2",
    )
    .bind(preferred_product)
    .bind(s2)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(s2_still_not_preferred);
}

#[sqlx::test]
async fn preview_resolver_lowest_cost_manual_and_setting_changes(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "mode_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "mode_owner", &password).await;
    let t1 = Utc.with_ymd_and_hms(2026, 2, 1, 9, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 2, 2, 9, 0, 0).unwrap();

    let lowest_product = seed_product(
        &pool,
        "Lowest Product",
        None,
        Some(dec!(30.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    let s_low = seed_supplier(&pool, "Lowest A", None).await;
    let s_mid = seed_supplier(&pool, "Lowest B", None).await;
    let s_high = seed_supplier(&pool, "Lowest C", None).await;
    link_supplier_cost(
        &pool,
        actor,
        lowest_product,
        "Lowest Product",
        s_low,
        "Lowest A",
        dec!(10.00),
        false,
        t1,
    )
    .await;
    link_supplier_cost(
        &pool,
        actor,
        lowest_product,
        "Lowest Product",
        s_mid,
        "Lowest B",
        dec!(20.00),
        false,
        t1,
    )
    .await;
    link_supplier_cost(
        &pool,
        actor,
        lowest_product,
        "Lowest Product",
        s_high,
        "Lowest C",
        dec!(30.00),
        false,
        t2,
    )
    .await;

    let tie_product = seed_product(
        &pool,
        "Lowest Tie",
        None,
        Some(dec!(30.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    let tie_a = seed_supplier(&pool, "Low Tie A", None).await;
    let tie_b = seed_supplier(&pool, "Low Tie B", None).await;
    link_supplier_cost(
        &pool,
        actor,
        tie_product,
        "Lowest Tie",
        tie_a,
        "Low Tie A",
        dec!(10.00),
        false,
        t1,
    )
    .await;
    link_supplier_cost(
        &pool,
        actor,
        tie_product,
        "Lowest Tie",
        tie_b,
        "Low Tie B",
        dec!(10.00),
        false,
        t1,
    )
    .await;

    let preferred_product = seed_product(
        &pool,
        "Preferred Beats Lowest",
        None,
        Some(dec!(30.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    let s_pref = seed_supplier(&pool, "Preferred Expensive", None).await;
    let s_cheap = seed_supplier(&pool, "Cheap Alternative", None).await;
    link_supplier_cost(
        &pool,
        actor,
        preferred_product,
        "Preferred Beats Lowest",
        s_pref,
        "Preferred Expensive",
        dec!(99.00),
        true,
        t1,
    )
    .await;
    link_supplier_cost(
        &pool,
        actor,
        preferred_product,
        "Preferred Beats Lowest",
        s_cheap,
        "Cheap Alternative",
        dec!(1.00),
        false,
        t2,
    )
    .await;

    let inactive_cheap_product = seed_product(
        &pool,
        "Inactive Cheap",
        None,
        Some(dec!(30.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    let s_active = seed_supplier(&pool, "Active Expensive", None).await;
    let s_inactive = seed_supplier(&pool, "Inactive Cheap Supplier", None).await;
    link_supplier_cost(
        &pool,
        actor,
        inactive_cheap_product,
        "Inactive Cheap",
        s_active,
        "Active Expensive",
        dec!(30.00),
        false,
        t1,
    )
    .await;
    link_supplier_cost(
        &pool,
        actor,
        inactive_cheap_product,
        "Inactive Cheap",
        s_inactive,
        "Inactive Cheap Supplier",
        dec!(5.00),
        false,
        t2,
    )
    .await;
    deactivate_supplier_direct(&pool, s_inactive).await;

    settings_repo::update_with_order_supplier_fallback(
        &pool,
        None,
        None,
        None,
        None,
        Some(OrderSupplierFallback::LowestCost),
    )
    .await
    .expect("set lowest_cost");

    let (status, _, body) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders/generation-preview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "preview failed: {body}");
    let lines = body["lines"].as_array().expect("lines");

    let lowest_line = find_line(lines, lowest_product);
    assert_eq!(lowest_line["supplier_id"], s_low.to_string());
    assert_eq!(lowest_line["supplier_name"], "Lowest A");
    assert_eq!(lowest_line["resolution_reason"], "lowest_cost");
    assert_eq!(lowest_line["estimated_unit_cost"], "10.00");

    let tie_line = find_line(lines, tie_product);
    assert_eq!(tie_line["supplier_id"], Value::Null);
    assert_eq!(tie_line["resolution_reason"], "tie");

    let preferred_line = find_line(lines, preferred_product);
    assert_eq!(preferred_line["supplier_id"], s_pref.to_string());
    assert_eq!(preferred_line["resolution_reason"], "preferred");

    let inactive_line = find_line(lines, inactive_cheap_product);
    assert_eq!(inactive_line["supplier_id"], s_active.to_string());
    assert_eq!(inactive_line["resolution_reason"], "only_active_supplier");

    // Setting changes only affect future generations; manual leaves multi-
    // supplier lines unassigned while preferred and sole-active still win.
    settings_repo::update_with_order_supplier_fallback(
        &pool,
        None,
        None,
        None,
        None,
        Some(OrderSupplierFallback::Manual),
    )
    .await
    .expect("set manual");

    let (status, _, body) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders/generation-preview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "preview failed: {body}");
    let lines = body["lines"].as_array().expect("lines");
    let manual_line = find_line(lines, lowest_product);
    assert_eq!(manual_line["supplier_id"], Value::Null);
    assert_eq!(manual_line["supplier_name"], Value::Null);
    assert_eq!(manual_line["resolution_reason"], "manual");
    assert_eq!(manual_line["estimated_unit_cost"], "30.00");
    assert_eq!(
        find_line(lines, preferred_product)["supplier_id"],
        s_pref.to_string()
    );
    assert_eq!(
        find_line(lines, inactive_cheap_product)["supplier_id"],
        s_active.to_string()
    );

    // No fallback resolution was persisted as preferred.
    let preferred_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM product_supplier_costs WHERE is_preferred")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(preferred_count, 1);
}

// --- Create drafts from preview ----------------------------------------

#[sqlx::test]
async fn create_drafts_groups_by_supplier_with_snapshots_totals_and_no_movement(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "creator_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "creator_owner", &password).await;
    let supplier_one = seed_supplier(&pool, "North Wholesale", Some("30-111")).await;
    let supplier_two = seed_supplier(&pool, "South Supply", None).await;

    let flour = seed_product(
        &pool,
        "Flour",
        Some("FL-1"),
        Some(dec!(100.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    let rice = seed_product(&pool, "Rice", None, None, Some(dec!(5)), Some(dec!(10))).await;
    let sugar = seed_product(&pool, "Sugar", Some("SU-1"), Some(dec!(10.00)), None, None).await;
    assign_unit_and_bounds(&pool, sugar, "g", Some(dec!(2.5)), Some(dec!(5))).await;

    let t1 = Utc.with_ymd_and_hms(2026, 3, 1, 9, 0, 0).unwrap();
    link_supplier_cost(
        &pool,
        actor,
        rice,
        "Rice",
        supplier_one,
        "North Wholesale",
        dec!(4.20),
        false,
        t1,
    )
    .await;

    let before = counts(&pool).await;
    let purchases_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM purchases")
        .fetch_one(&pool)
        .await
        .unwrap();

    let (status, _, body) = send(
        &pool,
        "POST",
        "/api/v1/purchase-orders",
        Some(&cookie),
        Some(json!([
            {
                "product_id": flour,
                "supplier_id": supplier_one,
                "quantity": "2",
                "unit_cost": "12.50"
            },
            {
                "product_id": rice,
                "supplier_id": supplier_one,
                "quantity": "3"
            },
            {
                "product_id": sugar,
                "supplier_id": supplier_two,
                "quantity": "1.5"
            }
        ])),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create failed: {body}");
    let orders = body["orders"].as_array().expect("orders array");
    assert_eq!(orders.len(), 2);

    let north = orders
        .iter()
        .find(|order| order["supplier_id"] == supplier_one.to_string())
        .expect("North order");
    assert_eq!(north["status"], "draft");
    assert_eq!(north["doc_number"], Value::Null);
    assert_eq!(north["supplier_name"], "North Wholesale");
    assert_eq!(north["supplier_tax_id"], "30-111");
    assert_eq!(north["total"], "37.60");
    assert_eq!(north["note"], Value::Null);
    assert_eq!(north["created_by"], actor.to_string());
    assert!(north["created_at"].is_string());
    assert!(north["updated_at"].is_string());
    assert_eq!(north["confirmed_by"], Value::Null);
    assert_eq!(north["confirmed_at"], Value::Null);
    assert_eq!(north["cancelled_by"], Value::Null);
    assert_eq!(north["cancelled_at"], Value::Null);
    assert_eq!(north["converted_at"], Value::Null);
    assert_eq!(north["purchase_id"], Value::Null);

    let north_items = north["items"].as_array().expect("north items");
    assert_eq!(north_items.len(), 2);
    let flour_item = north_items
        .iter()
        .find(|item| item["product_id"] == flour.to_string())
        .expect("flour item");
    assert_eq!(flour_item["product_name"], "Flour");
    assert_eq!(flour_item["product_sku"], "FL-1");
    assert_eq!(flour_item["unit_code"], "unit");
    assert_eq!(flour_item["quantity"], "2");
    assert_eq!(flour_item["unit_cost"], "12.50");
    assert_eq!(flour_item["subtotal"], "25.00");
    let rice_item = north_items
        .iter()
        .find(|item| item["product_id"] == rice.to_string())
        .expect("rice item");
    assert_eq!(rice_item["product_name"], "Rice");
    assert_eq!(rice_item["product_sku"], Value::Null);
    assert_eq!(rice_item["quantity"], "3");
    assert_eq!(rice_item["unit_cost"], "4.20");
    assert_eq!(rice_item["subtotal"], "12.60");

    let south = orders
        .iter()
        .find(|order| order["supplier_id"] == supplier_two.to_string())
        .expect("South order");
    assert_eq!(south["status"], "draft");
    assert_eq!(south["doc_number"], Value::Null);
    assert_eq!(south["supplier_name"], "South Supply");
    assert_eq!(south["supplier_tax_id"], Value::Null);
    assert_eq!(south["total"], "15.00");
    assert_eq!(south["created_by"], actor.to_string());
    let south_items = south["items"].as_array().expect("south items");
    assert_eq!(south_items.len(), 1);
    let sugar_item = &south_items[0];
    assert_eq!(sugar_item["product_id"], sugar.to_string());
    assert_eq!(sugar_item["product_name"], "Sugar");
    assert_eq!(sugar_item["product_sku"], "SU-1");
    assert_eq!(sugar_item["unit_code"], "g");
    assert_eq!(sugar_item["quantity"], "1.5");
    assert_eq!(sugar_item["unit_cost"], "10.00");
    assert_eq!(sugar_item["subtotal"], "15.00");

    let after = counts(&pool).await;
    assert_eq!(after.0, before.0 + 2, "two draft orders");
    assert_eq!(after.1, before.1 + 3, "three draft order items");
    assert_eq!(after.2, before.2, "Pedidos never write stock movements");
    assert_eq!(after.3, before.3, "Pedidos never write ledger entries");
    let purchases_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM purchases")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(purchases_after, purchases_before);

    let stored_not_draft: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM purchase_orders WHERE status <> 'draft' OR doc_number IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored_not_draft, 0);

    // GET detail returns the same created order with its items.
    let north_id = north["id"].as_str().expect("north id");
    let (status, _, detail) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{north_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "detail failed: {detail}");
    assert_eq!(detail["id"], north["id"]);
    assert_eq!(detail["total"], "37.60");
    assert_eq!(detail["items"].as_array().unwrap().len(), 2);

    // Wrapper form is also accepted as parsing tolerance.
    let (status, _, wrapped) = send(
        &pool,
        "POST",
        "/api/v1/purchase-orders",
        Some(&cookie),
        Some(json!({
            "lines": [{
                "product_id": flour,
                "supplier_id": supplier_one,
                "quantity": "1",
                "unit_cost": "12.50"
            }]
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "wrapped create failed: {wrapped}"
    );
    assert_eq!(wrapped["orders"].as_array().unwrap().len(), 1);
    assert_eq!(wrapped["orders"][0]["total"], "12.50");
}

#[sqlx::test]
async fn create_drafts_rejects_invalid_lines_atomically(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "validator_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "validator_owner", &password).await;

    let supplier = seed_supplier(&pool, "Active Supplier", None).await;
    let inactive_supplier = seed_supplier(&pool, "Inactive Supplier", None).await;
    deactivate_supplier_direct(&pool, inactive_supplier).await;
    let other_supplier = seed_supplier(&pool, "Other Active", None).await;

    let product = seed_product(
        &pool,
        "Valid Product",
        None,
        Some(dec!(10.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    let inactive_product = seed_product(
        &pool,
        "Inactive Product",
        None,
        Some(dec!(10.00)),
        None,
        None,
    )
    .await;
    deactivate_product_direct(&pool, inactive_product).await;
    let service_product = seed_service(&pool, "Repair Service").await;
    let no_cost_product = seed_product(&pool, "No Cost", None, None, None, None).await;
    let zero_cost_product = seed_product(&pool, "Zero Cost", None, Some(dec!(0)), None, None).await;

    let before = counts(&pool).await;
    let cases: Vec<(Value, StatusCode, Option<&str>)> = vec![
        (
            json!([]),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("at least one"),
        ),
        (
            json!({ "lines": [] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("at least one"),
        ),
        (
            json!([{
                "product_id": product,
                "supplier_id": Uuid::now_v7(),
                "quantity": "1",
                "unit_cost": "5.00"
            }]),
            StatusCode::NOT_FOUND,
            None,
        ),
        (
            json!([{
                "product_id": product,
                "supplier_id": inactive_supplier,
                "quantity": "1",
                "unit_cost": "5.00"
            }]),
            StatusCode::CONFLICT,
            None,
        ),
        (
            json!([{
                "product_id": Uuid::now_v7(),
                "supplier_id": supplier,
                "quantity": "1",
                "unit_cost": "5.00"
            }]),
            StatusCode::NOT_FOUND,
            None,
        ),
        (
            json!([{
                "product_id": inactive_product,
                "supplier_id": supplier,
                "quantity": "1",
                "unit_cost": "5.00"
            }]),
            StatusCode::CONFLICT,
            None,
        ),
        (
            json!([{
                "product_id": service_product,
                "supplier_id": supplier,
                "quantity": "1",
                "unit_cost": "5.00"
            }]),
            StatusCode::CONFLICT,
            None,
        ),
        (
            json!([{
                "product_id": product,
                "supplier_id": supplier,
                "quantity": "0",
                "unit_cost": "5.00"
            }]),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("greater than zero"),
        ),
        (
            json!([{
                "product_id": product,
                "supplier_id": supplier,
                "quantity": "-1",
                "unit_cost": "5.00"
            }]),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("greater than zero"),
        ),
        (
            json!([{
                "product_id": product,
                "supplier_id": supplier,
                "quantity": "1.0004",
                "unit_cost": "5.00"
            }]),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("3 decimal"),
        ),
        (
            json!([{
                "product_id": product,
                "supplier_id": supplier,
                "quantity": "1.5",
                "unit_cost": "5.00"
            }]),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("whole number"),
        ),
        (
            json!([{
                "product_id": product,
                "supplier_id": supplier,
                "quantity": "1",
                "unit_cost": "0"
            }]),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("greater than zero"),
        ),
        (
            json!([{
                "product_id": product,
                "supplier_id": supplier,
                "quantity": "1",
                "unit_cost": "-1"
            }]),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("greater than zero"),
        ),
        (
            json!([{
                "product_id": product,
                "supplier_id": supplier,
                "quantity": "1",
                "unit_cost": "1.234"
            }]),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("2 decimal"),
        ),
        (
            json!([{
                "product_id": no_cost_product,
                "supplier_id": supplier,
                "quantity": "1"
            }]),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("estimated cost"),
        ),
        (
            json!([{
                "product_id": zero_cost_product,
                "supplier_id": supplier,
                "quantity": "1"
            }]),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("estimated cost"),
        ),
        (
            json!([
                {
                    "product_id": product,
                    "supplier_id": supplier,
                    "quantity": "1",
                    "unit_cost": "5.00"
                },
                {
                    "product_id": product,
                    "supplier_id": supplier,
                    "quantity": "2",
                    "unit_cost": "5.00"
                }
            ]),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("duplicate"),
        ),
        // Atomicity: one valid order and one invalid line in the same request
        // must not leave the valid draft behind.
        (
            json!([
                {
                    "product_id": product,
                    "supplier_id": other_supplier,
                    "quantity": "1",
                    "unit_cost": "5.00"
                },
                {
                    "product_id": no_cost_product,
                    "supplier_id": supplier,
                    "quantity": "1"
                }
            ]),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("estimated cost"),
        ),
    ];

    for (index, (body, expected_status, expected_detail)) in cases.into_iter().enumerate() {
        let (status, content_type, response) = send(
            &pool,
            "POST",
            "/api/v1/purchase-orders",
            Some(&cookie),
            Some(body),
        )
        .await;
        assert_eq!(
            status, expected_status,
            "case {index} expected {expected_status}, got {status}: {response}"
        );
        assert!(
            content_type.starts_with("application/problem+json"),
            "case {index} must answer problem+json"
        );
        if let Some(expected_detail) = expected_detail {
            let detail = response["detail"].as_str().unwrap_or("");
            assert!(
                detail.contains(expected_detail),
                "case {index} detail {detail:?} must contain {expected_detail:?}"
            );
        }
    }

    let after = counts(&pool).await;
    assert_eq!(
        before, after,
        "rejected creates must leave no order or movement"
    );
}

// --- Reads --------------------------------------------------------------

#[sqlx::test]
async fn list_is_newest_first_and_unknown_detail_is_404(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "list_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "list_owner", &password).await;
    let supplier_a = seed_supplier(&pool, "List Supplier A", None).await;
    let supplier_b = seed_supplier(&pool, "List Supplier B", None).await;
    let product = seed_product(
        &pool,
        "List Product",
        None,
        Some(dec!(10.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;

    let (status, _, first) = send(
        &pool,
        "POST",
        "/api/v1/purchase-orders",
        Some(&cookie),
        Some(json!([{
            "product_id": product,
            "supplier_id": supplier_a,
            "quantity": "1",
            "unit_cost": "10.00"
        }])),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "first create failed: {first}");
    let first_id = first["orders"][0]["id"].as_str().unwrap().to_string();

    tokio::time::sleep(std::time::Duration::from_millis(10)).await;

    let (status, _, second) = send(
        &pool,
        "POST",
        "/api/v1/purchase-orders",
        Some(&cookie),
        Some(json!([{
            "product_id": product,
            "supplier_id": supplier_b,
            "quantity": "2",
            "unit_cost": "10.00"
        }])),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "second create failed: {second}"
    );
    let second_id = second["orders"][0]["id"].as_str().unwrap().to_string();

    let (status, _, list) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders?limit=10&offset=0",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "list failed: {list}");
    assert_eq!(list["limit"], 10);
    assert_eq!(list["offset"], 0);
    assert_eq!(list["total"], 2);
    let items = list["items"].as_array().expect("list items");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["id"], second_id, "newest order must come first");
    assert_eq!(items[1]["id"], first_id);
    assert_eq!(items[0]["items"].as_array().unwrap().len(), 1);
    assert_eq!(items[0]["supplier_name"], "List Supplier B");
    assert_eq!(items[0]["doc_number"], Value::Null);

    let missing = Uuid::now_v7();
    let (status, content_type, _) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{missing}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(content_type.starts_with("application/problem+json"));
}
