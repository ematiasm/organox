//! Credit refunds and the deactivation guard, over HTTP.
//!
//! Rules from the customer-accounts design record:
//!
//! - `POST /api/v1/customers/{id}/credit-refunds` hands collected credit back
//!   through an `account_payment_refund` wallet movement and a `credit_refund`
//!   ledger entry in one transaction, never letting the balance cross positive.
//! - `POST /api/v1/customers/{id}/deactivate` (and `PATCH /api/v1/customers/{id}`
//!   with `is_active: false`) refuses to deactivate a customer while `balance != 0`
//!   or `available_credit != 0`, naming the balance in a `409` conflict.

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{app, seed_actor, test_password};
use organox::auth::model::Role;
use organox::auth::repository::{self, NewUser};
use organox::auth::{password, validation};
use organox::customer_accounts::repository as ledger;
use organox::payments::repository as wallets;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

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
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("json body")
    };
    (status, parsed)
}

async fn seed_customer(pool: &PgPool, name: &str) -> Uuid {
    let id = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin");
    let ledger_account_id = organox::ledger::repository::create_account(
        &mut tx,
        organox::ledger::model::LedgerAccountKind::CustomerAr,
    )
    .await
    .expect("customer ledger account");
    sqlx::query("INSERT INTO customers (id, ledger_account_id, name) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(ledger_account_id)
        .bind(name)
        .execute(&mut *tx)
        .await
        .expect("customer");
    tx.commit().await.expect("commit");
    id
}

async fn seed_completed_sale(pool: &PgPool, customer_id: Uuid, total: Decimal) -> Uuid {
    let id = Uuid::now_v7();
    let actor = seed_actor(pool, "sale-actor").await;
    let name: String = sqlx::query_scalar("SELECT name FROM customers WHERE id = $1")
        .bind(customer_id)
        .fetch_one(pool)
        .await
        .expect("customer name");

    sqlx::query(
        r#"
        INSERT INTO sales (id, status, doc_number, total, created_by, completed_by, completed_at,
                           customer_id, customer_name)
        VALUES ($1, 'completed', nextval('public.sales_doc_number_seq'), $2, $3, $3, now(), $4, $5)
        "#,
    )
    .bind(id)
    .bind(total)
    .bind(actor)
    .bind(customer_id)
    .bind(name)
    .execute(pool)
    .await
    .expect("sale");

    id
}

async fn charge_sale(pool: &PgPool, customer_id: Uuid, sale_id: Uuid, amount: Decimal) {
    let mut tx = pool.begin().await.expect("transaction");
    let actor = seed_actor(pool, "ledger-actor").await;
    let lock = ledger::lock_customer(&mut tx, customer_id)
        .await
        .expect("lock");
    organox::ledger::repository::post_entry(
        &mut tx,
        organox::ledger::model::NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: organox::ledger::model::JournalEntryType::SaleCompletion,
            source: organox::ledger::JournalEntrySource::Sale(sale_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![
                organox::ledger::model::NewJournalLine::debit(
                    lock.account_id(),
                    organox::ledger::model::JournalLineKind::Charge,
                    amount,
                ),
                organox::ledger::model::NewJournalLine::credit(
                    organox::ledger::SALES_REVENUE_ACCOUNT_ID,
                    organox::ledger::model::JournalLineKind::RevenueLeg,
                    amount,
                ),
            ],
        },
    )
    .await
    .expect("charge");
    tx.commit().await.expect("commit");
}

async fn seed_method(pool: &PgPool, name: &str) -> (Uuid, Uuid) {
    let wallet = Uuid::now_v7();
    let method = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin");
    let ledger_account_id = organox::ledger::repository::create_account(
        &mut tx,
        organox::ledger::model::LedgerAccountKind::Wallet,
    )
    .await
    .expect("wallet ledger account");
    sqlx::query("INSERT INTO wallets (id, ledger_account_id, name) VALUES ($1, $2, $3)")
        .bind(wallet)
        .bind(ledger_account_id)
        .bind(format!("{name}'s wallet"))
        .execute(&mut *tx)
        .await
        .expect("wallet");
    sqlx::query("INSERT INTO payment_methods (id, name, wallet_id) VALUES ($1, $2, $3)")
        .bind(method)
        .bind(name)
        .bind(wallet)
        .execute(&mut *tx)
        .await
        .expect("method");
    tx.commit().await.expect("commit");
    (method, wallet)
}

async fn collect_unallocated(
    router: &axum::Router,
    cookie: &str,
    customer: Uuid,
    method: Uuid,
    amount: &str,
    idempotency_key: Option<&str>,
) {
    let mut payload = json!({
        "payment_method_id": method,
        "amount": amount,
        "allocations": [],
    });
    if let Some(key) = idempotency_key {
        payload["idempotency_key"] = json!(key);
    }
    let (status, _) = send(
        router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(cookie),
        Some(payload),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
}

async fn wallet_movement_count(pool: &PgPool, customer_id: Uuid, kind: &str) -> i64 {
    let entry_type = match kind {
        "account_payment" => "receipt",
        "account_payment_refund" => "credit_refund",
        other => other,
    };
    sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM journal_lines jl
         JOIN journal_entries je ON je.id = jl.entry_id
         JOIN journal_lines party ON party.counterpart_line_id = jl.id
         JOIN customers c ON c.ledger_account_id = party.account_id
         WHERE c.id = $1
           AND jl.line_kind = 'cash_leg'
           AND je.entry_type::text = $2",
    )
    .bind(customer_id)
    .bind(entry_type)
    .fetch_one(pool)
    .await
    .expect("movement count")
}

async fn entry_count(pool: &PgPool, customer_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM journal_lines jl
         JOIN customers c ON c.ledger_account_id = jl.account_id
         WHERE c.id = $1",
    )
    .bind(customer_id)
    .fetch_one(pool)
    .await
    .expect("entry count")
}

