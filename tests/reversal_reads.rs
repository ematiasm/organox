//! Integration tests for reversal-aware read projections, open-item queries,
//! account statements, wallet movement kinds, and document reversal metadata (Slice 6 T2 / S2, S7, S8).

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::common::{app, seed_user_with_password};
use organox::auth::model::Role;
use organox::ledger::{self, NewReversal};

async fn send(
    pool: &PgPool,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    let req = match body {
        Some(json_body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json_body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app(pool.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, parsed)
}

async fn login_owner(pool: &PgPool) -> (Uuid, String) {
    let (actor_id, password) = seed_user_with_password(pool, "owner", Role::Owner).await;
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "username": "owner", "password": password }).to_string(),
        ))
        .unwrap();
    let resp = app(pool.clone()).oneshot(req).await.unwrap();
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
    (actor_id, cookie)
}

async fn setup_wallet_and_method(pool: &PgPool, cookie: &str, name: &str) -> (Uuid, Uuid) {
    let (status, w) = send(
        pool,
        Method::POST,
        "/api/v1/wallets",
        Some(cookie),
        Some(json!({ "name": format!("{name} Wallet") })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let wallet_id = Uuid::parse_str(w["id"].as_str().unwrap()).unwrap();

    let (status, m) = send(
        pool,
        Method::POST,
        "/api/v1/payment-methods",
        Some(cookie),
        Some(json!({ "name": format!("{name} Method"), "wallet_id": wallet_id })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let method_id = Uuid::parse_str(m["id"].as_str().unwrap()).unwrap();
    (wallet_id, method_id)
}

async fn setup_product(pool: &PgPool, cookie: &str, name: &str, cost: &str, price: &str) -> Uuid {
    let (status, body) = send(
        pool,
        Method::POST,
        "/api/v1/products",
        Some(cookie),
        Some(json!({
            "kind": "product",
            "name": name,
            "cost": cost,
            "price": price
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();

    let (status, _) = send(
        pool,
        Method::POST,
        &format!("/api/v1/products/{id}/movements"),
        Some(cookie),
        Some(json!({ "reason": "purchase", "quantity": "20", "unit_cost": cost })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    id
}

async fn setup_customer(pool: &PgPool, cookie: &str, name: &str) -> Uuid {
    let (status, body) = send(
        pool,
        Method::POST,
        "/api/v1/customers",
        Some(cookie),
        Some(json!({ "name": name })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn setup_supplier(pool: &PgPool, cookie: &str, name: &str) -> Uuid {
    let (status, body) = send(
        pool,
        Method::POST,
        "/api/v1/suppliers",
        Some(cookie),
        Some(json!({ "name": name })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

#[sqlx::test]
async fn reversing_customer_receipt_updates_statement_receipts_payments_receivables_and_wallets(
    pool: PgPool,
) {
    let (actor_id, cookie) = login_owner(&pool).await;
    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &cookie, "Cash").await;
    let product_id = setup_product(&pool, &cookie, "Widget", "40.00", "100.00").await;
    let customer_id = setup_customer(&pool, &cookie, "Alice").await;

    // Complete an on-account sale for 100.00.
    let (status, draft) = send(
        &pool,
        Method::POST,
        "/api/v1/sales/draft",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let sale_id = Uuid::parse_str(draft["id"].as_str().unwrap()).unwrap();

    let (status, _) = send(
        &pool,
        Method::PUT,
        &format!("/api/v1/sales/{sale_id}/customer"),
        Some(&cookie),
        Some(json!({ "customer_id": customer_id })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/items"),
        Some(&cookie),
        Some(json!({ "product_id": product_id, "quantity": "1" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/complete"),
        Some(&cookie),
        Some(json!({ "payments": [], "on_account": "100.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Collect full 100.00 receipt via customer drawer.
    let (status, receipt) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "100.00",
            "reference_number": "CHK-101",
            "note": "Initial receipt"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let receipt_line_id = Uuid::parse_str(receipt["receipt_id"].as_str().unwrap()).unwrap();
    let op_payment_id =
        Uuid::parse_str(receipt["operational_payment_id"].as_str().unwrap()).unwrap();
    let op_payment_doc_number = receipt["doc_number"].as_i64().unwrap();

    // Verify active state before reversal.
    let (status, payment_detail) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/payments/{op_payment_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payment_detail["is_reversed"], false);
    assert!(payment_detail["reversal_entry_id"].is_null());
    assert!(payment_detail["reversed_at"].is_null());
    assert!(payment_detail["reversal_reason"].is_null());
    let receipt_je_id =
        Uuid::parse_str(payment_detail["journal_entry_id"].as_str().unwrap()).unwrap();

    let (status, receipt_detail) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/customers/{customer_id}/receipts/{receipt_line_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(receipt_detail["is_reversed"], false);

    let (status, receivables_before) = send(
        &pool,
        Method::GET,
        "/api/v1/accounts/receivables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(receivables_before["items"].as_array().unwrap().len(), 0);

    // Post contra-entry reversal via ledger engine.
    let mut tx = pool.begin().await.unwrap();
    let rev = ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: receipt_je_id,
            note: Some("Duplicate payment entry"),
            created_by: actor_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // 1. Customer statement (oldest_first and newest_first) renders reversal row cleanly & reopens sale.
    let (status, stmt_old) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/customers/{customer_id}/account?order=oldest_first"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stmt_old["balance"], "100.00");
    assert_eq!(stmt_old["outstanding_total"], "100.00");
    assert_eq!(stmt_old["available_credit"], "0.00");
    let open_sales = stmt_old["outstanding_sales"].as_array().unwrap();
    assert_eq!(open_sales.len(), 1);
    assert_eq!(open_sales[0]["sale_id"], sale_id.to_string());
    assert_eq!(open_sales[0]["outstanding"], "100.00");
    assert_eq!(open_sales[0]["allocated"], "0.00");

    let entries = stmt_old["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0]["kind"], "sale_charge");
    assert_eq!(entries[0]["is_reversed"], false);
    assert_eq!(entries[0]["running_balance"], "100.00");

    assert_eq!(entries[1]["kind"], "receipt");
    assert_eq!(entries[1]["is_reversed"], true);
    assert!(entries[1]["reverses_entry_id"].is_null());
    assert_eq!(entries[1]["running_balance"], "0.00");

    assert_eq!(entries[2]["kind"], "reversal");
    assert_eq!(entries[2]["amount"], "100.00");
    assert_eq!(entries[2]["running_balance"], "100.00");
    assert_eq!(entries[2]["is_reversed"], false);
    assert_eq!(entries[2]["reverses_entry_id"], receipt_je_id.to_string());
    assert_eq!(entries[2]["note"], "Duplicate payment entry");
    assert_eq!(entries[2]["doc_number"], op_payment_doc_number);
    assert_eq!(
        entries[2]["operational_payment_id"],
        op_payment_id.to_string()
    );
    assert!(entries[2]["wallet_movement_id"].is_null());
    assert!(entries[2]["reference_number"].is_null());

    let (status, stmt_new) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/customers/{customer_id}/account?order=newest_first"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let entries_new = stmt_new["entries"].as_array().unwrap();
    assert_eq!(entries_new[0]["kind"], "reversal");
    assert_eq!(entries_new[0]["running_balance"], "100.00");
    assert_eq!(entries_new[1]["kind"], "receipt");
    assert_eq!(entries_new[1]["is_reversed"], true);

    // 2. Receivables portfolio reopens with 100.00 outstanding.
    let (status, receivables_after) = send(
        &pool,
        Method::GET,
        "/api/v1/accounts/receivables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(receivables_after["total_outstanding"], "100.00");
    assert_eq!(receivables_after["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        receivables_after["items"][0]["customer_id"],
        customer_id.to_string()
    );

    // 3. Customer receipts list & detail project reversal metadata.
    let (status, receipts_list) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(receipts_list[0]["is_reversed"], true);
    assert_eq!(
        receipts_list[0]["reversal_entry_id"],
        rev.entry.id.to_string()
    );
    assert!(!receipts_list[0]["reversed_at"].is_null());
    assert_eq!(
        receipts_list[0]["reversal_reason"],
        "Duplicate payment entry"
    );

    let (status, receipt_detail_after) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/customers/{customer_id}/receipts/{receipt_line_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(receipt_detail_after["is_reversed"], true);
    assert_eq!(
        receipt_detail_after["reversal_entry_id"],
        rev.entry.id.to_string()
    );
    assert_eq!(
        receipt_detail_after["reversal_reason"],
        "Duplicate payment entry"
    );

    // 4. Operational payments list & detail project reversal metadata.
    let (status, payments_list) =
        send(&pool, Method::GET, "/api/v1/payments", Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    let item = &payments_list["items"][0];
    assert_eq!(item["id"], op_payment_id.to_string());
    assert_eq!(item["is_reversed"], true);
    assert_eq!(item["reversal_entry_id"], rev.entry.id.to_string());
    assert!(!item["reversed_at"].is_null());
    assert_eq!(item["reversal_reason"], "Duplicate payment entry");

    let (status, payment_detail_after) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/payments/{op_payment_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payment_detail_after["is_reversed"], true);
    assert_eq!(
        payment_detail_after["reversal_entry_id"],
        rev.entry.id.to_string()
    );
    assert_eq!(
        payment_detail_after["reversal_reason"],
        "Duplicate payment entry"
    );

    // 5. Wallet movements classify contra movement as reversal_out with payment link,
    //    and manual adjustments keep payment_id = null.
    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&cookie),
        Some(json!({ "kind": "adjustment_in", "amount": "5.00", "note": "Manual float" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, movements) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let list = movements.as_array().unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0]["kind"], "adjustment_in");
    assert!(list[0]["payment_id"].is_null());
    assert!(list[0]["payment_doc_number"].is_null());

    assert_eq!(list[1]["kind"], "reversal_out");
    assert_eq!(list[1]["amount"], "100.00");
    assert_eq!(list[1]["signed_amount"], "-100.00");
    assert_eq!(list[1]["payment_id"], op_payment_id.to_string());
    assert_eq!(list[1]["payment_doc_number"], op_payment_doc_number);
    assert_eq!(list[1]["note"], "Duplicate payment entry");

    // Cursor pagination (`before_id`) preserves the same enrichment on reversal rows.
    let first_id = list[0]["id"].as_str().unwrap();
    let (status, paged) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}/movements?before_id={first_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(paged[0]["kind"], "reversal_out");
    assert_eq!(paged[0]["payment_id"], op_payment_id.to_string());
    assert_eq!(paged[0]["payment_doc_number"], op_payment_doc_number);

    // 6. Auto-allocation on a subsequent receipt sees the reopened sale charge.
    let (status, second_receipt) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&cookie),
        Some(json!({ "payment_method_id": method_id, "amount": "100.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(second_receipt["balance"], "0.00");
    assert_eq!(second_receipt["available_credit"], "0.00");
    assert_eq!(
        second_receipt["allocations"][0]["sale_id"],
        sale_id.to_string()
    );
    assert_eq!(second_receipt["allocations"][0]["outstanding"], "0.00");
}

#[sqlx::test]
async fn reversing_supplier_payment_updates_statement_payments_payables_and_wallets(pool: PgPool) {
    let (actor_id, cookie) = login_owner(&pool).await;
    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &cookie, "Bank").await;
    let product_id = setup_product(&pool, &cookie, "Flour", "50.00", "90.00").await;
    let supplier_id = setup_supplier(&pool, &cookie, "Acme Mills").await;

    // Complete an on-account purchase for 150.00.
    let (status, draft) = send(
        &pool,
        Method::POST,
        "/api/v1/purchases/draft",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let purchase_id = Uuid::parse_str(draft["id"].as_str().unwrap()).unwrap();

    let (status, _) = send(
        &pool,
        Method::PUT,
        &format!("/api/v1/purchases/{purchase_id}/supplier"),
        Some(&cookie),
        Some(json!({ "supplier_id": supplier_id })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/items"),
        Some(&cookie),
        Some(json!({ "product_id": product_id, "quantity": "3", "unit_cost": "50.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/complete"),
        Some(&cookie),
        Some(json!({ "payments": [], "on_account": "150.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Record full 150.00 supplier payment.
    let (status, payment) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "150.00",
            "note": "Wire transfer"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let payment_line_id = Uuid::parse_str(payment["payment_id"].as_str().unwrap()).unwrap();
    let op_payment_id =
        Uuid::parse_str(payment["operational_payment_id"].as_str().unwrap()).unwrap();
    let op_payment_doc_number = payment["doc_number"].as_i64().unwrap();

    let (status, op_detail) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/payments/{op_payment_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let payment_je_id = Uuid::parse_str(op_detail["journal_entry_id"].as_str().unwrap()).unwrap();

    // Reverse the supplier payment via ledger engine.
    let mut tx = pool.begin().await.unwrap();
    let rev = ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: payment_je_id,
            note: Some("Wrong supplier selected"),
            created_by: actor_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Supplier statement (both orders) renders reversal row and reopens purchase payable.
    let (status, stmt) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/suppliers/{supplier_id}/account?order=oldest_first"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stmt["balance"], "150.00");
    assert_eq!(stmt["outstanding_total"], "150.00");
    let open_purchases = stmt["outstanding_purchases"].as_array().unwrap();
    assert_eq!(open_purchases.len(), 1);
    assert_eq!(open_purchases[0]["purchase_id"], purchase_id.to_string());
    assert_eq!(open_purchases[0]["outstanding"], "150.00");

    let entries = stmt["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[1]["kind"], "payment");
    assert_eq!(entries[1]["is_reversed"], true);
    assert_eq!(entries[2]["kind"], "reversal");
    assert_eq!(entries[2]["amount"], "150.00");
    assert_eq!(entries[2]["running_balance"], "150.00");
    assert_eq!(entries[2]["reverses_entry_id"], payment_je_id.to_string());
    assert_eq!(entries[2]["note"], "Wrong supplier selected");
    assert_eq!(entries[2]["doc_number"], op_payment_doc_number);
    assert_eq!(
        entries[2]["operational_payment_id"],
        op_payment_id.to_string()
    );
    assert!(entries[2]["wallet_movement_id"].is_null());

    // Payables report reopens with 150.00 outstanding.
    let (status, payables) = send(
        &pool,
        Method::GET,
        "/api/v1/accounts/payables",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payables["total_outstanding"], "150.00");
    assert_eq!(payables["items"].as_array().unwrap().len(), 1);

    // Supplier payment list & detail project reversal metadata.
    let (status, sup_payments) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(sup_payments[0]["is_reversed"], true);
    assert_eq!(
        sup_payments[0]["reversal_entry_id"],
        rev.entry.id.to_string()
    );
    assert_eq!(
        sup_payments[0]["reversal_reason"],
        "Wrong supplier selected"
    );

    let (status, sup_payment_detail) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/suppliers/{supplier_id}/payments/{payment_line_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(sup_payment_detail["is_reversed"], true);
    assert_eq!(
        sup_payment_detail["reversal_entry_id"],
        rev.entry.id.to_string()
    );

    // Wallet movement is reversal_in (returning outflow cash to wallet).
    let (status, movements) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(movements[0]["kind"], "reversal_in");
    assert_eq!(movements[0]["signed_amount"], "150.00");
    assert_eq!(movements[0]["payment_id"], op_payment_id.to_string());
    assert_eq!(movements[0]["payment_doc_number"], op_payment_doc_number);

    // Subsequent supplier payment auto-allocates to the reopened purchase.
    let (status, second_payment) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/suppliers/{supplier_id}/payments"),
        Some(&cookie),
        Some(json!({ "payment_method_id": method_id, "amount": "150.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(second_payment["balance"], "0.00");
    assert_eq!(
        second_payment["allocations"][0]["purchase_id"],
        purchase_id.to_string()
    );
}

#[sqlx::test]
async fn credit_note_reversal_metadata_and_zero_total_preservation(pool: PgPool) {
    let (actor_id, cookie) = login_owner(&pool).await;
    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &cookie, "Register").await;
    let paid_product = setup_product(&pool, &cookie, "Paid Item", "20.00", "80.00").await;
    let free_product = setup_product(&pool, &cookie, "Promo Sample", "0.00", "0.00").await;

    // Create and complete a paid walk-in sale with one paid line and one zero-price promo line.
    let (status, draft) = send(
        &pool,
        Method::POST,
        "/api/v1/sales/draft",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let sale_id = Uuid::parse_str(draft["id"].as_str().unwrap()).unwrap();

    for product_id in [paid_product, free_product] {
        let (status, _) = send(
            &pool,
            Method::POST,
            &format!("/api/v1/sales/{sale_id}/items"),
            Some(&cookie),
            Some(json!({ "product_id": product_id, "quantity": "1" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/complete"),
        Some(&cookie),
        Some(json!({
            "payments": [{ "payment_method_id": method_id, "amount": "80.00" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Issue a cash-refund credit note for the paid item, and a zero-total note for the promo sample.
    let (status, cn_paid) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&cookie),
        Some(json!({
            "reason": "Returned by customer",
            "items": [{ "product_id": paid_product, "quantity": "1" }],
            "surplus_mode": "wallet_refund"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(cn_paid["is_reversed"], false);
    assert!(cn_paid["reversal_entry_id"].is_null());
    let cn_paid_id = Uuid::parse_str(cn_paid["id"].as_str().unwrap()).unwrap();
    let cn_payment_id = Uuid::parse_str(cn_paid["payment_id"].as_str().unwrap()).unwrap();
    let cn_payment_doc_number = cn_paid["payment_doc_number"].as_i64().unwrap();

    let (status, cn_zero) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&cookie),
        Some(json!({
            "reason": "Promo return",
            "items": [{ "product_id": free_product, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(cn_zero["total"], "0.00");
    assert_eq!(cn_zero["is_reversed"], false);
    let cn_zero_id = Uuid::parse_str(cn_zero["id"].as_str().unwrap()).unwrap();

    // Reverse the paid credit note's journal entry.
    let cn_je_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM journal_entries WHERE credit_note_id = $1 AND entry_type = 'credit_note'",
    )
    .bind(cn_paid_id)
    .fetch_one(&pool)
    .await
    .unwrap();

    let mut tx = pool.begin().await.unwrap();
    let rev = ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: cn_je_id,
            note: Some("Customer kept item"),
            created_by: actor_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // GET /sales/{id}/credit-notes projects reversal metadata, reopens totals/quantities,
    // and preserves the zero-total credit note.
    let (status, summary) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["refunded_total"], "0.00");
    assert_eq!(summary["refundable_total"], "80.00");
    assert_eq!(summary["wallet_refundable_capacity"], "80.00");

    let items = summary["items"].as_array().unwrap();
    let paid_line = items
        .iter()
        .find(|i| i["product_id"] == paid_product.to_string())
        .unwrap();
    assert_eq!(paid_line["credited_quantity"], "0");
    assert_eq!(paid_line["returnable_quantity"], "1");

    let notes = summary["credit_notes"].as_array().unwrap();
    assert_eq!(notes.len(), 2);
    let paid_note = notes
        .iter()
        .find(|n| n["id"] == cn_paid_id.to_string())
        .unwrap();
    assert_eq!(paid_note["is_reversed"], true);
    assert_eq!(paid_note["reversal_entry_id"], rev.entry.id.to_string());
    assert!(!paid_note["reversed_at"].is_null());
    assert_eq!(paid_note["reversal_reason"], "Customer kept item");

    let zero_note = notes
        .iter()
        .find(|n| n["id"] == cn_zero_id.to_string())
        .unwrap();
    assert_eq!(zero_note["is_reversed"], false);
    assert!(zero_note["reversal_entry_id"].is_null());
    assert!(zero_note["reversed_at"].is_null());
    assert!(zero_note["reversal_reason"].is_null());

    // Operational payment detail for the credit note refund is marked reversed.
    let (status, op_pay) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/payments/{cn_payment_id}"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(op_pay["is_reversed"], true);
    assert_eq!(op_pay["reversal_entry_id"], rev.entry.id.to_string());
    assert_eq!(op_pay["reversal_reason"], "Customer kept item");

    // Wallet movement shows reversal_in linked to the credit note payment & parent sale.
    let (status, movements) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(movements[0]["kind"], "reversal_in");
    assert_eq!(movements[0]["signed_amount"], "80.00");
    assert_eq!(movements[0]["sale_id"], sale_id.to_string());
    assert_eq!(movements[0]["payment_id"], cn_payment_id.to_string());
    assert_eq!(movements[0]["payment_doc_number"], cn_payment_doc_number);
}

#[sqlx::test]
async fn purchase_return_reversal_metadata_and_zero_total_preservation(pool: PgPool) {
    let (actor_id, cookie) = login_owner(&pool).await;
    let (wallet_id, method_id) = setup_wallet_and_method(&pool, &cookie, "Cash").await;
    let paid_product = setup_product(&pool, &cookie, "Sugar", "30.00", "60.00").await;
    let free_product = setup_product(&pool, &cookie, "Free Bag", "0.00", "0.00").await;
    let supplier_id = setup_supplier(&pool, &cookie, "Sweet Supply").await;

    let (status, draft) = send(
        &pool,
        Method::POST,
        "/api/v1/purchases/draft",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let purchase_id = Uuid::parse_str(draft["id"].as_str().unwrap()).unwrap();

    let (status, _) = send(
        &pool,
        Method::PUT,
        &format!("/api/v1/purchases/{purchase_id}/supplier"),
        Some(&cookie),
        Some(json!({ "supplier_id": supplier_id })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    for (product_id, cost) in [(paid_product, "30.00"), (free_product, "0.00")] {
        let (status, _) = send(
            &pool,
            Method::POST,
            &format!("/api/v1/purchases/{purchase_id}/items"),
            Some(&cookie),
            Some(json!({ "product_id": product_id, "quantity": "2", "unit_cost": cost })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    let (status, _) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/complete"),
        Some(&cookie),
        Some(json!({
            "payments": [{ "payment_method_id": method_id, "amount": "60.00" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Issue a paid purchase return and a zero-total purchase return.
    let (status, pr_paid) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&cookie),
        Some(json!({
            "reason": "Damaged bags",
            "items": [{ "product_id": paid_product, "quantity": "2" }],
            "surplus_mode": "wallet_refund"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(pr_paid["is_reversed"], false);
    let pr_paid_id = Uuid::parse_str(pr_paid["id"].as_str().unwrap()).unwrap();
    let pr_payment_id = Uuid::parse_str(pr_paid["payment_id"].as_str().unwrap()).unwrap();
    let pr_payment_doc_number = pr_paid["payment_doc_number"].as_i64().unwrap();

    let (status, pr_zero) = send(
        &pool,
        Method::POST,
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&cookie),
        Some(json!({
            "reason": "Returned sample",
            "items": [{ "product_id": free_product, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(pr_zero["total"], "0.00");
    assert_eq!(pr_zero["is_reversed"], false);
    let pr_zero_id = Uuid::parse_str(pr_zero["id"].as_str().unwrap()).unwrap();

    // Reverse the paid purchase return's journal entry.
    let pr_je_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM journal_entries WHERE purchase_return_id = $1 AND entry_type = 'purchase_return'",
    )
    .bind(pr_paid_id)
    .fetch_one(&pool)
    .await
    .unwrap();

    let mut tx = pool.begin().await.unwrap();
    let rev = ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: pr_je_id,
            note: Some("Return entered on wrong purchase"),
            created_by: actor_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let (status, summary) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["returned_total"], "0.00");
    assert_eq!(summary["returnable_total"], "60.00");
    assert_eq!(summary["wallet_refundable_capacity"], "60.00");

    let items = summary["items"].as_array().unwrap();
    let paid_line = items
        .iter()
        .find(|i| i["product_id"] == paid_product.to_string())
        .unwrap();
    assert_eq!(paid_line["returned_quantity"], "0");
    assert_eq!(paid_line["returnable_quantity"], "2");

    let returns = summary["returns"].as_array().unwrap();
    assert_eq!(returns.len(), 2);
    let paid_ret = returns
        .iter()
        .find(|r| r["id"] == pr_paid_id.to_string())
        .unwrap();
    assert_eq!(paid_ret["is_reversed"], true);
    assert_eq!(paid_ret["reversal_entry_id"], rev.entry.id.to_string());
    assert!(!paid_ret["reversed_at"].is_null());
    assert_eq!(
        paid_ret["reversal_reason"],
        "Return entered on wrong purchase"
    );

    let zero_ret = returns
        .iter()
        .find(|r| r["id"] == pr_zero_id.to_string())
        .unwrap();
    assert_eq!(zero_ret["is_reversed"], false);
    assert!(zero_ret["reversal_entry_id"].is_null());
    assert!(zero_ret["reversed_at"].is_null());
    assert!(zero_ret["reversal_reason"].is_null());

    // Wallet movement shows reversal_out linked to the purchase return payment & parent purchase.
    let (status, movements) = send(
        &pool,
        Method::GET,
        &format!("/api/v1/wallets/{wallet_id}/movements"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(movements[0]["kind"], "reversal_out");
    assert_eq!(movements[0]["signed_amount"], "-60.00");
    assert_eq!(movements[0]["purchase_id"], purchase_id.to_string());
    assert_eq!(movements[0]["payment_id"], pr_payment_id.to_string());
    assert_eq!(movements[0]["payment_doc_number"], pr_payment_doc_number);
}

#[sqlx::test]
async fn manual_wallet_movements_reject_reversal_in_and_reversal_out(pool: PgPool) {
    let (_actor_id, cookie) = login_owner(&pool).await;
    let (wallet_id, _method_id) = setup_wallet_and_method(&pool, &cookie, "Drawer").await;

    for kind in ["reversal_in", "reversal_out"] {
        let (status, body) = send(
            &pool,
            Method::POST,
            &format!("/api/v1/wallets/{wallet_id}/movements"),
            Some(&cookie),
            Some(json!({ "kind": kind, "amount": "25.00" })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{kind} must be rejected on manual movement route"
        );
        assert_eq!(
            body["detail"],
            "a reversal movement is recorded by reversing a document or payment, not by hand"
        );
    }
}
