//! Supplier accounts HTTP integration tests (S1, S2, S3, S5, S7).
//!
//! Covers every HTTP route of the payables ledger:
//! - `GET /api/v1/suppliers/{id}/account`
//! - `POST /api/v1/suppliers/{id}/payments`
//! - `GET /api/v1/suppliers/{id}/payments`
//! - `POST /api/v1/suppliers/{id}/credit-refunds`
//! - `POST /api/v1/suppliers/{id}/adjustments`
//! - `GET /api/v1/suppliers/{id}/adjustments`
//! - `GET /api/v1/accounts/payables`

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{app, test_password};
use organox::auth::model::Role;
use organox::auth::repository::{self as auth_repo, NewUser};
use organox::auth::{password, validation};
use organox::catalog::model::ProductKind;
use organox::catalog::service::{self as catalog, CreateProductInput};
use organox::payments::repository as wallets;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

/// Test-only helper to backdate `completed_at` for aging bucket tests.
/// Temporarily disables `purchases_prevent_closed_mutation` inside a single
/// transaction so production keeps strict immutability without loopholes.
async fn backdate_completed_purchase(pool: &PgPool, purchase_id: Uuid, days_ago: i32) {
    let mut tx = pool.begin().await.expect("begin backdate tx");
    sqlx::query("ALTER TABLE purchases DISABLE TRIGGER purchases_prevent_closed_mutation")
        .execute(&mut *tx)
        .await
        .expect("disable immutability trigger");
    sqlx::query(
        "UPDATE purchases SET completed_at = NOW() - ($1::int * INTERVAL '1 day') WHERE id = $2",
    )
    .bind(days_ago)
    .bind(purchase_id)
    .execute(&mut *tx)
    .await
    .expect("backdate purchase");
    sqlx::query("ALTER TABLE purchases ENABLE TRIGGER purchases_prevent_closed_mutation")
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
) -> (StatusCode, String, Value) {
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
    let content_type = res
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .expect("body");
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("json body")
    };
    (status, content_type, parsed)
}

async fn seed_method(pool: &PgPool, name: &str) -> (Uuid, Uuid) {
    let wallet_id = wallets::create_wallet(pool, &format!("{name} Wallet"))
        .await
        .expect("wallet");
    let method_id = wallets::create_method(pool, wallets::NewMethod { name, wallet_id })
        .await
        .expect("method");
    (wallet_id, method_id)
}

async fn wallet_balance(pool: &PgPool, wallet_id: Uuid) -> Decimal {
    wallets::get_wallet(pool, wallet_id)
        .await
        .expect("wallet query")
        .balance
}

