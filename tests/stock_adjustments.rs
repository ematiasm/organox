//! Integration tests for the stock-adjustments document API (S5, S6, S7).
//!
//! The tests drive the HTTP interface and inspect the stock ledger directly
//! so each assertion protects one rule of the document contract: typed reasons,
//! direction enforcement, stock sufficiency, frozen cost snapshots, idempotency,
//! reversible movements, list filters, and open authenticated permissions.

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use chrono::{Duration, SecondsFormat, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::common::{app, seed_user_with_password};
use organox::auth::model::Role;
use organox::purchases::service as purchases;
use organox::suppliers::service::{self as suppliers, CreateSupplierInput};

async fn send(
    pool: &PgPool,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    let req = match body {
        Some(json_body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json_body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app(pool.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, parsed)
}

async fn login_as(pool: &PgPool, username: &str, role: Role) -> (Uuid, String) {
    let (actor_id, password) = seed_user_with_password(pool, username, role).await;
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "username": username, "password": password }).to_string(),
        ))
        .unwrap();
    let resp = app(pool.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    (actor_id, cookie)
}

async fn create_product(
    pool: &PgPool,
    cookie: &str,
    name: &str,
    cost: &str,
    price: &str,
    sku: Option<&str>,
    unit_id: Option<Uuid>,
) -> Uuid {
    let mut body = json!({
        "kind": "product",
        "name": name,
        "cost": cost,
        "price": price
    });
    if let Some(sku) = sku {
        body["sku"] = json!(sku);
    }
    if let Some(unit_id) = unit_id {
        body["unit_id"] = json!(unit_id);
    }
    let (status, created) = send(
        pool,
        Method::POST,
        "/api/v1/products",
        Some(cookie),
        Some(body),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "create product failed: {created}"
    );
    Uuid::parse_str(created["id"].as_str().unwrap()).unwrap()
}