async fn customer_is_active(pool: &PgPool, customer_id: Uuid) -> bool {
    sqlx::query_scalar("SELECT is_active FROM customers WHERE id = $1")
        .bind(customer_id)
        .fetch_one(pool)
        .await
        .expect("is_active")
}

// --- S10: Credit refunds -------------------------------------------------

#[sqlx::test]
async fn refunding_credit_writes_the_outflow_and_moves_balance_toward_zero(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let (method, wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    collect_unallocated(&router, &cookie, customer, method, "120.00", None).await;

    let (status, body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "50.00",
            "note": "customer asked for part of the advance back",
        })),
    )
    .await;

    assert_eq!(status, StatusCode::CREATED);
    let refund_id: Uuid = body["refund_id"]
        .as_str()
        .expect("refund id")
        .parse()
        .expect("uuid");
    let movement_id: Uuid = body["wallet_movement_id"]
        .as_str()
        .expect("movement id")
        .parse()
        .expect("uuid");
    assert_eq!(body["balance"], "-70.00");
    assert_eq!(body["available_credit"], "70.00");

    // The wallet took 120 in and handed 50 back out -> 70 left in the drawer.
    let wallet_balance = wallets::get_wallet(&pool, wallet)
        .await
        .expect("wallet")
        .balance;
    assert_eq!(wallet_balance, dec!(70.00));

    // Exact cash_leg shape on the journal entry: customer_credit_refund carrying method,
    // no source document.
    let movement: (String, Decimal, Option<Uuid>, bool) = sqlx::query_as(
        "SELECT je.entry_type::text, jl.credit, jl.payment_method_id,
                (je.sale_id IS NULL AND je.purchase_id IS NULL
                 AND je.credit_note_id IS NULL AND je.purchase_return_id IS NULL)
         FROM journal_lines jl
         JOIN journal_entries je ON je.id = jl.entry_id
         WHERE jl.id = $1",
    )
    .bind(movement_id)
    .fetch_one(&pool)
    .await
    .expect("movement row");
    assert_eq!(movement.0, "credit_refund");
    assert_eq!(movement.1, dec!(50.00));
    assert_eq!(movement.2, Some(method));
    assert!(movement.3);

    // Party AR line links directly to the cash_leg via counterpart_line_id.
    let entry: (String, Decimal, Option<Uuid>) = sqlx::query_as(
        "SELECT line_kind::text, debit, counterpart_line_id FROM journal_lines WHERE id = $1",
    )
    .bind(refund_id)
    .fetch_one(&pool)
    .await
    .expect("entry row");
    assert_eq!(entry.0, "credit_refund");
    assert_eq!(entry.1, dec!(50.00));
    assert_eq!(entry.2, Some(movement_id));

    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(-70.00));
    assert_eq!(position.available_credit, dec!(70.00));
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn credit_refund_refused_when_balance_would_turn_positive_leaves_no_trace(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    charge_sale(&pool, customer, sale, dec!(100.00)).await;
    let (method, wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    // Unallocated receipt of 100 beside a 100 debt: U = 100, balance = 0.
    // Refunding even 10 would push balance to +10 (debt) -> must be refused.
    collect_unallocated(&router, &cookie, customer, method, "100.00", None).await;
    let entries_before = entry_count(&pool, customer).await;

    let (status, problem) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "10.00",
            "note": "trying to cash out offset credit",
        })),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        problem["detail"].as_str().unwrap_or("").contains("0.00"),
        "detail should explain available credit is 0.00: {problem}"
    );
    assert_eq!(
        wallet_movement_count(&pool, customer, "account_payment_refund").await,
        0
    );
    assert_eq!(entry_count(&pool, customer).await, entries_before);
    assert_eq!(
        wallets::get_wallet(&pool, wallet).await.unwrap().balance,
        dec!(100.00)
    );
}

