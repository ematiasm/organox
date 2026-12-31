//! Integration tests for `POST /api/v1/credit-notes/{id}/reverse` (Slice 6 T4 / S1, S5).

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::common::{app, seed_user_with_password};
use organox::auth::model::Role;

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

async fn setup_wallet_and_method(pool: &PgPool, cookie: &str, name: &str) -> (Uuid, Uuid) {
    let (status, w) = send(
        pool,
        Method::POST,
        "/api/v1/wallets",
        Some(cookie),
        Some(json!({ "name": format!("{name} Wallet") })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let wallet_id = Uuid::parse_str(w["id"].as_str().unwrap()).unwrap();

    let (status, m) = send(
        pool,
        Method::POST,
        "/api/v1/payment-methods",
        Some(cookie),
        Some(json!({ "name": format!("{name} Method"), "wallet_id": wallet_id })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let method_id = Uuid::parse_str(m["id"].as_str().unwrap()).unwrap();
    (wallet_id, method_id)
}

async fn setup_product(
    pool: &PgPool,
    cookie: &str,
    name: &str,
    cost: &str,
    price: &str,
    initial_stock: &str,
) -> Uuid {
    let (status, body) = send(
        pool,
        Method::POST,
        "/api/v1/products",
        Some(cookie),
        Some(json!({
            "kind": "product",
            "name": name,
            "cost": cost,
            "price": price
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create product failed: {body}");
    let id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();

    if initial_stock != "0" {
        let (status, mv) = send(
            pool,
            Method::POST,
            &format!("/api/v1/products/{id}/movements"),
            Some(cookie),
            Some(json!({
                "reason": "purchase",
                "quantity": initial_stock,
                "unit_cost": cost
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "seed stock failed: {mv}");
    }
    id
}

async fn setup_customer(pool: &PgPool, cookie: &str, name: &str) -> Uuid {
    let (status, body) = send(
        pool,
        Method::POST,
        "/api/v1/customers",
        Some(cookie),
        Some(json!({ "name": name })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn complete_sale(
    pool: &PgPool,
    cookie: &str,
    customer_id: Option<Uuid>,
    items: &[(Uuid, &str)],
    payments: Value,
    on_account: &str,
) -> (Uuid, Value) {
    let (status, draft) = send(
        pool,
        Method::POST,
        "/api/v1/sales/draft",
        Some(cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let sale_id = Uuid::parse_str(draft["id"].as_str().unwrap()).unwrap();

    if let Some(cid) = customer_id {
        let (status, _) = send(
            pool,
            Method::PUT,
            &format!("/api/v1/sales/{sale_id}/customer"),
            Some(cookie),
            Some(json!({ "customer_id": cid })),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }

    for (product_id, quantity) in items {
        let (status, item_body) = send(
            pool,
            Method::POST,
            &format!("/api/v1/sales/{sale_id}/items"),
            Some(cookie),
            Some(json!({ "product_id": product_id, "quantity": quantity })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "add item failed: {item_body}");
    }

    let (status, completed) = send(
        pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/complete"),
        Some(cookie),
        Some(json!({ "payments": payments, "on_account": on_account })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "complete sale failed: {completed}");
    (sale_id, completed)
}

async fn assert_trial_balance_is_balanced(pool: &PgPool, owner_cookie: &str) {
    let (status, tb) = send(
        pool,
        Method::GET,
        "/api/v1/ledger/trial-balance",
        Some(owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "trial balance failed: {tb}");
    assert_eq!(tb["is_balanced"], true, "trial balance unbalanced: {tb}");
    assert_eq!(tb["total_debit"], tb["total_credit"]);
}

async fn product_stock(pool: &PgPool, cookie: &str, product_id: Uuid) -> String {
    let (status, body) = send(
        pool,
        Method::GET,
        &format!("/api/v1/products/{product_id}"),
        Some(cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    body["stock"].as_str().unwrap().to_string()
}

async fn wallet_balance(pool: &PgPool, cookie: &str, wallet_id: Uuid) -> String {
    let (status, body) = send(
        pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}"),
        Some(cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    body["balance"].as_str().unwrap().to_string()
}

#[sqlx::test]
async fn customer_credit_note_reversal_restores_ar_wallet_stock_and_recredit_capacity(
    pool: PgPool,
) {
    let (_, owner_cookie) = login_as(&pool, "owner_cn_cust", Role::Owner).await;
    let (_, manager_cookie) = login_as(&pool, "manager_cn_cust", Role::Manager).await;

    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Cash").await;
    let product_id = setup_product(&pool, &owner_cookie, "Yerba", "50.00", "100.00", "10").await;
    let customer_id = setup_customer(&pool, &owner_cookie, "Acme Customer").await;

    // Sale of 3 units ($300.00): $200.00 upfront cash + $100.00 on account.
    // Stock after sale: 7. Wallet: 200.00. Customer AR balance: 100.00.
    let (sale_id, _) = complete_sale(
        &pool,
        &owner_cookie,
        Some(customer_id),
        &[(product_id, "3")],
        json!([{ "payment_method_id": method_id, "amount": "200.00" }]),
        "100.00",
    )
    .await;

    // Credit note returning 2 units ($200.00): cancels $100.00 debt + refunds $100.00 to wallet.
    // Stock becomes 9, wallet becomes 100.00, customer AR balance becomes 0.00.
    let (status, cn1) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Damaged bags",
            "items": [{ "product_id": product_id, "quantity": "2" }],
            "surplus_mode": "wallet_refund"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create cn1 failed: {cn1}");
    let cn1_id = Uuid::parse_str(cn1["id"].as_str().unwrap()).unwrap();
    let cn1_payment_id = cn1["payment_id"].as_str().unwrap().to_string();
    assert_eq!(cn1["debt_cancelled"], "100.00");
    assert_eq!(cn1["refunds"][0]["amount"], "100.00");
    assert_eq!(cn1["is_reversed"], false);
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "9");
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "100.00"
    );

    // Manager reverses the credit note (proving manager role is authorized).
    let (status, reversed) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{cn1_id}/reverse"),
        Some(&manager_cookie),
        Some(json!({ "reason": "  Issued on wrong sale  " })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse cn1 failed: {reversed}");
    assert_eq!(reversed["id"], cn1_id.to_string());
    assert_eq!(reversed["is_reversed"], true);
    assert!(!reversed["reversal_entry_id"].is_null());
    assert!(!reversed["reversed_at"].is_null());
    assert_eq!(reversed["reversal_reason"], "Issued on wrong sale");
    assert_eq!(reversed["total"], "200.00");

    // Customer AR balance & reopened sale outstanding restored to 100.00.
    let (status, acct) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/customers/{customer_id}/account"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(acct["balance"], "100.00");
    assert_eq!(acct["outstanding_total"], "100.00");
    let open_sales = acct["outstanding_sales"].as_array().unwrap();
    assert_eq!(open_sales.len(), 1);
    assert_eq!(open_sales[0]["sale_id"], sale_id.to_string());
    assert_eq!(open_sales[0]["outstanding"], "100.00");

    // Wallet balance restored to 200.00 and movement shows `reversal_in` linked to the CN payment.
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "200.00"
    );
    let (status, wallet_mvs) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mvs = wallet_mvs.as_array().unwrap();
    assert_eq!(mvs[0]["kind"], "reversal_in");
    assert_eq!(mvs[0]["amount"], "100.00");
    assert_eq!(mvs[0]["signed_amount"], "100.00");
    assert_eq!(mvs[0]["payment_id"], cn1_payment_id);

    // Stock restored back to 7 via a `credit_note_reversal` movement referencing cn1_id.
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "7");
    let (status, stock_mvs) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/products/{product_id}/movements"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let rev_stock_mv = stock_mvs
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["reason"] == "credit_note_reversal")
        .expect("expected credit_note_reversal stock movement");
    assert_eq!(rev_stock_mv["quantity"], "2");
    assert_eq!(rev_stock_mv["signed_quantity"], "-2");
    assert_eq!(rev_stock_mv["note"], "Issued on wrong sale");
    let linked_rev_mv_count: i64 = sqlx::query_scalar!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM stock_movements
        WHERE credit_note_id = $1
          AND reason = 'credit_note_reversal'
        "#,
        cn1_id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(linked_rev_mv_count, 1);

    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;

    // Sale credit summary reflects freed quantities, totals, and wallet refund capacity.
    let (status, summary) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["refunded_total"], "0.00");
    assert_eq!(summary["refundable_total"], "300.00");
    assert_eq!(summary["sale_outstanding"], "100.00");
    assert_eq!(summary["wallet_refundable_capacity"], "200.00");
    assert_eq!(summary["items"][0]["credited_quantity"], "0");
    assert_eq!(summary["items"][0]["returnable_quantity"], "3");

    // Re-issuing a full credit note for all 3 units ($300 = $100 debt + $200 wallet refund)
    // succeeds — verifying write-side refunded_so_far, creditable_lines, and remaining_tenders!
    let (status, cn2) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Correct full return",
            "items": [{ "product_id": product_id, "quantity": "3" }],
            "surplus_mode": "wallet_refund"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "re-create cn2 failed: {cn2}");
    let cn2_id = Uuid::parse_str(cn2["id"].as_str().unwrap()).unwrap();
    assert_eq!(cn2["total"], "300.00");
    assert_eq!(cn2["debt_cancelled"], "100.00");
    assert_eq!(cn2["refunds"][0]["amount"], "200.00");
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "0.00"
    );
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "10");

    // Owner can also reverse cn2 cleanly.
    let (status, rev2) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{cn2_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Owner audit reversal" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "owner reverse cn2 failed: {rev2}");
    assert_eq!(rev2["is_reversed"], true);
    assert_eq!(rev2["reversal_reason"], "Owner audit reversal");
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "200.00"
    );
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "7");
    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test]
async fn walkin_credit_note_reversal_restores_multiple_tenders_stock_and_allows_reissue(
    pool: PgPool,
) {
    let (_, owner_cookie) = login_as(&pool, "owner_cn_walkin", Role::Owner).await;
    let (cash_wallet, cash_method) = setup_wallet_and_method(&pool, &owner_cookie, "Cash").await;
    let (card_wallet, card_method) = setup_wallet_and_method(&pool, &owner_cookie, "Card").await;
    let product_id = setup_product(&pool, &owner_cookie, "Coffee", "40.00", "100.00", "5").await;

    // Walk-in sale: 2 units ($200.00), split $80 Cash + $120 Card.
    let (sale_id, _) = complete_sale(
        &pool,
        &owner_cookie,
        None,
        &[(product_id, "2")],
        json!([
            { "payment_method_id": cash_method, "amount": "80.00" },
            { "payment_method_id": card_method, "amount": "120.00" }
        ]),
        "0.00",
    )
    .await;
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "3");

    // Full return ($200.00 -> $80 Cash + $120 Card).
    let (status, cn1) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Walk-in return",
            "items": [{ "product_id": product_id, "quantity": "2" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "walkin cn1 failed: {cn1}");
    let cn1_id = Uuid::parse_str(cn1["id"].as_str().unwrap()).unwrap();
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, cash_wallet).await,
        "0.00"
    );
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, card_wallet).await,
        "0.00"
    );
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "5");

    // Reverse the walk-in credit note.
    let (status, rev) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{cn1_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Customer decided to keep goods" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "walkin reverse failed: {rev}");
    assert_eq!(rev["is_reversed"], true);
    assert_eq!(rev["reversal_reason"], "Customer decided to keep goods");

    // Both wallet balances and stock are restored.
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, cash_wallet).await,
        "80.00"
    );
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, card_wallet).await,
        "120.00"
    );
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "3");
    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;

    // Re-issuing a full credit note up to the original walk-in tenders succeeds.
    let (status, cn2) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Re-issued walk-in return",
            "items": [{ "product_id": product_id, "quantity": "2" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "walkin re-issue failed: {cn2}");
    assert_eq!(cn2["total"], "200.00");
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, cash_wallet).await,
        "0.00"
    );
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, card_wallet).await,
        "0.00"
    );
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "5");
    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;
}

/// Reversing a credit note carries the return movement's unit cost onto the
/// `credit_note_reversal` stock movement.
#[sqlx::test]
async fn credit_note_reversal_carries_return_movement_unit_cost(pool: PgPool) {
    let (_, owner_cookie) = login_as(&pool, "owner_cn_mv_cost", Role::Owner).await;
    let (_, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "CostCash").await;
    let product_id = setup_product(&pool, &owner_cookie, "Yerba", "50.00", "100.00", "10").await;

    let (sale_id, _) = complete_sale(
        &pool,
        &owner_cookie,
        None,
        &[(product_id, "2")],
        json!([{ "payment_method_id": method_id, "amount": "200.00" }]),
        "0.00",
    )
    .await;

    let (status, cn) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Returned",
            "items": [{ "product_id": product_id, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create cn failed: {cn}");
    let cn_id = Uuid::parse_str(cn["id"].as_str().unwrap()).unwrap();

    let return_unit_cost: Option<String> = sqlx::query_scalar(
        "SELECT unit_cost::text FROM stock_movements \
         WHERE credit_note_id = $1 AND reason = 'return'",
    )
    .bind(cn_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(return_unit_cost.as_deref(), Some("50.00"));

    let (status, reversed) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{cn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Wrong document" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse cn failed: {reversed}");

    let reversal_unit_cost: Option<String> = sqlx::query_scalar(
        "SELECT unit_cost::text FROM stock_movements \
         WHERE credit_note_id = $1 AND reason = 'credit_note_reversal'",
    )
    .bind(cn_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(reversal_unit_cost.as_deref(), Some("50.00"));
}

#[sqlx::test]
async fn stock_availability_guard_rejects_reversal_when_returned_goods_were_resold(pool: PgPool) {
    let (_, owner_cookie) = login_as(&pool, "owner_cn_stock", Role::Owner).await;
    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Cash").await;
    let product_id = setup_product(&pool, &owner_cookie, "Flour", "20.00", "50.00", "2").await;

    // Sell all 2 units (stock -> 0).
    let (sale_id, _) = complete_sale(
        &pool,
        &owner_cookie,
        None,
        &[(product_id, "2")],
        json!([{ "payment_method_id": method_id, "amount": "100.00" }]),
        "0.00",
    )
    .await;
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "0");

    // Credit note returns 2 units (stock -> 2, wallet -> 0.00).
    let (status, cn) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Returned",
            "items": [{ "product_id": product_id, "quantity": "2" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let cn_id = Uuid::parse_str(cn["id"].as_str().unwrap()).unwrap();
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "2");

    // Resell 1 of the returned units (stock -> 1, wallet -> 50.00).
    complete_sale(
        &pool,
        &owner_cookie,
        None,
        &[(product_id, "1")],
        json!([{ "payment_method_id": method_id, "amount": "50.00" }]),
        "0.00",
    )
    .await;
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "1");

    // Reversing the credit note requires 2 units, but only 1 is available -> 409 Conflict.
    let (status, problem) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{cn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Try reversing after resale" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "expected 409: {problem}");
    let detail = problem["detail"].as_str().unwrap();
    assert!(
        detail.contains("insufficient stock") && detail.contains("Flour"),
        "unexpected detail: {detail}"
    );

    // Neither ledger nor stock was mutated.
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "1");
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "50.00"
    );
    let (status, summary) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["credit_notes"][0]["is_reversed"], false);

    // Once stock is replenished back to 2, reversing succeeds.
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/products/{product_id}/movements"),
        Some(&owner_cookie),
        Some(json!({ "reason": "purchase", "quantity": "1", "unit_cost": "20.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, reversed) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{cn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Reversing after restock" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "expected 200: {reversed}");
    assert_eq!(reversed["is_reversed"], true);
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "0");
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "150.00"
    );
    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test]
async fn downstream_credit_refund_guard_blocks_until_credit_refund_is_reversed(pool: PgPool) {
    let (_, owner_cookie) = login_as(&pool, "owner_cn_downstream", Role::Owner).await;
    let (_, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Cash").await;
    let product_id = setup_product(&pool, &owner_cookie, "Sugar", "30.00", "100.00", "5").await;
    let customer_id = setup_customer(&pool, &owner_cookie, "Credit Refund Customer").await;

    // Customer pays $100.00 upfront.
    let (sale_id, _) = complete_sale(
        &pool,
        &owner_cookie,
        Some(customer_id),
        &[(product_id, "1")],
        json!([{ "payment_method_id": method_id, "amount": "100.00" }]),
        "0.00",
    )
    .await;

    // Credit note with surplus_mode = customer_credit leaves $100.00 available_credit.
    let (status, cn) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Store credit",
            "items": [{ "product_id": product_id, "quantity": "1" }],
            "surplus_mode": "customer_credit"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let cn_id = Uuid::parse_str(cn["id"].as_str().unwrap()).unwrap();
    assert_eq!(cn["credit_granted"], "100.00");

    // Refund $60.00 of that credit via POST /customers/{id}/credit-refunds.
    let (status, cref) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/customers/{customer_id}/credit-refunds"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "60.00",
            "note": "Cash out credit"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "credit refund failed: {cref}");
    let cref_payment_id =
        Uuid::parse_str(cref["operational_payment_id"].as_str().unwrap()).unwrap();

    // Reversing the credit note must be rejected with 409 while the credit refund is active.
    let (status, problem) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{cn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Blocked by credit refund" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "expected 409: {problem}");
    assert!(
        problem["detail"]
            .as_str()
            .unwrap()
            .contains("active credit refund"),
        "unexpected detail: {problem}"
    );

    // Reverse the downstream credit refund first via POST /payments/{id}/reverse.
    let (status, rev_pay) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{cref_payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Undo credit refund first" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "reverse credit refund failed: {rev_pay}"
    );

    // Now reversing the credit note succeeds (200 OK).
    let (status, rev_cn) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{cn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Credit refund reversed first" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse cn failed: {rev_cn}");
    assert_eq!(rev_cn["is_reversed"], true);

    // Customer account returns to 0.00 balance / 0.00 available credit, and a new credit note can be issued.
    let (status, acct) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/customers/{customer_id}/account"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(acct["balance"], "0.00");
    assert_eq!(acct["available_credit"], "0.00");
    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test]
async fn auth_not_found_validation_zero_total_idempotency_and_double_reversal_rules(pool: PgPool) {
    let (_, owner_cookie) = login_as(&pool, "owner_cn_rules", Role::Owner).await;
    let (_, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Cash").await;
    let paid_product = setup_product(&pool, &owner_cookie, "Tea", "10.00", "40.00", "5").await;
    let free_product = setup_product(&pool, &owner_cookie, "Sample", "0.00", "0.00", "5").await;

    // 1. Unauthenticated -> 401.
    let random_id = Uuid::now_v7();
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{random_id}/reverse"),
        None,
        Some(json!({ "reason": "No session" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 2. Missing credit note ID -> 404.
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{random_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Not found" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // 3. Validation (422): blank reason, oversized reason (>500), blank key, oversized key (>100).
    for payload in [
        json!({ "reason": "" }),
        json!({ "reason": "   \t\n " }),
        json!({ "reason": "x".repeat(501) }),
        json!({ "reason": "Valid reason", "idempotency_key": "   " }),
        json!({ "reason": "Valid reason", "idempotency_key": "k".repeat(101) }),
    ] {
        let (status, body) = send(
            &pool,
            Method::POST,
            &format!("/api/v1/credit-notes/{random_id}/reverse"),
            Some(&owner_cookie),
            Some(payload.clone()),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "expected 422 for {payload}: {body}"
        );
    }

    // 4. Zero-total credit note -> 409 Conflict ("zero-total credit notes have no ledger entry to reverse").
    let (zero_sale_id, _) = complete_sale(
        &pool,
        &owner_cookie,
        None,
        &[(free_product, "1")],
        json!([]),
        "0.00",
    )
    .await;
    let (status, zero_cn) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{zero_sale_id}/credit-notes"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Sample return",
            "items": [{ "product_id": free_product, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let zero_cn_id = Uuid::parse_str(zero_cn["id"].as_str().unwrap()).unwrap();
    assert_eq!(zero_cn["total"], "0.00");

    let (status, problem) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{zero_cn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Try reversing zero-total note" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "expected 409: {problem}");
    assert!(
        problem["detail"].as_str().unwrap().contains("zero-total"),
        "unexpected detail: {problem}"
    );

    // 5. Paid sale + credit note -> idempotent retry (even after stock drops to 0),
    //    idempotency payload mismatch (409), and double reversal without matching key (409).
    let (sale_id, _) = complete_sale(
        &pool,
        &owner_cookie,
        None,
        &[(paid_product, "2")],
        json!([{ "payment_method_id": method_id, "amount": "80.00" }]),
        "0.00",
    )
    .await;
    let (status, cn) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Mistaken return",
            "items": [{ "product_id": paid_product, "quantity": "2" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let cn_id = Uuid::parse_str(cn["id"].as_str().unwrap()).unwrap();

    // First reversal with idempotency_key.
    let (status, first_rev) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{cn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "  Wrong document  ",
            "idempotency_key": "  cn-rev-key-1  "
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "first reverse failed: {first_rev}");
    assert_eq!(first_rev["is_reversed"], true);
    assert_eq!(first_rev["reversal_reason"], "Wrong document");
    let reversal_entry_id = first_rev["reversal_entry_id"].as_str().unwrap().to_string();
    assert_eq!(product_stock(&pool, &owner_cookie, paid_product).await, "3");

    // Drain all remaining stock to 0 via a manual loss movement.
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/products/{paid_product}/movements"),
        Some(&owner_cookie),
        Some(json!({ "reason": "loss", "quantity": "3", "note": "Clear shelf" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(product_stock(&pool, &owner_cookie, paid_product).await, "0");

    // Identical retry with same key & reason returns 200 OK even though stock is now 0,
    // and writes no duplicate stock movement.
    let (status, replay) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{cn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Wrong document",
            "idempotency_key": "cn-rev-key-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "idempotent replay failed: {replay}");
    assert_eq!(replay["is_reversed"], true);
    assert_eq!(replay["reversal_entry_id"], reversal_entry_id);
    assert_eq!(product_stock(&pool, &owner_cookie, paid_product).await, "0");

    let rev_mv_count: i64 = sqlx::query_scalar!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM stock_movements
        WHERE credit_note_id = $1
          AND reason = 'credit_note_reversal'
        "#,
        cn_id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(rev_mv_count, 1);

    // Same idempotency key with a different reason -> 409 Conflict.
    let (status, mismatch) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{cn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Different reason",
            "idempotency_key": "cn-rev-key-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "expected 409: {mismatch}");

    // Double reversal without key -> 409 Conflict.
    let (status, dup_no_key) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{cn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Wrong document" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "expected 409: {dup_no_key}");

    // Double reversal with a different key -> 409 Conflict.
    let (status, dup_new_key) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/credit-notes/{cn_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Wrong document",
            "idempotency_key": "cn-rev-key-2"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "expected 409: {dup_new_key}");
    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test]
async fn concurrent_credit_note_reversal_and_credit_note_create_do_not_deadlock(pool: PgPool) {
    let (_, owner_cookie) = login_as(&pool, "owner_cn_concurrent", Role::Owner).await;
    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Cash").await;
    let product_id = setup_product(&pool, &owner_cookie, "Rice", "10.00", "25.00", "20").await;
    let customer_id = setup_customer(&pool, &owner_cookie, "Concurrent Customer").await;

    // Two completed sales for the SAME registered customer and SAME product:
    // 4 units @ $25.00 = $100.00 paid upfront each. Stock: 20 -> 12. Wallet: $200.00.
    let (sale_1, _) = complete_sale(
        &pool,
        &owner_cookie,
        Some(customer_id),
        &[(product_id, "4")],
        json!([{ "payment_method_id": method_id, "amount": "100.00" }]),
        "0.00",
    )
    .await;
    let (sale_2, _) = complete_sale(
        &pool,
        &owner_cookie,
        Some(customer_id),
        &[(product_id, "4")],
        json!([{ "payment_method_id": method_id, "amount": "100.00" }]),
        "0.00",
    )
    .await;

    // Race reversing a credit note on `sale_1` against creating a credit note on
    // `sale_2` for the SAME registered customer and SAME product.
    // `credit_notes::reversals` locks `products` `FOR NO KEY UPDATE` (compatible
    // with PostgreSQL's implicit `FOR KEY SHARE` FK check when `credit_notes::create`
    // inserts `credit_note_items` and `stock_movements` under the customer advisory
    // lock), so both transactions serialize cleanly without a 40P01 AB-BA deadlock.
    for round in 0..4 {
        let (status, cn1) = send(
            &pool,
            Method::POST,
            &format!("/api/v1/sales/{sale_1}/credit-notes"),
            Some(&owner_cookie),
            Some(json!({
                "reason": format!("Round {round} sale_1 return"),
                "items": [{ "product_id": product_id, "quantity": "1" }],
                "surplus_mode": "wallet_refund"
            })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "round {round} seed cn1 failed: {cn1}"
        );
        let cn1_id = Uuid::parse_str(cn1["id"].as_str().unwrap()).unwrap();

        let reverse_uri = format!("/api/v1/credit-notes/{cn1_id}/reverse");
        let create_uri = format!("/api/v1/sales/{sale_2}/credit-notes");

        let (rev_res, create_res) = tokio::join!(
            send(
                &pool,
                Method::POST,
                &reverse_uri,
                Some(&owner_cookie),
                Some(json!({ "reason": format!("Round {round} concurrent reversal") })),
            ),
            send(
                &pool,
                Method::POST,
                &create_uri,
                Some(&owner_cookie),
                Some(json!({
                    "reason": format!("Round {round} concurrent create"),
                    "items": [{ "product_id": product_id, "quantity": "1" }],
                    "surplus_mode": "wallet_refund"
                })),
            ),
        );

        assert_eq!(
            rev_res.0,
            StatusCode::OK,
            "round {round} reversal failed (possible deadlock): {rev_res:?}"
        );
        assert_eq!(rev_res.1["is_reversed"], true);
        assert_eq!(
            create_res.0,
            StatusCode::CREATED,
            "round {round} create failed (possible deadlock): {create_res:?}"
        );
    }

    // Net effect: all 4 credit notes on sale_1 were reversed (net 0), while
    // 4 units ($100.00) were returned on sale_2 -> stock = 12 + 4 = 16,
    // wallet = 200.00 - 100.00 = 100.00.
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "16");
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "100.00"
    );
    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;
}
