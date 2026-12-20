//! Collections against a customer's account, over HTTP.
//!
//! The endpoint this file pins is where money meets debt: one request writes
//! one `account_payment` wallet movement and one `receipt` ledger entry in the
//! same transaction, and every rejection must leave both books untouched. The
//! rules themselves (the ceiling per sale, the customer binding, the replay)
//! are also pinned at the ledger's own layer in `tests/customer_accounts.rs`;
//! what only HTTP can prove is the status codes, the JSON contract and the
//! 201/200 replay split.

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

async fn seed_customer(pool: &PgPool, name: &str) -> Uuid {
    let mut tx = pool.begin().await.expect("tx");
    let account_id =
        organox::ledger::create_account(&mut tx, organox::ledger::LedgerAccountKind::CustomerAr)
            .await
            .expect("ar account");
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO customers (id, ledger_account_id, name) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(account_id)
        .bind(name)
        .execute(&mut *tx)
        .await
        .expect("customer");
    tx.commit().await.expect("commit");
    id
}

/// A completed sale with no items: enough to own a debt, nothing else. The
/// checkout path already has its own suite; what the collection needs is a
/// sale that owes money, as directly as possible.
async fn seed_completed_sale(pool: &PgPool, customer_id: Uuid, total: Decimal) -> Uuid {
    seed_completed_sale_hours_ago(pool, customer_id, total, 0).await
}

async fn seed_completed_sale_hours_ago(
    pool: &PgPool,
    customer_id: Uuid,
    total: Decimal,
    hours_ago: i32,
) -> Uuid {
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
        VALUES ($1, 'completed', nextval('public.sales_doc_number_seq'), $2, $3, $3, now() - ($4::int * interval '1 hour'), $5, $6)
        "#,
    )
    .bind(id)
    .bind(total)
    .bind(actor)
    .bind(hours_ago)
    .bind(customer_id)
    .bind(name)
    .execute(pool)
    .await
    .expect("sale");

    id
}

/// Put a sale's unpaid part on the account, the way a checkout with
/// `on_account` does. Posts a balanced double-entry `sale_completion` entry.
async fn charge_sale(pool: &PgPool, customer_id: Uuid, sale_id: Uuid, amount: Decimal) {
    let mut tx = pool.begin().await.expect("transaction");
    let actor = seed_actor(pool, "ledger-actor").await;
    let lock = ledger::lock_customer(&mut tx, customer_id)
        .await
        .expect("lock");
    organox::ledger::post_entry(
        &mut tx,
        organox::ledger::NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: organox::ledger::JournalEntryType::SaleCompletion,
            source: organox::ledger::JournalEntrySource::Sale(sale_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![
                organox::ledger::NewJournalLine::debit(
                    lock.account_id(),
                    organox::ledger::JournalLineKind::Charge,
                    amount,
                ),
                organox::ledger::NewJournalLine::credit(
                    organox::ledger::SALES_REVENUE_ACCOUNT_ID,
                    organox::ledger::JournalLineKind::RevenueLeg,
                    amount,
                ),
            ],
        },
    )
    .await
    .expect("charge");
    tx.commit().await.expect("commit");
}

/// A wallet and an active method paying into it.
async fn seed_method(pool: &PgPool, name: &str) -> (Uuid, Uuid) {
    let wallet = wallets::create_wallet(pool, &format!("{name}'s wallet"))
        .await
        .expect("wallet");
    let method = wallets::create_method(
        pool,
        wallets::NewMethod {
            name,
            wallet_id: wallet,
        },
    )
    .await
    .expect("method");
    (method, wallet)
}

/// How many account payments one customer's collections have written: the
/// "nothing was written" assertion of every rejected request below.
async fn account_payment_count(pool: &PgPool, customer_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM journal_lines jl
         JOIN journal_entries je ON je.id = jl.entry_id
         JOIN customers c ON c.ledger_account_id = jl.account_id
         WHERE c.id = $1 AND je.entry_type = 'receipt' AND jl.line_kind = 'payment'",
    )
    .bind(customer_id)
    .fetch_one(pool)
    .await
    .expect("movement count")
}

/// How many ledger entries one customer carries.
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

// --- The collection ------------------------------------------------------