#[sqlx::test]
async fn replayed_credit_refund_returns_200_and_writes_no_second_movement(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let (method, wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    collect_unallocated(&router, &cookie, customer, method, "100.00", None).await;

    let body = json!({
        "idempotency_key": "refund-1",
        "payment_method_id": method,
        "amount": "40.00",
        "note": "return excess cash",
    });

    let (first_status, first) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(body.clone()),
    )
    .await;
    assert_eq!(first_status, StatusCode::CREATED);

    let (second_status, second) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(body),
    )
    .await;
    assert_eq!(second_status, StatusCode::OK);
    assert_eq!(second["refund_id"], first["refund_id"]);
    assert_eq!(second["wallet_movement_id"], first["wallet_movement_id"]);
    assert_eq!(second["balance"], "-60.00");
    assert_eq!(second["available_credit"], "60.00");
    assert_eq!(
        wallet_movement_count(&pool, customer, "account_payment_refund").await,
        1
    );
    assert_eq!(
        wallets::get_wallet(&pool, wallet).await.unwrap().balance,
        dec!(60.00)
    );

    // Reusing the refund idempotency key with a different amount or note must
    // return 409 Conflict and write nothing.
    for (label, mismatched) in [
        (
            "different amount",
            json!({
                "idempotency_key": "refund-1",
                "payment_method_id": method,
                "amount": "25.00",
                "note": "return excess cash",
            }),
        ),
        (
            "different note",
            json!({
                "idempotency_key": "refund-1",
                "payment_method_id": method,
                "amount": "40.00",
                "note": "different reason",
            }),
        ),
    ] {
        let (conflict_status, conflict_body) = send(
            &router,
            "POST",
            &format!("/api/v1/customers/{customer}/credit-refunds"),
            Some(&cookie),
            Some(mismatched),
        )
        .await;
        assert_eq!(
            conflict_status,
            StatusCode::CONFLICT,
            "mismatched refund replay ({label}) must 409: {conflict_body}"
        );
    }
    assert_eq!(
        wallet_movement_count(&pool, customer, "account_payment_refund").await,
        1
    );
}

