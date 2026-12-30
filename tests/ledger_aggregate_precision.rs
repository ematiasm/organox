//! Integration tests verifying derived ledger balances and cumulative
//! aggregates exceed `numeric(14,2)` (`MAX_AMOUNT`) without SQLSTATE 22003
//! overflow across suppliers, customers, wallets, payroll, and trial balance.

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

const SIX_HUNDRED_BILLION: &str = "600000000000.00";
const ONE_POINT_TWO_TRILLION: &str = "1200000000000.00";

async fn seed_user(pool: &PgPool, username: &str, role: Role) -> (Uuid, String) {
    let raw = test_password();
    let parsed_user = validation::ValidatedUsername::parse(username).expect("username");
    let parsed_name = validation::ValidatedDisplayName::parse(username).expect("display_name");
    let hash = password::hash(&raw).expect("hash");
    let id = auth_repo::create_user(
        pool,
        NewUser {
            username: &parsed_user,
            display_name: &parsed_name,
            email: None,
            password_hash: &hash,
            role,
        },
    )
    .await
    .expect("user");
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
    stock: rust_decimal::Decimal,
) -> Uuid {
    let id = catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: None,
            barcode: None,
            name: name.to_string(),
            description: None,
            cost: Some(dec!(100.00)),
            price: Some(price),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect("product");
    if stock > dec!(0) {
        catalog::record_movement(
            pool,
            RecordMovementInput {
                product_id: id,
                reason: MovementReason::Purchase,
                quantity: stock,
                unit_cost: None,
                note: None,
                actor_id: actor,
            },
        )
        .await
        .expect("stock");
    }
    id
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

async fn create_customer(
    router: &axum::Router,
    cookie: &str,
    name: &str,
    credit_limit: Option<&str>,
) -> Uuid {
    let payload = match credit_limit {
        Some(limit) => json!({ "name": name, "credit_limit": limit }),
        None => json!({ "name": name }),
    };
    let (st, body) = send(
        router,
        "POST",
        "/api/v1/customers",
        Some(cookie),
        Some(payload),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create customer: {body}");
    body["id"].as_str().unwrap().parse().unwrap()
}

async fn complete_purchase_on_account(
    router: &axum::Router,
    cookie: &str,
    supplier: Uuid,
    product: Uuid,
    qty: &str,
    unit_cost: &str,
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
        "draft: {st} {draft}"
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
    assert_eq!(st, StatusCode::NO_CONTENT, "set supplier: {body}");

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
        Some(json!({ "payments": [], "on_account": on_account })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "complete purchase: {body}");
    purchase_id
}

async fn try_complete_sale_on_account(
    router: &axum::Router,
    cookie: &str,
    customer: Uuid,
    product: Uuid,
    qty: &str,
    on_account: &str,
) -> (StatusCode, Value, Uuid) {
    let (st, draft) = send(router, "POST", "/api/v1/sales/draft", Some(cookie), None).await;
    assert!(
        st == StatusCode::CREATED || st == StatusCode::OK,
        "draft: {st} {draft}"
    );
    let sale_id: Uuid = draft["id"].as_str().unwrap().parse().unwrap();

    let (st, body) = send(
        router,
        "PUT",
        &format!("/api/v1/sales/{sale_id}/customer"),
        Some(cookie),
        Some(json!({ "customer_id": customer })),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "set customer: {body}");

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
        Some(json!({ "payments": [], "on_account": on_account })),
    )
    .await;
    (st, body, sale_id)
}

#[sqlx::test(migrations = "./migrations")]
async fn supplier_balances_and_lifetime_totals_exceed_numeric_14_2(pool: PgPool) {
    let (actor, pw) = seed_user(&pool, "owner", Role::Owner).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Treasury", "Transfer").await;
    let product = seed_product(&pool, actor, "Bulk Grain", dec!(100.00), dec!(0)).await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;

    // 1. Direct balance overflow (> 999,999,999,999.99) via two on-account purchases.
    let supplier_a = create_supplier(&router, &cookie, "Espacios").await;
    complete_purchase_on_account(
        &router,
        &cookie,
        supplier_a,
        product,
        "1000",
        "600000000.00",
        SIX_HUNDRED_BILLION,
    )
    .await;
    complete_purchase_on_account(
        &router,
        &cookie,
        supplier_a,
        product,
        "1000",
        "600000000.00",
        SIX_HUNDRED_BILLION,
    )
    .await;

    let (st, list) = send(&router, "GET", "/api/v1/suppliers", Some(&cookie), None).await;
    assert_eq!(st, StatusCode::OK, "GET /suppliers must not 500: {list}");
    let row_a = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == supplier_a.to_string())
        .expect("supplier A in list");
    assert_eq!(row_a["balance"], ONE_POINT_TWO_TRILLION);

    let (st, detail) = send(
        &router,
        "GET",
        &format!("/api/v1/suppliers/{supplier_a}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "GET /suppliers/{{id}}: {detail}");
    assert_eq!(detail["balance"], ONE_POINT_TWO_TRILLION);

    let (st, stmt) = send(
        &router,
        "GET",
        &format!("/api/v1/suppliers/{supplier_a}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "GET /suppliers/{{id}}/account: {stmt}");
    assert_eq!(stmt["balance"], ONE_POINT_TWO_TRILLION);
    assert_eq!(stmt["outstanding_total"], ONE_POINT_TWO_TRILLION);
    assert_eq!(stmt["available_credit"], "0.00");
    assert_eq!(
        stmt["entries"].as_array().unwrap().last().unwrap()["running_balance"],
        ONE_POINT_TWO_TRILLION
    );

    let (st, payables) = send(
        &router,
        "GET",
        "/api/v1/accounts/payables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "GET /accounts/payables: {payables}");
    assert_eq!(payables["total_balance"], ONE_POINT_TWO_TRILLION);
    assert_eq!(payables["total_outstanding"], ONE_POINT_TWO_TRILLION);

    // 2. Settle-and-repeat: net balance stays within numeric(14,2) while lifetime
    //    charged_total exceeds numeric(14,2).
    let supplier_b = create_supplier(&router, &cookie, "Cycle Supplier").await;
    let first_purchase = complete_purchase_on_account(
        &router,
        &cookie,
        supplier_b,
        product,
        "1000",
        "600000000.00",
        SIX_HUNDRED_BILLION,
    )
    .await;
    let (st, pay_body) = send(
        &router,
        "POST",
        &format!("/api/v1/suppliers/{supplier_b}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": SIX_HUNDRED_BILLION,
            "allocations": [{ "purchase_id": first_purchase, "amount": SIX_HUNDRED_BILLION }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "pay first purchase: {pay_body}");
    assert_eq!(pay_body["balance"], "0.00");

    complete_purchase_on_account(
        &router,
        &cookie,
        supplier_b,
        product,
        "1000",
        "600000000.00",
        SIX_HUNDRED_BILLION,
    )
    .await;

    let (st, detail_b) = send(
        &router,
        "GET",
        &format!("/api/v1/suppliers/{supplier_b}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "settle-and-repeat supplier detail: {detail_b}"
    );
    assert_eq!(detail_b["balance"], SIX_HUNDRED_BILLION);

    let (st, stmt_b) = send(
        &router,
        "GET",
        &format!("/api/v1/suppliers/{supplier_b}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "settle-and-repeat supplier account: {stmt_b}"
    );
    assert_eq!(stmt_b["balance"], SIX_HUNDRED_BILLION);
    assert_eq!(stmt_b["outstanding_total"], SIX_HUNDRED_BILLION);

    let (st, tb) = send(
        &router,
        "GET",
        "/api/v1/ledger/trial-balance",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "GET /ledger/trial-balance: {tb}");
    assert_eq!(tb["is_balanced"], true);
    assert_eq!(tb["total_debit"], "3000000000000.00");
    assert_eq!(tb["total_credit"], "3000000000000.00");
}

#[sqlx::test(migrations = "./migrations")]
async fn customer_balances_and_lifetime_totals_exceed_numeric_14_2_and_credit_limit_stays_409(
    pool: PgPool,
) {
    let (actor, pw) = seed_user(&pool, "owner", Role::Owner).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Cash Drawer", "Cash").await;
    let product = seed_product(&pool, actor, "Bulk Steel", dec!(600000000.00), dec!(5000)).await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;

    // 1. Unlimited customer crossing numeric(14,2) on net balance.
    let customer_a = create_customer(&router, &cookie, "Whale Buyer", None).await;
    let (st, body, _) = try_complete_sale_on_account(
        &router,
        &cookie,
        customer_a,
        product,
        "1000",
        SIX_HUNDRED_BILLION,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "sale 1: {body}");
    let (st, body, _) = try_complete_sale_on_account(
        &router,
        &cookie,
        customer_a,
        product,
        "1000",
        SIX_HUNDRED_BILLION,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "sale 2: {body}");

    let (st, list) = send(&router, "GET", "/api/v1/customers", Some(&cookie), None).await;
    assert_eq!(st, StatusCode::OK, "GET /customers: {list}");
    let row_a = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == customer_a.to_string())
        .expect("customer A in list");
    assert_eq!(row_a["balance"], ONE_POINT_TWO_TRILLION);

    let (st, detail) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{customer_a}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "GET /customers/{{id}}: {detail}");
    assert_eq!(detail["balance"], ONE_POINT_TWO_TRILLION);

    let (st, stmt) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{customer_a}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "GET /customers/{{id}}/account: {stmt}");
    assert_eq!(stmt["balance"], ONE_POINT_TWO_TRILLION);
    assert_eq!(stmt["outstanding_total"], ONE_POINT_TWO_TRILLION);
    assert_eq!(
        stmt["entries"].as_array().unwrap().last().unwrap()["running_balance"],
        ONE_POINT_TWO_TRILLION
    );

    let (st, rec) = send(
        &router,
        "GET",
        "/api/v1/accounts/receivables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "GET /accounts/receivables: {rec}");
    assert_eq!(rec["total_balance"], ONE_POINT_TWO_TRILLION);
    assert_eq!(rec["total_outstanding"], ONE_POINT_TWO_TRILLION);

    // 2. Settle-and-repeat: lifetime charged_total > numeric(14,2) with smaller net balance.
    let customer_b = create_customer(&router, &cookie, "Cycle Customer", None).await;
    let (st, body, first_sale) = try_complete_sale_on_account(
        &router,
        &cookie,
        customer_b,
        product,
        "1000",
        SIX_HUNDRED_BILLION,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cycle sale 1: {body}");
    let (st, receipt_body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer_b}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": SIX_HUNDRED_BILLION,
            "allocations": [{ "sale_id": first_sale, "amount": SIX_HUNDRED_BILLION }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "collect sale 1: {receipt_body}");
    let (st, body, _) = try_complete_sale_on_account(
        &router,
        &cookie,
        customer_b,
        product,
        "1000",
        SIX_HUNDRED_BILLION,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cycle sale 2: {body}");

    let (st, stmt_b) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{customer_b}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cycle customer account: {stmt_b}");
    assert_eq!(stmt_b["balance"], SIX_HUNDRED_BILLION);
    assert_eq!(stmt_b["outstanding_total"], SIX_HUNDRED_BILLION);

    // 3. Existing credit_limit enforcement stays 409 Conflict.
    let capped = create_customer(&router, &cookie, "Capped Buyer", Some("100.00")).await;
    let (st, err_body, _) =
        try_complete_sale_on_account(&router, &cookie, capped, product, "1", "600000000.00").await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "credit_limit must still 409: {err_body}"
    );
    let (st, capped_detail) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{capped}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(capped_detail["balance"], "0.00");
}

#[sqlx::test(migrations = "./migrations")]
async fn wallet_balances_exceed_numeric_14_2(pool: PgPool) {
    let (_actor, pw) = seed_user(&pool, "owner", Role::Owner).await;
    let (wallet_id, _method_id) = seed_method(&pool, "Main Vault", "Vault Wire").await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;

    for note in ["Inflow 1", "Inflow 2"] {
        let (st, body) = send(
            &router,
            "POST",
            &format!("/api/v1/wallets/{wallet_id}/movements"),
            Some(&cookie),
            Some(json!({
                "kind": "adjustment_in",
                "amount": SIX_HUNDRED_BILLION,
                "note": note
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{note}: {body}");
    }

    let (st, wallets) = send(&router, "GET", "/api/v1/wallets", Some(&cookie), None).await;
    assert_eq!(st, StatusCode::OK, "GET /wallets: {wallets}");
    let w_row = wallets
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["id"] == wallet_id.to_string())
        .expect("wallet in list");
    assert_eq!(w_row["balance"], ONE_POINT_TWO_TRILLION);

    let (st, detail) = send(
        &router,
        "GET",
        &format!("/api/v1/wallets/{wallet_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "GET /wallets/{{id}}: {detail}");
    assert_eq!(detail["balance"], ONE_POINT_TWO_TRILLION);

    let (st, movements) = send(
        &router,
        "GET",
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "GET /wallets/{{id}}/movements: {movements}"
    );
    assert_eq!(movements.as_array().unwrap().len(), 2);

    // Outflow + another inflow keeps net balance above numeric(14,2) and pushes
    // cumulative turnover to 2.4e12.
    let (st, body) = send(
        &router,
        "POST",
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&cookie),
        Some(json!({
            "kind": "adjustment_out",
            "amount": SIX_HUNDRED_BILLION,
            "note": "Outflow 1"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "outflow: {body}");
    let (st, body) = send(
        &router,
        "POST",
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&cookie),
        Some(json!({
            "kind": "adjustment_in",
            "amount": SIX_HUNDRED_BILLION,
            "note": "Inflow 3"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "inflow 3: {body}");

    let (st, detail) = send(
        &router,
        "GET",
        &format!("/api/v1/wallets/{wallet_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "GET /wallets/{{id}} after cycle: {detail}"
    );
    assert_eq!(detail["balance"], ONE_POINT_TWO_TRILLION);

    let (st, tb) = send(
        &router,
        "GET",
        "/api/v1/ledger/trial-balance",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "trial balance after wallet cycle: {tb}");
    assert_eq!(tb["is_balanced"], true);
    assert_eq!(tb["total_debit"], "2400000000000.00");
    assert_eq!(tb["total_credit"], "2400000000000.00");
}

#[sqlx::test(migrations = "./migrations")]
async fn employee_payroll_balances_exceed_numeric_14_2(pool: PgPool) {
    let (_owner_id, pw) = seed_user(&pool, "owner", Role::Owner).await;
    let (emp_id, _emp_pw) = seed_user(&pool, "emp.whale", Role::Manager).await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;

    let (st, prof) = send(
        &router,
        "POST",
        "/api/v1/payroll/profiles",
        Some(&cookie),
        Some(json!({
            "user_id": emp_id,
            "pay_frequency": "monthly",
            "base_salary": SIX_HUNDRED_BILLION
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create payroll profile: {prof}");
    let profile_id: Uuid = prof["id"].as_str().unwrap().parse().unwrap();

    for (start, end) in [("2026-01-01", "2026-01-31"), ("2026-02-01", "2026-02-28")] {
        let (st, body) = send(
            &router,
            "POST",
            "/api/v1/payroll/settlements",
            Some(&cookie),
            Some(json!({
                "payroll_profile_id": profile_id,
                "period_start": start,
                "period_end": end,
                "settlement_date": end
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "settlement {start}: {body}");
    }

    let (st, list) = send(
        &router,
        "GET",
        "/api/v1/payroll/profiles",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "GET /payroll/profiles: {list}");
    let row = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == profile_id.to_string())
        .expect("profile in list");
    assert_eq!(row["accrued_total"], ONE_POINT_TWO_TRILLION);
    assert_eq!(row["net_balance"], ONE_POINT_TWO_TRILLION);

    let (st, detail) = send(
        &router,
        "GET",
        &format!("/api/v1/payroll/profiles/{profile_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "GET /payroll/profiles/{{id}}: {detail}");
    assert_eq!(detail["accrued_total"], ONE_POINT_TWO_TRILLION);
    assert_eq!(detail["net_balance"], ONE_POINT_TWO_TRILLION);

    let (st, ledger) = send(
        &router,
        "GET",
        &format!("/api/v1/payroll/profiles/{profile_id}/ledger"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "GET /payroll/profiles/{{id}}/ledger: {ledger}"
    );
    assert_eq!(ledger["accrued_total"], ONE_POINT_TWO_TRILLION);
    assert_eq!(ledger["net_balance"], ONE_POINT_TWO_TRILLION);

    let (st, tb) = send(
        &router,
        "GET",
        "/api/v1/ledger/trial-balance",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "GET /ledger/trial-balance: {tb}");
    assert_eq!(tb["is_balanced"], true);
    assert_eq!(tb["total_debit"], ONE_POINT_TWO_TRILLION);
    assert_eq!(tb["total_credit"], ONE_POINT_TWO_TRILLION);
}