#[sqlx::test]
async fn collecting_money_credits_the_wallet_and_lowers_the_debt(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    charge_sale(&pool, customer, sale, dec!(100.00)).await;
    let (method, wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    let (status, body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "60.00",
            "allocations": [ { "sale_id": sale, "amount": "60.00" } ],
            "note": "first collection",
        })),
    )
    .await;

    assert_eq!(status, StatusCode::CREATED);
    let receipt_id: Uuid = body["receipt_id"]
        .as_str()
        .expect("receipt id")
        .parse()
        .expect("uuid");
    let movement_id: Uuid = body["wallet_movement_id"]
        .as_str()
        .expect("movement id")
        .parse()
        .expect("uuid");

    // The debt went down by what was collected, and the sale keeps owing the
    // rest. Money with two decimals, as a string, like every other amount.
    assert_eq!(body["balance"], "40.00");
    assert_eq!(body["available_credit"], "0.00");
    assert_eq!(body["allocations"][0]["sale_id"], sale.to_string());
    assert_eq!(body["allocations"][0]["outstanding"], "40.00");

    // The two books agree: the ledger says the same numbers the response did.
    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(40.00));
    assert_eq!(position.available_credit, Decimal::ZERO);
    assert_eq!(position.outstanding_total, dec!(40.00));
    assert!(position.is_consistent());

    // The wallet took the money, counted with the new kind's own sign.
    let wallet_balance = wallets::get_wallet(&pool, wallet)
        .await
        .expect("wallet")
        .balance;
    assert_eq!(wallet_balance, dec!(60.00));

    // One balanced receipt journal entry: cash_leg debits wallet, payment credits customer AR.
    let cash_leg = sqlx::query_as::<_, (String, Option<Uuid>, Option<Uuid>, Decimal)>(
        r#"
        SELECT je.entry_type::text, jl.payment_method_id, je.sale_id, jl.debit
        FROM journal_lines jl
        JOIN journal_entries je ON je.id = jl.entry_id
        WHERE jl.id = $1 AND jl.line_kind = 'cash_leg'
        "#,
    )
    .bind(movement_id)
    .fetch_one(&pool)
    .await
    .expect("cash leg");
    assert_eq!(cash_leg.0, "receipt");
    assert_eq!(cash_leg.1, Some(method));
    assert_eq!(cash_leg.2, None, "a receipt cash leg names no sale");
    assert_eq!(cash_leg.3, dec!(60.00));

    // And one payment line on customer AR linking back to that cash_leg via counterpart_line_id.
    let entry = sqlx::query_as::<_, (Uuid, Option<Uuid>, Decimal)>(
        "SELECT c.id, jl.counterpart_line_id, jl.debit - jl.credit
         FROM journal_lines jl
         JOIN customers c ON c.ledger_account_id = jl.account_id
         WHERE jl.id = $1 AND jl.line_kind = 'payment'",
    )
    .bind(receipt_id)
    .fetch_one(&pool)
    .await
    .expect("receipt payment line");
    assert_eq!(entry.0, customer);
    assert_eq!(entry.1, Some(movement_id));
    assert_eq!(entry.2, dec!(-60.00));
}

#[sqlx::test]
async fn a_collection_can_leave_money_unapplied(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    charge_sale(&pool, customer, sale, dec!(100.00)).await;
    let (method, _wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    let (status, body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "150.00",
            "allocations": [ { "sale_id": sale, "amount": "60.00" } ],
        })),
    )
    .await;

    // Explicit 60.00 plus FIFO fallback of 40.00 settles the sale completely;
    // only the remaining 50.00 surplus becomes available credit.
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["balance"], "-50.00");
    assert_eq!(body["available_credit"], "50.00");
    assert_eq!(body["allocations"][0]["outstanding"], "0.00");

    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.available_credit, dec!(50.00));
    assert_eq!(position.outstanding_total, Decimal::ZERO);
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn a_replayed_collection_answers_200_and_writes_nothing(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    charge_sale(&pool, customer, sale, dec!(100.00)).await;
    let (method, wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    let body = json!({
        "idempotency_key": "till-close-1",
        "payment_method_id": method,
        "amount": "60.00",
        "allocations": [ { "sale_id": sale, "amount": "60.00" } ],
    });

    let (fresh_status, fresh) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(body.clone()),
    )
    .await;
    assert_eq!(fresh_status, StatusCode::CREATED);

    // The same key again: the first receipt is the answer, 200 says it was
    // not created again, and the money moved once.
    let (replayed_status, replayed) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(body),
    )
    .await;
    assert_eq!(replayed_status, StatusCode::OK);
    assert_eq!(replayed["receipt_id"], fresh["receipt_id"]);

    assert_eq!(account_payment_count(&pool, customer).await, 1);
    assert_eq!(
        entry_count(&pool, customer).await,
        2,
        "the charge and one receipt"
    );

    let wallet_balance = wallets::get_wallet(&pool, wallet)
        .await
        .expect("wallet")
        .balance;
    assert_eq!(wallet_balance, dec!(60.00), "the replay collected twice");

    // Reusing the same idempotency key with a different amount, allocations,
    // or note must return 409 Conflict instead of silently replaying.
    for (label, mismatched) in [
        (
            "different amount",
            json!({
                "idempotency_key": "till-close-1",
                "payment_method_id": method,
                "amount": "70.00",
                "allocations": [ { "sale_id": sale, "amount": "60.00" } ],
            }),
        ),
        (
            "different allocations",
            json!({
                "idempotency_key": "till-close-1",
                "payment_method_id": method,
                "amount": "60.00",
                "allocations": [],
            }),
        ),
        (
            "different note",
            json!({
                "idempotency_key": "till-close-1",
                "payment_method_id": method,
                "amount": "60.00",
                "allocations": [ { "sale_id": sale, "amount": "60.00" } ],
                "note": "changed note",
            }),
        ),
    ] {
        let (conflict_status, conflict_body) = send(
            &router,
            "POST",
            &format!("/api/v1/customers/{customer}/receipts"),
            Some(&cookie),
            Some(mismatched),
        )
        .await;
        assert_eq!(
            conflict_status,
            StatusCode::CONFLICT,
            "mismatched replay ({label}) must 409: {conflict_body}"
        );
    }
    assert_eq!(account_payment_count(&pool, customer).await, 1);
    assert_eq!(entry_count(&pool, customer).await, 2);
}

