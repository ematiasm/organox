//! Integration tests for `POST /api/v1/payments/{id}/reverse` (Slice 6 T3 / S1, S4).

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::common::{app, seed_user_with_password};
use organox::auth::model::Role;
use organox::ledger::{self, NewReversal};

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

async fn setup_product(pool: &PgPool, cookie: &str, name: &str, cost: &str, price: &str) -> Uuid {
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
    assert_eq!(status, StatusCode::CREATED);
    let id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();

    let (status, _) = send(
        pool,
        Method::POST,
        &format!("/api/v1/products/{id}/movements"),
        Some(cookie),
        Some(json!({ "reason": "purchase", "quantity": "20", "unit_cost": cost })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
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

async fn setup_supplier(pool: &PgPool, cookie: &str, name: &str) -> Uuid {
    let (status, body) = send(
        pool,
        Method::POST,
        "/api/v1/suppliers",
        Some(cookie),
        Some(json!({ "name": name })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn complete_customer_sale(
    pool: &PgPool,
    cookie: &str,
    customer_id: Uuid,
    product_id: Uuid,
    quantity: &str,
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

    let (status, _) = send(
        pool,
        Method::PUT,
        &format!("/api/v1/sales/{sale_id}/customer"),
        Some(cookie),
        Some(json!({ "customer_id": customer_id })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = send(
        pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/items"),
        Some(cookie),
        Some(json!({ "product_id": product_id, "quantity": quantity })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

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

async fn complete_supplier_purchase(
    pool: &PgPool,
    cookie: &str,
    supplier_id: Uuid,
    (product_id, quantity, unit_cost): (Uuid, &str, &str),
    payments: Value,
    on_account: &str,
) -> (Uuid, Value) {
    let (status, draft) = send(
        pool,
        Method::POST,
        "/api/v1/purchases/draft",
        Some(cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let purchase_id = Uuid::parse_str(draft["id"].as_str().unwrap()).unwrap();

    let (status, _) = send(
        pool,
        Method::PUT,
        &format!("/api/v1/purchases/{purchase_id}/supplier"),
        Some(cookie),
        Some(json!({ "supplier_id": supplier_id })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = send(
        pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/items"),
        Some(cookie),
        Some(json!({
            "product_id": product_id,
            "quantity": quantity,
            "unit_cost": unit_cost
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, completed) = send(
        pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/complete"),
        Some(cookie),
        Some(json!({ "payments": payments, "on_account": on_account })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "complete purchase failed: {completed}"
    );
    (purchase_id, completed)
}

async fn assert_trial_balance_balanced(pool: &PgPool, owner_cookie: &str) {
    let (status, tb) = send(
        pool,
        Method::GET,
        "/api/v1/ledger/trial-balance",
        Some(owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tb["is_balanced"], true, "trial balance must stay balanced");
    assert_eq!(tb["total_debit"], tb["total_credit"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn reverse_customer_receipt_as_owner_and_manager_reopens_sale_and_balances_ledger(
    pool: PgPool,
) {
    let (_owner_id, owner_cookie) = login_as(&pool, "owner", Role::Owner).await;
    let (_manager_id, manager_cookie) = login_as(&pool, "manager", Role::Manager).await;
    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Cash").await;
    let product_id = setup_product(&pool, &owner_cookie, "Flour", "40.00", "100.00").await;
    let customer_id = setup_customer(&pool, &owner_cookie, "Alice").await;

    // Two sales on account ($100 each) so we can test reversing one receipt as owner
    // and another receipt as manager.
    let (sale1_id, _) = complete_customer_sale(
        &pool,
        &owner_cookie,
        customer_id,
        product_id,
        "1",
        json!([]),
        "100.00",
    )
    .await;
    let (sale2_id, _) = complete_customer_sale(
        &pool,
        &owner_cookie,
        customer_id,
        product_id,
        "1",
        json!([]),
        "100.00",
    )
    .await;

    let (status, r1) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "100.00",
            "allocations": [{ "sale_id": sale1_id, "amount": "100.00" }],
            "note": "Receipt 1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let payment1_id = Uuid::parse_str(r1["operational_payment_id"].as_str().unwrap()).unwrap();

    let (status, r2) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&manager_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "100.00",
            "allocations": [{ "sale_id": sale2_id, "amount": "100.00" }],
            "note": "Receipt 2"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let payment2_id = Uuid::parse_str(r2["operational_payment_id"].as_str().unwrap()).unwrap();

    // Reverse receipt 1 as owner.
    let (status, rev1) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{payment1_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "  Wrong customer credited  " })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "owner reversal failed: {rev1}");
    assert_eq!(rev1["id"], payment1_id.to_string());
    assert_eq!(rev1["kind"], "customer_receipt");
    assert_eq!(rev1["is_reversed"], true);
    assert!(rev1["reversal_entry_id"].as_str().is_some());
    assert!(rev1["reversed_at"].as_str().is_some());
    assert_eq!(rev1["reversal_reason"], "Wrong customer credited");
    assert_eq!(rev1["tenders"].as_array().unwrap().len(), 1);

    // Reverse receipt 2 as manager (S1 allows both owner and manager).
    let (status, rev2) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{payment2_id}/reverse"),
        Some(&manager_cookie),
        Some(json!({ "reason": "Duplicate transfer entry" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "manager reversal failed: {rev2}");
    assert_eq!(rev2["is_reversed"], true);
    assert_eq!(rev2["reversal_reason"], "Duplicate transfer entry");

    // Customer account balance and both sales' outstanding debt are restored to $200.00.
    let (status, account) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/customers/{customer_id}/account"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(account["balance"], "200.00");
    assert_eq!(account["outstanding_total"], "200.00");
    assert_eq!(account["available_credit"], "0.00");
    assert_eq!(account["outstanding_sales"].as_array().unwrap().len(), 2);

    let entries = account["entries"].as_array().unwrap();
    let reversal_entries: Vec<&Value> =
        entries.iter().filter(|e| e["kind"] == "reversal").collect();
    assert_eq!(reversal_entries.len(), 2);
    assert_eq!(
        reversal_entries[0]["reverses_entry_id"],
        rev1["journal_entry_id"]
    );

    // Wallet balance nets to $0.00 and shows two reversal_out movements linked to the payments.
    let (status, wallet) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(wallet["balance"], "0.00");

    let (status, movements) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let rev_moves: Vec<&Value> = movements
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["kind"] == "reversal_out")
        .collect();
    assert_eq!(rev_moves.len(), 2);
    assert_eq!(rev_moves[0]["payment_id"], payment2_id.to_string());
    assert_eq!(rev_moves[1]["payment_id"], payment1_id.to_string());

    assert_trial_balance_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn reverse_customer_receipt_allows_negative_wallet_balance_per_ledger_policy(pool: PgPool) {
    let (_owner_id, owner_cookie) = login_as(&pool, "owner", Role::Owner).await;
    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Till").await;
    let customer_id = setup_customer(&pool, &owner_cookie, "Bob").await;

    // Collect $100 advance credit into Till, then spend $80 as a manual outflow adjustment.
    let (status, receipt) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "100.00",
            "note": "Advance"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let payment_id = Uuid::parse_str(receipt["operational_payment_id"].as_str().unwrap()).unwrap();

    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&owner_cookie),
        Some(json!({ "kind": "adjustment_out", "amount": "80.00", "note": "Supplies" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Reversing the $100 receipt succeeds (OrganoX allows negative wallet balances).
    let (status, rev) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Bounced check" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "unexpected failure: {rev}");
    assert_eq!(rev["is_reversed"], true);

    let (status, wallet) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(wallet["balance"], "-80.00");

    assert_trial_balance_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn reverse_customer_credit_refund_restores_credit_and_allows_reuse(pool: PgPool) {
    let (_owner_id, owner_cookie) = login_as(&pool, "owner", Role::Owner).await;
    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Bank").await;
    let product_id = setup_product(&pool, &owner_cookie, "Sugar", "20.00", "60.00").await;
    let customer_id = setup_customer(&pool, &owner_cookie, "Carla").await;

    // Customer deposits $100 advance credit, then gets $60 refunded.
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "100.00",
            "note": "Deposit"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, refund) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/customers/{customer_id}/credit-refunds"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "60.00",
            "note": "Partial refund"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let refund_payment_id =
        Uuid::parse_str(refund["operational_payment_id"].as_str().unwrap()).unwrap();
    assert_eq!(refund["available_credit"], "40.00");

    // Reverse the credit refund.
    let (status, rev) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{refund_payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Transfer rejected by bank" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "reverse credit refund failed: {rev}"
    );
    assert_eq!(rev["kind"], "customer_credit_refund");
    assert_eq!(rev["is_reversed"], true);

    // Available credit is back to $100.00 and wallet is back to $100.00 with reversal_in.
    let (status, account) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/customers/{customer_id}/account"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(account["balance"], "-100.00");
    assert_eq!(account["available_credit"], "100.00");

    let (status, wallet) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(wallet["balance"], "100.00");

    let (status, movements) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(movements[0]["kind"], "reversal_in");
    assert_eq!(movements[0]["payment_id"], refund_payment_id.to_string());

    // Restored credit can now be consumed by a new sale on account ($60) and re-refunded ($40).
    let (_, completed) = complete_customer_sale(
        &pool,
        &owner_cookie,
        customer_id,
        product_id,
        "1",
        json!([]),
        "60.00",
    )
    .await;
    assert_eq!(completed["credit_applied"], "60.00");

    let (status, re_refund) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/customers/{customer_id}/credit-refunds"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "40.00",
            "note": "Re-issued remaining credit refund"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(re_refund["available_credit"], "0.00");
    assert_eq!(re_refund["balance"], "0.00");

    assert_trial_balance_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn reverse_supplier_payment_and_supplier_credit_refund_maintain_symmetry(pool: PgPool) {
    let (_owner_id, owner_cookie) = login_as(&pool, "owner", Role::Owner).await;
    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Wire").await;
    let product_id = setup_product(&pool, &owner_cookie, "Rice", "50.00", "90.00").await;
    let supplier_id = setup_supplier(&pool, &owner_cookie, "Acme Mills").await;

    // Seed wallet with $300 adjustment_in.
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&owner_cookie),
        Some(json!({ "kind": "adjustment_in", "amount": "300.00", "note": "Opening" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Purchase $100 on account from supplier.
    let (purchase_id, _) = complete_supplier_purchase(
        &pool,
        &owner_cookie,
        supplier_id,
        (product_id, "2", "50.00"),
        json!([]),
        "100.00",
    )
    .await;

    // Pay supplier $150 ($100 settles purchase, $50 becomes supplier credit).
    let (status, pay) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "150.00",
            "allocations": [{ "purchase_id": purchase_id, "amount": "100.00" }],
            "note": "Overpayment"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let pay_id = Uuid::parse_str(pay["operational_payment_id"].as_str().unwrap()).unwrap();

    // Supplier refunds the $50 excess credit.
    let (status, cref) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "50.00",
            "note": "Supplier credit return"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let cref_id = Uuid::parse_str(cref["operational_payment_id"].as_str().unwrap()).unwrap();

    // Reverse the supplier credit refund first.
    let (status, rev_cref) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{cref_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Mistakenly recorded refund" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "reverse supplier credit refund: {rev_cref}"
    );
    assert_eq!(rev_cref["kind"], "supplier_credit_refund");
    assert_eq!(rev_cref["is_reversed"], true);

    let (status, sup_acct) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/suppliers/{supplier_id}/account"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(sup_acct["balance"], "-50.00");
    assert_eq!(sup_acct["available_credit"], "50.00");

    // Now reverse the original $150 supplier payment.
    let (status, rev_pay) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{pay_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Wrong bank account" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "reverse supplier payment: {rev_pay}"
    );
    assert_eq!(rev_pay["kind"], "supplier_payment");
    assert_eq!(rev_pay["is_reversed"], true);

    // Payable is restored to $100.00, available_credit is $0.00, wallet is back to $300.00.
    let (status, sup_acct) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/suppliers/{supplier_id}/account"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(sup_acct["balance"], "100.00");
    assert_eq!(sup_acct["outstanding_total"], "100.00");
    assert_eq!(sup_acct["available_credit"], "0.00");

    let reversal_count = sup_acct["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "reversal")
        .count();
    assert_eq!(reversal_count, 2);

    let (status, wallet) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(wallet["balance"], "300.00");

    let (status, movements) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let moves = movements.as_array().unwrap();
    assert_eq!(moves[0]["kind"], "reversal_in");
    assert_eq!(moves[0]["payment_id"], pay_id.to_string());
    assert_eq!(moves[1]["kind"], "reversal_out");
    assert_eq!(moves[1]["payment_id"], cref_id.to_string());

    assert_trial_balance_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn document_coupled_payment_kinds_are_rejected_with_409_and_mutate_nothing(pool: PgPool) {
    let (_owner_id, owner_cookie) = login_as(&pool, "owner", Role::Owner).await;
    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Main").await;
    let product_id = setup_product(&pool, &owner_cookie, "Oil", "30.00", "80.00").await;
    let customer_id = setup_customer(&pool, &owner_cookie, "Diana").await;
    let supplier_id = setup_supplier(&pool, &owner_cookie, "Olive Co").await;

    // 1. sale_payment
    let (sale_id, completed_sale) = complete_customer_sale(
        &pool,
        &owner_cookie,
        customer_id,
        product_id,
        "2",
        json!([{ "payment_method_id": method_id, "amount": "160.00" }]),
        "0.00",
    )
    .await;
    let sale_payment_id = Uuid::parse_str(completed_sale["payment_id"].as_str().unwrap()).unwrap();

    // 2. credit_note_refund
    let (status, cn) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Damaged bottle",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product_id, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let cn_payment_id = Uuid::parse_str(cn["payment_id"].as_str().unwrap()).unwrap();

    // 3. purchase_payment
    let (purchase_id, completed_purchase) = complete_supplier_purchase(
        &pool,
        &owner_cookie,
        supplier_id,
        (product_id, "2", "30.00"),
        json!([{ "payment_method_id": method_id, "amount": "60.00" }]),
        "0.00",
    )
    .await;
    let purchase_payment_id =
        Uuid::parse_str(completed_purchase["payment_id"].as_str().unwrap()).unwrap();

    // 4. purchase_return_refund
    let (status, pr) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Wrong batch",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product_id, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let pr_payment_id = Uuid::parse_str(pr["payment_id"].as_str().unwrap()).unwrap();

    let (status, wallet_before) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    for (payment_id, expected_substring) in [
        (sale_payment_id, "credit note"),
        (purchase_payment_id, "purchase return"),
        (cn_payment_id, "reverse the credit note"),
        (pr_payment_id, "reverse the purchase return"),
    ] {
        let (status, err) = send(
            &pool,
            Method::POST,
            &format!("/api/v1/payments/{payment_id}/reverse"),
            Some(&owner_cookie),
            Some(json!({ "reason": "Attempt direct reversal" })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::CONFLICT,
            "payment {payment_id} should be rejected with 409, got {status}: {err}"
        );
        let detail = err["detail"].as_str().unwrap_or_default().to_lowercase();
        assert!(
            detail.contains(expected_substring),
            "expected detail containing '{expected_substring}', got: {detail}"
        );

        let (status, detail_resp) = send(
            &pool,
            Method::GET,
            &format!("/api/v1/payments/{payment_id}"),
            Some(&owner_cookie),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail_resp["is_reversed"], false);
    }

    let (status, wallet_after) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(wallet_before["balance"], wallet_after["balance"]);
    assert_trial_balance_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn reverse_payment_auth_404_validation_and_idempotency_contracts(pool: PgPool) {
    let (_owner_id, owner_cookie) = login_as(&pool, "owner", Role::Owner).await;
    let (_wallet_id, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Register").await;
    let customer_id = setup_customer(&pool, &owner_cookie, "Elena").await;

    let (status, receipt) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "75.00",
            "note": "Advance"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let payment_id = Uuid::parse_str(receipt["operational_payment_id"].as_str().unwrap()).unwrap();

    // Unauthenticated -> 401
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{payment_id}/reverse"),
        None,
        Some(json!({ "reason": "No auth" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Missing payment -> 404
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{}/reverse", Uuid::now_v7()),
        Some(&owner_cookie),
        Some(json!({ "reason": "Missing payment" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Validation errors -> 422
    for invalid_body in [
        json!({ "reason": "" }),
        json!({ "reason": "   \t\n " }),
        json!({ "reason": "a".repeat(501) }),
        json!({ "reason": "Valid reason", "idempotency_key": "" }),
        json!({ "reason": "Valid reason", "idempotency_key": "   " }),
        json!({ "reason": "Valid reason", "idempotency_key": "k".repeat(101) }),
    ] {
        let (status, err) = send(
            &pool,
            Method::POST,
            &format!("/api/v1/payments/{payment_id}/reverse"),
            Some(&owner_cookie),
            Some(invalid_body.clone()),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "expected 422 for {invalid_body}, got {status}: {err}"
        );
    }

    // First reversal with idempotency key -> 200
    let (status, first) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Entered twice",
            "idempotency_key": "rev-key-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let reversal_entry_id = first["reversal_entry_id"].as_str().unwrap().to_string();

    // Idempotent retry with same key and same reason (even with whitespace) -> 200, no duplicate
    let (status, replay) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "  Entered twice  ",
            "idempotency_key": "  rev-key-1  "
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay["reversal_entry_id"], reversal_entry_id);
    assert_eq!(replay["is_reversed"], true);

    let reversal_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries WHERE entry_type = 'reversal'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(reversal_rows, 1);

    // Same key with different reason -> 409
    let (status, conflict) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Changed reason",
            "idempotency_key": "rev-key-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "expected 409: {conflict}");

    // Double reversal without key -> 409
    let (status, dup) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Entered twice" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "expected 409: {dup}");

    // Double reversal with a different key -> 409
    let (status, dup_key) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Entered twice",
            "idempotency_key": "rev-key-2"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "expected 409: {dup_key}");
}

#[sqlx::test(migrations = "./migrations")]
async fn guard_blocks_reversing_receipt_or_supplier_payment_with_active_downstream_credit_refund(
    pool: PgPool,
) {
    let (_owner_id, owner_cookie) = login_as(&pool, "owner", Role::Owner).await;
    let (_wallet_id, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Safe").await;
    let customer_id = setup_customer(&pool, &owner_cookie, "Franco").await;
    let supplier_id = setup_supplier(&pool, &owner_cookie, "Grain Corp").await;

    // --- Customer side ---
    let (status, receipt) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "120.00",
            "note": "Advance credit"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let receipt_payment_id =
        Uuid::parse_str(receipt["operational_payment_id"].as_str().unwrap()).unwrap();

    let (status, refund) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/customers/{customer_id}/credit-refunds"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "50.00",
            "note": "Partial refund"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let refund_payment_id =
        Uuid::parse_str(refund["operational_payment_id"].as_str().unwrap()).unwrap();

    // Reversing the receipt while the credit refund is active -> 409 Conflict.
    let (status, err) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{receipt_payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Try before refund reversal" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        err["detail"]
            .as_str()
            .unwrap()
            .contains("active credit refund")
    );

    // Reverse the credit refund first -> 200, then reversing the original receipt succeeds -> 200.
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{refund_payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Reverse credit refund first" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, rev_receipt) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{receipt_payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Now reverse original receipt" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "expected 200: {rev_receipt}");
    assert_eq!(rev_receipt["is_reversed"], true);

    // --- Supplier side ---
    let (status, sup_pay) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "90.00",
            "note": "Advance payment"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let sup_pay_id = Uuid::parse_str(sup_pay["operational_payment_id"].as_str().unwrap()).unwrap();

    let (status, sup_refund) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "30.00",
            "note": "Partial credit return"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let sup_refund_id =
        Uuid::parse_str(sup_refund["operational_payment_id"].as_str().unwrap()).unwrap();

    let (status, err) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{sup_pay_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Blocked by supplier credit refund" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        err["detail"]
            .as_str()
            .unwrap()
            .contains("active credit refund")
    );

    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{sup_refund_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Reverse supplier credit refund first" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, rev_sup_pay) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{sup_pay_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Now reverse supplier payment" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "expected 200: {rev_sup_pay}");
    assert_eq!(rev_sup_pay["is_reversed"], true);

    assert_trial_balance_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn guard_blocks_reversing_payment_whose_tender_funded_active_return_refund(pool: PgPool) {
    let (owner_id, owner_cookie) = login_as(&pool, "owner", Role::Owner).await;
    let (_wallet_id, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Drawer").await;
    let product_id = setup_product(&pool, &owner_cookie, "Coffee", "40.00", "100.00").await;
    let customer_id = setup_customer(&pool, &owner_cookie, "Gina").await;
    let supplier_id = setup_supplier(&pool, &owner_cookie, "Roasters").await;

    // --- Customer receipt funding a credit note wallet refund ---
    let (sale_id, _) = complete_customer_sale(
        &pool,
        &owner_cookie,
        customer_id,
        product_id,
        "2",
        json!([]),
        "200.00",
    )
    .await;

    // Pay $100 via Receipt 1 and $100 via Receipt 2 (both same method/wallet).
    let (status, r1) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "100.00",
            "allocations": [{ "sale_id": sale_id, "amount": "100.00" }],
            "note": "First half"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let r1_payment_id = Uuid::parse_str(r1["operational_payment_id"].as_str().unwrap()).unwrap();

    let (status, r2) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "100.00",
            "allocations": [{ "sale_id": sale_id, "amount": "100.00" }],
            "note": "Second half"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let r2_payment_id = Uuid::parse_str(r2["operational_payment_id"].as_str().unwrap()).unwrap();

    // Credit note returns 1 unit ($100) via wallet_refund.
    let (status, cn) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Returned 1 unit",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product_id, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let cn_id = Uuid::parse_str(cn["id"].as_str().unwrap()).unwrap();

    // Reversing Receipt 2 is ALLOWED because Receipt 1 ($100) still covers the $100 refund.
    let (status, rev_r2) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{r2_payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Redundant receipt reversed" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "expected 200: {rev_r2}");

    // Now reversing Receipt 1 is BLOCKED with 409 because $0 paid remains vs $100 refunded.
    let (status, err) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{r1_payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Should fail while CN refund active" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        err["detail"]
            .as_str()
            .unwrap()
            .contains("active return refund")
    );

    // Once the credit note's journal entry is reversed, reversing Receipt 1 succeeds.
    let cn_entry_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM journal_entries WHERE credit_note_id = $1 AND entry_type = 'credit_note'",
    )
    .bind(cn_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: cn_entry_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("Reverse CN for guard unlock test"),
            created_by: owner_id,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let (status, rev_r1) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{r1_payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Now unlocked after CN reversal" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "expected 200 after CN reversal: {rev_r1}"
    );

    // --- Supplier payment funding a purchase return wallet refund ---
    let (purchase_id, _) = complete_supplier_purchase(
        &pool,
        &owner_cookie,
        supplier_id,
        (product_id, "2", "40.00"),
        json!([]),
        "80.00",
    )
    .await;

    let (status, sp) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "80.00",
            "allocations": [{ "purchase_id": purchase_id, "amount": "80.00" }],
            "note": "Settled purchase"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let sp_payment_id = Uuid::parse_str(sp["operational_payment_id"].as_str().unwrap()).unwrap();

    let (status, _pr) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Defective pack",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product_id, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, err) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{sp_payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Should fail while PR refund active" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        err["detail"]
            .as_str()
            .unwrap()
            .contains("active return refund")
    );

    assert_trial_balance_balanced(&pool, &owner_cookie).await;
}
