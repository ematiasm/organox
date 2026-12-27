//! Payroll payments endpoints (T4a): owner-only advances, settlement-directed
//! payments with optional FIFO advances, and settlement voids (S4, S6).

use crate::common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::app;
use organox::auth::model::Role;
use organox::auth::repository::{self, NewUser};
use organox::auth::{password, validation};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

async fn send(
    pool: &PgPool,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, String, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    let req = match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app(pool.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let ct = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, ct, parsed)
}

fn assert_problem(status: StatusCode, ct: &str, expected: StatusCode) {
    assert_eq!(status, expected, "content-type {ct}");
    assert!(ct.starts_with("application/problem+json"), "{ct}");
}

async fn login(pool: &PgPool, username: &str, role: Role) -> (Uuid, String) {
    let (user_id, password) = common::seed_user_with_password(pool, username, role).await;
    let resp = app(pool.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "username": username, "password": password }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "login failed");
    let cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .expect("Set-Cookie")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    (user_id, cookie)
}

async fn create_profile(pool: &PgPool, owner: &str, user_id: Uuid) -> (Uuid, Uuid) {
    let (status, _, body) = send(
        pool,
        Method::POST,
        "/api/v1/payroll/profiles",
        Some(owner),
        Some(json!({ "user_id": user_id, "pay_frequency": "monthly", "base_salary": "1000.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "profile: {body}");
    let id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    let account: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM payroll_profiles WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
    (id, account)
}

async fn create_wallet_and_method(pool: &PgPool, owner: &str, label: &str) -> (Uuid, Uuid, Uuid) {
    let (status, _, wallet) = send(
        pool,
        Method::POST,
        "/api/v1/wallets",
        Some(owner),
        Some(json!({ "name": format!("{label} Wallet") })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "wallet: {wallet}");
    let wallet_id = Uuid::parse_str(wallet["id"].as_str().unwrap()).unwrap();
    let account: Uuid = sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
        .bind(wallet_id)
        .fetch_one(pool)
        .await
        .unwrap();
    let (status, _, method) = send(
        pool,
        Method::POST,
        "/api/v1/payment-methods",
        Some(owner),
        Some(json!({ "name": format!("{label} Method"), "wallet_id": wallet_id })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "method: {method}");
    let method_id = Uuid::parse_str(method["id"].as_str().unwrap()).unwrap();
    (wallet_id, account, method_id)
}

struct Ctx {
    owner: String,
    manager: String,
    worker_id: Uuid,
    profile_id: Uuid,
    profile_account: Uuid,
    wallet_id: Uuid,
    wallet_account: Uuid,
    method_id: Uuid,
}

async fn fixture(pool: &PgPool, label: &str) -> Ctx {
    let (_, owner) = login(pool, "owner", Role::Owner).await;
    let (_, manager) = login(pool, "manager", Role::Manager).await;
    let worker_id = {
        let username = validation::ValidatedUsername::parse("worker.user").unwrap();
        let display = validation::ValidatedDisplayName::parse(label).unwrap();
        let password = common::test_password();
        let hash = password::hash(&password).unwrap();
        repository::create_user(
            pool,
            NewUser {
                username: &username,
                display_name: &display,
                email: None,
                password_hash: &hash,
                role: Role::Manager,
            },
        )
        .await
        .unwrap()
    };
    let (profile_id, profile_account) = create_profile(pool, &owner, worker_id).await;
    let (wallet_id, wallet_account, method_id) =
        create_wallet_and_method(pool, &owner, label).await;
    Ctx {
        owner,
        manager,
        worker_id,
        profile_id,
        profile_account,
        wallet_id,
        wallet_account,
        method_id,
    }
}

async fn settle(
    pool: &PgPool,
    owner: &str,
    profile_id: Uuid,
    start: &str,
    end: &str,
    date: &str,
    base: &str,
) -> Uuid {
    let (status, _, body) = send(
        pool,
        Method::POST,
        "/api/v1/payroll/settlements",
        Some(owner),
        Some(json!({
            "payroll_profile_id": profile_id,
            "period_start": start,
            "period_end": end,
            "settlement_date": date,
            "base_amount": base,
            "apply_advances": false,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "settlement: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn post_profile(
    pool: &PgPool,
    cookie: &str,
    profile_id: Uuid,
    body: Value,
) -> (StatusCode, String, Value) {
    send(
        pool,
        Method::POST,
        &format!("/api/v1/payroll/profiles/{profile_id}/payments"),
        Some(cookie),
        Some(body),
    )
    .await
}

async fn post_payment(
    pool: &PgPool,
    cookie: &str,
    settlement_id: Uuid,
    body: Value,
) -> (StatusCode, String, Value) {
    send(
        pool,
        Method::POST,
        &format!("/api/v1/payroll/settlements/{settlement_id}/payments"),
        Some(cookie),
        Some(body),
    )
    .await
}

async fn post_void(
    pool: &PgPool,
    cookie: &str,
    settlement_id: Uuid,
    body: Value,
) -> (StatusCode, String, Value) {
    send(
        pool,
        Method::POST,
        &format!("/api/v1/payroll/settlements/{settlement_id}/void"),
        Some(cookie),
        Some(body),
    )
    .await
}

async fn get_settlement(pool: &PgPool, cookie: &str, id: Uuid) -> Value {
    let (status, _, body) = send(
        pool,
        Method::GET,
        &format!("/api/v1/payroll/settlements/{id}"),
        Some(cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "settlement: {body}");
    body
}

async fn ledger(pool: &PgPool, owner: &str, profile_id: Uuid) -> Value {
    let (status, _, body) = send(
        pool,
        Method::GET,
        &format!("/api/v1/payroll/profiles/{profile_id}/ledger"),
        Some(owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "ledger: {body}");
    body
}

async fn wallet_balance(pool: &PgPool, cookie: &str, wallet_id: Uuid) -> String {
    let (status, _, body) = send(
        pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}"),
        Some(cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "wallet: {body}");
    body["balance"].as_str().unwrap().to_string()
}

async fn counts(pool: &PgPool) -> (i64, i64, i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM payroll_settlements),
                (SELECT count(*) FROM journal_entries),
                (SELECT count(*) FROM journal_lines),
                (SELECT count(*) FROM ledger_allocations),
                (SELECT count(*) FROM payments),
                (SELECT count(*) FROM payment_tenders)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

fn lock_key(account_id: Uuid) -> i64 {
    const SEED: u64 = 0x4C45_4447_4552_0001;
    let b = account_id.as_bytes();
    let hi = u64::from_be_bytes(b[0..8].try_into().unwrap());
    let lo = u64::from_be_bytes(b[8..16].try_into().unwrap());
    (hi ^ lo.rotate_left(13) ^ SEED) as i64
}

#[sqlx::test(migrations = "./migrations")]
async fn advance_payment_creates_employee_payment_redacts_and_replays(pool: PgPool) {
    let c = fixture(&pool, "Ana Payroll").await;
    let settlement_id = settle(
        &pool,
        &c.owner,
        c.profile_id,
        "2026-01-01",
        "2026-01-31",
        "2026-01-31",
        "300.00",
    )
    .await;
    let body = json!({
        "tenders": [{
            "payment_method_id": c.method_id, "amount": "100.00",
            "reference_number": "  REF-ADV-1  ", "note": "  Envelope  "
        }],
        "note": "  Weekly advance  ", "idempotency_key": "  prof-key-1  "
    });
    let before = counts(&pool).await;
    let (status, ct, _) = post_profile(&pool, &c.manager, c.profile_id, body.clone()).await;
    assert_problem(status, &ct, StatusCode::FORBIDDEN);
    assert_eq!(counts(&pool).await, before);

    let (status, _, created) = post_profile(&pool, &c.owner, c.profile_id, body.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let p = &created["payment"];
    assert_eq!(p["kind"], "employee_payment");
    assert_eq!(p["total"], "100.00");
    assert_eq!(p["note"], "Weekly advance");
    assert_eq!(p["tenders"][0]["reference_number"], "REF-ADV-1");
    assert_eq!(p["tenders"][0]["note"], "Envelope");
    assert_eq!(created["allocations"], json!([]));
    assert_eq!(
        (
            created["applied_total"].as_str().unwrap(),
            created["unallocated_total"].as_str().unwrap()
        ),
        ("0.00", "100.00")
    );
    assert_eq!(
        (
            created["payable_balance"].as_str().unwrap(),
            created["advance_credit"].as_str().unwrap(),
            created["net_balance"].as_str().unwrap()
        ),
        ("300.00", "100.00", "200.00")
    );
    let payment_id = Uuid::parse_str(p["id"].as_str().unwrap()).unwrap();
    let link: (String, Option<Uuid>, Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        "SELECT p.kind, p.payroll_profile_id, p.payroll_settlement_id, je.payroll_settlement_id
         FROM payments p JOIN journal_entries je ON je.id = p.journal_entry_id WHERE p.id = $1",
    )
    .bind(payment_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        link,
        ("employee_payment".into(), Some(c.profile_id), None, None)
    );
    assert_eq!(
        wallet_balance(&pool, &c.owner, c.wallet_id).await,
        "-100.00"
    );
    let s = get_settlement(&pool, &c.owner, settlement_id).await;
    assert_eq!(
        (
            s["paid_total"].as_str().unwrap(),
            s["outstanding_total"].as_str().unwrap(),
            s["status"].as_str().unwrap()
        ),
        ("0.00", "300.00", "pending")
    );
    assert_eq!(s["allocations"], json!([]));
    let l = ledger(&pool, &c.owner, c.profile_id).await;
    assert_eq!(
        (
            l["accrued_total"].as_str().unwrap(),
            l["paid_total"].as_str().unwrap(),
            l["payable_balance"].as_str().unwrap(),
            l["advance_credit"].as_str().unwrap(),
            l["net_balance"].as_str().unwrap()
        ),
        ("300.00", "100.00", "300.00", "100.00", "200.00")
    );

    let after = counts(&pool).await;
    let (status, _, replay) = post_profile(&pool, &c.owner, c.profile_id, body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay["payment"]["id"], p["id"]);
    assert_eq!(counts(&pool).await, after);
    let mut changed = body;
    changed["tenders"][0]["amount"] = json!("101.00");
    let (status, ct, _) = post_profile(&pool, &c.owner, c.profile_id, changed).await;
    assert_problem(status, &ct, StatusCode::CONFLICT);
    assert_eq!(counts(&pool).await, after);

    let (_, _, owner_detail) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/payments/{payment_id}"),
        Some(&c.owner),
        None,
    )
    .await;
    assert_eq!(owner_detail["employee_name"], "Ana Payroll");
    assert_eq!(owner_detail["payroll_profile_id"], c.profile_id.to_string());
    assert_eq!(owner_detail["note"], "Weekly advance");
    let (_, _, mgr_detail) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/payments/{payment_id}"),
        Some(&c.manager),
        None,
    )
    .await;
    assert_eq!(mgr_detail["total"], "100.00");
    for field in [
        "employee_name",
        "payroll_profile_id",
        "payroll_settlement_id",
        "note",
    ] {
        assert_eq!(mgr_detail[field], Value::Null, "{field}");
    }
    assert_eq!(mgr_detail["tenders"][0]["reference_number"], Value::Null);
    assert_eq!(mgr_detail["tenders"][0]["note"], Value::Null);

    let (_, _, owner_moves) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{}/movements", c.wallet_id),
        Some(&c.owner),
        None,
    )
    .await;
    let row = &owner_moves.as_array().unwrap()[0];
    assert_eq!(
        (
            row["kind"].as_str().unwrap(),
            row["employee_name"].as_str().unwrap(),
            row["payroll_profile_id"].as_str().unwrap()
        ),
        (
            "payroll_payment",
            "Ana Payroll",
            c.profile_id.to_string().as_str()
        )
    );
    assert_eq!(row["note"], "Weekly advance");
    assert_eq!(row["reference_number"], "REF-ADV-1");
    let (_, _, mgr_moves) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{}/movements", c.wallet_id),
        Some(&c.manager),
        None,
    )
    .await;
    let row = &mgr_moves.as_array().unwrap()[0];
    assert_eq!(
        (
            row["kind"].as_str().unwrap(),
            row["amount"].as_str().unwrap()
        ),
        ("payroll_payment", "100.00")
    );
    for field in [
        "employee_name",
        "payroll_profile_id",
        "payroll_settlement_id",
        "note",
        "reference_number",
    ] {
        assert_eq!(row[field], Value::Null, "{field}");
    }
    assert_eq!(
        wallet_balance(&pool, &c.manager, c.wallet_id).await,
        "-100.00"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn profile_payment_allocates_open_settlements_fifo_and_keeps_leftover(pool: PgPool) {
    let c = fixture(&pool, "FIFO Worker").await;
    let first = settle(
        &pool,
        &c.owner,
        c.profile_id,
        "2026-01-01",
        "2026-01-31",
        "2026-01-31",
        "100.00",
    )
    .await;
    let second = settle(
        &pool,
        &c.owner,
        c.profile_id,
        "2026-02-01",
        "2026-02-28",
        "2026-02-28",
        "150.00",
    )
    .await;
    let (status, _, body) = post_profile(
        &pool,
        &c.owner,
        c.profile_id,
        json!({
            "tenders": [{ "payment_method_id": c.method_id, "amount": "300.00" }],
            "apply_to_open_settlements": true
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let a = body["allocations"].as_array().unwrap();
    assert_eq!(a.len(), 2);
    assert_eq!(
        (
            a[0]["settlement_id"].as_str().unwrap(),
            a[0]["amount"].as_str().unwrap()
        ),
        (first.to_string().as_str(), "100.00")
    );
    assert_eq!(
        (
            a[1]["settlement_id"].as_str().unwrap(),
            a[1]["amount"].as_str().unwrap()
        ),
        (second.to_string().as_str(), "150.00")
    );
    assert_eq!(
        (
            body["applied_total"].as_str().unwrap(),
            body["unallocated_total"].as_str().unwrap(),
            body["payable_balance"].as_str().unwrap(),
            body["advance_credit"].as_str().unwrap(),
            body["net_balance"].as_str().unwrap()
        ),
        ("250.00", "50.00", "0.00", "50.00", "-50.00")
    );
    for (id, paid) in [(first, "100.00"), (second, "150.00")] {
        let s = get_settlement(&pool, &c.owner, id).await;
        assert_eq!(
            (
                s["status"].as_str().unwrap(),
                s["paid_total"].as_str().unwrap(),
                s["outstanding_total"].as_str().unwrap()
            ),
            ("paid", paid, "0.00")
        );
    }
    let l = ledger(&pool, &c.owner, c.profile_id).await;
    assert_eq!(
        (
            l["allocated_total"].as_str().unwrap(),
            l["advance_credit"].as_str().unwrap()
        ),
        ("250.00", "50.00")
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn profile_payment_allows_inactive_login_user_and_profile(pool: PgPool) {
    let c = fixture(&pool, "Inactive Worker").await;
    sqlx::query("UPDATE users SET is_active = false WHERE id = $1")
        .bind(c.worker_id)
        .execute(&pool)
        .await
        .unwrap();
    let (status, _, _) = send(
        &pool,
        Method::PATCH,
        &format!("/api/v1/payroll/profiles/{}", c.profile_id),
        Some(&c.owner),
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, body) = post_profile(
        &pool,
        &c.owner,
        c.profile_id,
        json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "25.00" }] }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["advance_credit"], "25.00");
}

#[sqlx::test(migrations = "./migrations")]
async fn settlement_payment_flow_replay_and_guards(pool: PgPool) {
    let c = fixture(&pool, "Pay Worker").await;
    let (wallet2, _, method2) = create_wallet_and_method(&pool, &c.owner, "Bank").await;
    let settlement_id = settle(
        &pool,
        &c.owner,
        c.profile_id,
        "2026-01-01",
        "2026-01-31",
        "2026-01-31",
        "300.00",
    )
    .await;
    let (status, _, _) = post_profile(
        &pool,
        &c.owner,
        c.profile_id,
        json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "150.00" }] }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let tender_body = json!({
        "tenders": [
            { "payment_method_id": c.method_id, "amount": "50.00", "reference_number": "  REF-1  " },
            { "payment_method_id": method2, "amount": "75.00", "note": "  second  " }
        ],
        "note": "  partial  ", "idempotency_key": "  spay-1  "
    });
    let (status, _, paid) = post_payment(&pool, &c.owner, settlement_id, tender_body.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{paid}");
    assert_eq!(
        (
            paid["paid_total"].as_str().unwrap(),
            paid["outstanding_total"].as_str().unwrap(),
            paid["status"].as_str().unwrap()
        ),
        ("125.00", "175.00", "partial")
    );
    let p = &paid["payments"].as_array().unwrap()[0];
    assert_eq!(p["kind"], "employee_payment");
    assert_eq!(
        (p["total"].as_str().unwrap(), p["note"].as_str().unwrap()),
        ("125.00", "partial")
    );
    assert_eq!(
        (
            p["tenders"][0]["reference_number"].as_str().unwrap(),
            p["tenders"][1]["note"].as_str().unwrap()
        ),
        ("REF-1", "second")
    );
    let payment_id = Uuid::parse_str(p["id"].as_str().unwrap()).unwrap();
    let link: (Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        "SELECT payroll_profile_id, payroll_settlement_id FROM payments WHERE id = $1",
    )
    .bind(payment_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(link, (Some(c.profile_id), Some(settlement_id)));
    assert_eq!(
        (
            wallet_balance(&pool, &c.owner, c.wallet_id).await,
            wallet_balance(&pool, &c.owner, wallet2).await
        ),
        ("-200.00".into(), "-75.00".into())
    );
    let l = ledger(&pool, &c.owner, c.profile_id).await;
    assert_eq!(
        (
            l["advance_credit"].as_str().unwrap(),
            l["allocated_total"].as_str().unwrap()
        ),
        ("150.00", "125.00")
    );

    let after_tender = counts(&pool).await;
    let (status, _, replay) =
        post_payment(&pool, &c.owner, settlement_id, tender_body.clone()).await;
    assert_eq!(
        (status, replay["paid_total"].as_str().unwrap()),
        (StatusCode::OK, "125.00")
    );
    assert_eq!(counts(&pool).await, after_tender);
    let mut changed = tender_body;
    changed["tenders"][0]["amount"] = json!("51.00");
    let (status, ct, _) = post_payment(&pool, &c.owner, settlement_id, changed).await;
    assert_problem(status, &ct, StatusCode::CONFLICT);
    assert_eq!(counts(&pool).await, after_tender);

    let (status, _, advanced) = post_payment(
        &pool,
        &c.owner,
        settlement_id,
        json!({ "apply_advances": true }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{advanced}");
    assert_eq!(
        (
            advanced["paid_total"].as_str().unwrap(),
            advanced["outstanding_total"].as_str().unwrap(),
            advanced["status"].as_str().unwrap()
        ),
        ("275.00", "25.00", "partial")
    );
    assert_eq!(advanced["allocations"].as_array().unwrap().len(), 3);
    let after_advance = counts(&pool).await;
    assert_eq!(
        (
            after_advance.0,
            after_advance.1,
            after_advance.2,
            after_advance.4
        ),
        (
            after_tender.0,
            after_tender.1,
            after_tender.2,
            after_tender.4
        )
    );
    assert_eq!(after_advance.3, after_tender.3 + 1);
    let (status, ct, problem) = post_payment(
        &pool,
        &c.owner,
        settlement_id,
        json!({ "apply_advances": true }),
    )
    .await;
    assert_problem(status, &ct, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["detail"], "no available advance credit to apply");
    assert_eq!(counts(&pool).await, after_advance);

    let (status, _, settled) = post_payment(
        &pool,
        &c.owner,
        settlement_id,
        json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "25.00" }] }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{settled}");
    assert_eq!(
        (
            settled["status"].as_str().unwrap(),
            settled["paid_total"].as_str().unwrap()
        ),
        ("paid", "300.00")
    );
    let after_paid = counts(&pool).await;
    let (status, ct, _) = post_payment(
        &pool,
        &c.owner,
        settlement_id,
        json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "1.00" }] }),
    )
    .await;
    assert_problem(status, &ct, StatusCode::CONFLICT);
    assert_eq!(counts(&pool).await, after_paid);

    let second_id = settle(
        &pool,
        &c.owner,
        c.profile_id,
        "2026-02-01",
        "2026-02-28",
        "2026-02-28",
        "250.00",
    )
    .await;
    let (status, _, _) = post_profile(
        &pool,
        &c.owner,
        c.profile_id,
        json!({ "tenders": [{ "payment_method_id": method2, "amount": "100.00" }] }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _, combined) = post_payment(
        &pool,
        &c.owner,
        second_id,
        json!({
            "apply_advances": true,
            "tenders": [{ "payment_method_id": c.method_id, "amount": "150.00" }]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{combined}");
    assert_eq!(
        (
            combined["status"].as_str().unwrap(),
            combined["paid_total"].as_str().unwrap()
        ),
        ("paid", "250.00")
    );
    assert_eq!(combined["allocations"].as_array().unwrap().len(), 2);
    assert!(
        combined["payments"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["total"] == "150.00")
    );

    let before = counts(&pool).await;
    let (status, ct, _) = post_payment(
        &pool,
        &c.manager,
        settlement_id,
        json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "1.00" }] }),
    )
    .await;
    assert_problem(status, &ct, StatusCode::FORBIDDEN);
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "./migrations")]
async fn settlement_payment_validation_unknown_voided_and_zero_writes(pool: PgPool) {
    let c = fixture(&pool, "Valid Worker").await;
    let (inactive_wallet, _, inactive_wallet_method) =
        create_wallet_and_method(&pool, &c.owner, "InactiveWallet").await;
    let (_, _, inactive_method) = create_wallet_and_method(&pool, &c.owner, "InactiveMethod").await;
    for (kind, id) in [
        ("payment-methods", inactive_method),
        ("wallets", inactive_wallet),
    ] {
        let (status, _, _) = send(
            &pool,
            Method::PATCH,
            &format!("/api/v1/{kind}/{id}"),
            Some(&c.owner),
            Some(json!({ "is_active": false })),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    let settlement_id = settle(
        &pool,
        &c.owner,
        c.profile_id,
        "2026-01-01",
        "2026-01-31",
        "2026-01-31",
        "300.00",
    )
    .await;
    let voided_id = settle(
        &pool,
        &c.owner,
        c.profile_id,
        "2026-02-01",
        "2026-02-28",
        "2026-02-28",
        "100.00",
    )
    .await;
    let (status, _, _) = post_void(
        &pool,
        &c.owner,
        voided_id,
        json!({ "reason": "Voided before payment" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let t = |method: Uuid, amount: &str| json!({ "payment_method_id": method, "amount": amount });
    let before = counts(&pool).await;
    let invalid = vec![
        json!({}),
        json!({ "tenders": [] }),
        json!({ "apply_advances": false }),
        json!({ "apply_advances": true }),
        json!({ "apply_advances": true, "idempotency_key": "k" }),
        json!({ "tenders": [t(c.method_id, "0.00")] }),
        json!({ "tenders": [t(c.method_id, "1.005")] }),
        json!({ "tenders": [t(c.method_id, "300.01")] }),
        json!({ "tenders": [t(c.method_id, "1000000000000.00")] }),
        json!({ "tenders": [t(inactive_method, "10.00")] }),
        json!({ "tenders": [t(inactive_wallet_method, "10.00")] }),
        json!({ "tenders": [t(Uuid::now_v7(), "10.00")] }),
        json!({ "tenders": [t(c.method_id, "10.00")], "note": "B\u{0007}d" }),
        json!({ "tenders": [t(c.method_id, "10.00")], "idempotency_key": "   " }),
        json!({ "tenders": [t(c.method_id, "10.00")], "idempotency_key": "k".repeat(101) }),
    ];
    for body in invalid {
        let (status, ct, body) = post_payment(&pool, &c.owner, settlement_id, body).await;
        assert_problem(status, &ct, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["status"], 422);
    }
    let too_many: Vec<Value> = (0..21).map(|_| t(c.method_id, "1.00")).collect();
    let (status, _, _) = post_payment(
        &pool,
        &c.owner,
        settlement_id,
        json!({ "tenders": too_many }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let mut long_ref = t(c.method_id, "10.00");
    long_ref["reference_number"] = json!("x".repeat(121));
    let (status, _, _) = post_payment(
        &pool,
        &c.owner,
        settlement_id,
        json!({ "tenders": [long_ref] }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = post_payment(
        &pool,
        &c.owner,
        Uuid::now_v7(),
        json!({ "tenders": [t(c.method_id, "10.00")] }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, ct, _) = post_payment(
        &pool,
        &c.owner,
        voided_id,
        json!({ "tenders": [t(c.method_id, "10.00")] }),
    )
    .await;
    assert_problem(status, &ct, StatusCode::CONFLICT);
    let (status, ct, _) = post_payment(
        &pool,
        &c.manager,
        settlement_id,
        json!({ "tenders": [t(c.method_id, "10.00")] }),
    )
    .await;
    assert_problem(status, &ct, StatusCode::FORBIDDEN);
    assert_eq!(counts(&pool).await, before);
    assert_eq!(wallet_balance(&pool, &c.owner, c.wallet_id).await, "0.00");
}

#[sqlx::test(migrations = "./migrations")]
async fn void_pending_settlement_lifecycle_replay_and_rbac(pool: PgPool) {
    let c = fixture(&pool, "Void Worker").await;
    let settlement_id = settle(
        &pool,
        &c.owner,
        c.profile_id,
        "2026-01-01",
        "2026-01-31",
        "2026-01-31",
        "300.00",
    )
    .await;
    let accrual_id: Uuid = sqlx::query_scalar("SELECT id FROM journal_entries WHERE payroll_settlement_id = $1 AND entry_type = 'payroll'").bind(settlement_id).fetch_one(&pool).await.unwrap();
    let reversals = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM journal_entries WHERE reverses_entry_id = $1",
        )
        .bind(accrual_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before = counts(&pool).await;
    let (status, ct, _) = post_void(
        &pool,
        &c.manager,
        settlement_id,
        json!({ "reason": "Manager" }),
    )
    .await;
    assert_problem(status, &ct, StatusCode::FORBIDDEN);
    assert_eq!(counts(&pool).await, before);
    for reason in [
        "".to_string(),
        "  \t\n ".to_string(),
        "r".repeat(501),
        "B\u{0007}d".into(),
        "B\u{200B}d".into(),
        "B\u{2028}d".into(),
    ] {
        let (status, ct, _) =
            post_void(&pool, &c.owner, settlement_id, json!({ "reason": reason })).await;
        assert_problem(status, &ct, StatusCode::UNPROCESSABLE_ENTITY);
    }
    for key in [json!("   "), json!("k".repeat(101))] {
        let (status, _, _) = post_void(
            &pool,
            &c.owner,
            settlement_id,
            json!({ "reason": "Valid", "idempotency_key": key }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!((reversals().await, counts(&pool).await), (0, before));

    let body = json!({ "reason": "  Duplicate period  ", "idempotency_key": "  void-key-1  " });
    let (status, _, voided) = post_void(&pool, &c.owner, settlement_id, body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{voided}");
    assert_eq!(
        (
            voided["is_voided"].as_bool().unwrap(),
            voided["status"].as_str().unwrap(),
            voided["void_reason"].as_str().unwrap()
        ),
        (true, "voided", "Duplicate period")
    );
    assert!(voided["voided_at"].is_string());
    assert_eq!(
        (
            voided["paid_total"].as_str().unwrap(),
            voided["outstanding_total"].as_str().unwrap()
        ),
        ("0.00", "0.00")
    );
    assert_eq!(reversals().await, 1);
    let note: String =
        sqlx::query_scalar("SELECT note FROM journal_entries WHERE reverses_entry_id = $1")
            .bind(accrual_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(note, "Duplicate period");
    let l = ledger(&pool, &c.owner, c.profile_id).await;
    assert_eq!(
        (
            l["accrued_total"].as_str().unwrap(),
            l["payable_balance"].as_str().unwrap()
        ),
        ("0.00", "0.00")
    );
    let after = counts(&pool).await;
    let (status, _, replay) = post_void(&pool, &c.owner, settlement_id, body).await;
    assert_eq!(
        (status, replay["status"].as_str().unwrap()),
        (StatusCode::OK, "voided")
    );
    assert_eq!(counts(&pool).await, after);
    assert_eq!(reversals().await, 1);
    let (status, ct, _) = post_void(
        &pool,
        &c.owner,
        settlement_id,
        json!({ "reason": "Another reason", "idempotency_key": "void-key-1" }),
    )
    .await;
    assert_problem(status, &ct, StatusCode::CONFLICT);
    let (status, _, _) = post_void(
        &pool,
        &c.owner,
        settlement_id,
        json!({ "reason": "Second void" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _, _) = post_void(
        &pool,
        &c.owner,
        Uuid::now_v7(),
        json!({ "reason": "Unknown" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!((counts(&pool).await, reversals().await), (after, 1));
}

#[sqlx::test(migrations = "./migrations")]
async fn void_paid_settlement_preserves_cash_and_releases_advance_credit(pool: PgPool) {
    let c = fixture(&pool, "Paid Worker").await;
    let settlement_id = settle(
        &pool,
        &c.owner,
        c.profile_id,
        "2026-01-01",
        "2026-01-31",
        "2026-01-31",
        "250.00",
    )
    .await;
    let (status, _, advance) = post_profile(
        &pool,
        &c.owner,
        c.profile_id,
        json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "100.00" }] }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let advance_payment_id = Uuid::parse_str(advance["payment"]["id"].as_str().unwrap()).unwrap();
    let (status, _, paid) = post_payment(
        &pool,
        &c.owner,
        settlement_id,
        json!({
            "apply_advances": true,
            "tenders": [{ "payment_method_id": c.method_id, "amount": "150.00" }]
        }),
    )
    .await;
    assert_eq!(
        (status, paid["status"].as_str().unwrap()),
        (StatusCode::CREATED, "paid")
    );
    assert_eq!(
        wallet_balance(&pool, &c.owner, c.wallet_id).await,
        "-250.00"
    );

    let (status, _, voided) = post_void(
        &pool,
        &c.owner,
        settlement_id,
        json!({ "reason": "  Paid settlement void  " }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{voided}");
    assert_eq!(
        (
            voided["is_voided"].as_bool().unwrap(),
            voided["status"].as_str().unwrap()
        ),
        (true, "voided")
    );
    assert_eq!(
        wallet_balance(&pool, &c.owner, c.wallet_id).await,
        "-250.00"
    );
    let reversed: Vec<String> = sqlx::query_scalar("SELECT orig.entry_type::text FROM journal_entries rev JOIN journal_entries orig ON orig.id = rev.reverses_entry_id").fetch_all(&pool).await.unwrap();
    assert_eq!(reversed, vec!["payroll".to_string()]);
    let advance_reversed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM journal_entries rev
                        JOIN journal_entries orig ON orig.id = rev.reverses_entry_id
                        JOIN payments p ON p.journal_entry_id = orig.id WHERE p.id = $1)",
    )
    .bind(advance_payment_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!advance_reversed);
    let l = ledger(&pool, &c.owner, c.profile_id).await;
    assert_eq!(
        (
            l["accrued_total"].as_str().unwrap(),
            l["paid_total"].as_str().unwrap(),
            l["allocated_total"].as_str().unwrap(),
            l["payable_balance"].as_str().unwrap(),
            l["advance_credit"].as_str().unwrap(),
            l["net_balance"].as_str().unwrap()
        ),
        ("0.00", "250.00", "0.00", "0.00", "250.00", "-250.00")
    );

    let (status, _, next) = send(
        &pool,
        Method::POST,
        "/api/v1/payroll/settlements",
        Some(&c.owner),
        Some(json!({
            "payroll_profile_id": c.profile_id,
            "period_start": "2026-02-01", "period_end": "2026-02-28",
            "settlement_date": "2026-02-28", "base_amount": "200.00"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{next}");
    assert_eq!(
        (
            next["status"].as_str().unwrap(),
            next["paid_total"].as_str().unwrap()
        ),
        ("paid", "200.00")
    );
    assert_eq!(next["allocations"].as_array().unwrap().len(), 2);
    let l = ledger(&pool, &c.owner, c.profile_id).await;
    assert_eq!(
        (
            l["accrued_total"].as_str().unwrap(),
            l["paid_total"].as_str().unwrap(),
            l["allocated_total"].as_str().unwrap(),
            l["advance_credit"].as_str().unwrap(),
            l["net_balance"].as_str().unwrap()
        ),
        ("200.00", "250.00", "200.00", "50.00", "-50.00")
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn lock_contention_on_employee_ap_or_wallet_returns_409_without_writes(pool: PgPool) {
    let c = fixture(&pool, "Lock Worker").await;
    let settlement_id = settle(
        &pool,
        &c.owner,
        c.profile_id,
        "2026-01-01",
        "2026-01-31",
        "2026-01-31",
        "200.00",
    )
    .await;
    let before = counts(&pool).await;
    let profile_body =
        json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "50.00" }] });
    let payment_body =
        json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "25.00" }] });
    let void_body = json!({ "reason": "Locked void" });

    for account_id in [c.profile_account, c.wallet_account] {
        let mut holder = pool.acquire().await.unwrap();
        let key = lock_key(account_id);
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(key)
            .execute(&mut *holder)
            .await
            .unwrap();
        let (status, ct, body) = tokio::time::timeout(
            Duration::from_secs(20),
            post_profile(&pool, &c.owner, c.profile_id, profile_body.clone()),
        )
        .await
        .expect("bounded lock wait");
        let _: bool = sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
            .bind(key)
            .fetch_one(&mut *holder)
            .await
            .unwrap();
        assert_problem(status, &ct, StatusCode::CONFLICT);
        assert_eq!(body["status"], 409);
        assert_eq!(counts(&pool).await, before);
    }
    for (account_id, is_void) in [(c.wallet_account, false), (c.profile_account, true)] {
        let mut holder = pool.acquire().await.unwrap();
        let key = lock_key(account_id);
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(key)
            .execute(&mut *holder)
            .await
            .unwrap();
        let call = async {
            if is_void {
                post_void(&pool, &c.owner, settlement_id, void_body.clone()).await
            } else {
                post_payment(&pool, &c.owner, settlement_id, payment_body.clone()).await
            }
        };
        let (status, ct, body) = tokio::time::timeout(Duration::from_secs(20), call)
            .await
            .expect("bounded lock wait");
        let _: bool = sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
            .bind(key)
            .fetch_one(&mut *holder)
            .await
            .unwrap();
        assert_problem(status, &ct, StatusCode::CONFLICT);
        assert_eq!(body["status"], 409);
        assert_eq!(counts(&pool).await, before);
    }
    assert_eq!(wallet_balance(&pool, &c.owner, c.wallet_id).await, "0.00");
    let s = get_settlement(&pool, &c.owner, settlement_id).await;
    assert_eq!(
        (s["is_voided"].clone(), s["paid_total"].clone()),
        (json!(false), json!("0.00"))
    );
}

mod verifier_t4a_probes {
    use super::*;

    // Covers S6/Risk2 (401/403/404 + zero writes) and S4 (no inactive/unknown side effects)
    #[sqlx::test(migrations = "./migrations")]
    async fn verifier_t4a_rbac_401_403_extractor_order_and_zero_writes(pool: PgPool) {
        let c = fixture(&pool, "Rbac Probe").await;
        let settlement_id = settle(
            &pool,
            &c.owner,
            c.profile_id,
            "2026-01-01",
            "2026-01-31",
            "2026-01-31",
            "200.00",
        )
        .await;
        let before = counts(&pool).await;
        let profile_body =
            json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "10.00" }] });
        let settle_body =
            json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "10.00" }] });
        let void_body = json!({ "reason": "Anonymous void" });
        let paths = [
            (
                format!("/api/v1/payroll/profiles/{}/payments", c.profile_id),
                profile_body.clone(),
            ),
            (
                format!("/api/v1/payroll/settlements/{settlement_id}/payments"),
                settle_body.clone(),
            ),
            (
                format!("/api/v1/payroll/settlements/{settlement_id}/void"),
                void_body.clone(),
            ),
        ];
        for (path, body) in &paths {
            let (status, ct, _) = send(&pool, Method::POST, path, None, Some(body.clone())).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path} ct={ct}");
            assert!(ct.starts_with("application/problem+json"), "{path}: {ct}");
        }
        let (status, ct, _) = send(
            &pool,
            Method::POST,
            &paths[0].0,
            None,
            Some(json!("not-an-object")),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "ct={ct}");
        for (path, body) in [
            (paths[0].0.clone(), json!({})),
            (
                paths[0].0.clone(),
                json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "0.00" }] }),
            ),
            (paths[1].0.clone(), json!({})),
            (paths[1].0.clone(), json!({ "apply_advances": false })),
            (paths[2].0.clone(), json!({ "reason": "Manager void" })),
            (paths[2].0.clone(), json!({ "reason": "" })),
        ] {
            let (status, ct, _) =
                send(&pool, Method::POST, &path, Some(&c.manager), Some(body)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path} ct={ct}");
            assert!(ct.starts_with("application/problem+json"), "{path}: {ct}");
        }
        let (status, ct, _) =
            post_profile(&pool, &c.owner, Uuid::now_v7(), profile_body.clone()).await;
        assert_problem(status, &ct, StatusCode::NOT_FOUND);
        let (status, ct, _) =
            post_payment(&pool, &c.owner, Uuid::now_v7(), settle_body.clone()).await;
        assert_problem(status, &ct, StatusCode::NOT_FOUND);
        let (status, ct, _) = post_void(&pool, &c.owner, Uuid::now_v7(), void_body.clone()).await;
        assert_problem(status, &ct, StatusCode::NOT_FOUND);
        assert_eq!(counts(&pool).await, before);
        let s = get_settlement(&pool, &c.owner, settlement_id).await;
        assert_eq!(
            (s["is_voided"].clone(), s["status"].clone()),
            (json!(false), json!("pending"))
        );
        assert_eq!(wallet_balance(&pool, &c.owner, c.wallet_id).await, "0.00");
    }

    // Covers S4/Risk4 (idempotency hash only client fields: replay after day rollover/profile edits; mismatch 409)
    #[sqlx::test(migrations = "./migrations")]
    async fn verifier_t4a_idempotency_replay_ignores_mutable_state(pool: PgPool) {
        let c = fixture(&pool, "Replay Probe").await;
        let (status, _, _) = send(
            &pool,
            Method::PATCH,
            "/api/v1/settings",
            Some(&c.owner),
            Some(json!({ "timezone": "Pacific/Niue" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let day_before = organox::settings::repository::business_today(&pool)
            .await
            .unwrap();
        let settlement_id = settle(
            &pool,
            &c.owner,
            c.profile_id,
            "2026-01-01",
            "2026-01-31",
            "2026-01-31",
            "300.00",
        )
        .await;
        let profile_body = json!({
            "tenders": [{ "payment_method_id": c.method_id, "amount": "100.00", "reference_number": "  ADV-1  " }],
            "note": "  Advance  ", "idempotency_key": "  prof-replay-key  "
        });
        let (status, _, first) =
            post_profile(&pool, &c.owner, c.profile_id, profile_body.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{first}");
        let profile_payment_id = first["payment"]["id"].clone();
        let settle_body = json!({
            "tenders": [{ "payment_method_id": c.method_id, "amount": "50.00" }],
            "note": "  Settlement  ", "idempotency_key": "  spay-replay-key  "
        });
        let (status, _, paid) =
            post_payment(&pool, &c.owner, settlement_id, settle_body.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{paid}");
        let settle_payment_id = paid["payments"].as_array().unwrap()[0]["id"].clone();
        let before = counts(&pool).await;
        let (status, _, _) = send(
            &pool,
            Method::PATCH,
            &format!("/api/v1/payroll/profiles/{}", c.profile_id),
            Some(&c.owner),
            Some(json!({ "pay_frequency": "weekly", "base_salary": "2222.00", "note": "Edited" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = send(
            &pool,
            Method::PATCH,
            "/api/v1/settings",
            Some(&c.owner),
            Some(json!({ "timezone": "Pacific/Kiritimati" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let day_after = organox::settings::repository::business_today(&pool)
            .await
            .unwrap();
        assert_ne!(day_before, day_after);
        let (status, _, replay) =
            post_profile(&pool, &c.owner, c.profile_id, profile_body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(replay["payment"]["id"], profile_payment_id);
        let (status, _, replay) =
            post_payment(&pool, &c.owner, settlement_id, settle_body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(
            replay["payments"].as_array().unwrap()[0]["id"],
            settle_payment_id
        );
        assert_eq!(replay["paid_total"], "50.00");
        assert_eq!(counts(&pool).await, before);
        let mut bad_profile = profile_body.clone();
        bad_profile["tenders"][0]["amount"] = json!("100.01");
        let (status, ct, _) = post_profile(&pool, &c.owner, c.profile_id, bad_profile).await;
        assert_problem(status, &ct, StatusCode::CONFLICT);
        let mut bad_flag = profile_body;
        bad_flag["apply_to_open_settlements"] = json!(true);
        let (status, ct, _) = post_profile(&pool, &c.owner, c.profile_id, bad_flag).await;
        assert_problem(status, &ct, StatusCode::CONFLICT);
        let mut bad_settle = settle_body.clone();
        bad_settle["apply_advances"] = json!(true);
        let (status, ct, _) = post_payment(&pool, &c.owner, settlement_id, bad_settle).await;
        assert_problem(status, &ct, StatusCode::CONFLICT);
        let mut bad_note = settle_body;
        bad_note["note"] = json!("Other");
        let (status, ct, _) = post_payment(&pool, &c.owner, settlement_id, bad_note).await;
        assert_problem(status, &ct, StatusCode::CONFLICT);
        let void_body =
            json!({ "reason": "  Duplicate period  ", "idempotency_key": "  void-replay-key  " });
        let (status, _, voided) =
            post_void(&pool, &c.owner, settlement_id, void_body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{voided}");
        let after_void = counts(&pool).await;
        let (status, _, replay) = post_void(&pool, &c.owner, settlement_id, void_body).await;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(
            (replay["is_voided"].clone(), replay["status"].clone()),
            (json!(true), json!("voided"))
        );
        assert_eq!(counts(&pool).await, after_void);
        let (status, ct, _) = post_void(
            &pool,
            &c.owner,
            settlement_id,
            json!({ "reason": "Different reason", "idempotency_key": "  void-replay-key  " }),
        )
        .await;
        assert_problem(status, &ct, StatusCode::CONFLICT);
        let (status, ct, _) = post_void(
            &pool,
            &c.owner,
            settlement_id,
            json!({ "reason": "New key" }),
        )
        .await;
        assert_problem(status, &ct, StatusCode::CONFLICT);
        assert_eq!(counts(&pool).await, after_void);
        assert_eq!(
            wallet_balance(&pool, &c.owner, c.wallet_id).await,
            "-150.00"
        );
    }

    // Covers S4/Risk4 (FIFO tie-break, accrual-only void releases credit, cash preserved, list status)
    #[sqlx::test(migrations = "./migrations")]
    async fn verifier_t4a_fifo_same_date_by_created_at_and_void_releases_credit(pool: PgPool) {
        let c = fixture(&pool, "Fifo Void Probe").await;
        let first = settle(
            &pool,
            &c.owner,
            c.profile_id,
            "2026-01-01",
            "2026-01-31",
            "2026-01-31",
            "100.00",
        )
        .await;
        let second = settle(
            &pool,
            &c.owner,
            c.profile_id,
            "2026-01-01",
            "2026-01-31",
            "2026-01-31",
            "120.00",
        )
        .await;
        let profile_payment_body = json!({
            "tenders": [{ "payment_method_id": c.method_id, "amount": "150.00" }],
            "apply_to_open_settlements": true, "idempotency_key": "fifo-void-replay"
        });
        let (status, _, applied) =
            post_profile(&pool, &c.owner, c.profile_id, profile_payment_body.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{applied}");
        let allocs = applied["allocations"].as_array().unwrap();
        assert_eq!(allocs.len(), 2);
        assert_eq!(
            (
                allocs[0]["settlement_id"].clone(),
                allocs[0]["amount"].clone()
            ),
            (json!(first.to_string()), json!("100.00"))
        );
        assert_eq!(
            (
                allocs[1]["settlement_id"].clone(),
                allocs[1]["amount"].clone()
            ),
            (json!(second.to_string()), json!("50.00"))
        );
        assert_eq!(applied["applied_total"], "150.00");
        assert_eq!(applied["unallocated_total"], "0.00");
        assert_eq!(applied["advance_credit"], "0.00");
        assert_eq!(
            wallet_balance(&pool, &c.owner, c.wallet_id).await,
            "-150.00"
        );
        let (status, _, voided) = post_void(
            &pool,
            &c.owner,
            first,
            json!({ "reason": "Duplicate period" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{voided}");
        assert_eq!(
            (
                voided["is_voided"].as_bool().unwrap(),
                voided["status"].as_str().unwrap(),
                voided["paid_total"].as_str().unwrap(),
                voided["outstanding_total"].as_str().unwrap()
            ),
            (true, "voided", "0.00", "0.00")
        );
        let (kind, lines): (String, i64) = sqlx::query_as(
            "SELECT orig.entry_type::text, (SELECT count(*) FROM journal_lines jl WHERE jl.entry_id = rev.id)
             FROM journal_entries rev JOIN journal_entries orig ON orig.id = rev.reverses_entry_id",
        ).fetch_one(&pool).await.unwrap();
        assert_eq!((kind.as_str(), lines), ("payroll", 2));
        assert_eq!(
            wallet_balance(&pool, &c.owner, c.wallet_id).await,
            "-150.00"
        );
        let l = ledger(&pool, &c.owner, c.profile_id).await;
        assert_eq!(
            (
                l["paid_total"].as_str().unwrap(),
                l["allocated_total"].as_str().unwrap(),
                l["advance_credit"].as_str().unwrap()
            ),
            ("150.00", "50.00", "100.00")
        );
        let (status, _, replay) =
            post_profile(&pool, &c.owner, c.profile_id, profile_payment_body).await;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(replay["applied_total"], "50.00");
        assert_eq!(replay["unallocated_total"], "100.00");
        assert_eq!(replay["advance_credit"], "100.00");
        assert_eq!(replay["allocations"].as_array().unwrap().len(), 1);
        let (status, _, listed) = send(
            &pool,
            Method::GET,
            "/api/v1/payroll/settlements?status=voided",
            Some(&c.owner),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listed["items"].as_array().unwrap().len(), 1);
        assert_eq!(listed["items"][0]["id"], first.to_string());
        let (status, _, third) = send(&pool, Method::POST, "/api/v1/payroll/settlements", Some(&c.owner), Some(json!({
            "payroll_profile_id": c.profile_id, "period_start": "2026-02-01", "period_end": "2026-02-28",
            "settlement_date": "2026-02-28", "base_amount": "200.00"
        }))).await;
        assert_eq!(status, StatusCode::CREATED, "{third}");
        assert_eq!(
            (
                third["status"].as_str().unwrap(),
                third["paid_total"].as_str().unwrap(),
                third["outstanding_total"].as_str().unwrap()
            ),
            ("partial", "100.00", "100.00")
        );
        assert_eq!(third["allocations"].as_array().unwrap().len(), 1);
        let l = ledger(&pool, &c.owner, c.profile_id).await;
        assert_eq!(
            (
                l["allocated_total"].as_str().unwrap(),
                l["advance_credit"].as_str().unwrap()
            ),
            ("150.00", "0.00")
        );
    }

    // Covers S4/Risk4 (advance-only 200 no entry, advance+tender overpay 422, exact error texts)
    #[sqlx::test(migrations = "./migrations")]
    async fn verifier_t4a_advance_only_and_overpay_bounds(pool: PgPool) {
        let c = fixture(&pool, "Advance Bounds Probe").await;
        let settlement_id = settle(
            &pool,
            &c.owner,
            c.profile_id,
            "2026-01-01",
            "2026-01-31",
            "2026-01-31",
            "300.00",
        )
        .await;
        let (status, _, _) = post_profile(
            &pool,
            &c.owner,
            c.profile_id,
            json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "100.00" }] }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let before_combined = counts(&pool).await;
        let (status, ct, problem) = post_payment(&pool, &c.owner, settlement_id, json!({
            "apply_advances": true, "tenders": [{ "payment_method_id": c.method_id, "amount": "200.01" }]
        })).await;
        assert_problem(status, &ct, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            problem["detail"],
            "the payment exceeds the settlement's remaining balance"
        );
        assert_eq!(counts(&pool).await, before_combined);
        assert_eq!(
            wallet_balance(&pool, &c.owner, c.wallet_id).await,
            "-100.00"
        );
        let before = counts(&pool).await;
        let (status, _, advanced) = post_payment(
            &pool,
            &c.owner,
            settlement_id,
            json!({ "apply_advances": true }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{advanced}");
        assert_eq!(
            (
                advanced["paid_total"].as_str().unwrap(),
                advanced["outstanding_total"].as_str().unwrap(),
                advanced["status"].as_str().unwrap()
            ),
            ("100.00", "200.00", "partial")
        );
        let after_advance = counts(&pool).await;
        assert_eq!(
            (
                after_advance.1,
                after_advance.2,
                after_advance.3,
                after_advance.4,
                after_advance.5
            ),
            (before.1, before.2, before.3 + 1, before.4, before.5)
        );
        let before_over = counts(&pool).await;
        let (status, ct, problem) = post_payment(
            &pool,
            &c.owner,
            settlement_id,
            json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "200.01" }] }),
        )
        .await;
        assert_problem(status, &ct, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            problem["detail"],
            "the payment exceeds the settlement's remaining balance"
        );
        assert_eq!(counts(&pool).await, before_over);
        let (status, ct, problem) = post_payment(
            &pool,
            &c.owner,
            settlement_id,
            json!({ "apply_advances": true }),
        )
        .await;
        assert_problem(status, &ct, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["detail"], "no available advance credit to apply");
        let (status, ct, problem) = post_payment(&pool, &c.owner, settlement_id, json!({})).await;
        assert_problem(status, &ct, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            problem["detail"],
            "send at least one tender or set apply_advances to true"
        );
        let (status, ct, problem) = post_payment(
            &pool,
            &c.owner,
            settlement_id,
            json!({ "apply_advances": true, "idempotency_key": "adv-only-key" }),
        )
        .await;
        assert_problem(status, &ct, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            problem["detail"],
            "an idempotency key requires at least one tender"
        );
        assert_eq!(counts(&pool).await, before_over);
    }

    // Covers S4/Risk4 (concurrent same-key payments, void vs payment race, same-key voids)
    #[sqlx::test(migrations = "./migrations")]
    async fn verifier_t4a_concurrency_races_serialize_without_partial_writes(pool: PgPool) {
        let c = fixture(&pool, "Race Probe").await;
        let settlement_id = settle(
            &pool,
            &c.owner,
            c.profile_id,
            "2026-01-01",
            "2026-01-31",
            "2026-01-31",
            "250.00",
        )
        .await;
        let body = json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "100.00" }], "idempotency_key": "race-spay-key" });
        let (a, b) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(
                post_payment(&pool, &c.owner, settlement_id, body.clone()),
                post_payment(&pool, &c.owner, settlement_id, body.clone())
            )
        })
        .await
        .expect("concurrent settlement payments must not deadlock");
        let mut statuses = [a.0.as_u16(), b.0.as_u16()];
        statuses.sort();
        assert_eq!(statuses, [200, 201], "a={:?} b={:?}", a.2, b.2);
        assert_eq!(a.2["paid_total"], "100.00");
        assert_eq!(b.2["paid_total"], "100.00");
        assert_eq!(
            wallet_balance(&pool, &c.owner, c.wallet_id).await,
            "-100.00"
        );
        let s = get_settlement(&pool, &c.owner, settlement_id).await;
        assert_eq!(
            (
                s["paid_total"].as_str().unwrap(),
                s["status"].as_str().unwrap()
            ),
            ("100.00", "partial")
        );
        let (payments, tenders): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM payments), (SELECT count(*) FROM payment_tenders)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((payments, tenders), (1, 1));
        let race_id = settle(
            &pool,
            &c.owner,
            c.profile_id,
            "2026-02-01",
            "2026-02-28",
            "2026-02-28",
            "200.00",
        )
        .await;
        let (void_res, pay_res) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(
                post_void(
                    &pool,
                    &c.owner,
                    race_id,
                    json!({ "reason": "Race void", "idempotency_key": "race-void-key" })
                ),
                post_payment(
                    &pool,
                    &c.owner,
                    race_id,
                    json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "100.00" }] })
                )
            )
        })
        .await
        .expect("void/payment race must not deadlock");
        assert_eq!(void_res.0, StatusCode::OK, "void: {:?}", void_res.2);
        assert_eq!(void_res.2["status"], "voided");
        assert!(
            pay_res.0 == StatusCode::CREATED || pay_res.0 == StatusCode::CONFLICT,
            "payment race status {} body {:?}",
            pay_res.0,
            pay_res.2
        );
        let race = get_settlement(&pool, &c.owner, race_id).await;
        assert_eq!(
            (
                race["is_voided"].as_bool().unwrap(),
                race["status"].as_str().unwrap()
            ),
            (true, "voided")
        );
        assert_eq!(race["paid_total"], "0.00");
        assert_eq!(race["outstanding_total"], "0.00");
        if pay_res.0 == StatusCode::CONFLICT {
            assert_eq!(
                pay_res.2["detail"],
                "cannot pay a voided payroll settlement"
            );
            assert_eq!(
                wallet_balance(&pool, &c.owner, c.wallet_id).await,
                "-100.00"
            );
            let l = ledger(&pool, &c.owner, c.profile_id).await;
            assert_eq!(l["advance_credit"], "0.00");
        } else {
            let pay_paid = pay_res.2["paid_total"].as_str().unwrap();
            assert!(
                pay_paid == "100.00" || pay_paid == "0.00",
                "payment response paid_total should reflect pre-void or post-void state, got {pay_paid}"
            );
            assert_eq!(
                wallet_balance(&pool, &c.owner, c.wallet_id).await,
                "-200.00"
            );
            let l = ledger(&pool, &c.owner, c.profile_id).await;
            assert_eq!(
                (
                    l["paid_total"].as_str().unwrap(),
                    l["advance_credit"].as_str().unwrap()
                ),
                ("200.00", "100.00")
            );
        }
        let void_id = settle(
            &pool,
            &c.owner,
            c.profile_id,
            "2026-03-01",
            "2026-03-31",
            "2026-03-31",
            "50.00",
        )
        .await;
        let accrual: Uuid = sqlx::query_scalar("SELECT id FROM journal_entries WHERE payroll_settlement_id = $1 AND entry_type = 'payroll'").bind(void_id).fetch_one(&pool).await.unwrap();
        let void_body = json!({ "reason": "Concurrent void", "idempotency_key": "race-void-same" });
        let (v1, v2) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(
                post_void(&pool, &c.owner, void_id, void_body.clone()),
                post_void(&pool, &c.owner, void_id, void_body.clone())
            )
        })
        .await
        .expect("concurrent voids must not deadlock");
        assert_eq!((v1.0, v2.0), (StatusCode::OK, StatusCode::OK));
        let reversals: i64 =
            sqlx::query_scalar("SELECT count(*) FROM journal_entries WHERE reverses_entry_id = $1")
                .bind(accrual)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(reversals, 1);
    }

    // Covers S4/S6 (manager redaction on settlement-directed payment detail and wallet movements)
    #[sqlx::test(migrations = "./migrations")]
    async fn verifier_t4a_manager_redaction_on_settlement_payment_surfaces(pool: PgPool) {
        let c = fixture(&pool, "Redact Settle Probe").await;
        let settlement_id = settle(
            &pool,
            &c.owner,
            c.profile_id,
            "2026-01-01",
            "2026-01-31",
            "2026-01-31",
            "300.00",
        )
        .await;
        let (status, _, paid) = post_payment(&pool, &c.owner, settlement_id, json!({
            "tenders": [{ "payment_method_id": c.method_id, "amount": "75.00", "reference_number": "  REF-SEC  ", "note": "  Tender note  " }],
            "note": "  Secret settlement note  "
        })).await;
        assert_eq!(status, StatusCode::CREATED, "{paid}");
        let payment_id = Uuid::parse_str(paid["payments"][0]["id"].as_str().unwrap()).unwrap();
        let (status, _, owner_detail) = send(
            &pool,
            Method::GET,
            &format!("/api/v1/payments/{payment_id}"),
            Some(&c.owner),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(owner_detail["employee_name"], "Redact Settle Probe");
        assert_eq!(owner_detail["payroll_profile_id"], c.profile_id.to_string());
        assert_eq!(
            owner_detail["payroll_settlement_id"],
            settlement_id.to_string()
        );
        assert_eq!(owner_detail["note"], "Secret settlement note");
        assert_eq!(owner_detail["tenders"][0]["reference_number"], "REF-SEC");
        assert_eq!(owner_detail["tenders"][0]["note"], "Tender note");
        let (status, _, mgr_detail) = send(
            &pool,
            Method::GET,
            &format!("/api/v1/payments/{payment_id}"),
            Some(&c.manager),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(mgr_detail["total"], "75.00");
        for field in [
            "employee_name",
            "payroll_profile_id",
            "payroll_settlement_id",
            "note",
        ] {
            assert_eq!(mgr_detail[field], Value::Null, "{field}");
        }
        assert_eq!(mgr_detail["tenders"][0]["reference_number"], Value::Null);
        assert_eq!(mgr_detail["tenders"][0]["note"], Value::Null);
        let (status, _, owner_moves) = send(
            &pool,
            Method::GET,
            &format!("/api/v1/wallets/{}/movements", c.wallet_id),
            Some(&c.owner),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let row = &owner_moves.as_array().unwrap()[0];
        assert_eq!(row["kind"], "payroll_payment");
        assert_eq!(row["employee_name"], "Redact Settle Probe");
        assert_eq!(row["payroll_profile_id"], c.profile_id.to_string());
        assert_eq!(row["payroll_settlement_id"], settlement_id.to_string());
        assert_eq!(row["payroll_settlement_doc_number"], 1);
        assert_eq!(row["note"], "Payroll settlement PAY-000001");
        assert_eq!(row["reference_number"], "REF-SEC");
        let (status, _, mgr_moves) = send(
            &pool,
            Method::GET,
            &format!("/api/v1/wallets/{}/movements", c.wallet_id),
            Some(&c.manager),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let row = &mgr_moves.as_array().unwrap()[0];
        assert_eq!(
            (
                row["kind"].as_str().unwrap(),
                row["amount"].as_str().unwrap()
            ),
            ("payroll_payment", "75.00")
        );
        for field in [
            "employee_name",
            "payroll_profile_id",
            "payroll_settlement_id",
            "payroll_settlement_doc_number",
            "note",
            "reference_number",
        ] {
            assert_eq!(row[field], Value::Null, "{field}");
        }
        assert_eq!(wallet_balance(&pool, &c.owner, c.wallet_id).await, "-75.00");
        assert_eq!(
            wallet_balance(&pool, &c.manager, c.wallet_id).await,
            "-75.00"
        );
    }

    // Covers S4 (profile-payment validation boundaries + zero writes)
    #[sqlx::test(migrations = "./migrations")]
    async fn verifier_t4a_profile_payment_validation_zero_writes(pool: PgPool) {
        let c = fixture(&pool, "Profile Validation Probe").await;
        let (inactive_wallet, _, inactive_wallet_method) =
            create_wallet_and_method(&pool, &c.owner, "InactiveWallet").await;
        let (_, _, inactive_method) =
            create_wallet_and_method(&pool, &c.owner, "InactiveMethod").await;
        for (kind, id) in [
            ("payment-methods", inactive_method),
            ("wallets", inactive_wallet),
        ] {
            let (status, _, _) = send(
                &pool,
                Method::PATCH,
                &format!("/api/v1/{kind}/{id}"),
                Some(&c.owner),
                Some(json!({ "is_active": false })),
            )
            .await;
            assert_eq!(status, StatusCode::NO_CONTENT);
        }
        let t =
            |method: Uuid, amount: &str| json!({ "payment_method_id": method, "amount": amount });
        let before = counts(&pool).await;
        let invalid = vec![
            json!({}),
            json!({ "tenders": [] }),
            json!({ "tenders": [t(c.method_id, "0.00")] }),
            json!({ "tenders": [t(c.method_id, "-1.00")] }),
            json!({ "tenders": [t(c.method_id, "1.005")] }),
            json!({ "tenders": [t(c.method_id, "1000000000000.00")] }),
            json!({ "tenders": [t(inactive_method, "10.00")] }),
            json!({ "tenders": [t(inactive_wallet_method, "10.00")] }),
            json!({ "tenders": [t(Uuid::now_v7(), "10.00")] }),
            json!({ "tenders": [t(c.method_id, "10.00")], "note": "B\u{0007}d" }),
            json!({ "tenders": [t(c.method_id, "10.00")], "idempotency_key": "   " }),
            json!({ "tenders": [t(c.method_id, "10.00")], "idempotency_key": "k".repeat(101) }),
        ];
        for body in invalid {
            let (status, ct, problem) = post_profile(&pool, &c.owner, c.profile_id, body).await;
            assert_problem(status, &ct, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(problem["status"], 422);
        }
        let too_many: Vec<Value> = (0..21).map(|_| t(c.method_id, "1.00")).collect();
        let (status, _, _) = post_profile(
            &pool,
            &c.owner,
            c.profile_id,
            json!({ "tenders": too_many }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let mut long_ref = t(c.method_id, "10.00");
        long_ref["reference_number"] = json!("x".repeat(121));
        let (status, _, _) = post_profile(
            &pool,
            &c.owner,
            c.profile_id,
            json!({ "tenders": [long_ref] }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let mut long_note =
            json!({ "tenders": [{ "payment_method_id": c.method_id, "amount": "10.00" }] });
        long_note["note"] = json!("n".repeat(501));
        let (status, _, _) = post_profile(&pool, &c.owner, c.profile_id, long_note).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(counts(&pool).await, before);
        assert_eq!(wallet_balance(&pool, &c.owner, c.wallet_id).await, "0.00");
        let l = ledger(&pool, &c.owner, c.profile_id).await;
        assert_eq!(
            (
                l["paid_total"].as_str().unwrap(),
                l["advance_credit"].as_str().unwrap()
            ),
            ("0.00", "0.00")
        );
    }
}