#[sqlx::test]
async fn a_collection_cannot_allocate_more_than_the_sale_owes(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    charge_sale(&pool, customer, sale, dec!(100.00)).await;
    let (method, wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    let (status, body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "100.00",
            "allocations": [ { "sale_id": sale, "amount": "150.00" } ],
        })),
    )
    .await;

    // The ceiling per sale, with the sentence an operator can act on.
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body["detail"],
        "the allocation of 150.00 exceeds the 100.00 this sale still owes"
    );

    // A rejected collection leaves no movement, no entry, no wallet change.
    assert_eq!(account_payment_count(&pool, customer).await, 0);
    assert_eq!(entry_count(&pool, customer).await, 1, "only the charge");
    let wallet_balance = wallets::get_wallet(&pool, wallet)
        .await
        .expect("wallet")
        .balance;
    assert_eq!(wallet_balance, Decimal::ZERO);
}

#[sqlx::test]
async fn a_collection_cannot_be_made_with_an_inactive_method(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    charge_sale(&pool, customer, sale, dec!(100.00)).await;
    let (method, wallet) = seed_method(&pool, "Retired card").await;

    sqlx::query("UPDATE payment_methods SET is_active = false WHERE id = $1")
        .bind(method)
        .execute(&pool)
        .await
        .expect("deactivate");

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    let (status, body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "60.00",
            "allocations": [ { "sale_id": sale, "amount": "60.00" } ],
        })),
    )
    .await;

    // The same wording the checkout uses: one sentence for a method that is
    // unknown and one that was switched off.
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["detail"], "the payment method is unknown or inactive");

    assert_eq!(account_payment_count(&pool, customer).await, 0);
    assert_eq!(entry_count(&pool, customer).await, 1, "only the charge");
    let wallet_balance = wallets::get_wallet(&pool, wallet)
        .await
        .expect("wallet")
        .balance;
    assert_eq!(wallet_balance, Decimal::ZERO);
}

#[sqlx::test]
async fn a_collection_for_an_unknown_customer_answers_404(pool: PgPool) {
    let (method, _wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    let (status, _body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{}/receipts", Uuid::now_v7()),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "60.00",
            "allocations": [],
        })),
    )
    .await;

    assert_eq!(status, StatusCode::NOT_FOUND);

    let movements: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries WHERE entry_type = 'receipt'")
            .fetch_one(&pool)
            .await
            .expect("movement count");
    assert_eq!(movements, 0);
}

#[sqlx::test]
async fn a_collection_cannot_pay_another_customers_sale(pool: PgPool) {
    let ana = seed_customer(&pool, "Ana").await;
    let beto = seed_customer(&pool, "Beto").await;
    let beto_sale = seed_completed_sale(&pool, beto, dec!(100.00)).await;
    charge_sale(&pool, beto, beto_sale, dec!(100.00)).await;
    let (method, wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    let (status, body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{ana}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "60.00",
            "allocations": [ { "sale_id": beto_sale, "amount": "60.00" } ],
        })),
    )
    .await;

    // Paying somebody else's sale with your money would move a debt between
    // two people, which is worse than losing the row.
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["detail"], "that sale belongs to another customer");

    assert_eq!(account_payment_count(&pool, ana).await, 0);
    assert_eq!(entry_count(&pool, ana).await, 0);
    let wallet_balance = wallets::get_wallet(&pool, wallet)
        .await
        .expect("wallet")
        .balance;
    assert_eq!(wallet_balance, Decimal::ZERO);
}

