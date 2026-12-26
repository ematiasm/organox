//! Expenses create/detail API integration tests (S1, S3, S4, S7).

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use common::{app, seed_user_with_password};
use organox::auth::model::Role;
use organox::ledger::{self, NewReversal};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const UTILITIES: &str = "00000000-0000-4000-8000-000000000101";
const RENT: &str = "00000000-0000-4000-8000-000000000102";
const EXPENSES_PAYABLE_ID: &str = "00000000-0000-4000-8000-000000000005";
const OPERATING_EXPENSES_ID: &str = "00000000-0000-4000-8000-000000000003";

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

async fn post_expense(pool: &PgPool, cookie: &str, body: Value) -> (StatusCode, String, Value) {
    send(pool, "POST", "/api/v1/expenses", Some(cookie), Some(body)).await
}

async fn get_json(pool: &PgPool, cookie: &str, uri: &str) -> (StatusCode, String, Value) {
    send(pool, "GET", uri, Some(cookie), None).await
}

async fn patch_json(
    pool: &PgPool,
    cookie: &str,
    uri: &str,
    body: Value,
) -> (StatusCode, String, Value) {
    send(pool, "PATCH", uri, Some(cookie), Some(body)).await
}

async fn owner_and_manager(pool: &PgPool) -> (String, String) {
    let (_, owner_pw) = seed_user_with_password(pool, "owner", Role::Owner).await;
    let (_, manager_pw) = seed_user_with_password(pool, "manager", Role::Manager).await;
    let owner = login_cookie(pool, "owner", &owner_pw).await;
    let manager = login_cookie(pool, "manager", &manager_pw).await;
    (owner, manager)
}

async fn create_resource(pool: &PgPool, cookie: &str, uri: &str, body: Value) -> Uuid {
    let (status, _, created) = send(pool, "POST", uri, Some(cookie), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "create {uri}: {created}");
    Uuid::parse_str(created["id"].as_str().unwrap()).unwrap()
}

async fn create_wallet(pool: &PgPool, cookie: &str, name: &str) -> Uuid {
    create_resource(pool, cookie, "/api/v1/wallets", json!({ "name": name })).await
}

async fn create_method(pool: &PgPool, cookie: &str, name: &str, wallet_id: Uuid) -> Uuid {
    let body = json!({ "name": name, "wallet_id": wallet_id });
    create_resource(pool, cookie, "/api/v1/payment-methods", body).await
}

async fn create_supplier(pool: &PgPool, cookie: &str, name: &str) -> Uuid {
    create_resource(pool, cookie, "/api/v1/suppliers", json!({ "name": name })).await
}

async fn create_category(pool: &PgPool, cookie: &str, name: &str) -> Uuid {
    let body = json!({ "name": name });
    create_resource(pool, cookie, "/api/v1/expense-categories", body).await
}

fn payload(category_id: &str, total: &str, payments: Vec<Value>) -> Value {
    json!({
        "category_id": category_id, "supplier_id": null, "payee_name": "Acme Utility",
        "document_type": "invoice", "external_reference": "INV-100", "description": "Monthly bill",
        "note": "Main office", "expense_date": "2026-02-10", "due_date": "2026-02-20",
        "total": total, "idempotency_key": null, "payments": payments
    })
}

