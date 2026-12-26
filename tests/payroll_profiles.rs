//! Payroll profiles API integration tests (S1, S2, S6).
//!
//! Covers owner-only RBAC on every payroll endpoint, profile creation for
//! active and inactive users, duplicate/not-found/validation rejections, list
//! filtering, accent-insensitive search, deterministic ordering, tri-state
//! PATCH clears, and the employee ledger read with keyset pagination.

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, TimeZone, Utc};
use common::app;
use organox::auth::model::Role;
use organox::auth::repository::{self, NewUser};
use organox::auth::{password, validation};
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const PAYROLL_EXPENSES_ID: &str = "00000000-0000-4000-8000-000000000006";

async fn login_cookie(pool: &PgPool, username: &str, password: &str) -> String {
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "username": username, "password": password }).to_string(),
        ))
        .unwrap();

    let resp = app(pool.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "login must succeed");
    resp.headers()
        .get(header::SET_COOKIE)
        .expect("Set-Cookie header")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

async fn login_as(
    pool: &PgPool,
    username: &str,
    display_name: &str,
    email: Option<&str>,
    role: Role,
) -> (Uuid, String) {
    let password = common::test_password();
    let parsed_username = validation::ValidatedUsername::parse(username).expect("username");
    let parsed_display =
        validation::ValidatedDisplayName::parse(display_name).expect("display name");
    let parsed_email = email.map(|value| validation::ValidatedEmail::parse(value).unwrap());
    let hash = password::hash(&password).expect("hash");
    let user_id = repository::create_user(
        pool,
        NewUser {
            username: &parsed_username,
            display_name: &parsed_display,
            email: parsed_email.as_ref(),
            password_hash: &hash,
            role,
        },
    )
    .await
    .expect("create user");
    let cookie = login_cookie(pool, username, &password).await;
    (user_id, cookie)
}

async fn owner_and_manager(pool: &PgPool) -> (String, String) {
    let (_, owner) = login_as(pool, "owner", "Store Owner", None, Role::Owner).await;
    let (_, manager) = login_as(pool, "manager", "Store Manager", None, Role::Manager).await;
    (owner, manager)
}

async fn seed_worker(
    pool: &PgPool,
    username: &str,
    display_name: &str,
    email: Option<&str>,
    is_active: bool,
) -> Uuid {
    let parsed_username = validation::ValidatedUsername::parse(username).expect("username");
    let parsed_display =
        validation::ValidatedDisplayName::parse(display_name).expect("display name");
    let parsed_email = email.map(|value| validation::ValidatedEmail::parse(value).unwrap());
    let password = common::test_password();
    let hash = password::hash(&password).expect("hash");
    let id = repository::create_user(
        pool,
        NewUser {
            username: &parsed_username,
            display_name: &parsed_display,
            email: parsed_email.as_ref(),
            password_hash: &hash,
            role: Role::Manager,
        },
    )
    .await
    .expect("create worker");
    if !is_active {
        sqlx::query("UPDATE users SET is_active = false WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await
            .expect("deactivate worker");
    }
    id
}

async fn send(
    pool: &PgPool,
    method: &str,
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
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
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
    (status, content_type, parsed)
}

fn id_of(body: &Value, key: &str) -> Uuid {
    Uuid::parse_str(body[key].as_str().expect("uuid string")).expect("valid uuid")
}

async fn create_profile(
    pool: &PgPool,
    cookie: &str,
    user_id: Uuid,
    pay_frequency: &str,
    base_salary: &str,
) -> Value {
    let (status, _, body) = send(
        pool,
        "POST",
        "/api/v1/payroll/profiles",
        Some(cookie),
        Some(json!({
            "user_id": user_id,
            "pay_frequency": pay_frequency,
            "base_salary": base_salary,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create profile: {body}");
    body
}

async fn profile_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM payroll_profiles")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn ledger_account_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM ledger_accounts WHERE kind = 'employee_ap'")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Seed one wallet, one active payment method, and return
/// `(wallet_id, wallet_account_id, payment_method_id)`.
async fn seed_wallet(pool: &PgPool) -> (Uuid, Uuid, Uuid) {
    let account_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO ledger_accounts (id, kind, normal_side)
         VALUES ($1, 'wallet', 'debit')",
    )
    .bind(account_id)
    .execute(pool)
    .await
    .expect("seed wallet ledger account");

    let wallet_id = Uuid::now_v7();
    sqlx::query("INSERT INTO wallets (id, ledger_account_id, name) VALUES ($1, $2, $3)")
        .bind(wallet_id)
        .bind(account_id)
        .bind(format!("Cashbox-{wallet_id}"))
        .execute(pool)
        .await
        .expect("seed wallet");

    let method_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO payment_methods (id, name, wallet_id)
         VALUES ($1, $2, $3)",
    )
    .bind(method_id)
    .bind(format!("Cash-{method_id}"))
    .bind(wallet_id)
    .execute(pool)
    .await
    .expect("seed payment method");

    (wallet_id, account_id, method_id)
}

async fn seed_settlement(
    pool: &PgPool,
    actor: Uuid,
    profile_id: Uuid,
    amount: rust_decimal::Decimal,
) -> (Uuid, i64) {
    let id = Uuid::now_v7();
    let (doc_number,): (i64,) = sqlx::query_as(
        "INSERT INTO payroll_settlements
            (id, payroll_profile_id, period_start, period_end, settlement_date,
             base_amount, additions_total, deductions_total, net_total, created_by)
         VALUES ($1, $2, DATE '2026-01-01', DATE '2026-01-31', DATE '2026-01-31',
                 $3, 0.00, 0.00, $3, $4)
         RETURNING doc_number",
    )
    .bind(id)
    .bind(profile_id)
    .bind(amount)
    .bind(actor)
    .fetch_one(pool)
    .await
    .expect("seed settlement");
    (id, doc_number)
}

async fn post_accrual(
    pool: &PgPool,
    actor: Uuid,
    settlement_id: Uuid,
    profile_account_id: Uuid,
    amount: rust_decimal::Decimal,
    posted_at: DateTime<Utc>,
) -> (Uuid, Uuid) {
    let mut tx = pool.begin().await.expect("begin accrual");
    let entry_id = Uuid::now_v7();
    let charge_line_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries
            (id, entry_type, payroll_settlement_id, created_by, note, posted_at)
         VALUES ($1, 'payroll', $2, $3, $4, $5)",
    )
    .bind(entry_id)
    .bind(settlement_id)
    .bind(actor)
    .bind(format!("Payroll settlement {settlement_id}"))
    .bind(posted_at)
    .execute(&mut *tx)
    .await
    .expect("insert accrual entry");

    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $4, 'expense_leg', $6, 0.00),
           ($2, $3, 2, $5, 'charge',      0.00, $6)",
    )
    .bind(Uuid::now_v7())
    .bind(charge_line_id)
    .bind(entry_id)
    .bind(Uuid::parse_str(PAYROLL_EXPENSES_ID).unwrap())
    .bind(profile_account_id)
    .bind(amount)
    .execute(&mut *tx)
    .await
    .expect("insert accrual lines");

    tx.commit().await.expect("commit accrual");
    (entry_id, charge_line_id)
}

