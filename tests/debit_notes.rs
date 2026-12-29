//! Integration tests for append-only debit notes: previews, manual emission,
//! batch updates, detail reads and reversal.

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{NaiveDate, TimeZone, Utc};
use common::{app, seed_user_with_password};
use organox::auth::model::Role;
use organox::debit_notes::pricing::{
    PriceUpdateSettings, SalePricingInput, SalePricingItemInput, compute_sale_price_update,
    preview_customer_price_updates,
};
use organox::ledger;
use organox::settings::model::{UnpaidSalePriceUpdateDirection, UnpaidSalePriceUpdateTiming};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

async fn login(pool: &PgPool, username: &str, role: Role) -> (Uuid, String) {
    let (id, pw) = seed_user_with_password(pool, username, role).await;
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/auth/login")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "username": username, "password": pw }).to_string(),
        ))
        .unwrap();
    let resp = app(pool.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let cookie = resp
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    (id, cookie)
}

async fn send(
    router: &axum::Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        req = req.header("cookie", c);
    }
    let body = match body {
        Some(v) => {
            req = req.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let res = router
        .clone()
        .oneshot(req.body(body).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

async fn configure_price_updates(
    router: &axum::Router,
    cookie: &str,
    enabled: bool,
    direction: &str,
) {
    let (status, body) = send(
        router,
        "PATCH",
        "/api/v1/settings",
        Some(cookie),
        Some(json!({
            "unpaid_sale_price_update_enabled": enabled,
            "unpaid_sale_price_update_timing": "immediately",
            "unpaid_sale_price_update_direction": direction,
            "unpaid_sale_price_update_allow_waive": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "configure settings: {body}");
}

async fn seed_product_with_stock(
    router: &axum::Router,
    cookie: &str,
    name: &str,
    price: &str,
) -> Uuid {
    let (status, body) = send(
        router,
        "POST",
        "/api/v1/products",
        Some(cookie),
        Some(json!({
            "kind": "product",
            "name": name,
            "cost": "50.00",
            "price": price,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create product: {body}");
    let id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let (status, mv) = send(
        router,
        "POST",
        &format!("/api/v1/products/{id}/movements"),
        Some(cookie),
        Some(json!({
            "reason": "purchase",
            "quantity": "100",
            "unit_cost": "50.00"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "seed stock: {mv}");
    id
}

async fn create_customer(router: &axum::Router, cookie: &str, name: &str) -> Uuid {
    let (status, body) = send(
        router,
        "POST",
        "/api/v1/customers",
        Some(cookie),
        Some(json!({ "name": name })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create customer: {body}");
    body["id"].as_str().unwrap().parse().unwrap()
}

async fn complete_sale(
    router: &axum::Router,
    cookie: &str,
    customer: Uuid,
    product: Uuid,
    qty: &str,
    on_account: &str,
) -> Uuid {
    let (status, draft) = send(router, "POST", "/api/v1/sales/draft", Some(cookie), None).await;
    assert!(
        status == StatusCode::CREATED || status == StatusCode::OK,
        "draft: {status} {draft}"
    );
    let sale_id: Uuid = draft["id"].as_str().unwrap().parse().unwrap();

    let (status, body) = send(
        router,
        "PUT",
        &format!("/api/v1/sales/{sale_id}/customer"),
        Some(cookie),
        Some(json!({ "customer_id": customer })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "set customer: {body}");

    let (status, body) = send(
        router,
        "POST",
        &format!("/api/v1/sales/{sale_id}/items"),
        Some(cookie),
        Some(json!({ "product_id": product, "quantity": qty })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "add item: {body}");

    let (status, body) = send(
        router,
        "POST",
        &format!("/api/v1/sales/{sale_id}/complete"),
        Some(cookie),
        Some(json!({ "payments": [], "on_account": on_account })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "complete sale: {body}");
    sale_id
}

async fn set_price(pool: &PgPool, product: Uuid, price: Decimal) {
    sqlx::query("UPDATE products SET price = $2 WHERE id = $1")
        .bind(product)
        .bind(price)
        .execute(pool)
        .await
        .expect("update price");
}

async fn customer_account_id(pool: &PgPool, customer: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT ledger_account_id FROM customers WHERE id = $1")
        .bind(customer)
        .fetch_one(pool)
        .await
        .expect("customer account")
}

async fn emit_customer(
    router: &axum::Router,
    cookie: &str,
    customer: Uuid,
    body: Value,
) -> (StatusCode, Value) {
    send(
        router,
        "POST",
        &format!("/api/v1/customers/{customer}/debit-notes"),
        Some(cookie),
        Some(body),
    )
    .await
}

async fn apply_batch(router: &axum::Router, cookie: &str, body: Value) -> (StatusCode, Value) {
    send(
        router,
        "POST",
        "/api/v1/accounts/receivables/price-updates/apply",
        Some(cookie),
        Some(body),
    )
    .await
}

async fn assert_trial_balance_zero_sum(router: &axum::Router, cookie: &str) {
    let (status, body) = send(
        router,
        "GET",
        "/api/v1/ledger/trial-balance",
        Some(cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "trial balance: {body}");
    assert_eq!(body["is_balanced"], true, "trial balance: {body}");
    assert_eq!(body["total_debit"], body["total_credit"], "{body}");
}

#[sqlx::test]
async fn per_customer_preview_respects_enabled_flag_roles_and_missing_customer(pool: PgPool) {
    let (_, owner_cookie) = login(&pool, "owner", Role::Owner).await;
    let (_, manager_cookie) = login(&pool, "manager", Role::Manager).await;
    let router = app(pool.clone());
    let product = seed_product_with_stock(&router, &owner_cookie, "Bags", "100.00").await;
    let customer = create_customer(&router, &owner_cookie, "Preview Customer").await;
    let sale_id = complete_sale(&router, &owner_cookie, customer, product, "2", "200.00").await;
    set_price(&pool, product, dec!(120.00)).await;

    // Disabled by default: manager can read an empty enabled=false preview.
    let (status, body) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{customer}/price-updates/preview"),
        Some(&manager_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "disabled preview: {body}");
    assert_eq!(body["enabled"], false);
    assert_eq!(body["total_delta"], "0.00");
    assert_eq!(body["sales"].as_array().unwrap().len(), 0);

    configure_price_updates(&router, &owner_cookie, true, "up_only").await;

    let (status, body) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{customer}/price-updates/preview"),
        Some(&manager_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "enabled preview: {body}");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["timing"], "immediately");
    assert_eq!(body["direction"], "up_only");
    assert_eq!(body["allow_waive"], true);
    assert_eq!(body["total_delta"], "40.00");
    let sales = body["sales"].as_array().unwrap();
    assert_eq!(sales.len(), 1);
    let sale = &sales[0];
    assert_eq!(sale["sale_id"], sale_id.to_string());
    assert!(sale["sale_doc_number"].is_i64());
    assert_eq!(sale["base_outstanding"], "200.00");
    assert_eq!(sale["delta_total"], "40.00");
    assert_eq!(sale["updated_outstanding"], "240.00");
    assert_eq!(sale["unpaid_ratio"], "1.000000");
    let items = sale["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["net_quantity"], "2");
    assert_eq!(items[0]["previous_unit_price"], "100.00");
    assert_eq!(items[0]["new_unit_price"], "120.00");
    assert_eq!(items[0]["delta_amount"], "40.00");

    let missing = Uuid::now_v7();
    let (status, _) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{missing}/price-updates/preview"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn manual_emit_supports_subset_sequential_doc_numbers_and_balanced_ledger(pool: PgPool) {
    let (_, owner_cookie) = login(&pool, "owner", Role::Owner).await;
    let (_, manager_cookie) = login(&pool, "manager", Role::Manager).await;
    let router = app(pool.clone());
    let product = seed_product_with_stock(&router, &owner_cookie, "Bags", "100.00").await;
    let customer = create_customer(&router, &owner_cookie, "Manual Customer").await;
    let sale_a = complete_sale(&router, &owner_cookie, customer, product, "1", "100.00").await;
    let sale_b = complete_sale(&router, &owner_cookie, customer, product, "1", "100.00").await;
    set_price(&pool, product, dec!(120.00)).await;
    configure_price_updates(&router, &owner_cookie, true, "up_only").await;

    // Manager cannot emit.
    let (status, body) = emit_customer(
        &router,
        &manager_cookie,
        customer,
        json!({ "note": "manager attempt" }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "manager emit: {body}");

    // Subset: only sale_a.
    let (status, first) = emit_customer(
        &router,
        &owner_cookie,
        customer,
        json!({ "sale_ids": [sale_a], "note": "  First update  " }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "subset emit: {first}");
    assert_eq!(first["total_delta"], "20.00");
    let notes = first["debit_notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["sale_id"], sale_a.to_string());
    assert_eq!(notes[0]["total"], "20.00");
    assert_eq!(notes[0]["trigger_source"], "manual_customer");
    assert_eq!(notes[0]["note"], "First update");
    let doc_first = notes[0]["doc_number"].as_i64().unwrap();

    // Remaining sale_b.
    let (status, second) = emit_customer(&router, &owner_cookie, customer, json!({})).await;
    assert_eq!(status, StatusCode::CREATED, "remaining emit: {second}");
    let notes = second["debit_notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["sale_id"], sale_b.to_string());
    let doc_second = notes[0]["doc_number"].as_i64().unwrap();
    assert_eq!(doc_second, doc_first + 1, "doc numbers are sequential");

    // Nothing left to update.
    let (status, body) = emit_customer(&router, &owner_cookie, customer, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "empty emit: {body}");

    // Ledger party balance and global trial balance prove the entries are balanced.
    let account_id = customer_account_id(&pool, customer).await;
    let row: (Decimal, Decimal, Decimal, Decimal) = sqlx::query_as(
        "SELECT balance, charged_total, credited_total, outstanding_total
         FROM ledger_party_balances WHERE account_id = $1",
    )
    .bind(account_id)
    .fetch_one(&pool)
    .await
    .expect("party balance");
    assert_eq!(row.0, dec!(240.00));
    assert_eq!(row.1, dec!(240.00));
    assert_eq!(row.2, dec!(0.00));
    assert_eq!(row.3, dec!(240.00));
    assert_trial_balance_zero_sum(&router, &owner_cookie).await;
}

#[sqlx::test]
async fn manual_emit_hardening_disabled_missing_customer_invalid_choice_and_credit_limit(
    pool: PgPool,
) {
    let (_, owner_cookie) = login(&pool, "owner", Role::Owner).await;
    let router = app(pool.clone());
    let product = seed_product_with_stock(&router, &owner_cookie, "Bags", "100.00").await;
    let customer = create_customer(&router, &owner_cookie, "Limit Ignored").await;
    let other_customer = create_customer(&router, &owner_cookie, "Other").await;
    let sale_id = complete_sale(&router, &owner_cookie, customer, product, "2", "200.00").await;
    let other_sale = complete_sale(
        &router,
        &owner_cookie,
        other_customer,
        product,
        "1",
        "100.00",
    )
    .await;
    set_price(&pool, product, dec!(120.00)).await;

    // Disabled feature returns 409.
    let (status, body) = emit_customer(&router, &owner_cookie, customer, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "disabled emit: {body}");

    configure_price_updates(&router, &owner_cookie, true, "up_only").await;

    // Missing customer 404.
    let missing = Uuid::now_v7();
    let (status, _) = emit_customer(&router, &owner_cookie, missing, json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Sale of another customer / ineligible sale rejected with 422.
    let (status, body) = emit_customer(
        &router,
        &owner_cookie,
        customer,
        json!({ "sale_ids": [other_sale] }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "foreign sale: {body}"
    );

    // Lower the credit limit below the projected balance; debit note still succeeds.
    let (status, body) = send(
        &router,
        "PATCH",
        &format!("/api/v1/customers/{customer}"),
        Some(&owner_cookie),
        Some(json!({ "credit_limit": "10.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "set limit: {body}");

    let (status, body) = emit_customer(
        &router,
        &owner_cookie,
        customer,
        json!({ "sale_ids": [sale_id] }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "credit limit ignored: {body}");
    assert_eq!(body["total_delta"], "40.00");
}

#[sqlx::test]
async fn manual_emit_idempotency_replay_returns_original_without_double_charging(pool: PgPool) {
    let (_, owner_cookie) = login(&pool, "owner", Role::Owner).await;
    let router = app(pool.clone());
    let product = seed_product_with_stock(&router, &owner_cookie, "Bags", "100.00").await;
    let customer = create_customer(&router, &owner_cookie, "Idempotent").await;
    let _sale = complete_sale(&router, &owner_cookie, customer, product, "2", "200.00").await;
    set_price(&pool, product, dec!(120.00)).await;
    configure_price_updates(&router, &owner_cookie, true, "up_only").await;

    let body = json!({ "note": "Only once", "idempotency_key": "manual-key-1" });
    let (status, first) = emit_customer(&router, &owner_cookie, customer, body.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "first emit: {first}");
    let first_note = &first["debit_notes"][0];
    let first_id = first_note["id"].clone();

    let (status, replay) = emit_customer(&router, &owner_cookie, customer, body).await;
    assert_eq!(status, StatusCode::OK, "replay emit: {replay}");
    assert_eq!(replay["debit_notes"][0]["id"], first_id);
    assert_eq!(replay["total_delta"], "40.00");

    let account_id = customer_account_id(&pool, customer).await;
    let balance: Decimal =
        sqlx::query_scalar("SELECT balance FROM ledger_party_balances WHERE account_id = $1")
            .bind(account_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(balance, dec!(240.00), "replay must not double-charge");
    let note_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM debit_notes")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(note_count, 1);
}

#[sqlx::test]
async fn manual_emission_idempotency_payload_conflicts_and_namespaces(pool: PgPool) {
    let (_, cookie) = login(&pool, "owner", Role::Owner).await;
    let router = app(pool.clone());
    let product = seed_product_with_stock(&router, &cookie, "Bags", "100.00").await;
    let a = create_customer(&router, &cookie, "Alpha").await;
    let b = create_customer(&router, &cookie, "Beta").await;
    let sa = complete_sale(&router, &cookie, a, product, "1", "100.00").await;
    let sb = complete_sale(&router, &cookie, a, product, "1", "100.00").await;
    let bs = complete_sale(&router, &cookie, b, product, "1", "100.00").await;
    set_price(&pool, product, dec!(120.00)).await;
    configure_price_updates(&router, &cookie, true, "up_only").await;

    let first = json!({ "sale_ids": [sa], "note": "first", "idempotency_key": "k1" });
    let (status, emitted) = emit_customer(&router, &cookie, a, first).await;
    assert_eq!(status, StatusCode::CREATED, "emit: {emitted}");
    for payload in [
        json!({ "sale_ids": [sb], "note": "first", "idempotency_key": "k1" }),
        json!({ "sale_ids": [sa], "note": "other", "idempotency_key": "k1" }),
    ] {
        let (status, body) = emit_customer(&router, &cookie, a, payload).await;
        assert_eq!(status, StatusCode::CONFLICT, "emit conflict: {body}");
    }

    let cross = json!({ "sale_ids": [sb], "note": "first", "idempotency_key": "k1" });
    let (status, batch) = apply_batch(&router, &cookie, cross).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "cross-namespace batch: {batch}"
    );

    let batch = json!({ "sale_ids": [bs], "note": "batch", "idempotency_key": "k2" });
    let (status, applied) = apply_batch(&router, &cookie, batch).await;
    assert_eq!(status, StatusCode::CREATED, "batch: {applied}");
    for payload in [
        json!({ "customer_ids": [a], "sale_ids": [bs], "note": "batch", "idempotency_key": "k2" }),
        json!({ "sale_ids": [sa], "note": "batch", "idempotency_key": "k2" }),
        json!({ "sale_ids": [bs], "note": "other", "idempotency_key": "k2" }),
    ] {
        let (status, body) = apply_batch(&router, &cookie, payload).await;
        assert_eq!(status, StatusCode::CONFLICT, "batch conflict: {body}");
    }
}

#[sqlx::test]
async fn global_batch_preview_and_apply_filters_by_customer_and_sale(pool: PgPool) {
    let (_, owner_cookie) = login(&pool, "owner", Role::Owner).await;
    let (_, manager_cookie) = login(&pool, "manager", Role::Manager).await;
    let router = app(pool.clone());
    let product = seed_product_with_stock(&router, &owner_cookie, "Bags", "100.00").await;
    let alpha = create_customer(&router, &owner_cookie, "Alpha").await;
    let beta = create_customer(&router, &owner_cookie, "Beta").await;
    let alpha_one = complete_sale(&router, &owner_cookie, alpha, product, "1", "100.00").await;
    let alpha_two = complete_sale(&router, &owner_cookie, alpha, product, "1", "100.00").await;
    let _beta_sale = complete_sale(&router, &owner_cookie, beta, product, "1", "100.00").await;
    set_price(&pool, product, dec!(120.00)).await;
    configure_price_updates(&router, &owner_cookie, true, "up_only").await;

    // Owner-only preview and apply.
    let (status, _) = send(
        &router,
        "GET",
        "/api/v1/accounts/receivables/price-updates/preview",
        Some(&manager_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send(
        &router,
        "POST",
        "/api/v1/accounts/receivables/price-updates/apply",
        Some(&manager_cookie),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, preview) = send(
        &router,
        "GET",
        "/api/v1/accounts/receivables/price-updates/preview",
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "batch preview: {preview}");
    assert_eq!(preview["enabled"], true);
    assert_eq!(preview["customer_count"], 2);
    assert_eq!(preview["sale_count"], 3);
    assert_eq!(preview["total_delta"], "60.00");
    let customers = preview["customers"].as_array().unwrap();
    assert_eq!(customers.len(), 2);
    assert_eq!(customers[0]["customer_id"], alpha.to_string());
    assert_eq!(customers[0]["customer_name"], "Alpha");
    assert_eq!(customers[1]["customer_name"], "Beta");

    // Filter by one customer.
    let (status, applied) = send(
        &router,
        "POST",
        "/api/v1/accounts/receivables/price-updates/apply",
        Some(&owner_cookie),
        Some(json!({ "customer_ids": [beta] })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "apply beta: {applied}");
    assert_eq!(applied["customer_count"], 1);
    assert_eq!(applied["sale_count"], 1);
    assert_eq!(applied["total_delta"], "20.00");
    let notes = applied["debit_notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["customer_id"], beta.to_string());
    assert_eq!(notes[0]["trigger_source"], "manual_batch");

    // Filter by one sale of alpha.
    let (status, applied) = send(
        &router,
        "POST",
        "/api/v1/accounts/receivables/price-updates/apply",
        Some(&owner_cookie),
        Some(json!({ "sale_ids": [alpha_one] })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "apply alpha one: {applied}");
    assert_eq!(applied["sale_count"], 1);
    assert_eq!(applied["debit_notes"][0]["sale_id"], alpha_one.to_string());

    // Apply the rest, then replay the same keyed batch request.
    let (status, applied) = send(
        &router,
        "POST",
        "/api/v1/accounts/receivables/price-updates/apply",
        Some(&owner_cookie),
        Some(json!({ "sale_ids": [alpha_two], "idempotency_key": "batch-rest" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "apply alpha two: {applied}");
    let (status, replay) = send(
        &router,
        "POST",
        "/api/v1/accounts/receivables/price-updates/apply",
        Some(&owner_cookie),
        Some(json!({ "sale_ids": [alpha_two], "idempotency_key": "batch-rest" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "replay alpha two: {replay}");
    assert_eq!(replay["sale_count"], 1);
    assert_eq!(
        replay["debit_notes"][0]["id"],
        applied["debit_notes"][0]["id"]
    );

    let (status, body) = send(
        &router,
        "POST",
        "/api/v1/accounts/receivables/price-updates/apply",
        Some(&owner_cookie),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "nothing left: {body}");
}

#[sqlx::test]
async fn downward_emit_allocates_price_credit_to_the_sale_charge(pool: PgPool) {
    let (_, owner_cookie) = login(&pool, "owner", Role::Owner).await;
    let router = app(pool.clone());
    let product = seed_product_with_stock(&router, &owner_cookie, "Bags", "100.00").await;
    let customer = create_customer(&router, &owner_cookie, "Decrease").await;
    let sale_id = complete_sale(&router, &owner_cookie, customer, product, "2", "200.00").await;
    set_price(&pool, product, dec!(80.00)).await;
    configure_price_updates(&router, &owner_cookie, true, "both").await;

    let (status, preview) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{customer}/price-updates/preview"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "downward preview: {preview}");
    assert_eq!(preview["total_delta"], "-40.00");
    assert_eq!(preview["sales"][0]["delta_total"], "-40.00");
    assert_eq!(preview["sales"][0]["updated_outstanding"], "160.00");

    let (status, emitted) = emit_customer(&router, &owner_cookie, customer, json!({})).await;
    assert_eq!(status, StatusCode::CREATED, "downward emit: {emitted}");
    let note = &emitted["debit_notes"][0];
    assert_eq!(note["total"], "-40.00");
    assert_eq!(note["trigger_source"], "manual_customer");

    let open_outstanding: Decimal = ledger::repository::open_charge_lines_for_sale(&pool, sale_id)
        .await
        .unwrap()
        .into_iter()
        .map(|line| line.outstanding)
        .sum();
    assert_eq!(open_outstanding, dec!(160.00));

    let allocated: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(a.amount), 0)::numeric(14,2)
         FROM ledger_allocations a
         JOIN journal_lines src ON src.id = a.source_line_id
         JOIN journal_entries je ON je.id = src.entry_id
         JOIN journal_lines tgt ON tgt.id = a.target_line_id
         WHERE src.line_kind = 'price_credit'
           AND tgt.line_kind = 'charge'
           AND je.debit_note_id IS NOT NULL
           AND tgt.account_id = (SELECT ledger_account_id FROM customers WHERE id = $1)",
    )
    .bind(customer)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(allocated, dec!(40.00));
    assert_trial_balance_zero_sum(&router, &owner_cookie).await;

    let (status, _) = emit_customer(&router, &owner_cookie, customer, json!({})).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "re-baselined: nothing to emit"
    );
}

#[sqlx::test]
async fn detail_read_and_reversal_restore_balance_and_preview(pool: PgPool) {
    let (_, owner_cookie) = login(&pool, "owner", Role::Owner).await;
    let (_, manager_cookie) = login(&pool, "manager", Role::Manager).await;
    let router = app(pool.clone());
    let product = seed_product_with_stock(&router, &owner_cookie, "Bags", "100.00").await;
    let customer = create_customer(&router, &owner_cookie, "Reversal").await;
    let other = create_customer(&router, &owner_cookie, "Someone Else").await;
    let _sale = complete_sale(&router, &owner_cookie, customer, product, "2", "200.00").await;
    set_price(&pool, product, dec!(120.00)).await;
    configure_price_updates(&router, &owner_cookie, true, "up_only").await;

    let (status, emitted) = emit_customer(&router, &owner_cookie, customer, json!({})).await;
    assert_eq!(status, StatusCode::CREATED, "emit: {emitted}");
    let dn_id = emitted["debit_notes"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (status, detail) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{customer}/debit-notes/{dn_id}"),
        Some(&manager_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "detail: {detail}");
    assert_eq!(detail["id"], dn_id);
    assert!(detail["sale_doc_number"].is_i64());
    assert_eq!(detail["operator"]["display_name"], "owner");
    assert_eq!(detail["items"].as_array().unwrap().len(), 1);
    assert_eq!(detail["is_reversed"], false);
    assert_eq!(detail["reversed_at"], Value::Null);

    let (status, _) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{other}/debit-notes/{dn_id}"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "wrong customer hides DN");

    // Manager cannot reverse; blank reason is 422.
    let (status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/debit-notes/{dn_id}/reverse"),
        Some(&manager_cookie),
        Some(json!({ "reason": "Not allowed" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/debit-notes/{dn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "   " })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "blank reason: {body}"
    );

    // Owner reversal restores the balance and the live preview.
    let (status, reversed) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/debit-notes/{dn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Price correction", "idempotency_key": "rev-1" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse: {reversed}");
    assert_eq!(reversed["is_reversed"], true);
    assert_eq!(reversed["reversal_reason"], "Price correction");
    assert!(reversed["reversed_at"].is_string());

    // Identical replay with the same key returns the same reversed document.
    let (status, replay) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/debit-notes/{dn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Price correction", "idempotency_key": "rev-1" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse replay: {replay}");
    assert_eq!(replay["reversed_at"], reversed["reversed_at"]);

    let account_id = customer_account_id(&pool, customer).await;
    let balance: Decimal =
        sqlx::query_scalar("SELECT balance FROM ledger_party_balances WHERE account_id = $1")
            .bind(account_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(balance, dec!(200.00));
    let (status, preview) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{customer}/price-updates/preview"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "preview after reversal: {preview}");
    assert_eq!(preview["total_delta"], "40.00");

    // Double reversal is 409.
    let (status, body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/debit-notes/{dn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Again" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "double reversal: {body}");
    assert_trial_balance_zero_sum(&router, &owner_cookie).await;
}

#[sqlx::test]
async fn reversal_is_blocked_when_active_credit_notes_exceed_the_restored_cap(pool: PgPool) {
    let (owner_id, owner_cookie) = login(&pool, "owner", Role::Owner).await;
    let router = app(pool.clone());
    let product = seed_product_with_stock(&router, &owner_cookie, "Bags", "100.00").await;
    let customer = create_customer(&router, &owner_cookie, "Blocked Reversal").await;
    let sale_id = complete_sale(&router, &owner_cookie, customer, product, "2", "200.00").await;
    set_price(&pool, product, dec!(120.00)).await;
    configure_price_updates(&router, &owner_cookie, true, "up_only").await;

    let (status, emitted) = emit_customer(&router, &owner_cookie, customer, json!({})).await;
    assert_eq!(status, StatusCode::CREATED, "emit: {emitted}");
    let dn_id: Uuid = emitted["debit_notes"][0]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // Simulate an active credit note valued at the effective adjusted price
    // (240.00), which is allowed while the 40.00 debit note is active.
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, reason, created_by)
         VALUES ($1, $2, $3, 'Adjusted return', $4)",
    )
    .bind(Uuid::now_v7())
    .bind(sale_id)
    .bind(dec!(240.00))
    .bind(owner_id)
    .execute(&pool)
    .await
    .expect("insert effective-price credit note");

    let (status, body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/debit-notes/{dn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Cannot fit credit note" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "blocked reversal: {body}");

    let (status, detail) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{customer}/debit-notes/{dn_id}"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["is_reversed"], false, "failed reversal rolled back");
}

#[test]
fn extreme_schema_valid_decimals_do_not_panic_while_allocating_items() {
    let settings = PriceUpdateSettings {
        enabled: true,
        timing: UnpaidSalePriceUpdateTiming::Immediately,
        direction: UnpaidSalePriceUpdateDirection::UpOnly,
    };
    let input = SalePricingInput {
        sale_id: Uuid::from_u128(1),
        doc_number: Some(1),
        customer_id: Uuid::from_u128(2),
        completed_at: Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap(),
        due_date: Some(NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()),
        original_sale_total: dec!(999999999999.99),
        open_outstanding: dec!(999999999999.99),
        items: vec![SalePricingItemInput {
            sale_item_id: Uuid::from_u128(10),
            product_id: Uuid::from_u128(1000),
            product_name: "Extreme".to_string(),
            sku: None,
            unit_code: "unit".to_string(),
            net_quantity: dec!(999999999.999),
            baseline_unit_price: dec!(1.00),
            current_catalog_price: dec!(999999999999.99),
            prior_line_effective_subtotal: dec!(999999999999.99),
        }],
    };

    let preview = compute_sale_price_update(
        &input,
        &settings,
        NaiveDate::from_ymd_opt(2026, 12, 28).unwrap(),
    )
    .expect("extreme preview must not panic or disappear");
    let sum: Decimal = preview.items.iter().map(|item| item.delta_amount).sum();
    assert_eq!(sum, preview.total_delta);
}

#[sqlx::test]
async fn disabled_preview_short_circuits_before_loading_rows(pool: PgPool) {
    let settings = PriceUpdateSettings {
        enabled: false,
        timing: UnpaidSalePriceUpdateTiming::Immediately,
        direction: UnpaidSalePriceUpdateDirection::UpOnly,
    };
    let closed = pool.clone();
    closed.close().await;
    let today = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();

    let preview = preview_customer_price_updates(&closed, Uuid::now_v7(), &settings, today)
        .await
        .expect("disabled preview must not touch the pool");
    assert!(preview.sales.is_empty());
    assert_eq!(preview.total_delta, Decimal::ZERO);
}