/// `numeric(14, 2)` cannot hold more than this, and a value the column cannot
/// store must be a sentence, not a database overflow — the same lesson the
/// credit limit learned in review.
#[sqlx::test]
async fn an_amount_beyond_the_column_is_rejected(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let (method, wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    let (status, body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "1000000000000.00",
            "allocations": [],
        })),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["detail"], "the amount must be at most 999999999999.99");

    assert_eq!(account_payment_count(&pool, customer).await, 0);
    let wallet_balance = wallets::get_wallet(&pool, wallet)
        .await
        .expect("wallet")
        .balance;
    assert_eq!(wallet_balance, Decimal::ZERO);
}

// --- HTTP helpers --------------------------------------------------------

/// Log in through the real route and keep the cookie header it sets.
async fn login(router: &axum::Router, email: &str, password: &str) -> String {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"username": email, "password": password}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "login must succeed");
    response
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(|value| value.split(';').next().unwrap_or_default().to_string())
        .collect::<Vec<_>>()
        .join("; ")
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
    let request = match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };

    let response = router.clone().oneshot(request).await.unwrap();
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

/// Blank idempotency keys are rejected with 422 (matching credit_notes and
/// purchase_returns), and the database CHECK constraint refuses blank strings
/// even on direct SQL writes.
#[sqlx::test]
async fn a_blank_idempotency_key_is_rejected(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    charge_sale(&pool, customer, sale, dec!(100.00)).await;
    let (method, wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    for blank in ["", "   "] {
        let (status, problem) = send(
            &router,
            "POST",
            &format!("/api/v1/customers/{customer}/receipts"),
            Some(&cookie),
            Some(json!({
                "idempotency_key": blank,
                "payment_method_id": method,
                "amount": "10.00",
                "allocations": [],
            })),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["detail"], "an idempotency key cannot be blank");
    }

    assert_eq!(account_payment_count(&pool, customer).await, 0);
    let wallet_balance = wallets::get_wallet(&pool, wallet)
        .await
        .expect("wallet")
        .balance;
    assert_eq!(wallet_balance, Decimal::ZERO);

    // Direct SQL write with a blank key is also rejected by the DB CHECK constraint.
    let customer_account: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM customers WHERE id = $1")
            .bind(customer)
            .fetch_one(&pool)
            .await
            .expect("customer ledger account");
    let db_err = sqlx::query(
        "INSERT INTO journal_entries
            (id, entry_type, idempotency_scope, idempotency_key, created_by)
         VALUES ($1, 'receipt', $2, '   ', $3)",
    )
    .bind(Uuid::now_v7())
    .bind(customer_account)
    .bind(owner)
    .execute(&pool)
    .await
    .expect_err("DB CHECK must refuse blank journal_entries.idempotency_key");
    let constraint = db_err
        .as_database_error()
        .and_then(|e| e.constraint())
        .unwrap_or_default();
    assert_eq!(constraint, "journal_entries_idempotency_pair");
}

/// The contract publishes a 100-character cap. utoipa attributes do not
/// validate, so the endpoint has to.
#[sqlx::test]
async fn an_idempotency_key_beyond_the_contract_is_rejected(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let (method, _wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    let (status, problem) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "k".repeat(101),
            "payment_method_id": method,
            "amount": "10.00",
            "allocations": [],
        })),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        problem["detail"],
        "the idempotency key exceeds 100 characters"
    );
    assert_eq!(account_payment_count(&pool, customer).await, 0);
}

