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
    let missing = Uuid::now_v7();
    let payment_detail = format!("/api/v1/payments/{missing}");
    for uri in [
        "/api/v1/payments",
        payment_detail.as_str(),
        "/api/v1/wallets",
        "/api/v1/payment-methods",
    ] {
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
        Some(json!({ "kind": "adjustment_out", "amount": "10.00" })),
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
        record(&pool, &cookie, wallet, "adjustment_out", "100.00").await,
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
    assert_eq!(rows[0]["kind"], "adjustment_out");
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
        record(&pool, &cookie, wallet, "adjustment_out", "25.00").await,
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
    assert_eq!(page1[0]["kind"], "adjustment_out");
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

/// Recording what happened is not the same as allowing it: a manual outflow
/// is accepted even if the wallet does not hold that much, and the negative
/// balance is the honest answer.
#[sqlx::test]
async fn a_manual_outflow_can_leave_a_wallet_negative(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Caja").await;

    assert_eq!(
        record(&pool, &cookie, wallet, "adjustment_out", "50.00").await,
        StatusCode::CREATED
    );

    assert_eq!(balance(&pool, &cookie, wallet).await, "-50.00");
}

/// Expenses carry a document and a category in the Expenses module, so the
/// old unlinked manual movement kind is rejected with zero writes.
#[sqlx::test]
async fn a_manual_expense_cannot_be_typed_by_hand(pool: PgPool) {
    let cookie = login(&pool).await;
    let wallet = create_wallet(&pool, &cookie, "Caja").await;

    let (status, body) = call(
        &pool,
        &cookie,
        "POST",
        &format!("/api/v1/wallets/{wallet}/movements"),
        Some(json!({ "kind": "expense", "amount": "100.00", "note": "Supplies" })),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body["detail"],
        "an expense is recorded in the Expenses module, not by hand"
    );
    assert_eq!(movement_count(&pool, wallet).await, 0);
    assert_eq!(balance(&pool, &cookie, wallet).await, "0.00");
    let entries: i64 = sqlx::query_scalar("SELECT count(*) FROM journal_entries")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(entries, 0);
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
        record(&pool, &cookie, wallet, "adjustment_out", "0.00").await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        record(&pool, &cookie, wallet, "adjustment_out", "-5.00").await,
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
        record(&pool, &cookie, wallet, "adjustment_out", "10.00").await,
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
        Some(json!({ "kind": "adjustment_out", "amount": "10.005" })),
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
        (WalletMovementKind::PayrollPayment, dec!(-10.00)),
        (WalletMovementKind::Expense, dec!(-10.00)),
        (WalletMovementKind::AdjustmentIn, dec!(10.00)),
        (WalletMovementKind::AdjustmentOut, dec!(-10.00)),
        (WalletMovementKind::ReversalIn, dec!(10.00)),
        (WalletMovementKind::ReversalOut, dec!(-10.00)),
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
            | WalletMovementKind::PayrollPayment
            | WalletMovementKind::Expense
            | WalletMovementKind::AdjustmentIn
            | WalletMovementKind::AdjustmentOut
            | WalletMovementKind::ReversalIn
            | WalletMovementKind::ReversalOut => {}
        }
        assert_eq!(kind.signed_effect(dec!(10.00)), expected);
    }

    let cookie = login(&pool).await;
    for (kind, expected) in [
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

    for kind in ["adjustment_in", "adjustment_out"] {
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
        Some(json!({ "kind": "adjustment_out", "amount": "50.00" })),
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
        Some(json!({ "kind": "adjustment_out", "amount": "50.00" })),
    )
    .await;
    assert_eq!(ok_status, StatusCode::CREATED);
    assert_eq!(movement_count(&pool, wallet).await, 1);
}

// --- Operational Payments Read API & Wallet Movements Enrichment --------

