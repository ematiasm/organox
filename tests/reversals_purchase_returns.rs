//! Integration tests for `POST /api/v1/purchase-returns/{id}/reverse` (Slice 6 T5 / S1, S6).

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

async fn fund_wallet(pool: &PgPool, cookie: &str, wallet_id: Uuid, amount: &str) {
    let (status, body) = send(
        pool,
        Method::POST,
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(cookie),
        Some(json!({
            "kind": "adjustment_in",
            "amount": amount,
            "note": "Opening balance"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "fund wallet failed: {body}");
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
    assert_eq!(status, StatusCode::CREATED, "create product failed: {body}");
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

async fn complete_purchase(
    pool: &PgPool,
    cookie: &str,
    supplier_id: Uuid,
    items: &[(Uuid, &str, &str)],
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

    for (product_id, quantity, unit_cost) in items {
        let (status, item_body) = send(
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
        assert_eq!(status, StatusCode::OK, "add item failed: {item_body}");
    }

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
async fn purchase_return_reversal_restores_ap_wallet_stock_from_zero_and_rereturn_capacity(
    pool: PgPool,
) {
    let (_, owner_cookie) = login_as(&pool, "owner_pr_rev", Role::Owner).await;
    let (_, manager_cookie) = login_as(&pool, "manager_pr_rev", Role::Manager).await;

    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Cash").await;
    fund_wallet(&pool, &owner_cookie, wallet_id, "500.00").await;
    let product_id = setup_product(&pool, &owner_cookie, "Yerba", "100.00", "150.00").await;
    let supplier_id = setup_supplier(&pool, &owner_cookie, "Acme Supplier").await;

    // Purchase of 3 units @ $100.00 ($300.00): $200.00 upfront cash + $100.00 on account.
    // Stock: 3. Wallet: 300.00. Supplier AP balance: 100.00.
    let (purchase_id, _) = complete_purchase(
        &pool,
        &owner_cookie,
        supplier_id,
        &[(product_id, "3", "100.00")],
        json!([{ "payment_method_id": method_id, "amount": "200.00" }]),
        "100.00",
    )
    .await;
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "3");
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "300.00"
    );

    // Purchase return of 2 units ($200.00): cancels $100.00 AP debt + refunds $100.00 to wallet.
    // Stock becomes 1, wallet becomes 400.00, supplier AP balance becomes 0.00.
    let (status, pr1) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Damaged pallets",
            "items": [{ "product_id": product_id, "quantity": "2" }],
            "surplus_mode": "wallet_refund"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create pr1 failed: {pr1}");
    let pr1_id = Uuid::parse_str(pr1["id"].as_str().unwrap()).unwrap();
    let pr1_payment_id = pr1["payment_id"].as_str().unwrap().to_string();
    assert_eq!(pr1["debt_cancelled"], "100.00");
    assert_eq!(pr1["refunds"][0]["amount"], "100.00");
    assert_eq!(pr1["is_reversed"], false);
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "1");
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "400.00"
    );

    // Drain remaining 1 unit to 0 stock — reversing a purchase return restores stock
    // (+1) and must succeed even when stock is currently 0.
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/products/{product_id}/movements"),
        Some(&owner_cookie),
        Some(json!({ "reason": "loss", "quantity": "1", "note": "Shelf empty" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "0");

    // Manager reverses the purchase return (proving manager role is authorized).
    let (status, reversed) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchase-returns/{pr1_id}/reverse"),
        Some(&manager_cookie),
        Some(json!({ "reason": "  Issued on wrong purchase  " })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse pr1 failed: {reversed}");
    assert_eq!(reversed["id"], pr1_id.to_string());
    assert_eq!(reversed["is_reversed"], true);
    assert!(!reversed["reversal_entry_id"].is_null());
    assert!(!reversed["reversed_at"].is_null());
    assert_eq!(reversed["reversal_reason"], "Issued on wrong purchase");
    assert_eq!(reversed["total"], "200.00");

    // Supplier AP balance & reopened purchase payable restored to 100.00.
    let (status, acct) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/suppliers/{supplier_id}/account"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(acct["balance"], "100.00");
    assert_eq!(acct["outstanding_total"], "100.00");
    let open_purchases = acct["outstanding_purchases"].as_array().unwrap();
    assert_eq!(open_purchases.len(), 1);
    assert_eq!(open_purchases[0]["purchase_id"], purchase_id.to_string());
    assert_eq!(open_purchases[0]["outstanding"], "100.00");

    // Wallet balance reversed back to 300.00 and movement emits `reversal_out` linked to pr1 payment.
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "300.00"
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
    assert_eq!(mvs[0]["kind"], "reversal_out");
    assert_eq!(mvs[0]["amount"], "100.00");
    assert_eq!(mvs[0]["signed_amount"], "-100.00");
    assert_eq!(mvs[0]["payment_id"], pr1_payment_id);

    // Stock restored from 0 to 2 via `purchase_return_reversal` movement referencing pr1_id.
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "2");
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
        .find(|m| m["reason"] == "purchase_return_reversal")
        .expect("expected purchase_return_reversal stock movement");
    assert_eq!(rev_stock_mv["quantity"], "2");
    assert_eq!(rev_stock_mv["signed_quantity"], "2");
    assert_eq!(rev_stock_mv["unit_cost"], "100.00");
    assert_eq!(rev_stock_mv["note"], "Issued on wrong purchase");
    let linked_rev_mv_count: i64 = sqlx::query_scalar!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM stock_movements
        WHERE purchase_return_id = $1
          AND reason = 'purchase_return_reversal'
        "#,
        pr1_id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(linked_rev_mv_count, 1);

    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;

    // Purchase returns summary reflects freed quantities, totals, payable, and wallet refund capacity.
    let (status, summary) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["returned_total"], "0.00");
    assert_eq!(summary["returnable_total"], "300.00");
    assert_eq!(summary["purchase_outstanding"], "100.00");
    assert_eq!(summary["wallet_refundable_capacity"], "200.00");
    assert_eq!(summary["items"][0]["returned_quantity"], "0");
    assert_eq!(summary["items"][0]["returnable_quantity"], "3");

    // Replenish the 1 lost unit so all 3 units can be returned on a fresh purchase return.
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/products/{product_id}/movements"),
        Some(&owner_cookie),
        Some(json!({ "reason": "adjustment", "quantity": "1", "note": "Count fix" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "3");

    // Re-issuing a full purchase return for all 3 units ($300 = $100 debt + $200 wallet refund)
    // succeeds — verifying write-side returned_so_far, returnable_lines, and remaining_tenders!
    let (status, pr2) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Correct full return",
            "items": [{ "product_id": product_id, "quantity": "3" }],
            "surplus_mode": "wallet_refund"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "re-create pr2 failed: {pr2}");
    let pr2_id = Uuid::parse_str(pr2["id"].as_str().unwrap()).unwrap();
    assert_eq!(pr2["total"], "300.00");
    assert_eq!(pr2["debt_cancelled"], "100.00");
    assert_eq!(pr2["refunds"][0]["amount"], "200.00");
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "500.00"
    );
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "0");

    // Owner can also reverse pr2 cleanly (even with stock at 0).
    let (status, rev2) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchase-returns/{pr2_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Owner audit reversal" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "owner reverse pr2 failed: {rev2}");
    assert_eq!(rev2["is_reversed"], true);
    assert_eq!(rev2["reversal_reason"], "Owner audit reversal");
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "300.00"
    );
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "3");
    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test]
async fn multi_tender_purchase_return_reversal_restores_all_tenders_and_allows_reissue(
    pool: PgPool,
) {
    let (_, owner_cookie) = login_as(&pool, "owner_pr_multi", Role::Owner).await;
    let (cash_wallet, cash_method) = setup_wallet_and_method(&pool, &owner_cookie, "Cash").await;
    let (bank_wallet, bank_method) = setup_wallet_and_method(&pool, &owner_cookie, "Bank").await;
    fund_wallet(&pool, &owner_cookie, cash_wallet, "200.00").await;
    fund_wallet(&pool, &owner_cookie, bank_wallet, "300.00").await;
    let product_id = setup_product(&pool, &owner_cookie, "Coffee", "100.00", "160.00").await;
    let supplier_id = setup_supplier(&pool, &owner_cookie, "Roaster Supplier").await;

    // Paid purchase: 2 units ($200.00), split $80 Cash + $120 Bank.
    let (purchase_id, _) = complete_purchase(
        &pool,
        &owner_cookie,
        supplier_id,
        &[(product_id, "2", "100.00")],
        json!([
            { "payment_method_id": cash_method, "amount": "80.00" },
            { "payment_method_id": bank_method, "amount": "120.00" }
        ]),
        "0.00",
    )
    .await;
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, cash_wallet).await,
        "120.00"
    );
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, bank_wallet).await,
        "180.00"
    );
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "2");

    // Full return ($200.00 -> $80 Cash + $120 Bank).
    let (status, pr1) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Wrong roast",
            "items": [{ "product_id": product_id, "quantity": "2" }],
            "surplus_mode": "wallet_refund"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "pr1 failed: {pr1}");
    let pr1_id = Uuid::parse_str(pr1["id"].as_str().unwrap()).unwrap();
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, cash_wallet).await,
        "200.00"
    );
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, bank_wallet).await,
        "300.00"
    );
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "0");

    // Reverse the purchase return.
    let (status, rev) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchase-returns/{pr1_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Supplier rejected return" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse failed: {rev}");
    assert_eq!(rev["is_reversed"], true);

    assert_eq!(
        wallet_balance(&pool, &owner_cookie, cash_wallet).await,
        "120.00"
    );
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, bank_wallet).await,
        "180.00"
    );
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "2");
    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;

    // Re-issuing a full return across both freed tenders succeeds.
    let (status, pr2) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Re-issued full return",
            "items": [{ "product_id": product_id, "quantity": "2" }],
            "surplus_mode": "wallet_refund"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "re-issue pr2 failed: {pr2}");
    assert_eq!(pr2["total"], "200.00");
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, cash_wallet).await,
        "200.00"
    );
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, bank_wallet).await,
        "300.00"
    );
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "0");
    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test]
