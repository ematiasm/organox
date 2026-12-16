//! Payments integration tests.
//!
//! What these protect, in order of importance:
//!  1. The balance is the signed sum of the movements, always.
//!  2. A rejected movement leaves no trace: no row, no balance change.
//!  3. Repointing a method never moves money that was already collected.
//!  4. The ledger cannot be rewritten.

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{app, test_password};
use organox::auth::model::Role;
use organox::auth::repository::{self, NewUser};
use organox::auth::{password, validation};
use organox::payments::model::WalletMovementKind;
use organox::payments::repository as ledger;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const USERNAME: &str = "owner";

async fn seed_owner(pool: &PgPool, password: &str) {
    let username = validation::ValidatedUsername::parse(USERNAME).expect("username");
    let display_name = validation::ValidatedDisplayName::parse("Owner").expect("display_name");
    let hash = password::hash(password).expect("hash");
    repository::create_user(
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
}

async fn login(pool: &PgPool) -> String {
    let password = test_password();
    seed_owner(pool, &password).await;
    let response = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "username": USERNAME, "password": password }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

/// One HTTP round trip. Returns the status and the parsed body (if any).
async fn call(
    pool: &PgPool,
    cookie: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", cookie);
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }

    let request = builder
        .body(
            body.map(|body| Body::from(body.to_string()))
                .unwrap_or_else(Body::empty),
        )
        .unwrap();

    let response = app(pool.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

async fn create_wallet(pool: &PgPool, cookie: &str, name: &str) -> Uuid {
    let (status, body) = call(
        pool,
        cookie,
        "POST",
        "/api/v1/wallets",
        Some(json!({ "name": name })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn create_method(pool: &PgPool, cookie: &str, name: &str, wallet: Uuid) -> Uuid {
    let (status, body) = call(
        pool,
        cookie,
        "POST",
        "/api/v1/payment-methods",
        Some(json!({ "name": name, "wallet_id": wallet })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn record(pool: &PgPool, cookie: &str, wallet: Uuid, kind: &str, amount: &str) -> StatusCode {
    let (status, _) = call(
        pool,
        cookie,
        "POST",
        &format!("/api/v1/wallets/{wallet}/movements"),
        Some(json!({ "kind": kind, "amount": amount })),
    )
    .await;
    status
}

async fn balance(pool: &PgPool, cookie: &str, wallet: Uuid) -> String {
    let (status, body) = call(
        pool,
        cookie,
        "GET",
        &format!("/api/v1/wallets/{wallet}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    body["balance"].as_str().unwrap().to_string()
}

async fn movement_count(pool: &PgPool, wallet: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*)
         FROM journal_lines jl
         JOIN wallets w ON w.ledger_account_id = jl.account_id
         WHERE w.id = $1 AND jl.line_kind = 'cash_leg'",
    )
    .bind(wallet)
    .fetch_one(pool)
    .await
    .unwrap()
}

// --- Authentication -----------------------------------------------------

#[sqlx::test]
async fn payments_endpoints_require_a_session(pool: PgPool) {
    for uri in ["/api/v1/wallets", "/api/v1/payment-methods"] {
        let response = app(pool.clone())
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "GET {uri}");
    }
}

// --- Wallets ------------------------------------------------------------

/// "Caja" and "caja" are the same wallet; two of them would split the balance.
#[sqlx::test]
async fn a_duplicate_wallet_name_is_rejected_ignoring_case(pool: PgPool) {
    let cookie = login(&pool).await;
    create_wallet(&pool, &cookie, "Caja").await;

    let (status, body) = call(
        &pool,
        &cookie,
        "POST",
        "/api/v1/wallets",
        Some(json!({ "name": "caja" })),
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["detail"], "the name is already in use");

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM wallets")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1, "the rejected wallet must not be stored");
}

#[sqlx::test]
async fn a_blank_wallet_name_is_rejected(pool: PgPool) {
    let cookie = login(&pool).await;

    let (status, body) = call(
        &pool,
        &cookie,
        "POST",
        "/api/v1/wallets",
        Some(json!({ "name": "   " })),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["detail"], "the name must not be blank");
}

#[sqlx::test]
async fn a_wallet_can_be_deactivated_and_is_hidden_unless_requested(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Caja").await;

    let (status, _) = call(
        &pool,
        &cookie,
        "PATCH",
        &format!("/api/v1/wallets/{wallet}"),
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, active) = call(&pool, &cookie, "GET", "/api/v1/wallets", None).await;
    assert_eq!(active.as_array().unwrap().len(), 0);

    let (_, all) = call(
        &pool,
        &cookie,
        "GET",
        "/api/v1/wallets?include_inactive=true",
        None,
    )
    .await;
    assert_eq!(all.as_array().unwrap().len(), 1);
    assert_eq!(all[0]["is_active"], false);
    // The wallet is still there. Nothing is deleted.
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM wallets")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[sqlx::test]
async fn an_unknown_wallet_is_not_found(pool: PgPool) {
    let cookie = login(&pool).await;
    let missing = Uuid::now_v7();

    let (get_status, _) = call(
        &pool,
        &cookie,
        "GET",
        &format!("/api/v1/wallets/{missing}"),
        None,
    )
    .await;
    assert_eq!(get_status, StatusCode::NOT_FOUND);

    let (movement_status, _) = call(
        &pool,
        &cookie,
        "POST",
        &format!("/api/v1/wallets/{missing}/movements"),
        Some(json!({ "kind": "expense", "amount": "10.00" })),
    )
    .await;
    assert_eq!(movement_status, StatusCode::NOT_FOUND);

    let (method_status, _) = call(
        &pool,
        &cookie,
        "POST",
        "/api/v1/payment-methods",
        Some(json!({ "name": "Cash", "wallet_id": missing })),
    )
    .await;
    assert_eq!(
        method_status,
        StatusCode::NOT_FOUND,
        "a method needs a real wallet"
    );
}

// --- Balance ------------------------------------------------------------

/// The balance is the signed sum, not a counter someone has to remember to
/// update.
#[sqlx::test]
async fn balance_is_the_signed_sum_of_the_movements(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Caja").await;

    assert_eq!(balance(&pool, &cookie, wallet).await, "0.00");

    assert_eq!(
        record(&pool, &cookie, wallet, "adjustment_in", "250.00").await,
        StatusCode::CREATED
    );
    assert_eq!(
        record(&pool, &cookie, wallet, "expense", "100.00").await,
        StatusCode::CREATED
    );

    assert_eq!(balance(&pool, &cookie, wallet).await, "150.00");

    let (_, movements) = call(
        &pool,
        &cookie,
        "GET",
        &format!("/api/v1/wallets/{wallet}/movements"),
        None,
    )
    .await;
    let rows = movements.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    // Newest first, with the sign already applied for the client.
    assert_eq!(rows[0]["kind"], "expense");
    assert_eq!(rows[0]["amount"], "100.00");
    assert_eq!(rows[0]["signed_amount"], "-100.00");
    assert_eq!(rows[1]["signed_amount"], "250.00");
}

/// The cursor is the id of the last row the caller received, sent as
/// `before_id`. Pages must not overlap, must not skip a row, and the
/// newest-first order must hold across the walk.
#[sqlx::test]
async fn wallet_movements_page_with_before_id_and_reject_unknown_wallet(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Cash Drawer").await;

    // Seeded oldest to newest: the pages must read them back in reverse.
    assert_eq!(
        record(&pool, &cookie, wallet, "adjustment_in", "100.00").await,
        StatusCode::CREATED
    );
    assert_eq!(
        record(&pool, &cookie, wallet, "expense", "25.00").await,
        StatusCode::CREATED
    );
    assert_eq!(
        record(&pool, &cookie, wallet, "adjustment_in", "50.00").await,
        StatusCode::CREATED
    );

    let (s0, page0) = call(
        &pool,
        &cookie,
        "GET",
        &format!("/api/v1/wallets/{wallet}/movements?limit=1"),
        None,
    )
    .await;
    assert_eq!(s0, StatusCode::OK);
    let page0 = page0.as_array().unwrap();
    assert_eq!(page0.len(), 1);
    assert_eq!(page0[0]["amount"], "50.00");
    assert!(page0[0]["operator"]["id"].as_str().is_some());
    assert!(page0[0]["operator"]["display_name"].as_str().is_some());
    assert!(page0[0].get("created_by").is_none());
    let newest: Uuid = Uuid::parse_str(page0[0]["id"].as_str().unwrap()).unwrap();

    let (s1, page1) = call(
        &pool,
        &cookie,
        "GET",
        &format!("/api/v1/wallets/{wallet}/movements?limit=1&before_id={newest}"),
        None,
    )
    .await;
    assert_eq!(s1, StatusCode::OK);
    let page1 = page1.as_array().unwrap();
    assert_eq!(page1.len(), 1);
    assert_eq!(page1[0]["kind"], "expense");
    assert_eq!(page1[0]["amount"], "25.00");
    let middle: Uuid = Uuid::parse_str(page1[0]["id"].as_str().unwrap()).unwrap();
    assert_ne!(
        middle, newest,
        "the page after a cursor must not repeat the row the cursor names"
    );

    let (s2, page2) = call(
        &pool,
        &cookie,
        "GET",
        &format!("/api/v1/wallets/{wallet}/movements?limit=1&before_id={middle}"),
        None,
    )
    .await;
    assert_eq!(s2, StatusCode::OK);
    let page2 = page2.as_array().unwrap();
    assert_eq!(page2.len(), 1);
    assert_eq!(page2[0]["amount"], "100.00");
    let oldest: Uuid = Uuid::parse_str(page2[0]["id"].as_str().unwrap()).unwrap();
    assert_ne!(oldest, newest);
    assert_ne!(
        oldest, middle,
        "the pages must not overlap: every id appears once"
    );
    // The three pages read 50.00, 25.00, 100.00 — the seeded ledger in reverse —
    // so the walk has no gap and the newest-first order holds.

    // Past the oldest row the log ends the way a paging client expects: 200 and
    // an empty array, never an error or the last row again.
    let (s_beyond, beyond) = call(
        &pool,
        &cookie,
        "GET",
        &format!("/api/v1/wallets/{wallet}/movements?limit=1&before_id={oldest}"),
        None,
    )
    .await;
    assert_eq!(s_beyond, StatusCode::OK);
    assert!(beyond.as_array().unwrap().is_empty());

    // A cursor nobody holds is an empty page, not an error: the probe that
    // resolves it finds no such row.
    let (s_unknown, unknown) = call(
        &pool,
        &cookie,
        "GET",
        &format!(
            "/api/v1/wallets/{wallet}/movements?limit=1&before_id={}",
            Uuid::now_v7()
        ),
        None,
    )
    .await;
    assert_eq!(s_unknown, StatusCode::OK);
    assert!(unknown.as_array().unwrap().is_empty());

    // The cursor probe carries the wallet predicate, so a row from another
    // wallet's ledger cannot become this one's cursor: the page is empty.
    let other = create_wallet(&pool, &cookie, "Other Drawer").await;
    assert_eq!(
        record(&pool, &cookie, other, "adjustment_in", "5.00").await,
        StatusCode::CREATED
    );
    let (_, other_movements) = call(
        &pool,
        &cookie,
        "GET",
        &format!("/api/v1/wallets/{other}/movements"),
        None,
    )
    .await;
    let foreign: Uuid = Uuid::parse_str(other_movements[0]["id"].as_str().unwrap()).unwrap();
    let (s_foreign, foreign_page) = call(
        &pool,
        &cookie,
        "GET",
        &format!("/api/v1/wallets/{wallet}/movements?limit=1&before_id={foreign}"),
        None,
    )
    .await;
    assert_eq!(s_foreign, StatusCode::OK);
    assert!(
        foreign_page.as_array().unwrap().is_empty(),
        "a foreign wallet's row must not become this wallet's cursor"
    );

    // Lightweight existence probe must still return 404 for an unknown wallet.
    let missing = Uuid::now_v7();
    let (s_missing, _) = call(
        &pool,
        &cookie,
        "GET",
        &format!("/api/v1/wallets/{missing}/movements"),
        None,
    )
    .await;
    assert_eq!(s_missing, StatusCode::NOT_FOUND);
}

/// The point of the cursor: a ledger deeper than one page can be walked to
/// its oldest row, one bounded index probe per page.
#[sqlx::test]
async fn wallet_movements_walk_with_before_id_reaches_the_oldest_row(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Walk Drawer").await;

    // 7 movements and a 3-row page: the walk must take 3 + 3 + 1 and stop.
    let mut seeded: Vec<String> = Vec::new();
    for i in 1..=7 {
        let amount = format!("{i}0.00");
        assert_eq!(
            record(&pool, &cookie, wallet, "adjustment_in", &amount).await,
            StatusCode::CREATED
        );
        seeded.push(amount);
    }

    let mut visited: Vec<String> = Vec::new();
    let mut before_id: Option<Uuid> = None;
    let mut reached_short_page = false;
    for _ in 0..10 {
        let uri = match before_id {
            Some(id) => format!("/api/v1/wallets/{wallet}/movements?limit=3&before_id={id}"),
            None => format!("/api/v1/wallets/{wallet}/movements?limit=3"),
        };
        let (status, body) = call(&pool, &cookie, "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let page = body.as_array().unwrap();

        let full = page.len() == 3;
        for row in page {
            visited.push(row["amount"].as_str().unwrap().to_string());
            before_id = Some(Uuid::parse_str(row["id"].as_str().unwrap()).unwrap());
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
        "the walk must visit every movement exactly once, newest first, and reach the oldest; a repeated amount is an overlap, a missing one is a gap"
    );

    // `offset` no longer exists on this log: a stale client still sending it
    // is rejected loudly instead of silently reading the first page.
    let (stale_status, stale_body) = call(
        &pool,
        &cookie,
        "GET",
        &format!("/api/v1/wallets/{wallet}/movements?limit=1&offset=1"),
        None,
    )
    .await;
    assert_eq!(stale_status, StatusCode::BAD_REQUEST, "body: {stale_body}");
}

#[sqlx::test]
async fn list_movements_service_clamps_limit(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Clamp Drawer").await;

    assert_eq!(
        record(&pool, &cookie, wallet, "adjustment_in", "10.00").await,
        StatusCode::CREATED
    );
    assert_eq!(
        record(&pool, &cookie, wallet, "adjustment_in", "20.00").await,
        StatusCode::CREATED
    );

    let zero_limit = organox::payments::service::list_movements(&pool, wallet, 0, None)
        .await
        .expect("service clamps a zero limit to one");
    assert_eq!(zero_limit.len(), 1);
    assert_eq!(zero_limit[0].amount, dec!(20.00));

    let neg_limit = organox::payments::service::list_movements(&pool, wallet, -10, None)
        .await
        .expect("service clamps a negative limit to one");
    assert_eq!(neg_limit.len(), 1);
}

/// Recording what happened is not the same as allowing it: an expense is
/// accepted even if the wallet does not hold that much, and the negative
/// balance is the honest answer.
#[sqlx::test]
async fn an_expense_can_leave_a_wallet_negative(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Caja").await;

    assert_eq!(
        record(&pool, &cookie, wallet, "expense", "50.00").await,
        StatusCode::CREATED
    );

    assert_eq!(balance(&pool, &cookie, wallet).await, "-50.00");
}

/// A collection enters the ledger only by charging a sale: that is the only
/// path that also deducts stock and freezes a total.
#[sqlx::test]
async fn a_sale_payment_cannot_be_typed_by_hand(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Caja").await;

    let (status, body) = call(
        &pool,
        &cookie,
        "POST",
        &format!("/api/v1/wallets/{wallet}/movements"),
        Some(json!({ "kind": "sale_payment", "amount": "100.00" })),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body["detail"],
        "a sale payment is recorded by charging a sale, not by hand"
    );
    assert_eq!(movement_count(&pool, wallet).await, 0);
    assert_eq!(balance(&pool, &cookie, wallet).await, "0.00");
}

/// Every kind that cannot be typed by hand names its own recording path. A
/// purchase refund is not a sale payment, and telling the operator it is would
/// leave them with no idea what to do instead.
#[sqlx::test]
async fn a_purchase_refund_rejection_names_the_purchase_return_path(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Caja").await;

    let (status, body) = call(
        &pool,
        &cookie,
        "POST",
        &format!("/api/v1/wallets/{wallet}/movements"),
        Some(json!({ "kind": "purchase_refund", "amount": "100.00" })),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body["detail"],
        "a purchase refund is recorded by a purchase return, not by hand"
    );
    assert_eq!(movement_count(&pool, wallet).await, 0);
}

#[sqlx::test]
async fn a_zero_amount_is_rejected_and_nothing_is_written(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Caja").await;

    assert_eq!(
        record(&pool, &cookie, wallet, "expense", "0.00").await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        record(&pool, &cookie, wallet, "expense", "-5.00").await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(movement_count(&pool, wallet).await, 0);
}

// --- Payment methods ----------------------------------------------------

/// A new method is a row. This test is the whole point of not using an enum:
/// nothing here needs a migration.
#[sqlx::test]
async fn a_payment_method_shows_its_wallet_and_can_be_repointed(pool: PgPool) {
    let cookie = login(&pool).await;
    let cash_box = create_wallet(&pool, &cookie, "Caja").await;
    let bank = create_wallet(&pool, &cookie, "Banco").await;

    let method = create_method(&pool, &cookie, "Cash", cash_box).await;

    let (_, list) = call(&pool, &cookie, "GET", "/api/v1/payment-methods", None).await;
    let rows = list.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["wallet_id"], cash_box.to_string());
    assert_eq!(rows[0]["wallet_name"], "Caja");

    // Money collected before the move stays where it was collected.
    assert_eq!(
        record(&pool, &cookie, cash_box, "adjustment_in", "10.00").await,
        StatusCode::CREATED
    );

    let (status, _) = call(
        &pool,
        &cookie,
        "PATCH",
        &format!("/api/v1/payment-methods/{method}"),
        Some(json!({ "wallet_id": bank })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, list) = call(&pool, &cookie, "GET", "/api/v1/payment-methods", None).await;
    assert_eq!(list[0]["wallet_id"], bank.to_string());
    assert_eq!(list[0]["wallet_name"], "Banco");

    // The already-recorded movement did not follow the method.
    assert_eq!(balance(&pool, &cookie, cash_box).await, "10.00");
    assert_eq!(balance(&pool, &cookie, bank).await, "0.00");
}

#[sqlx::test]
async fn a_duplicate_method_name_is_rejected_ignoring_case(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Caja").await;
    create_method(&pool, &cookie, "Cash", wallet).await;

    let (status, body) = call(
        &pool,
        &cookie,
        "POST",
        "/api/v1/payment-methods",
        Some(json!({ "name": "cash", "wallet_id": wallet })),
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["detail"], "the name is already in use");
}

#[sqlx::test]
async fn a_deactivated_method_is_hidden_unless_requested(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Caja").await;
    let method = create_method(&pool, &cookie, "Cash", wallet).await;

    let (status, _) = call(
        &pool,
        &cookie,
        "PATCH",
        &format!("/api/v1/payment-methods/{method}"),
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, active) = call(&pool, &cookie, "GET", "/api/v1/payment-methods", None).await;
    assert_eq!(active.as_array().unwrap().len(), 0);

    let (_, all) = call(
        &pool,
        &cookie,
        "GET",
        "/api/v1/payment-methods?include_inactive=true",
        None,
    )
    .await;
    assert_eq!(all.as_array().unwrap().len(), 1);
    assert_eq!(all[0]["is_active"], false);
}

/// A method can stay active while the wallet it pays into is deactivated, and
/// the selector must follow the wallet: money cannot be offered a door into a
/// closed account. The inactive listing still resolves it for history.
#[sqlx::test]
async fn a_method_on_a_deactivated_wallet_is_hidden_unless_requested(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Caja").await;
    let method = create_method(&pool, &cookie, "Cash", wallet).await;

    let (_, before) = call(&pool, &cookie, "GET", "/api/v1/payment-methods", None).await;
    assert_eq!(before.as_array().unwrap().len(), 1);
    assert_eq!(before[0]["wallet_is_active"], true);

    let (status, _) = call(
        &pool,
        &cookie,
        "PATCH",
        &format!("/api/v1/wallets/{wallet}"),
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, active) = call(&pool, &cookie, "GET", "/api/v1/payment-methods", None).await;
    assert_eq!(
        active.as_array().unwrap().len(),
        0,
        "inactive wallet leaked into the selector: {active}"
    );

    let (_, all) = call(
        &pool,
        &cookie,
        "GET",
        "/api/v1/payment-methods?include_inactive=true",
        None,
    )
    .await;
    assert_eq!(all.as_array().unwrap().len(), 1, "history: {all}");
    assert_eq!(all[0]["id"], method.to_string());
    assert_eq!(all[0]["wallet_is_active"], false);
    assert_eq!(all[0]["is_active"], true);
}

// --- The ledger is history ----------------------------------------------

/// Enforced by the database, not by the absence of an endpoint: a mistake is
/// fixed with an adjustment, never by editing the line.
#[sqlx::test]
async fn wallet_movements_cannot_be_rewritten(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Caja").await;
    assert_eq!(
        record(&pool, &cookie, wallet, "expense", "10.00").await,
        StatusCode::CREATED
    );

    let update = sqlx::query("UPDATE journal_entries SET note = 'edited'")
        .execute(&pool)
        .await;
    assert!(update.is_err(), "UPDATE must be rejected by the trigger");

    let delete = sqlx::query("DELETE FROM journal_lines")
        .execute(&pool)
        .await;
    assert!(delete.is_err(), "DELETE must be rejected by the trigger");

    assert_eq!(movement_count(&pool, wallet).await, 1);
}

/// Asking for 10.005 and storing 10.00 changes the request without saying so.
#[sqlx::test]
async fn an_amount_with_more_than_two_decimals_is_rejected(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Caja").await;

    let (status, body) = call(
        &pool,
        &cookie,
        "POST",
        &format!("/api/v1/wallets/{wallet}/movements"),
        Some(json!({ "kind": "expense", "amount": "10.005" })),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["detail"], "the amount has more than 2 decimal places");
    assert_eq!(movement_count(&pool, wallet).await, 0);
    assert_eq!(balance(&pool, &cookie, wallet).await, "0.00");
}

/// Every WalletMovementKind keeps its expected signed effect, and wallet balances
/// derive directly from `SUM(debit - credit)` on `journal_lines`.
#[sqlx::test]
async fn every_kind_is_counted_with_its_own_sign(pool: PgPool) {
    let all_kinds = [
        (WalletMovementKind::SalePayment, dec!(10.00)),
        (WalletMovementKind::SaleRefund, dec!(-10.00)),
        (WalletMovementKind::AccountPayment, dec!(10.00)),
        (WalletMovementKind::AccountPaymentRefund, dec!(-10.00)),
        (WalletMovementKind::PurchasePayment, dec!(-10.00)),
        (WalletMovementKind::PurchaseRefund, dec!(10.00)),
        (WalletMovementKind::SupplierAccountPayment, dec!(-10.00)),
        (WalletMovementKind::SupplierAccountRefund, dec!(10.00)),
        (WalletMovementKind::Expense, dec!(-10.00)),
        (WalletMovementKind::AdjustmentIn, dec!(10.00)),
        (WalletMovementKind::AdjustmentOut, dec!(-10.00)),
    ];
    for (kind, expected) in all_kinds {
        match kind {
            WalletMovementKind::SalePayment
            | WalletMovementKind::SaleRefund
            | WalletMovementKind::AccountPayment
            | WalletMovementKind::AccountPaymentRefund
            | WalletMovementKind::PurchasePayment
            | WalletMovementKind::PurchaseRefund
            | WalletMovementKind::SupplierAccountPayment
            | WalletMovementKind::SupplierAccountRefund
            | WalletMovementKind::Expense
            | WalletMovementKind::AdjustmentIn
            | WalletMovementKind::AdjustmentOut => {}
        }
        assert_eq!(kind.signed_effect(dec!(10.00)), expected);
    }

    let cookie = login(&pool).await;
    for (kind, expected) in [
        ("expense", dec!(-10.00)),
        ("adjustment_in", dec!(10.00)),
        ("adjustment_out", dec!(-10.00)),
    ] {
        let wallet = create_wallet(&pool, &cookie, &format!("Wallet {kind}")).await;
        assert_eq!(
            record(&pool, &cookie, wallet, kind, "10.00").await,
            StatusCode::CREATED
        );
        let actual = ledger::get_wallet(&pool, wallet).await.unwrap().balance;
        assert_eq!(
            actual, expected,
            "{kind} must move wallet balance by its own sign"
        );
    }
}
#[sqlx::test]
async fn an_account_payment_refund_cannot_be_typed_by_hand(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Cash").await;

    let (status, _) = call(
        &pool,
        &cookie,
        "POST",
        &format!("/api/v1/wallets/{wallet}/movements"),
        Some(json!({ "kind": "account_payment_refund", "amount": "25.00" })),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(movement_count(&pool, wallet).await, 0);
}

#[sqlx::test]
async fn a_purchase_payment_cannot_be_typed_by_hand(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Cash").await;

    let (status, _) = call(
        &pool,
        &cookie,
        "POST",
        &format!("/api/v1/wallets/{wallet}/movements"),
        Some(json!({ "kind": "purchase_payment", "amount": "25.00" })),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(movement_count(&pool, wallet).await, 0);
}

#[sqlx::test]
async fn supplier_account_movements_cannot_be_typed_by_hand(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Cash").await;

    for kind in [
        "purchase_refund",
        "supplier_account_payment",
        "supplier_account_refund",
    ] {
        let (status, _) = call(
            &pool,
            &cookie,
            "POST",
            &format!("/api/v1/wallets/{wallet}/movements"),
            Some(json!({ "kind": kind, "amount": "25.00" })),
        )
        .await;

        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "kind={kind}");
    }
    assert_eq!(movement_count(&pool, wallet).await, 0);
}

#[sqlx::test]
async fn manual_movement_on_inactive_wallet_returns_422(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Closed Cashbox").await;

    let (patch_status, _) = call(
        &pool,
        &cookie,
        "PATCH",
        &format!("/api/v1/wallets/{wallet}"),
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(patch_status, StatusCode::NO_CONTENT);

    for kind in ["expense", "adjustment_in", "adjustment_out"] {
        let (status, _) = call(
            &pool,
            &cookie,
            "POST",
            &format!("/api/v1/wallets/{wallet}/movements"),
            Some(json!({
                "kind": kind,
                "amount": "150.00",
                "note": "Should be rejected",
            })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "inactive wallet must reject manual movement kind {kind}"
        );
    }
    assert_eq!(movement_count(&pool, wallet).await, 0);

    // Unknown wallet still returns 404.
    let (missing_status, _) = call(
        &pool,
        &cookie,
        "POST",
        &format!("/api/v1/wallets/{}/movements", Uuid::now_v7()),
        Some(json!({ "kind": "expense", "amount": "50.00" })),
    )
    .await;
    assert_eq!(missing_status, StatusCode::NOT_FOUND);

    // Reactivating the wallet permits manual movements again.
    let (reactivate_status, _) = call(
        &pool,
        &cookie,
        "PATCH",
        &format!("/api/v1/wallets/{wallet}"),
        Some(json!({ "is_active": true })),
    )
    .await;
    assert_eq!(reactivate_status, StatusCode::NO_CONTENT);

    let (ok_status, _) = call(
        &pool,
        &cookie,
        "POST",
        &format!("/api/v1/wallets/{wallet}/movements"),
        Some(json!({ "kind": "expense", "amount": "50.00" })),
    )
    .await;
    assert_eq!(ok_status, StatusCode::CREATED);
    assert_eq!(movement_count(&pool, wallet).await, 1);
}
