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
use organox::payments::service::{self as payments, CreateMethodInput, CreateWalletInput};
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
        (
            "PATCH",
            "/api/v1/purchase-orders/00000000-0000-0000-0000-000000000000",
            Some(json!({ "note": "hidden" })),
        ),
        (
            "DELETE",
            "/api/v1/purchase-orders/00000000-0000-0000-0000-000000000000",
            None,
        ),
        (
            "POST",
            "/api/v1/purchase-orders/00000000-0000-0000-0000-000000000000/items",
            Some(json!({
                "product_id": "00000000-0000-0000-0000-000000000000",
                "quantity": "1"
            })),
        ),
        (
            "PATCH",
            "/api/v1/purchase-orders/00000000-0000-0000-0000-000000000000/items/00000000-0000-0000-0000-000000000000",
            Some(json!({ "quantity": "1" })),
        ),
        (
            "DELETE",
            "/api/v1/purchase-orders/00000000-0000-0000-0000-000000000000/items/00000000-0000-0000-0000-000000000000",
            None,
        ),
        (
            "POST",
            "/api/v1/purchase-orders/00000000-0000-0000-0000-000000000000/confirm",
            None,
        ),
        (
            "POST",
            "/api/v1/purchase-orders/00000000-0000-0000-0000-000000000000/cancel",
            None,
        ),
        (
            "POST",
            "/api/v1/purchase-orders/00000000-0000-0000-0000-000000000000/convert",
            None,
        ),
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

