//! End-to-end regression suite for the unified double-entry sub-ledger (S5).
//!
//! Pins the architectural invariants introduced by ADR 0015:
//! 1. Issue #272 end-to-end on BOTH supplier and customer sides (drawer-paid
//!    returns with `wallet_refund`, both full and sequential partial returns).
//! 2. Zero `available_credit` drift across list (`/customers`, `/suppliers`),
//!    detail (`/{id}`), and statement (`/{id}/account`) endpoints.
//! 3. Deterministic intra-transaction statement ordering (`seq, line_no`) in
//!    both `oldest_first` and `newest_first` with exact `running_balance`.
//! 4. Global zero-sum trial balance (`GET /api/v1/ledger/trial-balance`) after
//!    exercising every financial flow across all domains.

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{app, test_password};
use organox::auth::model::Role;
use organox::auth::password;
use organox::auth::repository::{self as auth_repo, NewUser};
use organox::auth::validation;
use organox::catalog::model::{MovementReason, ProductKind};
use organox::catalog::service::{self as catalog, CreateProductInput, RecordMovementInput};
use organox::payments::service::{self as payments, CreateMethodInput, CreateWalletInput};
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

async fn seed_owner(pool: &PgPool) -> (Uuid, String) {
    let raw = test_password();
    let username = validation::ValidatedUsername::parse("owner").expect("username");
    let display_name = validation::ValidatedDisplayName::parse("owner").expect("display_name");
    let hash = password::hash(&raw).expect("hash");
    let id = auth_repo::create_user(
        pool,
        NewUser {
            username: &username,
            display_name: &display_name,
            email: None,
            password_hash: &hash,
            role: Role::Owner,
        },
    )
    .await
    .expect("owner");
    (id, raw)
}

async fn login(router: &axum::Router, username: &str, pw: &str) -> String {
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "username": username, "password": pw }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    res.headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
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

async fn seed_method(pool: &PgPool, wallet_name: &str, method_name: &str) -> (Uuid, Uuid) {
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
    .expect("method");
    (wallet_id, method_id)
}

async fn seed_product(
    pool: &PgPool,
    actor: Uuid,
    name: &str,
    price: rust_decimal::Decimal,
) -> Uuid {
    let id = catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: None,
            barcode: None,
            name: name.to_string(),
            description: None,
            cost: Some(dec!(50.00)),
            price: Some(price),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect("product");
    catalog::record_movement(
        pool,
        RecordMovementInput {
            product_id: id,
            reason: MovementReason::Purchase,
            quantity: dec!(50),
            unit_cost: None,
            note: None,
            actor_id: actor,
        },
    )
    .await
    .expect("stock");
    id
}