#[sqlx::test]
async fn credit_refund_reusing_a_receipt_idempotency_key_answers_409_and_writes_nothing(
    pool: PgPool,
) {
    let customer = seed_customer(&pool, "Ana").await;
    let (method, wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    collect_unallocated(
        &router,
        &cookie,
        customer,
        method,
        "100.00",
        Some("shared-key"),
    )
    .await;

    let (status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "shared-key",
            "payment_method_id": method,
            "amount": "20.00",
            "note": "collision with receipt key",
        })),
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        wallet_movement_count(&pool, customer, "account_payment_refund").await,
        0
    );
    assert_eq!(
        wallets::get_wallet(&pool, wallet).await.unwrap().balance,
        dec!(100.00)
    );

    // Reverse direction: a receipt reusing a credit refund's idempotency key
    // must also answer 409 and write no account_payment movement instead of
    // replaying the refund as a receipt.
    let (refund_status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "refund-key",
            "payment_method_id": method,
            "amount": "20.00",
            "note": "refund first",
        })),
    )
    .await;
    assert_eq!(refund_status, StatusCode::CREATED);

    let (receipt_status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "refund-key",
            "payment_method_id": method,
            "amount": "15.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(receipt_status, StatusCode::CONFLICT);
    assert_eq!(
        wallet_movement_count(&pool, customer, "account_payment").await,
        1
    );
    assert_eq!(
        wallets::get_wallet(&pool, wallet).await.unwrap().balance,
        dec!(80.00)
    );
}