struct SeededPayment {
    entry_id: Uuid,
    payment_line_id: Uuid,
    payment_id: Uuid,
    doc_number: i64,
}

#[allow(clippy::too_many_arguments)]
async fn post_employee_payment(
    pool: &PgPool,
    actor: Uuid,
    profile_id: Uuid,
    profile_account_id: Uuid,
    wallet_id: Uuid,
    wallet_account_id: Uuid,
    method_id: Uuid,
    settlement_id: Option<Uuid>,
    amount: rust_decimal::Decimal,
    posted_at: DateTime<Utc>,
) -> SeededPayment {
    let mut tx = pool.begin().await.expect("begin employee payment");
    let entry_id = Uuid::now_v7();
    let cash_line_id = Uuid::now_v7();
    let payment_line_id = Uuid::now_v7();

    sqlx::query(
        "INSERT INTO journal_entries
            (id, entry_type, payroll_settlement_id, created_by, note, posted_at)
         VALUES ($1, 'payment', $2, $3, $4, $5)",
    )
    .bind(entry_id)
    .bind(settlement_id)
    .bind(actor)
    .bind("Employee payment")
    .bind(posted_at)
    .execute(&mut *tx)
    .await
    .expect("insert payment entry");

    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg', 0.00, $6, $7, NULL),
           ($2, $3, 2, $5, 'payment',  $6, 0.00, NULL, $1)",
    )
    .bind(cash_line_id)
    .bind(payment_line_id)
    .bind(entry_id)
    .bind(wallet_account_id)
    .bind(profile_account_id)
    .bind(amount)
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert payment lines");

    let (payment_id, doc_number): (Uuid, i64) = sqlx::query_as(
        "INSERT INTO payments
            (kind, direction, total, journal_entry_id, payroll_profile_id,
             payroll_settlement_id, created_by)
         VALUES ('employee_payment', 'outflow', $1, $2, $3, $4, $5)
         RETURNING id, doc_number",
    )
    .bind(amount)
    .bind(entry_id)
    .bind(profile_id)
    .bind(settlement_id)
    .bind(actor)
    .fetch_one(&mut *tx)
    .await
    .expect("insert payments row");

    sqlx::query(
        "INSERT INTO payment_tenders
            (payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id)
         VALUES ($1, 1, $2, $3, $4, $5)",
    )
    .bind(payment_id)
    .bind(method_id)
    .bind(wallet_id)
    .bind(amount)
    .bind(cash_line_id)
    .execute(&mut *tx)
    .await
    .expect("insert payment tender");

    tx.commit().await.expect("commit employee payment");
    SeededPayment {
        entry_id,
        payment_line_id,
        payment_id,
        doc_number,
    }
}

async fn allocate(
    pool: &PgPool,
    source_line_id: Uuid,
    target_line_id: Uuid,
    amount: rust_decimal::Decimal,
) {
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(source_line_id)
    .bind(target_line_id)
    .bind(amount)
    .execute(pool)
    .await
    .expect("allocate payment to charge");
}