async fn create_supplier(
    router: &axum::Router,
    cookie: &str,
    name: &str,
    tax_id: Option<&str>,
    credit_limit: Option<&str>,
) -> Uuid {
    let (status, _, body) = send(
        router,
        "POST",
        "/api/v1/suppliers",
        Some(cookie),
        Some(json!({
            "name": name,
            "tax_id": tax_id,
            "credit_limit": credit_limit,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create supplier: {body}");
    Uuid::parse_str(body["id"].as_str().expect("id")).expect("uuid")
}

async fn seed_good(pool: &PgPool, name: &str) -> Uuid {
    catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: None,
            barcode: None,
            name: name.to_string(),
            description: None,
            cost: None,
            price: Some(dec!(100.00)),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect("product")
}

async fn complete_on_account_purchase(
    router: &axum::Router,
    cookie: &str,
    supplier_id: Uuid,
    product_id: Uuid,
    quantity: &str,
    unit_cost: &str,
    on_account: &str,
) -> (Uuid, Value) {
    let (status, _, draft) = send(
        router,
        "POST",
        "/api/v1/purchases/draft",
        Some(cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "open draft: {draft}");
    let purchase_id = Uuid::parse_str(draft["id"].as_str().expect("purchase id")).expect("uuid");

    let (status, _, body) = send(
        router,
        "PUT",
        &format!("/api/v1/purchases/{purchase_id}/supplier"),
        Some(cookie),
        Some(json!({ "supplier_id": supplier_id })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "attach supplier: {body}");

    let (status, _, body) = send(
        router,
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/items"),
        Some(cookie),
        Some(json!({
            "product_id": product_id,
            "quantity": quantity,
            "unit_cost": unit_cost,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "add item: {body}");

    let (status, _, completed) = send(
        router,
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/complete"),
        Some(cookie),
        Some(json!({ "payments": [], "on_account": on_account })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "complete purchase: {completed}");
    (purchase_id, completed)
}

async fn supplier_entry_count(pool: &PgPool, supplier_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM journal_lines jl
         JOIN suppliers s ON s.ledger_account_id = jl.account_id
         WHERE s.id = $1",
    )
    .bind(supplier_id)
    .fetch_one(pool)
    .await
    .expect("entry count")
}

async fn supplier_wallet_movement_count(pool: &PgPool, supplier_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM journal_lines jl
         JOIN journal_lines party ON party.counterpart_line_id = jl.id
         JOIN suppliers s ON s.ledger_account_id = party.account_id
         WHERE s.id = $1 AND jl.line_kind = 'cash_leg'",
    )
    .bind(supplier_id)
    .fetch_one(pool)
    .await
    .expect("movement count")
}

// =========================================================================
// 1. Authentication: unauthenticated 401 on every supplier_accounts route
// =========================================================================

#[sqlx::test(migrations = "./migrations")]
async fn unauthenticated_requests_return_401_on_all_supplier_account_routes(pool: PgPool) {
    let app = app(pool);
    let id = Uuid::now_v7();
    let method_id = Uuid::now_v7();

    let routes = [
        ("GET", format!("/api/v1/suppliers/{id}/account"), None),
        (
            "POST",
            format!("/api/v1/suppliers/{id}/payments"),
            Some(json!({
                "payment_method_id": method_id,
                "amount": "10.00",
                "allocations": [],
            })),
        ),
        ("GET", format!("/api/v1/suppliers/{id}/payments"), None),
        (
            "GET",
            format!("/api/v1/suppliers/{id}/payments/{}", Uuid::now_v7()),
            None,
        ),
        (
            "POST",
            format!("/api/v1/suppliers/{id}/credit-refunds"),
            Some(json!({
                "payment_method_id": method_id,
                "amount": "10.00",
                "note": "refund",
            })),
        ),
        ("GET", "/api/v1/accounts/payables".to_string(), None),
    ];

    for (method, uri, body) in routes {
        let (status, content_type, parsed) = send(&app, method, &uri, None, body).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{method} {uri} must return 401: {parsed}"
        );
        assert_eq!(content_type, "application/problem+json");
        assert_eq!(parsed["status"], 401);
    }
}

// =========================================================================
// 2. GET /suppliers/{id}/account — statement, running balance, open purchases
// =========================================================================

#[sqlx::test(migrations = "./migrations")]
async fn account_statement_lists_entries_chronologically_with_running_balance_and_open_purchases(
    pool: PgPool,
) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let product_id = seed_good(&pool, "Flour 25kg").await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    let supplier_id = create_supplier(&app, &cookie, "Mill Co", Some("30-11111111-1"), None).await;

    // Unknown supplier returns 404 problem+json.
    let (status, ct, problem) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{}/account", Uuid::now_v7()),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "unknown supplier: {problem}");
    assert_eq!(ct, "application/problem+json");

    // Empty account before any entry.
    let (status, _, empty) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "empty account: {empty}");
    assert_eq!(empty["supplier_id"], supplier_id.to_string());
    assert_eq!(empty["balance"], "0.00");
    assert_eq!(empty["available_credit"], "0.00");
    assert_eq!(empty["outstanding_total"], "0.00");
    assert_eq!(empty["entries"].as_array().unwrap().len(), 0);
    assert_eq!(empty["outstanding_purchases"].as_array().unwrap().len(), 0);

    // 1. Purchase 1 on account +200.00 -> balance = 200.00
    let (p1_id, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "2",
        "100.00",
        "200.00",
    )
    .await;

    // 2. Purchase 2 on account +120.00 -> balance = 320.00
    let (p2_id, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "2",
        "60.00",
        "120.00",
    )
    .await;

    // 3. Payment -230.00: allocate 200.00 to p1 (closes p1) and 20.00 to p2;
    //    FIFO fallback allocates the remaining 10.00 to p2 ->
    //    balance = 90.00, available_credit = 0.00, outstanding_total = 90.00 (p2 only).
    let (st, _, _) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "230.00",
            "allocations": [
                { "purchase_id": p1_id, "amount": "200.00" },
                { "purchase_id": p2_id, "amount": "20.00" },
            ],
            "note": "Wire transfer #1",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (status, _, stmt) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "statement: {stmt}");
    assert_eq!(stmt["supplier_id"], supplier_id.to_string());
    assert_eq!(stmt["balance"], "90.00");
    assert_eq!(stmt["available_credit"], "0.00");
    assert_eq!(stmt["outstanding_total"], "90.00");

    let entries = stmt["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 3);

    assert_eq!(entries[0]["kind"], "purchase_charge");
    assert_eq!(entries[0]["purchase_id"], p1_id.to_string());
    assert_eq!(entries[0]["amount"], "200.00");
    assert_eq!(entries[0]["running_balance"], "200.00");

    assert_eq!(entries[1]["kind"], "purchase_charge");
    assert_eq!(entries[1]["purchase_id"], p2_id.to_string());
    assert_eq!(entries[1]["amount"], "120.00");
    assert_eq!(entries[1]["running_balance"], "320.00");

    assert_eq!(entries[2]["kind"], "payment");
    assert_eq!(entries[2]["amount"], "-230.00");
    assert_eq!(entries[2]["running_balance"], "90.00");
    assert!(entries[2]["wallet_movement_id"].is_string());

    let open = stmt["outstanding_purchases"].as_array().expect("open");
    assert_eq!(open.len(), 1, "p1 is fully paid, only p2 remains open");
    assert_eq!(open[0]["purchase_id"], p2_id.to_string());
    assert!(open[0]["completed_at"].is_string());
    assert_eq!(open[0]["charged"], "120.00");
    assert_eq!(open[0]["allocated"], "30.00");
    assert_eq!(open[0]["outstanding"], "90.00");
}

#[sqlx::test(migrations = "./migrations")]
async fn supplier_statement_windows_entries_and_keeps_the_running_balance(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;
    let supplier_id = create_supplier(&app, &cookie, "Window Mill", None, None).await;

    for (amount, note) in [("10.00", "one"), ("20.00", "two"), ("30.00", "three")] {
        let (status, _, body) = send(
            &app,
            "POST",
            &format!("/api/v1/suppliers/{supplier_id}/payments"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
                "note": note,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "payment: {body}");
    }

    let (status, _, full) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "full statement: {full}");
    assert_eq!(full["entries"].as_array().unwrap().len(), 3);
    assert_eq!(full["entries_total"], 3);

    // The window keeps the running balance of the whole ledger: the entry at
    // offset 1 still reports -30.00, not -20.00 counted from the page start.
    let (status, _, page) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/account?limit=2&offset=1"),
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
    let (status, _, beyond) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/account?limit=2&offset=9"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "past the end: {beyond}");
    assert_eq!(beyond["entries"].as_array().unwrap().len(), 0);
    assert_eq!(beyond["entries_total"], 3);
    assert_eq!(beyond["balance"], "-60.00");
}

/// The panel opens on the newest line with one request: `order=newest_first`
/// pages the same ledger from the end, and every entry keeps the balance the
/// account really had at that point.
#[sqlx::test(migrations = "./migrations")]
async fn supplier_statement_newest_first_pages_from_the_end(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;
    let supplier_id = create_supplier(&app, &cookie, "Newest Mill", None, None).await;

    for (amount, note) in [("10.00", "one"), ("20.00", "two"), ("30.00", "three")] {
        let (status, _, body) = send(
            &app,
            "POST",
            &format!("/api/v1/suppliers/{supplier_id}/payments"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
                "note": note,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "payment: {body}");
    }

    let (status, _, latest) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/account?limit=2&order=newest_first"),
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

    let (status, _, older) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/account?limit=2&offset=2&order=newest_first"),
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
    let (status, _, past) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/account?limit=2&offset=10&order=newest_first"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "past the end: {past}");
    assert_eq!(past["entries"].as_array().unwrap().len(), 0);
    assert_eq!(past["entries_total"], 3);
    assert_eq!(past["balance"], "-60.00");

    let (_, _, defaulted) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/account?limit=2"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(defaulted["entries"][0]["running_balance"], "-10.00");

    let (status, _, rejected) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/account?order=sideways"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "unknown order: {rejected}");
}

/// The detail dialog must open any supplier payment, not only the newest 200:
/// one lookup by id returns wallet, method, allocations and positive amount.
#[sqlx::test(migrations = "./migrations")]
async fn a_single_supplier_payment_lookup_returns_wallet_method_allocations_and_note(pool: PgPool) {
    let (owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let product_id = seed_good(&pool, "Dialog Goods").await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;
    let supplier_id = create_supplier(&app, &cookie, "Dialog Mill", None, None).await;
    let (purchase_id, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "1",
        "100.00",
        "100.00",
    )
    .await;

    let (status, _, payment) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "40.00",
            "allocations": [{ "purchase_id": purchase_id, "amount": "40.00" }],
            "note": "partial payment",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "payment: {payment}");
    let payment_id = payment["payment_id"].as_str().expect("payment id");

    let (status, _, found) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/payments/{payment_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "payment lookup: {found}");
    assert_eq!(found["payment_id"], payment_id);
    assert_eq!(found["amount"], "40.00");
    assert_eq!(found["allocated_total"], "40.00");
    assert_eq!(found["wallet_id"], wallet_id.to_string());
    assert_eq!(found["payment_method_id"], method_id.to_string());
    assert_eq!(found["note"], "partial payment");
    assert_eq!(found["operator"]["id"], owner_id.to_string());
    assert_eq!(found["operator"]["display_name"], "Owner");
    assert!(found.get("created_by").is_none());
    let allocations = found["allocations"].as_array().unwrap();
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0]["purchase_id"], purchase_id.to_string());
    assert_eq!(allocations[0]["amount"], "40.00");

    let other_id = create_supplier(&app, &cookie, "Other Mill", None, None).await;
    let (status, _, _) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{other_id}/payments/{payment_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "foreign payment");

    let (status, _, _) = send(
        &app,
        "GET",
        &format!(
            "/api/v1/suppliers/{supplier_id}/payments/{}",
            Uuid::now_v7()
        ),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "unknown payment");
}

#[sqlx::test(migrations = "./migrations")]
async fn supplier_statement_service_clamps_limit_and_offset(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;
    let supplier_id = create_supplier(&app, &cookie, "Clamp Mill", None, None).await;

    let empty = organox::supplier_accounts::service::account_statement(
        &pool,
        supplier_id,
        organox::supplier_accounts::model::StatementOrder::OldestFirst,
        10,
        0,
    )
    .await
    .expect("empty statement");
    assert!(empty.entries.is_empty());
    assert_eq!(empty.entries_total, 0);

    for (amount, note) in [("10.00", "one"), ("20.00", "two"), ("30.00", "three")] {
        let (status, _, body) = send(
            &app,
            "POST",
            &format!("/api/v1/suppliers/{supplier_id}/payments"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
                "note": note,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "payment: {body}");
    }

    let clamped = organox::supplier_accounts::service::account_statement(
        &pool,
        supplier_id,
        organox::supplier_accounts::model::StatementOrder::OldestFirst,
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
async fn supplier_statement_defaults_to_100_entries_per_page(pool: PgPool) {
    let (owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;
    let supplier_id = create_supplier(&app, &cookie, "High Volume Mill", None, None).await;

    let wallet_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    for i in 0..101 {
        let mut tx = pool.begin().await.unwrap();
        let lock = organox::supplier_accounts::repository::lock_supplier(&mut tx, supplier_id)
            .await
            .unwrap();
        let note = format!("entry-{i}");
        organox::supplier_accounts::repository::record_payment(
            &mut tx,
            &lock,
            organox::supplier_accounts::repository::NewSupplierPayment {
                wallet_id,
                wallet_account_id,
                payment_method_id: method_id,
                amount: dec!(1.00),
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
    let (status, _, page1) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "default page: {page1}");
    let entries1 = page1["entries"].as_array().unwrap();
    assert_eq!(entries1.len(), 100);
    assert_eq!(page1["entries_total"], 101);
    assert_eq!(entries1[99]["running_balance"], "-100.00");

    let (status, _, page2) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/account?offset=100"),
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
// 3. POST /suppliers/{id}/payments — allocations, advance, idempotency, guards
// =========================================================================

#[sqlx::test(migrations = "./migrations")]
async fn supplier_payments_allocated_unallocated_idempotency_and_wallet_outflow(pool: PgPool) {
    let (owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool, "Bank Transfer").await;
    let product_id = seed_good(&pool, "Sugar 50kg").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let supplier_id = create_supplier(&app, &cookie, "Sweet Supply", None, None).await;
    let (purchase_id, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "3",
        "100.00",
        "300.00",
    )
    .await;

    assert_eq!(wallet_balance(&pool, wallet_id).await, dec!(0.00));

    // Allocated payment with idempotency key: fresh write -> 201, wallet decreases by 180.00.
    let key_100 = "k".repeat(100);
    let (status, _, body) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": key_100,
            "payment_method_id": method_id,
            "amount": "180.00",
            "allocations": [{ "purchase_id": purchase_id, "amount": "150.00" }],
            "note": "  Partial payment + advance  ",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "fresh payment: {body}");
    assert_eq!(body["balance"], "120.00");
    assert_eq!(body["available_credit"], "0.00");
    assert_eq!(body["allocations"].as_array().unwrap().len(), 1);
    assert_eq!(
        body["allocations"][0]["purchase_id"],
        purchase_id.to_string()
    );
    assert_eq!(body["allocations"][0]["outstanding"], "120.00");
    assert_eq!(wallet_balance(&pool, wallet_id).await, dec!(-180.00));

    let payment_id = body["payment_id"].as_str().unwrap().to_string();
    let movement_id = body["wallet_movement_id"].as_str().unwrap().to_string();

    // Replay with the same idempotency key and matching payload -> 200, same IDs, wallet untouched.
    let (status, _, replay) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": key_100,
            "payment_method_id": method_id,
            "amount": "180.00",
            "allocations": [{ "purchase_id": purchase_id, "amount": "150.00" }],
            "note": "Partial payment + advance",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "replay payment: {replay}");
    assert_eq!(replay["payment_id"], payment_id);
    assert_eq!(replay["wallet_movement_id"], movement_id);
    assert_eq!(replay["balance"], "120.00");
    assert_eq!(replay["available_credit"], "0.00");
    assert_eq!(
        replay["allocations"][0]["purchase_id"],
        purchase_id.to_string()
    );
    assert_eq!(replay["allocations"][0]["outstanding"], "120.00");
    assert_eq!(wallet_balance(&pool, wallet_id).await, dec!(-180.00));

    // Reusing the same idempotency key with a different payload -> 409 Conflict, wallet untouched.
    let (status, _, conflict) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": key_100,
            "payment_method_id": method_id,
            "amount": "180.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "mismatched replay must 409: {conflict}"
    );
    assert_eq!(wallet_balance(&pool, wallet_id).await, dec!(-180.00));

    // Blank idempotency key -> rejected with 422 and writes nothing.
    let (status, _, problem) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "   ",
            "payment_method_id": method_id,
            "amount": "20.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "blank key must be rejected: {problem}"
    );
    assert_eq!(problem["detail"], "an idempotency key cannot be blank");
    assert_eq!(wallet_balance(&pool, wallet_id).await, dec!(-180.00));

    // Omitting idempotency_key writes fresh 201 twice.
    for expected_wallet in [dec!(-200.00), dec!(-220.00)] {
        let (status, _, adv) = send(
            &app,
            "POST",
            &format!("/api/v1/suppliers/{supplier_id}/payments"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": "20.00",
                "allocations": [],
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "advance without key: {adv}");
        assert_eq!(adv["allocations"].as_array().unwrap().len(), 1);
        assert_eq!(wallet_balance(&pool, wallet_id).await, expected_wallet);
    }

    // Padded key trims to match its trimmed form on replay.
    let (status, _, first) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "  trimmed-pay  ",
            "payment_method_id": method_id,
            "amount": "10.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _, replay) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "trimmed-pay",
            "payment_method_id": method_id,
            "amount": "10.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay["payment_id"], first["payment_id"]);
    assert_eq!(wallet_balance(&pool, wallet_id).await, dec!(-230.00));

    // Direct SQL write with a blank key is rejected by the DB CHECK constraint.
    let db_err = sqlx::query(
        "INSERT INTO journal_entries
            (id, entry_type, idempotency_scope, idempotency_key, idempotency_hash, created_by)
         VALUES ($1, 'payment', $2, '   ', 'hash', $3)",
    )
    .bind(Uuid::now_v7())
    .bind(supplier_id)
    .bind(owner_id)
    .execute(&pool)
    .await
    .expect_err("DB CHECK must refuse blank journal_entries.idempotency_key");
    let constraint = db_err
        .as_database_error()
        .and_then(|e| e.constraint())
        .unwrap_or_default();
    assert_eq!(constraint, "journal_entries_idempotency_pair");
}

#[sqlx::test(migrations = "./migrations")]
async fn supplier_payments_reject_invalid_inputs_without_touching_wallet_or_ledger(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool, "Cash").await;
    let (inactive_wallet_id, method_on_inactive_wallet) = seed_method(&pool, "Old Bank").await;
    let (_active_wallet2, inactive_method_id) = seed_method(&pool, "Disabled Method").await;
    let product_id = seed_good(&pool, "Salt").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    sqlx::query("UPDATE wallets SET is_active = false WHERE id = $1")
        .bind(inactive_wallet_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE payment_methods SET is_active = false WHERE id = $1")
        .bind(inactive_method_id)
        .execute(&pool)
        .await
        .unwrap();

    let supplier_a = create_supplier(&app, &cookie, "Supplier A", None, None).await;
    let supplier_b = create_supplier(&app, &cookie, "Supplier B", None, None).await;

    let (purchase_a, _) = complete_on_account_purchase(
        &app, &cookie, supplier_a, product_id, "1", "100.00", "100.00",
    )
    .await;
    let (purchase_b, _) = complete_on_account_purchase(
        &app, &cookie, supplier_b, product_id, "1", "100.00", "100.00",
    )
    .await;

    // Draft purchase (not completed) attached to supplier_a.
    let (_, _, draft) = send(&app, "POST", "/api/v1/purchases/draft", Some(&cookie), None).await;
    let draft_id = Uuid::parse_str(draft["id"].as_str().unwrap()).unwrap();
    let (st, _, _) = send(
        &app,
        "PUT",
        &format!("/api/v1/purchases/{draft_id}/supplier"),
        Some(&cookie),
        Some(json!({ "supplier_id": supplier_a })),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let entries_before = supplier_entry_count(&pool, supplier_a).await;
    let movements_before = supplier_wallet_movement_count(&pool, supplier_a).await;
    let balance_before = wallet_balance(&pool, wallet_id).await;

    let overlong_key = "x".repeat(101);
    let cases = vec![
        (
            "overlong idempotency key",
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "idempotency_key": overlong_key,
                "payment_method_id": method_id,
                "amount": "10.00",
                "allocations": [],
            }),
        ),
        (
            "duplicate purchase in allocations",
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "payment_method_id": method_id,
                "amount": "50.00",
                "allocations": [
                    { "purchase_id": purchase_a, "amount": "20.00" },
                    { "purchase_id": purchase_a, "amount": "20.00" },
                ],
            }),
        ),
        (
            "over-allocation beyond purchase outstanding",
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "payment_method_id": method_id,
                "amount": "150.00",
                "allocations": [{ "purchase_id": purchase_a, "amount": "100.01" }],
            }),
        ),
        (
            "allocations sum exceeds payment amount",
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "payment_method_id": method_id,
                "amount": "40.00",
                "allocations": [{ "purchase_id": purchase_a, "amount": "50.00" }],
            }),
        ),
        (
            "wrong supplier purchase",
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "payment_method_id": method_id,
                "amount": "50.00",
                "allocations": [{ "purchase_id": purchase_b, "amount": "50.00" }],
            }),
        ),
        (
            "draft purchase",
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "payment_method_id": method_id,
                "amount": "50.00",
                "allocations": [{ "purchase_id": draft_id, "amount": "50.00" }],
            }),
        ),
        (
            "unknown purchase",
            StatusCode::NOT_FOUND,
            json!({
                "payment_method_id": method_id,
                "amount": "50.00",
                "allocations": [{ "purchase_id": Uuid::now_v7(), "amount": "50.00" }],
            }),
        ),
        (
            "inactive payment method",
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "payment_method_id": inactive_method_id,
                "amount": "10.00",
                "allocations": [],
            }),
        ),
        (
            "inactive wallet",
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "payment_method_id": method_on_inactive_wallet,
                "amount": "10.00",
                "allocations": [],
            }),
        ),
        (
            "unknown payment method",
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "payment_method_id": Uuid::now_v7(),
                "amount": "10.00",
                "allocations": [],
            }),
        ),
        (
            "zero amount",
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "payment_method_id": method_id,
                "amount": "0.00",
                "allocations": [],
            }),
        ),
        (
            "too many decimals",
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "payment_method_id": method_id,
                "amount": "10.005",
                "allocations": [],
            }),
        ),
    ];

    for (label, expected_status, payload) in cases {
        let (status, ct, problem) = send(
            &app,
            "POST",
            &format!("/api/v1/suppliers/{supplier_a}/payments"),
            Some(&cookie),
            Some(payload),
        )
        .await;
        assert_eq!(status, expected_status, "{label}: {problem}");
        assert_eq!(ct, "application/problem+json", "{label}");
    }

    // Unknown supplier returns 404.
    let (status, ct, _) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{}/payments", Uuid::now_v7()),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "10.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(ct, "application/problem+json");

    // Nothing was written on any rejection.
    assert_eq!(
        supplier_entry_count(&pool, supplier_a).await,
        entries_before
    );
    assert_eq!(
        supplier_wallet_movement_count(&pool, supplier_a).await,
        movements_before
    );
    assert_eq!(wallet_balance(&pool, wallet_id).await, balance_before);
}