/// The endpoint publishes a 422 for a bad amount, so it owes the sentence: the
/// ledger's own guards run only after the movement exists.
#[sqlx::test]
async fn a_non_positive_or_sub_cent_amount_is_rejected(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let (method, _wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    // The precedence is part of what the boundary says: sign first, then
    // precision, then magnitude. Each sentence is pinned, not just the status,
    // and the last row breaks two rules at once — a negative sub-cent amount —
    // to prove the order is real: the sign sentence wins because the amount
    // never reaches the domain where precision is measured.
    for (amount, detail) in [
        ("0.00", "the amount must be positive"),
        ("-5.00", "the amount must be positive"),
        ("10.005", "the amount 10.005 carries more than two decimals"),
        ("-0.005", "the amount must be positive"),
    ] {
        let (status, problem) = send(
            &router,
            "POST",
            &format!("/api/v1/customers/{customer}/receipts"),
            Some(&cookie),
            Some(json!({
                "payment_method_id": method,
                "amount": amount,
                "allocations": [],
            })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{amount} was accepted as a collection"
        );
        assert_eq!(problem["detail"], detail, "wrong sentence for {amount}");
    }

    assert_eq!(account_payment_count(&pool, customer).await, 0);
}

/// Idempotency keys are trimmed like in credit_notes and purchase_returns:
/// surrounding whitespace is not part of the identity, so `"  padded  "` and
/// `"padded"` refer to the same collection.
#[sqlx::test]
async fn a_padded_key_is_trimmed_and_replays_its_trimmed_form(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    charge_sale(&pool, customer, sale, dec!(100.00)).await;
    let (method, _wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    let collect = |key: &'static str| {
        let body = json!({
            "idempotency_key": key,
            "payment_method_id": method,
            "amount": "10.00",
            "allocations": [],
        });
        let router = router.clone();
        let cookie = cookie.clone();
        async move {
            send(
                &router,
                "POST",
                &format!("/api/v1/customers/{customer}/receipts"),
                Some(&cookie),
                Some(body),
            )
            .await
        }
    };

    let (first, first_body) = collect("  padded  ").await;
    assert_eq!(first, StatusCode::CREATED);

    let (same, same_body) = collect("  padded  ").await;
    assert_eq!(same, StatusCode::OK, "a padded key must replay itself");
    assert_eq!(same_body["receipt_id"], first_body["receipt_id"]);

    let (trimmed, trimmed_body) = collect("padded").await;
    assert_eq!(
        trimmed,
        StatusCode::OK,
        "trimmed form must replay the original padded key"
    );
    assert_eq!(trimmed_body["receipt_id"], first_body["receipt_id"]);

    assert_eq!(account_payment_count(&pool, customer).await, 1);

    let stored_key: Option<String> = sqlx::query_scalar(
        "SELECT je.idempotency_key
         FROM journal_entries je
         JOIN customers c ON c.ledger_account_id = je.idempotency_scope
         WHERE c.id = $1 AND je.entry_type = 'receipt'",
    )
    .bind(customer)
    .fetch_one(&pool)
    .await
    .expect("stored key");
    assert_eq!(stored_key.as_deref(), Some("padded"));
}

/// The cap measures trimmed characters, so a key of exactly the limit is accepted.
#[sqlx::test]
async fn a_key_of_exactly_the_cap_is_accepted(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let (method, _wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    let (status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "k".repeat(100),
            "payment_method_id": method,
            "amount": "10.00",
            "allocations": [],
        })),
    )
    .await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(account_payment_count(&pool, customer).await, 1);
}

/// Because surrounding whitespace is trimmed before measuring the 100-character
/// cap, a 99-character key with outer spaces fits (and a 101-character trimmed
/// key is rejected).
#[sqlx::test]
async fn a_key_is_measured_after_trimming(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let (method, _wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    let fits = format!(" {} ", "k".repeat(99));
    let (status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": fits,
            "payment_method_id": method,
            "amount": "10.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let too_long = format!(" {} ", "k".repeat(101));
    let (status, problem) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": too_long,
            "payment_method_id": method,
            "amount": "10.00",
            "allocations": [],
        })),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        problem["detail"],
        "the idempotency key exceeds 100 characters"
    );
    assert_eq!(account_payment_count(&pool, customer).await, 1);
}

/// The cap measures characters, not bytes: a key of 100 accented
/// characters is 200 bytes on the wire, and the contract says characters.
/// This is what pins the unit the wording names — a byte-wise cap would
/// refuse keys the contract promised, and an untested cap is a wish.
#[sqlx::test]
async fn a_multibyte_key_is_capped_in_characters_not_bytes(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let (method, _wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    let exact = "é".repeat(100);
    assert_eq!(exact.chars().count(), 100);
    assert_eq!(exact.len(), 200, "the fixture must be multi-byte");

    let (status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": exact,
            "payment_method_id": method,
            "amount": "10.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "100 characters were refused although the cap says characters"
    );
    assert_eq!(account_payment_count(&pool, customer).await, 1);

    // One character over is refused with the same sentence as any other
    // over-long key, and the refusal costs no write.
    let over = "é".repeat(101);
    let (status, problem) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": over,
            "payment_method_id": method,
            "amount": "10.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        problem["detail"],
        "the idempotency key exceeds 100 characters"
    );
    assert_eq!(account_payment_count(&pool, customer).await, 1);
}

