//! Customer account read surfaces over HTTP:
//!
//! - `GET /api/v1/customers/{id}/account`: statement entries oldest first with
//!   running balance, current balance, `available_credit`, `outstanding_total`,
//!   and every sale with `outstanding > 0`.
//! - `GET /api/v1/customers/{id}/receipts`: collection write log.
//! - `GET /api/v1/accounts/receivables`: customers with `balance != 0` or
//!   `available_credit != 0`, with aging buckets computed from each open sale's
//!   `completed_at` date (`0-30`, `31-60`, `61-90`, `90+`).
//! - `GET /api/v1/customers` and `GET /api/v1/customers/{id}` expose `balance`,
//!   `available_credit`, and `credit_limit`.

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{app, test_password};
use organox::auth::model::Role;
use organox::auth::repository::{self, NewUser};
use organox::auth::{password, validation};
use organox::payments::repository as wallets;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

/// Test-only helper to age a completed sale for receivables aging-bucket tests.
/// Temporarily disables the closed-sale immutability trigger inside a single
/// transaction so production keeps strict immutability without loopholes.
async fn backdate_completed_sale(pool: &PgPool, sale_id: Uuid, days_ago: i32) {
    let mut tx = pool.begin().await.expect("begin backdate tx");
    sqlx::query("ALTER TABLE sales DISABLE TRIGGER sales_prevent_closed_mutation")
        .execute(&mut *tx)
        .await
        .expect("disable immutability trigger");
    sqlx::query(
        "UPDATE sales SET completed_at = NOW() - ($1::int * INTERVAL '1 day') WHERE id = $2",
    )
    .bind(days_ago)
    .bind(sale_id)
    .execute(&mut *tx)
    .await
    .expect("backdate sale");
    sqlx::query("ALTER TABLE sales ENABLE TRIGGER sales_prevent_closed_mutation")
        .execute(&mut *tx)
        .await
        .expect("re-enable immutability trigger");
    tx.commit().await.expect("commit backdate tx");
}

async fn seed_owner(pool: &PgPool) -> (Uuid, String) {
    let password = test_password();
    let username = validation::ValidatedUsername::parse("owner").expect("username");
    let display_name = validation::ValidatedDisplayName::parse("Owner").expect("display_name");
    let hash = password::hash(&password).expect("hash");
    let id = repository::create_user(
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
    .expect("user");
    (id, password)
}

async fn login(router: &axum::Router, username: &str, password: &str) -> String {
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/auth/login")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "username": username, "password": password }).to_string(),
        ))
        .expect("login request");

    let res = router.clone().oneshot(req).await.expect("login response");
    assert_eq!(res.status(), StatusCode::OK);
    res.headers()
        .get_all("set-cookie")
        .iter()
        .find_map(|value| {
            let text = value.to_str().ok()?;
            text.starts_with("session=")
                .then(|| text.split(';').next().unwrap().to_string())
        })
        .expect("session cookie")
}

async fn send(
    router: &axum::Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header("cookie", cookie);
    }
    let body = match body {
        Some(json_body) => {
            builder = builder.header("content-type", "application/json");
            Body::from(json_body.to_string())
        }
        None => Body::empty(),
    };

    let res = router
        .clone()
        .oneshot(builder.body(body).expect("request"))
        .await
        .expect("response");
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .expect("body");
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("json body")
    };
    (status, json)
}

async fn seed_method(pool: &PgPool) -> (Uuid, Uuid) {
    let wallet_id = wallets::create_wallet(pool, "Cash Register")
        .await
        .expect("wallet");
    let method_id = wallets::create_method(
        pool,
        wallets::NewMethod {
            name: "Cash",
            wallet_id,
        },
    )
    .await
    .expect("method");
    (wallet_id, method_id)
}