async fn create_customer(router: &axum::Router, cookie: &str, name: &str) -> Uuid {
    let (st, body) = send(
        router,
        "POST",
        "/api/v1/customers",
        Some(cookie),
        Some(json!({ "name": name })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create customer: {body}");
    body["id"].as_str().unwrap().parse().unwrap()
}

async fn create_supplier(router: &axum::Router, cookie: &str, name: &str) -> Uuid {
    let (st, body) = send(
        router,
        "POST",
        "/api/v1/suppliers",
        Some(cookie),
        Some(json!({ "name": name })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create supplier: {body}");
    body["id"].as_str().unwrap().parse().unwrap()
}

async fn complete_sale(
    router: &axum::Router,
    cookie: &str,
    customer: Option<Uuid>,
    product: Uuid,
    qty: &str,
    payments_json: Value,
    on_account: &str,
) -> Uuid {
    let (st, draft) = send(router, "POST", "/api/v1/sales/draft", Some(cookie), None).await;
    assert!(
        st == StatusCode::CREATED || st == StatusCode::OK,
        "open sale draft: {st} {draft}"
    );
    let sale_id: Uuid = draft["id"].as_str().unwrap().parse().unwrap();

    if let Some(cid) = customer {
        let (st, body) = send(
            router,
            "PUT",
            &format!("/api/v1/sales/{sale_id}/customer"),
            Some(cookie),
            Some(json!({ "customer_id": cid })),
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT, "set sale customer: {body}");
    }

    let (st, body) = send(
        router,
        "POST",
        &format!("/api/v1/sales/{sale_id}/items"),
        Some(cookie),
        Some(json!({ "product_id": product, "quantity": qty })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "add sale item: {body}");

    let (st, body) = send(
        router,
        "POST",
        &format!("/api/v1/sales/{sale_id}/complete"),
        Some(cookie),
        Some(json!({ "payments": payments_json, "on_account": on_account })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "complete sale: {body}");
    sale_id
}

#[allow(clippy::too_many_arguments)]
async fn complete_purchase(
    router: &axum::Router,
    cookie: &str,
    supplier: Uuid,
    product: Uuid,
    qty: &str,
    unit_cost: &str,
    payments_json: Value,
    on_account: &str,
) -> Uuid {
    let (st, draft) = send(
        router,
        "POST",
        "/api/v1/purchases/draft",
        Some(cookie),
        None,
    )
    .await;
    assert!(
        st == StatusCode::CREATED || st == StatusCode::OK,
        "open purchase draft: {st} {draft}"
    );
    let purchase_id: Uuid = draft["id"].as_str().unwrap().parse().unwrap();

    let (st, body) = send(
        router,
        "PUT",
        &format!("/api/v1/purchases/{purchase_id}/supplier"),
        Some(cookie),
        Some(json!({ "supplier_id": supplier })),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "set purchase supplier: {body}");

    let (st, body) = send(
        router,
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/items"),
        Some(cookie),
        Some(json!({ "product_id": product, "quantity": qty, "unit_cost": unit_cost })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "add purchase item: {body}");

    let (st, body) = send(
        router,
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/complete"),
        Some(cookie),
        Some(json!({ "payments": payments_json, "on_account": on_account })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "complete purchase: {body}");
    purchase_id
}

// =========================================================================
// 1. Issue #272 end-to-end on BOTH supplier and customer sides
// =========================================================================

#[sqlx::test]
async fn issue_272_drawer_paid_returns_restore_wallets_and_zero_party_accounts(pool: PgPool) {
    let (actor, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool, "Cash", "Cash").await;
    let product = seed_product(&pool, actor, "Organic Flour", dec!(100.00)).await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;

    // --- Supplier side: unpaid purchase -> drawer payment -> 2 partial returns with wallet_refund ---
    let supplier = create_supplier(&router, &cookie, "Mill #272").await;
    let purchase_id = complete_purchase(
        &router,
        &cookie,
        supplier,
        product,
        "4",
        "50.00",
        json!([]),
        "200.00",
    )
    .await;

    let (st, _) = send(
        &router,
        "POST",
        &format!("/api/v1/suppliers/{supplier}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "200.00",
            "allocations": [{ "purchase_id": purchase_id, "amount": "200.00" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(
        payments::get_wallet(&pool, wallet_id)
            .await
            .unwrap()
            .balance,
        dec!(-200.00)
    );

    // Sequential partial returns: 1 unit ($50) then remaining 3 units ($150).
    for qty in ["1", "3"] {
        let (st, body) = send(
            &router,
            "POST",
            &format!("/api/v1/purchases/{purchase_id}/returns"),
            Some(&cookie),
            Some(json!({
                "reason": "Damaged batch",
                "surplus_mode": "wallet_refund",
                "items": [{ "product_id": product, "quantity": qty }],
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "purchase return qty={qty}: {body}");
        assert_eq!(body["debt_cancelled"], "0.00");
        assert_eq!(body["credit_granted"], "0.00");
    }

    assert_eq!(
        payments::get_wallet(&pool, wallet_id)
            .await
            .unwrap()
            .balance,
        dec!(0.00)
    );
    let (st, sup_acc) = send(
        &router,
        "GET",
        &format!("/api/v1/suppliers/{supplier}/account?order=oldest_first"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sup_acc["balance"], "0.00");
    assert_eq!(sup_acc["available_credit"], "0.00");
    assert_eq!(sup_acc["outstanding_total"], "0.00");

    let sup_kinds: Vec<&str> = sup_acc["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        sup_kinds,
        vec![
            "purchase_charge",
            "payment",
            "purchase_return",
            "return_refund",
            "purchase_return",
            "return_refund",
        ]
    );

    // --- Customer side: unpaid sale -> drawer receipt -> full return with wallet_refund ---
    let customer = create_customer(&router, &cookie, "Client #272").await;
    let sale_id = complete_sale(
        &router,
        &cookie,
        Some(customer),
        product,
        "2",
        json!([]),
        "200.00",
    )
    .await;

    let (st, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "200.00",
            "allocations": [{ "sale_id": sale_id, "amount": "200.00" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(
        payments::get_wallet(&pool, wallet_id)
            .await
            .unwrap()
            .balance,
        dec!(200.00)
    );

    let (st, cn) = send(
        &router,
        "POST",
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&cookie),
        Some(json!({
            "reason": "Full return",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "2" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "credit note: {cn}");
    assert_eq!(cn["debt_cancelled"], "0.00");
    assert_eq!(cn["credit_granted"], "0.00");

    assert_eq!(
        payments::get_wallet(&pool, wallet_id)
            .await
            .unwrap()
            .balance,
        dec!(0.00)
    );
    let (st, cust_acc) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{customer}/account?order=oldest_first"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cust_acc["balance"], "0.00");
    assert_eq!(cust_acc["available_credit"], "0.00");
    assert_eq!(cust_acc["outstanding_total"], "0.00");

    let cust_kinds: Vec<&str> = cust_acc["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        cust_kinds,
        vec!["sale_charge", "receipt", "credit_note", "return_refund"]
    );
}

// =========================================================================
// 2. Zero available_credit drift across list, detail, and /account
// =========================================================================

#[sqlx::test]
async fn zero_available_credit_drift_across_list_detail_and_account_endpoints(pool: PgPool) {
    let (actor, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Cash", "Cash").await;
    let product = seed_product(&pool, actor, "Seeds", dec!(100.00)).await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;

    let customer = create_customer(&router, &cookie, "Driftless Client").await;
    let sale_id = complete_sale(
        &router,
        &cookie,
        Some(customer),
        product,
        "3",
        json!([{ "payment_method_id": method_id, "amount": "300.00" }]),
        "0.00",
    )
    .await;

    // 1) wallet_refund for 1 unit ($100) -> balance 0.00, available_credit 0.00
    let (st, _) = send(
        &router,
        "POST",
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&cookie),
        Some(json!({
            "reason": "refund 1",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // 2) customer_credit for 1 unit ($100) -> balance -100.00, available_credit 100.00
    let (st, _) = send(
        &router,
        "POST",
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&cookie),
        Some(json!({
            "reason": "credit 1",
            "surplus_mode": "customer_credit",
            "items": [{ "product_id": product, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // 3) explicit credit_refund of $40 -> balance -60.00, available_credit 60.00
    let (st, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "40.00",
            "note": "partial cash out",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (_, list) = send(&router, "GET", "/api/v1/customers", Some(&cookie), None).await;
    let (_, detail) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{customer}"),
        Some(&cookie),
        None,
    )
    .await;
    let (_, account) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{customer}/account"),
        Some(&cookie),
        None,
    )
    .await;

    let listed = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == customer.to_string())
        .expect("customer in list");
    for (src, obj) in [("list", listed), ("detail", &detail), ("account", &account)] {
        assert_eq!(obj["balance"], "-60.00", "{src} balance");
        assert_eq!(obj["available_credit"], "60.00", "{src} available_credit");
    }

    // Mirror check on suppliers: cash purchase -> wallet_refund -> supplier_credit -> credit_refund.
    let supplier = create_supplier(&router, &cookie, "Driftless Mill").await;
    let purchase_id = complete_purchase(
        &router,
        &cookie,
        supplier,
        product,
        "3",
        "100.00",
        json!([{ "payment_method_id": method_id, "amount": "300.00" }]),
        "0.00",
    )
    .await;

    let (st, _) = send(
        &router,
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&cookie),
        Some(json!({
            "reason": "refund 1",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = send(
        &router,
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&cookie),
        Some(json!({
            "reason": "credit 1",
            "surplus_mode": "supplier_credit",
            "items": [{ "product_id": product, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = send(
        &router,
        "POST",
        &format!("/api/v1/suppliers/{supplier}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "40.00",
            "note": "partial cash back",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (_, s_list) = send(&router, "GET", "/api/v1/suppliers", Some(&cookie), None).await;
    let (_, s_detail) = send(
        &router,
        "GET",
        &format!("/api/v1/suppliers/{supplier}"),
        Some(&cookie),
        None,
    )
    .await;
    let (_, s_account) = send(
        &router,
        "GET",
        &format!("/api/v1/suppliers/{supplier}/account"),
        Some(&cookie),
        None,
    )
    .await;

    let s_listed = s_list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == supplier.to_string())
        .expect("supplier in list");
    for (src, obj) in [
        ("list", s_listed),
        ("detail", &s_detail),
        ("account", &s_account),
    ] {
        assert_eq!(obj["balance"], "-60.00", "supplier {src} balance");
        assert_eq!(
            obj["available_credit"], "60.00",
            "supplier {src} available_credit"
        );
    }
}

// =========================================================================
// 3. Deterministic intra-transaction statement ordering (seq, line_no)
// =========================================================================

#[sqlx::test]
async fn statement_ordering_is_deterministic_in_both_directions(pool: PgPool) {
    let (actor, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Cash", "Cash").await;
    let product = seed_product(&pool, actor, "Oats", dec!(100.00)).await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;

    let customer = create_customer(&router, &cookie, "Ordered Client").await;

    // One single transaction writes two AR lines on the same timestamp:
    // line_no 1 = sale_charge (+200.00), line_no 2 = receipt (-200.00).
    let sale_id = complete_sale(
        &router,
        &cookie,
        Some(customer),
        product,
        "2",
        json!([{ "payment_method_id": method_id, "amount": "200.00" }]),
        "0.00",
    )
    .await;

    // One credit-note transaction writes two AR lines on the same timestamp:
    // credit_note (-100.00), return_refund (+100.00).
    let (st, _) = send(
        &router,
        "POST",
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&cookie),
        Some(json!({
            "reason": "return 1",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (_, oldest) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{customer}/account?order=oldest_first"),
        Some(&cookie),
        None,
    )
    .await;
    let (_, newest) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{customer}/account?order=newest_first"),
        Some(&cookie),
        None,
    )
    .await;

    let old_rows: Vec<(&str, &str, &str)> = oldest["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["kind"].as_str().unwrap(),
                e["amount"].as_str().unwrap(),
                e["running_balance"].as_str().unwrap(),
            )
        })
        .collect();
    let expected = vec![
        ("sale_charge", "200.00", "200.00"),
        ("receipt", "-200.00", "0.00"),
        ("credit_note", "-100.00", "-100.00"),
        ("return_refund", "100.00", "0.00"),
    ];
    assert_eq!(old_rows, expected);

    let mut new_rows: Vec<(&str, &str, &str)> = newest["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["kind"].as_str().unwrap(),
                e["amount"].as_str().unwrap(),
                e["running_balance"].as_str().unwrap(),
            )
        })
        .collect();
    new_rows.reverse();
    assert_eq!(new_rows, expected);
}

// =========================================================================
// 4. Global trial balance across every financial flow
// =========================================================================

#[sqlx::test]
async fn trial_balance_stays_zero_sum_across_all_financial_flows(pool: PgPool) {
    let (actor, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool, "Cash", "Cash").await;
    let product = seed_product(&pool, actor, "Barley", dec!(100.00)).await;
    let router = app(pool.clone());

    // Unauthenticated trial balance must return 401.
    let (st, _) = send(&router, "GET", "/api/v1/ledger/trial-balance", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let cookie = login(&router, "owner", &pw).await;
    let customer = create_customer(&router, &cookie, "Full Flow Customer").await;
    let supplier = create_supplier(&router, &cookie, "Full Flow Supplier").await;

    // 1. Walk-in cash sale ($100)
    let _walkin = complete_sale(
        &router,
        &cookie,
        None,
        product,
        "1",
        json!([{ "payment_method_id": method_id, "amount": "100.00" }]),
        "0.00",
    )
    .await;

    // 2. Registered cash sale ($200) -> credit note wallet_refund ($100) + credit note customer_credit ($100)
    let reg_cash_sale = complete_sale(
        &router,
        &cookie,
        Some(customer),
        product,
        "2",
        json!([{ "payment_method_id": method_id, "amount": "200.00" }]),
        "0.00",
    )
    .await;
    let (st, _) = send(
        &router,
        "POST",
        &format!("/api/v1/sales/{reg_cash_sale}/credit-notes"),
        Some(&cookie),
        Some(json!({
            "reason": "refund 1",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = send(
        &router,
        "POST",
        &format!("/api/v1/sales/{reg_cash_sale}/credit-notes"),
        Some(&cookie),
        Some(json!({
            "reason": "credit 1",
            "surplus_mode": "customer_credit",
            "items": [{ "product_id": product, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // 3. Customer credit refund ($40) + on-account sale ($100) + drawer receipt ($40)
    let (st, body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(
            json!({ "payment_method_id": method_id, "amount": "40.00", "note": "customer refund" }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "customer credit refund: {body}");
    let _on_acct_sale = complete_sale(
        &router,
        &cookie,
        Some(customer),
        product,
        "1",
        json!([]),
        "100.00",
    )
    .await;
    let (st, body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({ "payment_method_id": method_id, "amount": "40.00", "allocations": [] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "customer receipt: {body}");

    // 4. Cash purchase ($200) -> purchase return wallet_refund ($100) + supplier_credit ($100) + supplier credit refund ($30)
    let cash_purchase = complete_purchase(
        &router,
        &cookie,
        supplier,
        product,
        "2",
        "100.00",
        json!([{ "payment_method_id": method_id, "amount": "200.00" }]),
        "0.00",
    )
    .await;
    let (st, body) = send(
        &router,
        "POST",
        &format!("/api/v1/purchases/{cash_purchase}/returns"),
        Some(&cookie),
        Some(json!({
            "reason": "refund 1",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "purchase return refund: {body}");
    let (st, body) = send(
        &router,
        "POST",
        &format!("/api/v1/purchases/{cash_purchase}/returns"),
        Some(&cookie),
        Some(json!({
            "reason": "credit 1",
            "surplus_mode": "supplier_credit",
            "items": [{ "product_id": product, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "purchase return credit: {body}");
    let (st, body) = send(
        &router,
        "POST",
        &format!("/api/v1/suppliers/{supplier}/credit-refunds"),
        Some(&cookie),
        Some(
            json!({ "payment_method_id": method_id, "amount": "30.00", "note": "supplier refund" }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "supplier credit refund: {body}");

    // 5. On-account purchase ($100) + supplier drawer payment ($30)
    let _on_acct_purchase = complete_purchase(
        &router,
        &cookie,
        supplier,
        product,
        "1",
        "100.00",
        json!([]),
        "100.00",
    )
    .await;
    let (st, body) = send(
        &router,
        "POST",
        &format!("/api/v1/suppliers/{supplier}/payments"),
        Some(&cookie),
        Some(json!({ "payment_method_id": method_id, "amount": "30.00", "allocations": [] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "supplier payment: {body}");

    // 6. Upfront-paid expense ($25) and manual wallet adjustment (+$15)
    let (st, body) = send(
        &router,
        "POST",
        "/api/v1/expenses",
        Some(&cookie),
        Some(json!({
            "category_id": "00000000-0000-4000-8000-000000000101",
            "payee_name": "Power Co",
            "document_type": "invoice",
            "description": "Electricity",
            "expense_date": "2026-02-10",
            "total": "25.00",
            "payments": [{
                "payment_method_id": method_id,
                "amount": "25.00",
                "note": "Electricity"
            }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "expense: {body}");
    let (st, body) = send(
        &router,
        "POST",
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&cookie),
        Some(json!({ "kind": "adjustment_in", "amount": "15.00", "note": "Opening float" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "adjustment_in: {body}");

    // 7. Global trial balance MUST balance to the cent!
    let (st, tb) = send(
        &router,
        "GET",
        "/api/v1/ledger/trial-balance",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "trial balance: {tb}");
    assert_eq!(tb["is_balanced"], true);
    assert_eq!(tb["total_debit"], tb["total_credit"]);
    assert_ne!(tb["total_debit"], "0.00");

    let kinds: Vec<&str> = tb["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["kind"].as_str().unwrap())
        .collect();
    for expected_kind in [
        "wallet",
        "customer_ar",
        "supplier_ap",
        "revenue",
        "purchases",
        "expense",
        "expense_payable",
        "adjustment",
    ] {
        assert!(
            kinds.contains(&expected_kind),
            "trial balance missing account kind {expected_kind}: {tb}"
        );
    }
}

#[sqlx::test]
async fn trial_balance_requires_owner_role(pool: PgPool) {
    let (_owner_id, owner_pw) = seed_owner(&pool).await;

    let manager_pw = test_password();
    let username = validation::ValidatedUsername::parse("manager").expect("username");
    let display_name = validation::ValidatedDisplayName::parse("Manager").expect("display_name");
    let hash = password::hash(&manager_pw).expect("hash");
    auth_repo::create_user(
        &pool,
        NewUser {
            username: &username,
            display_name: &display_name,
            email: None,
            password_hash: &hash,
            role: Role::Manager,
        },
    )
    .await
    .expect("manager");

    let router = app(pool.clone());

    // Unauthenticated -> 401
    let (st, _) = send(&router, "GET", "/api/v1/ledger/trial-balance", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Manager -> 403
    let manager_cookie = login(&router, "manager", &manager_pw).await;
    let (st, _) = send(
        &router,
        "GET",
        "/api/v1/ledger/trial-balance",
        Some(&manager_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Owner -> 200
    let owner_cookie = login(&router, "owner", &owner_pw).await;
    let (st, body) = send(
        &router,
        "GET",
        "/api/v1/ledger/trial-balance",
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "owner trial balance: {body}");
    assert_eq!(body["is_balanced"], true);
}