#[sqlx::test]
async fn receipt_allocation_rejects_decimal_max_without_panicking(pool: PgPool) {
    let (actor, password) = seed_owner(&pool).await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &password).await;
    let (method, _wallet) = seed_method(&pool, "Cash").await;
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    charge_sale(&pool, customer, sale, dec!(100.00)).await;

    // Allocation exceeding numeric(14,2) on POST /receipts -> 422 and no wallet movement.
    let (status, _) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "50.00",
            "allocations": [{ "sale_id": sale, "amount": Decimal::MAX.to_string() }],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(account_payment_count(&pool, customer).await, 0);

    // Partial allocation followed by direct allocate(Decimal::MAX) must return AmountTooLarge, not panic.
    let (status, created) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "50.00",
            "allocations": [{ "sale_id": sale, "amount": "10.00" }],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let _ = created;
    let (wallet_id, wallet_account_id): (Uuid, Uuid) = sqlx::query_as(
        "SELECT w.id, w.ledger_account_id
         FROM payment_methods pm
         JOIN wallets w ON w.id = pm.wallet_id
         WHERE pm.id = $1",
    )
    .bind(method)
    .fetch_one(&pool)
    .await
    .unwrap();

    let mut tx = pool.begin().await.unwrap();
    let lock = ledger::lock_customer(&mut tx, customer).await.unwrap();
    let res = organox::customer_accounts::repository::record_receipt(
        &mut tx,
        &lock,
        organox::customer_accounts::repository::NewReceipt {
            wallet_id,
            wallet_account_id,
            payment_method_id: method,
            amount: dec!(10.00),
            allocations: &[(sale, Decimal::MAX)],
            idempotency_key: None,
            idempotency_hash: None,
            reference_number: None,
            note: None,
            created_by: actor,
        },
    )
    .await;
    assert!(matches!(
        res,
        Err(organox::customer_accounts::repository::RepoError::AmountTooLarge { .. })
    ));
}

