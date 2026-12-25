//! Expenses create/detail API integration tests (S1, S3, S4, S7).

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use common::{app, seed_user_with_password};
use organox::auth::model::Role;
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
        ("GET", format!("/api/v1/expenses/{id}"), None),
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
