//! Expenses create/detail API integration tests (S1, S3, S4, S7).

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, NaiveDate, Utc};
use common::{app, seed_user_with_password};
use organox::auth::model::Role;
use organox::catalog::model::ProductKind;
use organox::catalog::service::{self as catalog, CreateProductInput};
use organox::ledger::{self, NewReversal};
use organox::purchase_returns::model::{ReturnLine, SurplusMode};
use organox::purchase_returns::service::{
    self as purchase_returns, CreatePurchaseReturnInput, ReversePurchaseReturnInput,
};
use organox::purchases::service as purchases;
use organox::suppliers::service::{self as suppliers, CreateSupplierInput};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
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

async fn owner_identity_and_manager(pool: &PgPool) -> (Uuid, String, String) {
    let (owner_id, owner_pw) = seed_user_with_password(pool, "owner", Role::Owner).await;
    let (_, manager_pw) = seed_user_with_password(pool, "manager", Role::Manager).await;
    let owner = login_cookie(pool, "owner", &owner_pw).await;
    let manager = login_cookie(pool, "manager", &manager_pw).await;
    (owner_id, owner, manager)
}

fn summary_expense_body(
    category_id: &str,
    total: &str,
    expense_date: &str,
    due_date: Option<&str>,
    payments: Vec<Value>,
) -> Value {
    json!({
        "category_id": category_id,
        "supplier_id": null,
        "payee_name": "Summary Vendor",
        "document_type": "invoice",
        "external_reference": null,
        "description": "Summary fixture",
        "note": null,
        "expense_date": expense_date,
        "due_date": due_date,
        "total": total,
        "idempotency_key": null,
        "payments": payments,
    })
}

async fn post_expense_created(pool: &PgPool, cookie: &str, body: Value) -> Value {
    let (status, _, created) = post_expense(pool, cookie, body).await;
    assert_eq!(status, StatusCode::CREATED, "create expense: {created}");
    created
}

fn expense_id(created: &Value) -> Uuid {
    Uuid::parse_str(created["id"].as_str().expect("expense id")).unwrap()
}

async fn seed_product(pool: &PgPool, name: &str) -> Uuid {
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

async fn seed_purchase_supplier(pool: &PgPool, name: &str) -> Uuid {
    suppliers::create_supplier(
        pool,
        CreateSupplierInput {
            name: name.to_string(),
            tax_id: None,
            email: None,
            phone: None,
            credit_limit: None,
            payment_term_days: None,
        },
    )
    .await
    .expect("supplier")
}

async fn complete_purchase_on(
    pool: &PgPool,
    actor: Uuid,
    supplier_id: Uuid,
    product_id: Uuid,
    quantity: Decimal,
    unit_cost: Decimal,
    purchase_date: NaiveDate,
) -> Uuid {
    let (draft_id, _) = purchases::open_draft(pool, actor).await.expect("draft");
    purchases::set_supplier(pool, draft_id, Some(supplier_id))
        .await
        .expect("set supplier");
    purchases::add_item(pool, draft_id, product_id, quantity, unit_cost)
        .await
        .expect("add item");
    let total = quantity * unit_cost;
    purchases::complete_with_date(pool, draft_id, actor, &[], total, None, Some(purchase_date))
        .await
        .expect("complete purchase");
    draft_id
}

async fn open_purchase_draft_with_item(
    pool: &PgPool,
    actor: Uuid,
    supplier_id: Uuid,
    product_id: Uuid,
) -> Uuid {
    let (draft_id, _) = purchases::open_draft(pool, actor).await.expect("draft");
    purchases::set_supplier(pool, draft_id, Some(supplier_id))
        .await
        .expect("set supplier");
    purchases::add_item(pool, draft_id, product_id, dec!(2), dec!(10.00))
        .await
        .expect("add item");
    draft_id
}

async fn create_purchase_return(
    pool: &PgPool,
    actor: Uuid,
    purchase_id: Uuid,
    product_id: Uuid,
    quantity: Decimal,
) -> Uuid {
    let created = purchase_returns::create(
        pool,
        CreatePurchaseReturnInput {
            purchase_id,
            actor,
            reason: "Summary fixture return",
            lines: &[ReturnLine {
                product_id,
                quantity,
            }],
            surplus_mode: SurplusMode::SupplierCredit,
            idempotency_key: None,
        },
    )
    .await
    .expect("purchase return");
    created.detail.ret.id
}

fn find_category_row<'a>(summary: &'a Value, category_name: &str) -> &'a Value {
    summary["by_category"]
        .as_array()
        .expect("by_category array")
        .iter()
        .find(|row| row["category_name"] == category_name)
        .unwrap_or_else(|| panic!("missing category row {category_name}: {summary}"))
}

async fn seed_payroll_profile(pool: &PgPool, cookie: &str, username: &str) -> Uuid {
    let (user_id, _) = seed_user_with_password(pool, username, Role::Manager).await;
    create_resource(
        pool,
        cookie,
        "/api/v1/payroll/profiles",
        json!({
            "user_id": user_id,
            "pay_frequency": "monthly",
            "base_salary": "1000.00",
        }),
    )
    .await
}