async fn scalar<T>(pool: &PgPool, sql: &'static str, id: Uuid) -> T
where
    T: sqlx::Type<sqlx::Postgres> + for<'r> sqlx::Decode<'r, sqlx::Postgres> + Send + Unpin,
{
    sqlx::query_scalar(sql)
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn scalars<T>(pool: &PgPool, sql: &'static str, id: Uuid) -> Vec<T>
where
    T: sqlx::Type<sqlx::Postgres> + for<'r> sqlx::Decode<'r, sqlx::Postgres> + Send + Unpin,
{
    sqlx::query_scalar(sql)
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn write_counts(pool: &PgPool) -> (i64, i64, i64, i64, i64) {
    let sql = "SELECT (SELECT count(*) FROM expenses), (SELECT count(*) FROM payments),
                      (SELECT count(*) FROM journal_entries), (SELECT count(*) FROM journal_lines),
                      (SELECT count(*) FROM ledger_allocations)";
    sqlx::query_as(sql).fetch_one(pool).await.unwrap()
}

async fn wallet_balance(pool: &PgPool, id: Uuid) -> String {
    let sql = "SELECT balance::text FROM ledger_wallet_balances WHERE wallet_id = $1";
    scalar(pool, sql, id).await
}

async fn reversal_count(pool: &PgPool, accrual_entry_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM journal_entries WHERE reverses_entry_id = $1")
        .bind(accrual_entry_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn existing_customer_receipt_payment_still_roundtrips_with_null_expense_link(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let wallet = create_wallet(&pool, &owner, "Cashbox").await;
    let method = create_method(&pool, &owner, "Cash", wallet).await;
    let c = create_resource(
        &pool,
        &owner,
        "/api/v1/customers",
        json!({ "name": "Alice" }),
    )
    .await;
    let uri = format!("/api/v1/customers/{c}/receipts");
    let body = json!({
        "payment_method_id": method, "amount": "10.00", "allocations": [],
        "reference_number": "  REC-1  ", "note": "  on account  "
    });
    let (status, _, receipt) = send(&pool, "POST", &uri, Some(&owner), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "receipt: {receipt}");
    let pid = receipt["operational_payment_id"].as_str().unwrap();
    let uri = format!("/api/v1/payments/{pid}");
    let (status, _, d) = get_json(&pool, &owner, &uri).await;
    assert_eq!(status, StatusCode::OK, "payment detail: {d}");
    assert_eq!(d["kind"], "customer_receipt");
    assert_eq!(d["direction"], "inflow");
    assert_eq!(d["customer_id"], c.to_string());
    assert!(d["sale_id"].is_null() && d["purchase_id"].is_null());
    assert!(d["expense_id"].is_null());
    assert_eq!(d["note"], "on account");
    assert_eq!(d["tenders"][0]["reference_number"], "REC-1");
    let (status, _, list) = get_json(&pool, &owner, "/api/v1/payments?kind=customer_receipt").await;
    assert_eq!(status, StatusCode::OK);
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert!(items[0]["expense_id"].is_null());
}

#[sqlx::test]
async fn expense_endpoints_require_a_session(pool: PgPool) {
    let id = Uuid::now_v7();
    let body = payload(UTILITIES, "100.00", vec![]);
    for (method, uri, body) in [
        ("POST", "/api/v1/expenses".to_string(), Some(body)),
        ("GET", "/api/v1/expenses".to_string(), None),
        ("GET", format!("/api/v1/expenses/{id}"), None),
        (
            "PATCH",
            format!("/api/v1/expenses/{id}"),
            Some(json!({ "note": "x" })),
        ),
    ] {
        let (status, ct, _) = send(&pool, method, &uri, None, body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
        assert!(ct.starts_with("application/problem+json"));
    }
}

#[sqlx::test]
async fn owner_and_manager_can_create_pending_expense_and_post_accrual(pool: PgPool) {
    let (owner, manager) = owner_and_manager(&pool).await;
    let supplier = create_supplier(&pool, &owner, "  Power Co  ").await;
    let mut request = payload(UTILITIES, "150.00", vec![]);
    for (key, value) in [
        ("supplier_id", json!(supplier)),
        ("payee_name", json!("  Acme Utility  ")),
        ("external_reference", json!("  INV-42  ")),
        ("description", json!("  Power bill  ")),
        ("note", json!("  Main office  ")),
        ("due_date", json!("2099-02-20")),
    ] {
        request[key] = value;
    }
    let (status, _, created) = post_expense(&pool, &manager, request).await;
    assert_eq!(status, StatusCode::CREATED, "create pending: {created}");
    let expense_id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    assert_eq!(created["category_id"], UTILITIES);
    assert_eq!(created["supplier_id"], supplier.to_string());
    assert_eq!(created["category_name"], "Utilities");
    assert_eq!(created["supplier_name"], "Power Co");
    assert_eq!(created["payee_name"], "Acme Utility");
    assert_eq!(created["document_type"], "invoice");
    assert_eq!(created["external_reference"], "INV-42");
    assert_eq!(created["description"], "Power bill");
    assert_eq!(created["note"], "Main office");
    assert_eq!(created["expense_date"], "2026-02-10");
    assert_eq!(created["due_date"], "2099-02-20");
    assert_eq!(created["total"], "150.00");
    assert_eq!(created["paid_total"], "0.00");
    assert_eq!(created["outstanding_total"], "150.00");
    assert_eq!(created["status"], "pending");
    assert_eq!(created["is_voided"], false);
    assert_eq!(created["is_overdue"], false);
    assert_eq!(created["operator"]["display_name"], "manager");
    assert!(created["created_by"].is_null());
    assert!(created["doc_number"].as_i64().unwrap() > 0);
    assert_eq!(created["payments"], json!([]));

    let lines: Vec<String> = scalars(
        &pool,
        "SELECT la.id::text || ':' || jl.line_kind::text || ':' || jl.debit::text || ':' || jl.credit::text
         FROM journal_lines jl JOIN journal_entries je ON je.id = jl.entry_id
         JOIN ledger_accounts la ON la.id = jl.account_id
         WHERE je.expense_id = $1 AND je.entry_type = 'expense' ORDER BY jl.line_no",
        expense_id,
    )
    .await;
    assert_eq!(
        lines,
        [
            format!("{OPERATING_EXPENSES_ID}:expense_leg:150.00:0.00"),
            format!("{EXPENSES_PAYABLE_ID}:charge:0.00:150.00"),
        ]
    );
    let balance: (String, String, String, bool) = sqlx::query_as(
        "SELECT status, paid_total::text, outstanding_total::text, is_voided
         FROM ledger_expense_balances WHERE expense_id = $1",
    )
    .bind(expense_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        balance,
        ("pending".into(), "0.00".into(), "150.00".into(), false)
    );
    let supplier_lines: i64 = scalar(
        &pool,
        "SELECT count(*) FROM journal_lines jl
         JOIN suppliers s ON s.ledger_account_id = jl.account_id WHERE s.id = $1",
        supplier,
    )
    .await;
    assert_eq!(
        supplier_lines, 0,
        "supplier link must not touch supplier_ap"
    );
    assert_eq!(write_counts(&pool).await.1, 0);

    let uri = format!("/api/v1/expenses/{expense_id}");
    for cookie in [&owner, &manager] {
        let (status, _, d) = get_json(&pool, cookie, &uri).await;
        assert_eq!(status, StatusCode::OK, "detail: {d}");
        assert_eq!(d["id"], expense_id.to_string());
        assert_eq!(d["doc_number"], created["doc_number"]);
        assert_eq!(d["supplier_name"], "Power Co");
        assert_eq!(d["status"], "pending");
        assert_eq!(d["payments"], json!([]));
    }
    let unknown = format!("/api/v1/expenses/{}", Uuid::now_v7());
    let (status, ct, _) = get_json(&pool, &owner, &unknown).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(ct.starts_with("application/problem+json"));

    // Owner creates too; due_date == expense_date is allowed.
    let mut second = payload(RENT, "20.00", vec![]);
    second["payee_name"] = json!("Landlord");
    second["description"] = json!("Rent");
    second["due_date"] = json!("2026-02-10");
    let (status, _, second_created) = post_expense(&pool, &owner, second).await;
    assert_eq!(status, StatusCode::CREATED, "owner: {second_created}");
    assert_eq!(second_created["due_date"], "2026-02-10");
    assert_eq!(write_counts(&pool).await.0, 2);
}

#[sqlx::test]
async fn upfront_tenders_partial_and_overpayment(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let cash_wallet = create_wallet(&pool, &owner, "Cashbox").await;
    let cash_method = create_method(&pool, &owner, "Cash", cash_wallet).await;
    let bank_wallet = create_wallet(&pool, &owner, "Bank").await;
    let bank_method = create_method(&pool, &owner, "Transfer", bank_wallet).await;
    let mut request = payload(
        UTILITIES,
        "200.00",
        vec![
            json!({
                "payment_method_id": cash_method, "amount": "120.00",
                "reference_number": "  TRF-1  ", "note": "  Front drawer  "
            }),
            json!({ "payment_method_id": bank_method, "amount": "80.00" }),
        ],
    );
    request["due_date"] = json!(null);
    let (status, _, created) = post_expense(&pool, &owner, request).await;
    assert_eq!(status, StatusCode::CREATED, "create paid: {created}");
    let expense_id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    assert_eq!(created["total"], "200.00");
    assert_eq!(created["paid_total"], "200.00");
    assert_eq!(created["outstanding_total"], "0.00");
    assert_eq!(created["status"], "paid");
    let payment = &created["payments"][0];
    assert_eq!(created["payments"].as_array().unwrap().len(), 1);
    assert_eq!(payment["kind"], "expense_payment");
    assert_eq!(payment["direction"], "outflow");
    assert_eq!(payment["total"], "200.00");
    assert_eq!(payment["is_reversed"], false);
    let tenders = payment["tenders"].as_array().unwrap();
    assert_eq!(tenders.len(), 2);
    assert_eq!(tenders[0]["payment_method_name"], "Cash");
    assert_eq!(tenders[0]["wallet_name"], "Cashbox");
    assert_eq!(tenders[0]["amount"], "120.00");
    assert_eq!(tenders[0]["reference_number"], "TRF-1");
    assert_eq!(tenders[0]["note"], "Front drawer");
    assert_eq!(tenders[1]["payment_method_name"], "Transfer");
    assert_eq!(tenders[1]["wallet_name"], "Bank");
    assert_eq!(tenders[1]["amount"], "80.00");
    assert!(tenders[1]["reference_number"].is_null());
    let payment_id = Uuid::parse_str(payment["id"].as_str().unwrap()).unwrap();

    let entries: Vec<String> = scalars(
        &pool,
        "SELECT entry_type::text FROM journal_entries WHERE expense_id = $1 ORDER BY seq",
        expense_id,
    )
    .await;
    assert_eq!(entries, ["expense", "payment"]);
    let allocation_total: String = scalar(
        &pool,
        "SELECT COALESCE(SUM(a.amount), 0)::text FROM ledger_allocations a
         JOIN journal_lines tgt ON tgt.id = a.target_line_id
         JOIN journal_entries je ON je.id = tgt.entry_id
         WHERE je.expense_id = $1 AND je.entry_type = 'expense'
           AND tgt.line_kind = 'charge'",
        expense_id,
    )
    .await;
    assert_eq!(allocation_total, "200.00");
    assert_eq!(wallet_balance(&pool, cash_wallet).await, "-120.00");
    assert_eq!(wallet_balance(&pool, bank_wallet).await, "-80.00");
    let totals: (String, String) = sqlx::query_as(
        "SELECT COALESCE(SUM(debit), 0)::text, COALESCE(SUM(credit), 0)::text FROM journal_lines",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(totals, ("400.00".into(), "400.00".into()));

    // R3-001: operational payment reads expose the non-null expense link.
    let uri = format!("/api/v1/payments/{payment_id}");
    let (status, _, d) = get_json(&pool, &owner, &uri).await;
    assert_eq!(status, StatusCode::OK, "payment detail: {d}");
    assert_eq!(d["kind"], "expense_payment");
    assert_eq!(d["direction"], "outflow");
    assert_eq!(d["expense_id"], expense_id.to_string());
    assert_eq!(d["tenders"].as_array().unwrap().len(), 2);

    let (status, _, list) = get_json(&pool, &owner, "/api/v1/payments?kind=expense_payment").await;
    assert_eq!(status, StatusCode::OK, "payments list: {list}");
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["kind"], "expense_payment");
    assert_eq!(items[0]["expense_id"], expense_id.to_string());

    // Partial upfront tender stays partially paid; overpayment writes nothing.
    let partial = payload(
        UTILITIES,
        "100.00",
        vec![json!({ "payment_method_id": cash_method, "amount": "40.00" })],
    );
    let (status, _, created) = post_expense(&pool, &owner, partial).await;
    assert_eq!(status, StatusCode::CREATED, "partial: {created}");
    assert_eq!(created["paid_total"], "40.00");
    assert_eq!(created["outstanding_total"], "60.00");
    assert_eq!(created["status"], "partial");
    assert_eq!(wallet_balance(&pool, cash_wallet).await, "-160.00");
    let before = write_counts(&pool).await;
    let overpaid = payload(
        UTILITIES,
        "100.00",
        vec![
            json!({ "payment_method_id": cash_method, "amount": "60.00" }),
            json!({ "payment_method_id": cash_method, "amount": "50.00" }),
        ],
    );
    let (status, ct, problem) = post_expense(&pool, &owner, overpaid).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(ct.starts_with("application/problem+json"));
    assert!(problem["detail"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(write_counts(&pool).await, before);
    assert_eq!(wallet_balance(&pool, cash_wallet).await, "-160.00");
}

#[sqlx::test]
async fn create_validates_fields_and_rejects_disallowed_characters(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let wallet = create_wallet(&pool, &owner, "Cashbox").await;
    let method = create_method(&pool, &owner, "Cash", wallet).await;
    let supplier = create_supplier(&pool, &owner, "Power Co").await;
    let inactive_category = create_category(&pool, &owner, "Temporary").await;
    let uri = format!("/api/v1/expense-categories/{inactive_category}");
    let (s, _, _) = patch_json(&pool, &owner, &uri, json!({ "is_active": false })).await;
    assert_eq!(s, StatusCode::OK);
    let inactive_method = create_method(&pool, &owner, "Old Card", wallet).await;
    let uri = format!("/api/v1/payment-methods/{inactive_method}");
    let (s, _, _) = patch_json(&pool, &owner, &uri, json!({ "is_active": false })).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let inactive_wallet = create_wallet(&pool, &owner, "Closed Drawer").await;
    let inactive_wallet_method = create_method(&pool, &owner, "Closed Cash", inactive_wallet).await;
    let uri = format!("/api/v1/wallets/{inactive_wallet}");
    let (s, _, _) = patch_json(&pool, &owner, &uri, json!({ "is_active": false })).await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    let mut base = payload(UTILITIES, "100.00", vec![]);
    base["supplier_id"] = json!(supplier);
    base["external_reference"] = json!("INV-300");
    let before = write_counts(&pool).await;
    let tender = |amount: &str| json!({ "payment_method_id": method, "amount": amount });
    async fn expect_422(pool: &PgPool, owner: &str, label: &str, payload: Value) {
        let (status, ct, body) = post_expense(pool, owner, payload).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{label}: {body}");
        assert!(ct.starts_with("application/problem+json"));
    }

    for field in ["payee_name", "description", "external_reference", "note"] {
        for bad in ["B\u{0007}d", "B\u{200B}d", "B\u{2028}d", "B\u{2029}d"] {
            let mut request = base.clone();
            request[field] = json!(bad);
            expect_422(&pool, &owner, field, request).await;
        }
    }
    for field in ["payee_name", "description"] {
        let mut request = base.clone();
        request[field] = json!(" \t\n ");
        expect_422(&pool, &owner, field, request).await;
    }
    for total in ["0.00", "-5.00", "10.005", "1000000000000.00"] {
        let mut request = base.clone();
        request["total"] = json!(total);
        expect_422(&pool, &owner, "total", request).await;
    }
    for key in [json!("   "), json!("k".repeat(101))] {
        let mut request = base.clone();
        request["idempotency_key"] = key;
        expect_422(&pool, &owner, "idempotency", request).await;
    }
    for amount in ["0.00", "10.005", "1000000000000.00", "101.00"] {
        let mut request = base.clone();
        request["payments"] = json!([tender(amount)]);
        expect_422(&pool, &owner, "payment amount", request).await;
    }
    for method_id in [inactive_method, inactive_wallet_method, Uuid::now_v7()] {
        let mut request = base.clone();
        let p = json!({ "payment_method_id": method_id, "amount": "10.00" });
        request["payments"] = json!([p]);
        expect_422(&pool, &owner, "payment method", request).await;
    }
    for field in ["reference_number", "note"] {
        for bad in ["B\u{200B}d", "B\u{2028}d", "B\u{2029}d"] {
            let mut request = base.clone();
            let mut p = tender("10.00");
            p[field] = json!(bad);
            request["payments"] = json!([p]);
            expect_422(&pool, &owner, field, request).await;
        }
    }
    for (field, max) in [("reference_number", 120), ("note", 500)] {
        let mut request = base.clone();
        let mut p = tender("10.00");
        p[field] = json!("x".repeat(max + 1));
        request["payments"] = json!([p]);
        let (status, ct, body) = post_expense(&pool, &owner, request).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {body}");
        assert!(ct.starts_with("application/problem+json"));
    }
    let mut request = base.clone();
    request["due_date"] = json!("2026-02-09");
    expect_422(&pool, &owner, "due date", request).await;
    for category in [Uuid::now_v7().to_string(), inactive_category.to_string()] {
        let mut request = base.clone();
        request["category_id"] = json!(category);
        expect_422(&pool, &owner, "category", request).await;
    }
    let mut request = base.clone();
    request["supplier_id"] = json!(Uuid::now_v7());
    let (status, _, body) = post_expense(&pool, &owner, request).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "unknown supplier: {body}");
    assert_eq!(write_counts(&pool).await, before);
    assert_eq!(wallet_balance(&pool, wallet).await, "0.00");
}

#[sqlx::test]
async fn idempotent_create_replays_identical_payload_and_conflicts_on_changed_payload(
    pool: PgPool,
) {
    let (owner, _) = owner_and_manager(&pool).await;
    let wallet = create_wallet(&pool, &owner, "Cashbox").await;
    let method = create_method(&pool, &owner, "Cash", wallet).await;
    let mut request = payload(
        UTILITIES,
        "100.00",
        vec![json!({
            "payment_method_id": method, "amount": "40.00",
            "reference_number": "  TRF-1  ", "note": "  batch  "
        })],
    );
    request["idempotency_key"] = json!("  expense-key-1  ");
    request["description"] = json!("Idempotent expense");

    let (status, _, first) = post_expense(&pool, &owner, request.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "first create: {first}");
    let after_first = write_counts(&pool).await;
    assert_eq!((after_first.0, after_first.1, after_first.2), (1, 1, 2));
    assert_eq!(wallet_balance(&pool, wallet).await, "-40.00");
    let (status, _, replay) = post_expense(&pool, &owner, request.clone()).await;
    assert_eq!(status, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["id"], first["id"]);
    assert_eq!(replay["doc_number"], first["doc_number"]);
    assert_eq!(write_counts(&pool).await, after_first);
    assert_eq!(wallet_balance(&pool, wallet).await, "-40.00");

    let mut changed = request.clone();
    changed["description"] = json!("Different description");
    let (status, ct, _) = post_expense(&pool, &owner, changed).await;
    assert_eq!(status, StatusCode::CONFLICT, "changed metadata");
    assert!(ct.starts_with("application/problem+json"));
    let mut changed_tender = request.clone();
    changed_tender["payments"][0]["reference_number"] = json!("TRF-2");
    let (status, _, body) = post_expense(&pool, &owner, changed_tender).await;
    assert_eq!(status, StatusCode::CONFLICT, "changed tender: {body}");
    assert_eq!(write_counts(&pool).await, after_first);
    assert_eq!(wallet_balance(&pool, wallet).await, "-40.00");
}

#[sqlx::test]
async fn concurrent_same_key_posts_commit_exactly_once(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let wallet = create_wallet(&pool, &owner, "Cashbox").await;
    let method = create_method(&pool, &owner, "Cash", wallet).await;
    let mut request = payload(
        UTILITIES,
        "100.00",
        vec![json!({ "payment_method_id": method, "amount": "40.00" })],
    );
    request["idempotency_key"] = json!("concurrent-key-1");
    let (a, b) = tokio::join!(
        post_expense(&pool, &owner, request.clone()),
        post_expense(&pool, &owner, request.clone()),
    );
    let statuses = (a.0, b.0);
    assert!(
        statuses == (StatusCode::CREATED, StatusCode::OK)
            || statuses == (StatusCode::OK, StatusCode::CREATED),
        "expected 201 and 200, got {statuses:?}: a={} b={}",
        a.2,
        b.2
    );
    assert_eq!(a.2["id"], b.2["id"]);
    assert_eq!(a.2["doc_number"], b.2["doc_number"]);
    let counts = write_counts(&pool).await;
    assert_eq!((counts.0, counts.1, counts.2), (1, 1, 2));
    assert_eq!(wallet_balance(&pool, wallet).await, "-40.00");
}

#[sqlx::test]
async fn list_expenses_filters_search_and_keyset_pagination(pool: PgPool) {
    let (owner, manager) = owner_and_manager(&pool).await;
    let power = create_supplier(&pool, &owner, "Power Co").await;
    let water = create_supplier(&pool, &owner, "Water Co").await;
    let energy = create_category(&pool, &owner, "Energía").await;
    let wallet = create_wallet(&pool, &owner, "Cashbox").await;
    let method = create_method(&pool, &owner, "Cash", wallet).await;

    let today = Utc::now().date_naive();
    let past_due = today - Duration::days(1);
    let dates = [
        today - Duration::days(10),
        today - Duration::days(8),
        today - Duration::days(6),
        today - Duration::days(4),
        today - Duration::days(2),
    ];

    let mut ids = Vec::new();
    let mut doc_numbers = Vec::new();
    let requests = [
        json!({
            "category_id": UTILITIES, "supplier_id": power, "payee_name": "Acme Power",
            "document_type": "invoice", "external_reference": "FACT-100",
            "description": "January electricity", "note": "office",
            "expense_date": dates[0].to_string(),
            "due_date": (today + Duration::days(5)).to_string(),
            "total": "100.00", "payments": []
        }),
        json!({
            "category_id": energy, "supplier_id": water, "payee_name": "Water Works",
            "document_type": "receipt", "description": "Water service", "note": "tank",
            "expense_date": dates[1].to_string(), "due_date": past_due.to_string(),
            "total": "50.00", "payments": [{ "payment_method_id": method, "amount": "20.00" }]
        }),
        json!({
            "category_id": UTILITIES, "payee_name": "Clean Co", "document_type": "ticket",
            "description": "Cleaning", "expense_date": dates[2].to_string(),
            "due_date": past_due.to_string(), "total": "70.00",
            "payments": [{ "payment_method_id": method, "amount": "70.00" }]
        }),
        json!({
            "category_id": RENT, "payee_name": "Landlord", "document_type": "tax_bill",
            "description": "Rent", "expense_date": dates[3].to_string(),
            "due_date": past_due.to_string(), "total": "30.00", "payments": []
        }),
        json!({
            "category_id": UTILITIES, "supplier_id": power, "payee_name": "Acme Power",
            "document_type": "other", "external_reference": "FACT-101",
            "description": "February electricity", "expense_date": dates[4].to_string(),
            "due_date": (today + Duration::days(2)).to_string(),
            "total": "40.00", "payments": []
        }),
    ];
    for request in requests {
        let (status, _, created) = post_expense(&pool, &owner, request).await;
        assert_eq!(status, StatusCode::CREATED, "create list row: {created}");
        ids.push(created["id"].as_str().unwrap().to_string());
        doc_numbers.push(created["doc_number"].as_i64().unwrap());
    }

    let (status, _, page) = get_json(&pool, &manager, "/api/v1/expenses").await;
    assert_eq!(status, StatusCode::OK, "list: {page}");
    let items = page["items"].as_array().unwrap();
    let returned: Vec<&str> = items.iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(
        returned,
        vec![
            ids[4].as_str(),
            ids[3].as_str(),
            ids[2].as_str(),
            ids[1].as_str(),
            ids[0].as_str()
        ]
    );
    let first = &items[0];
    assert_eq!(first["category_name"], "Utilities");
    assert_eq!(first["supplier_name"], "Power Co");
    assert_eq!(first["status"], "pending");
    assert_eq!(first["is_overdue"], false);
    assert_eq!(first["paid_total"], "0.00");
    assert_eq!(first["outstanding_total"], "40.00");
    assert!(first.get("payments").is_none(), "list items omit payments");
    assert_eq!(page["has_more"], false);
    assert!(page["next_before_id"].is_null());

    let formatted = format!("EXP-{:06}", doc_numbers[0]);
    let (status, _, searched) =
        get_json(&pool, &owner, &format!("/api/v1/expenses?q={formatted}")).await;
    assert_eq!(status, StatusCode::OK, "search doc: {searched}");
    let found = searched["items"].as_array().unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["id"], ids[0]);

    let raw_doc = doc_numbers[4].to_string();
    let (status, _, searched) =
        get_json(&pool, &owner, &format!("/api/v1/expenses?q={raw_doc}")).await;
    assert_eq!(status, StatusCode::OK, "search raw doc: {searched}");
    assert!(
        searched["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == ids[4]),
        "raw doc_number must match its expense"
    );

    for (q, expected) in [
        ("energia".to_string(), vec![ids[1].as_str()]),
        (
            "Acme%20Power".to_string(),
            vec![ids[4].as_str(), ids[0].as_str()],
        ),
        ("Water%20Works".to_string(), vec![ids[1].as_str()]),
        ("FACT-100".to_string(), vec![ids[0].as_str()]),
        ("office".to_string(), vec![ids[0].as_str()]),
        (
            "Power%20Co".to_string(),
            vec![ids[4].as_str(), ids[0].as_str()],
        ),
    ] {
        let (status, _, searched) =
            get_json(&pool, &owner, &format!("/api/v1/expenses?q={q}")).await;
        assert_eq!(status, StatusCode::OK, "search {q}: {searched}");
        let got: Vec<&str> = searched["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_str().unwrap())
            .collect();
        assert_eq!(got, expected, "search {q}");
    }
    let (status, _, searched) = get_json(&pool, &owner, "/api/v1/expenses?q=%25").await;
    assert_eq!(status, StatusCode::OK);
    assert!(searched["items"].as_array().unwrap().is_empty());

    for (query, expected) in [
        (format!("category_id={RENT}"), vec![ids[3].as_str()]),
        (
            format!("supplier_id={power}"),
            vec![ids[4].as_str(), ids[0].as_str()],
        ),
        (format!("supplier_id={water}"), vec![ids[1].as_str()]),
        ("status=partial".to_string(), vec![ids[1].as_str()]),
        ("status=paid".to_string(), vec![ids[2].as_str()]),
        (
            "status=pending".to_string(),
            vec![ids[4].as_str(), ids[3].as_str(), ids[0].as_str()],
        ),
        (
            "overdue=true".to_string(),
            vec![ids[3].as_str(), ids[1].as_str()],
        ),
        (
            "overdue=false".to_string(),
            vec![ids[4].as_str(), ids[2].as_str(), ids[0].as_str()],
        ),
        (
            format!("date_from={}&date_to={}", dates[1], dates[3]),
            vec![ids[3].as_str(), ids[2].as_str(), ids[1].as_str()],
        ),
    ] {
        let (status, _, filtered) =
            get_json(&pool, &owner, &format!("/api/v1/expenses?{query}")).await;
        assert_eq!(status, StatusCode::OK, "filter {query}: {filtered}");
        let got: Vec<&str> = filtered["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_str().unwrap())
            .collect();
        assert_eq!(got, expected, "filter {query}");
    }

    let (status, content_type, _) = get_json(
        &pool,
        &owner,
        "/api/v1/expenses?date_from=2026-03-01&date_to=2026-02-01",
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(content_type.starts_with("application/problem+json"));

    let (status, _, zero) = get_json(&pool, &owner, "/api/v1/expenses?limit=0").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(zero["items"].as_array().unwrap().len(), 1);
    assert_eq!(zero["has_more"], true);
    let (status, _, high) = get_json(&pool, &owner, "/api/v1/expenses?limit=1000").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(high["items"].as_array().unwrap().len(), 5);
    assert_eq!(high["has_more"], false);

    let mut seen = Vec::new();
    let mut before: Option<String> = None;
    let mut rounds = 0;
    loop {
        let uri = match &before {
            Some(id) => format!("/api/v1/expenses?limit=2&before_id={id}"),
            None => "/api/v1/expenses?limit=2".to_string(),
        };
        let (status, _, cursor_page) = get_json(&pool, &owner, &uri).await;
        assert_eq!(status, StatusCode::OK, "page {rounds}: {cursor_page}");
        let page_items = cursor_page["items"].as_array().unwrap();
        assert!(page_items.len() <= 2);
        for item in page_items {
            seen.push(item["id"].as_str().unwrap().to_string());
        }
        rounds += 1;
        if cursor_page["has_more"] == true {
            let next = cursor_page["next_before_id"]
                .as_str()
                .expect("has_more requires next_before_id")
                .to_string();
            assert_eq!(page_items.len(), 2, "a non-final page must be full");
            before = Some(next);
        } else {
            assert!(cursor_page["next_before_id"].is_null());
            assert_eq!(page_items.len(), 1, "final page holds the 5th row");
            break;
        }
        assert!(rounds < 10, "pagination must terminate");
    }
    assert_eq!(seen, ids.iter().rev().cloned().collect::<Vec<_>>());
    assert_eq!(rounds, 3);

    let (status, content_type, body) = get_json(
        &pool,
        &owner,
        &format!("/api/v1/expenses?before_id={}", Uuid::now_v7()),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown cursor: {body}"
    );
    assert!(content_type.starts_with("application/problem+json"));

    let expense_id = Uuid::parse_str(&ids[0]).unwrap();
    let accrual_entry_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM journal_entries WHERE expense_id = $1 AND entry_type = 'expense'",
    )
    .bind(expense_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let owner_id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE username = 'owner'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: accrual_entry_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("Void in list test"),
            created_by: owner_id,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let (status, _, voided) = get_json(&pool, &owner, "/api/v1/expenses?status=voided").await;
    assert_eq!(status, StatusCode::OK, "voided filter: {voided}");
    let items = voided["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], ids[0]);
    assert_eq!(items[0]["status"], "voided");
    assert_eq!(items[0]["is_voided"], true);
}

#[sqlx::test]
async fn patch_expense_metadata_semantics(pool: PgPool) {
    let (owner, manager) = owner_and_manager(&pool).await;
    let (status, _, created) =
        post_expense(&pool, &owner, payload(UTILITIES, "100.00", vec![])).await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["due_date"], "2026-02-20");

    let (status, content_type, _) = patch_json(
        &pool,
        &manager,
        &format!("/api/v1/expenses/{id}"),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(content_type.starts_with("application/problem+json"));

    let (status, _, _) = patch_json(
        &pool,
        &manager,
        &format!("/api/v1/expenses/{id}"),
        json!({ "due_date": "2026-02-09" }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    for body in [
        json!({ "external_reference": "REF\u{200B}" }),
        json!({ "note": "bad\u{0007}note" }),
        json!({ "note": "bad\u{2060}note" }),
        json!({ "note": "bad\u{2028}note" }),
        json!({ "note": "bad\u{2029}note" }),
        json!({ "external_reference": "r".repeat(121) }),
        json!({ "note": "n".repeat(501) }),
    ] {
        let (status, _, response) = patch_json(
            &pool,
            &manager,
            &format!("/api/v1/expenses/{id}"),
            body.clone(),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid patch {body}: {response}"
        );
    }
    let (_, _, unchanged) = get_json(&pool, &owner, &format!("/api/v1/expenses/{id}")).await;
    assert_eq!(unchanged["note"], "Main office");
    assert_eq!(unchanged["external_reference"], "INV-100");
    assert_eq!(unchanged["due_date"], "2026-02-20");

    let (status, _, _) = patch_json(
        &pool,
        &manager,
        &format!("/api/v1/expenses/{id}"),
        json!({ "note": "  Updated note  " }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, _, detail) = get_json(&pool, &owner, &format!("/api/v1/expenses/{id}")).await;
    assert_eq!(detail["note"], "Updated note");
    assert_eq!(detail["external_reference"], "INV-100");
    assert_eq!(detail["due_date"], "2026-02-20");

    let (status, _, _) = patch_json(
        &pool,
        &owner,
        &format!("/api/v1/expenses/{id}"),
        json!({ "due_date": null, "external_reference": null, "note": null }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, _, detail) = get_json(&pool, &owner, &format!("/api/v1/expenses/{id}")).await;
    assert!(detail["due_date"].is_null());
    assert!(detail["external_reference"].is_null());
    assert!(detail["note"].is_null());

    let (status, _, _) = patch_json(
        &pool,
        &owner,
        &format!("/api/v1/expenses/{id}"),
        json!({ "due_date": "2026-03-01", "external_reference": "  REF-9  ", "note": "   " }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, _, detail) = get_json(&pool, &owner, &format!("/api/v1/expenses/{id}")).await;
    assert_eq!(detail["due_date"], "2026-03-01");
    assert_eq!(detail["external_reference"], "REF-9");
    assert!(detail["note"].is_null());

    let (status, _, _) = patch_json(
        &pool,
        &owner,
        &format!("/api/v1/expenses/{}", Uuid::now_v7()),
        json!({ "note": "x" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let expense_id = Uuid::parse_str(&id).unwrap();
    let accrual_entry_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM journal_entries WHERE expense_id = $1 AND entry_type = 'expense'",
    )
    .bind(expense_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let owner_id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE username = 'owner'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: accrual_entry_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("Voided in test"),
            created_by: owner_id,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let (_, _, voided) = get_json(&pool, &owner, &format!("/api/v1/expenses/{id}")).await;
    assert_eq!(voided["status"], "voided");
    assert_eq!(voided["is_voided"], true);
    assert_eq!(voided["outstanding_total"], "0.00");

    let (status, content_type, _) = patch_json(
        &pool,
        &owner,
        &format!("/api/v1/expenses/{id}"),
        json!({ "note": "Should fail" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(content_type.starts_with("application/problem+json"));
    let stored_note: Option<String> = sqlx::query_scalar("SELECT note FROM expenses WHERE id = $1")
        .bind(expense_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        stored_note.is_none(),
        "voided edit must leave note untouched"
    );
}

#[sqlx::test]
async fn create_enforces_text_length_and_tender_count_bounds(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let wallet = create_wallet(&pool, &owner, "Cashbox").await;
    let method = create_method(&pool, &owner, "Cash", wallet).await;
    let before = write_counts(&pool).await;

    let mut request = payload(UTILITIES, "100.00", vec![]);
    request["payee_name"] = json!("p".repeat(201));
    let (status, ct, body) = post_expense(&pool, &owner, request).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "overlong payee: {body}"
    );
    assert!(ct.starts_with("application/problem+json"));

    let mut request = payload(UTILITIES, "100.00", vec![]);
    request["description"] = json!("d".repeat(501));
    let (status, ct, body) = post_expense(&pool, &owner, request).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "overlong description: {body}"
    );
    assert!(ct.starts_with("application/problem+json"));

    let tenders: Vec<Value> = (0..21)
        .map(|_| json!({ "payment_method_id": method, "amount": "0.01" }))
        .collect();
    let request = payload(UTILITIES, "100.00", tenders);
    let (status, ct, body) = post_expense(&pool, &owner, request).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "too many tenders: {body}"
    );
    assert!(ct.starts_with("application/problem+json"));
    assert_eq!(write_counts(&pool).await, before);

    let mut request = payload(UTILITIES, "100.00", vec![]);
    request["payee_name"] = json!("p".repeat(200));
    request["description"] = json!("d".repeat(500));
    let (status, _, created) = post_expense(&pool, &owner, request).await;
    assert_eq!(status, StatusCode::CREATED, "exact bounds: {created}");

    let unknown = Uuid::now_v7().to_string();
    let (status, _, problem) =
        post_expense(&pool, &owner, payload(&unknown, "100.00", vec![])).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["detail"], "the expense category was not found");
}

// --- T4a: deferred payments and owner-only void -------------------------

#[sqlx::test]
async fn expense_payment_and_void_endpoints_require_a_session(pool: PgPool) {
    let id = Uuid::now_v7();
    let requests = [
        (
            format!("/api/v1/expenses/{id}/payments"),
            json!({ "payments": [] }),
        ),
        (
            format!("/api/v1/expenses/{id}/void"),
            json!({ "reason": "Duplicate" }),
        ),
    ];
    for (uri, body) in requests {
        let (status, content_type, _) = send(&pool, "POST", &uri, None, Some(body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
        assert!(content_type.starts_with("application/problem+json"));
    }
}

#[sqlx::test]
async fn deferred_payment_lifecycle_rbac_and_idempotency(pool: PgPool) {
    let (owner, manager) = owner_and_manager(&pool).await;
    let cash_wallet = create_wallet(&pool, &owner, "Cashbox").await;
    let cash = create_method(&pool, &owner, "Cash", cash_wallet).await;
    let bank_wallet = create_wallet(&pool, &owner, "Bank").await;
    let transfer = create_method(&pool, &owner, "Transfer", bank_wallet).await;

    let mut create_body = payload(UTILITIES, "150.00", vec![]);
    create_body["idempotency_key"] = json!("expense-create-key-1");
    let (status, _, created) = post_expense(&pool, &owner, create_body.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    let expense_id = created["id"].as_str().unwrap().to_string();
    let payable_uri = format!("/api/v1/expenses/{expense_id}/payments");
    let void_uri = format!("/api/v1/expenses/{expense_id}/void");
    let accrual_entry_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM journal_entries WHERE expense_id = $1 AND entry_type = 'expense'",
    )
    .bind(Uuid::parse_str(&expense_id).unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();

    // Manager cannot void; zero reversal entries are written.
    let (status, content_type, _) = send(
        &pool,
        "POST",
        &void_uri,
        Some(&manager),
        Some(json!({ "reason": "Wrong document" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(content_type.starts_with("application/problem+json"));
    let reversals: i64 =
        sqlx::query_scalar("SELECT count(*) FROM journal_entries WHERE reverses_entry_id = $1")
            .bind(accrual_entry_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(reversals, 0);

    // Manager pays a partial amount split across two wallets.
    let partial_payload = json!({
        "payments": [
            {
                "payment_method_id": cash, "amount": "60.00",
                "reference_number": "  TRF-9  ", "note": "  first drawer  "
            },
            { "payment_method_id": transfer, "amount": "40.00" }
        ],
        "note": "  Partial payment  ",
        "idempotency_key": "  pay-key-1  "
    });
    let (status, _, paid) = send(
        &pool,
        "POST",
        &payable_uri,
        Some(&manager),
        Some(partial_payload.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "partial pay: {paid}");
    assert_eq!(paid["total"], "150.00");
    assert_eq!(paid["paid_total"], "100.00");
    assert_eq!(paid["outstanding_total"], "50.00");
    assert_eq!(paid["status"], "partial");
    assert_eq!(paid["is_voided"], false);
    assert_eq!(paid["payments"].as_array().unwrap().len(), 1);
    let first_payment = &paid["payments"][0];
    assert_eq!(first_payment["kind"], "expense_payment");
    assert_eq!(first_payment["direction"], "outflow");
    assert_eq!(first_payment["total"], "100.00");
    assert_eq!(first_payment["note"], "Partial payment");
    assert_eq!(first_payment["operator"]["display_name"], "manager");
    let tenders = first_payment["tenders"].as_array().unwrap();
    assert_eq!(tenders.len(), 2);
    assert_eq!(tenders[0]["amount"], "60.00");
    assert_eq!(tenders[0]["reference_number"], "TRF-9");
    assert_eq!(tenders[0]["note"], "first drawer");
    assert_eq!(tenders[1]["amount"], "40.00");
    let payment_id = first_payment["id"].as_str().unwrap().to_string();

    assert_eq!(wallet_balance(&pool, cash_wallet).await, "-60.00");
    assert_eq!(wallet_balance(&pool, bank_wallet).await, "-40.00");

    // Operational payment read exposes the expense link.
    let (status, _, payment_detail) =
        get_json(&pool, &owner, &format!("/api/v1/payments/{payment_id}")).await;
    assert_eq!(status, StatusCode::OK, "payment detail: {payment_detail}");
    assert_eq!(payment_detail["kind"], "expense_payment");
    assert_eq!(payment_detail["expense_id"], expense_id);

    // Global trial balance remains zero.
    let (status, _, trial) = get_json(&pool, &owner, "/api/v1/ledger/trial-balance").await;
    assert_eq!(status, StatusCode::OK, "trial balance: {trial}");
    assert_eq!(trial["is_balanced"], true);
    assert_eq!(trial["total_debit"], trial["total_credit"]);

    // Same key and identical normalized payload replays 200 with no new writes.
    let after_first = write_counts(&pool).await;
    let (status, _, replay) = send(
        &pool,
        "POST",
        &payable_uri,
        Some(&manager),
        Some(partial_payload.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["paid_total"], "100.00");
    assert_eq!(replay["payments"].as_array().unwrap().len(), 1);
    assert_eq!(write_counts(&pool).await, after_first);
    assert_eq!(wallet_balance(&pool, cash_wallet).await, "-60.00");

    // Same key with a different payload conflicts and writes nothing.
    let mut changed_payload = partial_payload.clone();
    changed_payload["note"] = json!("Changed note");
    let (status, content_type, _) = send(
        &pool,
        "POST",
        &payable_uri,
        Some(&manager),
        Some(changed_payload),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(write_counts(&pool).await, after_first);
    assert_eq!(wallet_balance(&pool, cash_wallet).await, "-60.00");

    // Overpayment beyond the remaining balance is rejected with zero writes.
    let overpay = json!({
        "payments": [{ "payment_method_id": cash, "amount": "50.01" }]
    });
    let (status, content_type, problem) =
        send(&pool, "POST", &payable_uri, Some(&manager), Some(overpay)).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "overpay: {problem}"
    );
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(
        problem["detail"],
        "the payment exceeds the expense's remaining balance"
    );
    assert_eq!(write_counts(&pool).await, after_first);
    assert_eq!(wallet_balance(&pool, cash_wallet).await, "-60.00");

    // Pay the remaining balance: expense reaches paid.
    let remaining = json!({
        "payments": [{ "payment_method_id": cash, "amount": "50.00" }]
    });
    let (status, _, settled) =
        send(&pool, "POST", &payable_uri, Some(&owner), Some(remaining)).await;
    assert_eq!(status, StatusCode::CREATED, "settle: {settled}");
    assert_eq!(settled["paid_total"], "150.00");
    assert_eq!(settled["outstanding_total"], "0.00");
    assert_eq!(settled["status"], "paid");
    assert_eq!(settled["payments"].as_array().unwrap().len(), 2);
    assert_eq!(wallet_balance(&pool, cash_wallet).await, "-110.00");
    let after_settled = write_counts(&pool).await;

    // Idempotent retry of the first payment still returns 200 even though the
    // expense is now fully paid.
    let (status, _, replay_paid) = send(
        &pool,
        "POST",
        &payable_uri,
        Some(&manager),
        Some(partial_payload),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "replay after paid: {replay_paid}");
    assert_eq!(replay_paid["status"], "paid");
    assert_eq!(replay_paid["paid_total"], "150.00");
    assert_eq!(replay_paid["payments"].as_array().unwrap().len(), 2);
    assert_eq!(write_counts(&pool).await, after_settled);

    // Replaying the original create key still matches the upfront (empty)
    // tenders even after deferred payments were recorded against the expense.
    let (status, _, replayed_create) = post_expense(&pool, &owner, create_body).await;
    assert_eq!(status, StatusCode::OK, "replay create: {replayed_create}");
    assert_eq!(replayed_create["id"], expense_id);
    assert_eq!(replayed_create["status"], "paid");
    assert_eq!(write_counts(&pool).await, after_settled);

    // Paying an already-paid expense without a matching idempotency key is 409.
    let (status, content_type, _) = send(
        &pool,
        "POST",
        &payable_uri,
        Some(&owner),
        Some(json!({ "payments": [{ "payment_method_id": cash, "amount": "1.00" }] })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(write_counts(&pool).await, after_settled);
}

#[sqlx::test]
async fn deferred_payment_validation_errors_and_unknown_expense(pool: PgPool) {
    let (owner, manager) = owner_and_manager(&pool).await;
    let wallet = create_wallet(&pool, &owner, "Cashbox").await;
    let method = create_method(&pool, &owner, "Cash", wallet).await;
    let inactive_method = create_method(&pool, &owner, "Old Card", wallet).await;
    let (s, _, _) = patch_json(
        &pool,
        &owner,
        &format!("/api/v1/payment-methods/{inactive_method}"),
        json!({ "is_active": false }),
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let inactive_wallet = create_wallet(&pool, &owner, "Closed Drawer").await;
    let inactive_wallet_method = create_method(&pool, &owner, "Closed Cash", inactive_wallet).await;
    let (s, _, _) = patch_json(
        &pool,
        &owner,
        &format!("/api/v1/wallets/{inactive_wallet}"),
        json!({ "is_active": false }),
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    let (status, _, created) =
        post_expense(&pool, &owner, payload(UTILITIES, "100.00", vec![])).await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    let id = created["id"].as_str().unwrap().to_string();
    let uri = format!("/api/v1/expenses/{id}/payments");
    let tender = |amount: &str| json!({ "payment_method_id": method, "amount": amount });
    let before = write_counts(&pool).await;

    async fn expect_status(
        pool: &PgPool,
        cookie: &str,
        uri: &str,
        body: Value,
        expected: StatusCode,
        label: &str,
    ) {
        let (status, content_type, response) =
            send(pool, "POST", uri, Some(cookie), Some(body)).await;
        assert_eq!(status, expected, "{label}: {response}");
        assert!(content_type.starts_with("application/problem+json"));
    }

    expect_status(
        &pool,
        &manager,
        &uri,
        json!({ "payments": [] }),
        StatusCode::UNPROCESSABLE_ENTITY,
        "empty tenders",
    )
    .await;
    let too_many: Vec<Value> = (0..21).map(|_| tender("0.01")).collect();
    expect_status(
        &pool,
        &manager,
        &uri,
        json!({ "payments": too_many }),
        StatusCode::UNPROCESSABLE_ENTITY,
        "too many tenders",
    )
    .await;
    for amount in ["0.00", "-1.00", "10.005", "1000000000000.00"] {
        expect_status(
            &pool,
            &manager,
            &uri,
            json!({ "payments": [tender(amount)] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid amount",
        )
        .await;
    }
    for bad in ["B\u{0007}d", "B\u{200B}d", "B\u{2028}d", "B\u{2029}d"] {
        let mut t = tender("10.00");
        t["reference_number"] = json!(bad);
        expect_status(
            &pool,
            &manager,
            &uri,
            json!({ "payments": [t.clone()] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad tender reference",
        )
        .await;
        let mut t = tender("10.00");
        t["note"] = json!(bad);
        expect_status(
            &pool,
            &manager,
            &uri,
            json!({ "payments": [t] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad tender note",
        )
        .await;
    }
    expect_status(
        &pool,
        &manager,
        &uri,
        json!({ "payments": [tender("10.00")], "note": "bad\u{200B}note" }),
        StatusCode::UNPROCESSABLE_ENTITY,
        "bad header note",
    )
    .await;
    expect_status(
        &pool,
        &manager,
        &uri,
        json!({ "payments": [tender("10.00")], "note": "n".repeat(501) }),
        StatusCode::UNPROCESSABLE_ENTITY,
        "overlong header note",
    )
    .await;
    for key in [json!("   "), json!("k".repeat(101))] {
        expect_status(
            &pool,
            &manager,
            &uri,
            json!({ "payments": [tender("10.00")], "idempotency_key": key }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid idempotency key",
        )
        .await;
    }
    for unavailable in [inactive_method, inactive_wallet_method, Uuid::now_v7()] {
        expect_status(
            &pool,
            &manager,
            &uri,
            json!({
                "payments": [{ "payment_method_id": unavailable, "amount": "10.00" }]
            }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "unavailable method",
        )
        .await;
    }
    expect_status(
        &pool,
        &manager,
        &uri,
        json!({ "payments": [tender("100.01")] }),
        StatusCode::UNPROCESSABLE_ENTITY,
        "overpayment",
    )
    .await;
    expect_status(
        &pool,
        &owner,
        &format!("/api/v1/expenses/{}/payments", Uuid::now_v7()),
        json!({ "payments": [tender("10.00")] }),
        StatusCode::NOT_FOUND,
        "unknown expense",
    )
    .await;
    assert_eq!(write_counts(&pool).await, before);
    assert_eq!(wallet_balance(&pool, wallet).await, "0.00");
}

#[sqlx::test]
async fn owner_void_lifecycle_replay_conflict_and_validation(pool: PgPool) {
    let (owner, manager) = owner_and_manager(&pool).await;
    let (status, _, created) =
        post_expense(&pool, &owner, payload(UTILITIES, "100.00", vec![])).await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    let id = created["id"].as_str().unwrap().to_string();
    let void_uri = format!("/api/v1/expenses/{id}/void");
    let expense_uuid = Uuid::parse_str(&id).unwrap();
    let accrual_entry_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM journal_entries WHERE expense_id = $1 AND entry_type = 'expense'",
    )
    .bind(expense_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(reversal_count(&pool, accrual_entry_id).await, 0);

    // Manager is forbidden; zero reversal entries.
    let (status, _, _) = send(
        &pool,
        "POST",
        &void_uri,
        Some(&manager),
        Some(json!({ "reason": "Duplicate invoice" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(reversal_count(&pool, accrual_entry_id).await, 0);

    // Validation rejects blank, overlong, and disallowed reason characters.
    let before_invalid = write_counts(&pool).await;
    for reason in [
        "".to_string(),
        "  \t\n ".to_string(),
        "r".repeat(501),
        "B\u{0007}d".to_string(),
        "B\u{200B}d".to_string(),
        "B\u{2028}d".to_string(),
        "B\u{2029}d".to_string(),
    ] {
        let (status, content_type, _) = send(
            &pool,
            "POST",
            &void_uri,
            Some(&owner),
            Some(json!({ "reason": reason })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "reason {reason:?}"
        );
        assert!(content_type.starts_with("application/problem+json"));
    }
    for key in [json!("   "), json!("k".repeat(101))] {
        let (status, _, _) = send(
            &pool,
            "POST",
            &void_uri,
            Some(&owner),
            Some(json!({ "reason": "Valid", "idempotency_key": key })),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(write_counts(&pool).await, before_invalid);
    assert_eq!(reversal_count(&pool, accrual_entry_id).await, 0);

    // Owner voids with a trimmed reason and idempotency key.
    let void_body =
        json!({ "reason": "  Duplicate invoice  ", "idempotency_key": "  void-key-1  " });
    let (status, _, voided) = send(
        &pool,
        "POST",
        &void_uri,
        Some(&owner),
        Some(void_body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "void: {voided}");
    assert_eq!(voided["id"], id);
    assert_eq!(voided["is_voided"], true);
    assert_eq!(voided["status"], "voided");
    assert_eq!(voided["paid_total"], "0.00");
    assert_eq!(voided["outstanding_total"], "0.00");
    assert_eq!(reversal_count(&pool, accrual_entry_id).await, 1);
    assert_eq!(write_counts(&pool).await, {
        let mut counts = before_invalid;
        counts.2 += 1;
        counts.3 += 2;
        counts
    });
    let reversal_note: String =
        sqlx::query_scalar("SELECT note FROM journal_entries WHERE reverses_entry_id = $1")
            .bind(accrual_entry_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(reversal_note, "Duplicate invoice");
    let reversal_totals: (String, String) = sqlx::query_as(
        "SELECT COALESCE(SUM(debit), 0)::text, COALESCE(SUM(credit), 0)::text
         FROM journal_lines jl JOIN journal_entries je ON je.id = jl.entry_id
         WHERE je.reverses_entry_id = $1",
    )
    .bind(accrual_entry_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(reversal_totals, ("100.00".into(), "100.00".into()));

    // Identical retry replays 200 without new writes.
    let after_void = write_counts(&pool).await;
    let (status, _, replay) = send(&pool, "POST", &void_uri, Some(&owner), Some(void_body)).await;
    assert_eq!(status, StatusCode::OK, "void replay: {replay}");
    assert_eq!(replay["status"], "voided");
    assert_eq!(write_counts(&pool).await, after_void);
    assert_eq!(reversal_count(&pool, accrual_entry_id).await, 1);

    // Same key, different reason conflicts with zero writes.
    let (status, content_type, _) = send(
        &pool,
        "POST",
        &void_uri,
        Some(&owner),
        Some(json!({ "reason": "Another reason", "idempotency_key": "void-key-1" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(write_counts(&pool).await, after_void);
    assert_eq!(reversal_count(&pool, accrual_entry_id).await, 1);

    // Voiding an already-voided expense without a matching key is 409.
    let (status, _, _) = send(
        &pool,
        "POST",
        &void_uri,
        Some(&owner),
        Some(json!({ "reason": "Duplicate invoice" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Voiding an expense with an active payment is rejected with zero writes.
    let (status, _, paid_expense) =
        post_expense(&pool, &owner, payload(UTILITIES, "50.00", vec![])).await;
    assert_eq!(status, StatusCode::CREATED);
    let paid_id = paid_expense["id"].as_str().unwrap();
    let wallet = create_wallet(&pool, &owner, "Cashbox").await;
    let method = create_method(&pool, &owner, "Cash", wallet).await;
    let (status, _, paid) = send(
        &pool,
        "POST",
        &format!("/api/v1/expenses/{paid_id}/payments"),
        Some(&owner),
        Some(json!({
            "payments": [{ "payment_method_id": method, "amount": "20.00" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "pay: {paid}");
    let paid_uuid = Uuid::parse_str(paid_id).unwrap();
    let paid_accrual: Uuid = sqlx::query_scalar(
        "SELECT id FROM journal_entries WHERE expense_id = $1 AND entry_type = 'expense'",
    )
    .bind(paid_uuid)
    .fetch_one(&pool)
    .await
    .unwrap();
    let before_blocked_void = write_counts(&pool).await;
    let (status, content_type, problem) = send(
        &pool,
        "POST",
        &format!("/api/v1/expenses/{paid_id}/void"),
        Some(&owner),
        Some(json!({ "reason": "Try to void paid expense" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "void with active payment: {problem}"
    );
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(
        problem["detail"],
        "cannot void an expense with active payments; reverse its payments first"
    );
    assert_eq!(write_counts(&pool).await, before_blocked_void);
    assert_eq!(reversal_count(&pool, paid_accrual).await, 0);
    let status_after: String =
        sqlx::query_scalar("SELECT status FROM ledger_expense_balances WHERE expense_id = $1")
            .bind(paid_uuid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status_after, "partial");

    // Paying a voided expense is 409.
    let (status, content_type, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/expenses/{id}/payments"),
        Some(&owner),
        Some(json!({
            "payments": [{ "payment_method_id": method, "amount": "1.00" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(write_counts(&pool).await, before_blocked_void);

    // Voiding an unknown expense is 404.
    let (status, content_type, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/expenses/{}/void", Uuid::now_v7()),
        Some(&owner),
        Some(json!({ "reason": "Unknown" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(content_type.starts_with("application/problem+json"));
}

#[sqlx::test]
async fn pay_expense_idempotent_replay_succeeds_after_method_and_wallet_deactivation(pool: PgPool) {
    let (owner, manager) = owner_and_manager(&pool).await;
    let cash_wallet = create_wallet(&pool, &owner, "Cashbox").await;
    let cash = create_method(&pool, &owner, "Cash", cash_wallet).await;
    let bank_wallet = create_wallet(&pool, &owner, "Bank").await;
    let transfer = create_method(&pool, &owner, "Transfer", bank_wallet).await;
    let (status, _, created) =
        post_expense(&pool, &owner, payload(UTILITIES, "100.00", vec![])).await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    let id = created["id"].as_str().unwrap().to_string();
    let uri = format!("/api/v1/expenses/{id}/payments");

    // Pay with the first method, then deactivate it.
    let method_payment = json!({
        "payments": [{ "payment_method_id": cash, "amount": "30.00" }],
        "idempotency_key": "pay-key-method"
    });
    let (status, _, paid) = send(
        &pool,
        "POST",
        &uri,
        Some(&manager),
        Some(method_payment.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "pay method: {paid}");
    assert_eq!(paid["paid_total"], "30.00");
    assert_eq!(paid["outstanding_total"], "70.00");
    let after_method = write_counts(&pool).await;
    let (status, _, _) = patch_json(
        &pool,
        &owner,
        &format!("/api/v1/payment-methods/{cash}"),
        json!({ "is_active": false }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Exact replay returns 200 and writes nothing; changed amount conflicts.
    let (status, _, replay) = send(&pool, "POST", &uri, Some(&manager), Some(method_payment)).await;
    assert_eq!(status, StatusCode::OK, "method replay: {replay}");
    assert_eq!(replay["paid_total"], "30.00");
    assert_eq!(replay["outstanding_total"], "70.00");
    assert_eq!(replay["payments"].as_array().unwrap().len(), 1);
    assert_eq!(write_counts(&pool).await, after_method);
    let changed = json!({
        "payments": [{ "payment_method_id": cash, "amount": "31.00" }],
        "idempotency_key": "pay-key-method"
    });
    let (status, content_type, _) = send(&pool, "POST", &uri, Some(&manager), Some(changed)).await;
    assert_eq!(status, StatusCode::CONFLICT, "method conflict");
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(write_counts(&pool).await, after_method);

    // Pay with a second method on another wallet, then deactivate that wallet.
    let wallet_payment = json!({
        "payments": [{ "payment_method_id": transfer, "amount": "20.00" }],
        "idempotency_key": "pay-key-wallet"
    });
    let (status, _, paid) = send(
        &pool,
        "POST",
        &uri,
        Some(&manager),
        Some(wallet_payment.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "pay wallet: {paid}");
    let after_wallet = write_counts(&pool).await;
    let (status, _, _) = patch_json(
        &pool,
        &owner,
        &format!("/api/v1/wallets/{bank_wallet}"),
        json!({ "is_active": false }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, replay) = send(&pool, "POST", &uri, Some(&manager), Some(wallet_payment)).await;
    assert_eq!(status, StatusCode::OK, "wallet replay: {replay}");
    assert_eq!(replay["payments"].as_array().unwrap().len(), 2);
    assert_eq!(write_counts(&pool).await, after_wallet);

    // A fresh payment on the deactivated wallet is still rejected with 422.
    let fresh = json!({
        "payments": [{ "payment_method_id": transfer, "amount": "5.00" }],
        "idempotency_key": "pay-key-fresh"
    });
    let (status, content_type, _) = send(&pool, "POST", &uri, Some(&manager), Some(fresh)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(write_counts(&pool).await, after_wallet);
}

// --- T4b: expense payment reversal, wallet drill-down, and read enrichment --

#[sqlx::test]
async fn reverse_upfront_expense_payment_restores_wallet_reopens_expense_and_unblocks_void(
    pool: PgPool,
) {
    let (owner, _) = owner_and_manager(&pool).await;
    let wallet = create_wallet(&pool, &owner, "Cashbox").await;
    let method = create_method(&pool, &owner, "Cash", wallet).await;
    let (status, _, seeded) = send(
        &pool,
        "POST",
        &format!("/api/v1/wallets/{wallet}/movements"),
        Some(&owner),
        Some(json!({ "kind": "adjustment_in", "amount": "500.00", "note": "Opening" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "seed wallet: {seeded}");

    let upfront = payload(
        UTILITIES,
        "200.00",
        vec![json!({ "payment_method_id": method, "amount": "200.00" })],
    );
    let (status, _, created) = post_expense(&pool, &owner, upfront).await;
    assert_eq!(status, StatusCode::CREATED, "create upfront: {created}");
    let expense_id = created["id"].as_str().unwrap().to_string();
    let doc_number = created["doc_number"].as_i64().unwrap();
    assert_eq!(created["status"], "paid");
    assert_eq!(created["paid_total"], "200.00");
    assert_eq!(created["outstanding_total"], "0.00");
    let payment_id = created["payments"][0]["id"].as_str().unwrap().to_string();
    let payment_doc_number = created["payments"][0]["doc_number"].as_i64().unwrap();
    assert_eq!(wallet_balance(&pool, wallet).await, "300.00");

    // Operational payment reads expose expense_id and expense_doc_number.
    let (status, _, detail) =
        get_json(&pool, &owner, &format!("/api/v1/payments/{payment_id}")).await;
    assert_eq!(status, StatusCode::OK, "payment detail: {detail}");
    assert_eq!(detail["kind"], "expense_payment");
    assert_eq!(detail["expense_id"], expense_id);
    assert_eq!(detail["expense_doc_number"], doc_number);
    let (status, _, list) = get_json(&pool, &owner, "/api/v1/payments?kind=expense_payment").await;
    assert_eq!(status, StatusCode::OK, "payment list: {list}");
    assert_eq!(list["items"][0]["expense_id"], expense_id);
    assert_eq!(list["items"][0]["expense_doc_number"], doc_number);

    // Wallet movements expose the expense kind with expense_id on both query branches.
    let (status, _, movements) = get_json(
        &pool,
        &owner,
        &format!("/api/v1/wallets/{wallet}/movements"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "movements: {movements}");
    let rows = movements.as_array().unwrap();
    assert_eq!(rows[0]["kind"], "expense");
    assert_eq!(rows[0]["expense_id"], expense_id);
    assert_eq!(rows[0]["payment_id"], payment_id);
    let expense_move_id = rows[0]["id"].as_str().unwrap().to_string();
    let (status, _, page2) = get_json(
        &pool,
        &owner,
        &format!("/api/v1/wallets/{wallet}/movements?limit=1&before_id={expense_move_id}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "movement page2: {page2}");
    let page2 = page2.as_array().unwrap();
    assert_eq!(page2.len(), 1);
    assert_eq!(page2[0]["kind"], "adjustment_in");
    assert!(page2[0]["expense_id"].is_null());

    // Void is blocked while the upfront payment is active.
    let void_uri = format!("/api/v1/expenses/{expense_id}/void");
    let (status, _, blocked) = send(
        &pool,
        "POST",
        &void_uri,
        Some(&owner),
        Some(json!({ "reason": "Wrong expense" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "void blocked: {blocked}");
    assert_eq!(
        blocked["detail"],
        "cannot void an expense with active payments; reverse its payments first"
    );

    // Reverse the upfront payment with idempotency support.
    let reverse_uri = format!("/api/v1/payments/{payment_id}/reverse");
    let rev_body = json!({
        "reason": "  Paid from wrong wallet  ",
        "idempotency_key": "rev-expense-1"
    });
    let (status, _, reversed) = send(
        &pool,
        "POST",
        &reverse_uri,
        Some(&owner),
        Some(rev_body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse: {reversed}");
    assert_eq!(reversed["kind"], "expense_payment");
    assert_eq!(reversed["is_reversed"], true);
    assert_eq!(reversed["reversal_reason"], "Paid from wrong wallet");
    assert_eq!(reversed["expense_id"], expense_id);
    assert_eq!(reversed["expense_doc_number"], doc_number);
    let reversal_entry_id = reversed["reversal_entry_id"].as_str().unwrap().to_string();

    // Expense balance reopens and the payment is marked reversed in expense detail.
    let (status, _, reopened) =
        get_json(&pool, &owner, &format!("/api/v1/expenses/{expense_id}")).await;
    assert_eq!(status, StatusCode::OK, "reopened: {reopened}");
    assert_eq!(reopened["status"], "pending");
    assert_eq!(reopened["paid_total"], "0.00");
    assert_eq!(reopened["outstanding_total"], "200.00");
    assert_eq!(reopened["is_voided"], false);
    assert_eq!(reopened["payments"][0]["is_reversed"], true);
    assert_eq!(
        reopened["payments"][0]["reversal_reason"],
        "Paid from wrong wallet"
    );
    assert_eq!(wallet_balance(&pool, wallet).await, "500.00");

    // Wallet movements show reversal_in with expense_id and keyset paging works.
    let (status, _, movements) = get_json(
        &pool,
        &owner,
        &format!("/api/v1/wallets/{wallet}/movements"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reversed movements: {movements}");
    let rows = movements.as_array().unwrap();
    assert_eq!(rows[0]["kind"], "reversal_in");
    assert_eq!(rows[0]["amount"], "200.00");
    assert_eq!(rows[0]["signed_amount"], "200.00");
    assert_eq!(rows[0]["expense_id"], expense_id);
    assert_eq!(rows[0]["payment_id"], payment_id);
    assert_eq!(rows[0]["payment_doc_number"], payment_doc_number);
    let newest_id = rows[0]["id"].as_str().unwrap().to_string();
    let (status, _, page2) = get_json(
        &pool,
        &owner,
        &format!("/api/v1/wallets/{wallet}/movements?limit=1&before_id={newest_id}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reversed page2: {page2}");
    let page2 = page2.as_array().unwrap();
    assert_eq!(page2.len(), 1);
    assert_eq!(page2[0]["kind"], "expense");
    assert_eq!(page2[0]["expense_id"], expense_id);
    assert_eq!(page2[0]["payment_id"], payment_id);

    // Idempotent replay, payload mismatch, and duplicate reversal contracts.
    let (status, _, replay) = send(&pool, "POST", &reverse_uri, Some(&owner), Some(rev_body)).await;
    assert_eq!(status, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["reversal_entry_id"], reversal_entry_id);
    let before_conflicts = write_counts(&pool).await;
    let (status, _, _) = send(
        &pool,
        "POST",
        &reverse_uri,
        Some(&owner),
        Some(json!({
            "reason": "Different reason",
            "idempotency_key": "rev-expense-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _, _) = send(
        &pool,
        "POST",
        &reverse_uri,
        Some(&owner),
        Some(json!({ "reason": "Paid from wrong wallet" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(write_counts(&pool).await, before_conflicts);

    // Once every active payment is reversed, the owner can void the expense.
    let (status, _, voided) = send(
        &pool,
        "POST",
        &void_uri,
        Some(&owner),
        Some(json!({ "reason": "Wrong expense" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "void after reversal: {voided}");
    assert_eq!(voided["status"], "voided");
    assert_eq!(voided["is_voided"], true);

    let (status, _, trial) = get_json(&pool, &owner, "/api/v1/ledger/trial-balance").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(trial["is_balanced"], true);
}

#[sqlx::test]
async fn reverse_deferred_expense_payments_reopens_balances_and_unblocks_void(pool: PgPool) {
    let (owner, manager) = owner_and_manager(&pool).await;
    let wallet = create_wallet(&pool, &owner, "Cashbox").await;
    let method = create_method(&pool, &owner, "Cash", wallet).await;
    let (status, _, created) =
        post_expense(&pool, &owner, payload(UTILITIES, "150.00", vec![])).await;
    assert_eq!(status, StatusCode::CREATED, "create deferred: {created}");
    let expense_id = created["id"].as_str().unwrap().to_string();
    let doc_number = created["doc_number"].as_i64().unwrap();
    assert_eq!(created["status"], "pending");
    let pay_uri = format!("/api/v1/expenses/{expense_id}/payments");

    let (status, _, first_paid) = send(
        &pool,
        "POST",
        &pay_uri,
        Some(&manager),
        Some(json!({
            "payments": [{ "payment_method_id": method, "amount": "50.00" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "pay 50: {first_paid}");
    assert_eq!(first_paid["status"], "partial");
    assert_eq!(first_paid["paid_total"], "50.00");
    let payment1_id = first_paid["payments"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (status, _, second_paid) = send(
        &pool,
        "POST",
        &pay_uri,
        Some(&owner),
        Some(json!({
            "payments": [{ "payment_method_id": method, "amount": "100.00" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "pay 100: {second_paid}");
    assert_eq!(second_paid["status"], "paid");
    assert_eq!(second_paid["paid_total"], "150.00");
    let payment2_id = second_paid["payments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|payment| payment["total"].as_str() == Some("100.00"))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(wallet_balance(&pool, wallet).await, "-150.00");

    let void_uri = format!("/api/v1/expenses/{expense_id}/void");
    let (status, _, blocked) = send(
        &pool,
        "POST",
        &void_uri,
        Some(&owner),
        Some(json!({ "reason": "Wrong expense" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "void blocked: {blocked}");

    // Manager reverses the second payment; replay/mismatch/duplicate contracts hold.
    let rev2_uri = format!("/api/v1/payments/{payment2_id}/reverse");
    let rev2_body = json!({
        "reason": "Second payment bounced",
        "idempotency_key": "rev-deferred-2"
    });
    let (status, _, rev2) = send(
        &pool,
        "POST",
        &rev2_uri,
        Some(&manager),
        Some(rev2_body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse second: {rev2}");
    assert_eq!(rev2["is_reversed"], true);
    assert_eq!(rev2["reversal_reason"], "Second payment bounced");
    assert_eq!(rev2["expense_id"], expense_id);
    assert_eq!(rev2["expense_doc_number"], doc_number);
    let rev2_entry_id = rev2["reversal_entry_id"].as_str().unwrap().to_string();
    let (status, _, replay) = send(&pool, "POST", &rev2_uri, Some(&manager), Some(rev2_body)).await;
    assert_eq!(status, StatusCode::OK, "replay second: {replay}");
    assert_eq!(replay["reversal_entry_id"], rev2_entry_id);
    let before_conflicts = write_counts(&pool).await;
    let (status, _, _) = send(
        &pool,
        "POST",
        &rev2_uri,
        Some(&manager),
        Some(json!({
            "reason": "Different reason",
            "idempotency_key": "rev-deferred-2"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _, _) = send(
        &pool,
        "POST",
        &rev2_uri,
        Some(&manager),
        Some(json!({ "reason": "Second payment bounced" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(write_counts(&pool).await, before_conflicts);

    let (status, _, partial_again) =
        get_json(&pool, &owner, &format!("/api/v1/expenses/{expense_id}")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "partial after first reverse: {partial_again}"
    );
    assert_eq!(partial_again["status"], "partial");
    assert_eq!(partial_again["paid_total"], "50.00");
    assert_eq!(partial_again["outstanding_total"], "100.00");
    let payments = partial_again["payments"].as_array().unwrap();
    let payment2 = payments
        .iter()
        .find(|payment| payment["id"].as_str() == Some(payment2_id.as_str()))
        .unwrap();
    assert_eq!(payment2["is_reversed"], true);
    assert_eq!(payment2["reversal_reason"], "Second payment bounced");
    let payment1 = payments
        .iter()
        .find(|payment| payment["id"].as_str() == Some(payment1_id.as_str()))
        .unwrap();
    assert_eq!(payment1["is_reversed"], false);
    assert_eq!(wallet_balance(&pool, wallet).await, "-50.00");

    // Owner reverses the first payment; the expense returns to pending.
    let rev1_uri = format!("/api/v1/payments/{payment1_id}/reverse");
    let (status, _, rev1) = send(
        &pool,
        "POST",
        &rev1_uri,
        Some(&owner),
        Some(json!({ "reason": "First payment bounced" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse first: {rev1}");
    assert_eq!(rev1["is_reversed"], true);
    let (status, _, pending_again) =
        get_json(&pool, &owner, &format!("/api/v1/expenses/{expense_id}")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "pending after reverses: {pending_again}"
    );
    assert_eq!(pending_again["status"], "pending");
    assert_eq!(pending_again["paid_total"], "0.00");
    assert_eq!(pending_again["outstanding_total"], "150.00");
    for payment in pending_again["payments"].as_array().unwrap() {
        assert_eq!(payment["is_reversed"], true);
    }
    assert_eq!(wallet_balance(&pool, wallet).await, "0.00");

    // Operational payment list enriches both payments with expense_id and doc number.
    let (status, _, list) = get_json(&pool, &owner, "/api/v1/payments?kind=expense_payment").await;
    assert_eq!(status, StatusCode::OK, "payment list: {list}");
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    for item in items {
        assert_eq!(item["expense_id"], expense_id);
        assert_eq!(item["expense_doc_number"], doc_number);
        assert_eq!(item["is_reversed"], true);
    }

    // Wallet movements: two reversal_in rows then two expense rows via keyset paging.
    let (status, _, page1) = get_json(
        &pool,
        &owner,
        &format!("/api/v1/wallets/{wallet}/movements?limit=2"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "movement page1: {page1}");
    let page1 = page1.as_array().unwrap();
    assert_eq!(page1.len(), 2);
    for movement in page1 {
        assert_eq!(movement["kind"], "reversal_in");
        assert_eq!(movement["expense_id"], expense_id);
    }
    assert_eq!(page1[0]["payment_id"], payment1_id);
    assert_eq!(page1[1]["payment_id"], payment2_id);
    let last_page1_id = page1[1]["id"].as_str().unwrap();
    let (status, _, page2) = get_json(
        &pool,
        &owner,
        &format!("/api/v1/wallets/{wallet}/movements?limit=2&before_id={last_page1_id}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "movement page2: {page2}");
    let page2 = page2.as_array().unwrap();
    assert_eq!(page2.len(), 2);
    for movement in page2 {
        assert_eq!(movement["kind"], "expense");
        assert_eq!(movement["expense_id"], expense_id);
    }

    // All active payments are now reversed, so owner void succeeds.
    let (status, _, voided) = send(
        &pool,
        "POST",
        &void_uri,
        Some(&owner),
        Some(json!({ "reason": "Wrong expense" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "void after reverses: {voided}");
    assert_eq!(voided["status"], "voided");
    assert_eq!(voided["is_voided"], true);
}