async fn reverse_payment_entry(
    pool: &PgPool,
    actor: Uuid,
    original_entry_id: Uuid,
    posted_at: DateTime<Utc>,
) -> Uuid {
    let original: Vec<(Uuid, Uuid, rust_decimal::Decimal, rust_decimal::Decimal)> = sqlx::query_as(
        "SELECT id, account_id, debit, credit
         FROM journal_lines
         WHERE entry_id = $1
         ORDER BY line_no ASC",
    )
    .bind(original_entry_id)
    .fetch_all(pool)
    .await
    .expect("load original lines");

    let mut tx = pool.begin().await.expect("begin reversal");
    let reversal_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries
            (id, entry_type, reverses_entry_id, created_by, note, posted_at)
         VALUES ($1, 'reversal', $2, $3, $4, $5)",
    )
    .bind(reversal_id)
    .bind(original_entry_id)
    .bind(actor)
    .bind("Reversed by mistake")
    .bind(posted_at)
    .execute(&mut *tx)
    .await
    .expect("insert reversal entry");

    for (idx, (line_id, account_id, debit, credit)) in original.into_iter().enumerate() {
        let line_no = i16::try_from(idx + 1).expect("line_no fits i16");
        sqlx::query(
            "INSERT INTO journal_lines
                (id, entry_id, line_no, account_id, line_kind, debit, credit,
                 counterpart_line_id)
             VALUES ($1, $2, $3, $4, 'reversal_leg', $5, $6, $7)",
        )
        .bind(Uuid::now_v7())
        .bind(reversal_id)
        .bind(line_no)
        .bind(account_id)
        .bind(credit)
        .bind(debit)
        .bind(line_id)
        .execute(&mut *tx)
        .await
        .expect("insert reversal line");
    }

    tx.commit().await.expect("commit reversal");
    reversal_id
}