#[sqlx::test]
async fn a_collection_with_omitted_or_empty_allocations_auto_allocates_oldest_first(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana FIFO").await;
    let s1 = seed_completed_sale_hours_ago(&pool, customer, dec!(100.00), 2).await;
    let s2 = seed_completed_sale_hours_ago(&pool, customer, dec!(80.00), 1).await;
    charge_sale(&pool, customer, s1, dec!(100.00)).await;
    charge_sale(&pool, customer, s2, dec!(80.00)).await;
    let (method, _wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    // 1. Omitted `allocations` key settles oldest sale s1 (100) + 20 of s2.
    let (status, first) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "120.00",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "omitted allocations: {first}");
    assert_eq!(first["balance"], "60.00");
    assert_eq!(first["available_credit"], "0.00");
    let allocs = first["allocations"].as_array().expect("allocations");
    assert_eq!(allocs.len(), 2);
    assert_eq!(allocs[0]["sale_id"], s1.to_string());
    assert_eq!(allocs[0]["outstanding"], "0.00");
    assert_eq!(allocs[1]["sale_id"], s2.to_string());
    assert_eq!(allocs[1]["outstanding"], "60.00");

    // 2. Explicit `allocations: []` finishes settling s2 (remaining 60).
    let (status, second) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "60.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "empty allocations: {second}");
    assert_eq!(second["balance"], "0.00");
    assert_eq!(second["available_credit"], "0.00");
    let allocs2 = second["allocations"].as_array().expect("allocations2");
    assert_eq!(allocs2.len(), 1);
    assert_eq!(allocs2[0]["sale_id"], s2.to_string());
    assert_eq!(allocs2[0]["outstanding"], "0.00");

    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn partial_explicit_allocation_merges_with_fifo_remainder_across_sales(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana Merge").await;
    let s1 = seed_completed_sale_hours_ago(&pool, customer, dec!(100.00), 2).await;
    let s2 = seed_completed_sale_hours_ago(&pool, customer, dec!(100.00), 1).await;
    charge_sale(&pool, customer, s1, dec!(100.00)).await;
    charge_sale(&pool, customer, s2, dec!(100.00)).await;
    let (method, _wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    // Pay 120 with explicit 30 on s1 -> remaining 90 allocates 70 to s1 (merged!) + 20 to s2.
    let (status, body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "120.00",
            "allocations": [{ "sale_id": s1, "amount": "30.00" }],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "merged fifo: {body}");
    assert_eq!(body["balance"], "80.00");
    assert_eq!(body["available_credit"], "0.00");
    let allocs = body["allocations"].as_array().expect("allocations");
    assert_eq!(allocs.len(), 2, "must merge same sale without duplicates");
    assert_eq!(allocs[0]["sale_id"], s1.to_string());
    assert_eq!(allocs[0]["outstanding"], "0.00");
    assert_eq!(allocs[1]["sale_id"], s2.to_string());
    assert_eq!(allocs[1]["outstanding"], "80.00");

    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.available_credit, Decimal::ZERO);
    assert_eq!(position.outstanding_total, dec!(80.00));
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn overpayment_settles_all_open_sales_fifo_and_leaves_exact_surplus_credit(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana Surplus").await;
    let s1 = seed_completed_sale_hours_ago(&pool, customer, dec!(70.00), 2).await;
    let s2 = seed_completed_sale_hours_ago(&pool, customer, dec!(50.00), 1).await;
    charge_sale(&pool, customer, s1, dec!(70.00)).await;
    charge_sale(&pool, customer, s2, dec!(50.00)).await;
    let (method, _wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    let (status, body) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method,
            "amount": "155.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "overpayment: {body}");
    assert_eq!(body["balance"], "-35.00");
    assert_eq!(body["available_credit"], "35.00");
    let allocs = body["allocations"].as_array().expect("allocations");
    assert_eq!(allocs.len(), 2);
    assert_eq!(allocs[0]["outstanding"], "0.00");
    assert_eq!(allocs[1]["outstanding"], "0.00");

    let position = ledger::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.outstanding_total, Decimal::ZERO);
    assert_eq!(position.available_credit, dec!(35.00));
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn replayed_fifo_collection_returns_same_allocations(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana Replay").await;
    let s1 = seed_completed_sale(&pool, customer, dec!(80.00)).await;
    charge_sale(&pool, customer, s1, dec!(80.00)).await;
    let (method, _wallet) = seed_method(&pool, "Cash").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    let payload = json!({
        "idempotency_key": "fifo-replay-1",
        "payment_method_id": method,
        "amount": "50.00",
    });

    let (s_first, first) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(payload.clone()),
    )
    .await;
    assert_eq!(s_first, StatusCode::CREATED, "first: {first}");
    assert_eq!(first["allocations"].as_array().unwrap().len(), 1);
    assert_eq!(first["allocations"][0]["sale_id"], s1.to_string());
    assert_eq!(first["allocations"][0]["outstanding"], "30.00");

    let (s_replay, replay) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(payload),
    )
    .await;
    assert_eq!(s_replay, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["receipt_id"], first["receipt_id"]);
    assert_eq!(replay["allocations"], first["allocations"]);
}

#[sqlx::test]
async fn receipt_creates_operational_payment_validates_reference_and_replays_idempotently(
    pool: PgPool,
) {
    let customer = seed_customer(&pool, "Ana Operational").await;
    let s1 = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    charge_sale(&pool, customer, s1, dec!(100.00)).await;
    let (method, wallet_id) = seed_method(&pool, "Bank").await;

    let router = app(pool.clone());
    let (_owner, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

    // 1. Oversized reference_number (>120 chars) -> 400 Bad Request with zero DB side effects.
    let (status, problem) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "rcpt-too-long",
            "payment_method_id": method,
            "amount": "40.00",
            "reference_number": "R".repeat(121),
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "oversized ref: {problem}");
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

    // 2. Fresh receipt with padded reference_number creates payments + payment_tenders.
    let (status, first) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "rcpt-op-1",
            "payment_method_id": method,
            "amount": "40.00",
            "allocations": [{ "sale_id": s1, "amount": "40.00" }],
            "reference_number": "  TRF-9001  ",
            "note": "  wire receipt  ",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "first receipt: {first}");
    let op_id: Uuid = first["operational_payment_id"]
        .as_str()
        .expect("operational_payment_id")
        .parse()
        .unwrap();
    let doc_number = first["doc_number"].as_i64().expect("doc_number");
    assert_eq!(doc_number, 1);
    assert_eq!(first["reference_number"], "TRF-9001");
    let wallet_movement_id: Uuid = first["wallet_movement_id"]
        .as_str()
        .expect("wallet_movement_id")
        .parse()
        .unwrap();

    // Verify DB rows in payments and payment_tenders.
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
    assert_eq!(kind, "customer_receipt");
    assert_eq!(direction, "inflow");
    assert_eq!(total, dec!(40.00));
    assert_eq!(p_customer, Some(customer));
    assert_eq!(p_note.as_deref(), Some("wire receipt"));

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
    assert_eq!(t_amount, dec!(40.00));
    assert_eq!(t_line, wallet_movement_id);
    assert_eq!(t_ref.as_deref(), Some("TRF-9001"));
    assert_eq!(t_note, None);

    // 3. Idempotent replay returns identical metadata without advancing payments_doc_number_seq.
    let seq_before: i64 = sqlx::query_scalar("SELECT last_value FROM payments_doc_number_seq")
        .fetch_one(&pool)
        .await
        .unwrap();
    let (status, replay) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "rcpt-op-1",
            "payment_method_id": method,
            "amount": "40.00",
            "allocations": [{ "sale_id": s1, "amount": "40.00" }],
            "reference_number": "TRF-9001",
            "note": "wire receipt",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["receipt_id"], first["receipt_id"]);
    assert_eq!(
        replay["operational_payment_id"],
        first["operational_payment_id"]
    );
    assert_eq!(replay["doc_number"], first["doc_number"]);
    assert_eq!(replay["reference_number"], "TRF-9001");
    let seq_after: i64 = sqlx::query_scalar("SELECT last_value FROM payments_doc_number_seq")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(seq_after, seq_before, "replay must not consume sequence");

    // 4. Replay with a different reference_number (or omitted reference_number) -> 409 Conflict.
    for changed_ref in [json!("TRF-9002"), Value::Null] {
        let (status, conflict) = send(
            &router,
            "POST",
            &format!("/api/v1/customers/{customer}/receipts"),
            Some(&cookie),
            Some(json!({
                "idempotency_key": "rcpt-op-1",
                "payment_method_id": method,
                "amount": "40.00",
                "allocations": [{ "sale_id": s1, "amount": "40.00" }],
                "reference_number": changed_ref,
                "note": "wire receipt",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "conflict: {conflict}");
    }

    // 5. Blank reference_number normalizes to null, and replaying with Some("REF-X") -> 409.
    let (status, blank) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "rcpt-blank-ref",
            "payment_method_id": method,
            "amount": "20.00",
            "reference_number": "   \t ",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "blank ref: {blank}");
    assert_eq!(blank["doc_number"], 2);
    assert_eq!(blank["reference_number"], Value::Null);

    let (status, conflict) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "rcpt-blank-ref",
            "payment_method_id": method,
            "amount": "20.00",
            "reference_number": "REF-LATER",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "blank->some ref: {conflict}");
}