// =========================================================================
// 4. GET /suppliers/{id}/payments?limit= — log, allocations, clamping
// =========================================================================

/// The cursor is the id of the last row the caller received, sent as
/// `before_id`. Pages must not overlap, must not skip a row, and the
/// newest-first order must hold across the walk.
#[sqlx::test(migrations = "./migrations")]
async fn payment_log_returns_newest_first_with_allocations_and_clamps_limit(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool, "Wire").await;
    let product_id = seed_good(&pool, "Yeast").await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    let supplier_id = create_supplier(&app, &cookie, "Yeast Labs", None, None).await;
    let (p1, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "1",
        "100.00",
        "100.00",
    )
    .await;

    // Unknown supplier -> 404.
    let (status, _, _) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{}/payments", Uuid::now_v7()),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Record 3 payments.
    let mut ids = Vec::new();
    for (idx, alloc) in [
        json!([{ "purchase_id": p1, "amount": "30.00" }]),
        json!([]),
        json!([{ "purchase_id": p1, "amount": "20.00" }]),
    ]
    .into_iter()
    .enumerate()
    {
        let (st, _, res) = send(
            &app,
            "POST",
            &format!("/api/v1/suppliers/{supplier_id}/payments"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": "40.00",
                "allocations": alloc,
                "note": format!("Payment #{}", idx + 1),
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        ids.push(res["payment_id"].as_str().unwrap().to_string());
    }

    // Default list: newest first.
    let (st, _, list) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let items = list.as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["payment_id"], ids[2]);
    assert_eq!(items[0]["wallet_id"], wallet_id.to_string());
    assert_eq!(items[0]["payment_method_id"], method_id.to_string());
    assert_eq!(items[0]["amount"], "40.00");
    assert_eq!(items[0]["allocated_total"], "20.00");
    assert_eq!(items[0]["allocations"][0]["purchase_id"], p1.to_string());
    assert_eq!(items[0]["allocations"][0]["amount"], "20.00");
    assert_eq!(items[0]["note"], "Payment #3");

    assert_eq!(items[1]["payment_id"], ids[1]);
    assert_eq!(items[1]["allocated_total"], "40.00");
    assert_eq!(items[1]["allocations"].as_array().unwrap().len(), 1);

    assert_eq!(items[2]["payment_id"], ids[0]);
    assert_eq!(items[2]["allocated_total"], "40.00");

    // limit=0 clamps to 1.
    let (st, _, clamped_min) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/payments?limit=0"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(clamped_min.as_array().unwrap().len(), 1);
    assert_eq!(clamped_min[0]["payment_id"], ids[2]);

    // limit=999 clamps to 200 and succeeds.
    let (st, _, clamped_max) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/payments?limit=999"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(clamped_max.as_array().unwrap().len(), 3);

    // The cursor is the id of the last row the caller received, sent as
    // `before_id`; the clamped page above already read the newest row.
    let newest: Uuid = Uuid::parse_str(
        clamped_min.as_array().unwrap()[0]["payment_id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();

    let (st, _, page1) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/payments?limit=1&before_id={newest}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let page1_items = page1.as_array().unwrap();
    assert_eq!(page1_items.len(), 1);
    assert_eq!(page1_items[0]["payment_id"], ids[1]);
    let middle: Uuid = Uuid::parse_str(page1_items[0]["payment_id"].as_str().unwrap()).unwrap();
    assert_ne!(
        middle, newest,
        "the page after a cursor must not repeat the row the cursor names"
    );

    let (st, _, page2) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/payments?limit=1&before_id={middle}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let page2_items = page2.as_array().unwrap();
    assert_eq!(page2_items.len(), 1);
    assert_eq!(page2_items[0]["payment_id"], ids[0]);
    let oldest: Uuid = Uuid::parse_str(page2_items[0]["payment_id"].as_str().unwrap()).unwrap();
    assert_ne!(oldest, newest);
    assert_ne!(
        oldest, middle,
        "the pages must not overlap: every id appears once"
    );

    // Past the oldest row the log ends the way a paging client expects: 200
    // and an empty array, never an error or the last row again.
    let (st, _, beyond) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/payments?limit=1&before_id={oldest}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(beyond.as_array().unwrap().is_empty());

    // A cursor nobody holds is an empty page, not an error: the probe that
    // resolves it finds no such row.
    let (st, _, unknown) = send(
        &app,
        "GET",
        &format!(
            "/api/v1/suppliers/{supplier_id}/payments?limit=1&before_id={}",
            Uuid::now_v7()
        ),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(unknown.as_array().unwrap().is_empty());

    // The cursor probe carries the supplier predicate, so a row from another
    // supplier's ledger cannot become this one's cursor: the page is empty.
    let other_id = create_supplier(&app, &cookie, "Other Labs", None, None).await;
    let (st, _, other_payment) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{other_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "5.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "other payment: {other_payment}");
    let foreign: Uuid = Uuid::parse_str(other_payment["payment_id"].as_str().unwrap()).unwrap();
    let (st, _, foreign_page) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/payments?limit=1&before_id={foreign}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        foreign_page.as_array().unwrap().is_empty(),
        "a foreign supplier's row must not become this supplier's cursor"
    );
}

/// The point of the cursor: a ledger deeper than one page can be walked to
/// its oldest row, one bounded index probe per page.
#[sqlx::test(migrations = "./migrations")]
async fn payments_log_walk_with_before_id_reaches_the_oldest_row(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Walk Wire").await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;
    let supplier_id = create_supplier(&app, &cookie, "Walk Labs", None, None).await;

    // 7 payments and a 3-row page: the walk must take 3 + 3 + 1 and stop.
    let mut seeded: Vec<String> = Vec::new();
    for i in 1..=7 {
        let amount = format!("{i}0.00");
        let (st, _, body) = send(
            &app,
            "POST",
            &format!("/api/v1/suppliers/{supplier_id}/payments"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "payment: {body}");
        seeded.push(amount);
    }

    let mut visited: Vec<String> = Vec::new();
    let mut before_id: Option<Uuid> = None;
    let mut reached_short_page = false;
    for _ in 0..10 {
        let uri = match before_id {
            Some(id) => format!("/api/v1/suppliers/{supplier_id}/payments?limit=3&before_id={id}"),
            None => format!("/api/v1/suppliers/{supplier_id}/payments?limit=3"),
        };
        let (status, _, body) = send(&app, "GET", &uri, Some(&cookie), None).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let page = body.as_array().unwrap();

        let full = page.len() == 3;
        for row in page {
            visited.push(row["amount"].as_str().unwrap().to_string());
            before_id = Some(Uuid::parse_str(row["payment_id"].as_str().unwrap()).unwrap());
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
        "the walk must visit every payment exactly once, newest first, and reach the oldest; a repeated amount is an overlap, a missing one is a gap"
    );

    // `offset` no longer exists on this log: a stale client still sending it
    // is rejected loudly instead of silently reading the first page.
    let (st, _, body) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/payments?limit=3&offset=1"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "body: {body}");
}

// =========================================================================
// 5. POST /suppliers/{id}/credit-refunds — cap, inflow, idempotency, guards
// =========================================================================

#[sqlx::test(migrations = "./migrations")]
async fn credit_refunds_enforce_cap_increase_wallet_and_support_idempotency(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool, "Treasury").await;
    let product_id = seed_good(&pool, "Boxes").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let supplier_id = create_supplier(&app, &cookie, "Box Maker", None, None).await;

    // Create an 80.00 open purchase + 100.00 unallocated advance:
    // balance = -20.00, unapplied_credit = 100.00 -> refundable cap = min(100, 20) = 20.00.
    let (_, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "1",
        "80.00",
        "80.00",
    )
    .await;
    let (st, _, _) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "shared-key",
            "payment_method_id": method_id,
            "amount": "100.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(wallet_balance(&pool, wallet_id).await, dec!(-100.00));

    // Blank note -> 422.
    let (st, ct, _) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "10.00",
            "note": "   ",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(ct, "application/problem+json");

    // Exceeding min(unapplied_credit, -balance) = 20.00 -> 422.
    let (st, _, _) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "20.01",
            "note": "Too much",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(wallet_balance(&pool, wallet_id).await, dec!(-100.00));

    // Reusing an idempotency key from a payment -> 409 Conflict.
    let (st, _, _) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "shared-key",
            "payment_method_id": method_id,
            "amount": "10.00",
            "note": "Key collision",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(wallet_balance(&pool, wallet_id).await, dec!(-100.00));

    // Valid refund of 20.00 -> 201, wallet INCREASES from -100.00 to -80.00.
    let (st, _, refund) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "refund-1",
            "payment_method_id": method_id,
            "amount": "20.00",
            "note": "Supplier returned excess advance",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "refund: {refund}");
    assert_eq!(refund["balance"], "0.00");
    assert_eq!(refund["available_credit"], "0.00");
    assert_eq!(wallet_balance(&pool, wallet_id).await, dec!(-80.00));

    // Replay -> 200 with same IDs, wallet unchanged.
    let (st, _, replay) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "refund-1",
            "payment_method_id": method_id,
            "amount": "20.00",
            "note": "Supplier returned excess advance",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "replay refund: {replay}");
    assert_eq!(replay["refund_id"], refund["refund_id"]);
    assert_eq!(replay["wallet_movement_id"], refund["wallet_movement_id"]);
    assert_eq!(wallet_balance(&pool, wallet_id).await, dec!(-80.00));

    // Reusing the refund idempotency key with a different payload -> 409 Conflict.
    let (st, _, conflict) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "refund-1",
            "payment_method_id": method_id,
            "amount": "10.00",
            "note": "Supplier returned excess advance",
        })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "mismatched refund replay must 409: {conflict}"
    );
    assert_eq!(wallet_balance(&pool, wallet_id).await, dec!(-80.00));

    // Now balance is 0.00 (even though unapplied_credit is 80.00) -> further refund rejected (422).
    let (st, _, _) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "1.00",
            "note": "Nothing refundable",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(wallet_balance(&pool, wallet_id).await, dec!(-80.00));
}