async fn login_as(pool: &PgPool, username: &str, display_name: &str, role: Role) -> (Uuid, String) {
    let password = test_password();
    let parsed_username = validation::ValidatedUsername::parse(username).expect("username");
    let parsed_display =
        validation::ValidatedDisplayName::parse(display_name).expect("display_name");
    let hash = password::hash(&password).expect("hash");
    let user_id = repository::create_user(
        pool,
        NewUser {
            username: &parsed_username,
            display_name: &parsed_display,
            email: None,
            password_hash: &hash,
            role,
        },
    )
    .await
    .expect("user");

    let response = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "username": username, "password": password }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    (user_id, cookie)
}

async fn req_expect(
    pool: &PgPool,
    cookie: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
    expected: StatusCode,
) -> Value {
    let (status, payload) = call(pool, cookie, method, uri, body).await;
    assert_eq!(status, expected, "unexpected status");
    payload
}

async fn get_ok(pool: &PgPool, cookie: &str, uri: &str) -> Value {
    req_expect(pool, cookie, "GET", uri, None, StatusCode::OK).await
}

fn uuid_field(val: &Value, key: &str) -> Uuid {
    Uuid::parse_str(val[key].as_str().unwrap()).unwrap()
}

#[sqlx::test]
async fn operational_payments_list_filters_pagination_detail_and_rbac(pool: PgPool) {
    let (_owner_id, owner_cookie) = login_as(&pool, "owner", "Store Owner", Role::Owner).await;
    let (_manager_id, manager_cookie) =
        login_as(&pool, "manager", "Shift Manager", Role::Manager).await;

    let cash_wallet = create_wallet(&pool, &owner_cookie, "Cash Box").await;
    let bank_wallet = create_wallet(&pool, &owner_cookie, "Bank Account").await;
    let cash_method = create_method(&pool, &owner_cookie, "Cash", cash_wallet).await;
    let transfer_method = create_method(&pool, &owner_cookie, "Transfer", bank_wallet).await;

    let product = uuid_field(
        &req_expect(
            &pool,
            &owner_cookie,
            "POST",
            "/api/v1/products",
            Some(json!({ "kind": "product", "name": "Espresso Beans", "price": "50.00" })),
            StatusCode::CREATED,
        )
        .await,
        "id",
    );
    let customer = uuid_field(
        &req_expect(
            &pool,
            &owner_cookie,
            "POST",
            "/api/v1/customers",
            Some(json!({ "name": "Alice %_Store" })),
            StatusCode::CREATED,
        )
        .await,
        "id",
    );
    let supplier = uuid_field(
        &req_expect(
            &pool,
            &owner_cookie,
            "POST",
            "/api/v1/suppliers",
            Some(json!({ "name": "Bravo Supply Co" })),
            StatusCode::CREATED,
        )
        .await,
        "id",
    );

    // 1. Purchase payment (outflow, 60.00 Transfer + 40.00 on account; stocks 10 units).
    let purchase_id = uuid_field(
        &req_expect(
            &pool,
            &owner_cookie,
            "POST",
            "/api/v1/purchases/draft",
            None,
            StatusCode::CREATED,
        )
        .await,
        "id",
    );
    req_expect(
        &pool,
        &owner_cookie,
        "PUT",
        &format!("/api/v1/purchases/{purchase_id}/supplier"),
        Some(json!({ "supplier_id": supplier })),
        StatusCode::NO_CONTENT,
    )
    .await;
    req_expect(
        &pool,
        &owner_cookie,
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/items"),
        Some(json!({ "product_id": product, "quantity": "10", "unit_cost": "10.00" })),
        StatusCode::OK,
    )
    .await;
    let completed_p = req_expect(
        &pool,
        &owner_cookie,
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/complete"),
        Some(json!({
            "payments": [{
                "payment_method_id": transfer_method,
                "amount": "60.00",
                "reference_number": "WIRE-100",
                "note": "Supplier wire"
            }],
            "on_account": "40.00",
            "note": "Initial stock purchase"
        })),
        StatusCode::OK,
    )
    .await;
    let purchase_doc_number = completed_p["doc_number"].as_i64().unwrap();
    let purchase_payment_id = uuid_field(&completed_p, "payment_id");

    // 2. Supplier payment (outflow, 40.00 Cash).
    let supplier_payment_id = uuid_field(
        &req_expect(
            &pool,
            &owner_cookie,
            "POST",
            &format!("/api/v1/suppliers/{supplier}/payments"),
            Some(json!({
                "payment_method_id": cash_method,
                "amount": "40.00",
                "reference_number": "SUP-REC-20",
                "note": "Settled balance"
            })),
            StatusCode::CREATED,
        )
        .await,
        "operational_payment_id",
    );

    // 3. Sale payment (inflow, split 120.00 Cash + 30.00 Transfer + 50.00 on account).
    let sale_id = uuid_field(
        &req_expect(
            &pool,
            &owner_cookie,
            "POST",
            "/api/v1/sales/draft",
            None,
            StatusCode::CREATED,
        )
        .await,
        "id",
    );
    req_expect(
        &pool,
        &owner_cookie,
        "PUT",
        &format!("/api/v1/sales/{sale_id}/customer"),
        Some(json!({ "customer_id": customer })),
        StatusCode::NO_CONTENT,
    )
    .await;
    req_expect(
        &pool,
        &owner_cookie,
        "POST",
        &format!("/api/v1/sales/{sale_id}/items"),
        Some(json!({ "product_id": product, "quantity": "4" })),
        StatusCode::OK,
    )
    .await;
    let completed_s = req_expect(
        &pool,
        &owner_cookie,
        "POST",
        &format!("/api/v1/sales/{sale_id}/complete"),
        Some(json!({
            "payments": [
                {
                    "payment_method_id": cash_method,
                    "amount": "120.00",
                    "reference_number": "TILL-01",
                    "note": "Cash leg"
                },
                {
                    "payment_method_id": transfer_method,
                    "amount": "30.00",
                    "reference_number": "TRF-02",
                    "note": "Bank leg"
                }
            ],
            "on_account": "50.00"
        })),
        StatusCode::OK,
    )
    .await;
    let sale_doc_number = completed_s["doc_number"].as_i64().unwrap();
    let sale_payment_id = uuid_field(&completed_s, "payment_id");
    let sale_payment_doc_number = completed_s["payment_doc_number"].as_i64().unwrap();

    // 4. Customer receipt (inflow, 50.00 Transfer).
    let customer_receipt_id = uuid_field(
        &req_expect(
            &pool,
            &owner_cookie,
            "POST",
            &format!("/api/v1/customers/{customer}/receipts"),
            Some(json!({
                "payment_method_id": transfer_method,
                "amount": "50.00",
                "reference_number": "CUST-50",
                "note": "Account collection"
            })),
            StatusCode::CREATED,
        )
        .await,
        "operational_payment_id",
    );

    // 5. Credit note wallet refund (outflow, 50.00 returning 1 unit).
    let cn = req_expect(
        &pool,
        &owner_cookie,
        "POST",
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(json!({
            "reason": "Damaged bag",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "1" }]
        })),
        StatusCode::CREATED,
    )
    .await;
    let credit_note_id = uuid_field(&cn, "id");
    let credit_note_doc_number = cn["doc_number"].as_i64().unwrap();
    let cn_payment_id = uuid_field(&cn, "payment_id");

    // Default listing: newest first (`created_at DESC, id DESC`), total = 5.
    let list = get_ok(&pool, &owner_cookie, "/api/v1/payments").await;
    assert_eq!(list["total"], 5);
    assert_eq!(list["limit"], 50);
    assert_eq!(list["offset"], 0);
    let items = list["items"].as_array().unwrap();
    let expected_order = vec![
        cn_payment_id.to_string(),
        customer_receipt_id.to_string(),
        sale_payment_id.to_string(),
        supplier_payment_id.to_string(),
        purchase_payment_id.to_string(),
    ];
    let actual_order: Vec<String> = items
        .iter()
        .map(|it| it["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(actual_order, expected_order);

    // Split-tender sale payment summary row exposes ordered tender arrays and operator (never created_by).
    let sale_item = &items[2];
    assert_eq!(sale_item["kind"], "sale_payment");
    assert_eq!(sale_item["direction"], "inflow");
    assert_eq!(sale_item["total"], "150.00");
    assert_eq!(sale_item["doc_number"], sale_payment_doc_number);
    assert_eq!(sale_item["customer_id"], customer.to_string());
    assert_eq!(sale_item["customer_name"], "Alice %_Store");
    assert_eq!(sale_item["sale_id"], sale_id.to_string());
    assert_eq!(sale_item["sale_doc_number"], sale_doc_number);
    assert_eq!(sale_item["tenders_count"], 2);
    assert_eq!(
        sale_item["payment_method_names"],
        json!(["Cash", "Transfer"])
    );
    assert_eq!(
        sale_item["wallet_names"],
        json!(["Cash Box", "Bank Account"])
    );
    assert_eq!(sale_item["reference_numbers"], json!(["TILL-01", "TRF-02"]));
    assert_eq!(sale_item["operator"]["display_name"], "Store Owner");
    assert!(sale_item.get("created_by").is_none());

    // Pagination: windowed pages + out-of-range offset still reports exact total.
    let p0 = get_ok(&pool, &owner_cookie, "/api/v1/payments?limit=2&offset=0").await;
    assert_eq!(
        (&p0["total"], &p0["limit"], &p0["offset"]),
        (&json!(5), &json!(2), &json!(0))
    );
    assert_eq!(p0["items"][0]["id"], expected_order[0]);
    assert_eq!(p0["items"][1]["id"], expected_order[1]);

    let p1 = get_ok(&pool, &owner_cookie, "/api/v1/payments?limit=2&offset=2").await;
    assert_eq!(p1["total"], 5);
    assert_eq!(p1["items"][0]["id"], expected_order[2]);
    assert_eq!(p1["items"][1]["id"], expected_order[3]);

    let p_past = get_ok(&pool, &owner_cookie, "/api/v1/payments?limit=2&offset=20").await;
    assert_eq!(p_past["total"], 5);
    assert!(p_past["items"].as_array().unwrap().is_empty());

    // Filters: kind, direction, wallet_id, payment_method_id, customer_id, supplier_id.
    for (kind, expected_id) in [
        ("sale_payment", sale_payment_id),
        ("purchase_payment", purchase_payment_id),
        ("customer_receipt", customer_receipt_id),
        ("supplier_payment", supplier_payment_id),
        ("credit_note_refund", cn_payment_id),
    ] {
        let res = get_ok(
            &pool,
            &owner_cookie,
            &format!("/api/v1/payments?kind={kind}"),
        )
        .await;
        assert_eq!(res["total"], 1, "kind={kind}");
        assert_eq!(res["items"][0]["id"], expected_id.to_string());
    }

    assert_eq!(
        get_ok(&pool, &owner_cookie, "/api/v1/payments?direction=inflow").await["total"],
        2
    );
    assert_eq!(
        get_ok(&pool, &owner_cookie, "/api/v1/payments?direction=outflow").await["total"],
        3
    );

    let by_bank = get_ok(
        &pool,
        &owner_cookie,
        &format!("/api/v1/payments?wallet_id={bank_wallet}"),
    )
    .await;
    let bank_ids: Vec<&str> = by_bank["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert!(bank_ids.contains(&purchase_payment_id.to_string().as_str()));
    assert!(bank_ids.contains(&sale_payment_id.to_string().as_str()));
    assert!(bank_ids.contains(&customer_receipt_id.to_string().as_str()));
    assert!(!bank_ids.contains(&supplier_payment_id.to_string().as_str()));

    let by_cash_method = get_ok(
        &pool,
        &owner_cookie,
        &format!("/api/v1/payments?payment_method_id={cash_method}"),
    )
    .await;
    let cash_ids: Vec<&str> = by_cash_method["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert!(cash_ids.contains(&supplier_payment_id.to_string().as_str()));
    assert!(cash_ids.contains(&sale_payment_id.to_string().as_str()));
    assert!(!cash_ids.contains(&purchase_payment_id.to_string().as_str()));
    assert!(!cash_ids.contains(&customer_receipt_id.to_string().as_str()));

    assert_eq!(
        get_ok(
            &pool,
            &owner_cookie,
            &format!("/api/v1/payments?customer_id={customer}")
        )
        .await["total"],
        3
    );
    assert_eq!(
        get_ok(
            &pool,
            &owner_cookie,
            &format!("/api/v1/payments?supplier_id={supplier}")
        )
        .await["total"],
        2
    );

    // Date-range filters (`from` / `to` inclusive).
    let encoded_ts = sale_item["created_at"]
        .as_str()
        .unwrap()
        .replace('+', "%2B");
    let exact_window = get_ok(
        &pool,
        &owner_cookie,
        &format!("/api/v1/payments?from={encoded_ts}&to={encoded_ts}"),
    )
    .await;
    assert!(
        exact_window["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == sale_payment_id.to_string())
    );
    assert_eq!(
        get_ok(
            &pool,
            &owner_cookie,
            "/api/v1/payments?from=2099-01-01T00:00:00Z"
        )
        .await["total"],
        0
    );
    assert_eq!(
        get_ok(
            &pool,
            &owner_cookie,
            "/api/v1/payments?to=2000-01-01T00:00:00Z"
        )
        .await["total"],
        0
    );

    // Search (`q`): doc_number, PAY-/PAG- prefix, reference_number, tender/payment note, counterparty, LIKE escaping, blank.
    for (query, expected_id) in [
        (format!("q={sale_payment_doc_number}"), sale_payment_id),
        (format!("q=PAY-{sale_payment_doc_number}"), sale_payment_id),
        (format!("q=pag-{sale_payment_doc_number}"), sale_payment_id),
        ("q=trf-02".to_string(), sale_payment_id),
        ("q=Bank%20leg".to_string(), sale_payment_id),
        ("q=wire-100".to_string(), purchase_payment_id),
        ("q=Settled%20balance".to_string(), supplier_payment_id),
    ] {
        let res = get_ok(&pool, &owner_cookie, &format!("/api/v1/payments?{query}")).await;
        assert_eq!(res["total"], 1, "{query}: {res}");
        assert_eq!(res["items"][0]["id"], expected_id.to_string(), "{query}");
    }
    assert_eq!(
        get_ok(&pool, &owner_cookie, "/api/v1/payments?q=bravo").await["total"],
        2
    );
    assert_eq!(
        get_ok(&pool, &owner_cookie, "/api/v1/payments?q=%25_Store").await["total"],
        3,
        "literal `%_Store` must match only Alice %_Store payments"
    );
    assert_eq!(
        get_ok(&pool, &owner_cookie, "/api/v1/payments?q=%20%20").await["total"],
        5
    );

    // Detail endpoint (`GET /api/v1/payments/{id}`): full header + ordered tenders.
    let detail = get_ok(
        &pool,
        &owner_cookie,
        &format!("/api/v1/payments/{sale_payment_id}"),
    )
    .await;
    assert_eq!(detail["id"], sale_payment_id.to_string());
    assert_eq!(detail["doc_number"], sale_payment_doc_number);
    assert_eq!(detail["kind"], "sale_payment");
    assert_eq!(detail["direction"], "inflow");
    assert_eq!(detail["total"], "150.00");
    assert!(Uuid::parse_str(detail["journal_entry_id"].as_str().unwrap()).is_ok());
    assert_eq!(detail["customer_id"], customer.to_string());
    assert_eq!(detail["customer_name"], "Alice %_Store");
    assert_eq!(detail["sale_id"], sale_id.to_string());
    assert_eq!(detail["sale_doc_number"], sale_doc_number);
    assert_eq!(detail["operator"]["display_name"], "Store Owner");
    assert!(detail.get("created_by").is_none());

    let tenders = detail["tenders"].as_array().unwrap();
    assert_eq!(tenders.len(), 2);
    assert_eq!(
        (
            &tenders[0]["line_no"],
            &tenders[0]["payment_method_id"],
            &tenders[0]["payment_method_name"],
            &tenders[0]["wallet_id"],
            &tenders[0]["wallet_name"],
            &tenders[0]["amount"],
            &tenders[0]["reference_number"],
            &tenders[0]["note"],
        ),
        (
            &json!(1),
            &json!(cash_method.to_string()),
            &json!("Cash"),
            &json!(cash_wallet.to_string()),
            &json!("Cash Box"),
            &json!("120.00"),
            &json!("TILL-01"),
            &json!("Cash leg"),
        )
    );
    assert_eq!(
        (
            &tenders[1]["line_no"],
            &tenders[1]["payment_method_id"],
            &tenders[1]["payment_method_name"],
            &tenders[1]["wallet_id"],
            &tenders[1]["wallet_name"],
            &tenders[1]["amount"],
            &tenders[1]["reference_number"],
            &tenders[1]["note"],
        ),
        (
            &json!(2),
            &json!(transfer_method.to_string()),
            &json!("Transfer"),
            &json!(bank_wallet.to_string()),
            &json!("Bank Account"),
            &json!("30.00"),
            &json!("TRF-02"),
            &json!("Bank leg"),
        )
    );

    let pur_detail = get_ok(
        &pool,
        &owner_cookie,
        &format!("/api/v1/payments/{purchase_payment_id}"),
    )
    .await;
    assert_eq!(pur_detail["purchase_id"], purchase_id.to_string());
    assert_eq!(pur_detail["purchase_doc_number"], purchase_doc_number);

    let cn_detail = get_ok(
        &pool,
        &owner_cookie,
        &format!("/api/v1/payments/{cn_payment_id}"),
    )
    .await;
    assert_eq!(cn_detail["credit_note_id"], credit_note_id.to_string());
    assert_eq!(cn_detail["credit_note_doc_number"], credit_note_doc_number);

    // Unknown payment id -> 404 Not Found.
    req_expect(
        &pool,
        &owner_cookie,
        "GET",
        &format!("/api/v1/payments/{}", Uuid::now_v7()),
        None,
        StatusCode::NOT_FOUND,
    )
    .await;

    // RBAC: manager role can read operational payments (matching operational read routes).
    assert_eq!(
        get_ok(&pool, &manager_cookie, "/api/v1/payments").await["total"],
        5
    );
    let mgr_detail = get_ok(
        &pool,
        &manager_cookie,
        &format!("/api/v1/payments/{sale_payment_id}"),
    )
    .await;
    assert_eq!(mgr_detail["id"], sale_payment_id.to_string());
}

/// The operational payments box folds accents and accepts the words in any
/// order across its haystack (the customer name here).
#[sqlx::test]
async fn operational_payments_search_folds_accents_and_ignores_word_order(pool: PgPool) {
    let (_owner_id, owner_cookie) = login_as(&pool, "owner", "Store Owner", Role::Owner).await;
    let wallet = create_wallet(&pool, &owner_cookie, "Cash Box").await;
    let method = create_method(&pool, &owner_cookie, "Cash", wallet).await;
    let product = uuid_field(
        &req_expect(
            &pool,
            &owner_cookie,
            "POST",
            "/api/v1/products",
            Some(json!({ "kind": "product", "name": "Espresso Beans", "price": "50.00" })),
            StatusCode::CREATED,
        )
        .await,
        "id",
    );
    req_expect(
        &pool,
        &owner_cookie,
        "POST",
        &format!("/api/v1/products/{product}/movements"),
        Some(json!({ "reason": "purchase", "quantity": "5", "unit_cost": "10.00" })),
        StatusCode::CREATED,
    )
    .await;
    let customer = uuid_field(
        &req_expect(
            &pool,
            &owner_cookie,
            "POST",
            "/api/v1/customers",
            Some(json!({ "name": "Azúcar Chango" })),
            StatusCode::CREATED,
        )
        .await,
        "id",
    );
    let sale_id = uuid_field(
        &req_expect(
            &pool,
            &owner_cookie,
            "POST",
            "/api/v1/sales/draft",
            None,
            StatusCode::CREATED,
        )
        .await,
        "id",
    );
    req_expect(
        &pool,
        &owner_cookie,
        "PUT",
        &format!("/api/v1/sales/{sale_id}/customer"),
        Some(json!({ "customer_id": customer })),
        StatusCode::NO_CONTENT,
    )
    .await;
    req_expect(
        &pool,
        &owner_cookie,
        "POST",
        &format!("/api/v1/sales/{sale_id}/items"),
        Some(json!({ "product_id": product, "quantity": "1" })),
        StatusCode::OK,
    )
    .await;
    req_expect(
        &pool,
        &owner_cookie,
        "POST",
        &format!("/api/v1/sales/{sale_id}/complete"),
        Some(json!({
            "payments": [{ "payment_method_id": method, "amount": "50.00" }],
            "on_account": "0.00"
        })),
        StatusCode::OK,
    )
    .await;

    for query in ["azucar", "chango%20azucar", "AZUCAR%20%20chango"] {
        let list = get_ok(&pool, &owner_cookie, &format!("/api/v1/payments?q={query}")).await;
        assert_eq!(list["total"], 1, "q={query}: {list}");
        assert_eq!(
            list["items"][0]["customer_name"], "Azúcar Chango",
            "q={query}"
        );
    }
    assert_eq!(
        get_ok(&pool, &owner_cookie, "/api/v1/payments?q=chango%20norte").await["total"],
        0,
        "a word that matches nothing rejects the row"
    );
}

#[sqlx::test]
async fn wallet_movements_enrich_operational_payments_and_preserve_manual_and_legacy_rows(
    pool: PgPool,
) {
    let (owner_id, cookie) = login_as(&pool, "owner", "Store Owner", Role::Owner).await;
    let wallet = create_wallet(&pool, &cookie, "Main Till").await;
    let method = create_method(&pool, &cookie, "Cash", wallet).await;
    let product = uuid_field(
        &req_expect(
            &pool,
            &cookie,
            "POST",
            "/api/v1/products",
            Some(json!({ "kind": "product", "name": "Coffee Mug", "price": "100.00" })),
            StatusCode::CREATED,
        )
        .await,
        "id",
    );
    req_expect(
        &pool,
        &cookie,
        "POST",
        &format!("/api/v1/products/{product}/movements"),
        Some(json!({ "reason": "purchase", "quantity": "5" })),
        StatusCode::CREATED,
    )
    .await;

    // 1. Manual adjustment_in movement (no payments row).
    assert_eq!(
        record(&pool, &cookie, wallet, "adjustment_in", "50.00").await,
        StatusCode::CREATED
    );

    // 2. Legacy baseline operational movement: balanced receipt journal entry
    //    seeded directly into the ledger WITHOUT any `payments`/`payment_tenders` row.
    let legacy_customer = uuid_field(
        &req_expect(
            &pool,
            &cookie,
            "POST",
            "/api/v1/customers",
            Some(json!({ "name": "Legacy Customer" })),
            StatusCode::CREATED,
        )
        .await,
        "id",
    );
    let customer_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM customers WHERE id = $1")
            .bind(legacy_customer)
            .fetch_one(&pool)
            .await
            .unwrap();
    let wallet_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet)
            .fetch_one(&pool)
            .await
            .unwrap();
    let cash_line = organox::ledger::NewJournalLine::debit(
        wallet_account_id,
        organox::ledger::JournalLineKind::CashLeg,
        dec!(75.00),
    )
    .with_payment_method(Some(method));
    let payment_line = organox::ledger::NewJournalLine::credit(
        customer_account_id,
        organox::ledger::JournalLineKind::Payment,
        dec!(75.00),
    )
    .with_counterpart(cash_line.id);
    let legacy_cash_line_id = cash_line.id;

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
            note: Some("Legacy baseline receipt"),
            created_by: owner_id,
            lines: vec![cash_line, payment_line],
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // 3. Operational sale payment (has payments + payment_tenders with reference_number).
    let sale_id = uuid_field(
        &req_expect(
            &pool,
            &cookie,
            "POST",
            "/api/v1/sales/draft",
            None,
            StatusCode::CREATED,
        )
        .await,
        "id",
    );
    req_expect(
        &pool,
        &cookie,
        "POST",
        &format!("/api/v1/sales/{sale_id}/items"),
        Some(json!({ "product_id": product, "quantity": "1" })),
        StatusCode::OK,
    )
    .await;
    let completed = req_expect(
        &pool,
        &cookie,
        "POST",
        &format!("/api/v1/sales/{sale_id}/complete"),
        Some(json!({
            "payments": [{
                "payment_method_id": method,
                "amount": "100.00",
                "reference_number": "POS-REF-77"
            }]
        })),
        StatusCode::OK,
    )
    .await;
    let sale_payment_id = completed["payment_id"].as_str().unwrap().to_string();
    let sale_payment_doc_number = completed["payment_doc_number"].as_i64().unwrap();

    // 4. Manual outflow movement (newest; no payments row).
    assert_eq!(
        record(&pool, &cookie, wallet, "adjustment_out", "10.00").await,
        StatusCode::CREATED
    );

    // Fetch all 4 movements via first-page query.
    let body = get_ok(
        &pool,
        &cookie,
        &format!("/api/v1/wallets/{wallet}/movements"),
    )
    .await;
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 4);

    // Row 0: manual outflow -> nulls.
    assert_eq!(rows[0]["kind"], "adjustment_out");
    assert!(rows[0]["payment_id"].is_null());
    assert!(rows[0]["payment_doc_number"].is_null());
    assert!(rows[0]["expense_id"].is_null());
    assert!(rows[0]["reference_number"].is_null());

    // Row 1: operational sale payment -> enriched.
    assert_eq!(rows[1]["kind"], "sale_payment");
    assert_eq!(rows[1]["amount"], "100.00");
    assert_eq!(rows[1]["payment_id"], sale_payment_id);
    assert_eq!(rows[1]["payment_doc_number"], sale_payment_doc_number);
    assert_eq!(rows[1]["reference_number"], "POS-REF-77");

    // Row 2: legacy baseline account_payment lacking a payments row -> still present with nulls.
    assert_eq!(rows[2]["id"], legacy_cash_line_id.to_string());
    assert_eq!(rows[2]["kind"], "account_payment");
    assert_eq!(rows[2]["amount"], "75.00");
    assert!(rows[2]["payment_id"].is_null());
    assert!(rows[2]["payment_doc_number"].is_null());
    assert!(rows[2]["reference_number"].is_null());

    // Row 3: manual adjustment_in -> nulls.
    assert_eq!(rows[3]["kind"], "adjustment_in");
    assert!(rows[3]["payment_id"].is_null());
    assert!(rows[3]["payment_doc_number"].is_null());
    assert!(rows[3]["reference_number"].is_null());

    // Also verify the `before_id` cursor branch returns the same enriched & null fields.
    let newest_id = rows[0]["id"].as_str().unwrap();
    let page2 = get_ok(
        &pool,
        &cookie,
        &format!("/api/v1/wallets/{wallet}/movements?limit=3&before_id={newest_id}"),
    )
    .await;
    let p2 = page2.as_array().unwrap();
    assert_eq!(p2.len(), 3);
    assert_eq!(p2[0]["payment_id"], sale_payment_id);
    assert_eq!(p2[0]["payment_doc_number"], sale_payment_doc_number);
    assert_eq!(p2[0]["reference_number"], "POS-REF-77");
    assert_eq!(p2[1]["id"], legacy_cash_line_id.to_string());
    assert!(p2[1]["payment_id"].is_null());
    assert!(p2[2]["payment_id"].is_null());
}