async fn downstream_credit_refund_guard_blocks_until_supplier_credit_refund_is_reversed(
    pool: PgPool,
) {
    let (_, owner_cookie) = login_as(&pool, "owner_pr_downstream", Role::Owner).await;
    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Cash").await;
    fund_wallet(&pool, &owner_cookie, wallet_id, "500.00").await;
    let product_id = setup_product(&pool, &owner_cookie, "Sugar", "100.00", "140.00").await;
    let supplier_id = setup_supplier(&pool, &owner_cookie, "Credit Refund Supplier").await;

    // Paid purchase of 1 unit ($100.00 upfront).
    let (purchase_id, _) = complete_purchase(
        &pool,
        &owner_cookie,
        supplier_id,
        &[(product_id, "1", "100.00")],
        json!([{ "payment_method_id": method_id, "amount": "100.00" }]),
        "0.00",
    )
    .await;

    // Purchase return with surplus_mode = supplier_credit leaves $100.00 available_credit.
    let (status, pr) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Supplier credit",
            "items": [{ "product_id": product_id, "quantity": "1" }],
            "surplus_mode": "supplier_credit"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let pr_id = Uuid::parse_str(pr["id"].as_str().unwrap()).unwrap();
    assert_eq!(pr["credit_granted"], "100.00");

    // Refund $60.00 of that supplier credit via POST /suppliers/{id}/credit-refunds.
    let (status, cref) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "60.00",
            "note": "Supplier refunded credit in cash"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "credit refund failed: {cref}");
    let cref_payment_id =
        Uuid::parse_str(cref["operational_payment_id"].as_str().unwrap()).unwrap();

    // Reversing the purchase return must fail with 409 while the supplier credit refund is active.
    let (status, problem) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchase-returns/{pr_id}/reverse"),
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

    // Reverse the downstream supplier credit refund first via POST /payments/{id}/reverse.
    let (status, rev_pay) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{cref_payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Undo supplier credit refund first" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "reverse supplier credit refund failed: {rev_pay}"
    );

    // Now reversing the purchase return succeeds (200 OK).
    let (status, rev_pr) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchase-returns/{pr_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Credit refund reversed first" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse pr failed: {rev_pr}");
    assert_eq!(rev_pr["is_reversed"], true);

    // Supplier account returns to 0.00 balance / 0.00 available credit, stock is restored to 1.
    let (status, acct) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/suppliers/{supplier_id}/account"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(acct["balance"], "0.00");
    assert_eq!(acct["available_credit"], "0.00");
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "1");
    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;

    // A fresh purchase return can now be issued for the freed quantity/credit.
    let (status, pr2) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Re-issued credit return",
            "items": [{ "product_id": product_id, "quantity": "1" }],
            "surplus_mode": "supplier_credit"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "re-create pr2 failed: {pr2}");
    assert_eq!(pr2["credit_granted"], "100.00");
    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test]