#[sqlx::test(migrations = "./migrations")]
async fn payables_windows_items_and_keeps_the_portfolio_totals(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    for (name, amount) in [("First Mill", "10.00"), ("Second Mill", "20.00")] {
        let supplier_id = create_supplier(&app, &cookie, name, None, None).await;
        let (status, _, body) = send(
            &app,
            "POST",
            &format!("/api/v1/suppliers/{supplier_id}/payments"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
                "note": "advance",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "payment: {body}");
    }

    let (status, _, full) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "full report: {full}");
    assert_eq!(full["items"].as_array().unwrap().len(), 2);
    assert_eq!(full["items_total"], 2);

    // One page of items, totals over the whole report.
    let (status, _, page) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables?limit=1",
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
    let (status, _, beyond) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables?limit=1&offset=5",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "past the end: {beyond}");
    assert_eq!(beyond["items"].as_array().unwrap().len(), 0);
    assert_eq!(beyond["items_total"], 2);
    assert_eq!(beyond["total_balance"], full["total_balance"]);
}

/// The payables box searches the whole portfolio on the server, matching a
/// supplier name or a document fragment and reporting totals for the match.
#[sqlx::test(migrations = "./migrations")]
async fn payables_search_matches_name_or_tax_id_case_insensitively(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    for (name, tax_id, amount) in [
        ("South Mill", Some("30-11111111-1"), "10.00"),
        ("North Mill", Some("30-22222222-2"), "20.00"),
        ("Workshop", None, "40.00"),
    ] {
        let supplier_id = create_supplier(&app, &cookie, name, tax_id, None).await;
        let (status, _, body) = send(
            &app,
            "POST",
            &format!("/api/v1/suppliers/{supplier_id}/payments"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
                "note": "advance",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "payment {name}: {body}");
    }

    let (status, _, named) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables?search=mill",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "search by name: {named}");
    assert_eq!(named["items"].as_array().unwrap().len(), 2);
    assert_eq!(named["items_total"], 2);
    assert_eq!(named["total_balance"], "-30.00");

    let (status, _, shouted) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables?search=MILL",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "case-insensitive: {shouted}");
    assert_eq!(shouted["items_total"], 2);

    let (status, _, by_document) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables?search=22222222",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "search by tax id: {by_document}");
    assert_eq!(by_document["items_total"], 1);
    assert_eq!(by_document["items"][0]["supplier_name"], "North Mill");
    assert_eq!(by_document["total_balance"], "-20.00");

    // The window slides inside the matching set, never inside the portfolio.
    let (status, _, second) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables?search=mill&limit=1&offset=1",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "windowed search: {second}");
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert_eq!(second["items"][0]["supplier_name"], "North Mill");
    assert_eq!(second["items_total"], 2);
    assert_eq!(second["total_balance"], "-30.00");

    // A blank box is no search at all.
    let (status, _, blank) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables?search=%20%20",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "blank search: {blank}");
    assert_eq!(blank["items_total"], 3);
    assert_eq!(blank["total_balance"], "-70.00");

    // Nothing matches: no rows and zeroed totals, never the portfolio sums.
    for query in ["", "&offset=5"] {
        let (status, _, empty) = send(
            &app,
            "GET",
            &format!("/api/v1/accounts/payables?search=nowhere{query}"),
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
async fn payables_search_escapes_like_metacharacters(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    for (name, amount) in [
        ("Nortx Depot", "20.00"),
        ("Half_Off Mill", "10.00"),
        ("HalfxOff Mill", "40.00"),
    ] {
        let supplier_id = create_supplier(&app, &cookie, name, None, None).await;
        let (status, _, body) = send(
            &app,
            "POST",
            &format!("/api/v1/suppliers/{supplier_id}/payments"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": amount,
                "allocations": [],
                "note": "advance",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "payment {name}: {body}");
    }

    // A raw `%` would match "Nortx Depot"; escaped, it matches nothing.
    let (status, _, wildcard) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables?search=Nort%25",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "percent search: {wildcard}");
    assert_eq!(wildcard["items_total"], 0);
    assert_eq!(wildcard["total_balance"], "0.00");

    // A raw `_` would match both Mill rows; escaped, it matches the underscore.
    let (status, _, underscore) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables?search=Half_Off",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "underscore search: {underscore}");
    assert_eq!(underscore["items_total"], 1);
    assert_eq!(underscore["items"][0]["supplier_name"], "Half_Off Mill");
}

#[sqlx::test(migrations = "./migrations")]
async fn payables_handles_empty_window_and_portfolio_totals_above_single_column_cap(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    let (status, _, empty) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables?limit=10",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "empty report: {empty}");
    assert_eq!(empty["items"].as_array().unwrap().len(), 0);
    assert_eq!(empty["items_total"], 0);
    assert_eq!(empty["total_balance"], "0.00");

    for name in ["Whale Mill One", "Whale Mill Two"] {
        let supplier_id = create_supplier(&app, &cookie, name, None, None).await;
        let (status, _, body) = send(
            &app,
            "POST",
            &format!("/api/v1/suppliers/{supplier_id}/payments"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method_id,
                "amount": "600000000000.00",
                "allocations": [],
                "note": "advance",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "payment: {body}");
    }

    let (status, _, page) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables?limit=1",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "large portfolio page: {page}");
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items_total"], 2);
    assert_eq!(page["total_balance"], "-1200000000000.00");
    assert_eq!(page["total_available_credit"], "1200000000000.00");

    let (status, _, beyond) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables?limit=1&offset=5",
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
async fn payables_defaults_to_50_items_per_page(pool: PgPool) {
    let (owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let wallet_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    for i in 0..51 {
        let supplier_id = Uuid::now_v7();
        let mut tx = pool.begin().await.unwrap();
        let supplier_account = organox::ledger::repository::create_account(
            &mut tx,
            organox::ledger::model::LedgerAccountKind::SupplierAp,
        )
        .await
        .unwrap();
        sqlx::query("INSERT INTO suppliers (id, ledger_account_id, name) VALUES ($1, $2, $3)")
            .bind(supplier_id)
            .bind(supplier_account)
            .bind(format!("Creditor {i:02}"))
            .execute(&mut *tx)
            .await
            .unwrap();
        let lock = organox::supplier_accounts::repository::lock_supplier(&mut tx, supplier_id)
            .await
            .unwrap();
        organox::supplier_accounts::repository::record_payment(
            &mut tx,
            &lock,
            organox::supplier_accounts::repository::NewSupplierPayment {
                wallet_id,
                wallet_account_id,
                payment_method_id: method_id,
                amount: dec!(10.00),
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
    let (status, _, page1) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "default payables: {page1}");
    assert_eq!(page1["items"].as_array().unwrap().len(), 50);
    assert_eq!(page1["items_total"], 51);
    assert_eq!(page1["total_balance"], "-510.00");

    let (status, _, page2) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables?offset=50",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "second payables page: {page2}");
    assert_eq!(page2["items"].as_array().unwrap().len(), 1);
    assert_eq!(page2["items_total"], 51);
    assert_eq!(page2["total_balance"], "-510.00");
}

// =========================================================================
// 7. GET /accounts/payables — totals, 4 aging buckets, sorting, filtering
// =========================================================================

#[sqlx::test(migrations = "./migrations")]
async fn payables_report_computes_totals_aging_buckets_and_sorts_open_positions(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let product_id = seed_good(&pool, "Grain").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    // Supplier 1: settled (balance = 0, available_credit = 0) -> MUST be excluded.
    let settled_id = create_supplier(&app, &cookie, "Settled Co", None, None).await;
    let (settled_purchase, _) =
        complete_on_account_purchase(&app, &cookie, settled_id, product_id, "1", "50.00", "50.00")
            .await;
    let (st, _, _) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{settled_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "50.00",
            "allocations": [{ "purchase_id": settled_purchase, "amount": "50.00" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Supplier 2: open purchases across all 4 aging buckets at exact boundaries:
    // 0d (10) + 30d (20) = 30.00
    // 31d (40) + 60d (50) = 90.00
    // 61d (60) + 90d (70) = 130.00
    // 91d (80) = 80.00
    // outstanding_total = 330.00 -> balance = 330.00.
    let aging_id =
        create_supplier(&app, &cookie, "Aging Vendor", Some("30-99999999-9"), None).await;
    for (unit_cost, days_ago) in [
        ("10.00", 0_i32),
        ("20.00", 30),
        ("40.00", 31),
        ("50.00", 60),
        ("60.00", 61),
        ("70.00", 90),
        ("80.00", 91),
    ] {
        let (purchase_id, _) = complete_on_account_purchase(
            &app, &cookie, aging_id, product_id, "1", unit_cost, unit_cost,
        )
        .await;
        if days_ago > 0 {
            backdate_completed_purchase(&pool, purchase_id, days_ago).await;
        }
    }

    // Supplier 3: partially paid purchase aged 45d (100 - 40 = 60.00 outstanding).
    let partial_id = create_supplier(&app, &cookie, "Partial Vendor", None, None).await;
    let (partial_purchase, _) = complete_on_account_purchase(
        &app, &cookie, partial_id, product_id, "1", "100.00", "100.00",
    )
    .await;
    backdate_completed_purchase(&pool, partial_purchase, 45).await;
    let (st, _, _) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{partial_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "40.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Supplier 4: advance credit only (balance = -45.00, available_credit = 45.00).
    let advance_id = create_supplier(&app, &cookie, "Advance Vendor", None, None).await;
    let (st, _, _) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{advance_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "45.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (status, _, body) = send(
        &app,
        "GET",
        "/api/v1/accounts/payables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "payables: {body}");

    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 3, "settled supplier must be excluded: {body}");

    // Sorted by balance DESC: 330.00, 60.00, -45.00.
    assert_eq!(items[0]["supplier_id"], aging_id.to_string());
    assert_eq!(items[0]["supplier_name"], "Aging Vendor");
    assert_eq!(items[0]["tax_id"], "30-99999999-9");
    assert_eq!(items[0]["is_active"], true);
    assert_eq!(items[0]["balance"], "330.00");
    assert_eq!(items[0]["available_credit"], "0.00");
    assert_eq!(items[0]["outstanding_total"], "330.00");
    assert_eq!(items[0]["aging"]["days_0_30"], "30.00");
    assert_eq!(items[0]["aging"]["days_31_60"], "90.00");
    assert_eq!(items[0]["aging"]["days_61_90"], "130.00");
    assert_eq!(items[0]["aging"]["days_90_plus"], "80.00");

    assert_eq!(items[1]["supplier_id"], partial_id.to_string());
    assert_eq!(items[1]["balance"], "60.00");
    assert_eq!(items[1]["available_credit"], "0.00");
    assert_eq!(items[1]["outstanding_total"], "60.00");
    assert_eq!(items[1]["aging"]["days_31_60"], "60.00");

    assert_eq!(items[2]["supplier_id"], advance_id.to_string());
    assert_eq!(items[2]["balance"], "-45.00");
    assert_eq!(items[2]["available_credit"], "45.00");
    assert_eq!(items[2]["outstanding_total"], "0.00");

    // Totals match sum across items.
    assert_eq!(body["total_balance"], "345.00");
    assert_eq!(body["total_available_credit"], "45.00");
    assert_eq!(body["total_outstanding"], "390.00");
    assert_eq!(body["aging"]["days_0_30"], "30.00");
    assert_eq!(body["aging"]["days_31_60"], "150.00");
    assert_eq!(body["aging"]["days_61_90"], "130.00");
    assert_eq!(body["aging"]["days_90_plus"], "80.00");
}

#[sqlx::test(migrations = "./migrations")]
async fn supplier_payment_allocation_rejects_decimal_max_without_panicking(pool: PgPool) {
    let (owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let product_id = seed_good(&pool, "Grain").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let supplier_id = create_supplier(&app, &cookie, "Grain Co", None, None).await;
    let (purchase_id, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "2",
        "50.00",
        "100.00",
    )
    .await;

    // Allocation exceeding numeric(14,2) on POST /payments -> 422 and no wallet movement.
    let (st, _, _) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "50.00",
            "allocations": [{ "purchase_id": purchase_id, "amount": Decimal::MAX.to_string() }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(supplier_wallet_movement_count(&pool, supplier_id).await, 0);

    // Direct record_payment with Decimal::MAX allocation must return AmountTooLarge, not panic.
    let (st, _, _created) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "50.00",
            "allocations": [{ "purchase_id": purchase_id, "amount": "10.00" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (wallet_id, wallet_account_id): (Uuid, Uuid) = sqlx::query_as(
        "SELECT w.id, w.ledger_account_id
         FROM payment_methods pm
         JOIN wallets w ON w.id = pm.wallet_id
         WHERE pm.id = $1",
    )
    .bind(method_id)
    .fetch_one(&pool)
    .await
    .unwrap();

    let mut tx = pool.begin().await.unwrap();
    let lock = organox::supplier_accounts::repository::lock_supplier(&mut tx, supplier_id)
        .await
        .unwrap();
    let res = organox::supplier_accounts::repository::record_payment(
        &mut tx,
        &lock,
        organox::supplier_accounts::repository::NewSupplierPayment {
            wallet_id,
            wallet_account_id,
            payment_method_id: method_id,
            amount: dec!(10.00),
            allocations: &[(purchase_id, Decimal::MAX)],
            idempotency_key: None,
            idempotency_hash: None,
            reference_number: None,
            note: None,
            created_by: owner_id,
        },
    )
    .await;
    assert!(matches!(
        res,
        Err(organox::supplier_accounts::repository::RepoError::AmountTooLarge { .. })
    ));
}

/// The supplier twin of the customer allocation guard: one payment entry may
/// back a purchase only once, and duplicate purchase allocations must surface as
/// `DuplicateAllocation`, not as an unmapped database error.
#[sqlx::test(migrations = "./migrations")]
async fn allocating_the_same_purchase_twice_is_a_typed_conflict(pool: PgPool) {
    let (owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let product_id = seed_good(&pool, "Grain").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let supplier_id = create_supplier(&app, &cookie, "Grain Co", None, None).await;
    let (purchase_id, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "10",
        "10.00",
        "100.00",
    )
    .await;

    let (wallet_id, wallet_account_id): (Uuid, Uuid) = sqlx::query_as(
        "SELECT w.id, w.ledger_account_id
         FROM payment_methods pm
         JOIN wallets w ON w.id = pm.wallet_id
         WHERE pm.id = $1",
    )
    .bind(method_id)
    .fetch_one(&pool)
    .await
    .unwrap();

    let mut tx = pool.begin().await.unwrap();
    let lock = organox::supplier_accounts::repository::lock_supplier(&mut tx, supplier_id)
        .await
        .unwrap();
    let res = organox::supplier_accounts::repository::record_payment(
        &mut tx,
        &lock,
        organox::supplier_accounts::repository::NewSupplierPayment {
            wallet_id,
            wallet_account_id,
            payment_method_id: method_id,
            amount: dec!(50.00),
            allocations: &[(purchase_id, dec!(10.00)), (purchase_id, dec!(10.00))],
            idempotency_key: None,
            idempotency_hash: None,
            reference_number: None,
            note: None,
            created_by: owner_id,
        },
    )
    .await;
    assert!(
        matches!(
            res,
            Err(organox::supplier_accounts::repository::RepoError::DuplicateAllocation {
                purchase_id: duplicated
            }) if duplicated == purchase_id
        ),
        "duplicate allocation of the same purchase must return DuplicateAllocation"
    );
    tx.rollback().await.unwrap();
}

#[sqlx::test(migrations = "./migrations")]
async fn supplier_payments_log_ignores_non_payment_cursor_from_same_supplier(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, _method_id) = seed_method(&pool, "Bank").await;
    let product_id = seed_good(&pool, "Flour").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let supplier_id = create_supplier(&app, &cookie, "Mill Co", None, None).await;
    let (_purchase_id, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "2",
        "50.00",
        "100.00",
    )
    .await;

    // Fetch the purchase_charge entry id from the statement — an entry of another kind
    // for this supplier must not become the payments cursor.
    let (st, _, stmt) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let charge_entry_id = stmt["entries"][0]["id"].as_str().unwrap();

    let (st, _, payments_page) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/payments?limit=1&before_id={charge_entry_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        payments_page.as_array().unwrap().is_empty(),
        "an entry of another kind of this supplier must not become the payments cursor"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn supplier_payment_with_omitted_or_empty_allocations_auto_allocates_oldest_first(
    pool: PgPool,
) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let product_id = seed_good(&pool, "Flour").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let supplier_id = create_supplier(&app, &cookie, "FIFO Supplier", None, None).await;
    let (p1, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "1",
        "100.00",
        "100.00",
    )
    .await;
    let (p2, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "1",
        "80.00",
        "80.00",
    )
    .await;
    backdate_completed_purchase(&pool, p1, 2).await;
    backdate_completed_purchase(&pool, p2, 1).await;

    // 1. Omitted `allocations` key settles oldest p1 (100) + 20 of p2.
    let (st, _, first) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "120.00",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "omitted allocations: {first}");
    assert_eq!(first["balance"], "60.00");
    assert_eq!(first["available_credit"], "0.00");
    let allocs = first["allocations"].as_array().expect("allocations");
    assert_eq!(allocs.len(), 2);
    assert_eq!(allocs[0]["purchase_id"], p1.to_string());
    assert_eq!(allocs[0]["outstanding"], "0.00");
    assert_eq!(allocs[1]["purchase_id"], p2.to_string());
    assert_eq!(allocs[1]["outstanding"], "60.00");

    // 2. Explicit `allocations: []` settles remainder of p2 (60).
    let (st, _, second) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "60.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "empty allocations: {second}");
    assert_eq!(second["balance"], "0.00");
    assert_eq!(second["available_credit"], "0.00");
    let allocs2 = second["allocations"].as_array().expect("allocations2");
    assert_eq!(allocs2.len(), 1);
    assert_eq!(allocs2[0]["purchase_id"], p2.to_string());
    assert_eq!(allocs2[0]["outstanding"], "0.00");
}

#[sqlx::test(migrations = "./migrations")]
async fn supplier_payment_partial_explicit_merges_with_fifo_remainder_across_purchases(
    pool: PgPool,
) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let product_id = seed_good(&pool, "Flour").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let supplier_id = create_supplier(&app, &cookie, "Merge Supplier", None, None).await;
    let (p1, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "1",
        "100.00",
        "100.00",
    )
    .await;
    let (p2, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "1",
        "100.00",
        "100.00",
    )
    .await;
    backdate_completed_purchase(&pool, p1, 2).await;
    backdate_completed_purchase(&pool, p2, 1).await;

    let (st, _, body) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "120.00",
            "allocations": [{ "purchase_id": p1, "amount": "30.00" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "merged fifo: {body}");
    assert_eq!(body["balance"], "80.00");
    assert_eq!(body["available_credit"], "0.00");
    let allocs = body["allocations"].as_array().expect("allocations");
    assert_eq!(
        allocs.len(),
        2,
        "must merge same purchase without duplicates"
    );
    assert_eq!(allocs[0]["purchase_id"], p1.to_string());
    assert_eq!(allocs[0]["outstanding"], "0.00");
    assert_eq!(allocs[1]["purchase_id"], p2.to_string());
    assert_eq!(allocs[1]["outstanding"], "80.00");
}

#[sqlx::test(migrations = "./migrations")]
async fn supplier_payment_overpayment_settles_open_purchases_and_leaves_surplus_credit(
    pool: PgPool,
) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let product_id = seed_good(&pool, "Flour").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let supplier_id = create_supplier(&app, &cookie, "Surplus Supplier", None, None).await;
    let (p1, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "1",
        "70.00",
        "70.00",
    )
    .await;
    let (p2, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "1",
        "50.00",
        "50.00",
    )
    .await;
    backdate_completed_purchase(&pool, p1, 2).await;
    backdate_completed_purchase(&pool, p2, 1).await;

    let (st, _, body) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "155.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "overpayment: {body}");
    assert_eq!(body["balance"], "-35.00");
    assert_eq!(body["available_credit"], "35.00");
    let allocs = body["allocations"].as_array().expect("allocations");
    assert_eq!(allocs.len(), 2);
    assert_eq!(allocs[0]["outstanding"], "0.00");
    assert_eq!(allocs[1]["outstanding"], "0.00");

    let pos = organox::supplier_accounts::repository::account_position(&pool, supplier_id)
        .await
        .expect("position");
    assert_eq!(pos.outstanding_total, Decimal::ZERO);
    assert_eq!(pos.available_credit, dec!(35.00));
    assert!(pos.is_consistent());
}

#[sqlx::test(migrations = "./migrations")]
async fn replayed_fifo_supplier_payment_returns_same_allocations(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let product_id = seed_good(&pool, "Flour").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let supplier_id = create_supplier(&app, &cookie, "Replay Supplier", None, None).await;
    let (p1, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "1",
        "80.00",
        "80.00",
    )
    .await;

    let payload = json!({
        "idempotency_key": "supplier-fifo-replay-1",
        "payment_method_id": method_id,
        "amount": "50.00",
    });

    let (s_first, _, first) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(payload.clone()),
    )
    .await;
    assert_eq!(s_first, StatusCode::CREATED, "first: {first}");
    assert_eq!(first["allocations"].as_array().unwrap().len(), 1);
    assert_eq!(first["allocations"][0]["purchase_id"], p1.to_string());
    assert_eq!(first["allocations"][0]["outstanding"], "30.00");

    let (s_replay, _, replay) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(payload),
    )
    .await;
    assert_eq!(s_replay, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["payment_id"], first["payment_id"]);
    assert_eq!(replay["allocations"], first["allocations"]);
}

/// Supplier account statements, open purchases, payment logs, and payment
/// detail expose document numbers (`purchases.doc_number`,
/// `purchase_returns.doc_number`, and `payments.doc_number`) alongside
/// `operational_payment_id` and `reference_number`.
#[sqlx::test(migrations = "./migrations")]
async fn supplier_account_statement_open_purchases_and_payments_expose_doc_numbers(pool: PgPool) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (_wallet_id, method_id) = seed_method(&pool, "Cash").await;
    let product_id = seed_good(&pool, "Flour").await;
    let app = app(pool);
    let cookie = login(&app, "owner", &pw).await;

    let supplier_id = create_supplier(&app, &cookie, "Doc Number Supplier", None, None).await;

    // Open and complete a purchase of 4 * 25.00 = 100.00 with 20.00 paid upfront and 80.00 on account.
    let (status, _, draft) =
        send(&app, "POST", "/api/v1/purchases/draft", Some(&cookie), None).await;
    assert_eq!(status, StatusCode::CREATED, "draft: {draft}");
    let purchase_id = Uuid::parse_str(draft["id"].as_str().expect("purchase id")).expect("uuid");

    let (status, _, body) = send(
        &app,
        "PUT",
        &format!("/api/v1/purchases/{purchase_id}/supplier"),
        Some(&cookie),
        Some(json!({ "supplier_id": supplier_id })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "supplier: {body}");

    let (status, _, body) = send(
        &app,
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/items"),
        Some(&cookie),
        Some(json!({
            "product_id": product_id,
            "quantity": "4",
            "unit_cost": "25.00",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "item: {body}");

    let (status, _, completed) = send(
        &app,
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/complete"),
        Some(&cookie),
        Some(json!({
            "payments": [{ "payment_method_id": method_id, "amount": "20.00" }],
            "on_account": "80.00",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "complete: {completed}");
    let purchase_doc_number = completed["doc_number"]
        .as_i64()
        .expect("purchase doc_number");
    assert_eq!(purchase_doc_number, 1);
    let upfront_payment_id = completed["payment_id"]
        .as_str()
        .expect("upfront payment_id")
        .to_string();
    let upfront_payment_doc_number = completed["payment_doc_number"]
        .as_i64()
        .expect("upfront payment_doc_number");
    assert_eq!(upfront_payment_doc_number, 1);

    // Issue a partial purchase return of 1 unit (25.00 cancelled from open payable).
    let (status, _, ret) = send(
        &app,
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&cookie),
        Some(json!({
            "reason": "Partial supplier return",
            "items": [{ "product_id": product_id, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "purchase return: {ret}");
    let pr_doc_number = ret["doc_number"]
        .as_i64()
        .expect("purchase return doc_number");
    assert_eq!(pr_doc_number, 1);

    // Verify open_purchases exposes purchase doc_number while the payable is still open (55.00).
    let (status, _, open_stmt) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "open statement: {open_stmt}");
    let open_purchases = open_stmt["outstanding_purchases"]
        .as_array()
        .expect("outstanding_purchases");
    assert_eq!(open_purchases.len(), 1);
    assert_eq!(open_purchases[0]["purchase_id"], purchase_id.to_string());
    assert_eq!(open_purchases[0]["doc_number"], purchase_doc_number);

    // Record a drawer supplier payment of 75.00: settles the remaining 55.00 open on
    // the purchase and leaves 20.00 as available credit.
    let (status, _, payment) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "75.00",
            "allocations": [{ "purchase_id": purchase_id, "amount": "55.00" }],
            "reference_number": "DRAWER-REF-1",
            "note": "settle purchase + advance",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "payment: {payment}");
    let payment_id = payment["payment_id"].as_str().expect("payment_id");
    let payment_op_id = payment["operational_payment_id"]
        .as_str()
        .expect("payment operational_payment_id");
    let payment_doc_number = payment["doc_number"].as_i64().expect("payment doc_number");
    assert_eq!(payment_doc_number, 2);
    assert_eq!(payment["reference_number"], "DRAWER-REF-1");

    // Issue a credit refund of 10.00 from the 20.00 available credit.
    let (status, _, refund) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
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
        let (status, _, stmt) = send(
            &app,
            "GET",
            &format!("/api/v1/suppliers/{supplier_id}/account?order={order}"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "statement ({order}): {stmt}");

        let entries = stmt["entries"].as_array().expect("entries");
        assert_eq!(entries.len(), 5, "entries ({order}): {stmt}");

        let purchase_charge = entries
            .iter()
            .find(|e| e["kind"] == "purchase_charge")
            .expect("purchase_charge entry");
        assert_eq!(purchase_charge["doc_number"], purchase_doc_number);
        assert_eq!(purchase_charge["operational_payment_id"], Value::Null);
        assert_eq!(purchase_charge["reference_number"], Value::Null);

        let return_entry = entries
            .iter()
            .find(|e| e["kind"] == "purchase_return")
            .expect("purchase_return entry");
        assert_eq!(return_entry["doc_number"], pr_doc_number);
        assert_eq!(return_entry["operational_payment_id"], Value::Null);
        assert_eq!(return_entry["reference_number"], Value::Null);

        let payment_entries: Vec<&Value> =
            entries.iter().filter(|e| e["kind"] == "payment").collect();
        assert_eq!(payment_entries.len(), 2);

        let upfront_entry = payment_entries
            .iter()
            .find(|e| e["purchase_id"] == purchase_id.to_string())
            .expect("upfront payment entry");
        assert_eq!(upfront_entry["doc_number"], upfront_payment_doc_number);
        assert_eq!(upfront_entry["operational_payment_id"], upfront_payment_id);
        assert_eq!(upfront_entry["reference_number"], Value::Null);

        let drawer_entry = payment_entries
            .iter()
            .find(|e| e["id"] == payment_id)
            .expect("drawer payment entry");
        assert_eq!(drawer_entry["doc_number"], payment_doc_number);
        assert_eq!(drawer_entry["operational_payment_id"], payment_op_id);
        assert_eq!(drawer_entry["reference_number"], "DRAWER-REF-1");

        let refund_entry = entries
            .iter()
            .find(|e| e["kind"] == "credit_refund")
            .expect("credit_refund entry");
        assert_eq!(refund_entry["doc_number"], refund_doc_number);
        assert_eq!(refund_entry["operational_payment_id"], refund_op_id);
        assert_eq!(refund_entry["reference_number"], "REFUND-REF-1");
    }

    // Verify payment log list and single-payment lookup expose operational payment metadata.
    let (status, _, payments_list) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "payments list: {payments_list}");
    assert_eq!(payments_list[0]["payment_id"], payment_id);
    assert_eq!(payments_list[0]["operational_payment_id"], payment_op_id);
    assert_eq!(payments_list[0]["doc_number"], payment_doc_number);
    assert_eq!(payments_list[0]["reference_number"], "DRAWER-REF-1");
    assert_eq!(
        payments_list[0]["allocations"][0]["purchase_doc_number"],
        purchase_doc_number
    );

    let (status, _, single_payment) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/payments/{payment_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "single payment: {single_payment}");
    assert_eq!(single_payment["payment_id"], payment_id);
    assert_eq!(single_payment["operational_payment_id"], payment_op_id);
    assert_eq!(single_payment["doc_number"], payment_doc_number);
    assert_eq!(single_payment["reference_number"], "DRAWER-REF-1");
    assert_eq!(
        single_payment["allocations"][0]["purchase_doc_number"],
        purchase_doc_number
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn supplier_payment_creates_operational_payment_validates_text_and_replays_idempotently(
    pool: PgPool,
) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let product_id = seed_good(&pool, "Grain").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let supplier_id = create_supplier(&app, &cookie, "Operational Mill", None, None).await;
    let (purchase_id, _) = complete_on_account_purchase(
        &app,
        &cookie,
        supplier_id,
        product_id,
        "1",
        "100.00",
        "100.00",
    )
    .await;

    // 1. Oversized reference_number (>120 chars) and oversized note (>500 chars) -> 400 with zero side effects.
    for (key, body) in [
        (
            "sp-ref-too-long",
            json!({
                "idempotency_key": "sp-ref-too-long",
                "payment_method_id": method_id,
                "amount": "40.00",
                "reference_number": "R".repeat(121),
            }),
        ),
        (
            "sp-note-too-long",
            json!({
                "idempotency_key": "sp-note-too-long",
                "payment_method_id": method_id,
                "amount": "40.00",
                "note": "N".repeat(501),
            }),
        ),
    ] {
        let (status, _, problem) = send(
            &app,
            "POST",
            &format!("/api/v1/suppliers/{supplier_id}/payments"),
            Some(&cookie),
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{key}: {problem}");
    }
    let payments_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM payments")
        .fetch_one(&pool)
        .await
        .unwrap();
    let tenders_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM payment_tenders")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(payments_count, 0);
    assert_eq!(tenders_count, 0);
    assert_eq!(supplier_wallet_movement_count(&pool, supplier_id).await, 0);

    // 2. Fresh supplier payment with padded reference_number and note creates payments + payment_tenders.
    let (status, _, first) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "sp-op-1",
            "payment_method_id": method_id,
            "amount": "40.00",
            "allocations": [{ "purchase_id": purchase_id, "amount": "40.00" }],
            "reference_number": "  WIRE-8801  ",
            "note": "  monthly settlement  ",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "first payment: {first}");
    let payment_id: Uuid = first["payment_id"]
        .as_str()
        .expect("payment_id")
        .parse()
        .unwrap();
    let wallet_movement_id: Uuid = first["wallet_movement_id"]
        .as_str()
        .expect("wallet_movement_id")
        .parse()
        .unwrap();
    let op_id: Uuid = first["operational_payment_id"]
        .as_str()
        .expect("operational_payment_id")
        .parse()
        .unwrap();
    let doc_number = first["doc_number"].as_i64().expect("doc_number");
    assert_eq!(doc_number, 1);
    assert_eq!(first["reference_number"], "WIRE-8801");
    assert_ne!(payment_id, op_id);

    // Verify payments header and payment_tenders row.
    let (kind, direction, total, p_customer, p_supplier, p_note): (
        String,
        String,
        Decimal,
        Option<Uuid>,
        Option<Uuid>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT kind, direction, total, customer_id, supplier_id, note
         FROM payments
         WHERE id = $1",
    )
    .bind(op_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kind, "supplier_payment");
    assert_eq!(direction, "outflow");
    assert_eq!(total, dec!(40.00));
    assert_eq!(p_customer, None);
    assert_eq!(p_supplier, Some(supplier_id));
    assert_eq!(p_note.as_deref(), Some("monthly settlement"));

    let (t_method, t_wallet, t_amount, t_line, t_ref, t_note): (
        Uuid,
        Uuid,
        Decimal,
        Uuid,
        Option<String>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT payment_method_id, wallet_id, amount, journal_line_id, reference_number, note
         FROM payment_tenders
         WHERE payment_id = $1",
    )
    .bind(op_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(t_method, method_id);
    assert_eq!(t_wallet, wallet_id);
    assert_eq!(t_amount, dec!(40.00));
    assert_eq!(t_line, wallet_movement_id);
    assert_eq!(t_ref.as_deref(), Some("WIRE-8801"));
    assert_eq!(t_note, None);

    // 3. Idempotent replay with trimmed/equivalent reference_number returns 200 without advancing sequence.
    let seq_before: i64 = sqlx::query_scalar("SELECT last_value FROM payments_doc_number_seq")
        .fetch_one(&pool)
        .await
        .unwrap();
    let (status, _, replay) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "sp-op-1",
            "payment_method_id": method_id,
            "amount": "40.00",
            "allocations": [{ "purchase_id": purchase_id, "amount": "40.00" }],
            "reference_number": "WIRE-8801",
            "note": "monthly settlement",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["payment_id"], first["payment_id"]);
    assert_eq!(replay["wallet_movement_id"], first["wallet_movement_id"]);
    assert_eq!(
        replay["operational_payment_id"],
        first["operational_payment_id"]
    );
    assert_eq!(replay["doc_number"], first["doc_number"]);
    assert_eq!(replay["reference_number"], "WIRE-8801");
    let seq_after: i64 = sqlx::query_scalar("SELECT last_value FROM payments_doc_number_seq")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(seq_after, seq_before);
    let payments_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM payments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(payments_count, 1);

    // 4. Replay with a different or missing reference_number -> 409 Conflict.
    for changed_ref in [json!("WIRE-9999"), Value::Null] {
        let (status, _, conflict) = send(
            &app,
            "POST",
            &format!("/api/v1/suppliers/{supplier_id}/payments"),
            Some(&cookie),
            Some(json!({
                "idempotency_key": "sp-op-1",
                "payment_method_id": method_id,
                "amount": "40.00",
                "allocations": [{ "purchase_id": purchase_id, "amount": "40.00" }],
                "reference_number": changed_ref,
                "note": "monthly settlement",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "conflict: {conflict}");
    }

    // 5. Blank reference_number normalizes to null.
    let (status, _, blank) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "sp-blank-ref",
            "payment_method_id": method_id,
            "amount": "20.00",
            "reference_number": "   ",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "blank ref: {blank}");
    assert_eq!(blank["doc_number"], 2);
    assert_eq!(blank["reference_number"], Value::Null);
}

#[sqlx::test(migrations = "./migrations")]
async fn baseline_supplier_payment_without_payments_header_replays_cleanly(pool: PgPool) {
    let (owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool, "Cash").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;
    let supplier_id = create_supplier(&app, &cookie, "Baseline Supplier", None, None).await;

    let supplier_acct: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM suppliers WHERE id = $1")
            .bind(supplier_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let wallet_acct: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(&pool)
            .await
            .unwrap();

    // Post a legacy supplier payment directly in journal_entries with NO payments header.
    let legacy_hash = organox::money::payment_idempotency_hash(
        method_id,
        dec!(55.00),
        &[],
        Some("legacy payment"),
        None,
    );
    let cash_line = organox::ledger::NewJournalLine::credit(
        wallet_acct,
        organox::ledger::JournalLineKind::CashLeg,
        dec!(55.00),
    )
    .with_payment_method(Some(method_id));
    let payment_line = organox::ledger::NewJournalLine::debit(
        supplier_acct,
        organox::ledger::JournalLineKind::Payment,
        dec!(55.00),
    )
    .with_counterpart(cash_line.id);
    let cash_line_id = cash_line.id;
    let payment_line_id = payment_line.id;

    let mut tx = pool.begin().await.unwrap();
    organox::ledger::post_entry(
        &mut tx,
        organox::ledger::NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: organox::ledger::JournalEntryType::Payment,
            source: organox::ledger::JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: Some(supplier_acct),
            idempotency_key: Some("legacy-sp-1"),
            idempotency_hash: Some(&legacy_hash),
            note: Some("legacy payment"),
            created_by: owner_id,
            lines: vec![cash_line, payment_line],
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Replay with matching payload (blank reference_number normalizes to None) -> 200 with null payment metadata.
    let (status, _, replay) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "legacy-sp-1",
            "payment_method_id": method_id,
            "amount": "55.00",
            "note": "legacy payment",
            "reference_number": "   ",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "legacy replay: {replay}");
    assert_eq!(replay["payment_id"], payment_line_id.to_string());
    assert_eq!(replay["wallet_movement_id"], cash_line_id.to_string());
    assert_eq!(replay["operational_payment_id"], Value::Null);
    assert_eq!(replay["doc_number"], Value::Null);
    assert_eq!(replay["reference_number"], Value::Null);

    // Replaying the legacy key with a non-blank reference_number -> 409 Conflict.
    let (status, _, conflict) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "legacy-sp-1",
            "payment_method_id": method_id,
            "amount": "55.00",
            "note": "legacy payment",
            "reference_number": "NEW-REF",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "legacy conflict: {conflict}");
}

#[sqlx::test(migrations = "./migrations")]
async fn supplier_credit_refund_creates_operational_payment_validates_text_and_replays_idempotently(
    pool: PgPool,
) {
    let (_owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool, "Bank").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;
    let supplier_id = create_supplier(&app, &cookie, "Refund Operational Mill", None, None).await;

    // Seed advance credit of 100.00 via a supplier payment (doc_number = 1).
    let (status, _, seed_pay) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "100.00",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "seed payment: {seed_pay}");
    let seq_after_payment: i64 =
        sqlx::query_scalar("SELECT last_value FROM payments_doc_number_seq")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(seq_after_payment, 1);

    // 1. Oversized reference_number (>120 chars) and oversized note (>500 chars) -> 400 with zero side effects.
    for (key, body) in [
        (
            "scr-ref-too-long",
            json!({
                "idempotency_key": "scr-ref-too-long",
                "payment_method_id": method_id,
                "amount": "25.00",
                "note": "return supplier advance",
                "reference_number": "X".repeat(121),
            }),
        ),
        (
            "scr-note-too-long",
            json!({
                "idempotency_key": "scr-note-too-long",
                "payment_method_id": method_id,
                "amount": "25.00",
                "note": "N".repeat(501),
            }),
        ),
    ] {
        let (status, _, problem) = send(
            &app,
            "POST",
            &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
            Some(&cookie),
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{key}: {problem}");
    }
    let seq_after_reject: i64 =
        sqlx::query_scalar("SELECT last_value FROM payments_doc_number_seq")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(seq_after_reject, seq_after_payment);
    let refund_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM payments WHERE kind = 'supplier_credit_refund'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(refund_count, 0);

    // 2. Fresh credit refund with padded reference_number and note creates payments + payment_tenders.
    let (status, _, first) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "scr-op-1",
            "payment_method_id": method_id,
            "amount": "35.00",
            "note": "  return supplier advance  ",
            "reference_number": "  SCR-REF-42  ",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "first refund: {first}");
    let refund_id: Uuid = first["refund_id"]
        .as_str()
        .expect("refund_id")
        .parse()
        .unwrap();
    let wallet_movement_id: Uuid = first["wallet_movement_id"]
        .as_str()
        .expect("wallet_movement_id")
        .parse()
        .unwrap();
    let op_id: Uuid = first["operational_payment_id"]
        .as_str()
        .expect("operational_payment_id")
        .parse()
        .unwrap();
    let doc_number = first["doc_number"].as_i64().expect("doc_number");
    assert_eq!(doc_number, 2);
    assert_eq!(first["reference_number"], "SCR-REF-42");
    assert_ne!(refund_id, op_id);

    let (kind, direction, total, p_customer, p_supplier, p_note): (
        String,
        String,
        Decimal,
        Option<Uuid>,
        Option<Uuid>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT kind, direction, total, customer_id, supplier_id, note
         FROM payments
         WHERE id = $1",
    )
    .bind(op_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kind, "supplier_credit_refund");
    assert_eq!(direction, "inflow");
    assert_eq!(total, dec!(35.00));
    assert_eq!(p_customer, None);
    assert_eq!(p_supplier, Some(supplier_id));
    assert_eq!(p_note.as_deref(), Some("return supplier advance"));

    let (t_method, t_wallet, t_amount, t_line, t_ref, t_note): (
        Uuid,
        Uuid,
        Decimal,
        Uuid,
        Option<String>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT payment_method_id, wallet_id, amount, journal_line_id, reference_number, note
         FROM payment_tenders
         WHERE payment_id = $1",
    )
    .bind(op_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(t_method, method_id);
    assert_eq!(t_wallet, wallet_id);
    assert_eq!(t_amount, dec!(35.00));
    assert_eq!(t_line, wallet_movement_id);
    assert_eq!(t_ref.as_deref(), Some("SCR-REF-42"));
    assert_eq!(t_note, None);

    // 3. Idempotent replay returns identical metadata without advancing sequence.
    let seq_before_replay: i64 =
        sqlx::query_scalar("SELECT last_value FROM payments_doc_number_seq")
            .fetch_one(&pool)
            .await
            .unwrap();
    let (status, _, replay) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "scr-op-1",
            "payment_method_id": method_id,
            "amount": "35.00",
            "note": "return supplier advance",
            "reference_number": "SCR-REF-42",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["refund_id"], first["refund_id"]);
    assert_eq!(replay["wallet_movement_id"], first["wallet_movement_id"]);
    assert_eq!(
        replay["operational_payment_id"],
        first["operational_payment_id"]
    );
    assert_eq!(replay["doc_number"], first["doc_number"]);
    assert_eq!(replay["reference_number"], "SCR-REF-42");
    let seq_after_replay: i64 =
        sqlx::query_scalar("SELECT last_value FROM payments_doc_number_seq")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(seq_after_replay, seq_before_replay);

    // 4. Replay with a different or missing reference_number -> 409 Conflict.
    for changed_ref in [json!("SCR-REF-99"), Value::Null] {
        let (status, _, conflict) = send(
            &app,
            "POST",
            &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
            Some(&cookie),
            Some(json!({
                "idempotency_key": "scr-op-1",
                "payment_method_id": method_id,
                "amount": "35.00",
                "note": "return supplier advance",
                "reference_number": changed_ref,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "conflict: {conflict}");
    }

    // 5. Blank reference_number normalizes to null.
    let (status, _, blank) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "scr-blank-ref",
            "payment_method_id": method_id,
            "amount": "15.00",
            "note": "second supplier refund",
            "reference_number": "   ",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "blank ref: {blank}");
    assert_eq!(blank["doc_number"], 3);
    assert_eq!(blank["reference_number"], Value::Null);
}

#[sqlx::test(migrations = "./migrations")]
async fn baseline_supplier_credit_refund_without_payments_header_replays_cleanly(pool: PgPool) {
    let (owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool, "Cash").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;
    let supplier_id = create_supplier(&app, &cookie, "Baseline Refund Mill", None, None).await;

    // Seed unapplied advance credit via a normal supplier payment first.
    let (status, _, pay) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "60.00",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "seed payment: {pay}");
    let payment_line_id: Uuid = pay["payment_id"].as_str().unwrap().parse().unwrap();

    let supplier_acct: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM suppliers WHERE id = $1")
            .bind(supplier_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let wallet_acct: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(&pool)
            .await
            .unwrap();

    // Post a legacy credit refund directly in journal_entries + ledger_allocations with NO payments row.
    let legacy_hash = organox::money::credit_refund_idempotency_hash(
        method_id,
        dec!(20.00),
        "legacy supplier refund",
        None,
    );
    let cash_line = organox::ledger::NewJournalLine::debit(
        wallet_acct,
        organox::ledger::JournalLineKind::CashLeg,
        dec!(20.00),
    )
    .with_payment_method(Some(method_id));
    let refund_line = organox::ledger::NewJournalLine::credit(
        supplier_acct,
        organox::ledger::JournalLineKind::CreditRefund,
        dec!(20.00),
    )
    .with_counterpart(cash_line.id);
    let cash_line_id = cash_line.id;
    let refund_line_id = refund_line.id;

    let mut tx = pool.begin().await.unwrap();
    organox::ledger::post_entry(
        &mut tx,
        organox::ledger::NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: organox::ledger::JournalEntryType::CreditRefund,
            source: organox::ledger::JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: Some(supplier_acct),
            idempotency_key: Some("legacy-scr-1"),
            idempotency_hash: Some(&legacy_hash),
            note: Some("legacy supplier refund"),
            created_by: owner_id,
            lines: vec![cash_line, refund_line],
        },
    )
    .await
    .unwrap();
    organox::ledger::insert_allocations(
        &mut tx,
        &[organox::ledger::NewAllocation {
            source_line_id: payment_line_id,
            target_line_id: refund_line_id,
            amount: dec!(20.00),
        }],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Replay with matching payload -> 200 with null operational payment metadata.
    let (status, _, replay) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "legacy-scr-1",
            "payment_method_id": method_id,
            "amount": "20.00",
            "note": "legacy supplier refund",
            "reference_number": "   ",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "legacy replay: {replay}");
    assert_eq!(replay["refund_id"], refund_line_id.to_string());
    assert_eq!(replay["wallet_movement_id"], cash_line_id.to_string());
    assert_eq!(replay["operational_payment_id"], Value::Null);
    assert_eq!(replay["doc_number"], Value::Null);
    assert_eq!(replay["reference_number"], Value::Null);

    // Replaying the legacy key with a non-blank reference_number -> 409 Conflict.
    let (status, _, conflict) = send(
        &app,
        "POST",
        &format!("/api/v1/suppliers/{supplier_id}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "legacy-scr-1",
            "payment_method_id": method_id,
            "amount": "20.00",
            "note": "legacy supplier refund",
            "reference_number": "NEW-REF",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "legacy conflict: {conflict}");
}

/// Legacy baseline supplier payments and credit refunds stored in
/// `journal_entries` without a `payments` header remain fully readable on
/// account statements, payment logs, and payment detail with `null` payment
/// metadata.
#[sqlx::test(migrations = "./migrations")]
async fn baseline_supplier_payment_and_credit_refund_without_payments_header_read_cleanly(
    pool: PgPool,
) {
    let (owner_id, pw) = seed_owner(&pool).await;
    let (wallet_id, method_id) = seed_method(&pool, "Cash").await;
    let app = app(pool.clone());
    let cookie = login(&app, "owner", &pw).await;

    let supplier_id = create_supplier(&app, &cookie, "Baseline Read Supplier", None, None).await;
    let supplier_acct: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM suppliers WHERE id = $1")
            .bind(supplier_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let wallet_acct: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(&pool)
            .await
            .unwrap();

    // 1. Insert a baseline supplier payment directly into the ledger without a `payments` row.
    let pay_cash = organox::ledger::NewJournalLine::credit(
        wallet_acct,
        organox::ledger::JournalLineKind::CashLeg,
        dec!(50.00),
    )
    .with_payment_method(Some(method_id));
    let pay_ap = organox::ledger::NewJournalLine::debit(
        supplier_acct,
        organox::ledger::JournalLineKind::Payment,
        dec!(50.00),
    )
    .with_counterpart(pay_cash.id);
    let pay_line_id = pay_ap.id;

    let mut tx = pool.begin().await.unwrap();
    organox::ledger::post_entry(
        &mut tx,
        organox::ledger::NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: organox::ledger::JournalEntryType::Payment,
            source: organox::ledger::JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("baseline payment"),
            created_by: owner_id,
            lines: vec![pay_cash, pay_ap],
        },
    )
    .await
    .unwrap();

    // 2. Insert a baseline credit refund directly into the ledger without a `payments` row.
    let ref_cash = organox::ledger::NewJournalLine::debit(
        wallet_acct,
        organox::ledger::JournalLineKind::CashLeg,
        dec!(20.00),
    )
    .with_payment_method(Some(method_id));
    let ref_ap = organox::ledger::NewJournalLine::credit(
        supplier_acct,
        organox::ledger::JournalLineKind::CreditRefund,
        dec!(20.00),
    )
    .with_counterpart(ref_cash.id);
    let ref_line_id = ref_ap.id;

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
            lines: vec![ref_cash, ref_ap],
        },
    )
    .await
    .unwrap();
    organox::ledger::insert_allocations(
        &mut tx,
        &[organox::ledger::NewAllocation {
            source_line_id: pay_line_id,
            target_line_id: ref_line_id,
            amount: dec!(20.00),
        }],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Statement reads both baseline lines cleanly in both orders.
    for order in ["oldest_first", "newest_first"] {
        let (status, _, stmt) = send(
            &app,
            "GET",
            &format!("/api/v1/suppliers/{supplier_id}/account?order={order}"),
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

    // Payment list and detail read the baseline payment cleanly with null payment fields.
    let (status, _, list) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "baseline list: {list}");
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["payment_id"], pay_line_id.to_string());
    assert_eq!(list[0]["operational_payment_id"], Value::Null);
    assert_eq!(list[0]["doc_number"], Value::Null);
    assert_eq!(list[0]["reference_number"], Value::Null);

    let (status, _, detail) = send(
        &app,
        "GET",
        &format!("/api/v1/suppliers/{supplier_id}/payments/{pay_line_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "baseline detail: {detail}");
    assert_eq!(detail["payment_id"], pay_line_id.to_string());
    assert_eq!(detail["operational_payment_id"], Value::Null);
    assert_eq!(detail["doc_number"], Value::Null);
    assert_eq!(detail["reference_number"], Value::Null);
}
