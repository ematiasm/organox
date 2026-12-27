//! Integration tests for T4b (S4, S6): owner-only `employee_payment` reversal,
//! shared operational payments read redaction, search side-channel prevention,
//! and wallet movement redaction for managers.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use organox::auth::model::Role;
use organox::auth::repository::{self, NewUser};
use organox::auth::{password, validation};
use organox::ledger::{
    self, JournalEntrySource, JournalEntryType, JournalLineKind, NewAllocation, NewJournalEntry,
    NewJournalLine, PAYROLL_EXPENSES_ACCOUNT_ID,
};
use organox::payments::{self, NewOperationalPayment, NewPaymentTender, OperationalPaymentKind};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::common::{app, test_password};

async fn send(
    pool: &PgPool,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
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
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, parsed)
}

async fn login(pool: &PgPool, username: &str, role: Role) -> (Uuid, String) {
    let (user_id, password) = crate::common::seed_user_with_password(pool, username, role).await;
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
    assert_eq!(resp.status(), StatusCode::OK);
    let cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    (user_id, cookie)
}

async fn seed_employee_user(pool: &PgPool, username: &str, display_name: &str) -> Uuid {
    let parsed_username = validation::ValidatedUsername::parse(username).expect("username");
    let parsed_display =
        validation::ValidatedDisplayName::parse(display_name).expect("display name");
    let password = test_password();
    let hash = password::hash(&password).expect("hash");
    repository::create_user(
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
    .expect("create employee user")
}

async fn create_wallet_and_method(pool: &PgPool, cookie: &str, label: &str) -> (Uuid, Uuid, Uuid) {
    let (status, wallet) = send(
        pool,
        Method::POST,
        "/api/v1/wallets",
        Some(cookie),
        Some(json!({ "name": format!("{label} Wallet") })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "wallet: {wallet}");
    let wallet_id = Uuid::parse_str(wallet["id"].as_str().unwrap()).unwrap();

    let (status, method) = send(
        pool,
        Method::POST,
        "/api/v1/payment-methods",
        Some(cookie),
        Some(json!({ "name": format!("{label} Method"), "wallet_id": wallet_id })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "method: {method}");
    let method_id = Uuid::parse_str(method["id"].as_str().unwrap()).unwrap();
    let wallet_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(pool)
            .await
            .unwrap();
    (wallet_id, wallet_account_id, method_id)
}

async fn create_profile(
    pool: &PgPool,
    owner_cookie: &str,
    user_id: Uuid,
    base_pay: &str,
) -> (Uuid, Uuid) {
    let (status, body) = send(
        pool,
        Method::POST,
        "/api/v1/payroll/profiles",
        Some(owner_cookie),
        Some(json!({
            "user_id": user_id,
            "pay_frequency": "monthly",
            "base_salary": base_pay,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "profile: {body}");
    let profile_id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    let account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM payroll_profiles WHERE id = $1")
            .bind(profile_id)
            .fetch_one(pool)
            .await
            .unwrap();
    (profile_id, account_id)
}

async fn seed_settlement(
    pool: &PgPool,
    actor: Uuid,
    profile_id: Uuid,
    profile_account_id: Uuid,
    amount: Decimal,
) -> (Uuid, i64, Uuid) {
    let mut tx = pool.begin().await.unwrap();
    let settlement_id = Uuid::now_v7();
    let (doc_number,): (i64,) = sqlx::query_as(
        "INSERT INTO payroll_settlements
            (id, payroll_profile_id, period_start, period_end, settlement_date,
             base_amount, additions_total, deductions_total, net_total, created_by)
         VALUES ($1, $2, DATE '2026-01-01', DATE '2026-01-31', DATE '2026-01-31',
                 $3, 0.00, 0.00, $3, $4)
         RETURNING doc_number",
    )
    .bind(settlement_id)
    .bind(profile_id)
    .bind(amount)
    .bind(actor)
    .fetch_one(&mut *tx)
    .await
    .unwrap();

    let expense_line = NewJournalLine::debit(
        PAYROLL_EXPENSES_ACCOUNT_ID,
        JournalLineKind::ExpenseLeg,
        amount,
    );
    let charge_line = NewJournalLine::credit(profile_account_id, JournalLineKind::Charge, amount);
    let charge_line_id = charge_line.id;
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::Payroll,
            source: JournalEntrySource::PayrollSettlement(settlement_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("Payroll accrual"),
            created_by: actor,
            lines: vec![expense_line, charge_line],
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    (settlement_id, doc_number, charge_line_id)
}

struct SeededEmployeePayment {
    payment_id: Uuid,
    entry_id: Uuid,
    payment_line_id: Uuid,
    document_number: i64,
}

#[allow(clippy::too_many_arguments)]
async fn seed_employee_payment(
    pool: &PgPool,
    actor: Uuid,
    profile_id: Uuid,
    profile_account_id: Uuid,
    wallet_id: Uuid,
    wallet_account_id: Uuid,
    method_id: Uuid,
    settlement_id: Option<Uuid>,
    amount: Decimal,
    entry_note: &str,
    payment_note: Option<&str>,
    tender_reference: Option<&str>,
    tender_note: Option<&str>,
) -> SeededEmployeePayment {
    let mut tx = pool.begin().await.unwrap();
    let entry_id = Uuid::now_v7();

    let cash_line = NewJournalLine::credit(wallet_account_id, JournalLineKind::CashLeg, amount)
        .with_payment_method(Some(method_id));
    let cash_line_id = cash_line.id;
    let payment_line = NewJournalLine::debit(profile_account_id, JournalLineKind::Payment, amount)
        .with_counterpart(cash_line_id);
    let payment_line_id = payment_line.id;

    let source = match settlement_id {
        Some(id) => JournalEntrySource::PayrollSettlement(id),
        None => JournalEntrySource::None,
    };
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: entry_id,
            entry_type: JournalEntryType::Payment,
            source,
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some(entry_note),
            created_by: actor,
            lines: vec![cash_line, payment_line],
        },
    )
    .await
    .unwrap();

    let recorded = payments::insert_operational_payment(
        &mut tx,
        NewOperationalPayment {
            kind: OperationalPaymentKind::EmployeePayment,
            journal_entry_id: entry_id,
            customer_id: None,
            supplier_id: None,
            sale_id: None,
            purchase_id: None,
            credit_note_id: None,
            purchase_return_id: None,
            expense_id: None,
            payroll_profile_id: Some(profile_id),
            payroll_settlement_id: settlement_id,
            note: payment_note.map(str::to_string),
            created_by: actor,
            tenders: vec![NewPaymentTender {
                payment_method_id: method_id,
                wallet_id,
                amount,
                journal_line_id: cash_line_id,
                reference_number: tender_reference.map(str::to_string),
                note: tender_note.map(str::to_string),
            }],
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    SeededEmployeePayment {
        payment_id: recorded.id,
        entry_id,
        payment_line_id,
        document_number: recorded.doc_number,
    }
}

async fn allocate(pool: &PgPool, source_line_id: Uuid, target_line_id: Uuid, amount: Decimal) {
    let mut tx = pool.begin().await.unwrap();
    ledger::insert_allocations(
        &mut tx,
        &[NewAllocation {
            source_line_id,
            target_line_id,
            amount,
        }],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn wallet_balance(pool: &PgPool, cookie: &str, wallet_id: Uuid) -> String {
    let (status, body) = send(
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

async fn profile_balances(pool: &PgPool, owner_cookie: &str, profile_id: Uuid) -> Value {
    let (status, body) = send(
        pool,
        Method::GET,
        &format!("/api/v1/payroll/profiles/{profile_id}/ledger"),
        Some(owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "profile ledger: {body}");
    body
}

async fn settlement_balance(pool: &PgPool, settlement_id: Uuid) -> (Decimal, Decimal, String) {
    sqlx::query_as(
        "SELECT paid_total, outstanding_total, status
         FROM ledger_payroll_settlement_balances
         WHERE settlement_id = $1",
    )
    .bind(settlement_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn ledger_counts(pool: &PgPool) -> (i64, i64, i64, i64) {
    let entries: i64 = sqlx::query_scalar("SELECT count(*) FROM journal_entries")
        .fetch_one(pool)
        .await
        .unwrap();
    let lines: i64 = sqlx::query_scalar("SELECT count(*) FROM journal_lines")
        .fetch_one(pool)
        .await
        .unwrap();
    let allocations: i64 = sqlx::query_scalar("SELECT count(*) FROM ledger_allocations")
        .fetch_one(pool)
        .await
        .unwrap();
    let payment_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM payments")
        .fetch_one(pool)
        .await
        .unwrap();
    (entries, lines, allocations, payment_rows)
}

async fn trial_balance_is_balanced(pool: &PgPool, owner_cookie: &str) {
    let (status, body) = send(
        pool,
        Method::GET,
        "/api/v1/ledger/trial-balance",
        Some(owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "trial balance: {body}");
    assert_eq!(body["is_balanced"], true);
    assert_eq!(body["total_debit"], body["total_credit"]);
}

async fn get_ok(pool: &PgPool, cookie: &str, uri: &str) -> Value {
    let (status, body) = send(pool, Method::GET, uri, Some(cookie), None).await;
    assert_eq!(status, StatusCode::OK, "GET request failed: {body}");
    body
}

#[sqlx::test(migrations = "./migrations")]
async fn owner_reverses_advance_employee_payment_with_idempotency_and_409_guards(pool: PgPool) {
    let (owner_id, owner_cookie) = login(&pool, "owner", Role::Owner).await;
    let worker_id = seed_employee_user(&pool, "ana.worker", "Ana Núñez").await;
    let (wallet_id, wallet_account_id, method_id) =
        create_wallet_and_method(&pool, &owner_cookie, "Advance").await;
    let (profile_id, profile_account_id) =
        create_profile(&pool, &owner_cookie, worker_id, "1000.00").await;

    let seeded = seed_employee_payment(
        &pool,
        owner_id,
        profile_id,
        profile_account_id,
        wallet_id,
        wallet_account_id,
        method_id,
        None,
        dec!(75.00),
        "Advance entry note",
        Some("Advance medical leave"),
        Some("REF-ADV-1"),
        Some("Envelope one"),
    )
    .await;

    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "-75.00"
    );
    let before = profile_balances(&pool, &owner_cookie, profile_id).await;
    assert_eq!(before["paid_total"], "75.00");
    assert_eq!(before["allocated_total"], "0.00");
    assert_eq!(before["advance_credit"], "75.00");

    // Owner sees the full payroll linkage and notes before reversal.
    let owner_detail = get_ok(
        &pool,
        &owner_cookie,
        &format!("/api/v1/payments/{}", seeded.payment_id),
    )
    .await;
    assert_eq!(owner_detail["employee_name"], "Ana Núñez");
    assert_eq!(owner_detail["payroll_profile_id"], profile_id.to_string());
    assert_eq!(owner_detail["note"], "Advance medical leave");
    assert_eq!(owner_detail["tenders"][0]["reference_number"], "REF-ADV-1");
    assert_eq!(owner_detail["tenders"][0]["note"], "Envelope one");

    let reverse_uri = format!("/api/v1/payments/{}/reverse", seeded.payment_id);
    let (status, reversed) = send(
        &pool,
        Method::POST,
        &reverse_uri,
        Some(&owner_cookie),
        Some(json!({
            "reason": "  Wrong advance  ",
            "idempotency_key": "rev-adv-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "owner reverse: {reversed}");
    assert_eq!(reversed["kind"], "employee_payment");
    assert_eq!(reversed["is_reversed"], true);
    assert_eq!(reversed["reversal_reason"], "Wrong advance");
    assert_eq!(reversed["employee_name"], "Ana Núñez");
    assert_eq!(reversed["payroll_profile_id"], profile_id.to_string());
    let reversal_entry_id = reversed["reversal_entry_id"].clone();
    assert!(reversal_entry_id.is_string());

    // Idempotent replay returns the same reversal without a second entry.
    let (status, replay) = send(
        &pool,
        Method::POST,
        &reverse_uri,
        Some(&owner_cookie),
        Some(json!({
            "reason": "  Wrong advance  ",
            "idempotency_key": "rev-adv-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["reversal_entry_id"], reversal_entry_id);
    let reversal_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM journal_entries WHERE reverses_entry_id = $1")
            .bind(seeded.entry_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(reversal_rows, 1);

    // Different payload under same key and a second reversal both conflict.
    let (status, _) = send(
        &pool,
        Method::POST,
        &reverse_uri,
        Some(&owner_cookie),
        Some(json!({
            "reason": "Different reason",
            "idempotency_key": "rev-adv-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = send(
        &pool,
        Method::POST,
        &reverse_uri,
        Some(&owner_cookie),
        Some(json!({ "reason": "Second reversal" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Wallet restored; employee sub-ledger paid and advance credit both reduced.
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "0.00"
    );
    let after = profile_balances(&pool, &owner_cookie, profile_id).await;
    assert_eq!(after["paid_total"], "0.00");
    assert_eq!(after["allocated_total"], "0.00");
    assert_eq!(after["advance_credit"], "0.00");
    trial_balance_is_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn owner_reverses_settlement_allocated_employee_payment_reopens_settlement(pool: PgPool) {
    let (owner_id, owner_cookie) = login(&pool, "owner", Role::Owner).await;
    let worker_id = seed_employee_user(&pool, "ana.worker", "Ana Núñez").await;
    let (wallet_id, wallet_account_id, method_id) =
        create_wallet_and_method(&pool, &owner_cookie, "Settlement").await;
    let (profile_id, profile_account_id) =
        create_profile(&pool, &owner_cookie, worker_id, "1000.00").await;
    let (settlement_id, _doc_number, charge_line_id) = seed_settlement(
        &pool,
        owner_id,
        profile_id,
        profile_account_id,
        dec!(100.00),
    )
    .await;

    // Pay 120 against a 100 settlement: 100 allocated, 20 remains advance credit.
    let seeded = seed_employee_payment(
        &pool,
        owner_id,
        profile_id,
        profile_account_id,
        wallet_id,
        wallet_account_id,
        method_id,
        Some(settlement_id),
        dec!(120.00),
        "Payroll release",
        Some("Settlement payout"),
        Some("REF-SET-1"),
        Some("Settlement envelope"),
    )
    .await;
    allocate(&pool, seeded.payment_line_id, charge_line_id, dec!(100.00)).await;

    let (paid, outstanding, status) = settlement_balance(&pool, settlement_id).await;
    assert_eq!(
        (paid, outstanding, status.as_str()),
        (dec!(100.00), dec!(0.00), "paid")
    );
    let before = profile_balances(&pool, &owner_cookie, profile_id).await;
    assert_eq!(before["accrued_total"], "100.00");
    assert_eq!(before["paid_total"], "120.00");
    assert_eq!(before["allocated_total"], "100.00");
    assert_eq!(before["advance_credit"], "20.00");

    let (status, reversed) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{}/reverse", seeded.payment_id),
        Some(&owner_cookie),
        Some(json!({ "reason": "Duplicate payout", "idempotency_key": "rev-set-1" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "owner reverse: {reversed}");
    assert_eq!(reversed["is_reversed"], true);
    assert_eq!(reversed["payroll_settlement_id"], settlement_id.to_string());

    // Settlement reopens and advance credit is eliminated.
    let (paid, outstanding, status) = settlement_balance(&pool, settlement_id).await;
    assert_eq!(
        (paid, outstanding, status.as_str()),
        (dec!(0.00), dec!(100.00), "pending")
    );
    let after = profile_balances(&pool, &owner_cookie, profile_id).await;
    assert_eq!(after["accrued_total"], "100.00");
    assert_eq!(after["paid_total"], "0.00");
    assert_eq!(after["allocated_total"], "0.00");
    assert_eq!(after["advance_credit"], "0.00");
    assert_eq!(after["payable_balance"], "100.00");
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        "0.00"
    );
    trial_balance_is_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn manager_cannot_reverse_employee_payment_but_keeps_non_payroll_reversal(pool: PgPool) {
    let (owner_id, owner_cookie) = login(&pool, "owner", Role::Owner).await;
    let (_manager_id, manager_cookie) = login(&pool, "manager", Role::Manager).await;
    let worker_id = seed_employee_user(&pool, "ana.worker", "Ana Núñez").await;
    let (wallet_id, wallet_account_id, method_id) =
        create_wallet_and_method(&pool, &owner_cookie, "Restricted").await;
    let (profile_id, profile_account_id) =
        create_profile(&pool, &owner_cookie, worker_id, "1000.00").await;
    let seeded = seed_employee_payment(
        &pool,
        owner_id,
        profile_id,
        profile_account_id,
        wallet_id,
        wallet_account_id,
        method_id,
        None,
        dec!(75.00),
        "Advance entry",
        Some("Advance note"),
        Some("REF-RESTRICTED-1"),
        Some("Restricted tender note"),
    )
    .await;

    let before_counts = ledger_counts(&pool).await;
    let before_wallet = wallet_balance(&pool, &owner_cookie, wallet_id).await;
    let before_balances = profile_balances(&pool, &owner_cookie, profile_id).await;

    // Manager reversal of employee_payment is forbidden, even with a blank reason.
    for body in [
        json!({ "reason": "Manager attempt" }),
        json!({ "reason": "   " }),
    ] {
        let (status, err) = send(
            &pool,
            Method::POST,
            &format!("/api/v1/payments/{}/reverse", seeded.payment_id),
            Some(&manager_cookie),
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "manager must get 403: {err}");
        assert!(
            err.to_string().to_lowercase().contains("forbidden")
                || err["title"].as_str() == Some("Forbidden"),
            "error body must not leak payroll details: {err}"
        );
    }

    assert_eq!(ledger_counts(&pool).await, before_counts);
    assert_eq!(
        wallet_balance(&pool, &owner_cookie, wallet_id).await,
        before_wallet
    );
    let after_balances = profile_balances(&pool, &owner_cookie, profile_id).await;
    assert_eq!(after_balances["paid_total"], before_balances["paid_total"]);
    assert_eq!(
        after_balances["advance_credit"],
        before_balances["advance_credit"]
    );
    let payment_after = get_ok(
        &pool,
        &owner_cookie,
        &format!("/api/v1/payments/{}", seeded.payment_id),
    )
    .await;
    assert_eq!(payment_after["is_reversed"], false);

    // Manager can still reverse a non-payroll customer receipt as before.
    let (status, customer) = send(
        &pool,
        Method::POST,
        "/api/v1/customers",
        Some(&owner_cookie),
        Some(json!({ "name": "Shared Client" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "customer: {customer}");
    let customer_id = Uuid::parse_str(customer["id"].as_str().unwrap()).unwrap();
    let (status, receipt) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&owner_cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "50.00",
            "reference_number": "SHARED-REF-5",
            "note": "Shared receipt note"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "receipt: {receipt}");
    let receipt_payment_id =
        Uuid::parse_str(receipt["operational_payment_id"].as_str().unwrap()).unwrap();

    // Manager can still search non-payroll payment notes.
    let manager_search = get_ok(
        &pool,
        &manager_cookie,
        "/api/v1/payments?q=Shared%20receipt%20note",
    )
    .await;
    assert_eq!(manager_search["total"], 1);

    let (status, reversed) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{receipt_payment_id}/reverse"),
        Some(&manager_cookie),
        Some(json!({ "reason": "Manager can reverse receipts" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "manager receipt reversal: {reversed}"
    );
    assert_eq!(reversed["kind"], "customer_receipt");
    assert_eq!(reversed["is_reversed"], true);
    trial_balance_is_balanced(&pool, &owner_cookie).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn operational_payment_reads_redact_payroll_for_manager_and_block_search_leaks(pool: PgPool) {
    let (owner_id, owner_cookie) = login(&pool, "owner", Role::Owner).await;
    let (_manager_id, manager_cookie) = login(&pool, "manager", Role::Manager).await;
    let worker_id = seed_employee_user(&pool, "ana.worker", "Ana Núñez").await;
    let (wallet_id, wallet_account_id, method_id) =
        create_wallet_and_method(&pool, &owner_cookie, "Shared Reads").await;
    let (profile_id, profile_account_id) =
        create_profile(&pool, &owner_cookie, worker_id, "1000.00").await;
    let (settlement_id, settlement_doc, _charge_line_id) = seed_settlement(
        &pool,
        owner_id,
        profile_id,
        profile_account_id,
        dec!(100.00),
    )
    .await;
    let seeded = seed_employee_payment(
        &pool,
        owner_id,
        profile_id,
        profile_account_id,
        wallet_id,
        wallet_account_id,
        method_id,
        Some(settlement_id),
        dec!(100.00),
        "Payroll settlement payout entry",
        Some("Settlement for Ana medical leave"),
        Some("REF-PAYROLL-77"),
        Some("Cash envelope secret"),
    )
    .await;

    // Reverse it so reversal_reason is populated for redaction checks.
    let (status, reversed) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{}/reverse", seeded.payment_id),
        Some(&owner_cookie),
        Some(json!({ "reason": "Duplicate payout" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse: {reversed}");
    let reversed_at = reversed["reversed_at"].clone();
    let created_at = reversed["created_at"].clone();
    let payment_doc = seeded.document_number;

    // Owner list sees full linkage, employee name, note, reversal reason, reference.
    let owner_list = get_ok(&pool, &owner_cookie, "/api/v1/payments").await;
    assert_eq!(owner_list["total"], 1);
    let item = &owner_list["items"][0];
    assert_eq!(item["id"], seeded.payment_id.to_string());
    assert_eq!(item["doc_number"], payment_doc);
    assert_eq!(item["kind"], "employee_payment");
    assert_eq!(item["direction"], "outflow");
    assert_eq!(item["total"], "100.00");
    assert_eq!(item["employee_name"], "Ana Núñez");
    assert_eq!(item["payroll_profile_id"], profile_id.to_string());
    assert_eq!(item["payroll_settlement_id"], settlement_id.to_string());
    assert_eq!(item["payroll_settlement_doc_number"], settlement_doc);
    assert_eq!(item["note"], "Settlement for Ana medical leave");
    assert_eq!(item["reversal_reason"], "Duplicate payout");
    assert_eq!(item["is_reversed"], true);
    assert_eq!(item["reference_numbers"], json!(["REF-PAYROLL-77"]));
    assert_eq!(item["wallet_names"], json!(["Shared Reads Wallet"]));
    assert_eq!(item["payment_method_names"], json!(["Shared Reads Method"]));

    // Owner detail sees full tender reference and note.
    let owner_detail = get_ok(
        &pool,
        &owner_cookie,
        &format!("/api/v1/payments/{}", seeded.payment_id),
    )
    .await;
    assert_eq!(owner_detail["employee_name"], "Ana Núñez");
    assert_eq!(owner_detail["payroll_profile_id"], profile_id.to_string());
    assert_eq!(
        owner_detail["payroll_settlement_id"],
        settlement_id.to_string()
    );
    assert_eq!(
        owner_detail["payroll_settlement_doc_number"],
        settlement_doc
    );
    assert_eq!(owner_detail["note"], "Settlement for Ana medical leave");
    assert_eq!(owner_detail["reversal_reason"], "Duplicate payout");
    let owner_tender = &owner_detail["tenders"][0];
    assert_eq!(owner_tender["amount"], "100.00");
    assert_eq!(owner_tender["payment_method_name"], "Shared Reads Method");
    assert_eq!(owner_tender["wallet_name"], "Shared Reads Wallet");
    assert_eq!(owner_tender["reference_number"], "REF-PAYROLL-77");
    assert_eq!(owner_tender["note"], "Cash envelope secret");

    // Manager list keeps real cash fields while redacting payroll identity and notes.
    let manager_list = get_ok(&pool, &manager_cookie, "/api/v1/payments").await;
    assert_eq!(manager_list["total"], 1);
    let mgr_item = &manager_list["items"][0];
    assert_eq!(mgr_item["id"], seeded.payment_id.to_string());
    assert_eq!(mgr_item["doc_number"], payment_doc);
    assert_eq!(mgr_item["kind"], "employee_payment");
    assert_eq!(mgr_item["direction"], "outflow");
    assert_eq!(mgr_item["total"], "100.00");
    assert_eq!(mgr_item["is_reversed"], true);
    assert_eq!(mgr_item["reversed_at"], reversed_at);
    assert_eq!(mgr_item["created_at"], created_at);
    assert_eq!(mgr_item["tenders_count"], 1);
    assert_eq!(mgr_item["wallet_names"], json!(["Shared Reads Wallet"]));
    assert_eq!(
        mgr_item["payment_method_names"],
        json!(["Shared Reads Method"])
    );
    assert_eq!(mgr_item["reference_numbers"], json!([]));
    assert_eq!(mgr_item["payroll_profile_id"], Value::Null);
    assert_eq!(mgr_item["employee_name"], Value::Null);
    assert_eq!(mgr_item["payroll_settlement_id"], Value::Null);
    assert_eq!(mgr_item["payroll_settlement_doc_number"], Value::Null);
    assert_eq!(mgr_item["note"], Value::Null);
    assert_eq!(mgr_item["reversal_reason"], Value::Null);

    // Manager detail redacts payroll fields and tender reference/note, keeps amounts.
    let manager_detail = get_ok(
        &pool,
        &manager_cookie,
        &format!("/api/v1/payments/{}", seeded.payment_id),
    )
    .await;
    assert_eq!(manager_detail["kind"], "employee_payment");
    assert_eq!(manager_detail["total"], "100.00");
    assert_eq!(manager_detail["is_reversed"], true);
    assert_eq!(manager_detail["reversed_at"], reversed_at);
    assert_eq!(manager_detail["created_at"], created_at);
    assert_eq!(manager_detail["payroll_profile_id"], Value::Null);
    assert_eq!(manager_detail["employee_name"], Value::Null);
    assert_eq!(manager_detail["payroll_settlement_id"], Value::Null);
    assert_eq!(manager_detail["payroll_settlement_doc_number"], Value::Null);
    assert_eq!(manager_detail["note"], Value::Null);
    assert_eq!(manager_detail["reversal_reason"], Value::Null);
    let mgr_tender = &manager_detail["tenders"][0];
    assert_eq!(mgr_tender["amount"], "100.00");
    assert_eq!(mgr_tender["payment_method_name"], "Shared Reads Method");
    assert_eq!(mgr_tender["wallet_name"], "Shared Reads Wallet");
    assert_eq!(mgr_tender["reference_number"], Value::Null);
    assert_eq!(mgr_tender["note"], Value::Null);

    // Owner search reaches employee name, payroll doc, payment/tender notes/refs.
    let payroll_doc_query = format!("PAY-{settlement_doc:06}");
    for query in [
        "Ana".to_string(),
        "medical".to_string(),
        "REF-PAYROLL-77".to_string(),
        "Cash%20envelope".to_string(),
        payroll_doc_query,
    ] {
        let owner_result =
            get_ok(&pool, &owner_cookie, &format!("/api/v1/payments?q={query}")).await;
        assert_eq!(owner_result["total"], 1, "owner q={query}: {owner_result}");
    }

    // Manager search cannot use those fields as a side channel.
    for query in [
        "Ana".to_string(),
        "N%C3%BA%C3%B1ez".to_string(),
        "medical".to_string(),
        "REF-PAYROLL-77".to_string(),
        "Cash%20envelope".to_string(),
        format!("PAY-{settlement_doc:06}"),
    ] {
        let manager_result = get_ok(
            &pool,
            &manager_cookie,
            &format!("/api/v1/payments?q={query}"),
        )
        .await;
        assert_eq!(
            manager_result["total"], 0,
            "manager q={query} must not leak: {manager_result}"
        );
    }

    // The manager's own payment-document number remains searchable.
    let own_doc_search = get_ok(
        &pool,
        &manager_cookie,
        &format!("/api/v1/payments?q={payment_doc}"),
    )
    .await;
    assert_eq!(own_doc_search["total"], 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn wallet_movements_expose_payroll_to_owner_and_redact_for_manager(pool: PgPool) {
    let (owner_id, owner_cookie) = login(&pool, "owner", Role::Owner).await;
    let (_manager_id, manager_cookie) = login(&pool, "manager", Role::Manager).await;
    let worker_id = seed_employee_user(&pool, "ana.worker", "Ana Núñez").await;
    let (wallet_id, wallet_account_id, method_id) =
        create_wallet_and_method(&pool, &owner_cookie, "Movement").await;
    let (profile_id, profile_account_id) =
        create_profile(&pool, &owner_cookie, worker_id, "1000.00").await;
    let (settlement_id, settlement_doc, charge_line_id) = seed_settlement(
        &pool,
        owner_id,
        profile_id,
        profile_account_id,
        dec!(100.00),
    )
    .await;

    // Opening float so the wallet balance is non-zero and identical for both roles.
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&owner_cookie),
        Some(json!({ "kind": "adjustment_in", "amount": "500.00", "note": "Opening float" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let seeded = seed_employee_payment(
        &pool,
        owner_id,
        profile_id,
        profile_account_id,
        wallet_id,
        wallet_account_id,
        method_id,
        Some(settlement_id),
        dec!(100.00),
        "Payroll release secret",
        Some("Payment note secret"),
        Some("REF-MOVE-9"),
        Some("Envelope movement"),
    )
    .await;
    allocate(&pool, seeded.payment_line_id, charge_line_id, dec!(100.00)).await;

    let (status, reversed) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{}/reverse", seeded.payment_id),
        Some(&owner_cookie),
        Some(json!({ "reason": "Reversal note secret" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse: {reversed}");

    let expected_balance = wallet_balance(&pool, &owner_cookie, wallet_id).await;
    assert_eq!(expected_balance, "500.00");
    assert_eq!(
        wallet_balance(&pool, &manager_cookie, wallet_id).await,
        expected_balance
    );

    let owner_movements = get_ok(
        &pool,
        &owner_cookie,
        &format!("/api/v1/wallets/{wallet_id}/movements"),
    )
    .await;
    let owner_rows = owner_movements.as_array().unwrap();
    assert_eq!(owner_rows.len(), 3);

    let owner_reversal = owner_rows
        .iter()
        .find(|row| row["kind"] == "reversal_in")
        .expect("owner reversal_in row");
    assert_eq!(owner_reversal["amount"], "100.00");
    assert_eq!(owner_reversal["signed_amount"], "100.00");
    assert_eq!(owner_reversal["employee_name"], "Ana Núñez");
    assert_eq!(owner_reversal["payroll_profile_id"], profile_id.to_string());
    assert_eq!(
        owner_reversal["payroll_settlement_id"],
        settlement_id.to_string()
    );
    assert_eq!(
        owner_reversal["payroll_settlement_doc_number"],
        settlement_doc
    );
    assert_eq!(owner_reversal["note"], "Reversal note secret");
    assert_eq!(owner_reversal["payment_method_id"], method_id.to_string());
    let reversal_created_at = owner_reversal["created_at"].clone();
    let reversal_id = owner_reversal["id"].clone();

    let owner_payroll = owner_rows
        .iter()
        .find(|row| row["kind"] == "payroll_payment")
        .expect("owner payroll_payment row");
    assert_eq!(owner_payroll["amount"], "100.00");
    assert_eq!(owner_payroll["signed_amount"], "-100.00");
    assert_eq!(owner_payroll["employee_name"], "Ana Núñez");
    assert_eq!(owner_payroll["payroll_profile_id"], profile_id.to_string());
    assert_eq!(
        owner_payroll["payroll_settlement_id"],
        settlement_id.to_string()
    );
    assert_eq!(
        owner_payroll["payroll_settlement_doc_number"],
        settlement_doc
    );
    assert_eq!(owner_payroll["note"], "Payroll release secret");
    assert_eq!(owner_payroll["reference_number"], "REF-MOVE-9");
    assert_eq!(owner_payroll["payment_method_id"], method_id.to_string());
    let payroll_created_at = owner_payroll["created_at"].clone();
    let payroll_row_id = owner_payroll["id"].clone();

    let owner_adjustment = owner_rows
        .iter()
        .find(|row| row["kind"] == "adjustment_in")
        .expect("owner adjustment_in row");
    assert_eq!(owner_adjustment["note"], "Opening float");

    // Manager sees the same real cash movement with all payroll details redacted.
    let manager_movements = get_ok(
        &pool,
        &manager_cookie,
        &format!("/api/v1/wallets/{wallet_id}/movements"),
    )
    .await;
    let manager_rows = manager_movements.as_array().unwrap();
    assert_eq!(manager_rows.len(), 3);

    let manager_reversal = manager_rows
        .iter()
        .find(|row| row["kind"] == "reversal_in")
        .expect("manager reversal_in row");
    assert_eq!(manager_reversal["id"], reversal_id);
    assert_eq!(manager_reversal["amount"], "100.00");
    assert_eq!(manager_reversal["signed_amount"], "100.00");
    assert_eq!(manager_reversal["payment_method_id"], method_id.to_string());
    assert_eq!(manager_reversal["created_at"], reversal_created_at);
    assert_eq!(manager_reversal["employee_name"], Value::Null);
    assert_eq!(manager_reversal["payroll_profile_id"], Value::Null);
    assert_eq!(manager_reversal["payroll_settlement_id"], Value::Null);
    assert_eq!(
        manager_reversal["payroll_settlement_doc_number"],
        Value::Null
    );
    assert_eq!(manager_reversal["note"], Value::Null);
    assert_eq!(manager_reversal["reference_number"], Value::Null);

    let manager_payroll = manager_rows
        .iter()
        .find(|row| row["kind"] == "payroll_payment")
        .expect("manager payroll_payment row");
    assert_eq!(manager_payroll["id"], payroll_row_id);
    assert_eq!(manager_payroll["amount"], "100.00");
    assert_eq!(manager_payroll["signed_amount"], "-100.00");
    assert_eq!(manager_payroll["payment_method_id"], method_id.to_string());
    assert_eq!(manager_payroll["created_at"], payroll_created_at);
    assert_eq!(manager_payroll["employee_name"], Value::Null);
    assert_eq!(manager_payroll["payroll_profile_id"], Value::Null);
    assert_eq!(manager_payroll["payroll_settlement_id"], Value::Null);
    assert_eq!(
        manager_payroll["payroll_settlement_doc_number"],
        Value::Null
    );
    assert_eq!(manager_payroll["note"], Value::Null);
    assert_eq!(manager_payroll["reference_number"], Value::Null);

    let manager_adjustment = manager_rows
        .iter()
        .find(|row| row["kind"] == "adjustment_in")
        .expect("manager adjustment_in row");
    assert_eq!(manager_adjustment["note"], "Opening float");

    // Cursor pagination branch also redacts the second (payroll_payment) row.
    let newest_id = manager_rows[0]["id"].as_str().unwrap();
    let paged = get_ok(
        &pool,
        &manager_cookie,
        &format!("/api/v1/wallets/{wallet_id}/movements?limit=1&before_id={newest_id}"),
    )
    .await;
    let paged_rows = paged.as_array().unwrap();
    assert_eq!(paged_rows.len(), 1);
    assert_eq!(paged_rows[0]["kind"], "payroll_payment");
    assert_eq!(paged_rows[0]["amount"], "100.00");
    assert_eq!(paged_rows[0]["employee_name"], Value::Null);
    assert_eq!(paged_rows[0]["payroll_profile_id"], Value::Null);
    assert_eq!(paged_rows[0]["payroll_settlement_id"], Value::Null);
    assert_eq!(paged_rows[0]["payroll_settlement_doc_number"], Value::Null);
    assert_eq!(paged_rows[0]["note"], Value::Null);
    assert_eq!(paged_rows[0]["reference_number"], Value::Null);
}

#[sqlx::test(migrations = "./migrations")]
async fn verifier_manager_reversal_denied_on_all_guard_variants_without_mutation(pool: PgPool) {
    let (owner_id, owner) = login(&pool, "owner", Role::Owner).await;
    let (_, manager) = login(&pool, "manager", Role::Manager).await;
    let worker = seed_employee_user(&pool, "worker.one", "Ana Núñez").await;
    let (wallet_id, wallet_account, method_id) =
        create_wallet_and_method(&pool, &owner, "Gate").await;
    let (profile_id, profile_account) = create_profile(&pool, &owner, worker, "1000.00").await;
    let payment = seed_employee_payment(
        &pool,
        owner_id,
        profile_id,
        profile_account,
        wallet_id,
        wallet_account,
        method_id,
        None,
        dec!(75.00),
        "Entry",
        Some("Note"),
        Some("REF"),
        Some("Tender"),
    )
    .await;
    let uri = format!("/api/v1/payments/{}/reverse", payment.payment_id);
    let counts = ledger_counts(&pool).await;
    let detail = get_ok(
        &pool,
        &owner,
        &format!("/api/v1/payments/{}", payment.payment_id),
    )
    .await;
    for body in [
        json!({"reason": "   "}),
        json!({"reason": "x", "idempotency_key": "k".repeat(101)}),
        json!({"reason": "ok"}),
    ] {
        let (status, response) = send(&pool, Method::POST, &uri, Some(&manager), Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{response}");
        assert_eq!(response["title"], "Forbidden");
    }
    assert_eq!(ledger_counts(&pool).await, counts);
    assert_eq!(
        get_ok(
            &pool,
            &owner,
            &format!("/api/v1/payments/{}", payment.payment_id),
        )
        .await,
        detail
    );
    let (status, _) = send(
        &pool,
        Method::POST,
        &uri,
        Some(&owner),
        Some(json!({"reason": "Owner"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let counts = ledger_counts(&pool).await;
    let (status, _) = send(
        &pool,
        Method::POST,
        &uri,
        Some(&manager),
        Some(json!({"reason": "Retry"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(ledger_counts(&pool).await, counts);
    let reversals: i64 =
        sqlx::query_scalar("SELECT count(*) FROM journal_entries WHERE reverses_entry_id = $1")
            .bind(payment.entry_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(reversals, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn verifier_manager_offset_count_and_detail_do_not_leak_payroll(pool: PgPool) {
    let (owner_id, owner) = login(&pool, "owner", Role::Owner).await;
    let (_, manager) = login(&pool, "manager", Role::Manager).await;
    let worker = seed_employee_user(&pool, "worker.one", "Ana Núñez").await;
    let (wallet_id, wallet_account, method_id) =
        create_wallet_and_method(&pool, &owner, "Search").await;
    let (profile_id, profile_account) = create_profile(&pool, &owner, worker, "1000.00").await;
    for _ in 0..4 {
        seed_settlement(&pool, owner_id, profile_id, profile_account, dec!(10.00)).await;
    }
    let (settlement_id, doc, _) =
        seed_settlement(&pool, owner_id, profile_id, profile_account, dec!(100.00)).await;
    let payment = seed_employee_payment(
        &pool,
        owner_id,
        profile_id,
        profile_account,
        wallet_id,
        wallet_account,
        method_id,
        Some(settlement_id),
        dec!(100.00),
        "Entry",
        Some("Ana private note"),
        Some("REF-HIDDEN"),
        Some("Tender hidden"),
    )
    .await;
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/payments/{}/reverse", payment.payment_id),
        Some(&owner),
        Some(json!({"reason": "Reversal hidden"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let detail = get_ok(
        &pool,
        &manager,
        &format!("/api/v1/payments/{}", payment.payment_id),
    )
    .await;
    let list = get_ok(&pool, &manager, "/api/v1/payments").await;
    let hidden: Vec<String> = vec![
        "Ana".into(),
        "private note".into(),
        "REF-HIDDEN".into(),
        "Tender hidden".into(),
        "Reversal hidden".into(),
        format!("PAY-{doc:06}"),
        profile_id.to_string(),
        settlement_id.to_string(),
    ];
    for text in [detail.to_string(), list.to_string()] {
        for term in &hidden {
            assert!(!text.contains(term.as_str()), "leak {term}: {text}");
        }
    }
    for q in [
        "Ana".to_string(),
        "Nunez".into(),
        "REF-HIDDEN".into(),
        format!("PAY-{doc:06}"),
        doc.to_string(),
    ] {
        for suffix in ["", "&offset=5"] {
            let body = get_ok(&pool, &manager, &format!("/api/v1/payments?q={q}{suffix}")).await;
            assert_eq!(body["total"], 0, "manager q={q}{suffix}: {body}");
            assert_eq!(body["items"], json!([]));
        }
        let body = get_ok(&pool, &owner, &format!("/api/v1/payments?q={q}")).await;
        assert_eq!(body["total"], 1, "owner q={q}: {body}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn verifier_employee_reversal_locks_wallet_and_payroll_accounts(pool: PgPool) {
    let (owner_id, owner) = login(&pool, "owner", Role::Owner).await;
    let worker = seed_employee_user(&pool, "worker.one", "Ana Núñez").await;
    let (wallet_id, wallet_account, method_id) =
        create_wallet_and_method(&pool, &owner, "Lock").await;
    let (profile_id, profile_account) = create_profile(&pool, &owner, worker, "1000.00").await;
    let payment = seed_employee_payment(
        &pool,
        owner_id,
        profile_id,
        profile_account,
        wallet_id,
        wallet_account,
        method_id,
        None,
        dec!(80.00),
        "Entry",
        None,
        None,
        None,
    )
    .await;
    let uri = format!("/api/v1/payments/{}/reverse", payment.payment_id);
    let counts = ledger_counts(&pool).await;
    for account_id in [wallet_account, profile_account] {
        let mut conn = pool.acquire().await.unwrap();
        let key = {
            const SEED: u64 = 0x4C45_4447_4552_0001;
            let bytes = account_id.as_bytes();
            let hi = u64::from_be_bytes(bytes[0..8].try_into().unwrap());
            let lo = u64::from_be_bytes(bytes[8..16].try_into().unwrap());
            (hi ^ lo.rotate_left(13) ^ SEED) as i64
        };
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(key)
            .execute(&mut *conn)
            .await
            .unwrap();
        let (status, response) = send(
            &pool,
            Method::POST,
            &uri,
            Some(&owner),
            Some(json!({"reason": "Blocked"})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{response}");
        assert_eq!(
            response["detail"],
            "the counterparty account is busy, retry"
        );
        assert_eq!(ledger_counts(&pool).await, counts);
        let _: bool = sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
            .bind(key)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    }
    let (status, _) = send(
        &pool,
        Method::POST,
        &uri,
        Some(&owner),
        Some(json!({"reason": "Unlocked"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(wallet_balance(&pool, &owner, wallet_id).await, "0.00");
}