async fn create_customer(
    router: &axum::Router,
    cookie: &str,
    name: &str,
    tax_id: Option<&str>,
    credit_limit: Option<&str>,
) -> Uuid {
    let (status, body) = send(
        router,
        "POST",
        "/api/v1/customers",
        Some(cookie),
        Some(json!({
            "name": name,
            "tax_id": tax_id,
            "credit_limit": credit_limit,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create customer: {body}");
    Uuid::parse_str(body["id"].as_str().expect("id")).expect("uuid")
}

async fn create_product_with_stock(
    router: &axum::Router,
    cookie: &str,
    sku: &str,
    price: &str,
    stock: &str,
) -> Uuid {
    let (status, body) = send(
        router,
        "POST",
        "/api/v1/products",
        Some(cookie),
        Some(json!({
            "sku": sku,
            "name": format!("Item {sku}"),
            "kind": "product",
            "price": price,
            "min_stock": "0.00",
            "max_stock": "0.00",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create product: {body}");
    let id = Uuid::parse_str(body["id"].as_str().expect("id")).expect("uuid");

    let (status, body) = send(
        router,
        "POST",
        &format!("/api/v1/products/{id}/movements"),
        Some(cookie),
        Some(json!({
            "reason": "purchase",
            "quantity": stock,
            "unit_cost": "10.00",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "seed stock: {body}");
    id
}

async fn complete_on_account_sale(
    router: &axum::Router,
    cookie: &str,
    customer_id: Uuid,
    product_id: Uuid,
    quantity: &str,
    on_account: &str,
    cash_payment: Option<(Uuid, &str)>,
) -> (Uuid, Value) {
    let (status, draft) = send(router, "POST", "/api/v1/sales/draft", Some(cookie), None).await;
    assert_eq!(status, StatusCode::CREATED, "open draft: {draft}");
    let sale_id = Uuid::parse_str(draft["id"].as_str().expect("sale id")).expect("uuid");

    let (status, body) = send(
        router,
        "PUT",
        &format!("/api/v1/sales/{sale_id}/customer"),
        Some(cookie),
        Some(json!({ "customer_id": customer_id })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "attach customer: {body}");

    let (status, body) = send(
        router,
        "POST",
        &format!("/api/v1/sales/{sale_id}/items"),
        Some(cookie),
        Some(json!({ "product_id": product_id, "quantity": quantity })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "add item: {body}");

    let payments = match cash_payment {
        Some((method_id, amount)) => json!([{ "payment_method_id": method_id, "amount": amount }]),
        None => json!([]),
    };

    let (status, completed) = send(
        router,
        "POST",
        &format!("/api/v1/sales/{sale_id}/complete"),
        Some(cookie),
        Some(json!({ "payments": payments, "on_account": on_account })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "complete sale: {completed}");
    (sale_id, completed)
}

fn parse_dec(v: &Value) -> Decimal {
    v.as_str()
        .expect("decimal string")
        .parse()
        .expect("valid decimal")
}

// =========================================================================
// 1. GET /customers/{id}/account — statement, running balance, open sales
// =========================================================================

#[sqlx::test(migrations = "./migrations")]
async fn account_statement_lists_entries_oldest_first_with_running_balance_and_open_sales(
    pool: PgPool,
) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    let customer_id = create_customer(&app, &cookie, "Acme Co", Some("20-11111111-1"), None).await;
    let product_id = create_product_with_stock(&app, &cookie, "SKU-1", "100.00", "20.00").await;

    // Empty account before any entry.
    let (status, empty) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "empty account: {empty}");
    assert_eq!(empty["customer_id"], customer_id.to_string());
    assert_eq!(empty["balance"], "0.00");
    assert_eq!(empty["available_credit"], "0.00");
    assert_eq!(empty["outstanding_total"], "0.00");
    assert_eq!(empty["entries"].as_array().unwrap().len(), 0);
    assert_eq!(empty["outstanding_sales"].as_array().unwrap().len(), 0);

    // 1. Sale 1 on account +200.00 -> balance = 200.00
    let (sale1_id, _) = complete_on_account_sale(
        &app,
        &cookie,
        customer_id,
        product_id,
        "2.00",
        "200.00",
        None,
    )
    .await;

    // 2. Receipt 180.00: allocate 120.00 to sale 1, leave 60.00 as available credit -> balance = 20.00
    let (status, _) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "180.00",
            "allocations": [{ "sale_id": sale1_id, "amount": "120.00" }],
            "note": "Partial payment plus advance",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // 3. Sale 2 on account +100.00 -> receipt already settled 180.00 on sale 1 (0 credit left).
    let (sale2_id, completed2) = complete_on_account_sale(
        &app,
        &cookie,
        customer_id,
        product_id,
        "1.00",
        "100.00",
        None,
    )
    .await;
    assert_eq!(completed2["credit_applied"], "0.00");

    // 4. Credit note on sale 1 for 1 unit (100.00): cancels 20.00 remaining debt on sale 1,
    //    refunds 80.00 cash -> balance = 100.00, sale 1 fully settled (outstanding 0).
    let (status, _) = send(
        &app,
        "POST",
        &format!("/api/v1/sales/{sale1_id}/credit-notes"),
        Some(&cookie),
        Some(json!({
            "reason": "Damaged unit",
            "items": [{ "product_id": product_id, "quantity": "1.00" }],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Read full statement
    let (status, stmt) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "statement: {stmt}");
    assert_eq!(stmt["balance"], "100.00");
    assert_eq!(stmt["available_credit"], "0.00");
    assert_eq!(stmt["outstanding_total"], "100.00");

    let entries = stmt["entries"].as_array().expect("entries array");
    assert_eq!(entries.len(), 5);

    let expected = [
        ("sale_charge", "200.00", "200.00"),
        ("receipt", "-180.00", "20.00"),
        ("sale_charge", "100.00", "120.00"),
        ("credit_note", "-100.00", "20.00"),
        ("return_refund", "80.00", "100.00"),
    ];
    for (idx, (kind, amount, running)) in expected.iter().enumerate() {
        assert_eq!(entries[idx]["kind"], *kind, "entry {idx} kind");
        assert_eq!(entries[idx]["amount"], *amount, "entry {idx} amount");
        assert_eq!(
            entries[idx]["running_balance"], *running,
            "entry {idx} running_balance"
        );
    }

    // Only sale 2 still has debt (sale 1 was paid 180 + cancelled 20 = 200 -> 0).
    let open = stmt["outstanding_sales"]
        .as_array()
        .expect("outstanding_sales");
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["sale_id"], sale2_id.to_string());
    assert_eq!(open[0]["charged"], "100.00");
    assert_eq!(open[0]["cancelled"], "0.00");
    assert_eq!(open[0]["allocated"], "0.00");
    assert_eq!(open[0]["outstanding"], "100.00");
}

#[sqlx::test(migrations = "./migrations")]
async fn account_read_routes_reject_unknown_customer_and_missing_session(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;
    let missing = Uuid::now_v7();

    for path in [
        format!("/api/v1/customers/{missing}/account"),
        format!("/api/v1/customers/{missing}/receipts"),
        format!("/api/v1/customers/{missing}/receipts/{}", Uuid::now_v7()),
    ] {
        let (status, _) = send(&app, "GET", &path, None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "unauth {path}");

        let (status, _) = send(&app, "GET", &path, Some(&cookie), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "missing customer {path}");
    }

    let (status, _) = send(&app, "GET", "/api/v1/accounts/receivables", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrations = "./migrations")]
async fn account_statement_windows_entries_and_keeps_the_running_balance(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;
    let customer_id = create_customer(&app, &cookie, "Window Co", None, None).await;

    for (amount, note) in [("10.00", "one"), ("20.00", "two"), ("30.00", "three")] {
        let (status, body) = send(
            &app,
            "POST",
            &format!("/api/v1/customers/{customer_id}/receipts"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
                "note": note,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "receipt: {body}");
    }

    let (status, full) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "full statement: {full}");
    assert_eq!(full["entries"].as_array().unwrap().len(), 3);
    assert_eq!(full["entries_total"], 3);

    // The window keeps the running balance of the whole ledger: the entry at
    // offset 1 still reports -30.00, not -20.00 counted from the page start.
    let (status, page) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account?limit=2&offset=1"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "windowed statement: {page}");
    let entries = page["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(page["entries_total"], 3);
    assert_eq!(entries[0]["running_balance"], "-30.00");
    assert_eq!(entries[1]["running_balance"], "-60.00");
    // The position is the whole account, never the page.
    assert_eq!(page["balance"], "-60.00");
    assert_eq!(page["balance"], full["balance"]);

    // Past the end: no entries, the real total, and the same position.
    let (status, beyond) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account?limit=2&offset=9"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "past the end: {beyond}");
    assert_eq!(beyond["entries"].as_array().unwrap().len(), 0);
    assert_eq!(beyond["entries_total"], 3);
    assert_eq!(beyond["balance"], "-60.00");
}

/// The screen opens on the newest line with one request: `order=newest_first`
/// pages the same ledger from the end, and every entry keeps the balance the
/// account really had at that point.
#[sqlx::test(migrations = "./migrations")]
async fn account_statement_newest_first_pages_from_the_end(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;
    let customer_id = create_customer(&app, &cookie, "Newest Co", None, None).await;

    for (amount, note) in [("10.00", "one"), ("20.00", "two"), ("30.00", "three")] {
        let (status, body) = send(
            &app,
            "POST",
            &format!("/api/v1/customers/{customer_id}/receipts"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
                "note": note,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "receipt: {body}");
    }

    let (status, latest) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account?limit=2&order=newest_first"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "newest first: {latest}");
    let entries = latest["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(latest["entries_total"], 3);
    assert_eq!(entries[0]["running_balance"], "-60.00");
    assert_eq!(entries[1]["running_balance"], "-30.00");
    assert_eq!(latest["balance"], "-60.00");

    // The window moves towards the oldest entry, not back to the newest.
    let (status, older) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account?limit=2&offset=2&order=newest_first"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "older page: {older}");
    let entries = older["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["running_balance"], "-10.00");
    assert_eq!(older["entries_total"], 3);

    // A newest-first window past the end still reports the real total.
    let (status, past) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account?limit=2&offset=10&order=newest_first"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "past the end: {past}");
    assert_eq!(past["entries"].as_array().unwrap().len(), 0);
    assert_eq!(past["entries_total"], 3);
    assert_eq!(past["balance"], "-60.00");

    // Nobody asked, so the default window still starts at the first entry.
    let (_, defaulted) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account?limit=2"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(defaulted["entries"][0]["running_balance"], "-10.00");

    // An unknown direction is a client mistake, not a silently ignored one.
    let (status, rejected) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account?order=sideways"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "unknown order: {rejected}");
}

/// The detail dialog must open any receipt, not only the newest 200: one lookup
/// by id returns the wallet, method, allocations and positive amount.
#[sqlx::test(migrations = "./migrations")]
async fn a_single_receipt_lookup_returns_wallet_method_allocations_and_note(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;
    let customer_id = create_customer(&app, &cookie, "Dialog Co", None, None).await;
    let product_id = create_product_with_stock(&app, &cookie, "D-1", "100.00", "5").await;
    let (sale_id, _) =
        complete_on_account_sale(&app, &cookie, customer_id, product_id, "1", "100.00", None).await;

    let (status, receipt) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "40.00",
            "allocations": [{ "sale_id": sale_id, "amount": "40.00" }],
            "note": "partial collection",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "receipt: {receipt}");
    let receipt_id = receipt["receipt_id"].as_str().expect("receipt id");

    let (status, found) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/receipts/{receipt_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "receipt lookup: {found}");
    assert_eq!(found["receipt_id"], receipt_id);
    assert_eq!(found["amount"], "40.00");
    assert_eq!(found["allocated_total"], "40.00");
    assert_eq!(found["wallet_id"], wallet_id.to_string());
    assert_eq!(found["payment_method_id"], method_id.to_string());
    assert_eq!(found["note"], "partial collection");
    let allocations = found["allocations"].as_array().unwrap();
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0]["sale_id"], sale_id.to_string());
    assert_eq!(allocations[0]["amount"], "40.00");

    // A receipt of another customer never resolves through this customer.
    let other_id = create_customer(&app, &cookie, "Other Co", None, None).await;
    let (status, _) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{other_id}/receipts/{receipt_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "foreign receipt");

    let (status, _) = send(
        &app,
        "GET",
        &format!(
            "/api/v1/customers/{customer_id}/receipts/{}",
            Uuid::now_v7()
        ),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "unknown receipt");
}

#[sqlx::test(migrations = "./migrations")]
async fn account_statement_service_clamps_limit_and_offset(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;
    let customer_id = create_customer(&app, &cookie, "Clamp Co", None, None).await;

    // Empty account at offset 0 returns 0 entries without failing.
    let empty = organox::customer_accounts::service::account_statement(
        &pool,
        customer_id,
        organox::customer_accounts::model::StatementOrder::OldestFirst,
        10,
        0,
    )
    .await
    .expect("empty statement");
    assert!(empty.entries.is_empty());
    assert_eq!(empty.entries_total, 0);

    for (amount, note) in [("10.00", "one"), ("20.00", "two"), ("30.00", "three")] {
        let (status, body) = send(
            &app,
            "POST",
            &format!("/api/v1/customers/{customer_id}/receipts"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
                "note": note,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "receipt: {body}");
    }

    // Service must clamp limit to 1..=500 and negative offset to 0 even when
    // called directly without going through the HTTP handler.
    let clamped = organox::customer_accounts::service::account_statement(
        &pool,
        customer_id,
        organox::customer_accounts::model::StatementOrder::OldestFirst,
        0,
        -5,
    )
    .await
    .expect("service clamps limit and negative offset");
    assert_eq!(clamped.entries.len(), 1);
    assert_eq!(clamped.entries_total, 3);
    assert_eq!(clamped.entries[0].running_balance, dec!(-10.00));
}

#[sqlx::test(migrations = "./migrations")]
async fn account_statement_defaults_to_100_entries_per_page(pool: PgPool) {
    let (owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;
    let customer_id = create_customer(&app, &cookie, "High Volume Co", None, None).await;

    let wallet_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    for i in 0..101 {
        let mut tx = pool.begin().await.unwrap();
        let lock = organox::customer_accounts::repository::lock_customer(&mut tx, customer_id)
            .await
            .unwrap();
        let note = format!("entry-{i}");
        organox::customer_accounts::repository::record_receipt(
            &mut tx,
            &lock,
            organox::customer_accounts::repository::NewReceipt {
                wallet_id,
                wallet_account_id,
                payment_method_id: method_id,
                amount: rust_decimal_macros::dec!(1.00),
                reference_number: None,
                note: Some(&note),
                created_by: owner_id,
                idempotency_key: None,
                idempotency_hash: None,
                allocations: &[],
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    // Omitting limit returns the default 100 entries, never an unbounded ledger.
    let (status, page1) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "default page: {page1}");
    let entries1 = page1["entries"].as_array().unwrap();
    assert_eq!(entries1.len(), 100);
    assert_eq!(page1["entries_total"], 101);
    assert_eq!(entries1[99]["running_balance"], "-100.00");

    let (status, page2) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account?offset=100"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "second page: {page2}");
    let entries2 = page2["entries"].as_array().unwrap();
    assert_eq!(entries2.len(), 1);
    assert_eq!(page2["entries_total"], 101);
    assert_eq!(entries2[0]["running_balance"], "-101.00");
}

// =========================================================================
// 2. GET /customers/{id}/receipts
// =========================================================================

/// The cursor is the id of the last row the caller received, sent as
/// `before_id`. Pages must not overlap, must not skip a row, and the
/// newest-first order must hold across the walk.
#[sqlx::test(migrations = "./migrations")]
async fn receipts_log_returns_newest_first_with_allocations_wallet_and_note(pool: PgPool) {
    let (owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    let customer_id = create_customer(&app, &cookie, "Beta LLC", None, None).await;
    let product_id = create_product_with_stock(&app, &cookie, "SKU-R", "100.00", "10.00").await;
    let (sale_id, _) = complete_on_account_sale(
        &app,
        &cookie,
        customer_id,
        product_id,
        "2.00",
        "200.00",
        None,
    )
    .await;

    let (s1, r1) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "80.00",
            "allocations": [{ "sale_id": sale_id, "amount": "50.00" }],
            "note": "First payment",
        })),
    )
    .await;
    assert_eq!(s1, StatusCode::CREATED);

    let (s2, r2) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "40.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(s2, StatusCode::CREATED);

    let (status, list) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "receipts: {list}");
    let items = list.as_array().expect("receipts array");
    assert_eq!(items.len(), 2);

    // Newest first: r2 then r1
    assert_eq!(items[0]["receipt_id"], r2["receipt_id"]);
    assert_eq!(items[0]["wallet_movement_id"], r2["wallet_movement_id"]);
    assert_eq!(items[0]["wallet_id"], wallet_id.to_string());
    assert_eq!(items[0]["payment_method_id"], method_id.to_string());
    assert_eq!(items[0]["amount"], "40.00");
    assert_eq!(items[0]["allocated_total"], "40.00");
    let allocs0 = items[0]["allocations"].as_array().unwrap();
    assert_eq!(allocs0.len(), 1);
    assert_eq!(allocs0[0]["sale_id"], sale_id.to_string());
    assert_eq!(allocs0[0]["amount"], "40.00");
    assert!(items[0]["note"].is_null());
    assert_eq!(
        items[0]["operator"],
        json!({ "id": owner_id.to_string(), "display_name": "Owner" })
    );
    assert!(items[0].get("created_by").is_none());

    assert_eq!(items[1]["receipt_id"], r1["receipt_id"]);
    assert_eq!(items[1]["amount"], "80.00");
    assert_eq!(items[1]["allocated_total"], "80.00");
    assert_eq!(items[1]["note"], "First payment");
    let allocs = items[1]["allocations"].as_array().unwrap();
    assert_eq!(allocs.len(), 1);
    assert_eq!(allocs[0]["sale_id"], sale_id.to_string());
    assert_eq!(allocs[0]["amount"], "80.00");

    // The cursor is the id of the last row the caller received, sent as
    // `before_id`.
    let (status, limited) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/receipts?limit=1"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let limited_items = limited.as_array().unwrap();
    assert_eq!(limited_items.len(), 1);
    assert_eq!(limited_items[0]["receipt_id"], r2["receipt_id"]);
    let newest: Uuid = Uuid::parse_str(limited_items[0]["receipt_id"].as_str().unwrap()).unwrap();

    let (status, page1) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/receipts?limit=1&before_id={newest}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let page1_items = page1.as_array().unwrap();
    assert_eq!(page1_items.len(), 1);
    assert_eq!(page1_items[0]["receipt_id"], r1["receipt_id"]);
    let oldest: Uuid = Uuid::parse_str(page1_items[0]["receipt_id"].as_str().unwrap()).unwrap();
    assert_ne!(
        oldest, newest,
        "the page after a cursor must not repeat the row the cursor names"
    );

    // Past the oldest row the log ends the way a paging client expects: 200
    // and an empty array, never an error or the last row again.
    let (status, beyond) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/receipts?limit=1&before_id={oldest}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(beyond.as_array().unwrap().is_empty());

    // A cursor nobody holds is an empty page, not an error: the probe that
    // resolves it finds no such row.
    let (status, unknown) = send(
        &app,
        "GET",
        &format!(
            "/api/v1/customers/{customer_id}/receipts?limit=1&before_id={}",
            Uuid::now_v7()
        ),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(unknown.as_array().unwrap().is_empty());

    // The cursor probe carries the customer predicate, so a row from another
    // customer's ledger cannot become this one's cursor: the page is empty.
    let other_id = create_customer(&app, &cookie, "Other Co", None, None).await;
    let (status, other_receipt) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{other_id}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "5.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "other receipt: {other_receipt}"
    );
    let foreign: Uuid = Uuid::parse_str(other_receipt["receipt_id"].as_str().unwrap()).unwrap();
    let (status, foreign_page) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/receipts?limit=1&before_id={foreign}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        foreign_page.as_array().unwrap().is_empty(),
        "a foreign customer's row must not become this customer's cursor"
    );

    // The probe also carries this log's own kind filter, so the initial
    // sale_charge entry — a non-receipt entry of this customer — cannot
    // become the receipts cursor either: the page is empty.
    let (sa, account) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(sa, StatusCode::OK);
    let charge_id: Uuid = Uuid::parse_str(account["entries"][0]["id"].as_str().unwrap()).unwrap();
    let (status, same_customer_page) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/receipts?limit=1&before_id={charge_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        same_customer_page.as_array().unwrap().is_empty(),
        "an entry of another log of this customer must not become the receipts cursor"
    );
}

/// The point of the cursor: a ledger deeper than one page can be walked to
/// its oldest row, one bounded index probe per page.
#[sqlx::test(migrations = "./migrations")]
async fn receipts_log_walk_with_before_id_reaches_the_oldest_row(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;
    let customer_id = create_customer(&app, &cookie, "Walk Co", None, None).await;

    // 7 receipts and a 3-row page: the walk must take 3 + 3 + 1 and stop.
    let mut seeded: Vec<String> = Vec::new();
    for i in 1..=7 {
        let amount = format!("{i}0.00");
        let (status, body) = send(
            &app,
            "POST",
            &format!("/api/v1/customers/{customer_id}/receipts"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "receipt: {body}");
        seeded.push(amount);
    }

    let mut visited: Vec<String> = Vec::new();
    let mut before_id: Option<Uuid> = None;
    let mut reached_short_page = false;
    for _ in 0..10 {
        let uri = match before_id {
            Some(id) => format!("/api/v1/customers/{customer_id}/receipts?limit=3&before_id={id}"),
            None => format!("/api/v1/customers/{customer_id}/receipts?limit=3"),
        };
        let (status, body) = send(&app, "GET", &uri, Some(&cookie), None).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let page = body.as_array().unwrap();

        let full = page.len() == 3;
        for row in page {
            visited.push(row["amount"].as_str().unwrap().to_string());
            before_id = Some(Uuid::parse_str(row["receipt_id"].as_str().unwrap()).unwrap());
        }
        if !full {
            reached_short_page = true;
            break;
        }
    }
    assert!(
        reached_short_page,
        "the walk never came back short: ten pages and the ledger did not end"
    );

    let mut expected = seeded;
    expected.reverse(); // the ledger reads newest first
    assert_eq!(
        visited, expected,
        "the walk must visit every receipt exactly once, newest first, and reach the oldest; a repeated amount is an overlap, a missing one is a gap"
    );

    // `offset` no longer exists on this log: a stale client still sending it
    // is rejected loudly instead of silently reading the first page.
    let (status, body) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/receipts?limit=3&offset=1"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
}

// =========================================================================
// 3. GET /accounts/receivables — filter (balance != 0 OR U != 0) & aging
// =========================================================================

#[sqlx::test(migrations = "./migrations")]
async fn receivables_filters_open_positions_and_buckets_aging_from_sale_date(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let product_id = create_product_with_stock(&app, &cookie, "SKU-A", "10.00", "200.00").await;

    // Customer 1: settled (balance = 0, U = 0) -> MUST be excluded.
    let settled_id = create_customer(&app, &cookie, "Settled Customer", None, None).await;
    let (settled_sale, _) =
        complete_on_account_sale(&app, &cookie, settled_id, product_id, "5.00", "50.00", None)
            .await;
    let (st, _) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{settled_id}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "50.00",
            "allocations": [{ "sale_id": settled_sale, "amount": "50.00" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Customer 2: debtor with sales across all 4 aging buckets at exact boundaries:
    // - 0 days:   10.00 (0-30)
    // - 30 days:  20.00 (0-30)  -> days_0_30 = 30.00
    // - 31 days:  40.00 (31-60)
    // - 60 days:  50.00 (31-60) -> days_31_60 = 90.00
    // - 61 days:  60.00 (61-90)
    // - 90 days:  70.00 (61-90) -> days_61_90 = 130.00
    // - 91 days:  80.00 (90+)   -> days_90_plus = 80.00
    // Total outstanding = 330.00 -> balance = 330.00.
    let aging_id =
        create_customer(&app, &cookie, "Aging Debtor", Some("30-11111111-9"), None).await;
    let bucket_cases = [
        ("1.00", "10.00", 0_i32),
        ("2.00", "20.00", 30),
        ("4.00", "40.00", 31),
        ("5.00", "50.00", 60),
        ("6.00", "60.00", 61),
        ("7.00", "70.00", 90),
        ("8.00", "80.00", 91),
    ];
    for (qty, total, days_ago) in bucket_cases {
        let (sale_id, _) =
            complete_on_account_sale(&app, &cookie, aging_id, product_id, qty, total, None).await;
        if days_ago > 0 {
            backdate_completed_sale(&pool, sale_id, days_ago).await;
        }
    }

    // Customer 3: balance == 0 BUT available_credit == 100.00 != 0 -> MUST be included!
    let zero_bal_u_id = create_customer(&app, &cookie, "Offsetting Position", None, None).await;
    let (offset_sale, _) = complete_on_account_sale(
        &app,
        &cookie,
        zero_bal_u_id,
        product_id,
        "10.00",
        "100.00",
        None,
    )
    .await;
    backdate_completed_sale(&pool, offset_sale, 45).await;
    let (st, _) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{zero_bal_u_id}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "40.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Customer 4: pure available credit (balance = -45.00, available_credit = 45.00) -> MUST be included!
    let credit_only_id = create_customer(&app, &cookie, "Advance Credit", None, None).await;
    let (st, _) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{credit_only_id}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "45.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Query receivables
    let (status, body) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "receivables: {body}");

    let items = body["items"].as_array().expect("items array");
    assert_eq!(items.len(), 3, "settled customer must be excluded: {body}");

    // Ordered by balance DESC: Aging Debtor (330.00), Partial Position (60.00), Advance Credit (-45.00)
    assert_eq!(items[0]["customer_id"], aging_id.to_string());
    assert_eq!(items[0]["customer_name"], "Aging Debtor");
    assert_eq!(items[0]["tax_id"], "30-11111111-9");
    assert_eq!(items[0]["is_active"], true);
    assert_eq!(items[0]["balance"], "330.00");
    assert_eq!(items[0]["available_credit"], "0.00");
    assert_eq!(items[0]["outstanding_total"], "330.00");
    assert_eq!(items[0]["aging"]["days_0_30"], "30.00");
    assert_eq!(items[0]["aging"]["days_31_60"], "90.00");
    assert_eq!(items[0]["aging"]["days_61_90"], "130.00");
    assert_eq!(items[0]["aging"]["days_90_plus"], "80.00");

    assert_eq!(items[1]["customer_id"], zero_bal_u_id.to_string());
    assert_eq!(items[1]["balance"], "60.00");
    assert_eq!(items[1]["available_credit"], "0.00");
    assert_eq!(items[1]["outstanding_total"], "60.00");
    assert_eq!(items[1]["aging"]["days_0_30"], "0.00");
    assert_eq!(items[1]["aging"]["days_31_60"], "60.00");
    assert_eq!(items[1]["aging"]["days_61_90"], "0.00");
    assert_eq!(items[1]["aging"]["days_90_plus"], "0.00");

    assert_eq!(items[2]["customer_id"], credit_only_id.to_string());
    assert_eq!(items[2]["balance"], "-45.00");
    assert_eq!(items[2]["available_credit"], "45.00");
    assert_eq!(items[2]["outstanding_total"], "0.00");
    assert_eq!(items[2]["aging"]["days_0_30"], "0.00");
    assert_eq!(items[2]["aging"]["days_31_60"], "0.00");
    assert_eq!(items[2]["aging"]["days_61_90"], "0.00");
    assert_eq!(items[2]["aging"]["days_90_plus"], "0.00");

    // Portfolio totals match sum across items.
    assert_eq!(body["total_balance"], "345.00");
    assert_eq!(body["total_available_credit"], "45.00");
    assert_eq!(body["total_outstanding"], "390.00");
    assert_eq!(body["aging"]["days_0_30"], "30.00");
    assert_eq!(body["aging"]["days_31_60"], "150.00");
    assert_eq!(body["aging"]["days_61_90"], "130.00");
    assert_eq!(body["aging"]["days_90_plus"], "80.00");

    // Invariant holds at portfolio level too: balance + available_credit == outstanding.
    let total_balance = parse_dec(&body["total_balance"]);
    let total_u = parse_dec(&body["total_available_credit"]);
    let total_out = parse_dec(&body["total_outstanding"]);
    assert_eq!(total_balance + total_u, total_out);
    assert_eq!(
        parse_dec(&body["aging"]["days_0_30"])
            + parse_dec(&body["aging"]["days_31_60"])
            + parse_dec(&body["aging"]["days_61_90"])
            + parse_dec(&body["aging"]["days_90_plus"]),
        total_out
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn receivables_windows_items_and_keeps_the_portfolio_totals(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    for (name, amount) in [("First Debtor", "10.00"), ("Second Debtor", "20.00")] {
        let customer_id = create_customer(&app, &cookie, name, None, None).await;
        let (status, body) = send(
            &app,
            "POST",
            &format!("/api/v1/customers/{customer_id}/receipts"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
                "note": "advance",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "receipt: {body}");
    }

    let (status, full) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "full report: {full}");
    assert_eq!(full["items"].as_array().unwrap().len(), 2);
    assert_eq!(full["items_total"], 2);

    // One page of items, totals over the whole report.
    let (status, page) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?limit=1",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "windowed report: {page}");
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items_total"], 2);
    assert_eq!(page["total_balance"], full["total_balance"]);
    assert_eq!(
        page["total_available_credit"],
        full["total_available_credit"]
    );
    assert_eq!(page["total_outstanding"], full["total_outstanding"]);
    assert_eq!(page["aging"], full["aging"]);

    // Past the end: no items, and the totals still describe the report.
    let (status, beyond) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?limit=1&offset=5",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "past the end: {beyond}");
    assert_eq!(beyond["items"].as_array().unwrap().len(), 0);
    assert_eq!(beyond["items_total"], 2);
    assert_eq!(beyond["total_balance"], full["total_balance"]);
}

/// The report box folds accents and accepts the words in any order.
#[sqlx::test(migrations = "./migrations")]
async fn receivables_search_folds_accents_and_ignores_word_order(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    for (name, amount) in [("Azúcar Chango", "10.00"), ("Azucar Norte", "20.00")] {
        let customer_id = create_customer(&app, &cookie, name, None, None).await;
        let (status, body) = send(
            &app,
            "POST",
            &format!("/api/v1/customers/{customer_id}/receipts"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
                "note": "advance",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "receipt {name}: {body}");
    }

    let (status, by_accent) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?search=azucar",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "accent search: {by_accent}");
    assert_eq!(by_accent["items_total"], 2);

    let (status, by_order) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?search=chango%20azucar",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "word order: {by_order}");
    assert_eq!(by_order["items_total"], 1);
    assert_eq!(by_order["items"][0]["customer_name"], "Azúcar Chango");
}

/// The report box searches the whole portfolio on the server: a name or a
/// document fragment typed at the counter must find a customer who is not on
/// the loaded page, and the totals must describe what was found.
#[sqlx::test(migrations = "./migrations")]
async fn receivables_search_matches_name_or_tax_id_case_insensitively(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    for (name, tax_id, amount) in [
        ("South Depot", Some("30-11111111-1"), "10.00"),
        ("North Depot", Some("30-22222222-2"), "20.00"),
        ("Bakery", None, "40.00"),
    ] {
        let customer_id = create_customer(&app, &cookie, name, tax_id, None).await;
        let (status, body) = send(
            &app,
            "POST",
            &format!("/api/v1/customers/{customer_id}/receipts"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
                "note": "advance",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "receipt {name}: {body}");
    }

    let (status, named) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?search=depot",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "search by name: {named}");
    assert_eq!(named["items"].as_array().unwrap().len(), 2);
    assert_eq!(named["items_total"], 2);
    assert_eq!(named["total_balance"], "-30.00");

    let (status, shouted) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?search=DEPOT",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "case-insensitive: {shouted}");
    assert_eq!(shouted["items_total"], 2);

    let (status, by_document) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?search=22222222",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "search by tax id: {by_document}");
    assert_eq!(by_document["items_total"], 1);
    assert_eq!(by_document["items"][0]["customer_name"], "North Depot");
    assert_eq!(by_document["total_balance"], "-20.00");

    // The window slides inside the matching set, never inside the portfolio.
    let (status, second) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?search=depot&limit=1&offset=1",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "windowed search: {second}");
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert_eq!(second["items"][0]["customer_name"], "North Depot");
    assert_eq!(second["items_total"], 2);
    assert_eq!(second["total_balance"], "-30.00");

    // A blank box is no search at all.
    let (status, blank) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?search=%20%20",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "blank search: {blank}");
    assert_eq!(blank["items_total"], 3);
    assert_eq!(blank["total_balance"], "-70.00");

    // Nothing matches: no rows and zeroed totals, never the portfolio sums.
    for query in ["", "&offset=5"] {
        let (status, empty) = send(
            &app,
            "GET",
            &format!("/api/v1/accounts/receivables?search=nowhere{query}"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "empty search ({query}): {empty}");
        assert_eq!(empty["items"].as_array().unwrap().len(), 0);
        assert_eq!(empty["items_total"], 0);
        assert_eq!(empty["total_balance"], "0.00");
        assert_eq!(empty["total_outstanding"], "0.00");
    }
}

/// `%` and `_` typed into the report box are text, not LIKE wildcards: the
/// escaping happens once, in the shared search helper.
#[sqlx::test(migrations = "./migrations")]
async fn receivables_search_escapes_like_metacharacters(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    for (name, amount) in [
        ("Nortx Depot", "20.00"),
        ("Half_Off Mill", "10.00"),
        ("HalfxOff Mill", "40.00"),
    ] {
        let customer_id = create_customer(&app, &cookie, name, None, None).await;
        let (status, body) = send(
            &app,
            "POST",
            &format!("/api/v1/customers/{customer_id}/receipts"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
                "note": "advance",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "receipt {name}: {body}");
    }

    // A raw `%` would match "Nortx Depot"; escaped, it matches nothing.
    let (status, wildcard) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?search=Nort%25",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "percent search: {wildcard}");
    assert_eq!(wildcard["items_total"], 0);
    assert_eq!(wildcard["total_balance"], "0.00");

    // A raw `_` would match both Mill rows; escaped, it matches the underscore.
    let (status, underscore) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?search=Half_Off",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "underscore search: {underscore}");
    assert_eq!(underscore["items_total"], 1);
    assert_eq!(underscore["items"][0]["customer_name"], "Half_Off Mill");
}

/// Two equal balances: the name decides, and it must decide the way the
/// counter reads it. Byte order would file `Banana` before `apple`.
#[sqlx::test(migrations = "./migrations")]
async fn receivables_orders_equal_balances_case_insensitively_by_name(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    for name in ["Banana", "apple"] {
        let customer_id = create_customer(&app, &cookie, name, None, None).await;
        let (status, body) = send(
            &app,
            "POST",
            &format!("/api/v1/customers/{customer_id}/receipts"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": "100.00",
                "allocations": [],
                "note": "advance",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "receipt: {body}");
    }

    let (status, page) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "receivables: {page}");
    let names: Vec<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["customer_name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["apple", "Banana"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn receivables_handles_empty_window_and_portfolio_totals_above_single_column_cap(
    pool: PgPool,
) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    // Empty report with a window at offset 0 returns zeroes cleanly.
    let (status, empty) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?limit=10",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "empty report: {empty}");
    assert_eq!(empty["items"].as_array().unwrap().len(), 0);
    assert_eq!(empty["items_total"], 0);
    assert_eq!(empty["total_balance"], "0.00");

    // Two customers each within numeric(14, 2) whose combined portfolio balance
    // exceeds numeric(14, 2) (1.2e12 > 9.99e11) must not overflow SQL casts.
    for name in ["Whale One", "Whale Two"] {
        let customer_id = create_customer(&app, &cookie, name, None, None).await;
        let (status, body) = send(
            &app,
            "POST",
            &format!("/api/v1/customers/{customer_id}/receipts"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": "600000000000.00",
                "allocations": [],
                "note": "advance",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "receipt: {body}");
    }

    let (status, page) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?limit=1",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "large portfolio page: {page}");
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items_total"], 2);
    assert_eq!(page["total_balance"], "-1200000000000.00");
    assert_eq!(page["total_available_credit"], "1200000000000.00");

    let (status, beyond) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?limit=1&offset=5",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "large portfolio past end: {beyond}");
    assert_eq!(beyond["items"].as_array().unwrap().len(), 0);
    assert_eq!(beyond["items_total"], 2);
    assert_eq!(beyond["total_balance"], "-1200000000000.00");
}

#[sqlx::test(migrations = "./migrations")]
async fn receivables_defaults_to_50_items_per_page(pool: PgPool) {
    let (owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    for i in 0..51 {
        let customer_id = Uuid::now_v7();
        let wallet_account_id: Uuid =
            sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
                .bind(wallet_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        let mut tx = pool.begin().await.unwrap();
        let customer_account = organox::ledger::repository::create_account(
            &mut tx,
            organox::ledger::model::LedgerAccountKind::CustomerAr,
        )
        .await
        .unwrap();
        sqlx::query("INSERT INTO customers (id, ledger_account_id, name) VALUES ($1, $2, $3)")
            .bind(customer_id)
            .bind(customer_account)
            .bind(format!("Debtor {i:02}"))
            .execute(&mut *tx)
            .await
            .unwrap();
        let lock = organox::customer_accounts::repository::lock_customer(&mut tx, customer_id)
            .await
            .unwrap();
        organox::customer_accounts::repository::record_receipt(
            &mut tx,
            &lock,
            organox::customer_accounts::repository::NewReceipt {
                wallet_id,
                wallet_account_id,
                payment_method_id: method_id,
                amount: rust_decimal_macros::dec!(10.00),
                reference_number: None,
                note: Some("advance"),
                created_by: owner_id,
                idempotency_key: None,
                idempotency_hash: None,
                allocations: &[],
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    // Omitting limit returns the default 50 items while totals span all 51.
    let (status, page1) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "default receivables: {page1}");
    assert_eq!(page1["items"].as_array().unwrap().len(), 50);
    assert_eq!(page1["items_total"], 51);
    assert_eq!(page1["total_balance"], "-510.00");

    let (status, page2) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?offset=50",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "second receivables page: {page2}");
    assert_eq!(page2["items"].as_array().unwrap().len(), 1);
    assert_eq!(page2["items_total"], 51);
    assert_eq!(page2["total_balance"], "-510.00");
}

// =========================================================================
// 4. GET /customers & GET /customers/{id} — balance, available_credit, limit
// =========================================================================

#[sqlx::test(migrations = "./migrations")]
async fn customers_read_endpoints_expose_balance_available_credit_and_credit_limit(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    let product_id = create_product_with_stock(&app, &cookie, "SKU-C", "100.00", "10.00").await;

    let alice_id = create_customer(
        &app,
        &cookie,
        "Alice",
        Some("20-10000000-1"),
        Some("500.00"),
    )
    .await;
    let bob_id = create_customer(&app, &cookie, "Bob", Some("20-20000000-2"), None).await;

    // Fresh customer defaults: 0.00 / 0.00 / credit_limit as set.
    let (status, fresh) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{bob_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fresh["balance"], "0.00");
    assert_eq!(fresh["available_credit"], "0.00");
    assert!(fresh["credit_limit"].is_null());

    // Alice: 100 on account, plus 140 receipt (explicit 40 + FIFO 60 closes sale, 40 surplus):
    // balance = 100 - 140 = -40.00, available_credit = 40.00.
    // Refund 25.00 credit -> balance = -15.00, available_credit = 15.00!
    let (sale_id, _) =
        complete_on_account_sale(&app, &cookie, alice_id, product_id, "1.00", "100.00", None).await;
    let (st, _) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{alice_id}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "140.00",
            "allocations": [{ "sale_id": sale_id, "amount": "40.00" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{alice_id}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "25.00",
            "note": "Partial refund",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Check GET /customers/{id}
    let (status, alice) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{alice_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(alice["balance"], "-15.00");
    assert_eq!(alice["available_credit"], "15.00");
    assert_eq!(alice["credit_limit"], "500.00");

    // Check GET /customers list (pagination + search + derived columns)
    let (status, list) = send(
        &app,
        "GET",
        "/api/v1/customers?limit=10&offset=0",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["total"], 2);
    let items = list["items"].as_array().expect("items");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["name"], "Alice");
    assert_eq!(items[0]["balance"], "-15.00");
    assert_eq!(items[0]["available_credit"], "15.00");
    assert_eq!(items[0]["credit_limit"], "500.00");
    assert_eq!(items[1]["name"], "Bob");
    assert_eq!(items[1]["balance"], "0.00");
    assert_eq!(items[1]["available_credit"], "0.00");
    assert!(items[1]["credit_limit"].is_null());

    // Empty page past offset still reports true total (existing behavior holds).
    let (status, empty_page) = send(
        &app,
        "GET",
        "/api/v1/customers?limit=10&offset=50",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty_page["items"].as_array().unwrap().len(), 0);
    assert_eq!(empty_page["total"], 2);
    assert_eq!(parse_dec(&alice["available_credit"]), dec!(15.00));
}

#[sqlx::test(migrations = "./migrations")]
async fn statement_and_receivables_cover_credit_refunds_partial_aging_empty_and_inactive_history(
    pool: PgPool,
) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    // Empty portfolio returns 200 with zeroed totals and buckets.
    let (status, empty_rec) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty_rec["items"].as_array().unwrap().len(), 0);
    assert_eq!(empty_rec["total_balance"], "0.00");
    assert_eq!(empty_rec["total_available_credit"], "0.00");
    assert_eq!(empty_rec["total_outstanding"], "0.00");
    assert_eq!(empty_rec["aging"]["days_0_30"], "0.00");
    assert_eq!(empty_rec["aging"]["days_90_plus"], "0.00");

    let product_id = create_product_with_stock(&app, &cookie, "SKU-E", "50.00", "20.00").await;

    // Customer A: receives 100.00 credit, refunds 100.00, then is deactivated ->
    // historical statement still readable with credit_refund entry (+100.00) and balance 0.00.
    let hist_id = create_customer(&app, &cookie, "Historical Co", None, None).await;
    let (st, _) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{hist_id}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "100.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{hist_id}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "100.00",
            "note": "Full refund before closing account",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{hist_id}/deactivate"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, hist_stmt) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{hist_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hist_stmt["balance"], "0.00");
    let entries = hist_stmt["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["kind"], "receipt");
    assert_eq!(entries[0]["amount"], "-100.00");
    assert_eq!(entries[0]["running_balance"], "-100.00");
    assert_eq!(entries[1]["kind"], "credit_refund");
    assert_eq!(entries[1]["amount"], "100.00");
    assert_eq!(entries[1]["running_balance"], "0.00");

    // limit=0 clamps to 1 rather than returning empty or failing.
    let (st, clamped) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{hist_id}/receipts?limit=0"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(clamped.as_array().unwrap().len(), 1);

    // Customer B: 200.00 sale completed 75 days ago, 50.00 credited + 30.00 allocated ->
    // aging bucket 61-90 must hold only the 120.00 remaining outstanding, not 200.00.
    let partial_id = create_customer(&app, &cookie, "Partial Aging", None, None).await;
    let (sale_id, _) = complete_on_account_sale(
        &app, &cookie, partial_id, product_id, "4.00", "200.00", None,
    )
    .await;
    backdate_completed_sale(&pool, sale_id, 75).await;
    let (st, _) = send(
        &app,
        "POST",
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&cookie),
        Some(json!({
            "reason": "Returned 1 unit",
            "items": [{ "product_id": product_id, "quantity": "1.00" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{partial_id}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "30.00",
            "allocations": [{ "sale_id": sale_id, "amount": "30.00" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, rec) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let items = rec["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["customer_id"], partial_id.to_string());
    assert_eq!(items[0]["balance"], "120.00");
    assert_eq!(items[0]["outstanding_total"], "120.00");
    assert_eq!(items[0]["aging"]["days_61_90"], "120.00");
}

/// A search term is trimmed, bounded and stripped of control characters before
/// it reaches SQL, so an over-long box or a percent-decoded NUL is an empty or
/// short pattern instead of a failing bind.
#[sqlx::test(migrations = "./migrations")]
async fn receivables_search_normalizes_long_and_control_character_terms(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    for (name, amount) in [("Long Term Co", "10.00"), ("NulCo", "20.00")] {
        let customer_id = create_customer(&app, &cookie, name, None, None).await;
        let (status, body) = send(
            &app,
            "POST",
            &format!("/api/v1/customers/{customer_id}/receipts"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
                "note": "advance",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "receipt {name}: {body}");
    }

    // 500 characters is longer than any name; it is cut, not rejected.
    let long = format!("{}LongTerm", "x".repeat(500));
    let (status, bounded) = send(
        &app,
        "GET",
        &format!("/api/v1/accounts/receivables?search={long}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "long search: {bounded}");
    assert_eq!(bounded["items_total"], 0);

    // A percent-decoded NUL cannot be bound as text; dropping it keeps the
    // request an answer instead of a 500.
    let (status, nul) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables?search=Nul%00Co",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "nul search: {nul}");
    assert_eq!(nul["items_total"], 1);
    assert_eq!(nul["items"][0]["customer_name"], "NulCo");
}

/// Customer account statements, open sales, receipt logs, and receipt detail
/// expose document numbers (`sales.doc_number`, `credit_notes.doc_number`, and
/// `payments.doc_number`) alongside `operational_payment_id` and
/// `reference_number`.
#[sqlx::test(migrations = "./migrations")]
async fn customer_account_statement_open_sales_and_receipts_expose_doc_numbers(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    let product_id = create_product_with_stock(&app, &cookie, "SKU-DOC", "25.00", "20.00").await;
    let customer_id = create_customer(&app, &cookie, "Doc Number Customer", None, None).await;

    // Complete a sale of 4 * 25.00 = 100.00 with 20.00 paid upfront and 80.00 on account.
    let (sale_id, completed) = complete_on_account_sale(
        &app,
        &cookie,
        customer_id,
        product_id,
        "4",
        "80.00",
        Some((method_id, "20.00")),
    )
    .await;
    let sale_doc_number = completed["doc_number"].as_i64().expect("sale doc_number");
    assert_eq!(sale_doc_number, 1);
    let upfront_payment_id = completed["payment_id"]
        .as_str()
        .expect("upfront payment_id")
        .to_string();
    let upfront_payment_doc_number = completed["payment_doc_number"]
        .as_i64()
        .expect("upfront payment_doc_number");
    assert_eq!(upfront_payment_doc_number, 1);

    // Issue a partial credit note returning 1 unit (25.00 cancelled from open debt).
    let (status, note) = send(
        &app,
        "POST",
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&cookie),
        Some(json!({
            "reason": "Partial return",
            "items": [{ "product_id": product_id, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "credit note: {note}");
    let cn_doc_number = note["doc_number"].as_i64().expect("credit note doc_number");
    assert_eq!(cn_doc_number, 1);

    // Record a drawer receipt of 75.00: settles the remaining 55.00 open on the sale
    // and leaves 20.00 as available credit.
    let (status, receipt) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "75.00",
            "allocations": [{ "sale_id": sale_id, "amount": "55.00" }],
            "reference_number": "DRAWER-REF-1",
            "note": "settle sale + advance",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "receipt: {receipt}");
    let receipt_id = receipt["receipt_id"].as_str().expect("receipt_id");
    let receipt_op_id = receipt["operational_payment_id"]
        .as_str()
        .expect("receipt operational_payment_id");
    let receipt_doc_number = receipt["doc_number"].as_i64().expect("receipt doc_number");
    assert_eq!(receipt_doc_number, 2);
    assert_eq!(receipt["reference_number"], "DRAWER-REF-1");

    // Issue a credit refund of 10.00 from the 20.00 available credit.
    let (status, refund) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{customer_id}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "10.00",
            "note": "partial refund",
            "reference_number": "REFUND-REF-1",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "credit refund: {refund}");
    let refund_op_id = refund["operational_payment_id"]
        .as_str()
        .expect("refund operational_payment_id");
    let refund_doc_number = refund["doc_number"].as_i64().expect("refund doc_number");
    assert_eq!(refund_doc_number, 3);
    assert_eq!(refund["reference_number"], "REFUND-REF-1");

    // Verify statement in both `oldest_first` and `newest_first` orders.
    for order in ["oldest_first", "newest_first"] {
        let (status, stmt) = send(
            &app,
            "GET",
            &format!("/api/v1/customers/{customer_id}/account?order={order}"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "statement ({order}): {stmt}");

        let entries = stmt["entries"].as_array().expect("entries");
        assert_eq!(entries.len(), 5, "entries ({order}): {stmt}");

        let sale_charge = entries
            .iter()
            .find(|e| e["kind"] == "sale_charge")
            .expect("sale_charge entry");
        assert_eq!(sale_charge["doc_number"], sale_doc_number);
        assert_eq!(sale_charge["operational_payment_id"], Value::Null);
        assert_eq!(sale_charge["reference_number"], Value::Null);

        let credit_note_entry = entries
            .iter()
            .find(|e| e["kind"] == "credit_note")
            .expect("credit_note entry");
        assert_eq!(credit_note_entry["doc_number"], cn_doc_number);
        assert_eq!(credit_note_entry["operational_payment_id"], Value::Null);
        assert_eq!(credit_note_entry["reference_number"], Value::Null);

        let receipt_entries: Vec<&Value> =
            entries.iter().filter(|e| e["kind"] == "receipt").collect();
        assert_eq!(receipt_entries.len(), 2);

        let upfront_entry = receipt_entries
            .iter()
            .find(|e| e["sale_id"] == sale_id.to_string())
            .expect("upfront receipt entry");
        assert_eq!(upfront_entry["doc_number"], upfront_payment_doc_number);
        assert_eq!(upfront_entry["operational_payment_id"], upfront_payment_id);
        assert_eq!(upfront_entry["reference_number"], Value::Null);

        let drawer_entry = receipt_entries
            .iter()
            .find(|e| e["id"] == receipt_id)
            .expect("drawer receipt entry");
        assert_eq!(drawer_entry["doc_number"], receipt_doc_number);
        assert_eq!(drawer_entry["operational_payment_id"], receipt_op_id);
        assert_eq!(drawer_entry["reference_number"], "DRAWER-REF-1");

        let refund_entry = entries
            .iter()
            .find(|e| e["kind"] == "credit_refund")
            .expect("credit_refund entry");
        assert_eq!(refund_entry["doc_number"], refund_doc_number);
        assert_eq!(refund_entry["operational_payment_id"], refund_op_id);
        assert_eq!(refund_entry["reference_number"], "REFUND-REF-1");
    }

    // Verify receipt log list and single-receipt lookup expose operational payment metadata.
    let (status, receipts_list) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "receipts list: {receipts_list}");
    assert_eq!(receipts_list[0]["receipt_id"], receipt_id);
    assert_eq!(receipts_list[0]["operational_payment_id"], receipt_op_id);
    assert_eq!(receipts_list[0]["doc_number"], receipt_doc_number);
    assert_eq!(receipts_list[0]["reference_number"], "DRAWER-REF-1");
    assert_eq!(
        receipts_list[0]["allocations"][0]["sale_doc_number"],
        sale_doc_number
    );

    let (status, single_receipt) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/receipts/{receipt_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "single receipt: {single_receipt}");
    assert_eq!(single_receipt["receipt_id"], receipt_id);
    assert_eq!(single_receipt["operational_payment_id"], receipt_op_id);
    assert_eq!(single_receipt["doc_number"], receipt_doc_number);
    assert_eq!(single_receipt["reference_number"], "DRAWER-REF-1");
    assert_eq!(
        single_receipt["allocations"][0]["sale_doc_number"],
        sale_doc_number
    );
}

/// Legacy baseline receipts and credit refunds stored in `journal_entries`
/// without a `payments` header remain fully readable on account statements,
/// receipt logs, and receipt detail with `null` payment metadata.
#[sqlx::test(migrations = "./migrations")]
async fn baseline_receipt_and_credit_refund_without_payments_header_read_cleanly(pool: PgPool) {
    let (owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let customer_id = create_customer(&app, &cookie, "Baseline Read Customer", None, None).await;
    let customer_acct: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM customers WHERE id = $1")
            .bind(customer_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let wallet_acct: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(&pool)
            .await
            .unwrap();

    // 1. Insert a baseline receipt directly into the ledger without a `payments` row.
    let rcpt_cash = organox::ledger::NewJournalLine::debit(
        wallet_acct,
        organox::ledger::JournalLineKind::CashLeg,
        dec!(50.00),
    )
    .with_payment_method(Some(method_id));
    let rcpt_ar = organox::ledger::NewJournalLine::credit(
        customer_acct,
        organox::ledger::JournalLineKind::Payment,
        dec!(50.00),
    )
    .with_counterpart(rcpt_cash.id);
    let rcpt_line_id = rcpt_ar.id;

    let mut tx = pool.begin().await.unwrap();
    organox::ledger::post_entry(
        &mut tx,
        organox::ledger::NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: organox::ledger::JournalEntryType::Receipt,
            source: organox::ledger::JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("baseline receipt"),
            created_by: owner_id,
            lines: vec![rcpt_cash, rcpt_ar],
        },
    )
    .await
    .unwrap();

    // 2. Insert a baseline credit refund directly into the ledger without a `payments` row.
    let ref_cash = organox::ledger::NewJournalLine::credit(
        wallet_acct,
        organox::ledger::JournalLineKind::CashLeg,
        dec!(20.00),
    )
    .with_payment_method(Some(method_id));
    let ref_ar = organox::ledger::NewJournalLine::debit(
        customer_acct,
        organox::ledger::JournalLineKind::CreditRefund,
        dec!(20.00),
    )
    .with_counterpart(ref_cash.id);
    let ref_line_id = ref_ar.id;

    organox::ledger::post_entry(
        &mut tx,
        organox::ledger::NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: organox::ledger::JournalEntryType::CreditRefund,
            source: organox::ledger::JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("baseline refund"),
            created_by: owner_id,
            lines: vec![ref_cash, ref_ar],
        },
    )
    .await
    .unwrap();
    organox::ledger::insert_allocations(
        &mut tx,
        &[organox::ledger::NewAllocation {
            source_line_id: rcpt_line_id,
            target_line_id: ref_line_id,
            amount: dec!(20.00),
        }],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Statement reads both baseline lines cleanly in both orders.
    for order in ["oldest_first", "newest_first"] {
        let (status, stmt) = send(
            &app,
            "GET",
            &format!("/api/v1/customers/{customer_id}/account?order={order}"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "baseline statement ({order}): {stmt}"
        );
        let entries = stmt["entries"].as_array().expect("entries");
        assert_eq!(entries.len(), 2);
        for entry in entries {
            assert_eq!(entry["doc_number"], Value::Null);
            assert_eq!(entry["operational_payment_id"], Value::Null);
            assert_eq!(entry["reference_number"], Value::Null);
        }
    }

    // Receipt list and detail read the baseline receipt cleanly with null payment fields.
    let (status, list) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "baseline list: {list}");
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["receipt_id"], rcpt_line_id.to_string());
    assert_eq!(list[0]["operational_payment_id"], Value::Null);
    assert_eq!(list[0]["doc_number"], Value::Null);
    assert_eq!(list[0]["reference_number"], Value::Null);

    let (status, detail) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/receipts/{rcpt_line_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "baseline detail: {detail}");
    assert_eq!(detail["receipt_id"], rcpt_line_id.to_string());
    assert_eq!(detail["operational_payment_id"], Value::Null);
    assert_eq!(detail["doc_number"], Value::Null);
    assert_eq!(detail["reference_number"], Value::Null);
}

// =========================================================================
// Unpaid sale price-update pending previews and debit-note statement rows
// =========================================================================

#[sqlx::test(migrations = "./migrations")]
async fn account_statement_exposes_live_pending_price_updates_and_debit_note_rows(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let product_id = create_product_with_stock(&app, &cookie, "SKU-P", "100.00", "10.00").await;
    let customer_id =
        create_customer(&app, &cookie, "Pending Co", Some("30-12345678-1"), None).await;
    let (sale_id, completed) =
        complete_on_account_sale(&app, &cookie, customer_id, product_id, "2", "200.00", None).await;
    let sale_doc_number = completed["doc_number"].as_i64().expect("sale doc number");
    sqlx::query("UPDATE products SET price = 120.00 WHERE id = $1")
        .bind(product_id)
        .execute(&pool)
        .await
        .expect("price increase");

    // Disabled by default: cheap empty preview on the account response.
    let (status, disabled) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "disabled account: {disabled}");
    assert_eq!(disabled["pending_price_update_total"], "0.00");
    assert_eq!(
        disabled["pending_price_updates"].as_array().unwrap().len(),
        0
    );

    let (status, settings) = send(
        &app,
        "PATCH",
        "/api/v1/settings",
        Some(&cookie),
        Some(json!({
            "unpaid_sale_price_update_enabled": true,
            "unpaid_sale_price_update_timing": "immediately",
            "unpaid_sale_price_update_direction": "up_only",
            "unpaid_sale_price_update_allow_waive": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "enable price updates: {settings}");

    let (status, account) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "enabled account: {account}");
    assert_eq!(account["pending_price_update_total"], "40.00");
    let pending = account["pending_price_updates"].as_array().unwrap();
    assert_eq!(pending.len(), 1, "pending preview: {account}");
    let sale_preview = &pending[0];
    assert_eq!(sale_preview["sale_id"], sale_id.to_string());
    assert_eq!(sale_preview["sale_doc_number"], sale_doc_number);
    assert_eq!(sale_preview["open_outstanding"], "200.00");
    assert_eq!(sale_preview["unpaid_ratio"], "1.000000");
    assert_eq!(sale_preview["baseline_basket_total"], "200.00");
    assert_eq!(sale_preview["new_basket_total"], "240.00");
    assert_eq!(sale_preview["delta_total"], "40.00");
    assert_eq!(sale_preview["updated_outstanding"], "240.00");
    let items = sale_preview["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["product_name"], "Item SKU-P");
    assert_eq!(items[0]["sku"], "SKU-P");
    assert_eq!(items[0]["unit_code"], "unit");
    assert_eq!(items[0]["net_quantity"], "2");
    assert_eq!(items[0]["previous_unit_price"], "100.00");
    assert_eq!(items[0]["new_unit_price"], "120.00");
    assert_eq!(items[0]["delta_amount"], "40.00");

    // Emit the debit note manually and verify the statement row and balances.
    let (status, emitted) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{customer_id}/debit-notes"),
        Some(&cookie),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "emit DN: {emitted}");
    let dn = &emitted["debit_notes"][0];
    let dn_id = dn["id"].as_str().expect("dn id");
    let dn_doc_number = dn["doc_number"].as_i64().expect("dn doc number");

    let (status, with_dn) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "account with DN: {with_dn}");
    assert_eq!(with_dn["balance"], "240.00");
    assert_eq!(with_dn["outstanding_total"], "240.00");
    assert_eq!(with_dn["pending_price_update_total"], "0.00");
    assert_eq!(
        with_dn["pending_price_updates"].as_array().unwrap().len(),
        0
    );

    let entries = with_dn["entries"].as_array().unwrap();
    let dn_entry = entries
        .iter()
        .find(|entry| entry["kind"] == "debit_note")
        .expect("debit_note statement row");
    assert_eq!(dn_entry["amount"], "40.00");
    assert_eq!(dn_entry["debit_note_id"], dn_id);
    assert_eq!(dn_entry["debit_note_doc_number"], dn_doc_number);
    assert_eq!(dn_entry["doc_number"], dn_doc_number);
    assert_eq!(dn_entry["sale_id"], sale_id.to_string());
    assert_eq!(dn_entry["sale_doc_number"], sale_doc_number);
    assert_eq!(dn_entry["is_reversed"], false);
    assert_eq!(dn_entry["reverses_entry_id"], Value::Null);

    let open = with_dn["outstanding_sales"].as_array().unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["charged"], "240.00");
    assert_eq!(open[0]["cancelled"], "0.00");
    assert_eq!(open[0]["allocated"], "0.00");
    assert_eq!(open[0]["outstanding"], "240.00");

    // Receivables aging reflects the debit-note charge on the open sale.
    let (status, receivables) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "receivables: {receivables}");
    let row = receivables["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["customer_id"] == customer_id.to_string())
        .expect("customer in receivables");
    assert_eq!(row["outstanding_total"], "240.00");
    assert_eq!(row["aging"]["days_0_30"], "240.00");

    // Reversal marks the original debit-note row reversed and restores the preview.
    let (status, _reversed) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{customer_id}/debit-notes/{dn_id}/reverse"),
        Some(&cookie),
        Some(json!({ "reason": "Corrected price" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse DN");
    let (status, after_reversal) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "account after reversal: {after_reversal}"
    );
    assert_eq!(after_reversal["balance"], "200.00");
    assert_eq!(after_reversal["pending_price_update_total"], "40.00");
    let entries = after_reversal["entries"].as_array().unwrap();
    let reversed_dn = entries
        .iter()
        .find(|entry| entry["kind"] == "debit_note")
        .expect("original debit_note row");
    assert_eq!(reversed_dn["is_reversed"], true);
    assert!(reversed_dn["reversal_entry_id"].is_string());
    assert!(reversed_dn["reversed_at"].is_string());
    assert_eq!(reversed_dn["reversal_reason"], "Corrected price");
    let reversal_row = entries
        .iter()
        .find(|entry| entry["kind"] == "reversal")
        .expect("reversal row");
    assert_eq!(reversal_row["amount"], "-40.00");
    assert_eq!(reversal_row["debit_note_id"], dn_id);
}

#[sqlx::test(migrations = "./migrations")]
async fn account_statement_price_credit_rows_and_outstanding_include_decreases(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let product_id = create_product_with_stock(&app, &cookie, "SKU-DOWN", "100.00", "10.00").await;
    let customer_id = create_customer(&app, &cookie, "Decrease Co", None, None).await;
    let (sale_id, _) =
        complete_on_account_sale(&app, &cookie, customer_id, product_id, "2", "200.00", None).await;
    sqlx::query("UPDATE products SET price = 80.00 WHERE id = $1")
        .bind(product_id)
        .execute(&pool)
        .await
        .expect("price decrease");
    let (status, _settings) = send(
        &app,
        "PATCH",
        "/api/v1/settings",
        Some(&cookie),
        Some(json!({
            "unpaid_sale_price_update_enabled": true,
            "unpaid_sale_price_update_timing": "immediately",
            "unpaid_sale_price_update_direction": "both",
            "unpaid_sale_price_update_allow_waive": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, preview) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "downward preview: {preview}");
    assert_eq!(preview["pending_price_update_total"], "-40.00");
    assert_eq!(
        preview["pending_price_updates"][0]["updated_outstanding"],
        "160.00"
    );

    let (status, emitted) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{customer_id}/debit-notes"),
        Some(&cookie),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "downward DN: {emitted}");
    let dn = &emitted["debit_notes"][0];
    let dn_id = dn["id"].as_str().unwrap();
    let dn_doc_number = dn["doc_number"].as_i64().unwrap();

    let (status, account) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "account with price credit: {account}"
    );
    assert_eq!(account["balance"], "160.00");
    assert_eq!(account["outstanding_total"], "160.00");
    let entries = account["entries"].as_array().unwrap();
    let price_credit = entries
        .iter()
        .find(|entry| entry["kind"] == "price_credit")
        .expect("price_credit statement row");
    assert_eq!(price_credit["amount"], "-40.00");
    assert_eq!(price_credit["debit_note_id"], dn_id);
    assert_eq!(price_credit["debit_note_doc_number"], dn_doc_number);
    assert_eq!(price_credit["sale_id"], sale_id.to_string());
    assert!(price_credit["sale_doc_number"].is_i64());

    let open = account["outstanding_sales"].as_array().unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["charged"], "200.00");
    assert_eq!(open[0]["cancelled"], "40.00");
    assert_eq!(open[0]["outstanding"], "160.00");

    let (status, receivables) = send(
        &app,
        "GET",
        "/api/v1/accounts/receivables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "receivables: {receivables}");
    let row = receivables["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["customer_id"] == customer_id.to_string())
        .expect("customer in receivables");
    assert_eq!(row["outstanding_total"], "160.00");
    assert_eq!(row["aging"]["days_0_30"], "160.00");
}

// =========================================================================
// 4. GET /customers/{id}/unpaid-sales — unpaid sales with product detail
// =========================================================================

#[sqlx::test(migrations = "./migrations")]
async fn unpaid_sales_summary_lists_open_sales_with_product_items(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool).await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    // Unauthenticated and unknown-customer contracts.
    let missing = Uuid::now_v7();
    let missing_uri = format!("/api/v1/customers/{missing}/unpaid-sales");
    let (status, _) = send(&app, "GET", &missing_uri, None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "unauthenticated");
    let (status, _) = send(&app, "GET", &missing_uri, Some(&cookie), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "unknown customer");

    // A customer with no unpaid sales gets an empty summary.
    let empty_customer =
        create_customer(&app, &cookie, "No Debt Co", Some("30-10000000-1"), None).await;
    let (status, empty) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{empty_customer}/unpaid-sales"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "empty unpaid sales: {empty}");
    assert_eq!(empty["customer_id"], empty_customer.to_string());
    assert_eq!(empty["customer_name"], "No Debt Co");
    assert_eq!(empty["customer_tax_id"], "30-10000000-1");
    assert_eq!(empty["outstanding_total"], "0.00");
    assert_eq!(empty["sales"], json!([]));

    // A customer with a settled sale, a partially paid sale, and an unpaid sale.
    let customer_id = create_customer(&app, &cookie, "Debt Co", Some("30-20000000-2"), None).await;
    let product_a = create_product_with_stock(&app, &cookie, "SKU-A", "100.00", "50.00").await;
    let product_b = create_product_with_stock(&app, &cookie, "SKU-B", "50.00", "50.00").await;

    let (settled_sale, _) =
        complete_on_account_sale(&app, &cookie, customer_id, product_b, "1", "50.00", None).await;
    let (partial_sale, _) =
        complete_on_account_sale(&app, &cookie, customer_id, product_a, "2", "200.00", None).await;
    let (unpaid_sale, _) =
        complete_on_account_sale(&app, &cookie, customer_id, product_b, "3", "150.00", None).await;

    for (sale_id, amount, label) in [
        (settled_sale, "50.00", "settle sale"),
        (partial_sale, "75.00", "partially pay sale"),
    ] {
        let (status, body) = send(
            &app,
            "POST",
            &format!("/api/v1/customers/{customer_id}/receipts"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [{ "sale_id": sale_id, "amount": amount }],
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{label}: {body}");
    }

    let (status, summary) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{customer_id}/unpaid-sales"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "unpaid sales: {summary}");
    assert_eq!(summary["customer_id"], customer_id.to_string());
    assert_eq!(summary["customer_name"], "Debt Co");
    assert_eq!(summary["customer_tax_id"], "30-20000000-2");
    assert_eq!(summary["outstanding_total"], "275.00");

    let sales = summary["sales"].as_array().expect("sales array");
    assert_eq!(sales.len(), 2, "settled sale must be omitted: {summary}");
    assert!(
        sales
            .iter()
            .all(|sale| sale["sale_id"] != settled_sale.to_string()),
        "settled sale must not appear: {summary}"
    );

    // Oldest first: the partially paid sale was completed before the unpaid one.
    let first = &sales[0];
    assert_eq!(first["sale_id"], partial_sale.to_string());
    assert_eq!(first["charged"], "200.00");
    assert_eq!(first["cancelled"], "0.00");
    assert_eq!(first["allocated"], "75.00");
    assert_eq!(first["outstanding"], "125.00");
    let first_items = first["items"].as_array().expect("items array");
    assert_eq!(first_items.len(), 1);
    assert_eq!(first_items[0]["product_id"], product_a.to_string());
    assert_eq!(first_items[0]["product_name"], "Item SKU-A");
    assert_eq!(first_items[0]["product_sku"], "SKU-A");
    assert_eq!(first_items[0]["unit_code"], "unit");
    assert_eq!(first_items[0]["quantity"], "2");
    assert_eq!(first_items[0]["unit_price"], "100.00");
    assert_eq!(first_items[0]["subtotal"], "200.00");

    let second = &sales[1];
    assert_eq!(second["sale_id"], unpaid_sale.to_string());
    assert_eq!(second["charged"], "150.00");
    assert_eq!(second["cancelled"], "0.00");
    assert_eq!(second["allocated"], "0.00");
    assert_eq!(second["outstanding"], "150.00");
    let second_items = second["items"].as_array().expect("items array");
    assert_eq!(second_items.len(), 1);
    assert_eq!(second_items[0]["product_id"], product_b.to_string());
    assert_eq!(second_items[0]["product_name"], "Item SKU-B");
    assert_eq!(second_items[0]["product_sku"], "SKU-B");
    assert_eq!(second_items[0]["unit_code"], "unit");
    assert_eq!(second_items[0]["quantity"], "3");
    assert_eq!(second_items[0]["unit_price"], "50.00");
    assert_eq!(second_items[0]["subtotal"], "150.00");
}

#[sqlx::test(migrations = "./migrations")]
async fn unpaid_sales_summary_includes_active_debit_notes_and_excludes_reversed(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let product_id = create_product_with_stock(&app, &cookie, "SKU-DN", "100.00", "50.00").await;
    let active_customer = create_customer(&app, &cookie, "Active DN Co", None, None).await;
    let (active_sale, _) = complete_on_account_sale(
        &app,
        &cookie,
        active_customer,
        product_id,
        "2",
        "200.00",
        None,
    )
    .await;
    let reversed_customer = create_customer(&app, &cookie, "Reversed DN Co", None, None).await;
    let (reversed_sale, _) = complete_on_account_sale(
        &app,
        &cookie,
        reversed_customer,
        product_id,
        "2",
        "200.00",
        None,
    )
    .await;

    sqlx::query("UPDATE products SET price = 120.00 WHERE id = $1")
        .bind(product_id)
        .execute(&pool)
        .await
        .expect("price increase");

    let (status, _) = send(
        &app,
        "PATCH",
        "/api/v1/settings",
        Some(&cookie),
        Some(json!({
            "unpaid_sale_price_update_enabled": true,
            "unpaid_sale_price_update_timing": "immediately",
            "unpaid_sale_price_update_direction": "up_only",
            "unpaid_sale_price_update_allow_waive": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "enable price updates");

    let (status, active_emitted) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{active_customer}/debit-notes"),
        Some(&cookie),
        Some(json!({})),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "emit active DN: {active_emitted}"
    );
    let active_dn = &active_emitted["debit_notes"][0];
    let active_dn_id = active_dn["id"].as_str().expect("active DN id");
    let active_dn_doc_number = active_dn["doc_number"]
        .as_i64()
        .expect("active DN doc number");

    let (status, reversed_emitted) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{reversed_customer}/debit-notes"),
        Some(&cookie),
        Some(json!({})),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "emit reversed DN: {reversed_emitted}"
    );
    let reversed_dn_id = reversed_emitted["debit_notes"][0]["id"]
        .as_str()
        .expect("reversed DN id");
    let reversed_dn_doc_number = reversed_emitted["debit_notes"][0]["doc_number"]
        .as_i64()
        .expect("reversed DN doc number");

    let (status, active_summary) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{active_customer}/unpaid-sales"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "active unpaid sales: {active_summary}"
    );
    assert_eq!(active_summary["outstanding_total"], "240.00");
    let sale = active_summary["sales"]
        .as_array()
        .unwrap()
        .iter()
        .find(|sale| sale["sale_id"] == active_sale.to_string())
        .expect("active sale");
    assert_eq!(sale["charged"], "240.00");
    assert_eq!(sale["outstanding"], "240.00");
    let debit_notes = sale["debit_notes"]
        .as_array()
        .expect("active debit_notes array");
    assert_eq!(debit_notes.len(), 1, "active summary: {active_summary}");
    let note = &debit_notes[0];
    assert_eq!(note["id"], active_dn_id);
    assert_eq!(note["doc_number"], active_dn_doc_number);
    assert!(note["created_at"].is_string(), "created_at: {note}");
    assert_eq!(note["unpaid_ratio"], "1.000000");
    assert_eq!(note["total"], "40.00");
    let items = note["items"].as_array().expect("debit note items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["product_name"], "Item SKU-DN");
    assert_eq!(items[0]["sku"], "SKU-DN");
    assert_eq!(items[0]["unit_code"], "unit");
    assert_eq!(items[0]["net_quantity"], "2");
    assert_eq!(items[0]["previous_unit_price"], "100.00");
    assert_eq!(items[0]["new_unit_price"], "120.00");
    assert_eq!(items[0]["delta_amount"], "40.00");

    let (status, _) = send(
        &app,
        "POST",
        &format!("/api/v1/customers/{reversed_customer}/debit-notes/{reversed_dn_id}/reverse"),
        Some(&cookie),
        Some(json!({ "reason": "Corrected price" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse DN");

    let (status, reversed_summary) = send(
        &app,
        "GET",
        &format!("/api/v1/customers/{reversed_customer}/unpaid-sales"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "reversed unpaid sales: {reversed_summary}"
    );
    assert_eq!(reversed_summary["outstanding_total"], "200.00");
    let reversed_sale_row = reversed_summary["sales"]
        .as_array()
        .unwrap()
        .iter()
        .find(|sale| sale["sale_id"] == reversed_sale.to_string())
        .expect("reversed sale");
    assert_eq!(reversed_sale_row["charged"], "200.00");
    assert_eq!(
        reversed_sale_row["debit_notes"],
        json!([]),
        "reversed DN {} (doc {}) must be excluded: {reversed_summary}",
        reversed_dn_id,
        reversed_dn_doc_number
    );
}