#[sqlx::test]
async fn baseline_receipt_without_payments_header_replays_cleanly(pool: PgPool) {
    let customer = seed_customer(&pool, "Baseline Receipt Customer").await;
    let (method, wallet_id) = seed_method(&pool, "Cash").await;
    let router = app(pool.clone());
    let (owner_id, owner_password) = seed_owner(&pool).await;
    let cookie = login(&router, "owner", &owner_password).await;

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

    // Post a legacy baseline receipt directly in journal_entries with NO payments header.
    let legacy_hash = organox::money::payment_idempotency_hash(
        method,
        dec!(25.00),
        &[],
        Some("legacy receipt"),
        None,
    );
    let cash_line = organox::ledger::NewJournalLine::debit(
        wallet_acct,
        organox::ledger::JournalLineKind::CashLeg,
        dec!(25.00),
    )
    .with_payment_method(Some(method));
    let payment_line = organox::ledger::NewJournalLine::credit(
        customer_acct,
        organox::ledger::JournalLineKind::Payment,
        dec!(25.00),
    )
    .with_counterpart(cash_line.id);
    let cash_line_id = cash_line.id;
    let payment_line_id = payment_line.id;

    let mut tx = pool.begin().await.unwrap();
    organox::ledger::post_entry(
        &mut tx,
        organox::ledger::NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: organox::ledger::JournalEntryType::Receipt,
            source: organox::ledger::JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: Some(customer_acct),
            idempotency_key: Some("legacy-rcpt-key"),
            idempotency_hash: Some(&legacy_hash),
            note: Some("legacy receipt"),
            created_by: owner_id,
            lines: vec![cash_line, payment_line],
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Replay without reference_number matches the legacy hash and returns null payment metadata.
    let (status, replay) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "legacy-rcpt-key",
            "payment_method_id": method,
            "amount": "25.00",
            "note": "legacy receipt",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "legacy replay: {replay}");
    assert_eq!(replay["receipt_id"], payment_line_id.to_string());
    assert_eq!(replay["wallet_movement_id"], cash_line_id.to_string());
    assert_eq!(replay["operational_payment_id"], Value::Null);
    assert_eq!(replay["doc_number"], Value::Null);
    assert_eq!(replay["reference_number"], Value::Null);

    // Replay adding a reference_number against the legacy hash returns 409 Conflict.
    let (status, conflict) = send(
        &router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(&cookie),
        Some(json!({
            "idempotency_key": "legacy-rcpt-key",
            "payment_method_id": method,
            "amount": "25.00",
            "note": "legacy receipt",
            "reference_number": "NEW-REF",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "legacy conflict: {conflict}");
}