async fn create_service_product(pool: &PgPool, cookie: &str, name: &str) -> Uuid {
    let (status, created) = send(
        pool,
        Method::POST,
        "/api/v1/products",
        Some(cookie),
        Some(json!({
            "kind": "service",
            "name": name,
            "price": "100.00"
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "create service failed: {created}"
    );
    Uuid::parse_str(created["id"].as_str().unwrap()).unwrap()
}

/// Seed stock through a real completed purchase, so the ledger row carries a
/// genuine source document rather than a sourceless manual movement.
async fn seed_stock(
    pool: &PgPool,
    actor: Uuid,
    product_id: Uuid,
    quantity: Decimal,
    unit_cost: Decimal,
) {
    let supplier_id = suppliers::create_supplier(
        pool,
        CreateSupplierInput {
            name: format!("Supplier {}", Uuid::now_v7()),
            tax_id: None,
            email: None,
            phone: None,
            credit_limit: None,
            payment_term_days: None,
        },
    )
    .await
    .expect("supplier");
    let (draft, _) = purchases::open_draft(pool, actor).await.expect("draft");
    purchases::set_supplier(pool, draft, Some(supplier_id))
        .await
        .expect("supplier");
    purchases::add_item(pool, draft, product_id, quantity, unit_cost)
        .await
        .expect("add item");
    purchases::complete(pool, draft, actor, &[], quantity * unit_cost, None)
        .await
        .expect("complete purchase");
}

async fn stock_of(pool: &PgPool, cookie: &str, product_id: Uuid) -> String {
    let (status, product) = send(
        pool,
        Method::GET,
        &format!("/api/v1/products/{product_id}"),
        Some(cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "get product failed: {product}");
    product["stock"].as_str().expect("stock").to_string()
}

async fn adjustment_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM stock_adjustments")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn movement_count(pool: &PgPool, product_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM stock_movements WHERE product_id = $1")
        .bind(product_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn item(product_id: Uuid, direction: &str, quantity: &str) -> Value {
    json!({
        "product_id": product_id,
        "direction": direction,
        "quantity": quantity
    })
}

// --- S5: create, reasons, movements, and cost snapshots ----------------

#[sqlx::test]
async fn loss_reasons_post_out_movements_with_frozen_cost_and_ledger_linkage(pool: PgPool) {
    let (actor_id, cookie) = login_as(&pool, "owner", Role::Owner).await;
    let product = create_product(
        &pool,
        &cookie,
        "Flour",
        "12.50",
        "20.00",
        Some("SKU-F"),
        None,
    )
    .await;
    seed_stock(&pool, actor_id, product, dec!(10), dec!(10.00)).await;

    let mut last_id = Uuid::nil();
    let mut last_doc_number = 0;
    for reason in ["damage", "expiration", "loss"] {
        let (status, created) = send(
            &pool,
            Method::POST,
            "/api/v1/stock-adjustments",
            Some(&cookie),
            Some(json!({
                "reason": reason,
                "note": format!("Recorded {reason}"),
                "items": [item(product, "out", "2")]
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "create {reason}: {created}");
        assert_eq!(created["reason"], reason);
        assert_eq!(created["is_reversed"], false);
        assert_eq!(created["item_count"], 1);
        assert_eq!(created["total_cost"], "25.00");
        assert_eq!(created["created_by"], actor_id.to_string());
        assert_eq!(created["operator"]["id"], actor_id.to_string());
        assert_eq!(created["items"][0]["direction"], "out");
        assert_eq!(created["items"][0]["quantity"], "2");
        assert_eq!(created["items"][0]["unit_cost"], "12.50");
        assert_eq!(created["items"][0]["line_cost"], "25.00");
        assert_eq!(created["items"][0]["product_name"], "Flour");
        assert_eq!(created["items"][0]["sku"], "SKU-F");
        assert_eq!(created["items"][0]["unit_code"], "unit");

        last_id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
        last_doc_number = created["doc_number"].as_i64().unwrap();
    }
    assert_eq!(stock_of(&pool, &cookie, product).await, "4");

    let movement = sqlx::query!(
        r#"
        SELECT reason::text AS "reason!", quantity, unit_cost, stock_adjustment_id,
               signed_quantity, note
        FROM stock_movements
        WHERE product_id = $1 AND reason = 'loss'
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
        product
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(movement.reason, "loss");
    assert_eq!(movement.quantity, dec!(2));
    assert_eq!(movement.unit_cost, Some(dec!(12.50)));
    assert_eq!(movement.stock_adjustment_id, Some(last_id));
    assert_eq!(movement.signed_quantity, dec!(-2));
    assert_eq!(movement.note.as_deref(), Some("Recorded loss"));

    // The product movement feed exposes the typed originating document.
    let (status, movements) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/products/{product}/movements"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let loss_movement = movements
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["reason"] == "loss")
        .expect("loss movement in feed");
    assert_eq!(loss_movement["source"]["kind"], "stock_adjustment");
    assert_eq!(loss_movement["source"]["id"], last_id.to_string());
    assert_eq!(loss_movement["source"]["doc_number"], last_doc_number);
    assert_eq!(loss_movement["signed_quantity"], "-2");

    // A later cost change never rewrites the frozen document snapshot.
    let (status, updated) = send(
        &pool,
        Method::PATCH,
        &format!("/api/v1/products/{product}"),
        Some(&cookie),
        Some(json!({ "cost": "99.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "update cost: {updated}");
    let (status, detail) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/stock-adjustments/{last_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["items"][0]["unit_cost"], "12.50");
    assert_eq!(detail["items"][0]["line_cost"], "25.00");
    assert_eq!(detail["total_cost"], "25.00");
}

#[sqlx::test]
async fn count_correction_allows_both_directions_and_maps_movement_reasons(pool: PgPool) {
    let (actor_id, cookie) = login_as(&pool, "owner", Role::Owner).await;
    let product = create_product(&pool, &cookie, "Sugar", "5.00", "8.00", None, None).await;
    seed_stock(&pool, actor_id, product, dec!(10), dec!(5.00)).await;

    let (status, incoming) = send(
        &pool,
        Method::POST,
        "/api/v1/stock-adjustments",
        Some(&cookie),
        Some(json!({
            "reason": "count_correction",
            "note": "Found during count",
            "items": [{
                "product_id": product,
                "direction": "in",
                "quantity": "3",
                "note": "Extra bag in back room"
            }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "count in: {incoming}");
    assert_eq!(incoming["items"][0]["direction"], "in");
    assert_eq!(incoming["items"][0]["note"], "Extra bag in back room");
    assert_eq!(stock_of(&pool, &cookie, product).await, "13");

    let (status, outgoing) = send(
        &pool,
        Method::POST,
        "/api/v1/stock-adjustments",
        Some(&cookie),
        Some(json!({
            "reason": "count_correction",
            "note": "Count correction down",
            "items": [item(product, "out", "2")]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "count out: {outgoing}");
    assert_eq!(stock_of(&pool, &cookie, product).await, "11");

    let in_movement = sqlx::query!(
        r#"
        SELECT reason::text AS "reason!", signed_quantity, unit_cost, note
        FROM stock_movements
        WHERE product_id = $1 AND reason = 'adjustment'
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
        product
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(in_movement.reason, "adjustment");
    assert_eq!(in_movement.signed_quantity, dec!(3));
    assert_eq!(in_movement.unit_cost, Some(dec!(5.00)));
    // Item note wins over the header note on the movement row.
    assert_eq!(in_movement.note.as_deref(), Some("Extra bag in back room"));

    let out_movement = sqlx::query!(
        r#"
        SELECT reason::text AS "reason!", signed_quantity, note
        FROM stock_movements
        WHERE product_id = $1 AND reason = 'adjustment_out'
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
        product
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(out_movement.reason, "adjustment_out");
    assert_eq!(out_movement.signed_quantity, dec!(-2));
    assert_eq!(out_movement.note.as_deref(), Some("Count correction down"));
}

#[sqlx::test]
async fn invalid_adjustments_are_rejected_without_writing_documents_or_stock(pool: PgPool) {
    let (actor_id, cookie) = login_as(&pool, "owner", Role::Owner).await;
    let product = create_product(&pool, &cookie, "Flour", "10.00", "15.00", None, None).await;
    seed_stock(&pool, actor_id, product, dec!(10), dec!(10.00)).await;
    let service = create_service_product(&pool, &cookie, "Delivery").await;
    let inactive = create_product(&pool, &cookie, "Old", "1.00", "2.00", None, None).await;
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/products/{inactive}/deactivate"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let before_docs = adjustment_count(&pool).await;
    let before_movements = movement_count(&pool, product).await;

    let invalid = [
        (
            json!({ "reason": "damage", "note": "   ", "items": [item(product, "out", "1")] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "blank note",
        ),
        (
            json!({ "reason": "damage", "note": "ok", "items": [] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "empty items",
        ),
        (
            json!({ "reason": "damage", "note": "ok", "items": [item(product, "out", "1"), item(product, "out", "2")] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "duplicate product",
        ),
        (
            json!({ "reason": "damage", "note": "ok", "items": [item(product, "in", "1")] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "damage in",
        ),
        (
            json!({ "reason": "expiration", "note": "ok", "items": [item(product, "in", "1")] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "expiration in",
        ),
        (
            json!({ "reason": "loss", "note": "ok", "items": [item(product, "in", "1")] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "loss in",
        ),
        (
            json!({ "reason": "damage", "note": "ok", "items": [item(product, "out", "0")] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "zero quantity",
        ),
        (
            json!({ "reason": "damage", "note": "ok", "items": [item(product, "out", "-1")] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "negative quantity",
        ),
        (
            json!({ "reason": "damage", "note": "ok", "items": [item(product, "out", "1.2345")] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "precision",
        ),
        (
            json!({ "reason": "damage", "note": "ok", "items": [item(product, "out", "1.5")] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "fractional on whole unit",
        ),
        (
            json!({ "reason": "damage", "note": "ok", "items": [item(product, "out", "1")], "idempotency_key": "   " }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "blank idempotency key",
        ),
        (
            json!({ "reason": "damage", "note": "ok", "items": [item(Uuid::now_v7(), "out", "1")] }),
            StatusCode::NOT_FOUND,
            "missing product",
        ),
        (
            json!({ "reason": "damage", "note": "ok", "items": [item(service, "out", "1")] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "service product",
        ),
        (
            json!({ "reason": "damage", "note": "ok", "items": [item(inactive, "out", "1")] }),
            StatusCode::CONFLICT,
            "inactive product",
        ),
    ];

    for (body, expected, label) in invalid {
        let (status, response) = send(
            &pool,
            Method::POST,
            "/api/v1/stock-adjustments",
            Some(&cookie),
            Some(body),
        )
        .await;
        assert_eq!(status, expected, "{label}: {response}");
    }

    assert_eq!(adjustment_count(&pool).await, before_docs);
    assert_eq!(movement_count(&pool, product).await, before_movements);
    assert_eq!(stock_of(&pool, &cookie, product).await, "10");

    // Fractional quantities are allowed when the product unit measures them.
    let grams = Uuid::parse_str("22222222-2222-4222-8222-222222222222").unwrap();
    let measured = create_product(&pool, &cookie, "Rice", "2.00", "4.00", None, Some(grams)).await;
    seed_stock(&pool, actor_id, measured, dec!(10), dec!(2.00)).await;
    let (status, response) = send(
        &pool,
        Method::POST,
        "/api/v1/stock-adjustments",
        Some(&cookie),
        Some(json!({
            "reason": "count_correction",
            "note": "Measured correction",
            "items": [item(measured, "in", "1.5")]
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "fractional count in: {response}"
    );
    assert_eq!(response["items"][0]["quantity"], "1.5");
}

#[sqlx::test]
async fn insufficient_stock_is_always_enforced_even_when_sales_allow_negative_stock(pool: PgPool) {
    let (actor_id, cookie) = login_as(&pool, "owner", Role::Owner).await;
    let product = create_product(&pool, &cookie, "Flour", "10.00", "15.00", None, None).await;
    seed_stock(&pool, actor_id, product, dec!(1), dec!(10.00)).await;
    sqlx::query("UPDATE app_settings SET allow_out_of_stock_sales = true")
        .execute(&pool)
        .await
        .unwrap();

    let before_docs = adjustment_count(&pool).await;
    let before_movements = movement_count(&pool, product).await;

    for reason in ["damage", "count_correction"] {
        let (status, response) = send(
            &pool,
            Method::POST,
            "/api/v1/stock-adjustments",
            Some(&cookie),
            Some(json!({
                "reason": reason,
                "note": "Too many out",
                "items": [item(product, "out", "2")]
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{reason}: {response}");
    }

    assert_eq!(adjustment_count(&pool).await, before_docs);
    assert_eq!(movement_count(&pool, product).await, before_movements);
    assert_eq!(stock_of(&pool, &cookie, product).await, "1");
}

#[sqlx::test]
async fn create_idempotency_replays_same_payload_and_conflicts_on_different_payload(pool: PgPool) {
    let (actor_id, cookie) = login_as(&pool, "owner", Role::Owner).await;
    let product = create_product(&pool, &cookie, "Flour", "10.00", "15.00", None, None).await;
    seed_stock(&pool, actor_id, product, dec!(10), dec!(10.00)).await;

    let payload = json!({
        "reason": "damage",
        "note": "Dropped crate",
        "items": [item(product, "out", "1")],
        "idempotency_key": "adj-create-1"
    });

    let (status, first) = send(
        &pool,
        Method::POST,
        "/api/v1/stock-adjustments",
        Some(&cookie),
        Some(payload.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "first create: {first}");
    let first_id = first["id"].clone();

    let (status, replay) = send(
        &pool,
        Method::POST,
        "/api/v1/stock-adjustments",
        Some(&cookie),
        Some(payload),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["id"], first_id);
    assert_eq!(adjustment_count(&pool).await, 1);
    assert_eq!(stock_of(&pool, &cookie, product).await, "9");

    let (status, conflict) = send(
        &pool,
        Method::POST,
        "/api/v1/stock-adjustments",
        Some(&cookie),
        Some(json!({
            "reason": "damage",
            "note": "Dropped crate",
            "items": [item(product, "out", "2")],
            "idempotency_key": "adj-create-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "conflict: {conflict}");
    assert_eq!(adjustment_count(&pool).await, 1);
    assert_eq!(stock_of(&pool, &cookie, product).await, "9");
}

#[sqlx::test]
async fn list_filters_paginates_and_get_returns_detail(pool: PgPool) {
    let (actor_id, cookie) = login_as(&pool, "owner", Role::Owner).await;
    let flour = create_product(
        &pool,
        &cookie,
        "Flour",
        "10.00",
        "15.00",
        Some("SKU-F"),
        None,
    )
    .await;
    let sugar = create_product(&pool, &cookie, "Sugar", "5.00", "8.00", Some("SKU-S"), None).await;
    seed_stock(&pool, actor_id, flour, dec!(20), dec!(10.00)).await;
    seed_stock(&pool, actor_id, sugar, dec!(20), dec!(5.00)).await;

    let before = Utc::now() - Duration::minutes(5);

    let (status, damage) = send(
        &pool,
        Method::POST,
        "/api/v1/stock-adjustments",
        Some(&cookie),
        Some(json!({
            "reason": "damage",
            "note": "Broken bag",
            "items": [item(flour, "out", "1")]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let damage_id = damage["id"].as_str().unwrap().to_string();
    let damage_doc = damage["doc_number"].as_i64().unwrap();

    let (status, expiration) = send(
        &pool,
        Method::POST,
        "/api/v1/stock-adjustments",
        Some(&cookie),
        Some(json!({
            "reason": "expiration",
            "note": "Expired lot",
            "items": [item(sugar, "out", "2")]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let expiration_id = expiration["id"].as_str().unwrap().to_string();

    let (status, _) = send(
        &pool,
        Method::POST,
        "/api/v1/stock-adjustments",
        Some(&cookie),
        Some(json!({
            "reason": "count_correction",
            "note": "Found box",
            "items": [item(flour, "in", "5")]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let after = Utc::now() + Duration::minutes(5);

    // Full page: newest first, with item count and total cost.
    let (status, all) = send(
        &pool,
        Method::GET,
        "/api/v1/stock-adjustments",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(all["total"], 3);
    assert_eq!(all["items"].as_array().unwrap().len(), 3);
    assert_eq!(all["items"][0]["reason"], "count_correction");
    assert_eq!(all["items"][0]["total_cost"], "50.00");
    assert_eq!(all["items"][0]["item_count"], 1);

    let (_, by_reason) = send(
        &pool,
        Method::GET,
        "/api/v1/stock-adjustments?reason=damage",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(by_reason["total"], 1);
    assert_eq!(by_reason["items"][0]["id"], damage_id);

    let (_, by_product) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/stock-adjustments?product_id={flour}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(by_product["total"], 2);

    let (_, by_note) = send(
        &pool,
        Method::GET,
        "/api/v1/stock-adjustments?q=Broken",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(by_note["total"], 1);
    assert_eq!(by_note["items"][0]["id"], damage_id);

    let (_, by_sku) = send(
        &pool,
        Method::GET,
        "/api/v1/stock-adjustments?q=SKU-S",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(by_sku["total"], 1);
    assert_eq!(by_sku["items"][0]["id"], expiration_id);

    let (_, by_doc) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/stock-adjustments?q=ADJ-{damage_doc}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(by_doc["total"], 1);
    assert_eq!(by_doc["items"][0]["id"], damage_id);

    let from = before.to_rfc3339_opts(SecondsFormat::Millis, true);
    let to = after.to_rfc3339_opts(SecondsFormat::Millis, true);
    let (_, by_range) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/stock-adjustments?from={from}&to={to}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(by_range["total"], 3);

    let future = (Utc::now() + Duration::hours(1)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let (_, empty_range) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/stock-adjustments?from={future}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(empty_range["total"], 0);
    assert_eq!(empty_range["items"].as_array().unwrap().len(), 0);

    let (_, paged) = send(
        &pool,
        Method::GET,
        "/api/v1/stock-adjustments?limit=1&offset=1",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(paged["total"], 3);
    assert_eq!(paged["items"].as_array().unwrap().len(), 1);

    let (status, detail) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/stock-adjustments/{damage_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["id"], damage_id);
    assert_eq!(detail["items"].as_array().unwrap().len(), 1);

    let (status, _) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/stock-adjustments/{}", Uuid::now_v7()),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// --- S6: traceable reversal --------------------------------------------

#[sqlx::test]
async fn reversal_restores_stock_writes_mirrored_movements_and_filters_by_status(pool: PgPool) {
    let (actor_id, cookie) = login_as(&pool, "owner", Role::Owner).await;
    let product = create_product(&pool, &cookie, "Flour", "10.00", "15.00", None, None).await;
    seed_stock(&pool, actor_id, product, dec!(10), dec!(10.00)).await;

    let (status, created) = send(
        &pool,
        Method::POST,
        "/api/v1/stock-adjustments",
        Some(&cookie),
        Some(json!({
            "reason": "damage",
            "note": "Dropped crate",
            "items": [item(product, "out", "3")]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let adjustment_id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    assert_eq!(stock_of(&pool, &cookie, product).await, "7");

    // Change the catalog cost after posting: reversal must use the frozen item cost.
    let (status, _) = send(
        &pool,
        Method::PATCH,
        &format!("/api/v1/products/{product}"),
        Some(&cookie),
        Some(json!({ "cost": "99.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, reversed) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/stock-adjustments/{adjustment_id}/reverse"),
        Some(&cookie),
        Some(json!({ "reason": "Entered by mistake" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse: {reversed}");
    assert_eq!(reversed["is_reversed"], true);
    assert_eq!(reversed["reversed_by"], actor_id.to_string());
    assert_eq!(reversed["reversed_by_operator"]["id"], actor_id.to_string());
    assert_eq!(reversed["reversal_reason"], "Entered by mistake");
    assert!(reversed["reversed_at"].is_string());
    assert_eq!(stock_of(&pool, &cookie, product).await, "10");

    let mirrored = sqlx::query!(
        r#"
        SELECT reason::text AS "reason!", quantity, unit_cost, stock_adjustment_id,
               signed_quantity, note, created_by
        FROM stock_movements
        WHERE product_id = $1 AND reason = 'loss_reversal'
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
        product
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(mirrored.reason, "loss_reversal");
    assert_eq!(mirrored.quantity, dec!(3));
    assert_eq!(mirrored.unit_cost, Some(dec!(10.00)));
    assert_eq!(mirrored.stock_adjustment_id, Some(adjustment_id));
    assert_eq!(mirrored.signed_quantity, dec!(3));
    assert_eq!(mirrored.note.as_deref(), Some("Entered by mistake"));
    assert_eq!(mirrored.created_by, Some(actor_id));

    let (_, active) = send(
        &pool,
        Method::GET,
        "/api/v1/stock-adjustments?status=active",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(active["total"], 0);

    let (_, rejected) = send(
        &pool,
        Method::GET,
        "/api/v1/stock-adjustments?status=reversed",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(rejected["total"], 1);
    assert_eq!(rejected["items"][0]["id"], adjustment_id.to_string());
    assert_eq!(rejected["items"][0]["is_reversed"], true);
}

#[sqlx::test]
async fn reversing_an_in_adjustment_requires_sufficient_stock_and_restores_all_reason_mappings(
    pool: PgPool,
) {
    let (_actor_id, cookie) = login_as(&pool, "owner", Role::Owner).await;
    let product = create_product(&pool, &cookie, "Flour", "10.00", "15.00", None, None).await;

    // count_correction in adds 5 from zero stock.
    let (status, incoming) = send(
        &pool,
        Method::POST,
        "/api/v1/stock-adjustments",
        Some(&cookie),
        Some(json!({
            "reason": "count_correction",
            "note": "Found stock",
            "items": [item(product, "in", "5")]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let in_id = incoming["id"].as_str().unwrap().to_string();

    // A count correction out consumes most of it.
    let (status, correction) = send(
        &pool,
        Method::POST,
        "/api/v1/stock-adjustments",
        Some(&cookie),
        Some(json!({
            "reason": "count_correction",
            "note": "Counted less",
            "items": [item(product, "out", "4")]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let correction_id = correction["id"].as_str().unwrap().to_string();
    assert_eq!(stock_of(&pool, &cookie, product).await, "1");

    // Reversing the inbound adjustment would take 5 out of 1: rejected.
    let (status, rejected) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/stock-adjustments/{in_id}/reverse"),
        Some(&cookie),
        Some(json!({ "reason": "Undo count" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "reverse in: {rejected}");
    let (_, still_active) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/stock-adjustments/{in_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(still_active["is_reversed"], false);
    assert_eq!(stock_of(&pool, &cookie, product).await, "1");

    // Reverse the count correction out first: adjustment_out -> adjustment_out_reversal.
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/stock-adjustments/{correction_id}/reverse"),
        Some(&cookie),
        Some(json!({ "reason": "Not damaged after all" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stock_of(&pool, &cookie, product).await, "5");

    let out_reversal: (String, Decimal) = sqlx::query_as(
        "SELECT reason::text, signed_quantity FROM stock_movements \
         WHERE product_id = $1 AND reason = 'adjustment_out_reversal' \
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(product)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        out_reversal,
        ("adjustment_out_reversal".to_string(), dec!(4))
    );

    // Now the inbound adjustment can be reversed: adjustment -> adjustment_reversal.
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/stock-adjustments/{in_id}/reverse"),
        Some(&cookie),
        Some(json!({ "reason": "Undo count" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stock_of(&pool, &cookie, product).await, "0");

    let in_reversal: (String, Decimal) = sqlx::query_as(
        "SELECT reason::text, signed_quantity FROM stock_movements \
         WHERE product_id = $1 AND reason = 'adjustment_reversal' \
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(product)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(in_reversal, ("adjustment_reversal".to_string(), dec!(-5)));
}

#[sqlx::test]
async fn double_reversal_conflicts_and_reversal_idempotency_replays_or_conflicts(pool: PgPool) {
    let (actor_id, cookie) = login_as(&pool, "owner", Role::Owner).await;
    let product = create_product(&pool, &cookie, "Flour", "10.00", "15.00", None, None).await;
    seed_stock(&pool, actor_id, product, dec!(10), dec!(10.00)).await;

    let (status, created) = send(
        &pool,
        Method::POST,
        "/api/v1/stock-adjustments",
        Some(&cookie),
        Some(json!({
            "reason": "damage",
            "note": "Dropped",
            "items": [item(product, "out", "1")]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_str().unwrap().to_string();

    let (status, first) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/stock-adjustments/{id}/reverse"),
        Some(&cookie),
        Some(json!({
            "reason": "Wrong product",
            "idempotency_key": "rev-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "first reverse: {first}");
    let movement_count_after_first = movement_count(&pool, product).await;

    let (status, replay) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/stock-adjustments/{id}/reverse"),
        Some(&cookie),
        Some(json!({
            "reason": "Wrong product",
            "idempotency_key": "rev-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["is_reversed"], true);
    assert_eq!(
        movement_count(&pool, product).await,
        movement_count_after_first
    );
    assert_eq!(stock_of(&pool, &cookie, product).await, "10");

    let (status, conflict) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/stock-adjustments/{id}/reverse"),
        Some(&cookie),
        Some(json!({
            "reason": "Different reason",
            "idempotency_key": "rev-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "hash conflict: {conflict}");

    let (status, already) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/stock-adjustments/{id}/reverse"),
        Some(&cookie),
        Some(json!({ "reason": "Another try" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "double reverse: {already}");
    assert_eq!(stock_of(&pool, &cookie, product).await, "10");
    assert_eq!(
        movement_count(&pool, product).await,
        movement_count_after_first
    );

    // Reverse validation: blank reason is rejected with 422.
    let (status, invalid) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/stock-adjustments/{id}/reverse"),
        Some(&cookie),
        Some(json!({ "reason": "   " })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "blank reason: {invalid}"
    );
}

// --- S7: any authenticated role may use every endpoint ------------------

#[sqlx::test]
async fn manager_can_create_list_get_and_reverse_stock_adjustments(pool: PgPool) {
    let (owner_id, owner_cookie) = login_as(&pool, "owner", Role::Owner).await;
    let (manager_id, manager_cookie) = login_as(&pool, "manager", Role::Manager).await;
    let product = create_product(&pool, &owner_cookie, "Flour", "10.00", "15.00", None, None).await;
    seed_stock(&pool, owner_id, product, dec!(10), dec!(10.00)).await;

    let (status, created) = send(
        &pool,
        Method::POST,
        "/api/v1/stock-adjustments",
        Some(&manager_cookie),
        Some(json!({
            "reason": "damage",
            "note": "Manager recorded damage",
            "items": [item(product, "out", "1")]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "manager create: {created}");
    assert_eq!(created["created_by"], manager_id.to_string());
    let id = created["id"].as_str().unwrap().to_string();

    let (status, list) = send(
        &pool,
        Method::GET,
        "/api/v1/stock-adjustments",
        Some(&manager_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "manager list: {list}");
    assert_eq!(list["total"], 1);

    let (status, detail) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/stock-adjustments/{id}"),
        Some(&manager_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "manager get: {detail}");
    assert_eq!(detail["id"], id);

    let (status, reversed) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/stock-adjustments/{id}/reverse"),
        Some(&manager_cookie),
        Some(json!({ "reason": "Manager fixed it" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "manager reverse: {reversed}");
    assert_eq!(reversed["reversed_by"], manager_id.to_string());
    assert_eq!(stock_of(&pool, &owner_cookie, product).await, "10");

    // All four routes still require a session.
    for (method, uri, body) in [
        (
            Method::POST,
            "/api/v1/stock-adjustments".to_string(),
            Some(json!({})),
        ),
        (Method::GET, "/api/v1/stock-adjustments".to_string(), None),
        (Method::GET, format!("/api/v1/stock-adjustments/{id}"), None),
        (
            Method::POST,
            "/api/v1/stock-adjustments/00000000-0000-0000-0000-000000000000/reverse".to_string(),
            Some(json!({ "reason": "x" })),
        ),
    ] {
        let (status, _) = send(&pool, method, &uri, None, body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "unauthenticated {uri}");
    }
}

#[sqlx::test]
async fn concurrent_create_with_same_key_replays_even_when_remaining_stock_is_below_quantity(
    pool: PgPool,
) {
    let (actor_id, cookie) = login_as(&pool, "owner", Role::Owner).await;
    let product = create_product(&pool, &cookie, "Flour", "10.00", "15.00", None, None).await;
    seed_stock(&pool, actor_id, product, dec!(10), dec!(10.00)).await;

    let payload = json!({
        "reason": "damage",
        "note": "Concurrent drop",
        "items": [item(product, "out", "8")],
        "idempotency_key": "adj-concurrent-create-1"
    });
    let (r1, r2) = tokio::join!(
        send(
            &pool,
            Method::POST,
            "/api/v1/stock-adjustments",
            Some(&cookie),
            Some(payload.clone())
        ),
        send(
            &pool,
            Method::POST,
            "/api/v1/stock-adjustments",
            Some(&cookie),
            Some(payload)
        ),
    );
    let mut statuses = [r1.0, r2.0];
    statuses.sort();
    assert_eq!(
        statuses,
        [StatusCode::OK, StatusCode::CREATED],
        "r1={r1:?} r2={r2:?}"
    );
    assert_eq!(r1.1["id"], r2.1["id"]);
    assert_eq!(adjustment_count(&pool).await, 1);
    assert_eq!(stock_of(&pool, &cookie, product).await, "2");
}

#[sqlx::test]
async fn concurrent_reverse_with_same_key_replays_once_and_restores_stock_once(pool: PgPool) {
    let (actor_id, cookie) = login_as(&pool, "owner", Role::Owner).await;
    let a = create_product(&pool, &cookie, "Flour", "10.00", "15.00", None, None).await;
    let b = create_product(&pool, &cookie, "Sugar", "5.00", "8.00", None, None).await;
    seed_stock(&pool, actor_id, a, dec!(10), dec!(10.00)).await;
    seed_stock(&pool, actor_id, b, dec!(10), dec!(5.00)).await;

    let (status, created) = send(
        &pool,
        Method::POST,
        "/api/v1/stock-adjustments",
        Some(&cookie),
        Some(json!({
            "reason": "damage",
            "note": "Multi-product drop",
            "items": [item(b, "out", "3"), item(a, "out", "2")]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_str().unwrap();
    let payload = json!({
        "reason": "Entered twice",
        "idempotency_key": "adj-concurrent-rev-1"
    });
    let uri = format!("/api/v1/stock-adjustments/{id}/reverse");
    let (r1, r2) = tokio::join!(
        send(
            &pool,
            Method::POST,
            &uri,
            Some(&cookie),
            Some(payload.clone())
        ),
        send(&pool, Method::POST, &uri, Some(&cookie), Some(payload)),
    );
    assert_eq!(r1.0, StatusCode::OK, "r1={r1:?}");
    assert_eq!(r2.0, StatusCode::OK, "r2={r2:?}");
    assert_eq!(stock_of(&pool, &cookie, a).await, "10");
    assert_eq!(stock_of(&pool, &cookie, b).await, "10");
}
