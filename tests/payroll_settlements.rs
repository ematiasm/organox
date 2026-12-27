//! Payroll settlements API integration tests (T3a: S3, S4 subset, S6).

use crate::common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::{DateTime, Duration, Utc};
use common::app;
use organox::auth::model::Role;
use organox::auth::repository::{self, NewUser};
use organox::auth::{password, validation};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const PAYROLL_EXPENSES_ID: &str = "00000000-0000-4000-8000-000000000006";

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

async fn owner_and_manager(pool: &PgPool) -> (Uuid, String, String) {
    let (owner_id, owner) = login(pool, "owner", Role::Owner).await;
    let (_, manager) = login(pool, "manager", Role::Manager).await;
    (owner_id, owner, manager)
}

async fn seed_employee(pool: &PgPool, username: &str, display_name: &str, is_active: bool) -> Uuid {
    let parsed_username = validation::ValidatedUsername::parse(username).expect("username");
    let parsed_display =
        validation::ValidatedDisplayName::parse(display_name).expect("display name");
    let password = common::test_password();
    let hash = password::hash(&password).expect("hash");
    let id = repository::create_user(
        pool,
        NewUser {
            username: &parsed_username,
            display_name: &parsed_display,
            email: None,
            password_hash: &hash,
            role: Role::Manager,
        },
    )
    .await
    .expect("create employee");
    if !is_active {
        sqlx::query("UPDATE users SET is_active = false WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await
            .expect("deactivate employee");
    }
    id
}

async fn create_profile(pool: &PgPool, owner: &str, user_id: Uuid, base_pay: &str) -> (Uuid, Uuid) {
    let (status, _, body) = send(
        pool,
        Method::POST,
        "/api/v1/payroll/profiles",
        Some(owner),
        Some(json!({
            "user_id": user_id,
            "pay_frequency": "monthly",
            "base_salary": base_pay,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create profile: {body}");
    let profile_id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    let account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM payroll_profiles WHERE id = $1")
            .bind(profile_id)
            .fetch_one(pool)
            .await
            .unwrap();
    (profile_id, account_id)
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
    let account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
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
    (wallet_id, account_id, method_id)
}

fn base_payload(profile_id: Uuid) -> Value {
    json!({
        "payroll_profile_id": profile_id,
        "period_start": "2026-01-01",
        "period_end": "2026-01-31",
        "settlement_date": "2026-01-31",
    })
}

async fn post_settlement(pool: &PgPool, owner: &str, body: Value) -> (StatusCode, String, Value) {
    send(
        pool,
        Method::POST,
        "/api/v1/payroll/settlements",
        Some(owner),
        Some(body),
    )
    .await
}

async fn get_settlement(pool: &PgPool, cookie: &str, id: Uuid) -> (StatusCode, String, Value) {
    send(
        pool,
        Method::GET,
        &format!("/api/v1/payroll/settlements/{id}"),
        Some(cookie),
        None,
    )
    .await
}

async fn write_counts(pool: &PgPool) -> (i64, i64, i64, i64, i64, i64) {
    sqlx::query_as::<_, (i64, i64, i64, i64, i64, i64)>(
        "SELECT (SELECT count(*) FROM payroll_settlements),
                (SELECT count(*) FROM payroll_settlement_items),
                (SELECT count(*) FROM journal_entries),
                (SELECT count(*) FROM journal_lines),
                (SELECT count(*) FROM payments),
                (SELECT count(*) FROM ledger_allocations)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn wallet_balance(pool: &PgPool, owner: &str, wallet_id: Uuid) -> String {
    let (status, _, body) = send(
        pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}"),
        Some(owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "wallet: {body}");
    body["balance"].as_str().unwrap().to_string()
}

async fn profile_ledger(pool: &PgPool, owner: &str, profile_id: Uuid) -> Value {
    let (status, _, body) = send(
        pool,
        Method::GET,
        &format!("/api/v1/payroll/profiles/{profile_id}/ledger"),
        Some(owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "profile ledger: {body}");
    body
}

struct SeededAdvance {
    payment_id: Uuid,
    entry_id: Uuid,
    line_id: Uuid,
}

#[allow(clippy::too_many_arguments)]
async fn seed_advance(
    pool: &PgPool,
    actor: Uuid,
    profile_id: Uuid,
    profile_account_id: Uuid,
    wallet_id: Uuid,
    wallet_account_id: Uuid,
    method_id: Uuid,
    amount: Decimal,
    posted_at: DateTime<Utc>,
) -> SeededAdvance {
    let mut tx = pool.begin().await.expect("begin advance");
    let entry_id = Uuid::now_v7();
    let cash_line_id = Uuid::now_v7();
    let payment_line_id = Uuid::now_v7();

    sqlx::query(
        "INSERT INTO journal_entries
            (id, entry_type, created_by, note, posted_at)
         VALUES ($1, 'payment', $2, $3, $4)",
    )
    .bind(entry_id)
    .bind(actor)
    .bind("Payroll advance")
    .bind(posted_at)
    .execute(&mut *tx)
    .await
    .expect("insert advance entry");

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
    .expect("insert advance lines");

    let (payment_id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO payments
            (kind, direction, total, journal_entry_id, payroll_profile_id, created_by)
         VALUES ('employee_payment', 'outflow', $1, $2, $3, $4)
         RETURNING id",
    )
    .bind(amount)
    .bind(entry_id)
    .bind(profile_id)
    .bind(actor)
    .fetch_one(&mut *tx)
    .await
    .expect("insert advance payment");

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
    .expect("insert advance tender");

    tx.commit().await.expect("commit advance");
    SeededAdvance {
        payment_id,
        entry_id,
        line_id: payment_line_id,
    }
}

fn advisory_lock_key(account_id: Uuid) -> i64 {
    const LEDGER_LOCK_SEED: u64 = 0x4C45_4447_4552_0001;
    let bytes = account_id.as_bytes();
    let hi = u64::from_be_bytes(bytes[0..8].try_into().unwrap());
    let lo = u64::from_be_bytes(bytes[8..16].try_into().unwrap());
    (hi ^ lo.rotate_left(13) ^ LEDGER_LOCK_SEED) as i64
}

#[sqlx::test(migrations = "./migrations")]
async fn owner_creates_settlement_with_items_and_reads_detail(pool: PgPool) {
    let (owner_id, owner, _) = owner_and_manager(&pool).await;
    let worker_id = seed_employee(&pool, "ana.worker", "Ana Núñez", true).await;
    let (profile_id, profile_account_id) =
        create_profile(&pool, &owner, worker_id, "1000.00").await;

    let mut payload = base_payload(profile_id);
    payload["due_date"] = json!("2026-02-05");
    payload["note"] = json!("  January payroll  ");
    payload["items"] = json!([
        { "kind": "addition", "label": "  Overtime  ", "amount": "250.00" },
        { "kind": "deduction", "label": "Tax withholding", "amount": "150.00" },
        { "kind": "addition", "label": "Bonus", "amount": "50.00" }
    ]);

    let (status, _, body) = post_settlement(&pool, &owner, payload).await;
    assert_eq!(status, StatusCode::CREATED, "create settlement: {body}");
    assert_eq!(body["base_amount"], "1000.00");
    assert_eq!(body["additions_total"], "300.00");
    assert_eq!(body["deductions_total"], "150.00");
    assert_eq!(body["net_total"], "1150.00");
    assert_eq!(body["paid_total"], "0.00");
    assert_eq!(body["outstanding_total"], "1150.00");
    assert_eq!(body["status"], "pending");
    assert_eq!(body["is_voided"], false);
    assert_eq!(body["voided_at"], Value::Null);
    assert_eq!(body["void_reason"], Value::Null);
    assert_eq!(body["note"], "January payroll");
    assert_eq!(body["due_date"], "2026-02-05");
    assert_eq!(body["payroll_profile_id"], profile_id.to_string());
    assert_eq!(body["user_id"], worker_id.to_string());
    assert_eq!(body["username"], "ana.worker");
    assert_eq!(body["display_name"], "Ana Núñez");
    assert_eq!(body["operator"]["id"], owner_id.to_string());
    assert_eq!(body["payments"], json!([]));
    assert_eq!(body["allocations"], json!([]));

    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    let expected = [
        (1, "addition", "Overtime", "250.00"),
        (2, "deduction", "Tax withholding", "150.00"),
        (3, "addition", "Bonus", "50.00"),
    ];
    for (item, (position, kind, label, amount)) in items.iter().zip(expected) {
        assert_eq!(item["position"], position);
        assert_eq!(item["kind"], kind);
        assert_eq!(item["label"], label);
        assert_eq!(item["amount"], amount);
    }

    let settlement_id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    let doc_number = body["doc_number"].as_i64().unwrap();
    assert!(doc_number > 0);
    let formatted_doc = format!("PAY-{doc_number:06}");
    assert_eq!(formatted_doc, "PAY-000001");

    // Accrual entry: DEBIT payroll_expenses / CREDIT employee_ap.
    let accrual: (String, Option<Uuid>, Option<String>) = sqlx::query_as(
        "SELECT entry_type::text, payroll_settlement_id, note
         FROM journal_entries
         WHERE payroll_settlement_id = $1 AND entry_type = 'payroll'",
    )
    .bind(settlement_id)
    .fetch_one(&pool)
    .await
    .expect("accrual entry");
    assert_eq!(accrual.0, "payroll");
    assert_eq!(accrual.1, Some(settlement_id));
    assert!(accrual.2.unwrap().contains(&formatted_doc));

    let lines: Vec<(String, Uuid, Decimal, Decimal)> = sqlx::query_as(
        "SELECT jl.line_kind::text, jl.account_id, jl.debit, jl.credit
         FROM journal_lines jl
         JOIN journal_entries je ON je.id = jl.entry_id
         WHERE je.payroll_settlement_id = $1 AND je.entry_type = 'payroll'
         ORDER BY jl.line_no ASC",
    )
    .bind(settlement_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(lines.len(), 2);
    assert_eq!(
        lines[0],
        (
            "expense_leg".to_string(),
            Uuid::parse_str(PAYROLL_EXPENSES_ID).unwrap(),
            dec!(1150.00),
            dec!(0.00)
        )
    );
    assert_eq!(
        lines[1],
        (
            "charge".to_string(),
            profile_account_id,
            dec!(0.00),
            dec!(1150.00)
        )
    );

    // GET returns the same full detail.
    let (status, _, detail) = get_settlement(&pool, &owner, settlement_id).await;
    assert_eq!(status, StatusCode::OK, "get settlement: {detail}");
    assert_eq!(detail["id"], body["id"]);
    assert_eq!(detail["doc_number"], body["doc_number"]);
    assert_eq!(detail["items"], body["items"]);
    assert_eq!(detail["net_total"], "1150.00");
    assert_eq!(detail["status"], "pending");

    let ledger = profile_ledger(&pool, &owner, profile_id).await;
    assert_eq!(ledger["accrued_total"], "1150.00");
    assert_eq!(ledger["payable_balance"], "1150.00");
}

#[sqlx::test(migrations = "./migrations")]
async fn settlement_allows_inactive_login_user_and_rejects_inactive_profile(pool: PgPool) {
    let (_, owner, _) = owner_and_manager(&pool).await;
    let worker_id = seed_employee(&pool, "final.worker", "Final Worker", true).await;
    let (profile_id, _) = create_profile(&pool, &owner, worker_id, "600.00").await;

    sqlx::query("UPDATE users SET is_active = false WHERE id = $1")
        .bind(worker_id)
        .execute(&pool)
        .await
        .unwrap();
    let (status, _, created) = post_settlement(&pool, &owner, base_payload(profile_id)).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "inactive login user still gets final settlement: {created}"
    );
    assert_eq!(created["net_total"], "600.00");

    let (status, _, _) = send(
        &pool,
        Method::PATCH,
        &format!("/api/v1/payroll/profiles/{profile_id}"),
        Some(&owner),
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let before = write_counts(&pool).await;
    let (status, content_type, body) =
        post_settlement(&pool, &owner, base_payload(profile_id)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "inactive: {body}");
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(write_counts(&pool).await, before);
}

#[sqlx::test(migrations = "./migrations")]
async fn settlement_validation_rejects_bad_inputs_without_writes(pool: PgPool) {
    let (_, owner, _) = owner_and_manager(&pool).await;
    let worker_id = seed_employee(&pool, "bad.input", "Bad Input", true).await;
    let (profile_id, _) = create_profile(&pool, &owner, worker_id, "500.00").await;
    let (wallet_id, _, method_id) = create_wallet_and_method(&pool, &owner, "Validation").await;
    let (inactive_wallet, _, inactive_wallet_method) =
        create_wallet_and_method(&pool, &owner, "InactiveWallet").await;
    let (_, _, inactive_method) = create_wallet_and_method(&pool, &owner, "InactiveMethod").await;

    for (kind, id) in [
        ("payment-methods", inactive_method),
        ("wallets", inactive_wallet),
    ] {
        let (status, _, _) = send(
            &pool,
            Method::PATCH,
            &format!("/api/v1/{kind}/{id}"),
            Some(&owner),
            Some(json!({ "is_active": false })),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }

    let base = base_payload(profile_id);
    let tender = |method: Uuid, amount: &str| {
        json!({
            "payment_method_id": method,
            "amount": amount,
        })
    };
    let before = write_counts(&pool).await;

    async fn expect_status(
        pool: &PgPool,
        owner: &str,
        label: &str,
        expected: StatusCode,
        payload: Value,
    ) {
        let (status, content_type, body) = post_settlement(pool, owner, payload).await;
        assert_eq!(status, expected, "{label}: {body}");
        assert!(
            content_type.starts_with("application/problem+json"),
            "{label}: content type {content_type}"
        );
    }

    let mut request = base.clone();
    request["period_end"] = json!("2025-12-31");
    expect_status(
        &pool,
        &owner,
        "period order",
        StatusCode::UNPROCESSABLE_ENTITY,
        request,
    )
    .await;

    let mut request = base.clone();
    request["due_date"] = json!("2026-01-30");
    expect_status(
        &pool,
        &owner,
        "due date",
        StatusCode::UNPROCESSABLE_ENTITY,
        request,
    )
    .await;

    for bad_base in ["-1.00", "10.005", "1000000000000.00"] {
        let mut request = base.clone();
        request["base_amount"] = json!(bad_base);
        expect_status(
            &pool,
            &owner,
            "base amount",
            StatusCode::UNPROCESSABLE_ENTITY,
            request,
        )
        .await;
    }

    for deductions in ["500.00", "600.00"] {
        let mut request = base.clone();
        request["items"] = json!([
            { "kind": "deduction", "label": "Deduction", "amount": deductions }
        ]);
        expect_status(
            &pool,
            &owner,
            "net total",
            StatusCode::UNPROCESSABLE_ENTITY,
            request,
        )
        .await;
    }

    let long_label = "x".repeat(201);
    for label in ["   ", "Bad\u{200B}Label", long_label.as_str()] {
        let mut request = base.clone();
        request["items"] = json!([
            { "kind": "addition", "label": label, "amount": "10.00" }
        ]);
        expect_status(
            &pool,
            &owner,
            "item label",
            StatusCode::UNPROCESSABLE_ENTITY,
            request,
        )
        .await;
    }

    for bad_amount in ["0.00", "-1.00", "1.005"] {
        let mut request = base.clone();
        request["items"] = json!([
            { "kind": "addition", "label": "Adjustment", "amount": bad_amount }
        ]);
        expect_status(
            &pool,
            &owner,
            "item amount",
            StatusCode::UNPROCESSABLE_ENTITY,
            request,
        )
        .await;
    }

    for key in [json!("   "), json!("k".repeat(101))] {
        let mut request = base.clone();
        request["idempotency_key"] = key;
        expect_status(
            &pool,
            &owner,
            "idempotency key",
            StatusCode::UNPROCESSABLE_ENTITY,
            request,
        )
        .await;
    }

    let mut request = base.clone();
    request["tenders"] = json!([tender(method_id, "500.01")]);
    expect_status(
        &pool,
        &owner,
        "tenders exceed net",
        StatusCode::UNPROCESSABLE_ENTITY,
        request,
    )
    .await;

    let mut request = base.clone();
    request["tenders"] = json!(
        (0..21)
            .map(|_| tender(method_id, "1.00"))
            .collect::<Vec<_>>()
    );
    expect_status(
        &pool,
        &owner,
        "too many tenders",
        StatusCode::UNPROCESSABLE_ENTITY,
        request,
    )
    .await;

    for method in [inactive_method, inactive_wallet_method, Uuid::now_v7()] {
        let mut request = base.clone();
        request["tenders"] = json!([tender(method, "10.00")]);
        expect_status(
            &pool,
            &owner,
            "payment method",
            StatusCode::UNPROCESSABLE_ENTITY,
            request,
        )
        .await;
    }

    for field in ["reference_number", "note"] {
        let mut request = base.clone();
        let mut t = tender(method_id, "10.00");
        t[field] = json!("B\u{200B}d");
        request["tenders"] = json!([t]);
        expect_status(
            &pool,
            &owner,
            "disallowed tender text",
            StatusCode::UNPROCESSABLE_ENTITY,
            request,
        )
        .await;
    }
    for (field, max) in [("reference_number", 120), ("note", 500)] {
        let mut request = base.clone();
        let mut t = tender(method_id, "10.00");
        t[field] = json!("x".repeat(max + 1));
        request["tenders"] = json!([t]);
        expect_status(
            &pool,
            &owner,
            "tender text too long",
            StatusCode::BAD_REQUEST,
            request,
        )
        .await;
    }

    let mut request = base.clone();
    request["payroll_profile_id"] = json!(Uuid::now_v7());
    expect_status(
        &pool,
        &owner,
        "unknown profile",
        StatusCode::NOT_FOUND,
        request,
    )
    .await;

    assert_eq!(write_counts(&pool).await, before);
    assert_eq!(wallet_balance(&pool, &owner, wallet_id).await, "0.00");

    let (status, content_type, _) = get_settlement(&pool, &owner, Uuid::now_v7()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(content_type.starts_with("application/problem+json"));
}

#[sqlx::test(migrations = "./migrations")]
async fn fifo_advances_auto_apply_in_order_and_can_be_disabled(pool: PgPool) {
    let (owner_id, owner, _) = owner_and_manager(&pool).await;
    let worker_id = seed_employee(&pool, "fifo.worker", "FIFO Worker", true).await;
    let (profile_id, profile_account_id) = create_profile(&pool, &owner, worker_id, "300.00").await;
    let (wallet_id, wallet_account_id, method_id) =
        create_wallet_and_method(&pool, &owner, "FIFO").await;

    let now = Utc::now();
    let oldest = seed_advance(
        &pool,
        owner_id,
        profile_id,
        profile_account_id,
        wallet_id,
        wallet_account_id,
        method_id,
        dec!(200.00),
        now - Duration::days(2),
    )
    .await;
    let newer = seed_advance(
        &pool,
        owner_id,
        profile_id,
        profile_account_id,
        wallet_id,
        wallet_account_id,
        method_id,
        dec!(150.00),
        now - Duration::days(1),
    )
    .await;
    let ledger = profile_ledger(&pool, &owner, profile_id).await;
    assert_eq!(ledger["advance_credit"], "350.00");

    // First settlement consumes 200 from the oldest advance and 100 from the newer.
    let (status, _, first) = post_settlement(&pool, &owner, base_payload(profile_id)).await;
    assert_eq!(status, StatusCode::CREATED, "first settlement: {first}");
    assert_eq!(first["net_total"], "300.00");
    assert_eq!(first["paid_total"], "300.00");
    assert_eq!(first["outstanding_total"], "0.00");
    assert_eq!(first["status"], "paid");
    let allocations = first["allocations"].as_array().unwrap();
    assert_eq!(allocations.len(), 2);
    assert_eq!(allocations[0]["amount"], "200.00");
    assert_eq!(
        allocations[0]["source_journal_entry_id"],
        oldest.entry_id.to_string()
    );
    assert_eq!(allocations[0]["payment_id"], oldest.payment_id.to_string());
    assert_eq!(allocations[1]["amount"], "100.00");
    assert_eq!(
        allocations[1]["source_journal_entry_id"],
        newer.entry_id.to_string()
    );
    assert_eq!(allocations[1]["payment_id"], newer.payment_id.to_string());
    assert_eq!(first["payments"].as_array().unwrap().len(), 2);

    let ledger = profile_ledger(&pool, &owner, profile_id).await;
    assert_eq!(ledger["paid_total"], "350.00");
    assert_eq!(ledger["allocated_total"], "300.00");
    assert_eq!(ledger["advance_credit"], "50.00");
    assert_eq!(ledger["payable_balance"], "0.00");

    // A tender is rejected when the remaining advance already covers 100%.
    let before = write_counts(&pool).await;
    let mut covered = base_payload(profile_id);
    covered["period_start"] = json!("2026-02-01");
    covered["period_end"] = json!("2026-02-28");
    covered["settlement_date"] = json!("2026-02-28");
    covered["base_amount"] = json!("50.00");
    covered["tenders"] = json!([{
        "payment_method_id": method_id,
        "amount": "1.00",
    }]);
    let (status, _, body) = post_settlement(&pool, &owner, covered).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "covered by advance: {body}"
    );
    assert_eq!(write_counts(&pool).await, before);

    // apply_advances=false leaves the advance untouched.
    let mut disabled = base_payload(profile_id);
    disabled["period_start"] = json!("2026-03-01");
    disabled["period_end"] = json!("2026-03-31");
    disabled["settlement_date"] = json!("2026-03-31");
    disabled["base_amount"] = json!("100.00");
    disabled["apply_advances"] = json!(false);
    let (status, _, second) = post_settlement(&pool, &owner, disabled).await;
    assert_eq!(status, StatusCode::CREATED, "disabled: {second}");
    assert_eq!(second["paid_total"], "0.00");
    assert_eq!(second["outstanding_total"], "100.00");
    assert_eq!(second["status"], "pending");
    assert_eq!(second["allocations"], json!([]));

    // The next default settlement applies the leftover 50 and stays partial.
    let mut partial = base_payload(profile_id);
    partial["period_start"] = json!("2026-04-01");
    partial["period_end"] = json!("2026-04-30");
    partial["settlement_date"] = json!("2026-04-30");
    partial["base_amount"] = json!("100.00");
    let (status, _, third) = post_settlement(&pool, &owner, partial).await;
    assert_eq!(status, StatusCode::CREATED, "partial: {third}");
    assert_eq!(third["paid_total"], "50.00");
    assert_eq!(third["outstanding_total"], "50.00");
    assert_eq!(third["status"], "partial");
    let partial_allocations = third["allocations"].as_array().unwrap();
    assert_eq!(partial_allocations.len(), 1);
    assert_eq!(partial_allocations[0]["amount"], "50.00");
    assert_eq!(
        partial_allocations[0]["source_journal_entry_id"],
        newer.entry_id.to_string()
    );

    let ledger = profile_ledger(&pool, &owner, profile_id).await;
    assert_eq!(ledger["advance_credit"], "0.00");
    assert_eq!(ledger["allocated_total"], "350.00");
}

#[sqlx::test(migrations = "./migrations")]
async fn combined_fifo_advance_and_split_tenders_creates_employee_payment(pool: PgPool) {
    let (owner_id, owner, _) = owner_and_manager(&pool).await;
    let worker_id = seed_employee(&pool, "split.worker", "Split Worker", true).await;
    let (profile_id, profile_account_id) = create_profile(&pool, &owner, worker_id, "500.00").await;
    let (wallet1, wallet1_account, method1) = create_wallet_and_method(&pool, &owner, "Cash").await;
    let (wallet2, _wallet2_account, method2) =
        create_wallet_and_method(&pool, &owner, "Bank").await;

    let advance = seed_advance(
        &pool,
        owner_id,
        profile_id,
        profile_account_id,
        wallet1,
        wallet1_account,
        method1,
        dec!(200.00),
        Utc::now() - Duration::days(1),
    )
    .await;

    let mut payload = base_payload(profile_id);
    payload["base_amount"] = json!("500.00");
    payload["items"] = json!([
        { "kind": "addition", "label": "Overtime", "amount": "100.00" }
    ]);
    payload["tenders"] = json!([
        {
            "payment_method_id": method1,
            "amount": "150.00",
            "reference_number": "  TRF-1  ",
            "note": "  First leg  "
        },
        {
            "payment_method_id": method2,
            "amount": "200.00",
            "note": "Second leg"
        }
    ]);

    // Tenders exceeding the balance left AFTER advances must be rejected atomically.
    let before = write_counts(&pool).await;
    let mut too_much = payload.clone();
    too_much["tenders"] = json!([
        { "payment_method_id": method1, "amount": "400.01" }
    ]);
    let (status, _, body) = post_settlement(&pool, &owner, too_much).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "after advances: {body}"
    );
    assert_eq!(write_counts(&pool).await, before);
    assert_eq!(wallet_balance(&pool, &owner, wallet1).await, "-200.00");

    let (status, _, created) = post_settlement(&pool, &owner, payload).await;
    assert_eq!(status, StatusCode::CREATED, "combined: {created}");
    assert_eq!(created["net_total"], "600.00");
    assert_eq!(created["paid_total"], "550.00");
    assert_eq!(created["outstanding_total"], "50.00");
    assert_eq!(created["status"], "partial");
    let settlement_id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();

    let payments = created["payments"].as_array().unwrap();
    assert_eq!(payments.len(), 2, "advance + tender payment: {payments:?}");
    let tender_payment = payments
        .iter()
        .find(|payment| payment["tenders"].as_array().is_some_and(|t| t.len() == 2))
        .expect("split tender payment");
    assert_eq!(tender_payment["kind"], "employee_payment");
    assert_eq!(tender_payment["direction"], "outflow");
    assert_eq!(tender_payment["total"], "350.00");
    assert_eq!(tender_payment["is_reversed"], false);
    let tenders = tender_payment["tenders"].as_array().unwrap();
    assert_eq!(tenders.len(), 2);
    assert_eq!(tenders[0]["amount"], "150.00");
    assert_eq!(tenders[0]["reference_number"], "TRF-1");
    assert_eq!(tenders[0]["note"], "First leg");
    assert_eq!(tenders[1]["amount"], "200.00");
    assert_eq!(tenders[1]["note"], "Second leg");
    assert_eq!(tenders[1]["payment_method_name"], "Bank Method");
    assert_eq!(tenders[1]["wallet_name"], "Bank Wallet");

    let allocations = created["allocations"].as_array().unwrap();
    assert_eq!(allocations.len(), 3);
    assert!(
        allocations
            .iter()
            .any(|a| a["payment_id"] == advance.payment_id.to_string() && a["amount"] == "200.00")
    );
    assert!(
        allocations
            .iter()
            .any(|a| a["payment_id"] == tender_payment["id"] && a["amount"] == "150.00")
    );
    assert!(
        allocations
            .iter()
            .any(|a| a["payment_id"] == tender_payment["id"] && a["amount"] == "200.00")
    );

    // Operational payment linkage row and wallet balances.
    let tender_payment_id = Uuid::parse_str(tender_payment["id"].as_str().unwrap()).unwrap();
    let linkage: (String, Option<Uuid>, Option<Uuid>, Decimal) = sqlx::query_as(
        "SELECT kind, payroll_profile_id, payroll_settlement_id, total
         FROM payments WHERE id = $1",
    )
    .bind(tender_payment_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(linkage.0, "employee_payment");
    assert_eq!(linkage.1, Some(profile_id));
    assert_eq!(linkage.2, Some(settlement_id));
    assert_eq!(linkage.3, dec!(350.00));

    let (status, _, payment_detail) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/payments/{tender_payment_id}"),
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "payment detail: {payment_detail}");
    assert_eq!(payment_detail["kind"], "employee_payment");
    assert_eq!(payment_detail["employee_name"], "Split Worker");
    assert_eq!(payment_detail["payroll_profile_id"], profile_id.to_string());
    assert_eq!(
        payment_detail["payroll_settlement_id"],
        settlement_id.to_string()
    );

    assert_eq!(wallet_balance(&pool, &owner, wallet1).await, "-350.00");
    assert_eq!(wallet_balance(&pool, &owner, wallet2).await, "-200.00");
    let ledger = profile_ledger(&pool, &owner, profile_id).await;
    assert_eq!(ledger["accrued_total"], "600.00");
    assert_eq!(ledger["paid_total"], "550.00");
    assert_eq!(ledger["allocated_total"], "550.00");
    assert_eq!(ledger["advance_credit"], "0.00");
    assert_eq!(ledger["payable_balance"], "50.00");
    assert_eq!(ledger["net_balance"], "50.00");
}

#[sqlx::test(migrations = "./migrations")]
async fn idempotent_create_replays_and_conflicts(pool: PgPool) {
    let (_, owner, _) = owner_and_manager(&pool).await;
    let worker_id = seed_employee(&pool, "idem.worker", "Idem Worker", true).await;
    let (profile_id, _) = create_profile(&pool, &owner, worker_id, "800.00").await;
    let (wallet_id, _, method_id) = create_wallet_and_method(&pool, &owner, "Idem").await;

    let mut payload = base_payload(profile_id);
    payload["idempotency_key"] = json!("  settle-key-1  ");
    payload["note"] = json!("Idempotent settlement");
    payload["items"] = json!([
        { "kind": "addition", "label": "Bonus", "amount": "100.00" }
    ]);
    payload["tenders"] = json!([{
        "payment_method_id": method_id,
        "amount": "150.00",
        "reference_number": "REF-IDEM-1"
    }]);

    let (status, _, first) = post_settlement(&pool, &owner, payload.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "first: {first}");
    let settlement_id = Uuid::parse_str(first["id"].as_str().unwrap()).unwrap();
    let after_first = write_counts(&pool).await;
    assert_eq!(after_first.0, 1);
    assert_eq!(after_first.4, 1);
    assert_eq!(wallet_balance(&pool, &owner, wallet_id).await, "-150.00");

    let (status, _, replay) = post_settlement(&pool, &owner, payload.clone()).await;
    assert_eq!(status, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["id"], first["id"]);
    assert_eq!(replay["doc_number"], first["doc_number"]);
    assert_eq!(write_counts(&pool).await, after_first);
    assert_eq!(wallet_balance(&pool, &owner, wallet_id).await, "-150.00");
    let (status, _, detail) = get_settlement(&pool, &owner, settlement_id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["items"].as_array().unwrap().len(), 1);

    let mut changed_note = payload.clone();
    changed_note["note"] = json!("Different note");
    let (status, content_type, _) = post_settlement(&pool, &owner, changed_note).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(content_type.starts_with("application/problem+json"));

    let mut changed_tender = payload;
    changed_tender["tenders"][0]["amount"] = json!("151.00");
    let (status, content_type, _) = post_settlement(&pool, &owner, changed_tender).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(write_counts(&pool).await, after_first);
}

#[sqlx::test(migrations = "./migrations")]
async fn advisory_lock_contention_returns_409_without_partial_writes(pool: PgPool) {
    let (_, owner, _) = owner_and_manager(&pool).await;
    let worker_id = seed_employee(&pool, "lock.worker", "Lock Worker", true).await;
    let (profile_id, profile_account_id) = create_profile(&pool, &owner, worker_id, "500.00").await;
    let (wallet_id, wallet_account_id, method_id) =
        create_wallet_and_method(&pool, &owner, "Lock").await;

    let mut payload = base_payload(profile_id);
    payload["tenders"] = json!([{
        "payment_method_id": method_id,
        "amount": "100.00"
    }]);
    let before = write_counts(&pool).await;

    for account_id in [profile_account_id, wallet_account_id] {
        let mut holder = pool.acquire().await.unwrap();
        let key = advisory_lock_key(account_id);
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(key)
            .execute(&mut *holder)
            .await
            .unwrap();

        let (status, content_type, body) = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            post_settlement(&pool, &owner, payload.clone()),
        )
        .await
        .expect("settlement lock wait must be bounded by lock_timeout");
        assert_eq!(
            status,
            StatusCode::CONFLICT,
            "locked account should conflict: {body}"
        );
        assert!(content_type.starts_with("application/problem+json"));
        assert_eq!(write_counts(&pool).await, before);
        assert_eq!(wallet_balance(&pool, &owner, wallet_id).await, "0.00");

        let _: bool = sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
            .bind(key)
            .fetch_one(&mut *holder)
            .await
            .unwrap();
    }

    // Once unlocked, the same request succeeds.
    let (status, _, created) = post_settlement(&pool, &owner, payload).await;
    assert_eq!(status, StatusCode::CREATED, "unlocked: {created}");
    assert_eq!(write_counts(&pool).await.0, before.0 + 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn manager_gets_403_on_settlement_endpoints(pool: PgPool) {
    let (_, owner, manager) = owner_and_manager(&pool).await;
    let worker_id = seed_employee(&pool, "rbac.worker", "RBAC Worker", true).await;
    let (profile_id, _) = create_profile(&pool, &owner, worker_id, "400.00").await;
    let (status, _, created) = post_settlement(&pool, &owner, base_payload(profile_id)).await;
    assert_eq!(status, StatusCode::CREATED, "owner create: {created}");
    let settlement_id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();

    let before = write_counts(&pool).await;
    let mut request = base_payload(profile_id);
    request["period_start"] = json!("2026-02-01");
    request["period_end"] = json!("2026-02-28");
    request["settlement_date"] = json!("2026-02-28");
    let (status, content_type, body) = post_settlement(&pool, &manager, request).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "manager POST: {body}");
    assert!(content_type.starts_with("application/problem+json"));

    let (status, content_type, body) = get_settlement(&pool, &manager, settlement_id).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "manager GET: {body}");
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(write_counts(&pool).await, before);

    let (status, _, detail) = get_settlement(&pool, &owner, settlement_id).await;
    assert_eq!(status, StatusCode::OK, "owner GET: {detail}");
}

#[sqlx::test(migrations = "./migrations")]
async fn settlement_detail_reports_reversed_advance_and_reopened_balance(pool: PgPool) {
    let (owner_id, owner, _) = owner_and_manager(&pool).await;
    let worker_id = seed_employee(&pool, "rev.worker", "Rev Worker", true).await;
    let (profile_id, profile_account_id) = create_profile(&pool, &owner, worker_id, "300.00").await;
    let (wallet_id, wallet_account_id, method_id) =
        create_wallet_and_method(&pool, &owner, "Reversal").await;

    let advance = seed_advance(
        &pool,
        owner_id,
        profile_id,
        profile_account_id,
        wallet_id,
        wallet_account_id,
        method_id,
        dec!(300.00),
        Utc::now() - Duration::days(1),
    )
    .await;

    let (status, _, created) = post_settlement(&pool, &owner, base_payload(profile_id)).await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    assert_eq!(created["status"], "paid");
    let settlement_id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();

    let (status, _, reversed) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{}/reverse", advance.payment_id),
        Some(&owner),
        Some(json!({ "reason": "  Wrong advance  ", "idempotency_key": "rev-adv" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse advance: {reversed}");

    let (status, _, detail) = get_settlement(&pool, &owner, settlement_id).await;
    assert_eq!(status, StatusCode::OK, "reopened detail: {detail}");
    assert_eq!(detail["paid_total"], "0.00");
    assert_eq!(detail["outstanding_total"], "300.00");
    assert_eq!(detail["status"], "pending");
    let allocations = detail["allocations"].as_array().unwrap();
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0]["is_reversed"], true);
    assert_eq!(allocations[0]["is_active"], false);
    assert!(allocations[0]["reversed_at"].is_string());
    let payments = detail["payments"].as_array().unwrap();
    assert_eq!(payments.len(), 1);
    assert_eq!(payments[0]["is_reversed"], true);
    assert_eq!(payments[0]["reversal_reason"], "Wrong advance");

    let _ = advance.entry_id;
    let _ = advance.line_id;
}

mod verifier_t3a_probes {
    use super::*;
    async fn reverse_entry(pool: &PgPool, actor: Uuid, entry_id: Uuid, note: &str) {
        let mut tx = pool.begin().await.expect("begin reversal");
        organox::ledger::post_reversal(
            &mut tx,
            organox::ledger::NewReversal {
                reverses_entry_id: entry_id,
                idempotency_scope: None,
                idempotency_key: None,
                idempotency_hash: None,
                note: Some(note),
                created_by: actor,
            },
        )
        .await
        .expect("post reversal");
        tx.commit().await.expect("commit reversal");
    }
    #[rustfmt::skip]
    macro_rules! seed_fixture {
        ($pool:expr, $ctx:expr, $amount:expr, $posted_at:expr) => {{
            let (actor, profile, account, wallet, wallet_account, method) = $ctx; seed_advance($pool, actor, profile, account, wallet, wallet_account, method, $amount, $posted_at).await
        }};
    }
    type Resp = (StatusCode, String, Value);
    async fn pair_with_timeout(pool: &PgPool, owner: &str, a: Value, b: Value) -> (Resp, Resp) {
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            tokio::join!(
                post_settlement(pool, owner, a),
                post_settlement(pool, owner, b)
            )
        })
        .await
        .expect("concurrent settlements must not deadlock")
    }
    #[sqlx::test(migrations = "./migrations")]
    async fn verifier_fifo_ties_reversed_entry_and_reversed_target_ignored(pool: PgPool) {
        let (owner_id, owner, _) = owner_and_manager(&pool).await;
        let worker = seed_employee(&pool, "tie.worker", "Tie Worker", true).await;
        let (profile_id, profile_account) = create_profile(&pool, &owner, worker, "100.00").await;
        let (wallet_id, wallet_account, method_id) =
            create_wallet_and_method(&pool, &owner, "Tie").await;
        let ctx = (
            owner_id,
            profile_id,
            profile_account,
            wallet_id,
            wallet_account,
            method_id,
        );
        let tied_at = Utc::now() - Duration::days(3);
        let first = seed_fixture!(&pool, ctx, dec!(120.00), tied_at);
        let second = seed_fixture!(&pool, ctx, dec!(100.00), tied_at);
        let reversed = seed_fixture!(&pool, ctx, dec!(90.00), Utc::now() - Duration::days(4));
        reverse_entry(&pool, owner_id, reversed.entry_id, "Reversed advance").await;
        let expected = if first.entry_id < second.entry_id {
            (first.entry_id, dec!(120.00))
        } else {
            (second.entry_id, dec!(100.00))
        };
        let mut payload = base_payload(profile_id);
        payload["base_amount"] = json!("150.00");
        let (status, _, tied) = post_settlement(&pool, &owner, payload).await;
        assert_eq!(status, StatusCode::CREATED, "tie settlement: {tied}");
        let allocations = tied["allocations"].as_array().unwrap();
        assert_eq!(allocations.len(), 2);
        assert!(
            allocations
                .iter()
                .all(|alloc| alloc["source_journal_entry_id"] != reversed.entry_id.to_string())
        );
        let first_alloc = allocations
            .iter()
            .find(|alloc| alloc["source_journal_entry_id"] == expected.0.to_string())
            .expect("oldest entry_id wins a posted_at tie");
        assert_eq!(first_alloc["amount"], format!("{:.2}", expected.1));
        let tied_id = Uuid::parse_str(tied["id"].as_str().unwrap()).unwrap();
        let tied_entry: Uuid = sqlx::query_scalar(
            "SELECT id FROM journal_entries WHERE payroll_settlement_id = $1 AND entry_type = 'payroll'",
        )
        .bind(tied_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        reverse_entry(&pool, owner_id, tied_entry, "Void reversal").await;
        let mut next = base_payload(profile_id);
        next["period_start"] = json!("2026-02-01");
        next["period_end"] = json!("2026-02-28");
        next["settlement_date"] = json!("2026-02-28");
        next["base_amount"] = json!("150.00");
        let (status, _, reused) = post_settlement(&pool, &owner, next).await;
        assert_eq!(status, StatusCode::CREATED, "reused advance: {reused}");
        let ledger = profile_ledger(&pool, &owner, profile_id).await;
        assert_eq!(ledger["advance_credit"], "70.00");
    }
    #[sqlx::test(migrations = "./migrations")]
    async fn verifier_idempotency_concurrent_same_and_cross_profile_races(pool: PgPool) {
        let (_, owner, _) = owner_and_manager(&pool).await;
        let worker = seed_employee(&pool, "race.worker", "Race Worker", true).await;
        let (profile_id, _) = create_profile(&pool, &owner, worker, "500.00").await;
        let (_, _, method_id) = create_wallet_and_method(&pool, &owner, "Race").await;
        let mut payload = base_payload(profile_id);
        payload["idempotency_key"] = json!("race-same-key");
        payload["tenders"] = json!([{ "payment_method_id": method_id, "amount": "100.00" }]);
        let (a, b, c, d) = tokio::join!(
            post_settlement(&pool, &owner, payload.clone()),
            post_settlement(&pool, &owner, payload.clone()),
            post_settlement(&pool, &owner, payload.clone()),
            post_settlement(&pool, &owner, payload.clone()),
        );
        let responses = [a, b, c, d];
        let statuses: Vec<_> = responses.iter().map(|(status, _, _)| *status).collect();
        assert_eq!(
            statuses
                .iter()
                .filter(|s| **s == StatusCode::CREATED)
                .count(),
            1
        );
        assert_eq!(statuses.iter().filter(|s| **s == StatusCode::OK).count(), 3);
        let id = responses[0].2["id"].clone();
        assert!(responses.iter().all(|(_, _, body)| body["id"] == id));
        assert_eq!(write_counts(&pool).await, (1, 0, 2, 4, 1, 1));
        let mut same_a = base_payload(profile_id);
        same_a["idempotency_key"] = json!("race-same-profile");
        same_a["base_amount"] = json!("500.00");
        let mut same_b = same_a.clone();
        same_b["base_amount"] = json!("510.00");
        let (r1, r2) = tokio::join!(
            post_settlement(&pool, &owner, same_a),
            post_settlement(&pool, &owner, same_b),
        );
        let mut statuses = [r1.0.as_u16(), r2.0.as_u16()];
        statuses.sort();
        assert_eq!(statuses, [201, 409]);
        let worker2 = seed_employee(&pool, "race.worker2", "Race Worker Two", true).await;
        let (profile2, _) = create_profile(&pool, &owner, worker2, "300.00").await;
        let mut cross_a = base_payload(profile_id);
        cross_a["idempotency_key"] = json!("race-cross-profile");
        let mut cross_b = base_payload(profile2);
        cross_b["idempotency_key"] = json!("race-cross-profile");
        let (r1, r2) = tokio::join!(
            post_settlement(&pool, &owner, cross_a),
            post_settlement(&pool, &owner, cross_b),
        );
        let mut statuses = [r1.0.as_u16(), r2.0.as_u16()];
        statuses.sort();
        assert_eq!(statuses, [201, 409]);
        let mut invalid = base_payload(profile_id);
        invalid["idempotency_key"] = json!("reuse-after-validation");
        invalid["base_amount"] = json!("100.00");
        invalid["items"] = json!([
            { "kind": "deduction", "label": "Zero net", "amount": "100.00" }
        ]);
        let (status, _, _) = post_settlement(&pool, &owner, invalid).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let mut valid = base_payload(profile_id);
        valid["idempotency_key"] = json!("reuse-after-validation");
        valid["base_amount"] = json!("250.00");
        let (status, _, body) = post_settlement(&pool, &owner, valid).await;
        assert_eq!(status, StatusCode::CREATED, "retry after invalid: {body}");
    }
    #[sqlx::test(migrations = "./migrations")]
    async fn verifier_concurrent_settlements_serialize_advance_and_sorted_wallet_locks(
        pool: PgPool,
    ) {
        let (owner_id, owner, _) = owner_and_manager(&pool).await;
        let worker = seed_employee(&pool, "serial.worker", "Serial Worker", true).await;
        let (profile_id, profile_account) = create_profile(&pool, &owner, worker, "100.00").await;
        let (wallet_id, wallet_account, method_id) =
            create_wallet_and_method(&pool, &owner, "First").await;
        let (wallet2, _wallet2_account, method2) =
            create_wallet_and_method(&pool, &owner, "Second").await;
        let ctx = (
            owner_id,
            profile_id,
            profile_account,
            wallet_id,
            wallet_account,
            method_id,
        );
        seed_fixture!(&pool, ctx, dec!(150.00), Utc::now() - Duration::days(1));
        let mut first = base_payload(profile_id);
        first["base_amount"] = json!("100.00");
        let mut second = base_payload(profile_id);
        second["period_start"] = json!("2026-02-01");
        second["period_end"] = json!("2026-02-28");
        second["settlement_date"] = json!("2026-02-28");
        second["base_amount"] = json!("100.00");
        let (r1, r2) = pair_with_timeout(&pool, &owner, first.clone(), second.clone()).await;
        assert_eq!(r1.0, StatusCode::CREATED);
        assert_eq!(r2.0, StatusCode::CREATED);
        let (paid, partial) = if r1.2["status"] == "paid" {
            (&r1.2, &r2.2)
        } else {
            (&r2.2, &r1.2)
        };
        assert_eq!(paid["status"], "paid");
        assert_eq!(paid["paid_total"], "100.00");
        assert_eq!(partial["status"], "partial");
        assert_eq!(partial["paid_total"], "50.00");
        let ledger = profile_ledger(&pool, &owner, profile_id).await;
        assert_eq!(ledger["allocated_total"], "150.00");
        let worker2 = seed_employee(&pool, "serial.worker2", "Serial Worker Two", true).await;
        let (profile2, _) = create_profile(&pool, &owner, worker2, "100.00").await;
        let mut forward = base_payload(profile_id);
        forward["tenders"] = json!([
            { "payment_method_id": method_id, "amount": "50.00" },
            { "payment_method_id": method2, "amount": "50.00" }
        ]);
        let mut reverse = base_payload(profile2);
        reverse["tenders"] = json!([
            { "payment_method_id": method2, "amount": "50.00" },
            { "payment_method_id": method_id, "amount": "50.00" }
        ]);
        let (left, right) = pair_with_timeout(&pool, &owner, forward, reverse).await;
        assert_eq!(left.0, StatusCode::CREATED, "forward: {}", left.2);
        assert_eq!(right.0, StatusCode::CREATED, "reversed: {}", right.2);
        assert_eq!(wallet_balance(&pool, &owner, wallet_id).await, "-250.00");
        assert_eq!(wallet_balance(&pool, &owner, wallet2).await, "-100.00");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn omitted_settlement_defaults_replay_after_profile_and_business_day_changes(pool: PgPool) {
    let (_, owner, _) = owner_and_manager(&pool).await;
    let worker = seed_employee(&pool, "replay.defaults", "Replay Defaults", true).await;
    let (profile_id, _) = create_profile(&pool, &owner, worker, "800.00").await;
    let (status, _, _) = send(
        &pool,
        Method::PATCH,
        "/api/v1/settings",
        Some(&owner),
        Some(json!({ "timezone": "Pacific/Niue" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let payload = json!({
        "payroll_profile_id": profile_id,
        "period_start": "2026-01-01",
        "period_end": "2026-01-31",
        "idempotency_key": "omitted-defaults-replay",
    });
    let (status, _, created) = post_settlement(&pool, &owner, payload.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    assert_eq!(created["base_amount"], "800.00");
    let id = created["id"].clone();
    let original_date = created["settlement_date"].as_str().unwrap().to_string();
    let counts = write_counts(&pool).await;

    let (status, _, _) = send(
        &pool,
        Method::PATCH,
        "/api/v1/settings",
        Some(&owner),
        Some(json!({ "timezone": "Pacific/Kiritimati" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(
        &pool,
        Method::PATCH,
        &format!("/api/v1/payroll/profiles/{profile_id}"),
        Some(&owner),
        Some(json!({ "base_salary": "999.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let today = organox::settings::repository::business_today(&pool)
        .await
        .unwrap()
        .to_string();
    assert_ne!(original_date, today);

    let (status, _, replay) = post_settlement(&pool, &owner, payload.clone()).await;
    assert_eq!(status, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["id"], id);
    assert_eq!(write_counts(&pool).await, counts);

    let mut explicit_base = payload.clone();
    explicit_base["base_amount"] = json!("800.00");
    let (status, _, _) = post_settlement(&pool, &owner, explicit_base).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let mut explicit_date = payload;
    explicit_date["settlement_date"] = json!(original_date);
    let (status, _, _) = post_settlement(&pool, &owner, explicit_date).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(write_counts(&pool).await, counts);
}

async fn void_settlement_accrual(pool: &PgPool, actor: Uuid, settlement_id: Uuid, reason: &str) {
    let entry_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM journal_entries
         WHERE payroll_settlement_id = $1 AND entry_type = 'payroll'",
    )
    .bind(settlement_id)
    .fetch_one(pool)
    .await
    .expect("settlement accrual entry");
    let mut tx = pool.begin().await.expect("begin reversal");
    organox::ledger::post_reversal(
        &mut tx,
        organox::ledger::NewReversal {
            reverses_entry_id: entry_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some(reason),
            created_by: actor,
        },
    )
    .await
    .expect("post reversal");
    tx.commit().await.expect("commit reversal");
}

fn dated_payload(
    profile_id: Uuid,
    settlement_date: &str,
    due_date: Option<&str>,
    base_amount: &str,
    note: Option<&str>,
) -> Value {
    json!({
        "payroll_profile_id": profile_id,
        "period_start": settlement_date,
        "period_end": settlement_date,
        "settlement_date": settlement_date,
        "due_date": due_date,
        "base_amount": base_amount,
        "note": note,
    })
}

async fn list_settlements(pool: &PgPool, cookie: &str, query: &str) -> (StatusCode, String, Value) {
    send(
        pool,
        Method::GET,
        &format!("/api/v1/payroll/settlements{query}"),
        Some(cookie),
        None,
    )
    .await
}

async fn patch_settlement(
    pool: &PgPool,
    cookie: &str,
    id: Uuid,
    body: Value,
) -> (StatusCode, String, Value) {
    send(
        pool,
        Method::PATCH,
        &format!("/api/v1/payroll/settlements/{id}"),
        Some(cookie),
        Some(body),
    )
    .await
}

#[sqlx::test(migrations = "./migrations")]
async fn list_settlements_orders_paginates_and_filters(pool: PgPool) {
    let (owner_id, owner, _) = owner_and_manager(&pool).await;
    let ana_id = seed_employee(&pool, "ana.worker", "Ana Núñez", true).await;
    let bob_id = seed_employee(&pool, "bob.worker", "Bob Smith", true).await;
    let (ana_profile, _) = create_profile(&pool, &owner, ana_id, "1000.00").await;
    let (bob_profile, _) = create_profile(&pool, &owner, bob_id, "500.00").await;
    let (_, _, method_id) = create_wallet_and_method(&pool, &owner, "List").await;

    let mut jan_ana = base_payload(ana_profile);
    jan_ana["due_date"] = json!("2099-01-01");
    jan_ana["note"] = json!("  January payroll  ");
    jan_ana["items"] = json!([
        { "kind": "addition", "label": "Overtime", "amount": "250.00" }
    ]);
    let (status, _, jan_ana) = post_settlement(&pool, &owner, jan_ana).await;
    assert_eq!(status, StatusCode::CREATED, "jan ana: {jan_ana}");

    let mut feb_a_payload = base_payload(ana_profile);
    feb_a_payload["period_start"] = json!("2026-02-01");
    feb_a_payload["period_end"] = json!("2026-02-28");
    feb_a_payload["settlement_date"] = json!("2026-02-28");
    feb_a_payload["note"] = json!("February payroll");
    let (status, _, feb_a) = post_settlement(&pool, &owner, feb_a_payload).await;
    assert_eq!(status, StatusCode::CREATED, "feb a: {feb_a}");

    let mut feb_b_payload = base_payload(ana_profile);
    feb_b_payload["period_start"] = json!("2026-03-01");
    feb_b_payload["period_end"] = json!("2026-03-31");
    feb_b_payload["settlement_date"] = json!("2026-02-28");
    feb_b_payload["note"] = json!("Second Feb payroll");
    let (status, _, feb_b) = post_settlement(&pool, &owner, feb_b_payload).await;
    assert_eq!(status, StatusCode::CREATED, "feb b: {feb_b}");

    let mut mar_bob_payload = base_payload(bob_profile);
    mar_bob_payload["period_start"] = json!("2026-03-01");
    mar_bob_payload["period_end"] = json!("2026-03-31");
    mar_bob_payload["settlement_date"] = json!("2026-03-15");
    mar_bob_payload["tenders"] = json!([{
        "payment_method_id": method_id,
        "amount": "100.00"
    }]);
    let (status, _, mar_bob) = post_settlement(&pool, &owner, mar_bob_payload).await;
    assert_eq!(status, StatusCode::CREATED, "mar bob: {mar_bob}");
    assert_eq!(mar_bob["status"], "partial");

    let mut jan_bob_payload = base_payload(bob_profile);
    jan_bob_payload["period_start"] = json!("2026-01-01");
    jan_bob_payload["period_end"] = json!("2026-01-31");
    jan_bob_payload["settlement_date"] = json!("2026-01-15");
    jan_bob_payload["note"] = json!("January Bob");
    let (status, _, jan_bob) = post_settlement(&pool, &owner, jan_bob_payload).await;
    assert_eq!(status, StatusCode::CREATED, "jan bob: {jan_bob}");
    let jan_bob_id = Uuid::parse_str(jan_bob["id"].as_str().unwrap()).unwrap();
    void_settlement_accrual(&pool, owner_id, jan_bob_id, "Voided Bob").await;

    let id_of = |body: &Value| Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    let mar_bob_id = id_of(&mar_bob);
    let feb_b_id = id_of(&feb_b);
    let feb_a_id = id_of(&feb_a);
    let jan_ana_id = id_of(&jan_ana);

    let (status, content_type, page) = list_settlements(&pool, &owner, "").await;
    assert_eq!(status, StatusCode::OK, "list: {page}");
    assert!(content_type.starts_with("application/json"));
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 5);
    let ids: Vec<Uuid> = items
        .iter()
        .map(|item| Uuid::parse_str(item["id"].as_str().unwrap()).unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![mar_bob_id, feb_b_id, feb_a_id, jan_ana_id, jan_bob_id],
        "ordering settlement_date DESC, created_at DESC, id DESC"
    );
    assert_eq!(page["has_more"], false);
    assert_eq!(page["next_before_id"], Value::Null);

    let first = &items[0];
    assert_eq!(first["payroll_profile_id"], bob_profile.to_string());
    assert_eq!(first["user_id"], bob_id.to_string());
    assert_eq!(first["username"], "bob.worker");
    assert_eq!(first["display_name"], "Bob Smith");
    assert_eq!(first["period_start"], "2026-03-01");
    assert_eq!(first["period_end"], "2026-03-31");
    assert_eq!(first["settlement_date"], "2026-03-15");
    assert_eq!(first["due_date"], Value::Null);
    assert_eq!(first["base_amount"], "500.00");
    assert_eq!(first["additions_total"], "0.00");
    assert_eq!(first["deductions_total"], "0.00");
    assert_eq!(first["net_total"], "500.00");
    assert_eq!(first["paid_total"], "100.00");
    assert_eq!(first["outstanding_total"], "400.00");
    assert_eq!(first["is_voided"], false);
    assert_eq!(first["status"], "partial");
    assert_eq!(first["is_overdue"], false);
    assert_eq!(first["note"], Value::Null);
    assert_eq!(first["operator"]["id"], owner_id.to_string());
    assert!(first["created_at"].is_string());
    assert!(first["updated_at"].is_string());

    let jan_ana_item = items
        .iter()
        .find(|item| item["id"] == jan_ana["id"])
        .expect("jan ana item");
    assert_eq!(jan_ana_item["base_amount"], "1000.00");
    assert_eq!(jan_ana_item["additions_total"], "250.00");
    assert_eq!(jan_ana_item["net_total"], "1250.00");
    assert_eq!(jan_ana_item["note"], "January payroll");
    assert_eq!(jan_ana_item["is_overdue"], false);

    let jan_bob_item = items
        .iter()
        .find(|item| item["id"] == jan_bob["id"])
        .expect("jan bob item");
    assert_eq!(jan_bob_item["is_voided"], true);
    assert_eq!(jan_bob_item["status"], "voided");
    assert_eq!(jan_bob_item["paid_total"], "0.00");
    assert_eq!(jan_bob_item["outstanding_total"], "0.00");

    let (status, _, page1) = list_settlements(&pool, &owner, "?limit=2").await;
    assert_eq!(status, StatusCode::OK, "page 1: {page1}");
    assert_eq!(page1["items"].as_array().unwrap().len(), 2);
    assert_eq!(page1["items"][0]["id"], mar_bob["id"]);
    assert_eq!(page1["items"][1]["id"], feb_b["id"]);
    assert_eq!(page1["has_more"], true);
    assert_eq!(page1["next_before_id"], feb_b["id"]);

    let (status, _, page2) =
        list_settlements(&pool, &owner, &format!("?limit=2&before_id={feb_b_id}")).await;
    assert_eq!(status, StatusCode::OK, "page 2: {page2}");
    assert_eq!(page2["items"][0]["id"], feb_a["id"]);
    assert_eq!(page2["items"][1]["id"], jan_ana["id"]);
    assert_eq!(page2["has_more"], true);
    assert_eq!(page2["next_before_id"], jan_ana["id"]);

    let (status, _, page3) =
        list_settlements(&pool, &owner, &format!("?limit=2&before_id={jan_ana_id}")).await;
    assert_eq!(status, StatusCode::OK, "page 3: {page3}");
    assert_eq!(page3["items"].as_array().unwrap().len(), 1);
    assert_eq!(page3["items"][0]["id"], jan_bob["id"]);
    assert_eq!(page3["has_more"], false);
    assert_eq!(page3["next_before_id"], Value::Null);

    let (status, _, clamped) = list_settlements(&pool, &owner, "?limit=0").await;
    assert_eq!(status, StatusCode::OK, "limit=0: {clamped}");
    assert_eq!(clamped["items"].as_array().unwrap().len(), 1);
    assert_eq!(clamped["items"][0]["id"], mar_bob["id"]);
    assert_eq!(clamped["has_more"], true);

    let (status, _, all) = list_settlements(&pool, &owner, "?limit=500").await;
    assert_eq!(status, StatusCode::OK, "limit=500: {all}");
    assert_eq!(all["items"].as_array().unwrap().len(), 5);
    assert_eq!(all["has_more"], false);

    let (status, content_type, body) =
        list_settlements(&pool, &owner, &format!("?before_id={}", Uuid::now_v7())).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown cursor: {body}"
    );
    assert!(content_type.starts_with("application/problem+json"));

    let (status, _, by_profile) =
        list_settlements(&pool, &owner, &format!("?payroll_profile_id={bob_profile}")).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&Value> = by_profile["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| &item["id"])
        .collect();
    assert_eq!(ids, vec![&mar_bob["id"], &jan_bob["id"]]);

    let (status, _, pending) = list_settlements(&pool, &owner, "?status=pending").await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&Value> = pending["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| &item["id"])
        .collect();
    assert_eq!(ids, vec![&feb_b["id"], &feb_a["id"], &jan_ana["id"]]);

    let (status, _, partial) = list_settlements(&pool, &owner, "?status=partial").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(partial["items"].as_array().unwrap().len(), 1);
    assert_eq!(partial["items"][0]["id"], mar_bob["id"]);

    let (status, _, voided) = list_settlements(&pool, &owner, "?status=voided").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(voided["items"].as_array().unwrap().len(), 1);
    assert_eq!(voided["items"][0]["id"], jan_bob["id"]);

    let (status, _, paid) = list_settlements(&pool, &owner, "?status=paid").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(paid["items"].as_array().unwrap().len(), 0);

    let (status, _, ranged) =
        list_settlements(&pool, &owner, "?date_from=2026-02-01&date_to=2026-02-28").await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&Value> = ranged["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| &item["id"])
        .collect();
    assert_eq!(ids, vec![&feb_b["id"], &feb_a["id"]]);

    let (status, content_type, body) =
        list_settlements(&pool, &owner, "?date_from=2026-03-01&date_to=2026-02-01").await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid range: {body}"
    );
    assert!(content_type.starts_with("application/problem+json"));
}

#[sqlx::test(migrations = "./migrations")]
async fn list_settlements_overdue_filter_and_search(pool: PgPool) {
    let (owner_id, owner, _) = owner_and_manager(&pool).await;
    let ana_id = seed_employee(&pool, "ana.worker", "Ana Núñez", true).await;
    let bob_id = seed_employee(&pool, "bob.worker", "Bob Smith", true).await;
    let (ana_profile, _) = create_profile(&pool, &owner, ana_id, "100.00").await;
    let (bob_profile, _) = create_profile(&pool, &owner, bob_id, "100.00").await;
    let (_, _, method_id) = create_wallet_and_method(&pool, &owner, "Search").await;
    let today = organox::settings::repository::business_today(&pool)
        .await
        .unwrap();
    let settlement_date = (today - Duration::days(10)).to_string();
    let past_due = (today - Duration::days(5)).to_string();
    let future_due = (today + Duration::days(5)).to_string();

    let overdue_payload = dated_payload(
        ana_profile,
        &settlement_date,
        Some(&past_due),
        "100.00",
        Some("Overdue January payroll"),
    );
    let (status, _, overdue_pending) = post_settlement(&pool, &owner, overdue_payload).await;
    assert_eq!(status, StatusCode::CREATED, "{overdue_pending}");

    let not_overdue_payload = dated_payload(
        ana_profile,
        &settlement_date,
        Some(&future_due),
        "100.00",
        None,
    );
    let (status, _, future_pending) = post_settlement(&pool, &owner, not_overdue_payload).await;
    assert_eq!(status, StatusCode::CREATED, "{future_pending}");

    let no_due_payload = dated_payload(ana_profile, &settlement_date, None, "100.00", None);
    let (status, _, no_due) = post_settlement(&pool, &owner, no_due_payload).await;
    assert_eq!(status, StatusCode::CREATED, "{no_due}");

    let mut paid_payload = dated_payload(
        bob_profile,
        &settlement_date,
        Some(&past_due),
        "100.00",
        Some("Paid payroll"),
    );
    paid_payload["tenders"] = json!([{
        "payment_method_id": method_id,
        "amount": "100.00"
    }]);
    let (status, _, paid) = post_settlement(&pool, &owner, paid_payload).await;
    assert_eq!(status, StatusCode::CREATED, "{paid}");
    assert_eq!(paid["status"], "paid");

    let mut voided_payload = dated_payload(
        bob_profile,
        &settlement_date,
        Some(&past_due),
        "100.00",
        Some("Voided payroll"),
    );
    voided_payload["apply_advances"] = json!(false);
    let (status, _, voided) = post_settlement(&pool, &owner, voided_payload).await;
    assert_eq!(status, StatusCode::CREATED, "{voided}");
    let voided_id = Uuid::parse_str(voided["id"].as_str().unwrap()).unwrap();
    void_settlement_accrual(&pool, owner_id, voided_id, "Voided").await;

    let mut partial_payload = dated_payload(
        bob_profile,
        &settlement_date,
        Some(&past_due),
        "100.00",
        None,
    );
    partial_payload["tenders"] = json!([{
        "payment_method_id": method_id,
        "amount": "40.00"
    }]);
    let (status, _, partial) = post_settlement(&pool, &owner, partial_payload).await;
    assert_eq!(status, StatusCode::CREATED, "{partial}");
    assert_eq!(partial["status"], "partial");

    let (status, _, all) = list_settlements(&pool, &owner, "").await;
    assert_eq!(status, StatusCode::OK, "{all}");
    assert_eq!(all["items"].as_array().unwrap().len(), 6);
    for item in all["items"].as_array().unwrap() {
        let expected = item["id"] == overdue_pending["id"] || item["id"] == partial["id"];
        assert_eq!(
            item["is_overdue"], expected,
            "is_overdue for {}: {item}",
            item["id"]
        );
    }

    let (status, _, overdue) = list_settlements(&pool, &owner, "?overdue_only=true").await;
    assert_eq!(status, StatusCode::OK, "{overdue}");
    let ids: Vec<Uuid> = overdue["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| Uuid::parse_str(item["id"].as_str().unwrap()).unwrap())
        .collect();
    let partial_id = Uuid::parse_str(partial["id"].as_str().unwrap()).unwrap();
    let overdue_pending_id = Uuid::parse_str(overdue_pending["id"].as_str().unwrap()).unwrap();
    assert_eq!(ids, vec![partial_id, overdue_pending_id]);

    let (status, _, not_filtered) = list_settlements(&pool, &owner, "?overdue_only=false").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(not_filtered["items"].as_array().unwrap().len(), 6);

    let (status, _, by_doc) = list_settlements(&pool, &owner, "?q=PAY-000001").await;
    assert_eq!(status, StatusCode::OK, "{by_doc}");
    assert_eq!(by_doc["items"].as_array().unwrap().len(), 1);
    assert_eq!(by_doc["items"][0]["id"], overdue_pending["id"]);

    let (status, _, by_doc_lower) = list_settlements(&pool, &owner, "?q=pay-000006").await;
    assert_eq!(status, StatusCode::OK, "{by_doc_lower}");
    assert_eq!(by_doc_lower["items"].as_array().unwrap().len(), 1);
    assert_eq!(by_doc_lower["items"][0]["id"], partial["id"]);

    let (status, _, by_name) = list_settlements(&pool, &owner, "?q=nunez").await;
    assert_eq!(status, StatusCode::OK, "{by_name}");
    let items = by_name["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert!(items.iter().all(|item| item["display_name"] == "Ana Núñez"));

    let (status, _, by_username) = list_settlements(&pool, &owner, "?q=ANA.WORKER").await;
    assert_eq!(status, StatusCode::OK);
    let items = by_username["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert!(items.iter().all(|item| item["username"] == "ana.worker"));

    let (status, _, by_note) = list_settlements(&pool, &owner, "?q=payroll%20overdue").await;
    assert_eq!(status, StatusCode::OK, "{by_note}");
    let items = by_note["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], overdue_pending["id"]);

    let (status, _, by_void_note) = list_settlements(&pool, &owner, "?q=VOIDED").await;
    assert_eq!(status, StatusCode::OK);
    let items = by_void_note["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], voided["id"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn manager_gets_403_on_settlement_list_and_patch(pool: PgPool) {
    let (_, owner, manager) = owner_and_manager(&pool).await;
    let worker_id = seed_employee(&pool, "rbac.list", "RBAC List", true).await;
    let (profile_id, _) = create_profile(&pool, &owner, worker_id, "400.00").await;
    let mut payload = base_payload(profile_id);
    payload["due_date"] = json!("2026-02-05");
    payload["note"] = json!("Protected note");
    let (status, _, created) = post_settlement(&pool, &owner, payload).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let settlement_id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();

    let before = write_counts(&pool).await;
    let (status, content_type, body) = list_settlements(&pool, &manager, "").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "manager list: {body}");
    assert!(content_type.starts_with("application/problem+json"));

    let (status, content_type, body) = patch_settlement(
        &pool,
        &manager,
        settlement_id,
        json!({ "due_date": "2026-02-10", "note": "Hacked" }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "manager patch: {body}");
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(write_counts(&pool).await, before);

    let (status, _, detail) = get_settlement(&pool, &owner, settlement_id).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["due_date"], "2026-02-05");
    assert_eq!(detail["note"], "Protected note");
}

#[sqlx::test(migrations = "./migrations")]
async fn owner_patches_settlement_tristate_fields(pool: PgPool) {
    let (_, owner, _) = owner_and_manager(&pool).await;
    let worker_id = seed_employee(&pool, "patch.worker", "Patch Worker", true).await;
    let (profile_id, _) = create_profile(&pool, &owner, worker_id, "600.00").await;
    let mut payload = base_payload(profile_id);
    payload["due_date"] = json!("2026-02-05");
    payload["note"] = json!("  Original note  ");
    payload["items"] = json!([
        { "kind": "addition", "label": "Bonus", "amount": "50.00" }
    ]);
    let (status, _, created) = post_settlement(&pool, &owner, payload).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["note"], "Original note");
    let settlement_id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();

    let (status, _, patched) = patch_settlement(
        &pool,
        &owner,
        settlement_id,
        json!({ "note": "  Updated note  " }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "patch note: {patched}");
    assert_eq!(patched["note"], "Updated note");
    assert_eq!(patched["due_date"], "2026-02-05");
    assert_eq!(patched["id"], created["id"]);
    assert_eq!(patched["doc_number"], created["doc_number"]);
    assert_eq!(patched["base_amount"], "600.00");
    assert_eq!(patched["net_total"], "650.00");
    assert_eq!(patched["items"], created["items"]);
    assert_eq!(patched["payments"], json!([]));
    assert_eq!(patched["allocations"], json!([]));

    let (status, _, patched) = patch_settlement(
        &pool,
        &owner,
        settlement_id,
        json!({ "due_date": "2026-02-10" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "patch due date: {patched}");
    assert_eq!(patched["due_date"], "2026-02-10");
    assert_eq!(patched["note"], "Updated note");

    let (status, _, patched) = patch_settlement(
        &pool,
        &owner,
        settlement_id,
        json!({ "due_date": "2026-01-31" }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "due date equal settlement date: {patched}"
    );
    assert_eq!(patched["due_date"], "2026-01-31");

    let (status, _, patched) =
        patch_settlement(&pool, &owner, settlement_id, json!({ "due_date": null })).await;
    assert_eq!(status, StatusCode::OK, "clear due date: {patched}");
    assert_eq!(patched["due_date"], Value::Null);
    assert_eq!(patched["note"], "Updated note");

    let (status, _, patched) = patch_settlement(
        &pool,
        &owner,
        settlement_id,
        json!({ "due_date": "2026-02-12", "note": "  Both set  " }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "set both: {patched}");
    assert_eq!(patched["due_date"], "2026-02-12");
    assert_eq!(patched["note"], "Both set");

    let (status, _, patched) = patch_settlement(
        &pool,
        &owner,
        settlement_id,
        json!({ "due_date": null, "note": null }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "clear both: {patched}");
    assert_eq!(patched["due_date"], Value::Null);
    assert_eq!(patched["note"], Value::Null);

    let (status, _, patched) =
        patch_settlement(&pool, &owner, settlement_id, json!({ "note": "   " })).await;
    assert_eq!(status, StatusCode::OK, "blank note clears: {patched}");
    assert_eq!(patched["note"], Value::Null);
    assert_eq!(patched["due_date"], Value::Null);

    let (status, _, detail) = get_settlement(&pool, &owner, settlement_id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["due_date"], Value::Null);
    assert_eq!(detail["note"], Value::Null);
}

#[sqlx::test(migrations = "./migrations")]
async fn patch_settlement_validation_unknown_and_voided(pool: PgPool) {
    let (owner_id, owner, _) = owner_and_manager(&pool).await;
    let worker_id = seed_employee(&pool, "patch.bad", "Patch Bad", true).await;
    let (profile_id, _) = create_profile(&pool, &owner, worker_id, "600.00").await;
    let mut payload = base_payload(profile_id);
    payload["due_date"] = json!("2026-02-05");
    payload["note"] = json!("Keep me");
    let (status, _, created) = post_settlement(&pool, &owner, payload).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let settlement_id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();

    let before = write_counts(&pool).await;
    for (label, body, expected) in [
        ("empty patch", json!({}), StatusCode::UNPROCESSABLE_ENTITY),
        (
            "due date before settlement date",
            json!({ "due_date": "2026-01-30" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "disallowed note char",
            json!({ "note": "Bad\u{200B}Note" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "overlong note",
            json!({ "note": "x".repeat(501) }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (status, content_type, body) =
            patch_settlement(&pool, &owner, settlement_id, body).await;
        assert_eq!(status, expected, "{label}: {body}");
        assert!(
            content_type.starts_with("application/problem+json"),
            "{label}: content type {content_type}"
        );
    }

    let (status, content_type, body) =
        patch_settlement(&pool, &owner, Uuid::now_v7(), json!({ "note": "Unknown" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "unknown id: {body}");
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(write_counts(&pool).await, before);

    let (status, _, detail) = get_settlement(&pool, &owner, settlement_id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["due_date"], "2026-02-05");
    assert_eq!(detail["note"], "Keep me");

    void_settlement_accrual(&pool, owner_id, settlement_id, "Void settlement").await;
    let after_void = write_counts(&pool).await;
    for (label, body) in [
        ("voided due date", json!({ "due_date": "2026-02-06" })),
        ("voided note", json!({ "note": "Edit voided" })),
        ("voided clear", json!({ "due_date": null, "note": null })),
    ] {
        let (status, content_type, body) =
            patch_settlement(&pool, &owner, settlement_id, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{label}: {body}");
        assert!(
            content_type.starts_with("application/problem+json"),
            "{label}: content type {content_type}"
        );
    }
    assert_eq!(write_counts(&pool).await, after_void);
    let (status, _, detail) = get_settlement(&pool, &owner, settlement_id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["status"], "voided");
    assert_eq!(detail["is_voided"], true);
    assert_eq!(detail["due_date"], "2026-02-05");
    assert_eq!(detail["note"], "Keep me");
}