#[sqlx::test]
async fn preview_allows_pending_quantity_sum_beyond_numeric_12_3(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "overflow_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "overflow_owner", &password).await;
    let supplier = seed_supplier(&pool, "Overflow Supplier", None).await;
    let other_supplier = seed_supplier(&pool, "Other Overflow Supplier", None).await;

    let overflow_product = seed_product(
        &pool,
        "Overflow Pending Product",
        None,
        Some(dec!(10.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    // Fractional unit so the maximum numeric(12,3) quantity is accepted.
    assign_unit_and_bounds(&pool, overflow_product, "g", Some(dec!(5)), Some(dec!(10))).await;
    let visible_product = seed_product(
        &pool,
        "Visible Pending Product",
        None,
        Some(dec!(10.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;

    // Two valid numeric(12,3) quantities sum to 1999999999.998, beyond the
    // numeric(12,3) ceiling of 999999999.999.
    for (order_supplier, status) in [(supplier, "draft"), (other_supplier, "confirmed")] {
        seed_order_with_item(
            &pool,
            actor,
            order_supplier,
            overflow_product,
            "Overflow Pending Product",
            dec!(999999999.999),
            status,
        )
        .await;
    }

    let (status, _, body) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders/generation-preview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "preview failed: {body}");
    let lines = body["lines"].as_array().expect("preview lines");
    let visible = find_line(lines, visible_product);
    assert_eq!(visible["pending_quantity"], "0");
    assert_eq!(visible["suggested_quantity"], "10");
    assert!(
        lines
            .iter()
            .all(|line| line["product_id"] != overflow_product.to_string()),
        "huge pending sum must fully cover the product and omit it"
    );
}

#[sqlx::test]
async fn preview_omits_non_positive_estimated_cost_matching_creation(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cost_preview_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "cost_preview_owner", &password).await;
    let supplier = seed_supplier(&pool, "Cost Preview Supplier", None).await;
    let product = seed_product(
        &pool,
        "Cost Preview Product",
        None,
        Some(dec!(50.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    let zero_catalog_cost = seed_product(
        &pool,
        "Zero Catalog Cost Product",
        None,
        Some(dec!(0.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    let t1 = Utc.with_ymd_and_hms(2026, 4, 1, 9, 0, 0).unwrap();

    // The schema normally forbids non-positive supplier costs; temporarily
    // lift the check in this isolated test to cover preview behavior for such
    // a row and prove it matches creation's rejection without product fallback.
    sqlx::query(
        "ALTER TABLE product_supplier_costs
         DROP CONSTRAINT product_supplier_costs_current_cost_check",
    )
    .execute(&pool)
    .await
    .expect("drop current_cost check for fixture");
    link_supplier_cost(
        &pool,
        actor,
        product,
        "Cost Preview Product",
        supplier,
        "Cost Preview Supplier",
        dec!(0.00),
        false,
        t1,
    )
    .await;

    let before = counts(&pool).await;
    for cost in [dec!(0.00), dec!(-5.00)] {
        sqlx::query(
            "UPDATE product_supplier_costs SET current_cost = $1
             WHERE product_id = $2 AND supplier_id = $3",
        )
        .bind(cost)
        .bind(product)
        .bind(supplier)
        .execute(&pool)
        .await
        .expect("set non-positive supplier cost");

        let (status, _, body) = send(
            &pool,
            "GET",
            "/api/v1/purchase-orders/generation-preview",
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "preview failed: {body}");
        let lines = body["lines"].as_array().expect("preview lines");
        let line = find_line(lines, product);
        assert_eq!(line["supplier_id"], supplier.to_string());
        assert_eq!(line["resolution_reason"], "only_active_supplier");
        assert_eq!(
            line["estimated_unit_cost"],
            Value::Null,
            "non-positive supplier cost {cost} must not be published"
        );
        let zero_line = find_line(lines, zero_catalog_cost);
        assert_eq!(
            zero_line["estimated_unit_cost"],
            Value::Null,
            "non-positive catalog cost must not be published"
        );

        let (status, _, rejected) = send(
            &pool,
            "POST",
            "/api/v1/purchase-orders",
            Some(&cookie),
            Some(json!([{
                "product_id": product,
                "supplier_id": supplier,
                "quantity": "1"
            }])),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "creation must reject omitted cost for non-positive pair cost {cost}: {rejected}"
        );
        assert!(
            rejected["detail"]
                .as_str()
                .unwrap_or("")
                .contains("estimated cost"),
            "detail: {rejected}"
        );
        assert_eq!(
            before,
            counts(&pool).await,
            "rejected creation must leave stored data unchanged"
        );
    }

    let (status, _, created) = send(
        &pool,
        "POST",
        "/api/v1/purchase-orders",
        Some(&cookie),
        Some(json!([{
            "product_id": product,
            "supplier_id": supplier,
            "quantity": "1",
            "unit_cost": "5.00"
        }])),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "explicit positive unit_cost must still create: {created}"
    );
    assert_eq!(created["orders"][0]["items"][0]["unit_cost"], "5.00");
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

// --- T5: draft editing, lifecycle and cancellation ---------------------

async fn create_draft(
    pool: &PgPool,
    cookie: &str,
    supplier_id: Uuid,
    product_id: Uuid,
    quantity: &str,
    unit_cost: &str,
) -> Value {
    let (status, _, body) = send(
        pool,
        "POST",
        "/api/v1/purchase-orders",
        Some(cookie),
        Some(json!([{
            "product_id": product_id,
            "supplier_id": supplier_id,
            "quantity": quantity,
            "unit_cost": unit_cost
        }])),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create draft failed: {body}");
    body["orders"][0].clone()
}

async fn doc_number_sequence_state(pool: &PgPool) -> (i64, bool) {
    sqlx::query_as("SELECT last_value, is_called FROM public.purchase_orders_doc_number_seq")
        .fetch_one(pool)
        .await
        .expect("purchase-order sequence state")
}

fn find_item(order: &Value, product_id: Uuid) -> &Value {
    order["items"]
        .as_array()
        .expect("order items")
        .iter()
        .find(|item| item["product_id"] == product_id.to_string())
        .unwrap_or_else(|| panic!("missing order item for product {product_id}"))
}

#[sqlx::test]
async fn draft_editing_note_manual_lines_and_total_recompute(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "editor_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "editor_owner", &password).await;
    let supplier = seed_supplier(&pool, "Editor Supplier", Some("ED-TAX")).await;
    let other_supplier = seed_supplier(&pool, "Other Supplier", None).await;

    let flour = seed_product(&pool, "Flour", Some("FL-1"), Some(dec!(10.00)), None, None).await;
    let rice = seed_product(&pool, "Rice", None, Some(dec!(50.00)), None, None).await;
    let sugar = seed_product(&pool, "Sugar", Some("SU-1"), None, None, None).await;
    assign_unit_and_bounds(&pool, sugar, "g", None, None).await;

    let t1 = Utc.with_ymd_and_hms(2026, 4, 1, 9, 0, 0).unwrap();
    link_supplier_cost(
        &pool,
        actor,
        rice,
        "Rice",
        supplier,
        "Editor Supplier",
        dec!(4.20),
        false,
        t1,
    )
    .await;

    let (_, _, movements_before, entries_before) = counts(&pool).await;

    let created = create_draft(&pool, &cookie, supplier, flour, "2", "12.50").await;
    let order_id = created["id"].as_str().unwrap().to_string();
    let flour_item_id = find_item(&created, flour)["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(created["total"], "25.00");

    // Note edit is trimmed, ignores supplier header changes, and keeps the order.
    let (status, content_type, patched) = send(
        &pool,
        "PATCH",
        &format!("/api/v1/purchase-orders/{order_id}"),
        Some(&cookie),
        Some(json!({
            "note": "  first note  ",
            "supplier_id": other_supplier
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "patch note failed: {patched}");
    assert!(content_type.starts_with("application/json"));
    assert_eq!(patched["note"], "first note");
    assert_eq!(patched["supplier_id"], supplier.to_string());
    assert_eq!(patched["supplier_name"], "Editor Supplier");
    assert_eq!(patched["total"], "25.00");
    assert_eq!(patched["items"].as_array().unwrap().len(), 1);

    // Manual line with unit_cost omitted derives product_supplier_costs.current_cost.
    let (status, _, after_rice) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/items"),
        Some(&cookie),
        Some(json!({ "product_id": rice, "quantity": "3" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "add rice failed: {after_rice}");
    assert_eq!(after_rice["total"], "37.60");
    let rice_item = find_item(&after_rice, rice);
    assert_eq!(rice_item["product_name"], "Rice");
    assert_eq!(rice_item["product_sku"], Value::Null);
    assert_eq!(rice_item["unit_code"], "unit");
    assert_eq!(rice_item["unit_cost"], "4.20");
    assert_eq!(rice_item["subtotal"], "12.60");

    // Fractional line with half-away-from-zero per-line rounding.
    let (status, _, after_sugar) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/items"),
        Some(&cookie),
        Some(json!({
            "product_id": sugar,
            "quantity": "2.5",
            "unit_cost": "1.01"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "add sugar failed: {after_sugar}");
    assert_eq!(after_sugar["total"], "40.13");
    let sugar_item = find_item(&after_sugar, sugar);
    assert_eq!(sugar_item["unit_code"], "g");
    assert_eq!(sugar_item["quantity"], "2.5");
    assert_eq!(sugar_item["subtotal"], "2.53");
    let sugar_item_id = sugar_item["id"].as_str().unwrap().to_string();

    // Duplicate product in the same order is a clean conflict.
    let (status, content_type, duplicate) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/items"),
        Some(&cookie),
        Some(json!({ "product_id": rice, "quantity": "1" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "duplicate add: {duplicate}");
    assert!(content_type.starts_with("application/problem+json"));
    assert!(
        duplicate["detail"]
            .as_str()
            .unwrap_or("")
            .contains("duplicate"),
        "duplicate detail: {duplicate}"
    );
    let (_, _, unchanged) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(unchanged["total"], "40.13");
    assert_eq!(unchanged["items"].as_array().unwrap().len(), 3);

    // Partial PATCH: quantity only keeps the stored cost.
    let (status, _, after_quantity) = send(
        &pool,
        "PATCH",
        &format!("/api/v1/purchase-orders/{order_id}/items/{flour_item_id}"),
        Some(&cookie),
        Some(json!({ "quantity": "4" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "patch quantity failed: {after_quantity}"
    );
    let flour_item = find_item(&after_quantity, flour);
    assert_eq!(flour_item["quantity"], "4");
    assert_eq!(flour_item["unit_cost"], "12.50");
    assert_eq!(flour_item["subtotal"], "50.00");
    assert_eq!(after_quantity["total"], "65.13");

    // Partial PATCH: cost only keeps the stored quantity.
    let (status, _, after_cost) = send(
        &pool,
        "PATCH",
        &format!("/api/v1/purchase-orders/{order_id}/items/{flour_item_id}"),
        Some(&cookie),
        Some(json!({ "unit_cost": "13.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "patch cost failed: {after_cost}");
    let flour_item = find_item(&after_cost, flour);
    assert_eq!(flour_item["quantity"], "4");
    assert_eq!(flour_item["unit_cost"], "13.00");
    assert_eq!(flour_item["subtotal"], "52.00");
    assert_eq!(after_cost["total"], "67.13");

    // Removing a line recomputes the total.
    let (status, _, removed) = send(
        &pool,
        "DELETE",
        &format!("/api/v1/purchase-orders/{order_id}/items/{sugar_item_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "remove failed: {removed}");
    assert_eq!(removed["total"], "64.60");
    assert_eq!(removed["items"].as_array().unwrap().len(), 2);
    assert!(
        removed["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["product_id"] != sugar.to_string())
    );

    // Explicit null clears the note.
    let (status, _, cleared) = send(
        &pool,
        "PATCH",
        &format!("/api/v1/purchase-orders/{order_id}"),
        Some(&cookie),
        Some(json!({ "note": null })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "clear note failed: {cleared}");
    assert_eq!(cleared["note"], Value::Null);

    // GET and list reflect the edits and total.
    let (status, _, detail) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["total"], "64.60");
    assert_eq!(detail["items"].as_array().unwrap().len(), 2);
    let (status, _, list) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders?limit=10&offset=0",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["items"][0]["total"], "64.60");

    let (_, _, movements_after, entries_after) = counts(&pool).await;
    assert_eq!(movements_after, movements_before, "no stock movements");
    assert_eq!(entries_after, entries_before, "no ledger entries");
}

#[sqlx::test]
async fn draft_item_validation_cost_fallback_and_unknowns(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "line_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "line_owner", &password).await;
    let supplier = seed_supplier(&pool, "Line Supplier", None).await;

    let valid = seed_product(&pool, "Valid", None, Some(dec!(10.00)), None, None).await;
    let fractional = seed_product(&pool, "Fractional", None, Some(dec!(5.00)), None, None).await;
    assign_unit_and_bounds(&pool, fractional, "g", None, None).await;
    let pair_product = seed_product(&pool, "Pair Cost", None, Some(dec!(50.00)), None, None).await;
    let no_cost = seed_product(&pool, "No Cost", None, None, None, None).await;
    let zero_cost = seed_product(&pool, "Zero Cost", None, Some(dec!(0)), None, None).await;
    let inactive = seed_product(&pool, "Inactive", None, Some(dec!(10.00)), None, None).await;
    deactivate_product_direct(&pool, inactive).await;
    let service = seed_service(&pool, "Service Line").await;

    // No pair cost here: pair_product falls back to products.cost unless we add one.
    let pair_with_cost = pair_product;
    // Another order for cross-order item checks.
    let other_draft = create_draft(&pool, &cookie, supplier, valid, "1", "10.00").await;
    let other_order_id = other_draft["id"].as_str().unwrap();
    let other_item_id = find_item(&other_draft, valid)["id"].as_str().unwrap();

    let created = create_draft(&pool, &cookie, supplier, valid, "1", "10.00").await;
    let order_id = created["id"].as_str().unwrap().to_string();
    let valid_item_id = find_item(&created, valid)["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (_, _, movements_before, entries_before) = counts(&pool).await;

    let add_cases: Vec<(String, Value, StatusCode, Option<&str>)> = vec![
        (
            Uuid::now_v7().to_string(),
            json!({ "product_id": valid, "quantity": "1", "unit_cost": "5.00" }),
            StatusCode::NOT_FOUND,
            None,
        ),
        (
            order_id.clone(),
            json!({ "product_id": Uuid::now_v7(), "quantity": "1", "unit_cost": "5.00" }),
            StatusCode::NOT_FOUND,
            None,
        ),
        (
            order_id.clone(),
            json!({ "product_id": inactive, "quantity": "1", "unit_cost": "5.00" }),
            StatusCode::CONFLICT,
            None,
        ),
        (
            order_id.clone(),
            json!({ "product_id": service, "quantity": "1", "unit_cost": "5.00" }),
            StatusCode::CONFLICT,
            None,
        ),
        (
            order_id.clone(),
            json!({ "product_id": fractional, "quantity": "0", "unit_cost": "5.00" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("greater than zero"),
        ),
        (
            order_id.clone(),
            json!({ "product_id": fractional, "quantity": "-1", "unit_cost": "5.00" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("greater than zero"),
        ),
        (
            order_id.clone(),
            json!({ "product_id": fractional, "quantity": "1.0004", "unit_cost": "5.00" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("3 decimal"),
        ),
        (
            order_id.clone(),
            json!({ "product_id": fractional, "quantity": "1.5" }),
            StatusCode::OK,
            None,
        ),
        (
            order_id.clone(),
            json!({ "product_id": valid, "quantity": "1", "unit_cost": "0" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("greater than zero"),
        ),
        (
            order_id.clone(),
            json!({ "product_id": valid, "quantity": "1", "unit_cost": "-1" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("greater than zero"),
        ),
        (
            order_id.clone(),
            json!({ "product_id": valid, "quantity": "1", "unit_cost": "1.234" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("2 decimal"),
        ),
        (
            order_id.clone(),
            json!({ "product_id": valid, "quantity": "1", "unit_cost": "10000000000.00" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("exceeds"),
        ),
        (
            order_id.clone(),
            json!({ "product_id": no_cost, "quantity": "1" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("estimated cost"),
        ),
        (
            order_id.clone(),
            json!({ "product_id": zero_cost, "quantity": "1" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("estimated cost"),
        ),
    ];

    let mut fractional_added = false;
    for (index, (target, body, expected_status, expected_detail)) in
        add_cases.into_iter().enumerate()
    {
        let uri = format!("/api/v1/purchase-orders/{target}/items");
        let (status, content_type, response) =
            send(&pool, "POST", &uri, Some(&cookie), Some(body)).await;
        assert_eq!(
            status, expected_status,
            "add case {index} expected {expected_status}, got {status}: {response}"
        );
        assert!(
            content_type.starts_with("application/problem+json") || expected_status.is_success(),
            "add case {index} content type: {content_type}"
        );
        if let Some(expected_detail) = expected_detail {
            let detail = response["detail"].as_str().unwrap_or("");
            assert!(
                detail.contains(expected_detail),
                "add case {index} detail {detail:?} must contain {expected_detail:?}"
            );
        }
        if index == 7 {
            fractional_added = true;
            assert_eq!(response["total"], "17.50");
            let item = find_item(&response, fractional);
            assert_eq!(item["product_name"], "Fractional");
            assert_eq!(item["unit_code"], "g");
            assert_eq!(item["unit_cost"], "5.00");
        }
    }
    assert!(fractional_added);

    // Whole-unit product rejects fractional quantities.
    let (status, _, response) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/items"),
        Some(&cookie),
        Some(json!({ "product_id": pair_with_cost, "quantity": "1.5", "unit_cost": "5.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        response["detail"]
            .as_str()
            .unwrap_or("")
            .contains("whole number"),
        "detail: {response}"
    );

    // Pair cost and product cost fallbacks.
    let t1 = Utc.with_ymd_and_hms(2026, 4, 2, 9, 0, 0).unwrap();
    link_supplier_cost(
        &pool,
        _actor,
        pair_with_cost,
        "Pair Cost",
        supplier,
        "Line Supplier",
        dec!(4.20),
        false,
        t1,
    )
    .await;
    let (status, _, after_pair) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/items"),
        Some(&cookie),
        Some(json!({ "product_id": pair_with_cost, "quantity": "1" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "pair add failed: {after_pair}");
    assert_eq!(find_item(&after_pair, pair_with_cost)["unit_cost"], "4.20");
    assert_eq!(after_pair["total"], "21.70");

    let product_cost =
        seed_product(&pool, "Product Cost", None, Some(dec!(5.55)), None, None).await;
    let (status, _, after_product_cost) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/items"),
        Some(&cookie),
        Some(json!({ "product_id": product_cost, "quantity": "2" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "product cost add failed: {after_product_cost}"
    );
    assert_eq!(
        find_item(&after_product_cost, product_cost)["unit_cost"],
        "5.55"
    );
    assert_eq!(after_product_cost["total"], "32.80");

    let (_, _, before_failed_updates) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(before_failed_updates["total"], "32.80");

    // Update validation, empty patch, unknown ids, and cross-order item ids.
    let update_cases: Vec<(Uuid, String, Value, StatusCode, Option<&str>)> = vec![
        (
            order_id.clone().parse().unwrap(),
            Uuid::now_v7().to_string(),
            json!({ "quantity": "1" }),
            StatusCode::NOT_FOUND,
            None,
        ),
        (
            order_id.clone().parse().unwrap(),
            valid_item_id.clone(),
            json!({}),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("quantity or unit_cost"),
        ),
        (
            order_id.clone().parse().unwrap(),
            valid_item_id.clone(),
            json!({ "quantity": "0" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("greater than zero"),
        ),
        (
            order_id.clone().parse().unwrap(),
            valid_item_id.clone(),
            json!({ "quantity": "1.5" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("whole number"),
        ),
        (
            order_id.clone().parse().unwrap(),
            valid_item_id.clone(),
            json!({ "unit_cost": "0" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("greater than zero"),
        ),
        (
            order_id.clone().parse().unwrap(),
            valid_item_id.clone(),
            json!({ "unit_cost": "1.234" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("2 decimal"),
        ),
        (
            other_order_id.parse().unwrap(),
            valid_item_id.clone(),
            json!({ "quantity": "2" }),
            StatusCode::NOT_FOUND,
            None,
        ),
    ];
    for (index, (order, item, body, expected_status, expected_detail)) in
        update_cases.into_iter().enumerate()
    {
        let uri = format!("/api/v1/purchase-orders/{order}/items/{item}");
        let (status, content_type, response) =
            send(&pool, "PATCH", &uri, Some(&cookie), Some(body)).await;
        assert_eq!(
            status, expected_status,
            "update case {index} expected {expected_status}, got {status}: {response}"
        );
        assert!(content_type.starts_with("application/problem+json"));
        if let Some(expected_detail) = expected_detail {
            let detail = response["detail"].as_str().unwrap_or("");
            assert!(
                detail.contains(expected_detail),
                "update case {index} detail {detail:?} must contain {expected_detail:?}"
            );
        }
    }

    // Unknown order on PATCH note and DELETE item.
    let missing_order = Uuid::now_v7();
    let (status, _, _) = send(
        &pool,
        "PATCH",
        &format!("/api/v1/purchase-orders/{missing_order}"),
        Some(&cookie),
        Some(json!({ "note": "x" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(
        &pool,
        "DELETE",
        &format!("/api/v1/purchase-orders/{missing_order}/items/{valid_item_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(
        &pool,
        "DELETE",
        &format!("/api/v1/purchase-orders/{order_id}/items/{other_item_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Rejected mutations left the order unchanged and never touched stock/ledger.
    let (_, _, after_failed_updates) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(after_failed_updates["total"], "32.80");
    assert_eq!(after_failed_updates["items"].as_array().unwrap().len(), 4);
    let (_, _, movements_after, entries_after) = counts(&pool).await;
    assert_eq!(movements_after, movements_before);
    assert_eq!(entries_after, entries_before);
}

#[sqlx::test]
async fn draft_only_enforcement_discard_and_cancel_rejections(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "lifecycle_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "lifecycle_owner", &password).await;
    let supplier = seed_supplier(&pool, "Lifecycle Supplier", None).await;
    let product = seed_product(
        &pool,
        "Lifecycle Product",
        None,
        Some(dec!(10.00)),
        None,
        None,
    )
    .await;

    let draft = create_draft(&pool, &cookie, supplier, product, "1", "10.00").await;
    let order_id = draft["id"].as_str().unwrap().to_string();
    let item_id = find_item(&draft, product)["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Draft cannot be cancelled directly; it is discarded instead.
    let (status, content_type, response) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/cancel"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "cancel draft: {response}");
    assert!(content_type.starts_with("application/problem+json"));
    assert!(
        response["detail"]
            .as_str()
            .unwrap_or("")
            .contains("confirmed"),
        "cancel draft detail: {response}"
    );

    // Confirm, then every draft-only mutation must conflict.
    let (status, _, confirmed) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "confirm failed: {confirmed}");
    let doc_number = confirmed["doc_number"].clone();
    assert!(doc_number.as_i64().unwrap() > 0);

    let confirmed_cases = vec![
        (
            "PATCH",
            format!("/api/v1/purchase-orders/{order_id}"),
            Some(json!({ "note": "blocked" })),
        ),
        (
            "POST",
            format!("/api/v1/purchase-orders/{order_id}/items"),
            Some(json!({ "product_id": product, "quantity": "1", "unit_cost": "10.00" })),
        ),
        (
            "PATCH",
            format!("/api/v1/purchase-orders/{order_id}/items/{item_id}"),
            Some(json!({ "quantity": "2" })),
        ),
        (
            "DELETE",
            format!("/api/v1/purchase-orders/{order_id}/items/{item_id}"),
            None,
        ),
        (
            "DELETE",
            format!("/api/v1/purchase-orders/{order_id}"),
            None,
        ),
        (
            "POST",
            format!("/api/v1/purchase-orders/{order_id}/confirm"),
            None,
        ),
    ];
    for (method, uri, body) in confirmed_cases {
        let (status, content_type, response) = send(&pool, method, &uri, Some(&cookie), body).await;
        assert_eq!(
            status,
            StatusCode::CONFLICT,
            "{method} {uri} on confirmed: {response}"
        );
        assert!(content_type.starts_with("application/problem+json"));
    }

    let (status, _, still_confirmed) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(still_confirmed["status"], "confirmed");
    assert_eq!(still_confirmed["doc_number"], doc_number);
    assert_eq!(still_confirmed["note"], Value::Null);
    assert_eq!(still_confirmed["items"].as_array().unwrap().len(), 1);
    assert_eq!(find_item(&still_confirmed, product)["quantity"], "1");

    // Unknown ids are 404 on every new route.
    let missing_order = Uuid::now_v7();
    let missing_item = Uuid::now_v7();
    let missing_cases = vec![
        (
            "PATCH",
            format!("/api/v1/purchase-orders/{missing_order}"),
            Some(json!({ "note": "x" })),
        ),
        (
            "DELETE",
            format!("/api/v1/purchase-orders/{missing_order}"),
            None,
        ),
        (
            "POST",
            format!("/api/v1/purchase-orders/{missing_order}/items"),
            Some(json!({ "product_id": product, "quantity": "1", "unit_cost": "10.00" })),
        ),
        (
            "PATCH",
            format!("/api/v1/purchase-orders/{missing_order}/items/{missing_item}"),
            Some(json!({ "quantity": "1" })),
        ),
        (
            "DELETE",
            format!("/api/v1/purchase-orders/{missing_order}/items/{missing_item}"),
            None,
        ),
        (
            "POST",
            format!("/api/v1/purchase-orders/{missing_order}/confirm"),
            None,
        ),
        (
            "POST",
            format!("/api/v1/purchase-orders/{missing_order}/cancel"),
            None,
        ),
    ];
    for (method, uri, body) in missing_cases {
        let (status, content_type, response) = send(&pool, method, &uri, Some(&cookie), body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}: {response}");
        assert!(content_type.starts_with("application/problem+json"));
    }

    // Discarding a draft deletes it physically and cascades its items.
    let (orders_before, items_before, _, _) = counts(&pool).await;
    let to_discard = create_draft(&pool, &cookie, supplier, product, "2", "10.00").await;
    let discard_id = to_discard["id"].as_str().unwrap().to_string();
    let (status, _, response) = send(
        &pool,
        "DELETE",
        &format!("/api/v1/purchase-orders/{discard_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "discard failed: {response}");
    assert_eq!(response, Value::Null);
    let (status, _, _) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{discard_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (orders_after, items_after, _, _) = counts(&pool).await;
    assert_eq!(orders_after, orders_before);
    assert_eq!(items_after, items_before);

    // Cancelled and converted orders reject cancellation.
    let cancelled = create_draft(&pool, &cookie, supplier, product, "1", "10.00").await;
    let cancelled_id = cancelled["id"].as_str().unwrap().to_string();
    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{cancelled_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{cancelled_id}/cancel"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, content_type, response) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{cancelled_id}/cancel"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "cancel cancelled: {response}");
    assert!(content_type.starts_with("application/problem+json"));

    let converted = create_draft(&pool, &cookie, supplier, product, "1", "10.00").await;
    let converted_id = converted["id"].as_str().unwrap().to_string();
    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{converted_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    sqlx::query(
        "UPDATE purchase_orders
         SET status = 'converted', converted_at = now()
         WHERE id = $1",
    )
    .bind(converted_id.parse::<Uuid>().unwrap())
    .execute(&pool)
    .await
    .expect("mark converted");
    let (status, content_type, response) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{converted_id}/cancel"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "cancel converted: {response}");
    assert!(content_type.starts_with("application/problem+json"));
    let _ = actor;
}

#[sqlx::test]
async fn confirm_validates_assigns_number_refreshes_snapshot_and_freezes(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "confirm_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "confirm_owner", &password).await;
    let supplier = seed_supplier(&pool, "Original Supplier", Some("OLD-TAX")).await;
    let inactive_supplier = seed_supplier(&pool, "Inactive Supplier", None).await;
    let product_a = seed_product(
        &pool,
        "Product A",
        Some("PA-1"),
        Some(dec!(10.00)),
        None,
        None,
    )
    .await;
    let product_b = seed_product(&pool, "Product B", None, Some(dec!(3.25)), None, None).await;

    let (_, _, movements_before, entries_before) = counts(&pool).await;

    let draft = create_draft(&pool, &cookie, supplier, product_a, "2", "12.50").await;
    let order_id = draft["id"].as_str().unwrap().to_string();
    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/items"),
        Some(&cookie),
        Some(json!({ "product_id": product_b, "quantity": "1", "unit_cost": "3.25" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Rename supplier and change its tax ID before confirmation; the snapshot
    // must refresh from the current supplier row. Tamper draft total to prove
    // confirmation recomputes it from lines.
    sqlx::query("UPDATE suppliers SET name = 'Current Supplier', tax_id = 'NEW-TAX' WHERE id = $1")
        .bind(supplier)
        .execute(&pool)
        .await
        .expect("rename supplier");
    sqlx::query("UPDATE purchase_orders SET total = 1.00 WHERE id = $1")
        .bind(order_id.parse::<Uuid>().unwrap())
        .execute(&pool)
        .await
        .expect("tamper draft total");

    let seq_before = doc_number_sequence_state(&pool).await;
    let (status, _, confirmed) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "confirm failed: {confirmed}");
    assert_eq!(confirmed["status"], "confirmed");
    let first_number = confirmed["doc_number"].as_i64().expect("doc_number");
    let expected_first = if seq_before.1 {
        seq_before.0 + 1
    } else {
        seq_before.0
    };
    assert_eq!(first_number, expected_first);
    assert_eq!(confirmed["supplier_name"], "Current Supplier");
    assert_eq!(confirmed["supplier_tax_id"], "NEW-TAX");
    assert_eq!(confirmed["total"], "28.25");
    assert_eq!(confirmed["confirmed_by"], actor.to_string());
    assert!(confirmed["confirmed_at"].is_string());
    assert_eq!(confirmed["cancelled_by"], Value::Null);
    assert_eq!(confirmed["cancelled_at"], Value::Null);
    assert_eq!(confirmed["converted_at"], Value::Null);
    assert_eq!(confirmed["purchase_id"], Value::Null);
    assert_eq!(confirmed["items"].as_array().unwrap().len(), 2);
    let seq_after_confirm = doc_number_sequence_state(&pool).await;
    assert_eq!(seq_after_confirm, (first_number, true));

    // Repeated confirm conflicts and consumes no second number.
    let (status, content_type, response) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "repeat confirm: {response}");
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(doc_number_sequence_state(&pool).await, seq_after_confirm);
    let (status, _, refetched) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(refetched["doc_number"].as_i64(), Some(first_number));
    assert_eq!(refetched["status"], "confirmed");

    // Second confirmed order gets the next number with no gap.
    let next_draft = create_draft(&pool, &cookie, supplier, product_a, "1", "10.00").await;
    let next_id = next_draft["id"].as_str().unwrap().to_string();
    let (status, _, next_confirmed) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{next_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "second confirm: {next_confirmed}");
    assert_eq!(
        next_confirmed["doc_number"].as_i64(),
        Some(first_number + 1)
    );

    // Empty draft cannot be confirmed and consumes no number.
    let empty_draft = create_draft(&pool, &cookie, supplier, product_a, "1", "10.00").await;
    let empty_id = empty_draft["id"].as_str().unwrap().to_string();
    let empty_item_id = find_item(&empty_draft, product_a)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, _, _) = send(
        &pool,
        "DELETE",
        &format!("/api/v1/purchase-orders/{empty_id}/items/{empty_item_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let seq_before_empty = doc_number_sequence_state(&pool).await;
    let (status, _, response) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{empty_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "empty confirm: {response}"
    );
    assert!(
        response["detail"]
            .as_str()
            .unwrap_or("")
            .contains("at least one"),
        "empty detail: {response}"
    );
    assert_eq!(doc_number_sequence_state(&pool).await, seq_before_empty);
    let (_, _, empty_state) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{empty_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(empty_state["status"], "draft");
    assert_eq!(empty_state["doc_number"], Value::Null);

    // Inactive supplier cannot be confirmed and consumes no number.
    let inactive_draft =
        create_draft(&pool, &cookie, inactive_supplier, product_a, "1", "10.00").await;
    let inactive_id = inactive_draft["id"].as_str().unwrap().to_string();
    deactivate_supplier_direct(&pool, inactive_supplier).await;
    let seq_before_inactive = doc_number_sequence_state(&pool).await;
    let (status, _, response) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{inactive_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "inactive confirm: {response}");
    assert_eq!(doc_number_sequence_state(&pool).await, seq_before_inactive);
    let (_, _, inactive_state) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{inactive_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(inactive_state["status"], "draft");
    assert_eq!(inactive_state["doc_number"], Value::Null);

    // Product snapshot frozen: catalog rename does not alter the confirmed line.
    sqlx::query("UPDATE products SET name = 'Renamed A', sku = 'NEW-SKU' WHERE id = $1")
        .bind(product_a)
        .execute(&pool)
        .await
        .expect("rename product");
    let (_, _, frozen) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(frozen["supplier_name"], "Current Supplier");
    assert_eq!(frozen["supplier_tax_id"], "NEW-TAX");
    let frozen_item = find_item(&frozen, product_a);
    assert_eq!(frozen_item["product_name"], "Product A");
    assert_eq!(frozen_item["product_sku"], "PA-1");

    let (_, _, movements_after, entries_after) = counts(&pool).await;
    assert_eq!(movements_after, movements_before);
    assert_eq!(entries_after, entries_before);
}

#[sqlx::test]
async fn cancel_confirmed_preserves_number_audit_and_guards_linked_purchase(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cancel_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "cancel_owner", &password).await;
    let supplier = seed_supplier(&pool, "Cancel Supplier", Some("CA-TAX")).await;
    let product = seed_product(&pool, "Cancel Product", None, Some(dec!(10.00)), None, None).await;

    let draft = create_draft(&pool, &cookie, supplier, product, "2", "10.00").await;
    let order_id = draft["id"].as_str().unwrap().to_string();
    let item_id = find_item(&draft, product)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, _, _) = send(
        &pool,
        "PATCH",
        &format!("/api/v1/purchase-orders/{order_id}"),
        Some(&cookie),
        Some(json!({ "note": "keep me" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, confirmed) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "confirm: {confirmed}");
    let doc_number = confirmed["doc_number"].as_i64().unwrap();
    let confirmed_at = confirmed["confirmed_at"].clone();

    let (status, _, cancelled) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/cancel"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "cancel: {cancelled}");
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["doc_number"].as_i64(), Some(doc_number));
    assert_eq!(cancelled["cancelled_by"], actor.to_string());
    assert!(cancelled["cancelled_at"].is_string());
    assert_eq!(cancelled["confirmed_by"], actor.to_string());
    assert_eq!(cancelled["confirmed_at"], confirmed_at);
    assert_eq!(cancelled["supplier_name"], "Cancel Supplier");
    assert_eq!(cancelled["supplier_tax_id"], "CA-TAX");
    assert_eq!(cancelled["total"], "20.00");
    assert_eq!(cancelled["note"], "keep me");
    assert_eq!(cancelled["items"].as_array().unwrap().len(), 1);
    assert_eq!(find_item(&cancelled, product)["id"], item_id.as_str());

    // Linked purchase guard: any non-deleted linked purchase blocks cancel.
    let guarded = create_draft(&pool, &cookie, supplier, product, "1", "10.00").await;
    let guarded_id = guarded["id"].as_str().unwrap().to_string();
    let (status, _, guarded_confirmed) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{guarded_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "guarded confirm: {guarded_confirmed}"
    );
    let guarded_number = guarded_confirmed["doc_number"].as_i64().unwrap();

    let linked_purchase = Uuid::now_v7();
    sqlx::query("INSERT INTO purchases (id, created_by, purchase_order_id) VALUES ($1, $2, $3)")
        .bind(linked_purchase)
        .bind(actor)
        .bind(guarded_id.parse::<Uuid>().unwrap())
        .execute(&pool)
        .await
        .expect("seed linked purchase draft");

    let (status, content_type, blocked) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{guarded_id}/cancel"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "linked cancel: {blocked}");
    assert!(content_type.starts_with("application/problem+json"));
    let detail = blocked["detail"].as_str().unwrap_or("");
    assert!(detail.contains("linked"), "linked detail: {blocked}");
    assert!(detail.contains("discard"), "discard hint: {blocked}");
    let (_, _, still_confirmed) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{guarded_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(still_confirmed["status"], "confirmed");
    assert_eq!(still_confirmed["doc_number"].as_i64(), Some(guarded_number));
    assert_eq!(still_confirmed["cancelled_at"], Value::Null);

    // Discarding the linked purchase draft frees the order for cancellation.
    let (status, _, discarded) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchases/{linked_purchase}/cancel"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "discard purchase: {discarded}"
    );
    let (status, _, released) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{guarded_id}/cancel"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "cancel after release: {released}");
    assert_eq!(released["status"], "cancelled");
    assert_eq!(released["doc_number"].as_i64(), Some(guarded_number));
}

#[sqlx::test]
async fn pending_tracks_draft_and_confirmed_but_not_cancelled_without_stock_writes(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "pending_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "pending_owner", &password).await;
    let supplier = seed_supplier(&pool, "Pending Lifecycle Supplier", None).await;
    let product = seed_product(
        &pool,
        "Pending Lifecycle Product",
        None,
        Some(dec!(10.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    add_stock(&pool, product, dec!(2)).await;

    let (_, _, movements_before, entries_before) = counts(&pool).await;

    let preview_pending = |body: &Value| -> (String, String) {
        let lines = body["lines"].as_array().expect("preview lines");
        let line = find_line(lines, product);
        (
            line["pending_quantity"].as_str().unwrap().to_string(),
            line["suggested_quantity"].as_str().unwrap().to_string(),
        )
    };

    let draft = create_draft(&pool, &cookie, supplier, product, "3", "10.00").await;
    let order_id = draft["id"].as_str().unwrap().to_string();
    let (status, _, preview) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders/generation-preview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview_pending(&preview), ("3".into(), "5".into()));

    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, preview) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders/generation-preview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview_pending(&preview), ("3".into(), "5".into()));

    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/cancel"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, preview) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders/generation-preview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview_pending(&preview), ("0".into(), "8".into()));

    let stock: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(quantity), 0)::numeric(12, 3) FROM stock_movements WHERE product_id = $1",
    )
    .bind(product)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stock, dec!(2));
    let (_, _, movements_after, entries_after) = counts(&pool).await;
    assert_eq!(movements_after, movements_before);
    assert_eq!(entries_after, entries_before);
}

// --- T6: 1:1 conversion to purchases and completion lifecycle -----------

async fn seed_wallet_and_method(
    pool: &PgPool,
    wallet_name: &str,
    method_name: &str,
) -> (Uuid, Uuid) {
    let wallet_id = payments::create_wallet(
        pool,
        CreateWalletInput {
            name: wallet_name.to_string(),
        },
    )
    .await
    .expect("wallet");
    let method_id = payments::create_method(
        pool,
        CreateMethodInput {
            name: method_name.to_string(),
            wallet_id,
        },
    )
    .await
    .expect("payment method");
    (wallet_id, method_id)
}

async fn convert_order(pool: &PgPool, cookie: &str, order_id: &str) -> (StatusCode, String, Value) {
    send(
        pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/convert"),
        Some(cookie),
        None,
    )
    .await
}

#[sqlx::test]
async fn convert_confirmed_order_creates_linked_purchase_draft_with_snapshots_and_no_writes(
    pool: PgPool,
) {
    let (actor, password) = seed_user_with_password(&pool, "convert_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "convert_owner", &password).await;
    let supplier = seed_supplier(&pool, "Snapshot Supplier", Some("SNAP-TAX")).await;
    let flour = seed_product(&pool, "Flour", Some("FL-1"), Some(dec!(10.00)), None, None).await;
    let sugar = seed_product(&pool, "Sugar", Some("SU-1"), Some(dec!(5.00)), None, None).await;
    assign_unit_and_bounds(&pool, sugar, "g", None, None).await;

    // The acting user already has an ordinary manual draft open.
    let (status, _, manual) = send(
        &pool,
        "POST",
        "/api/v1/purchases/draft",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "open manual draft: {manual}");
    let manual_id = manual["id"].as_str().unwrap().to_string();

    let (status, _, created) = send(
        &pool,
        "POST",
        "/api/v1/purchase-orders",
        Some(&cookie),
        Some(json!({
            "lines": [
                {
                    "product_id": flour,
                    "supplier_id": supplier,
                    "quantity": "2",
                    "unit_cost": "12.50"
                },
                {
                    "product_id": sugar,
                    "supplier_id": supplier,
                    "quantity": "2.500",
                    "unit_cost": "4.00"
                }
            ]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create order: {created}");
    let order = &created["orders"][0];
    let order_id = order["id"].as_str().unwrap().to_string();

    let (status, _, confirmed) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "confirm order: {confirmed}");
    let order_doc_number = confirmed["doc_number"].as_i64().expect("order doc number");
    assert_eq!(confirmed["total"], "35.00");

    // Live registry rows change after confirmation; conversion must copy the
    // confirmed order's frozen supplier and line snapshots.
    sqlx::query(
        "UPDATE suppliers SET name = 'Renamed Supplier', tax_id = 'RENAMED-TAX' WHERE id = $1",
    )
    .bind(supplier)
    .execute(&pool)
    .await
    .expect("rename supplier");
    sqlx::query("UPDATE products SET name = 'Flour Renamed', sku = 'FL-2' WHERE id = $1")
        .bind(flour)
        .execute(&pool)
        .await
        .expect("rename flour");
    sqlx::query("UPDATE products SET name = 'Sugar Renamed', sku = 'SU-2' WHERE id = $1")
        .bind(sugar)
        .execute(&pool)
        .await
        .expect("rename sugar");

    let purchases_before: i64 = sqlx::query_scalar("SELECT count(*) FROM purchases")
        .fetch_one(&pool)
        .await
        .unwrap();
    let purchase_seq_before: (i64, bool) =
        sqlx::query_as("SELECT last_value, is_called FROM public.purchases_doc_number_seq")
            .fetch_one(&pool)
            .await
            .unwrap();
    let (_, _, movements_before, entries_before) = counts(&pool).await;
    let payments_before: i64 = sqlx::query_scalar("SELECT count(*) FROM payments")
        .fetch_one(&pool)
        .await
        .unwrap();

    let (status, content_type, converted) = convert_order(&pool, &cookie, &order_id).await;
    assert_eq!(status, StatusCode::CREATED, "convert: {converted}");
    assert!(
        content_type.starts_with("application/json"),
        "convert content type: {content_type}"
    );
    let purchase_id = converted["purchase_id"]
        .as_str()
        .unwrap_or_else(|| panic!("missing purchase_id in {converted}"))
        .to_string();
    assert_eq!(converted["status"], "confirmed");
    assert_eq!(converted["doc_number"].as_i64(), Some(order_doc_number));
    assert_eq!(converted["converted_at"], Value::Null);
    assert_eq!(converted["total"], "35.00");
    assert_eq!(converted["items"].as_array().unwrap().len(), 2);
    let flour_line = find_item(&converted, flour);
    assert_eq!(flour_line["product_name"], "Flour");
    assert_eq!(flour_line["product_sku"], "FL-1");
    assert_eq!(flour_line["unit_code"], "unit");
    assert_eq!(flour_line["quantity"], "2");
    assert_eq!(flour_line["unit_cost"], "12.50");
    assert_eq!(flour_line["subtotal"], "25.00");
    let sugar_line = find_item(&converted, sugar);
    assert_eq!(sugar_line["product_name"], "Sugar");
    assert_eq!(sugar_line["product_sku"], "SU-1");
    assert_eq!(sugar_line["unit_code"], "g");
    assert_eq!(sugar_line["quantity"], "2.5");
    assert_eq!(sugar_line["unit_cost"], "4.00");
    assert_eq!(sugar_line["subtotal"], "10.00");

    let purchase_uuid: Uuid = purchase_id.parse().expect("purchase uuid");
    type LinkedPurchaseRow = (
        Option<Uuid>,
        Uuid,
        Uuid,
        Option<String>,
        Option<String>,
        Option<Decimal>,
        String,
        Option<i64>,
        Option<String>,
    );
    let row: LinkedPurchaseRow = sqlx::query_as(
        "SELECT purchase_order_id, created_by, supplier_id, supplier_name,
                supplier_tax_id, total, status, doc_number, idempotency_key
         FROM purchases WHERE id = $1",
    )
    .bind(purchase_uuid)
    .fetch_one(&pool)
    .await
    .expect("linked purchase row");
    assert_eq!(row.0, Some(order_id.parse().unwrap()));
    assert_eq!(row.1, actor);
    assert_eq!(row.2, supplier);
    assert_eq!(row.3.as_deref(), Some("Snapshot Supplier"));
    assert_eq!(row.4.as_deref(), Some("SNAP-TAX"));
    assert_eq!(row.5, Some(dec!(35.00)));
    assert_eq!(row.6, "draft");
    assert_eq!(row.7, None);
    assert_eq!(row.8, None);

    let dates: (chrono::NaiveDate, chrono::NaiveDate) = sqlx::query_as(
        "SELECT p.purchase_date,
                (NOW() AT TIME ZONE (SELECT timezone FROM app_settings WHERE id = true))::date
         FROM purchases p WHERE p.id = $1",
    )
    .bind(purchase_uuid)
    .fetch_one(&pool)
    .await
    .expect("purchase date");
    assert_eq!(
        dates.0, dates.1,
        "purchase date uses the configured business date"
    );

    let item_rows: Vec<(String, Option<String>, String, Decimal, Decimal)> = sqlx::query_as(
        "SELECT product_name, sku, unit_code, quantity, unit_cost
         FROM purchase_items WHERE purchase_id = $1 ORDER BY product_name",
    )
    .bind(purchase_uuid)
    .fetch_all(&pool)
    .await
    .expect("purchase item snapshots");
    assert_eq!(
        item_rows,
        vec![
            (
                "Flour".to_string(),
                Some("FL-1".to_string()),
                "unit".to_string(),
                dec!(2),
                dec!(12.50)
            ),
            (
                "Sugar".to_string(),
                Some("SU-1".to_string()),
                "g".to_string(),
                dec!(2.5),
                dec!(4.00)
            ),
        ]
    );

    let (status, _, purchase) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchases/{purchase_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "read linked draft: {purchase}");
    assert_eq!(purchase["status"], "draft");
    assert_eq!(purchase["doc_number"], Value::Null);
    assert_eq!(purchase["total"], "35.00");
    assert_eq!(purchase["supplier_id"], supplier.to_string());
    assert_eq!(purchase["items"].as_array().unwrap().len(), 2);
    assert_eq!(find_item(&purchase, flour)["quantity"], "2");
    assert_eq!(find_item(&purchase, flour)["unit_cost"], "12.50");
    assert_eq!(find_item(&purchase, sugar)["quantity"], "2.5");
    assert_eq!(find_item(&purchase, sugar)["unit_cost"], "4.00");

    let (status, _, list) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders?limit=10&offset=0",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let listed = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|order| order["id"] == order_id.as_str())
        .expect("order listed");
    assert_eq!(listed["purchase_id"], purchase_id.as_str());

    // The manual draft still exists and remains the one reused by open_draft.
    let (status, _, manual_detail) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchases/{manual_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "manual draft detail: {manual_detail}"
    );
    assert_eq!(manual_detail["status"], "draft");
    let (status, _, reopened) = send(
        &pool,
        "POST",
        "/api/v1/purchases/draft",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reused manual draft: {reopened}");
    assert_eq!(reopened["id"], manual_id.as_str());
    assert_eq!(reopened["reused"], true);

    let purchases_after: i64 = sqlx::query_scalar("SELECT count(*) FROM purchases")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(purchases_after, purchases_before + 1);
    let purchase_seq_after: (i64, bool) =
        sqlx::query_as("SELECT last_value, is_called FROM public.purchases_doc_number_seq")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(purchase_seq_after, purchase_seq_before);
    let (_, _, movements_after, entries_after) = counts(&pool).await;
    let payments_after: i64 = sqlx::query_scalar("SELECT count(*) FROM payments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(movements_after, movements_before);
    assert_eq!(entries_after, entries_before);
    assert_eq!(payments_after, payments_before);
}

#[sqlx::test]
async fn convert_requires_confirmed_and_rejects_existing_link_and_races(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "convert_rules", Role::Owner).await;
    let cookie = login_cookie(&pool, "convert_rules", &password).await;
    let supplier = seed_supplier(&pool, "Rules Supplier", Some("RULES-TAX")).await;
    let product = seed_product(
        &pool,
        "Rules Product",
        Some("RP-1"),
        Some(dec!(10.00)),
        None,
        None,
    )
    .await;

    let draft = create_draft(&pool, &cookie, supplier, product, "1", "10.00").await;
    let draft_id = draft["id"].as_str().unwrap().to_string();
    let (status, content_type, body) = convert_order(&pool, &cookie, &draft_id).await;
    assert_eq!(status, StatusCode::CONFLICT, "draft convert: {body}");
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM purchases WHERE purchase_order_id = $1")
            .bind(draft_id.parse::<Uuid>().unwrap())
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );

    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{draft_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, converted) = convert_order(&pool, &cookie, &draft_id).await;
    assert_eq!(status, StatusCode::CREATED, "first convert: {converted}");
    let first_purchase = converted["purchase_id"].as_str().unwrap().to_string();
    let (status, content_type, blocked) = convert_order(&pool, &cookie, &draft_id).await;
    assert_eq!(status, StatusCode::CONFLICT, "second convert: {blocked}");
    assert!(content_type.starts_with("application/problem+json"));
    assert!(
        blocked["detail"].as_str().unwrap_or("").contains("linked"),
        "already-linked detail: {blocked}"
    );
    let linked_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM purchases WHERE purchase_order_id = $1")
            .bind(draft_id.parse::<Uuid>().unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(linked_count, 1);

    // Cancelled orders cannot convert.
    let cancelled = create_draft(&pool, &cookie, supplier, product, "1", "10.00").await;
    let cancelled_id = cancelled["id"].as_str().unwrap().to_string();
    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{cancelled_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{cancelled_id}/cancel"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, content_type, body) = convert_order(&pool, &cookie, &cancelled_id).await;
    assert_eq!(status, StatusCode::CONFLICT, "cancelled convert: {body}");
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM purchases WHERE purchase_order_id = $1")
            .bind(cancelled_id.parse::<Uuid>().unwrap())
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );

    // Already-converted orders cannot convert again.
    let (actor, _) = seed_user_with_password(&pool, "convert_seed_actor", Role::Owner).await;
    let converted_order = seed_order_with_item(
        &pool,
        actor,
        supplier,
        product,
        "Rules Product",
        dec!(1),
        "converted",
    )
    .await;
    let (status, content_type, body) =
        convert_order(&pool, &cookie, &converted_order.to_string()).await;
    assert_eq!(status, StatusCode::CONFLICT, "converted convert: {body}");
    assert!(content_type.starts_with("application/problem+json"));

    // Unknown order is 404.
    let (status, content_type, body) =
        convert_order(&pool, &cookie, &Uuid::now_v7().to_string()).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "unknown convert: {body}");
    assert!(content_type.starts_with("application/problem+json"));

    // Concurrent conversion calls produce exactly one linked purchase.
    let race = create_draft(&pool, &cookie, supplier, product, "1", "10.00").await;
    let race_id = race["id"].as_str().unwrap().to_string();
    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{race_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(4));
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..4 {
        let pool = pool.clone();
        let cookie = cookie.clone();
        let race_id = race_id.clone();
        let barrier = std::sync::Arc::clone(&barrier);
        set.spawn(async move {
            barrier.wait().await;
            convert_order(&pool, &cookie, &race_id).await
        });
    }
    let mut created_ids = Vec::new();
    let mut conflicts = 0;
    while let Some(joined) = set.join_next().await {
        let (status, content_type, body) = joined.expect("convert task must not panic");
        match status {
            StatusCode::CREATED => {
                created_ids.push(body["purchase_id"].as_str().unwrap().to_string());
            }
            StatusCode::CONFLICT => {
                conflicts += 1;
                assert!(content_type.starts_with("application/problem+json"));
            }
            other => panic!("unexpected concurrent convert status {other}: {body}"),
        }
    }
    assert_eq!(created_ids.len(), 1, "exactly one convert must win");
    assert_eq!(conflicts, 3, "all other converts must conflict");
    let race_uuid: Uuid = race_id.parse().unwrap();
    let race_links: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM purchases WHERE purchase_order_id = $1")
            .bind(race_uuid)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(race_links, vec![created_ids[0].parse::<Uuid>().unwrap()]);
    let (status, _, race_detail) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{race_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(race_detail["status"], "confirmed");
    assert_eq!(race_detail["purchase_id"], created_ids[0].as_str());
    assert_ne!(first_purchase, created_ids[0]);
}

#[sqlx::test]
async fn linked_purchase_draft_deletion_frees_order_and_pending_cancel_interplay(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "convert_lifecycle", Role::Owner).await;
    let cookie = login_cookie(&pool, "convert_lifecycle", &password).await;
    let supplier = seed_supplier(&pool, "Lifecycle Convert Supplier", None).await;
    let product = seed_product(
        &pool,
        "Lifecycle Convert Product",
        None,
        Some(dec!(10.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    add_stock(&pool, product, dec!(2)).await;
    let preview_pending = |body: &Value| -> (String, String) {
        let lines = body["lines"].as_array().expect("preview lines");
        let line = find_line(lines, product);
        (
            line["pending_quantity"].as_str().unwrap().to_string(),
            line["suggested_quantity"].as_str().unwrap().to_string(),
        )
    };

    let draft = create_draft(&pool, &cookie, supplier, product, "3", "10.00").await;
    let order_id = draft["id"].as_str().unwrap().to_string();
    let (status, _, confirmed) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "confirm: {confirmed}");
    let doc_number = confirmed["doc_number"].as_i64().unwrap();
    let (status, _, preview) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders/generation-preview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview_pending(&preview), ("3".into(), "5".into()));

    let (status, _, converted) = convert_order(&pool, &cookie, &order_id).await;
    assert_eq!(status, StatusCode::CREATED, "convert: {converted}");
    let first_purchase = converted["purchase_id"].as_str().unwrap().to_string();

    // Conversion keeps the order confirmed and pending.
    let (status, _, preview) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders/generation-preview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview_pending(&preview), ("3".into(), "5".into()));

    // Opening a manual purchase draft ignores the linked draft and creates a
    // separate manual draft even when the operator has no manual draft yet.
    let (status, _, manual) = send(
        &pool,
        "POST",
        "/api/v1/purchases/draft",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "manual draft: {manual}");
    assert_eq!(manual["reused"], false);
    let manual_id = manual["id"].as_str().unwrap().to_string();
    assert_ne!(manual_id, first_purchase);
    let (status, _, manual_reused) = send(
        &pool,
        "POST",
        "/api/v1/purchases/draft",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "manual draft reuse: {manual_reused}"
    );
    assert_eq!(manual_reused["id"], manual_id.as_str());
    assert_eq!(manual_reused["reused"], true);

    // The linked purchase blocks cancellation.
    let (status, content_type, blocked) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/cancel"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "cancel linked: {blocked}");
    assert!(content_type.starts_with("application/problem+json"));
    assert!(
        blocked["detail"].as_str().unwrap_or("").contains("linked"),
        "cancel guard detail: {blocked}"
    );

    // Discarding the linked purchase draft frees the link and keeps confirmed.
    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchases/{first_purchase}/cancel"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, freed) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(freed["status"], "confirmed");
    assert_eq!(freed["doc_number"].as_i64(), Some(doc_number));
    assert_eq!(freed["purchase_id"], Value::Null);
    assert_eq!(freed["converted_at"], Value::Null);
    let (status, _, manual_still) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchases/{manual_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "manual draft survives: {manual_still}"
    );
    assert_eq!(manual_still["status"], "draft");
    let (status, _, preview) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders/generation-preview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview_pending(&preview), ("3".into(), "5".into()));

    // Re-conversion creates a fresh link.
    let (status, _, reconverted) = convert_order(&pool, &cookie, &order_id).await;
    assert_eq!(status, StatusCode::CREATED, "reconvert: {reconverted}");
    let second_purchase = reconverted["purchase_id"].as_str().unwrap().to_string();
    assert_ne!(second_purchase, first_purchase);
    let linked_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM purchases WHERE purchase_order_id = $1")
            .bind(order_id.parse::<Uuid>().unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(linked_count, 1);

    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchases/{second_purchase}/cancel"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, cancelled) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/cancel"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "cancel after unlink: {cancelled}");
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["doc_number"].as_i64(), Some(doc_number));

    let (status, _, preview) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders/generation-preview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview_pending(&preview), ("0".into(), "8".into()));

    let (status, content_type, body) = convert_order(&pool, &cookie, &order_id).await;
    assert_eq!(status, StatusCode::CONFLICT, "cancelled convert: {body}");
    assert!(content_type.starts_with("application/problem+json"));
}

#[sqlx::test]
async fn completing_linked_purchase_converts_order_atomically_and_idempotently(pool: PgPool) {
    let (_actor, password) =
        seed_user_with_password(&pool, "linked_complete_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "linked_complete_owner", &password).await;
    let supplier = seed_supplier(&pool, "Complete Linked Supplier", Some("COMP-TAX")).await;
    let product = seed_product(
        &pool,
        "Linked Complete Product",
        Some("LCP-1"),
        Some(dec!(10.00)),
        Some(dec!(5)),
        Some(dec!(10)),
    )
    .await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Complete Wallet", "Complete Cash").await;
    let preview_pending = |body: &Value| -> (String, String) {
        let lines = body["lines"].as_array().expect("preview lines");
        let line = find_line(lines, product);
        (
            line["pending_quantity"].as_str().unwrap().to_string(),
            line["suggested_quantity"].as_str().unwrap().to_string(),
        )
    };

    let draft = create_draft(&pool, &cookie, supplier, product, "2", "10.00").await;
    let order_id = draft["id"].as_str().unwrap().to_string();
    let order_uuid: Uuid = order_id.parse().unwrap();
    let (status, _, confirmed) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchase-orders/{order_id}/confirm"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "confirm: {confirmed}");
    let order_doc_number = confirmed["doc_number"].as_i64().unwrap();

    let (status, _, converted) = convert_order(&pool, &cookie, &order_id).await;
    assert_eq!(status, StatusCode::CREATED, "convert: {converted}");
    let purchase_id = converted["purchase_id"].as_str().unwrap().to_string();
    let purchase_uuid: Uuid = purchase_id.parse().unwrap();

    // A failed completion (payment mismatch) leaves the order confirmed and
    // writes no stock, ledger, payment, or supplier cost changes.
    let failed_body = json!({
        "payments": [{ "payment_method_id": method, "amount": "5.00" }],
        "idempotency_key": "linked-complete-1"
    });
    let (status, content_type, failed) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/complete"),
        Some(&cookie),
        Some(failed_body),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "failed completion: {failed}"
    );
    assert!(content_type.starts_with("application/problem+json"));
    let (status, _, still_confirmed) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(still_confirmed["status"], "confirmed");
    assert_eq!(still_confirmed["converted_at"], Value::Null);
    assert_eq!(still_confirmed["purchase_id"], purchase_id.as_str());
    assert_eq!(still_confirmed["total"], "20.00");
    assert_eq!(still_confirmed["items"].as_array().unwrap().len(), 1);
    let (status, _, draft_purchase) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchases/{purchase_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(draft_purchase["status"], "draft");
    assert_eq!(draft_purchase["doc_number"], Value::Null);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM stock_movements WHERE purchase_id = $1")
            .bind(purchase_uuid)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM journal_entries WHERE purchase_id = $1")
            .bind(purchase_uuid)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM payments WHERE purchase_id = $1")
            .bind(purchase_uuid)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM product_supplier_costs WHERE product_id = $1 AND supplier_id = $2"
        )
        .bind(product)
        .bind(supplier)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );

    // Actual purchase quantities/costs differ from the order snapshot.
    let (status, _, updated) = send(
        &pool,
        "PUT",
        &format!("/api/v1/purchases/{purchase_id}/items/{product}"),
        Some(&cookie),
        Some(json!({ "quantity": "3", "unit_cost": "15.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "update purchase line: {updated}");
    assert_eq!(updated["total"], "45.00");
    let (status, _, order_before_complete) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(order_before_complete["total"], "20.00");
    assert_eq!(find_item(&order_before_complete, product)["quantity"], "2");
    assert_eq!(
        find_item(&order_before_complete, product)["unit_cost"],
        "10.00"
    );

    let complete_body = json!({
        "payments": [{ "payment_method_id": method, "amount": "45.00" }],
        "idempotency_key": "linked-complete-1"
    });
    let (status, _, completed) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/complete"),
        Some(&cookie),
        Some(complete_body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "completion failed: {completed}");
    let purchase_doc = completed["doc_number"].as_i64().expect("purchase doc");
    assert!(purchase_doc > 0);
    assert_eq!(completed["total"], "45.00");
    assert_eq!(completed["movement_ids"].as_array().unwrap().len(), 1);
    assert!(completed["payment_id"].is_string());

    let (status, _, converted_order) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(converted_order["status"], "converted");
    assert!(converted_order["converted_at"].is_string());
    assert_eq!(converted_order["purchase_id"], purchase_id.as_str());
    assert_eq!(
        converted_order["doc_number"].as_i64(),
        Some(order_doc_number)
    );
    assert_eq!(converted_order["total"], "20.00");
    assert_eq!(converted_order["supplier_name"], "Complete Linked Supplier");
    assert_eq!(converted_order["supplier_tax_id"], "COMP-TAX");
    let order_item = find_item(&converted_order, product);
    assert_eq!(order_item["product_name"], "Linked Complete Product");
    assert_eq!(order_item["product_sku"], "LCP-1");
    assert_eq!(order_item["unit_code"], "unit");
    assert_eq!(order_item["quantity"], "2");
    assert_eq!(order_item["unit_cost"], "10.00");
    assert_eq!(order_item["subtotal"], "20.00");

    let (status, _, completed_purchase) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchases/{purchase_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(completed_purchase["status"], "completed");
    assert_eq!(
        completed_purchase["doc_number"].as_i64(),
        Some(purchase_doc)
    );
    let purchase_item = find_item(&completed_purchase, product);
    assert_eq!(purchase_item["quantity"], "3");
    assert_eq!(purchase_item["unit_cost"], "15.00");
    assert_eq!(purchase_item["subtotal"], "45.00");

    let movement: (String, Decimal, Option<Decimal>) = sqlx::query_as(
        "SELECT reason::text, quantity, unit_cost
         FROM stock_movements WHERE purchase_id = $1",
    )
    .bind(purchase_uuid)
    .fetch_one(&pool)
    .await
    .expect("purchase stock movement");
    assert_eq!(movement.0, "purchase");
    assert_eq!(movement.1, dec!(3));
    assert_eq!(movement.2, Some(dec!(15.00)));

    let supplier_cost: (Decimal, Option<Decimal>, Uuid) = sqlx::query_as(
        "SELECT current_cost, previous_cost, last_purchase_id
         FROM product_supplier_costs
         WHERE product_id = $1 AND supplier_id = $2",
    )
    .bind(product)
    .bind(supplier)
    .fetch_one(&pool)
    .await
    .expect("supplier cost update");
    assert_eq!(supplier_cost.0, dec!(15.00));
    assert_eq!(supplier_cost.1, None);
    assert_eq!(supplier_cost.2, purchase_uuid);

    // After completion the order is converted and no longer pending.
    let (status, _, preview) = send(
        &pool,
        "GET",
        "/api/v1/purchase-orders/generation-preview",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview_pending(&preview), ("0".into(), "7".into()));

    // A converted order can no longer be converted again.
    let (status, content_type, body) = convert_order(&pool, &cookie, &order_id).await;
    assert_eq!(status, StatusCode::CONFLICT, "convert converted: {body}");
    assert!(content_type.starts_with("application/problem+json"));

    // Replaying the same completion key succeeds without re-transitioning the
    // already-converted order or writing additional rows.
    let converted_at = converted_order["converted_at"].clone();
    let (status, _, replay) = send(
        &pool,
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/complete"),
        Some(&cookie),
        Some(complete_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "idempotent replay: {replay}");
    assert_eq!(replay["doc_number"], completed["doc_number"]);
    assert_eq!(replay["total"], completed["total"]);
    let (status, _, after_replay) = send(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(after_replay["status"], "converted");
    assert_eq!(after_replay["converted_at"], converted_at);
    assert_eq!(after_replay["purchase_id"], purchase_id.as_str());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM stock_movements WHERE purchase_id = $1")
            .bind(purchase_uuid)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM journal_entries WHERE purchase_id = $1")
            .bind(purchase_uuid)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM payments WHERE purchase_id = $1")
            .bind(purchase_uuid)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    let replay_cost: (Decimal, Option<Decimal>, Uuid) = sqlx::query_as(
        "SELECT current_cost, previous_cost, last_purchase_id
         FROM product_supplier_costs
         WHERE product_id = $1 AND supplier_id = $2",
    )
    .bind(product)
    .bind(supplier)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(replay_cost, supplier_cost);
    let order_status: String =
        sqlx::query_scalar("SELECT status FROM purchase_orders WHERE id = $1")
            .bind(order_uuid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(order_status, "converted");
}