async fn auth_not_found_validation_zero_total_idempotency_and_double_reversal_rules(pool: PgPool) {
    let (_, owner_cookie) = login_as(&pool, "owner_pr_rules", Role::Owner).await;
    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Cash").await;
    fund_wallet(&pool, &owner_cookie, wallet_id, "500.00").await;
    let paid_product = setup_product(&pool, &owner_cookie, "Tea", "40.00", "60.00").await;
    let free_product = setup_product(&pool, &owner_cookie, "Promo Sample", "0.00", "0.00").await;
    let supplier_id = setup_supplier(&pool, &owner_cookie, "Rules Supplier").await;

    // 1. Unauthenticated -> 401.
    let random_id = Uuid::now_v7();
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchase-returns/{random_id}/reverse"),
        None,
        Some(json!({ "reason": "No session" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 2. Missing purchase return ID -> 404.
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchase-returns/{random_id}/reverse"),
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
            &format!("/api/v1/purchase-returns/{random_id}/reverse"),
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

    // 4. Zero-total purchase return -> 409 Conflict ("zero-total purchase returns have no ledger entry to reverse").
    let (zero_purchase_id, _) = complete_purchase(
        &pool,
        &owner_cookie,
        supplier_id,
        &[(free_product, "1", "0.00")],
        json!([]),
        "0.00",
    )
    .await;
    let (status, zero_pr) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchases/{zero_purchase_id}/returns"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Sample return",
            "items": [{ "product_id": free_product, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let zero_pr_id = Uuid::parse_str(zero_pr["id"].as_str().unwrap()).unwrap();
    assert_eq!(zero_pr["total"], "0.00");

    let (status, problem) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchase-returns/{zero_pr_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Try reversing zero-total return" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "expected 409: {problem}");
    assert!(
        problem["detail"].as_str().unwrap().contains("zero-total"),
        "unexpected detail: {problem}"
    );

    // 5. Paid purchase + purchase return -> idempotent retry (200),
    //    idempotency payload mismatch (409), and double reversal without matching key (409).
    let (purchase_id, _) = complete_purchase(
        &pool,
        &owner_cookie,
        supplier_id,
        &[(paid_product, "2", "40.00")],
        json!([{ "payment_method_id": method_id, "amount": "80.00" }]),
        "0.00",
    )
    .await;
    let (status, pr) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Mistaken return",
            "items": [{ "product_id": paid_product, "quantity": "2" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let pr_id = Uuid::parse_str(pr["id"].as_str().unwrap()).unwrap();
    assert_eq!(product_stock(&pool, &owner_cookie, paid_product).await, "0");

    // First reversal with idempotency_key.
    let (status, first_rev) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchase-returns/{pr_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "  Wrong document  ",
            "idempotency_key": "  pr-rev-key-1  "
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "first reverse failed: {first_rev}");
    assert_eq!(first_rev["is_reversed"], true);
    assert_eq!(first_rev["reversal_reason"], "Wrong document");
    let reversal_entry_id = first_rev["reversal_entry_id"].as_str().unwrap().to_string();
    assert_eq!(product_stock(&pool, &owner_cookie, paid_product).await, "2");

    // Identical retry with same key & reason returns 200 OK and writes no duplicate stock movement.
    let (status, replay) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchase-returns/{pr_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Wrong document",
            "idempotency_key": "pr-rev-key-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "idempotent replay failed: {replay}");
    assert_eq!(replay["is_reversed"], true);
    assert_eq!(replay["reversal_entry_id"], reversal_entry_id);
    assert_eq!(product_stock(&pool, &owner_cookie, paid_product).await, "2");

    let rev_mv_count: i64 = sqlx::query_scalar!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM stock_movements
        WHERE purchase_return_id = $1
          AND reason = 'purchase_return_reversal'
        "#,
        pr_id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(rev_mv_count, 1);

    // Same idempotency key with a different reason -> 409 Conflict.
    let (status, mismatch) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchase-returns/{pr_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Different reason",
            "idempotency_key": "pr-rev-key-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "expected 409: {mismatch}");

    // Double reversal without key -> 409 Conflict.
    let (status, dup_no_key) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchase-returns/{pr_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": "Wrong document" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "expected 409: {dup_no_key}");

    // Double reversal with a different key -> 409 Conflict.
    let (status, dup_new_key) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchase-returns/{pr_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({
            "reason": "Wrong document",
            "idempotency_key": "pr-rev-key-2"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "expected 409: {dup_new_key}");
    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test]
async fn concurrent_purchase_return_reversal_and_purchase_return_create_do_not_deadlock(
    pool: PgPool,
) {
    let (_, owner_cookie) = login_as(&pool, "owner_pr_concurrent", Role::Owner).await;
    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &owner_cookie, "Cash").await;
    fund_wallet(&pool, &owner_cookie, wallet_id, "500.00").await;
    let product_id = setup_product(&pool, &owner_cookie, "Rice", "25.00", "40.00").await;
    let supplier_id = setup_supplier(&pool, &owner_cookie, "Concurrent Supplier").await;

    // Two completed purchases for the SAME supplier and SAME product:
    // 4 units @ $25.00 = $100.00 paid upfront each. Stock: 8. Wallet: 300.00.
    let (purchase_1, _) = complete_purchase(
        &pool,
        &owner_cookie,
        supplier_id,
        &[(product_id, "4", "25.00")],
        json!([{ "payment_method_id": method_id, "amount": "100.00" }]),
        "0.00",
    )
    .await;
    let (purchase_2, _) = complete_purchase(
        &pool,
        &owner_cookie,
        supplier_id,
        &[(product_id, "4", "25.00")],
        json!([{ "payment_method_id": method_id, "amount": "100.00" }]),
        "0.00",
    )
    .await;
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "8");
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "300.00"
    );

    // Race reversing a purchase return on `purchase_1` against creating a purchase
    // return on `purchase_2` for the SAME supplier and SAME product.
    // Both follow `purchases -> products (product_id ASC) -> supplier advisory lock`,
    // so both transactions serialize cleanly without a 40P01 AB-BA deadlock.
    for round in 0..4 {
        let (status, pr1) = send(
            &pool,
            Method::POST,
            &format!("/api/v1/purchases/{purchase_1}/returns"),
            Some(&owner_cookie),
            Some(json!({
                "reason": format!("Round {round} purchase_1 return"),
                "items": [{ "product_id": product_id, "quantity": "1" }],
                "surplus_mode": "wallet_refund"
            })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "round {round} seed pr1 failed: {pr1}"
        );
        let pr1_id = Uuid::parse_str(pr1["id"].as_str().unwrap()).unwrap();

        let reverse_uri = format!("/api/v1/purchase-returns/{pr1_id}/reverse");
        let create_uri = format!("/api/v1/purchases/{purchase_2}/returns");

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

    // Net effect: all 4 returns on purchase_1 were reversed (net 0), while
    // 4 units ($100.00) were returned on purchase_2 -> stock = 8 - 4 = 4,
    // wallet = 300.00 + 100.00 = 400.00.
    assert_eq!(product_stock(&pool, &owner_cookie, product_id).await, "4");
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "400.00"
    );
    assert_trial_balance_is_balanced(&pool, &owner_cookie).await;
}