#[sqlx::test]
async fn payroll_endpoints_require_session_and_are_owner_only(pool: PgPool) {
    let (owner, manager) = owner_and_manager(&pool).await;
    let worker = seed_worker(&pool, "worker1", "Worker One", None, true).await;
    let profile = create_profile(&pool, &owner, worker, "monthly", "1000.00").await;
    let profile_id = id_of(&profile, "id");

    // Anonymous requests get 401 with problem+json.
    for (method, uri, body) in [
        ("GET", "/api/v1/payroll/profiles".to_string(), None),
        (
            "POST",
            "/api/v1/payroll/profiles".to_string(),
            Some(json!({
                "user_id": worker,
                "pay_frequency": "monthly",
                "base_salary": "1000.00",
            })),
        ),
        (
            "GET",
            format!("/api/v1/payroll/profiles/{profile_id}"),
            None,
        ),
        (
            "PATCH",
            format!("/api/v1/payroll/profiles/{profile_id}"),
            Some(json!({ "is_active": false })),
        ),
        (
            "GET",
            format!("/api/v1/payroll/profiles/{profile_id}/ledger"),
            None,
        ),
    ] {
        let (status, content_type, _) = send(&pool, method, &uri, None, body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
        assert!(
            content_type.starts_with("application/problem+json"),
            "{method} {uri}: {content_type}"
        );
    }

    // Manager is forbidden on every payroll endpoint, and nothing changes.
    let before = profile_count(&pool).await;
    for (method, uri, body) in [
        ("GET", "/api/v1/payroll/profiles".to_string(), None),
        (
            "POST",
            "/api/v1/payroll/profiles".to_string(),
            Some(json!({
                "user_id": Uuid::now_v7(),
                "pay_frequency": "monthly",
                "base_salary": "1000.00",
            })),
        ),
        (
            "GET",
            format!("/api/v1/payroll/profiles/{profile_id}"),
            None,
        ),
        (
            "PATCH",
            format!("/api/v1/payroll/profiles/{profile_id}"),
            Some(json!({ "is_active": false })),
        ),
        (
            "GET",
            format!("/api/v1/payroll/profiles/{profile_id}/ledger"),
            None,
        ),
    ] {
        let (status, content_type, _) = send(&pool, method, &uri, Some(&manager), body).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "manager must get 403 on {method} {uri}"
        );
        assert!(
            content_type.starts_with("application/problem+json"),
            "{method} {uri}: {content_type}"
        );
    }
    assert_eq!(profile_count(&pool).await, before);
    let (status, _, body) = send(
        &pool,
        "GET",
        &format!("/api/v1/payroll/profiles/{profile_id}"),
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["is_active"], true);

    // Owner reaches every endpoint.
    let (status, _, list) =
        send(&pool, "GET", "/api/v1/payroll/profiles", Some(&owner), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    let (status, _, _) = send(
        &pool,
        "GET",
        &format!("/api/v1/payroll/profiles/{profile_id}/ledger"),
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test]
async fn owner_creates_profiles_for_active_and_inactive_users_with_zero_balances(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let active_user = seed_worker(&pool, "active.worker", "Active Worker", None, true).await;
    let inactive_user = seed_worker(
        &pool,
        "inactive.worker",
        "Inactive Worker",
        Some("inactive@example.com"),
        false,
    )
    .await;

    let (status, content_type, created) = send(
        &pool,
        "POST",
        "/api/v1/payroll/profiles",
        Some(&owner),
        Some(json!({
            "user_id": active_user,
            "pay_frequency": "biweekly",
            "base_salary": "1500.50",
            "hire_date": "2026-01-15",
            "note": "  Senior technician  ",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body: {created}");
    assert!(content_type.starts_with("application/json"));
    assert_eq!(created["user_id"], active_user.to_string());
    assert_eq!(created["username"], "active.worker");
    assert_eq!(created["display_name"], "Active Worker");
    assert_eq!(created["email"], Value::Null);
    assert_eq!(created["user_is_active"], true);
    assert_eq!(created["pay_frequency"], "biweekly");
    assert_eq!(created["base_salary"], "1500.50");
    assert_eq!(created["hire_date"], "2026-01-15");
    assert_eq!(created["is_active"], true);
    assert_eq!(created["note"], "Senior technician");
    for field in [
        "accrued_total",
        "paid_total",
        "allocated_total",
        "payable_balance",
        "advance_credit",
        "net_balance",
    ] {
        assert_eq!(created[field], "0.00", "{field} must start at zero");
    }
    assert!(created["created_at"].is_string());
    assert!(created["updated_at"].is_string());

    let profile_id = id_of(&created, "id");
    let stored: (Uuid, String) = sqlx::query_as(
        "SELECT pp.ledger_account_id, la.kind::text
         FROM payroll_profiles pp
         JOIN ledger_accounts la ON la.id = pp.ledger_account_id
         WHERE pp.id = $1",
    )
    .bind(profile_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored.1, "employee_ap");

    // A deactivated login user can still receive a payroll profile; profile
    // is_active is independent from users.is_active.
    let (status, _, inactive_profile) = send(
        &pool,
        "POST",
        "/api/v1/payroll/profiles",
        Some(&owner),
        Some(json!({
            "user_id": inactive_user,
            "pay_frequency": "weekly",
            "base_salary": "800.00",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body: {inactive_profile}");
    assert_eq!(inactive_profile["user_is_active"], false);
    assert_eq!(inactive_profile["is_active"], true);
    assert_eq!(inactive_profile["email"], "inactive@example.com");
    assert_eq!(inactive_profile["hire_date"], Value::Null);
    assert_eq!(inactive_profile["note"], Value::Null);

    // Blank note normalizes to null, matching the expenses validation pattern.
    let third_user = seed_worker(&pool, "blank.note", "Blank Note", None, true).await;
    let (status, _, blank_note) = send(
        &pool,
        "POST",
        "/api/v1/payroll/profiles",
        Some(&owner),
        Some(json!({
            "user_id": third_user,
            "pay_frequency": "daily",
            "base_salary": "0.00",
            "note": "   \t\n ",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body: {blank_note}");
    assert_eq!(blank_note["note"], Value::Null);
    assert_eq!(blank_note["base_salary"], "0.00");
}

#[sqlx::test]
async fn create_profile_rejects_unknown_user_duplicate_and_invalid_input(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let worker = seed_worker(&pool, "worker.dup", "Worker Dup", None, true).await;

    let (status, _, _) = send(
        &pool,
        "POST",
        "/api/v1/payroll/profiles",
        Some(&owner),
        Some(json!({
            "user_id": Uuid::now_v7(),
            "pay_frequency": "monthly",
            "base_salary": "1000.00",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(profile_count(&pool).await, 0);
    assert_eq!(ledger_account_count(&pool).await, 0);

    create_profile(&pool, &owner, worker, "monthly", "1000.00").await;

    let (status, content_type, duplicate) = send(
        &pool,
        "POST",
        "/api/v1/payroll/profiles",
        Some(&owner),
        Some(json!({
            "user_id": worker,
            "pay_frequency": "monthly",
            "base_salary": "1000.00",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(
        duplicate["detail"],
        "a payroll profile already exists for this user"
    );
    assert_eq!(profile_count(&pool).await, 1);
    assert_eq!(ledger_account_count(&pool).await, 1);

    let other = seed_worker(&pool, "worker.other", "Worker Other", None, true).await;
    let before_profiles = profile_count(&pool).await;
    let before_accounts = ledger_account_count(&pool).await;

    for invalid_amount in ["-0.01", "10.001", "100000000000000.00"] {
        let (status, _, body) = send(
            &pool,
            "POST",
            "/api/v1/payroll/profiles",
            Some(&owner),
            Some(json!({
                "user_id": other,
                "pay_frequency": "monthly",
                "base_salary": invalid_amount,
            })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid amount {invalid_amount}: {body}"
        );
    }

    let (status, _, _) = send(
        &pool,
        "POST",
        "/api/v1/payroll/profiles",
        Some(&owner),
        Some(json!({
            "user_id": other,
            "pay_frequency": "yearly",
            "base_salary": "1000.00",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    for bad in [
        "Bad\u{0007}Note",
        "Zero\u{200B}Width",
        "Bom\u{FEFF}Note",
        "Override\u{202E}Note",
        "Line\u{2028}Separator",
        "Paragraph\u{2029}Separator",
        "Tag\u{E0001}Char",
    ] {
        let (status, _, _) = send(
            &pool,
            "POST",
            "/api/v1/payroll/profiles",
            Some(&owner),
            Some(json!({
                "user_id": other,
                "pay_frequency": "monthly",
                "base_salary": "1000.00",
                "note": bad,
            })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "note {bad:?} must be rejected"
        );
    }

    let long_note = "x".repeat(organox::text::MAX_NOTE_LEN + 1);
    let (status, _, _) = send(
        &pool,
        "POST",
        "/api/v1/payroll/profiles",
        Some(&owner),
        Some(json!({
            "user_id": other,
            "pay_frequency": "monthly",
            "base_salary": "1000.00",
            "note": long_note,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    assert_eq!(profile_count(&pool).await, before_profiles);
    assert_eq!(ledger_account_count(&pool).await, before_accounts);
}

#[sqlx::test]
async fn list_profiles_filters_inactive_searches_accent_insensitive_and_orders(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let jose = seed_worker(
        &pool,
        "jose.nunez",
        "José Núñez",
        Some("jose@example.com"),
        true,
    )
    .await;
    let ana = seed_worker(
        &pool,
        "ana.torres",
        "Ana Torres",
        Some("ana@example.com"),
        true,
    )
    .await;
    let zoe = seed_worker(&pool, "zoe.lee", "Zoe Lee", Some("zoe@example.com"), true).await;

    create_profile(&pool, &owner, jose, "monthly", "1000.00").await;
    let ana_profile = create_profile(&pool, &owner, ana, "monthly", "1100.00").await;
    create_profile(&pool, &owner, zoe, "monthly", "1200.00").await;

    let (status, _, _) = send(
        &pool,
        "PATCH",
        &format!("/api/v1/payroll/profiles/{}", id_of(&ana_profile, "id")),
        Some(&owner),
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, default_list) =
        send(&pool, "GET", "/api/v1/payroll/profiles", Some(&owner), None).await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = default_list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["display_name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["José Núñez", "Zoe Lee"]);

    let (status, _, all) = send(
        &pool,
        "GET",
        "/api/v1/payroll/profiles?include_inactive=true",
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["display_name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["José Núñez", "Zoe Lee", "Ana Torres"]);

    // Accent-insensitive on display_name, word-order-insensitive.
    let (status, _, found) = send(
        &pool,
        "GET",
        "/api/v1/payroll/profiles?q=nunez",
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let items = found["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["display_name"], "José Núñez");

    let (_, _, found) = send(
        &pool,
        "GET",
        "/api/v1/payroll/profiles?q=NUNEZ%20JOSE",
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(found["items"].as_array().unwrap().len(), 1);

    // Username search.
    let (_, _, found) = send(
        &pool,
        "GET",
        "/api/v1/payroll/profiles?q=zoe.lee",
        Some(&owner),
        None,
    )
    .await;
    let items = found["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["username"], "zoe.lee");

    // Email search reaches inactive profiles only when include_inactive=true.
    let (_, _, hidden) = send(
        &pool,
        "GET",
        "/api/v1/payroll/profiles?q=ana@example.com",
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(hidden["items"].as_array().unwrap().len(), 0);

    let (_, _, visible) = send(
        &pool,
        "GET",
        "/api/v1/payroll/profiles?q=ana@example.com&include_inactive=true",
        Some(&owner),
        None,
    )
    .await;
    let items = visible["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["username"], "ana.torres");
    assert_eq!(items[0]["email"], "ana@example.com");
    assert_eq!(items[0]["is_active"], false);
    assert_eq!(items[0]["user_is_active"], true);
}

#[sqlx::test]
async fn get_and_patch_profile_updates_fields_and_clears_tri_state(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let worker = seed_worker(
        &pool,
        "worker.patch",
        "Patch Worker",
        Some("patch@example.com"),
        true,
    )
    .await;

    let (status, _, created) = send(
        &pool,
        "POST",
        "/api/v1/payroll/profiles",
        Some(&owner),
        Some(json!({
            "user_id": worker,
            "pay_frequency": "monthly",
            "base_salary": "1500.00",
            "hire_date": "2026-01-10",
            "note": "Initial note",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let profile_id = id_of(&created, "id");
    let uri = format!("/api/v1/payroll/profiles/{profile_id}");

    let (status, _, fetched) = send(&pool, "GET", &uri, Some(&owner), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched, created);

    let (status, _, missing) = send(
        &pool,
        "GET",
        &format!("/api/v1/payroll/profiles/{}", Uuid::now_v7()),
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(missing["detail"].is_string());

    let (status, _, updated) = send(
        &pool,
        "PATCH",
        &uri,
        Some(&owner),
        Some(json!({
            "pay_frequency": "weekly",
            "base_salary": "2000.75",
            "hire_date": "2026-02-01",
            "is_active": false,
            "note": "  Updated note  ",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {updated}");
    assert_eq!(updated["pay_frequency"], "weekly");
    assert_eq!(updated["base_salary"], "2000.75");
    assert_eq!(updated["hire_date"], "2026-02-01");
    assert_eq!(updated["is_active"], false);
    assert_eq!(updated["note"], "Updated note");
    assert_eq!(updated["user_is_active"], true);
    assert_eq!(updated["display_name"], "Patch Worker");

    // Omitted fields keep their values.
    let (status, _, kept) = send(
        &pool,
        "PATCH",
        &uri,
        Some(&owner),
        Some(json!({ "base_salary": "2100.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(kept["base_salary"], "2100.00");
    assert_eq!(kept["pay_frequency"], "weekly");
    assert_eq!(kept["hire_date"], "2026-02-01");
    assert_eq!(kept["is_active"], false);
    assert_eq!(kept["note"], "Updated note");

    // Explicit null clears hire_date and note; other fields stay unchanged.
    let (status, _, cleared) = send(
        &pool,
        "PATCH",
        &uri,
        Some(&owner),
        Some(json!({ "hire_date": null, "note": null })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleared["hire_date"], Value::Null);
    assert_eq!(cleared["note"], Value::Null);
    assert_eq!(cleared["base_salary"], "2100.00");

    // Blank note normalizes to null as well.
    let (status, _, set_note) = send(
        &pool,
        "PATCH",
        &uri,
        Some(&owner),
        Some(json!({ "note": "Back again" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(set_note["note"], "Back again");
    let (status, _, cleared_blank) = send(
        &pool,
        "PATCH",
        &uri,
        Some(&owner),
        Some(json!({ "note": "   " })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleared_blank["note"], Value::Null);

    // Empty patch is rejected without changing the row.
    let (status, content_type, empty) =
        send(&pool, "PATCH", &uri, Some(&owner), Some(json!({}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(content_type.starts_with("application/problem+json"));
    assert!(empty["detail"].as_str().unwrap().contains("at least one"));

    for body in [
        json!({ "base_salary": "-0.01" }),
        json!({ "base_salary": "10.001" }),
        json!({ "base_salary": "100000000000000.00" }),
        json!({ "note": "Bad\u{200B}Note" }),
        json!({ "note": "Bad\u{2028}Note" }),
    ] {
        let (status, _, _) = send(&pool, "PATCH", &uri, Some(&owner), Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }

    let (status, _, unchanged) = send(&pool, "GET", &uri, Some(&owner), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unchanged["base_salary"], "2100.00");
    assert_eq!(unchanged["note"], Value::Null);

    // Profile lifecycle is independent from users.is_active in both directions.
    sqlx::query("UPDATE users SET is_active = false WHERE id = $1")
        .bind(worker)
        .execute(&pool)
        .await
        .unwrap();
    let (status, _, reactivated) = send(
        &pool,
        "PATCH",
        &uri,
        Some(&owner),
        Some(json!({ "is_active": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reactivated["is_active"], true);
    assert_eq!(reactivated["user_is_active"], false);

    let (status, _, missing_patch) = send(
        &pool,
        "PATCH",
        &format!("/api/v1/payroll/profiles/{}", Uuid::now_v7()),
        Some(&owner),
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(missing_patch["detail"].is_string());
}

#[sqlx::test]
async fn employee_ledger_empty_profile_returns_zero_balances(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let worker = seed_worker(&pool, "worker.empty", "Empty Worker", None, true).await;
    let profile = create_profile(&pool, &owner, worker, "monthly", "1000.00").await;
    let profile_id = id_of(&profile, "id");

    let (status, _, ledger) = send(
        &pool,
        "GET",
        &format!("/api/v1/payroll/profiles/{profile_id}/ledger"),
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {ledger}");
    assert_eq!(ledger["profile_id"], profile_id.to_string());
    for field in [
        "accrued_total",
        "paid_total",
        "allocated_total",
        "payable_balance",
        "advance_credit",
        "net_balance",
    ] {
        assert_eq!(ledger[field], "0.00", "{field} must start at zero");
    }
    assert_eq!(ledger["entries"].as_array().unwrap().len(), 0);
    assert_eq!(ledger["next_before_id"], Value::Null);
}

#[sqlx::test]
async fn employee_ledger_returns_balances_entries_and_keyset_pagination(pool: PgPool) {
    let (owner_id, owner) = login_as(&pool, "owner", "Store Owner", None, Role::Owner).await;
    let worker = seed_worker(&pool, "worker.ledger", "Ledger Worker", None, true).await;
    let profile = create_profile(&pool, &owner, worker, "monthly", "1000.00").await;
    let profile_id = id_of(&profile, "id");
    let profile_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM payroll_profiles WHERE id = $1")
            .bind(profile_id)
            .fetch_one(&pool)
            .await
            .unwrap();

    let (wallet_id, wallet_account_id, method_id) = seed_wallet(&pool).await;
    let (settlement_id, settlement_doc_number) =
        seed_settlement(&pool, owner_id, profile_id, dec!(100.00)).await;

    let t1 = Utc.with_ymd_and_hms(2026, 1, 31, 10, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 2, 1, 10, 0, 0).unwrap();
    let t3 = Utc.with_ymd_and_hms(2026, 2, 2, 10, 0, 0).unwrap();
    let t4 = Utc.with_ymd_and_hms(2026, 2, 3, 10, 0, 0).unwrap();

    let (_accrual_entry_id, charge_line_id) = post_accrual(
        &pool,
        owner_id,
        settlement_id,
        profile_account_id,
        dec!(100.00),
        t1,
    )
    .await;

    // Directed payment toward the settlement, partially allocated to accrual.
    let first_payment = post_employee_payment(
        &pool,
        owner_id,
        profile_id,
        profile_account_id,
        wallet_id,
        wallet_account_id,
        method_id,
        Some(settlement_id),
        dec!(60.00),
        t2,
    )
    .await;
    allocate(
        &pool,
        first_payment.payment_line_id,
        charge_line_id,
        dec!(40.00),
    )
    .await;

    // Unlinked advance, later reversed.
    let second_payment = post_employee_payment(
        &pool,
        owner_id,
        profile_id,
        profile_account_id,
        wallet_id,
        wallet_account_id,
        method_id,
        None,
        dec!(25.00),
        t3,
    )
    .await;
    let reversal_entry_id =
        reverse_payment_entry(&pool, owner_id, second_payment.entry_id, t4).await;

    let ledger_uri = format!("/api/v1/payroll/profiles/{profile_id}/ledger");
    let (status, _, ledger) = send(&pool, "GET", &ledger_uri, Some(&owner), None).await;
    assert_eq!(status, StatusCode::OK, "body: {ledger}");
    assert_eq!(ledger["profile_id"], profile_id.to_string());
    assert_eq!(ledger["accrued_total"], "100.00");
    assert_eq!(ledger["paid_total"], "60.00");
    assert_eq!(ledger["allocated_total"], "40.00");
    assert_eq!(ledger["payable_balance"], "60.00");
    assert_eq!(ledger["advance_credit"], "20.00");
    assert_eq!(ledger["net_balance"], "40.00");
    assert_eq!(ledger["next_before_id"], Value::Null);

    let entries = ledger["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 4, "entries: {entries:?}");

    // Newest first: reversal of the advance.
    assert_eq!(entries[0]["entry_type"], "reversal");
    assert_eq!(entries[0]["line_kind"], "reversal_leg");
    assert_eq!(entries[0]["debit"], "0.00");
    assert_eq!(entries[0]["credit"], "25.00");
    assert_eq!(entries[0]["note"], "Reversed by mistake");
    assert_eq!(
        entries[0]["journal_entry_id"],
        reversal_entry_id.to_string()
    );
    assert_eq!(
        entries[0]["reverses_entry_id"],
        second_payment.entry_id.to_string()
    );
    assert_eq!(entries[0]["is_reversed"], false);
    assert_eq!(
        entries[0]["payment_id"],
        second_payment.payment_id.to_string()
    );
    assert_eq!(entries[0]["payment_doc_number"], second_payment.doc_number);
    assert_eq!(entries[0]["payroll_settlement_id"], Value::Null);
    assert_eq!(entries[0]["payroll_settlement_doc_number"], Value::Null);

    // The reversed advance row.
    assert_eq!(entries[1]["entry_type"], "payment");
    assert_eq!(entries[1]["line_kind"], "payment");
    assert_eq!(entries[1]["debit"], "25.00");
    assert_eq!(entries[1]["credit"], "0.00");
    assert_eq!(
        entries[1]["journal_line_id"],
        second_payment.payment_line_id.to_string()
    );
    assert_eq!(entries[1]["is_reversed"], true);
    assert_eq!(entries[1]["reverses_entry_id"], Value::Null);
    assert_eq!(
        entries[1]["payment_id"],
        second_payment.payment_id.to_string()
    );
    assert_eq!(entries[1]["payment_doc_number"], second_payment.doc_number);

    // The active directed payment.
    assert_eq!(entries[2]["entry_type"], "payment");
    assert_eq!(entries[2]["line_kind"], "payment");
    assert_eq!(entries[2]["debit"], "60.00");
    assert_eq!(entries[2]["credit"], "0.00");
    assert_eq!(
        entries[2]["journal_line_id"],
        first_payment.payment_line_id.to_string()
    );
    assert_eq!(
        entries[2]["payment_id"],
        first_payment.payment_id.to_string()
    );
    assert_eq!(entries[2]["payment_doc_number"], first_payment.doc_number);
    assert_eq!(
        entries[2]["payroll_settlement_id"],
        settlement_id.to_string()
    );
    assert_eq!(
        entries[2]["payroll_settlement_doc_number"],
        settlement_doc_number
    );
    assert_eq!(entries[2]["is_reversed"], false);

    // Oldest: the payroll accrual charge.
    assert_eq!(entries[3]["entry_type"], "payroll");
    assert_eq!(entries[3]["line_kind"], "charge");
    assert_eq!(entries[3]["debit"], "0.00");
    assert_eq!(entries[3]["credit"], "100.00");
    assert_eq!(entries[3]["journal_line_id"], charge_line_id.to_string());
    assert_eq!(
        entries[3]["payroll_settlement_id"],
        settlement_id.to_string()
    );
    assert_eq!(
        entries[3]["payroll_settlement_doc_number"],
        settlement_doc_number
    );
    assert_eq!(entries[3]["payment_id"], Value::Null);
    assert_eq!(entries[3]["payment_doc_number"], Value::Null);
    assert_eq!(entries[3]["is_reversed"], false);

    // Keyset pagination: newest two, then the remaining two.
    let (status, _, page1) = send(
        &pool,
        "GET",
        &format!("{ledger_uri}?limit=2"),
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let page1_entries = page1["entries"].as_array().unwrap();
    assert_eq!(page1_entries.len(), 2);
    assert_eq!(
        page1_entries[0]["journal_line_id"],
        entries[0]["journal_line_id"]
    );
    assert_eq!(
        page1_entries[1]["journal_line_id"],
        entries[1]["journal_line_id"]
    );
    let cursor = page1["next_before_id"]
        .as_str()
        .expect("next cursor")
        .to_string();

    let (status, _, page2) = send(
        &pool,
        "GET",
        &format!("{ledger_uri}?limit=2&before_id={cursor}"),
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let page2_entries = page2["entries"].as_array().unwrap();
    assert_eq!(page2_entries.len(), 2);
    assert_eq!(
        page2_entries[0]["journal_line_id"],
        entries[2]["journal_line_id"]
    );
    assert_eq!(
        page2_entries[1]["journal_line_id"],
        entries[3]["journal_line_id"]
    );
    assert_eq!(page2["next_before_id"], Value::Null);

    // Unknown cursor -> 422; unknown profile -> 404.
    let (status, content_type, unknown_cursor) = send(
        &pool,
        "GET",
        &format!("{ledger_uri}?before_id={}", Uuid::now_v7()),
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(content_type.starts_with("application/problem+json"));
    assert!(unknown_cursor["detail"].is_string());

    let (status, _, _) = send(
        &pool,
        "GET",
        &format!("/api/v1/payroll/profiles/{}/ledger", Uuid::now_v7()),
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn verifier_concurrent_profile_creation_conflicts_without_orphan_account(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let worker = seed_worker(&pool, "worker.race", "Race Worker", None, true).await;
    let before_profiles = profile_count(&pool).await;
    let before_accounts = ledger_account_count(&pool).await;
    let body = json!({ "user_id": worker, "pay_frequency": "monthly", "base_salary": "1000.00" });
    let (a, b) = tokio::join!(
        send(
            &pool,
            "POST",
            "/api/v1/payroll/profiles",
            Some(&owner),
            Some(body.clone()),
        ),
        send(
            &pool,
            "POST",
            "/api/v1/payroll/profiles",
            Some(&owner),
            Some(body),
        ),
    );
    let mut statuses = vec![a.0, b.0];
    statuses.sort_by_key(|s| s.as_u16());
    assert_eq!(statuses, vec![StatusCode::CREATED, StatusCode::CONFLICT]);
    assert_eq!(profile_count(&pool).await, before_profiles + 1);
    assert_eq!(ledger_account_count(&pool).await, before_accounts + 1);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM payroll_profiles WHERE user_id = $1")
        .bind(worker)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[sqlx::test]
async fn verifier_ledger_reports_voided_accrual_and_reversed_advance(pool: PgPool) {
    let (owner_id, owner) = login_as(&pool, "owner", "Store Owner", None, Role::Owner).await;
    let worker = seed_worker(&pool, "worker.void", "Void Worker", None, true).await;
    let profile = create_profile(&pool, &owner, worker, "monthly", "1000.00").await;
    let profile_id = id_of(&profile, "id");
    let profile_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM payroll_profiles WHERE id = $1")
            .bind(profile_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let (wallet_id, wallet_account_id, method_id) = seed_wallet(&pool).await;
    let (settlement_id, settlement_doc_number) =
        seed_settlement(&pool, owner_id, profile_id, dec!(100.00)).await;
    let t1 = Utc.with_ymd_and_hms(2026, 1, 31, 10, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 2, 1, 10, 0, 0).unwrap();
    let t3 = Utc.with_ymd_and_hms(2026, 2, 2, 10, 0, 0).unwrap();
    let (accrual_entry_id, charge_line_id) = post_accrual(
        &pool,
        owner_id,
        settlement_id,
        profile_account_id,
        dec!(100.00),
        t1,
    )
    .await;
    let payment = post_employee_payment(
        &pool,
        owner_id,
        profile_id,
        profile_account_id,
        wallet_id,
        wallet_account_id,
        method_id,
        Some(settlement_id),
        dec!(60.00),
        t2,
    )
    .await;
    allocate(&pool, payment.payment_line_id, charge_line_id, dec!(40.00)).await;
    let reversal_entry_id = reverse_payment_entry(&pool, owner_id, accrual_entry_id, t3).await;

    let uri = format!("/api/v1/payroll/profiles/{profile_id}/ledger");
    let (status, _, ledger) = send(&pool, "GET", &uri, Some(&owner), None).await;
    assert_eq!(status, StatusCode::OK, "body: {ledger}");
    assert_eq!(ledger["accrued_total"], "0.00");
    assert_eq!(ledger["paid_total"], "60.00");
    assert_eq!(ledger["allocated_total"], "0.00");
    assert_eq!(ledger["payable_balance"], "0.00");
    assert_eq!(ledger["advance_credit"], "60.00");
    assert_eq!(ledger["net_balance"], "-60.00");

    let entries = ledger["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(
        entries[0]["journal_entry_id"],
        reversal_entry_id.to_string()
    );
    assert_eq!(entries[0]["entry_type"], "reversal");
    assert_eq!(entries[0]["line_kind"], "reversal_leg");
    assert_eq!(entries[0]["debit"], "100.00");
    assert_eq!(
        entries[0]["payroll_settlement_id"],
        settlement_id.to_string()
    );
    assert_eq!(
        entries[0]["payroll_settlement_doc_number"],
        settlement_doc_number
    );
    assert_eq!(
        entries[0]["reverses_entry_id"],
        accrual_entry_id.to_string()
    );
    assert_eq!(entries[1]["entry_type"], "payment");
    assert_eq!(entries[1]["debit"], "60.00");
    assert_eq!(entries[1]["payment_id"], payment.payment_id.to_string());
    assert_eq!(
        entries[1]["payroll_settlement_id"],
        settlement_id.to_string()
    );
    assert_eq!(entries[2]["entry_type"], "payroll");
    assert_eq!(entries[2]["line_kind"], "charge");
    assert_eq!(entries[2]["is_reversed"], true);
    assert_eq!(
        entries[2]["payroll_settlement_doc_number"],
        settlement_doc_number
    );

    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let page_uri = match &cursor {
            Some(id) => format!("{uri}?limit=1&before_id={id}"),
            None => format!("{uri}?limit=1"),
        };
        let (status, _, page) = send(&pool, "GET", &page_uri, Some(&owner), None).await;
        assert_eq!(status, StatusCode::OK);
        for entry in page["entries"].as_array().unwrap() {
            seen.push(entry["journal_line_id"].as_str().unwrap().to_string());
        }
        match page["next_before_id"].as_str() {
            Some(id) => cursor = Some(id.to_string()),
            None => break,
        }
    }
    let expected: Vec<String> = entries
        .iter()
        .map(|e| e["journal_line_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(seen, expected);
}