#[sqlx::test]
async fn credit_refund_validates_note_key_method_and_amount_precedence(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let (method, _wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    collect_unallocated(&router, &cookie, customer, method, "100.00", None).await;

    // Blank note -> 422.
    let (status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "10.00",
            "note": "   ",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Overlong idempotency key -> 422.
    let (status, problem) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "x".repeat(101),
            "payment_method_id": method,
            "amount": "10.00",
            "note": "valid note",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        problem["detail"],
        "the idempotency key exceeds 100 characters"
    );

    // Non-positive amount -> 422.
    let (status, problem) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "0.00",
            "note": "valid note",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["detail"], "the amount must be positive");

    // Three decimals -> 422.
    let (status, problem) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "10.005",
            "note": "valid note",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        problem["detail"],
        "the amount 10.005 carries more than two decimals"
    );

    // Unknown payment method -> 422.
    let (status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": Uuid::now_v7(),
            "amount": "10.00",
            "note": "valid note",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Inactive payment method -> 422.
    let (inactive_method, _) = seed_method(&pool, "Old Card").await;
    sqlx::query("UPDATE payment_methods SET is_active = false WHERE id = $1")
        .bind(inactive_method)
        .execute(&pool)
        .await
        .expect("deactivate method");
    let (status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": inactive_method,
            "amount": "10.00",
            "note": "valid note",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Unauthenticated -> 401 on both new endpoints.
    let (status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        None,
        Some(json!({
            "payment_method_id": method,
            "amount": "10.00",
            "note": "valid note",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Unknown customer -> 404.
    let (status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{}/credit-refunds", Uuid::now_v7()),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "10.00",
            "note": "valid note",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    assert_eq!(
        wallet_movement_count(&pool, customer, "account_payment_refund").await,
        0
    );
}

// --- S12: Deactivation guard ---------------------------------------------

#[sqlx::test]
async fn cannot_deactivate_customer_with_debt_or_credit_until_settled(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    charge_sale(&pool, customer, sale, dec!(100.00)).await;
    let (method, _wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    // 1. Positive balance (debt = 100.00) -> 409 naming the balance, stays active.
    let (status, problem) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/deactivate"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        problem["detail"].as_str().unwrap_or("").contains("100.00"),
        "conflict detail must name the balance: {problem}"
    );
    assert!(customer_is_active(&pool, customer).await);

    // PATCH with is_active: false enforces the exact same guard.
    let (status, problem) = send(
        &router,
        "PATCH",
        &format!("/api/v1/customers/{customer}"),
        Some(&cookie),
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        problem["detail"].as_str().unwrap_or("").contains("100.00"),
        "PATCH deactivation conflict must name the balance: {problem}"
    );
    assert!(customer_is_active(&pool, customer).await);

    // Editing another field while carrying a balance still works.
    let (status, _) = send(
        &router,
        "PATCH",
        &format!("/api/v1/customers/{customer}"),
        Some(&cookie),
        Some(json!({ "name": "Ana Renamed" })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // 2. Partial payment (60.00) still leaves 40.00 debt -> still 409 naming 40.00!
    collect_unallocated(&router, &cookie, customer, method, "60.00", None).await;
    let (status, problem) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/deactivate"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let detail = problem["detail"].as_str().unwrap_or("");
    assert!(
        detail.contains("40.00"),
        "partial balance must still block deactivation: {problem}"
    );
    assert!(customer_is_active(&pool, customer).await);

    // 3. Collect the remaining 40.00: FIFO settles the sale (balance = 0, available_credit = 0) -> deactivate succeeds!
    collect_unallocated(&router, &cookie, customer, method, "40.00", None).await;

    let (status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/deactivate"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!customer_is_active(&pool, customer).await);
}

#[sqlx::test]
async fn cannot_deactivate_customer_holding_credit_until_refunded(pool: PgPool) {
    let customer = seed_customer(&pool, "Beto").await;
    let (method, _wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    collect_unallocated(&router, &cookie, customer, method, "40.00", None).await;

    // Negative balance (-40.00) -> 409 naming -40.00.
    let (status, problem) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/deactivate"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        problem["detail"].as_str().unwrap_or("").contains("-40.00"),
        "conflict detail must name negative balance: {problem}"
    );
    assert!(customer_is_active(&pool, customer).await);

    // Refund the full 40.00 -> balance = 0, U = 0 -> deactivate now succeeds!
    let (status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "40.00",
            "note": "closing account",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/deactivate"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!customer_is_active(&pool, customer).await);
}

#[sqlx::test]
async fn credit_refund_creates_operational_payment_validates_reference_and_replays_idempotently(
    pool: PgPool,
) {
    let customer = seed_customer(&pool, "Refund Operational").await;
    let (method, wallet_id) = seed_method(&pool, "Bank").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    collect_unallocated(&router, &cookie, customer, method, "100.00", None).await;
    let seq_after_receipt: i64 =
        sqlx::query_scalar("SELECT last_value FROM payments_doc_number_seq")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(seq_after_receipt, 1);

    // 1. Oversized reference_number (>120 chars) -> 400 Bad Request with zero DB side effects.
    let (status, problem) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "cr-too-long",
            "payment_method_id": method,
            "amount": "25.00",
            "note": "return overpayment",
            "reference_number": "X".repeat(121),
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "oversized ref: {problem}");
    assert_eq!(
        wallet_movement_count(&pool, customer, "account_payment_refund").await,
        0
    );
    let seq_after_reject: i64 =
        sqlx::query_scalar("SELECT last_value FROM payments_doc_number_seq")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(seq_after_reject, seq_after_receipt);

    // 2. Fresh credit refund with padded reference_number creates payments + payment_tenders.
    let (status, first) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "cr-op-1",
            "payment_method_id": method,
            "amount": "35.00",
            "note": "  return overpayment  ",
            "reference_number": "  CR-REF-77  ",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "first refund: {first}");
    let op_id: Uuid = first["operational_payment_id"]
        .as_str()
        .expect("operational_payment_id")
        .parse()
        .unwrap();
    let doc_number = first["doc_number"].as_i64().expect("doc_number");
    assert_eq!(doc_number, 2);
    assert_eq!(first["reference_number"], "CR-REF-77");
    let wallet_movement_id: Uuid = first["wallet_movement_id"]
        .as_str()
        .expect("wallet_movement_id")
        .parse()
        .unwrap();

    let (kind, direction, total, p_customer, p_note): (
        String,
        String,
        Decimal,
        Option<Uuid>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT kind, direction, total, customer_id, note FROM payments WHERE id = $1",
    )
    .bind(op_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kind, "customer_credit_refund");
    assert_eq!(direction, "outflow");
    assert_eq!(total, dec!(35.00));
    assert_eq!(p_customer, Some(customer));
    assert_eq!(p_note.as_deref(), Some("return overpayment"));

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
    assert_eq!(t_method, method);
    assert_eq!(t_wallet, wallet_id);
    assert_eq!(t_amount, dec!(35.00));
    assert_eq!(t_line, wallet_movement_id);
    assert_eq!(t_ref.as_deref(), Some("CR-REF-77"));
    assert_eq!(t_note, None);

    // 3. Idempotent replay returns identical metadata without advancing payments_doc_number_seq.
    let seq_before_replay: i64 =
        sqlx::query_scalar("SELECT last_value FROM payments_doc_number_seq")
            .fetch_one(&pool)
            .await
            .unwrap();
    let (status, replay) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "cr-op-1",
            "payment_method_id": method,
            "amount": "35.00",
            "note": "return overpayment",
            "reference_number": "CR-REF-77",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["refund_id"], first["refund_id"]);
    assert_eq!(
        replay["operational_payment_id"],
        first["operational_payment_id"]
    );
    assert_eq!(replay["doc_number"], first["doc_number"]);
    assert_eq!(replay["reference_number"], "CR-REF-77");
    let seq_after_replay: i64 =
        sqlx::query_scalar("SELECT last_value FROM payments_doc_number_seq")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(seq_after_replay, seq_before_replay);

    // 4. Replay with a different or missing reference_number -> 409 Conflict.
    for changed_ref in [json!("CR-REF-99"), Value::Null] {
        let (status, conflict) = send(
            &router,
            "POST",
            &format!("/api/v1/customers/{customer}/credit-refunds"),
            Some(&cookie),
            Some(json!({
                "idempotency_key": "cr-op-1",
                "payment_method_id": method,
                "amount": "35.00",
                "note": "return overpayment",
                "reference_number": changed_ref,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "conflict: {conflict}");
    }

    // 5. Blank reference_number normalizes to null.
    let (status, blank) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "cr-blank-ref",
            "payment_method_id": method,
            "amount": "15.00",
            "note": "second refund",
            "reference_number": "   ",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "blank ref: {blank}");
    assert_eq!(blank["doc_number"], 3);
    assert_eq!(blank["reference_number"], Value::Null);
}

#[sqlx::test]
async fn baseline_credit_refund_without_payments_header_replays_cleanly(pool: PgPool) {
    let customer = seed_customer(&pool, "Baseline Refund Customer").await;
    let (method, wallet_id) = seed_method(&pool, "Cash").await;
    let router = app(pool.clone());
    let (owner_id, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    // Seed unapplied credit via a normal receipt first.
    let (status, receipt) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "60.00",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "seed receipt: {receipt}");
    let receipt_line_id: Uuid = receipt["receipt_id"].as_str().unwrap().parse().unwrap();

    let customer_acct: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM customers WHERE id = $1")
            .bind(customer)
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
    let legacy_hash =
        organox::money::credit_refund_idempotency_hash(method, dec!(20.00), "legacy refund", None);
    let cash_line = organox::ledger::NewJournalLine::credit(
        wallet_acct,
        organox::ledger::JournalLineKind::CashLeg,
        dec!(20.00),
    )
    .with_payment_method(Some(method));
    let refund_line = organox::ledger::NewJournalLine::debit(
        customer_acct,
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
            idempotency_scope: Some(customer_acct),
            idempotency_key: Some("legacy-cr-key"),
            idempotency_hash: Some(&legacy_hash),
            note: Some("legacy refund"),
            created_by: owner_id,
            lines: vec![cash_line, refund_line],
        },
    )
    .await
    .unwrap();
    organox::ledger::insert_allocations(
        &mut tx,
        &[organox::ledger::NewAllocation {
            source_line_id: receipt_line_id,
            target_line_id: refund_line_id,
            amount: dec!(20.00),
        }],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Replay without reference_number matches the legacy hash and returns null payment metadata.
    let (status, replay) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "legacy-cr-key",
            "payment_method_id": method,
            "amount": "20.00",
            "note": "legacy refund",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "legacy replay: {replay}");
    assert_eq!(replay["refund_id"], refund_line_id.to_string());
    assert_eq!(replay["wallet_movement_id"], cash_line_id.to_string());
    assert_eq!(replay["operational_payment_id"], Value::Null);
    assert_eq!(replay["doc_number"], Value::Null);
    assert_eq!(replay["reference_number"], Value::Null);

    // Replay with a reference_number against the legacy hash -> 409 Conflict.
    let (status, conflict) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/credit-refunds"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "legacy-cr-key",
            "payment_method_id": method,
            "amount": "20.00",
            "note": "legacy refund",
            "reference_number": "NEW-CR-REF",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "legacy conflict: {conflict}");
}