async fn post_payroll_settlement(pool: &PgPool, cookie: &str, body: Value) -> Value {
    let (status, _, created) = send(
        pool,
        "POST",
        "/api/v1/payroll/settlements",
        Some(cookie),
        Some(body),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create settlement: {created}");
    created
}

fn payroll_settlement_body(
    profile_id: Uuid,
    settlement_date: &str,
    due_date: Option<&str>,
    base_amount: &str,
) -> Value {
    json!({
        "payroll_profile_id": profile_id,
        "period_start": settlement_date,
        "period_end": settlement_date,
        "settlement_date": settlement_date,
        "due_date": due_date,
        "base_amount": base_amount,
        "apply_advances": false,
    })
}

async fn post_payroll_advance(
    pool: &PgPool,
    cookie: &str,
    profile_id: Uuid,
    method_id: Uuid,
    amount: &str,
) -> Value {
    let (status, _, created) = send(
        pool,
        "POST",
        &format!("/api/v1/payroll/profiles/{profile_id}/payments"),
        Some(cookie),
        Some(json!({
            "tenders": [{ "payment_method_id": method_id, "amount": amount }],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "advance: {created}");
    created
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

// --- T5: Consolidated Outflows Summary (S6, S7) ------------------------

#[sqlx::test]
async fn expenses_summary_is_owner_only_and_does_not_collide_with_expense_detail_route(
    pool: PgPool,
) {
    let (owner, manager) = owner_and_manager(&pool).await;
    let uri = "/api/v1/expenses/summary";

    let (status, content_type, _) = send(&pool, "GET", uri, None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(content_type.starts_with("application/problem+json"));

    let (status, content_type, _) = send(&pool, "GET", uri, Some(&manager), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(content_type.starts_with("application/problem+json"));

    let (status, content_type, summary) = send(&pool, "GET", uri, Some(&owner), None).await;
    assert_eq!(status, StatusCode::OK, "owner summary: {summary}");
    assert!(content_type.starts_with("application/json"));
    assert_eq!(summary["by_category"], json!([]));

    // Creating and reading /expenses/{id} still routes through the by-id handler.
    let created = post_expense_created(&pool, &owner, payload(UTILITIES, "10.00", vec![])).await;
    let id = expense_id(&created);
    let (status, _, detail) = get_json(&pool, &owner, &format!("/api/v1/expenses/{id}")).await;
    assert_eq!(status, StatusCode::OK, "detail: {detail}");
    assert_eq!(detail["id"], id.to_string());
}

#[sqlx::test]
async fn expenses_summary_empty_database_and_empty_range_return_zeroes(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;

    for (uri, expected_from, expected_to) in [
        ("/api/v1/expenses/summary", Value::Null, Value::Null),
        (
            "/api/v1/expenses/summary?date_from=2030-01-01&date_to=2030-12-31",
            json!("2030-01-01"),
            json!("2030-12-31"),
        ),
    ] {
        let (status, _, summary) = get_json(&pool, &owner, uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {summary}");
        assert_eq!(summary["date_from"], expected_from);
        assert_eq!(summary["date_to"], expected_to);
        assert_eq!(
            summary["operating_expenses"],
            json!({
                "expense_count": 0,
                "accrued_total": "0.00",
                "paid_total": "0.00",
                "pending_total": "0.00",
                "overdue_total": "0.00",
                "overdue_count": 0,
            })
        );
        assert_eq!(summary["by_category"], json!([]));
        assert_eq!(
            summary["merchandise_purchases"],
            json!({
                "purchase_count": 0,
                "gross_total": "0.00",
                "returns_total": "0.00",
                "net_total": "0.00",
            })
        );
        assert_eq!(
            summary["payroll"],
            json!({
                "settlement_count": 0,
                "accrued_total": "0.00",
                "paid_total": "0.00",
                "pending_total": "0.00",
                "overdue_total": "0.00",
                "overdue_count": 0,
                "unallocated_advances_total": "0.00",
            })
        );
        assert_eq!(
            summary["consolidated"],
            json!({
                "operating_expenses_total": "0.00",
                "merchandise_purchases_net_total": "0.00",
                "payroll_total": "0.00",
                "total_outflows": "0.00",
            })
        );
    }
}

#[sqlx::test]
async fn expenses_summary_rejects_inverted_date_range(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let (status, content_type, problem) = get_json(
        &pool,
        &owner,
        "/api/v1/expenses/summary?date_from=2026-05-01&date_to=2026-04-30",
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(problem["detail"], "date_from cannot be after date_to");
}

#[sqlx::test]
async fn expenses_summary_aggregates_operating_expenses_by_category(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let wallet = create_wallet(&pool, &owner, "Summary Cashbox").await;
    let method = create_method(&pool, &owner, "Summary Cash", wallet).await;

    let high = create_category(&pool, &owner, "High").await;
    let alpha = create_category(&pool, &owner, "Alpha").await;
    let beta = create_category(&pool, &owner, "Beta").await;
    let old = create_category(&pool, &owner, "Old Supplies").await;
    let void_only = create_category(&pool, &owner, "Void Only").await;

    let today = organox::settings::repository::business_today(&pool)
        .await
        .unwrap();
    let fmt = |date: NaiveDate| date.format("%Y-%m-%d").to_string();
    let expense_date = fmt(today - Duration::days(30));
    let past_due = fmt(today - Duration::days(10));
    let future_due = fmt(today + Duration::days(10));

    // Paid immediately: 100.00 accrued, 100.00 paid, nothing pending.
    let paid = post_expense_created(
        &pool,
        &owner,
        summary_expense_body(
            &high.to_string(),
            "100.00",
            &expense_date,
            None,
            vec![json!({ "payment_method_id": method, "amount": "100.00" })],
        ),
    )
    .await;
    assert_eq!(paid["status"], "paid");

    // Partially paid and past due: 200.00 accrued, 50.00 paid, 150.00 overdue.
    let partial = post_expense_created(
        &pool,
        &owner,
        summary_expense_body(
            &high.to_string(),
            "200.00",
            &expense_date,
            Some(&past_due),
            vec![json!({ "payment_method_id": method, "amount": "50.00" })],
        ),
    )
    .await;
    assert_eq!(partial["status"], "partial");

    // Voided in High: must not affect any High total or count.
    let voided_high = post_expense_created(
        &pool,
        &owner,
        summary_expense_body(
            &high.to_string(),
            "500.00",
            &expense_date,
            Some(&future_due),
            vec![],
        ),
    )
    .await;
    let (status, _, voided) = send(
        &pool,
        "POST",
        &format!("/api/v1/expenses/{}/void", expense_id(&voided_high)),
        Some(&owner),
        Some(json!({ "reason": "Duplicate fixture" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "void High: {voided}");

    // Pending with a future due date: pending, not overdue.
    post_expense_created(
        &pool,
        &owner,
        summary_expense_body(
            &alpha.to_string(),
            "100.00",
            &expense_date,
            Some(&future_due),
            vec![],
        ),
    )
    .await;

    // Pending with a reversed payment: reopened balance is 100.00 pending / 0 paid.
    let reversed_expense = post_expense_created(
        &pool,
        &owner,
        summary_expense_body(
            &beta.to_string(),
            "100.00",
            &expense_date,
            Some(&future_due),
            vec![],
        ),
    )
    .await;
    let reversed_expense_id = expense_id(&reversed_expense);
    let (status, _, paid_once) = send(
        &pool,
        "POST",
        &format!("/api/v1/expenses/{reversed_expense_id}/payments"),
        Some(&owner),
        Some(json!({
            "payments": [{ "payment_method_id": method, "amount": "40.00" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "pay Beta: {paid_once}");
    let payment_id = paid_once["payments"][0]["id"].as_str().unwrap();
    let (status, _, reversed) = send(
        &pool,
        "POST",
        &format!("/api/v1/payments/{payment_id}/reverse"),
        Some(&owner),
        Some(json!({ "reason": "Bounced payment" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse Beta payment: {reversed}");

    // Historical expense in a category deactivated afterwards stays visible.
    post_expense_created(
        &pool,
        &owner,
        summary_expense_body(
            &old.to_string(),
            "60.00",
            &expense_date,
            Some(&future_due),
            vec![],
        ),
    )
    .await;
    let (status, _, deactivated) = patch_json(
        &pool,
        &owner,
        &format!("/api/v1/expense-categories/{old}"),
        json!({ "is_active": false }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "deactivate Old: {deactivated}");
    assert_eq!(deactivated["is_active"], false);

    // A category whose only expense is voided disappears from by_category.
    let voided_only = post_expense_created(
        &pool,
        &owner,
        summary_expense_body(
            &void_only.to_string(),
            "999.00",
            &expense_date,
            Some(&future_due),
            vec![],
        ),
    )
    .await;
    let (status, _, voided) = send(
        &pool,
        "POST",
        &format!("/api/v1/expenses/{}/void", expense_id(&voided_only)),
        Some(&owner),
        Some(json!({ "reason": "Wrong category" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "void Void Only: {voided}");

    let (status, _, summary) = get_json(&pool, &owner, "/api/v1/expenses/summary").await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");

    let names: Vec<&str> = summary["by_category"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["category_name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["High", "Alpha", "Beta", "Old Supplies"]);

    let high_row = &summary["by_category"][0];
    assert_eq!(
        *high_row,
        json!({
            "category_id": high.to_string(),
            "category_name": "High",
            "category_is_active": true,
            "expense_count": 2,
            "accrued_total": "300.00",
            "paid_total": "150.00",
            "pending_total": "150.00",
            "overdue_total": "150.00",
            "overdue_count": 1,
        })
    );
    let alpha_row = find_category_row(&summary, "Alpha");
    assert_eq!(
        *alpha_row,
        json!({
            "category_id": alpha.to_string(),
            "category_name": "Alpha",
            "category_is_active": true,
            "expense_count": 1,
            "accrued_total": "100.00",
            "paid_total": "0.00",
            "pending_total": "100.00",
            "overdue_total": "0.00",
            "overdue_count": 0,
        })
    );
    let beta_row = find_category_row(&summary, "Beta");
    assert_eq!(
        *beta_row,
        json!({
            "category_id": beta.to_string(),
            "category_name": "Beta",
            "category_is_active": true,
            "expense_count": 1,
            "accrued_total": "100.00",
            "paid_total": "0.00",
            "pending_total": "100.00",
            "overdue_total": "0.00",
            "overdue_count": 0,
        })
    );
    let old_row = find_category_row(&summary, "Old Supplies");
    assert_eq!(
        *old_row,
        json!({
            "category_id": old.to_string(),
            "category_name": "Old Supplies",
            "category_is_active": false,
            "expense_count": 1,
            "accrued_total": "60.00",
            "paid_total": "0.00",
            "pending_total": "60.00",
            "overdue_total": "0.00",
            "overdue_count": 0,
        })
    );

    assert_eq!(
        summary["operating_expenses"],
        json!({
            "expense_count": 5,
            "accrued_total": "560.00",
            "paid_total": "150.00",
            "pending_total": "410.00",
            "overdue_total": "150.00",
            "overdue_count": 1,
        })
    );
    assert_eq!(
        summary["consolidated"],
        json!({
            "operating_expenses_total": "560.00",
            "merchandise_purchases_net_total": "0.00",
            "payroll_total": "0.00",
            "total_outflows": "560.00",
        })
    );
}

#[sqlx::test]
async fn expenses_summary_aggregates_net_merchandise_purchases_and_returns(pool: PgPool) {
    let (owner_id, owner, _) = owner_identity_and_manager(&pool).await;
    let supplier = seed_purchase_supplier(&pool, "Summary Supplier").await;
    let product = seed_product(&pool, "Summary Product").await;

    // Purchase A: 10 @ 10.00 = 100.00, with two non-reversed returns (20 + 30).
    let purchase_a = complete_purchase_on(
        &pool,
        owner_id,
        supplier,
        product,
        dec!(10),
        dec!(10.00),
        NaiveDate::from_ymd_opt(2026, 5, 10).unwrap(),
    )
    .await;
    create_purchase_return(&pool, owner_id, purchase_a, product, dec!(2)).await;
    create_purchase_return(&pool, owner_id, purchase_a, product, dec!(3)).await;

    // Purchase B: 5 @ 15.00 = 75.00, with one return that is reversed.
    let purchase_b = complete_purchase_on(
        &pool,
        owner_id,
        supplier,
        product,
        dec!(5),
        dec!(15.00),
        NaiveDate::from_ymd_opt(2026, 5, 15).unwrap(),
    )
    .await;
    let reversed_return =
        create_purchase_return(&pool, owner_id, purchase_b, product, dec!(1)).await;
    purchase_returns::reverse(
        &pool,
        reversed_return,
        ReversePurchaseReturnInput {
            reason: "Entered by mistake".to_string(),
            idempotency_key: None,
            actor_id: owner_id,
        },
    )
    .await
    .expect("reverse purchase return");

    // Draft purchase must be excluded.
    open_purchase_draft_with_item(&pool, owner_id, supplier, product).await;

    let (status, _, summary) = get_json(&pool, &owner, "/api/v1/expenses/summary").await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");
    assert_eq!(summary["by_category"], json!([]));
    assert_eq!(
        summary["operating_expenses"],
        json!({
            "expense_count": 0,
            "accrued_total": "0.00",
            "paid_total": "0.00",
            "pending_total": "0.00",
            "overdue_total": "0.00",
            "overdue_count": 0,
        })
    );
    assert_eq!(
        summary["merchandise_purchases"],
        json!({
            "purchase_count": 2,
            "gross_total": "175.00",
            "returns_total": "50.00",
            "net_total": "125.00",
        })
    );
    assert_eq!(
        summary["consolidated"],
        json!({
            "operating_expenses_total": "0.00",
            "merchandise_purchases_net_total": "125.00",
            "payroll_total": "0.00",
            "total_outflows": "125.00",
        })
    );
}

#[sqlx::test]
async fn expenses_summary_filters_inclusive_date_range_with_open_bounds(pool: PgPool) {
    let (owner_id, owner, _) = owner_identity_and_manager(&pool).await;
    let supplier = seed_purchase_supplier(&pool, "Range Supplier").await;
    let product = seed_product(&pool, "Range Product").await;

    for (date, total) in [
        ("2026-03-31", "40.00"),
        ("2026-04-01", "10.00"),
        ("2026-04-30", "20.00"),
        ("2026-05-01", "80.00"),
    ] {
        post_expense_created(
            &pool,
            &owner,
            summary_expense_body(UTILITIES, total, date, None, vec![]),
        )
        .await;
    }
    for (date, quantity, amount) in [
        (
            NaiveDate::from_ymd_opt(2026, 3, 31).unwrap(),
            dec!(4),
            dec!(100.00),
        ),
        (
            NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
            dec!(1),
            dec!(100.00),
        ),
        (
            NaiveDate::from_ymd_opt(2026, 4, 30).unwrap(),
            dec!(2),
            dec!(100.00),
        ),
        (
            NaiveDate::from_ymd_opt(2026, 5, 1).unwrap(),
            dec!(8),
            dec!(100.00),
        ),
    ] {
        complete_purchase_on(&pool, owner_id, supplier, product, quantity, amount, date).await;
    }

    let (status, _, april) = get_json(
        &pool,
        &owner,
        "/api/v1/expenses/summary?date_from=2026-04-01&date_to=2026-04-30",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "April summary: {april}");
    assert_eq!(april["date_from"], "2026-04-01");
    assert_eq!(april["date_to"], "2026-04-30");
    assert_eq!(april["operating_expenses"]["expense_count"], 2);
    assert_eq!(april["operating_expenses"]["accrued_total"], "30.00");
    assert_eq!(april["operating_expenses"]["pending_total"], "30.00");
    assert_eq!(april["merchandise_purchases"]["purchase_count"], 2);
    assert_eq!(april["merchandise_purchases"]["gross_total"], "300.00");
    assert_eq!(april["consolidated"]["operating_expenses_total"], "30.00");
    assert_eq!(
        april["consolidated"]["merchandise_purchases_net_total"],
        "300.00"
    );
    assert_eq!(april["consolidated"]["total_outflows"], "330.00");

    let (status, _, open_start) = get_json(
        &pool,
        &owner,
        "/api/v1/expenses/summary?date_from=2026-04-01",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "open start: {open_start}");
    assert_eq!(open_start["date_from"], "2026-04-01");
    assert!(open_start["date_to"].is_null());
    assert_eq!(open_start["operating_expenses"]["expense_count"], 3);
    assert_eq!(open_start["operating_expenses"]["accrued_total"], "110.00");
    assert_eq!(open_start["merchandise_purchases"]["purchase_count"], 3);
    assert_eq!(
        open_start["merchandise_purchases"]["gross_total"],
        "1100.00"
    );

    let (status, _, open_end) =
        get_json(&pool, &owner, "/api/v1/expenses/summary?date_to=2026-04-30").await;
    assert_eq!(status, StatusCode::OK, "open end: {open_end}");
    assert!(open_end["date_from"].is_null());
    assert_eq!(open_end["date_to"], "2026-04-30");
    assert_eq!(open_end["operating_expenses"]["expense_count"], 3);
    assert_eq!(open_end["operating_expenses"]["accrued_total"], "70.00");
    assert_eq!(open_end["merchandise_purchases"]["purchase_count"], 3);
    assert_eq!(open_end["merchandise_purchases"]["gross_total"], "700.00");
}

#[sqlx::test]
async fn expenses_summary_consolidates_operating_expenses_and_merchandise_purchases(pool: PgPool) {
    let (owner_id, owner, _) = owner_identity_and_manager(&pool).await;
    let supplier = seed_purchase_supplier(&pool, "Consolidated Supplier").await;
    let product = seed_product(&pool, "Consolidated Product").await;

    post_expense_created(
        &pool,
        &owner,
        summary_expense_body(UTILITIES, "100.00", "2026-06-10", None, vec![]),
    )
    .await;
    let purchase = complete_purchase_on(
        &pool,
        owner_id,
        supplier,
        product,
        dec!(8),
        dec!(10.00),
        NaiveDate::from_ymd_opt(2026, 6, 10).unwrap(),
    )
    .await;
    create_purchase_return(&pool, owner_id, purchase, product, dec!(3)).await;

    let (status, _, summary) = get_json(
        &pool,
        &owner,
        "/api/v1/expenses/summary?date_from=2026-06-01&date_to=2026-06-30",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");
    assert_eq!(summary["operating_expenses"]["accrued_total"], "100.00");
    assert_eq!(
        summary["merchandise_purchases"],
        json!({
            "purchase_count": 1,
            "gross_total": "80.00",
            "returns_total": "30.00",
            "net_total": "50.00",
        })
    );
    assert_eq!(
        summary["consolidated"],
        json!({
            "operating_expenses_total": "100.00",
            "merchandise_purchases_net_total": "50.00",
            "payroll_total": "0.00",
            "total_outflows": "150.00",
        })
    );
}

#[sqlx::test]
async fn summary_due_date_equal_to_business_today_is_not_overdue(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let today = organox::settings::repository::business_today(&pool)
        .await
        .unwrap();
    let fmt = |date: NaiveDate| date.format("%Y-%m-%d").to_string();
    let expense_date = fmt(today - Duration::days(30));

    post_expense_created(
        &pool,
        &owner,
        summary_expense_body(UTILITIES, "25.00", &expense_date, Some(&fmt(today)), vec![]),
    )
    .await;
    post_expense_created(
        &pool,
        &owner,
        summary_expense_body(
            UTILITIES,
            "50.00",
            &expense_date,
            Some(&fmt(today - Duration::days(1))),
            vec![],
        ),
    )
    .await;

    let (status, _, summary) = get_json(&pool, &owner, "/api/v1/expenses/summary").await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");
    assert_eq!(
        summary["operating_expenses"],
        json!({
            "expense_count": 2,
            "accrued_total": "75.00",
            "paid_total": "0.00",
            "pending_total": "75.00",
            "overdue_total": "50.00",
            "overdue_count": 1,
        })
    );
}

#[sqlx::test]
async fn summary_single_day_window_is_inclusive_on_both_ends(pool: PgPool) {
    let (owner_id, owner, _) = owner_identity_and_manager(&pool).await;
    let supplier = seed_purchase_supplier(&pool, "Single Day Supplier").await;
    let product = seed_product(&pool, "Single Day Product").await;

    post_expense_created(
        &pool,
        &owner,
        summary_expense_body(UTILITIES, "25.00", "2026-04-14", None, vec![]),
    )
    .await;
    post_expense_created(
        &pool,
        &owner,
        summary_expense_body(UTILITIES, "40.00", "2026-04-15", None, vec![]),
    )
    .await;
    complete_purchase_on(
        &pool,
        owner_id,
        supplier,
        product,
        dec!(7),
        dec!(10.00),
        NaiveDate::from_ymd_opt(2026, 4, 14).unwrap(),
    )
    .await;
    complete_purchase_on(
        &pool,
        owner_id,
        supplier,
        product,
        dec!(6),
        dec!(10.00),
        NaiveDate::from_ymd_opt(2026, 4, 15).unwrap(),
    )
    .await;

    let (status, _, summary) = get_json(
        &pool,
        &owner,
        "/api/v1/expenses/summary?date_from=2026-04-15&date_to=2026-04-15",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");
    assert_eq!(summary["date_from"], "2026-04-15");
    assert_eq!(summary["date_to"], "2026-04-15");
    assert_eq!(
        summary["operating_expenses"],
        json!({
            "expense_count": 1,
            "accrued_total": "40.00",
            "paid_total": "0.00",
            "pending_total": "40.00",
            "overdue_total": "0.00",
            "overdue_count": 0,
        })
    );
    assert_eq!(
        summary["merchandise_purchases"],
        json!({
            "purchase_count": 1,
            "gross_total": "60.00",
            "returns_total": "0.00",
            "net_total": "60.00",
        })
    );
    assert_eq!(
        summary["consolidated"],
        json!({
            "operating_expenses_total": "40.00",
            "merchandise_purchases_net_total": "60.00",
            "payroll_total": "0.00",
            "total_outflows": "100.00",
        })
    );
}

#[sqlx::test]
async fn summary_zero_total_return_contributes_nothing(pool: PgPool) {
    let (owner_id, owner, _) = owner_identity_and_manager(&pool).await;
    let supplier = seed_purchase_supplier(&pool, "Zero Return Supplier").await;
    let zero_product = seed_product(&pool, "Promo Item").await;
    let paid_product = seed_product(&pool, "Paid Item").await;

    let (draft_id, _) = purchases::open_draft(&pool, owner_id).await.expect("draft");
    purchases::set_supplier(&pool, draft_id, Some(supplier))
        .await
        .expect("set supplier");
    purchases::add_item(&pool, draft_id, zero_product, dec!(1), dec!(0.00))
        .await
        .expect("add zero-cost item");
    purchases::add_item(&pool, draft_id, paid_product, dec!(10), dec!(10.00))
        .await
        .expect("add paid item");
    purchases::complete_with_date(
        &pool,
        draft_id,
        owner_id,
        &[],
        dec!(100.00),
        None,
        Some(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap()),
    )
    .await
    .expect("complete purchase");

    let zero_return = purchase_returns::create(
        &pool,
        CreatePurchaseReturnInput {
            purchase_id: draft_id,
            actor: owner_id,
            reason: "Free promo returned",
            lines: &[ReturnLine {
                product_id: zero_product,
                quantity: dec!(1),
            }],
            surplus_mode: SurplusMode::SupplierCredit,
            idempotency_key: None,
        },
    )
    .await
    .expect("zero-total return");
    assert_eq!(zero_return.detail.ret.total, dec!(0.00));
    let zero_return_entries: i64 =
        sqlx::query_scalar("SELECT count(*) FROM journal_entries WHERE purchase_return_id = $1")
            .bind(zero_return.detail.ret.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(zero_return_entries, 0);

    create_purchase_return(&pool, owner_id, draft_id, paid_product, dec!(1)).await;

    let (status, _, summary) = get_json(&pool, &owner, "/api/v1/expenses/summary").await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");
    assert_eq!(
        summary["merchandise_purchases"],
        json!({
            "purchase_count": 1,
            "gross_total": "100.00",
            "returns_total": "10.00",
            "net_total": "90.00",
        })
    );
}

#[sqlx::test]
async fn summary_mixed_active_and_reversed_returns_on_one_purchase(pool: PgPool) {
    let (owner_id, owner, _) = owner_identity_and_manager(&pool).await;
    let supplier = seed_purchase_supplier(&pool, "Mixed Returns Supplier").await;
    let product = seed_product(&pool, "Mixed Returns Product").await;

    let purchase = complete_purchase_on(
        &pool,
        owner_id,
        supplier,
        product,
        dec!(10),
        dec!(10.00),
        NaiveDate::from_ymd_opt(2026, 8, 12).unwrap(),
    )
    .await;
    create_purchase_return(&pool, owner_id, purchase, product, dec!(2)).await;
    let reversed_return = create_purchase_return(&pool, owner_id, purchase, product, dec!(3)).await;
    purchase_returns::reverse(
        &pool,
        reversed_return,
        ReversePurchaseReturnInput {
            reason: "Wrong return".to_string(),
            idempotency_key: None,
            actor_id: owner_id,
        },
    )
    .await
    .expect("reverse purchase return");

    let (status, _, summary) = get_json(&pool, &owner, "/api/v1/expenses/summary").await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");
    assert_eq!(
        summary["merchandise_purchases"],
        json!({
            "purchase_count": 1,
            "gross_total": "100.00",
            "returns_total": "20.00",
            "net_total": "80.00",
        })
    );
}

#[sqlx::test]
async fn summary_reversed_expense_payment_reopens_overdue(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let wallet = create_wallet(&pool, &owner, "Overdue Cashbox").await;
    let method = create_method(&pool, &owner, "Overdue Cash", wallet).await;
    let today = organox::settings::repository::business_today(&pool)
        .await
        .unwrap();
    let fmt = |date: NaiveDate| date.format("%Y-%m-%d").to_string();
    let expense_date = fmt(today - Duration::days(30));
    let due_date = fmt(today - Duration::days(1));

    let created = post_expense_created(
        &pool,
        &owner,
        summary_expense_body(
            UTILITIES,
            "120.00",
            &expense_date,
            Some(&due_date),
            vec![json!({ "payment_method_id": method, "amount": "120.00" })],
        ),
    )
    .await;
    assert_eq!(created["status"], "paid");
    let payment_id = created["payments"][0]["id"]
        .as_str()
        .expect("payment id")
        .to_string();

    let (status, _, reversed) = send(
        &pool,
        "POST",
        &format!("/api/v1/payments/{payment_id}/reverse"),
        Some(&owner),
        Some(json!({ "reason": "Payment bounced" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse payment: {reversed}");

    let (status, _, summary) = get_json(&pool, &owner, "/api/v1/expenses/summary").await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");
    assert_eq!(
        summary["operating_expenses"],
        json!({
            "expense_count": 1,
            "accrued_total": "120.00",
            "paid_total": "0.00",
            "pending_total": "120.00",
            "overdue_total": "120.00",
            "overdue_count": 1,
        })
    );
}

#[sqlx::test]
async fn summary_manager_forbidden_before_date_validation(pool: PgPool) {
    let (owner, manager) = owner_and_manager(&pool).await;
    let uri = "/api/v1/expenses/summary?date_from=2026-05-01&date_to=2026-04-30";

    let (status, content_type, _) = send(&pool, "GET", uri, None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(content_type.starts_with("application/problem+json"));

    let (status, content_type, _) = send(&pool, "GET", uri, Some(&manager), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(content_type.starts_with("application/problem+json"));

    let (status, content_type, _) = send(&pool, "GET", uri, Some(&owner), None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(content_type.starts_with("application/problem+json"));
}

// --- T5: Payroll in Consolidated Outflows Summary (S5, S6) --------------

#[sqlx::test]
async fn expenses_summary_payroll_filters_by_settlement_date_and_keeps_current_advances(
    pool: PgPool,
) {
    let (owner, _) = owner_and_manager(&pool).await;
    let profile_id = seed_payroll_profile(&pool, &owner, "payroll.dates").await;
    let wallet = create_wallet(&pool, &owner, "Payroll Dates Cashbox").await;
    let method = create_method(&pool, &owner, "Payroll Dates Cash", wallet).await;

    for (date, total) in [
        ("2026-03-31", "40.00"),
        ("2026-04-01", "10.00"),
        ("2026-04-30", "20.00"),
        ("2026-05-01", "80.00"),
    ] {
        post_payroll_settlement(
            &pool,
            &owner,
            payroll_settlement_body(profile_id, date, None, total),
        )
        .await;
    }
    post_payroll_advance(&pool, &owner, profile_id, method, "55.50").await;

    let (status, _, april) = get_json(
        &pool,
        &owner,
        "/api/v1/expenses/summary?date_from=2026-04-01&date_to=2026-04-30",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "April summary: {april}");
    assert_eq!(
        april["payroll"],
        json!({
            "settlement_count": 2,
            "accrued_total": "30.00",
            "paid_total": "0.00",
            "pending_total": "30.00",
            "overdue_total": "0.00",
            "overdue_count": 0,
            "unallocated_advances_total": "55.50",
        })
    );
    assert_eq!(april["consolidated"]["payroll_total"], "30.00");

    let (status, _, open_start) = get_json(
        &pool,
        &owner,
        "/api/v1/expenses/summary?date_from=2026-04-01",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "open start: {open_start}");
    assert_eq!(
        open_start["payroll"],
        json!({
            "settlement_count": 3,
            "accrued_total": "110.00",
            "paid_total": "0.00",
            "pending_total": "110.00",
            "overdue_total": "0.00",
            "overdue_count": 0,
            "unallocated_advances_total": "55.50",
        })
    );

    let (status, _, open_end) =
        get_json(&pool, &owner, "/api/v1/expenses/summary?date_to=2026-04-30").await;
    assert_eq!(status, StatusCode::OK, "open end: {open_end}");
    assert_eq!(
        open_end["payroll"],
        json!({
            "settlement_count": 3,
            "accrued_total": "70.00",
            "paid_total": "0.00",
            "pending_total": "70.00",
            "overdue_total": "0.00",
            "overdue_count": 0,
            "unallocated_advances_total": "55.50",
        })
    );
}

#[sqlx::test]
async fn expenses_summary_payroll_excludes_voided_and_releases_cash_to_advance_credit(
    pool: PgPool,
) {
    let (owner, _) = owner_and_manager(&pool).await;
    let profile_id = seed_payroll_profile(&pool, &owner, "payroll.voided").await;
    let wallet = create_wallet(&pool, &owner, "Payroll Void Cashbox").await;
    let method = create_method(&pool, &owner, "Payroll Void Cash", wallet).await;
    let today = organox::settings::repository::business_today(&pool)
        .await
        .unwrap();
    let fmt = |date: NaiveDate| date.format("%Y-%m-%d").to_string();
    let settlement_date = fmt(today - Duration::days(30));
    let active_due = fmt(today + Duration::days(5));
    let past_due = fmt(today - Duration::days(10));

    post_payroll_advance(&pool, &owner, profile_id, method, "100.00").await;
    post_payroll_settlement(
        &pool,
        &owner,
        payroll_settlement_body(profile_id, &settlement_date, Some(&active_due), "75.00"),
    )
    .await;

    let mut void_payload =
        payroll_settlement_body(profile_id, &settlement_date, Some(&past_due), "250.00");
    void_payload["apply_advances"] = json!(true);
    void_payload["tenders"] = json!([{ "payment_method_id": method, "amount": "150.00" }]);
    let voided = post_payroll_settlement(&pool, &owner, void_payload).await;
    assert_eq!(voided["status"], "paid");
    let voided_id = voided["id"].as_str().unwrap();
    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/payroll/settlements/{voided_id}/void"),
        Some(&owner),
        Some(json!({ "reason": "Duplicate payroll period" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "void settlement");

    let (status, _, summary) = get_json(&pool, &owner, "/api/v1/expenses/summary").await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");
    assert_eq!(
        summary["payroll"],
        json!({
            "settlement_count": 1,
            "accrued_total": "75.00",
            "paid_total": "0.00",
            "pending_total": "75.00",
            "overdue_total": "0.00",
            "overdue_count": 0,
            "unallocated_advances_total": "250.00",
        })
    );
    assert_eq!(summary["consolidated"]["payroll_total"], "75.00");
}

#[sqlx::test]
async fn expenses_summary_payroll_overdue_uses_business_today_and_excludes_paid_or_undated(
    pool: PgPool,
) {
    let (owner, _) = owner_and_manager(&pool).await;
    let profile_id = seed_payroll_profile(&pool, &owner, "payroll.overdue").await;
    let wallet = create_wallet(&pool, &owner, "Payroll Overdue Cashbox").await;
    let method = create_method(&pool, &owner, "Payroll Overdue Cash", wallet).await;
    let today = organox::settings::repository::business_today(&pool)
        .await
        .unwrap();
    let fmt = |date: NaiveDate| date.format("%Y-%m-%d").to_string();
    let settlement_date = fmt(today - Duration::days(30));
    let yesterday = fmt(today - Duration::days(1));
    let today_str = fmt(today);

    post_payroll_settlement(
        &pool,
        &owner,
        payroll_settlement_body(profile_id, &settlement_date, Some(&yesterday), "100.00"),
    )
    .await;
    post_payroll_settlement(
        &pool,
        &owner,
        payroll_settlement_body(profile_id, &settlement_date, Some(&today_str), "50.00"),
    )
    .await;
    let mut paid_payload =
        payroll_settlement_body(profile_id, &settlement_date, Some(&yesterday), "80.00");
    paid_payload["tenders"] = json!([{ "payment_method_id": method, "amount": "80.00" }]);
    let paid = post_payroll_settlement(&pool, &owner, paid_payload).await;
    assert_eq!(paid["status"], "paid");
    post_payroll_settlement(
        &pool,
        &owner,
        payroll_settlement_body(profile_id, &settlement_date, None, "30.00"),
    )
    .await;

    let (status, _, summary) = get_json(&pool, &owner, "/api/v1/expenses/summary").await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");
    assert_eq!(
        summary["payroll"],
        json!({
            "settlement_count": 4,
            "accrued_total": "260.00",
            "paid_total": "80.00",
            "pending_total": "180.00",
            "overdue_total": "100.00",
            "overdue_count": 1,
            "unallocated_advances_total": "0.00",
        })
    );
}

#[sqlx::test]
async fn expenses_summary_payroll_tracks_unallocated_advances_across_apply_and_reversal(
    pool: PgPool,
) {
    let (owner, _) = owner_and_manager(&pool).await;
    let profile_id = seed_payroll_profile(&pool, &owner, "payroll.advances").await;
    let wallet = create_wallet(&pool, &owner, "Payroll Advance Cashbox").await;
    let method = create_method(&pool, &owner, "Payroll Advance Cash", wallet).await;
    let settlement = post_payroll_settlement(
        &pool,
        &owner,
        payroll_settlement_body(profile_id, "2026-06-15", None, "200.00"),
    )
    .await;
    let settlement_id = settlement["id"].as_str().unwrap();

    let advance = post_payroll_advance(&pool, &owner, profile_id, method, "150.00").await;
    let advance_id = advance["payment"]["id"].as_str().unwrap().to_string();
    let (status, _, after_advance) = get_json(&pool, &owner, "/api/v1/expenses/summary").await;
    assert_eq!(status, StatusCode::OK, "after advance: {after_advance}");
    assert_eq!(
        after_advance["payroll"]["unallocated_advances_total"],
        "150.00"
    );
    assert_eq!(after_advance["payroll"]["paid_total"], "0.00");
    assert_eq!(after_advance["payroll"]["pending_total"], "200.00");

    let (status, _, applied) = send(
        &pool,
        "POST",
        &format!("/api/v1/payroll/settlements/{settlement_id}/payments"),
        Some(&owner),
        Some(json!({ "apply_advances": true })),
    )
    .await;
    assert!(
        matches!(status, StatusCode::OK | StatusCode::CREATED),
        "apply advances: {applied}"
    );
    let (status, _, after_apply) = get_json(&pool, &owner, "/api/v1/expenses/summary").await;
    assert_eq!(status, StatusCode::OK, "after apply: {after_apply}");
    assert_eq!(after_apply["payroll"]["unallocated_advances_total"], "0.00");
    assert_eq!(after_apply["payroll"]["paid_total"], "150.00");
    assert_eq!(after_apply["payroll"]["pending_total"], "50.00");

    let (status, _, reversed) = send(
        &pool,
        "POST",
        &format!("/api/v1/payments/{advance_id}/reverse"),
        Some(&owner),
        Some(json!({ "reason": "Duplicate advance" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse advance: {reversed}");
    let (status, _, after_reversal) = get_json(&pool, &owner, "/api/v1/expenses/summary").await;
    assert_eq!(status, StatusCode::OK, "after reversal: {after_reversal}");
    assert_eq!(
        after_reversal["payroll"]["unallocated_advances_total"],
        "0.00"
    );
    assert_eq!(after_reversal["payroll"]["paid_total"], "0.00");
    assert_eq!(after_reversal["payroll"]["pending_total"], "200.00");

    let second_advance = post_payroll_advance(&pool, &owner, profile_id, method, "80.00").await;
    let second_id = second_advance["payment"]["id"].as_str().unwrap();
    let (status, _, second_open) = get_json(&pool, &owner, "/api/v1/expenses/summary").await;
    assert_eq!(status, StatusCode::OK, "second advance: {second_open}");
    assert_eq!(
        second_open["payroll"]["unallocated_advances_total"],
        "80.00"
    );
    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/payments/{second_id}/reverse"),
        Some(&owner),
        Some(json!({ "reason": "Wrong advance" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse second advance");
    let (status, _, second_reversed) = get_json(&pool, &owner, "/api/v1/expenses/summary").await;
    assert_eq!(status, StatusCode::OK, "second reversed: {second_reversed}");
    assert_eq!(
        second_reversed["payroll"]["unallocated_advances_total"],
        "0.00"
    );
}

#[sqlx::test]
async fn expenses_summary_consolidates_payroll_into_total_outflows(pool: PgPool) {
    let (owner_id, owner, _) = owner_identity_and_manager(&pool).await;
    let supplier = seed_purchase_supplier(&pool, "Payroll Consolidated Supplier").await;
    let product = seed_product(&pool, "Payroll Consolidated Product").await;
    let profile_id = seed_payroll_profile(&pool, &owner, "payroll.consolidated").await;

    post_expense_created(
        &pool,
        &owner,
        summary_expense_body(UTILITIES, "100.00", "2026-06-10", None, vec![]),
    )
    .await;
    let purchase = complete_purchase_on(
        &pool,
        owner_id,
        supplier,
        product,
        dec!(8),
        dec!(10.00),
        NaiveDate::from_ymd_opt(2026, 6, 10).unwrap(),
    )
    .await;
    create_purchase_return(&pool, owner_id, purchase, product, dec!(3)).await;
    post_payroll_settlement(
        &pool,
        &owner,
        payroll_settlement_body(profile_id, "2026-06-10", None, "220.50"),
    )
    .await;

    let (status, _, summary) = get_json(
        &pool,
        &owner,
        "/api/v1/expenses/summary?date_from=2026-06-01&date_to=2026-06-30",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");
    assert_eq!(
        summary["payroll"],
        json!({
            "settlement_count": 1,
            "accrued_total": "220.50",
            "paid_total": "0.00",
            "pending_total": "220.50",
            "overdue_total": "0.00",
            "overdue_count": 0,
            "unallocated_advances_total": "0.00",
        })
    );
    assert_eq!(
        summary["consolidated"]["payroll_total"],
        summary["payroll"]["accrued_total"]
    );
    assert_eq!(
        summary["consolidated"],
        json!({
            "operating_expenses_total": "100.00",
            "merchandise_purchases_net_total": "50.00",
            "payroll_total": "220.50",
            "total_outflows": "370.50",
        })
    );
}

#[sqlx::test]
async fn summary_manager_forbidden_with_payroll_data_present(pool: PgPool) {
    let (owner, manager) = owner_and_manager(&pool).await;
    let profile_id = seed_payroll_profile(&pool, &owner, "payroll.rbac").await;
    post_payroll_settlement(
        &pool,
        &owner,
        payroll_settlement_body(profile_id, "2026-06-20", None, "120.00"),
    )
    .await;

    let uri = "/api/v1/expenses/summary";
    let (status, content_type, _) = send(&pool, "GET", uri, None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(content_type.starts_with("application/problem+json"));

    let (status, content_type, _) = send(&pool, "GET", uri, Some(&manager), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(content_type.starts_with("application/problem+json"));

    let (status, _, summary) = get_json(&pool, &owner, uri).await;
    assert_eq!(status, StatusCode::OK, "owner summary: {summary}");
    assert_eq!(summary["payroll"]["accrued_total"], "120.00");
}

// --- Independent verifier T5 probes (S5, S6) ----------------------------

async fn verifier_t5_data_fingerprint(pool: &PgPool) -> String {
    sqlx::query_scalar(
        r#"
        SELECT COALESCE(md5(string_agg(t, '|' ORDER BY t)), 'empty')
        FROM (
            SELECT 'ps:' || id::text || ':' || net_total::text || ':' || COALESCE(note, '') AS t
            FROM payroll_settlements
            UNION ALL
            SELECT 'je:' || id::text || ':' || entry_type::text || ':' || COALESCE(reverses_entry_id::text, '')
            FROM journal_entries
            UNION ALL
            SELECT 'jl:' || id::text || ':' || debit::text || ':' || credit::text
            FROM journal_lines
            UNION ALL
            SELECT 'pay:' || id::text || ':' || total::text || ':' || kind::text
            FROM payments
            UNION ALL
            SELECT 'alloc:' || id::text || ':' || amount::text
            FROM ledger_allocations
        ) rows
        "#,
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test]
async fn verifier_t5_partial_overdue_contributes_outstanding_and_reversal_reopens(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let profile_id = seed_payroll_profile(&pool, &owner, "payroll.probe.partial").await;
    let wallet = create_wallet(&pool, &owner, "Probe Partial Cashbox").await;
    let method = create_method(&pool, &owner, "Probe Partial Cash", wallet).await;
    let today = organox::settings::repository::business_today(&pool)
        .await
        .unwrap();
    let fmt = |date: NaiveDate| date.format("%Y-%m-%d").to_string();
    let settlement_date = fmt(today - Duration::days(20));
    let due_date = fmt(today - Duration::days(1));

    let settlement = post_payroll_settlement(
        &pool,
        &owner,
        payroll_settlement_body(profile_id, &settlement_date, Some(&due_date), "100.00"),
    )
    .await;
    let settlement_id = settlement["id"].as_str().unwrap();
    let (status, _, paid) = send(
        &pool,
        "POST",
        &format!("/api/v1/payroll/settlements/{settlement_id}/payments"),
        Some(&owner),
        Some(json!({
            "tenders": [{ "payment_method_id": method, "amount": "40.00" }],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "probe partial payment: {paid}");
    let payment_id = paid["payments"][0]["id"].as_str().unwrap().to_string();

    let (status, _, partial) = get_json(&pool, &owner, "/api/v1/expenses/summary").await;
    assert_eq!(status, StatusCode::OK, "partial summary: {partial}");
    assert_eq!(
        partial["payroll"],
        json!({
            "settlement_count": 1,
            "accrued_total": "100.00",
            "paid_total": "40.00",
            "pending_total": "60.00",
            "overdue_total": "60.00",
            "overdue_count": 1,
            "unallocated_advances_total": "0.00",
        }),
        "partially paid overdue settlement contributes only outstanding_total"
    );
    assert_eq!(partial["consolidated"]["payroll_total"], "100.00");
    assert_eq!(partial["consolidated"]["total_outflows"], "100.00");

    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/payments/{payment_id}/reverse"),
        Some(&owner),
        Some(json!({ "reason": "Probe settlement payment reversal" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse probe payment");

    let (status, _, reopened) = get_json(&pool, &owner, "/api/v1/expenses/summary").await;
    assert_eq!(status, StatusCode::OK, "reopened summary: {reopened}");
    assert_eq!(
        reopened["payroll"],
        json!({
            "settlement_count": 1,
            "accrued_total": "100.00",
            "paid_total": "0.00",
            "pending_total": "100.00",
            "overdue_total": "100.00",
            "overdue_count": 1,
            "unallocated_advances_total": "0.00",
        }),
        "reversing the settlement payment reopens pending and overdue"
    );
    assert_eq!(reopened["consolidated"]["payroll_total"], "100.00");
    assert_eq!(reopened["consolidated"]["total_outflows"], "100.00");
}

#[sqlx::test]
async fn verifier_t5_empty_window_keeps_advances_and_excludes_voided_overdue(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let profile_id = seed_payroll_profile(&pool, &owner, "payroll.probe.window").await;
    let wallet = create_wallet(&pool, &owner, "Probe Window Cashbox").await;
    let method = create_method(&pool, &owner, "Probe Window Cash", wallet).await;

    post_payroll_advance(&pool, &owner, profile_id, method, "75.25").await;

    let mut void_payload =
        payroll_settlement_body(profile_id, "2020-01-01", Some("2020-01-02"), "10.00");
    void_payload["tenders"] = json!([{ "payment_method_id": method, "amount": "10.00" }]);
    let voided = post_payroll_settlement(&pool, &owner, void_payload).await;
    assert_eq!(voided["status"], "paid");
    let voided_id = voided["id"].as_str().unwrap();
    let (status, _, _) = send(
        &pool,
        "POST",
        &format!("/api/v1/payroll/settlements/{voided_id}/void"),
        Some(&owner),
        Some(json!({ "reason": "Probe void excluded from overdue" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "void probe settlement");

    let (status, _, only_voided) = get_json(
        &pool,
        &owner,
        "/api/v1/expenses/summary?date_from=2020-01-01&date_to=2020-01-01",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "empty window: {only_voided}");
    assert_eq!(
        only_voided["payroll"],
        json!({
            "settlement_count": 0,
            "accrued_total": "0.00",
            "paid_total": "0.00",
            "pending_total": "0.00",
            "overdue_total": "0.00",
            "overdue_count": 0,
            "unallocated_advances_total": "85.25",
        }),
        "voided settlement excluded while released cash stays in current advances"
    );
    assert_eq!(
        only_voided["consolidated"],
        json!({
            "operating_expenses_total": "0.00",
            "merchandise_purchases_net_total": "0.00",
            "payroll_total": "0.00",
            "total_outflows": "0.00",
        })
    );

    post_payroll_settlement(
        &pool,
        &owner,
        payroll_settlement_body(profile_id, "2020-01-01", Some("2020-01-02"), "20.00"),
    )
    .await;

    let (status, _, boundary) = get_json(
        &pool,
        &owner,
        "/api/v1/expenses/summary?date_from=2020-01-01&date_to=2020-01-01",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "boundary window: {boundary}");
    assert_eq!(
        boundary["payroll"],
        json!({
            "settlement_count": 1,
            "accrued_total": "20.00",
            "paid_total": "0.00",
            "pending_total": "20.00",
            "overdue_total": "20.00",
            "overdue_count": 1,
            "unallocated_advances_total": "85.25",
        }),
        "single-day window is inclusive and past-due settlement is overdue"
    );
    assert_eq!(boundary["consolidated"]["payroll_total"], "20.00");
    assert_eq!(boundary["consolidated"]["total_outflows"], "20.00");

    let (status, _, outside) = get_json(
        &pool,
        &owner,
        "/api/v1/expenses/summary?date_from=2019-12-31&date_to=2019-12-31",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "outside window: {outside}");
    assert_eq!(
        outside["payroll"],
        json!({
            "settlement_count": 0,
            "accrued_total": "0.00",
            "paid_total": "0.00",
            "pending_total": "0.00",
            "overdue_total": "0.00",
            "overdue_count": 0,
            "unallocated_advances_total": "85.25",
        })
    );
    assert_eq!(outside["consolidated"]["total_outflows"], "0.00");
}

#[sqlx::test]
async fn verifier_t5_rbac_and_rejected_requests_leave_payroll_data_untouched(pool: PgPool) {
    let (owner, manager) = owner_and_manager(&pool).await;
    let profile_id = seed_payroll_profile(&pool, &owner, "payroll.secret.employee").await;
    post_payroll_settlement(
        &pool,
        &owner,
        payroll_settlement_body(profile_id, "2026-06-20", Some("2026-06-21"), "123.45"),
    )
    .await;

    let before = verifier_t5_data_fingerprint(&pool).await;
    let uri = "/api/v1/expenses/summary";

    let (status, ct, unauth) = send(&pool, "GET", uri, None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(ct.starts_with("application/problem+json"));
    let unauth_text = unauth.to_string();
    assert!(
        !unauth_text.contains("123.45"),
        "401 leaks payroll amount: {unauth_text}"
    );
    assert!(
        !unauth_text.contains("payroll.secret.employee"),
        "401 leaks employee: {unauth_text}"
    );

    let (status, ct, forbidden) = send(&pool, "GET", uri, Some(&manager), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(ct.starts_with("application/problem+json"));
    let forbidden_text = forbidden.to_string();
    assert!(
        !forbidden_text.contains("123.45"),
        "403 leaks payroll amount: {forbidden_text}"
    );
    assert!(
        !forbidden_text.contains("payroll.secret.employee"),
        "403 leaks employee: {forbidden_text}"
    );

    let (status, ct, invalid) = get_json(
        &pool,
        &owner,
        "/api/v1/expenses/summary?date_from=2026-06-30&date_to=2026-06-01",
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(ct.starts_with("application/problem+json"));
    assert_eq!(invalid["detail"], "date_from cannot be after date_to");

    let after = verifier_t5_data_fingerprint(&pool).await;
    assert_eq!(
        before, after,
        "rejected summary requests must not mutate data"
    );

    let (status, _, summary) = get_json(&pool, &owner, uri).await;
    assert_eq!(status, StatusCode::OK, "owner summary: {summary}");
    assert_eq!(summary["payroll"]["accrued_total"], "123.45");
}
