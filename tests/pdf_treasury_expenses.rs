//! End-to-end HTTP integration tests for the treasury and expense PDF
//! endpoints: operational payments, customer receipts (A4 + 80mm thermal
//! ticket), supplier payments, and expenses.

use std::io::Write;
use std::process::{Command, Stdio};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use organox::auth::model::Role;
use organox::catalog::model::{MovementReason, ProductKind};
use organox::catalog::service::{self as catalog, CreateProductInput, RecordMovementInput};
use organox::customer_accounts::service::{self as customer_accounts, CollectInput};
use organox::customers::service::{self as customers, CreateCustomerInput};
use organox::payments::service::{
    self as payments, CreateMethodInput, CreateWalletInput, ReversePaymentInput,
};
use organox::purchases::service as purchases;
use organox::sales::service as sales;
use organox::supplier_accounts::service::{self as supplier_accounts, RecordPaymentInput};
use organox::suppliers::service::{self as suppliers, CreateSupplierInput};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::common::{app, seed_user_with_password};

const CUSTOMER_NAME: &str = "Panaderia Central";
const CUSTOMER_TAX_ID: &str = "30-77788899-1";
const OTHER_CUSTOMER_NAME: &str = "Other Bakery";
const OTHER_CUSTOMER_TAX_ID: &str = "30-77788899-2";
const SUPPLIER_NAME: &str = "Molino del Sur SA";
const SUPPLIER_TAX_ID: &str = "30-55511122-3";
const OTHER_SUPPLIER_NAME: &str = "Other Mill SA";
const OTHER_SUPPLIER_TAX_ID: &str = "30-55511122-4";
const PRODUCT_NAME: &str = "Harina 000";
const EMPLOYEE_MARKER: &str = "employee_marker_person";
const PAYMENT_NOTE_MARKER: &str = "PAYMENTNOTEMARKER4411";
const TENDER_REF_MARKER: &str = "TENDERREFMARKER5522";
const TENDER_NOTE_MARKER: &str = "TENDERNOTEMARKER6633";
const REVERSAL_REASON_MARKER: &str = "REVERSALREASONMARKER7744";
const DEFAULT_PAYMENT_NOTE: &str = "Overpayment collection";
const DEFAULT_PAYMENT_REFERENCE: &str = "TRF-5";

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
    let raw = resp
        .headers()
        .get(header::SET_COOKIE)
        .expect("Set-Cookie header")
        .to_str()
        .unwrap();
    raw.split(';').next().unwrap().to_string()
}

async fn send_raw(
    pool: &PgPool,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    let req = match body {
        Some(b) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };

    let resp = app(pool.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
}

fn parse_json(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).expect("json response body")
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
}

fn extract_pdf_text_if_available(pdf_bytes: &[u8]) -> Option<String> {
    let mut child = Command::new("pdftotext")
        .args(["-raw", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(pdf_bytes).ok()?;
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn assert_problem(
    status: StatusCode,
    headers: &HeaderMap,
    expected: StatusCode,
    label: &'static str,
) {
    assert_eq!(status, expected, "{label}");
    assert!(
        header_str(headers, "content-type").starts_with("application/problem+json"),
        "{label}: expected problem+json error response"
    );
}

fn assert_pdf_contract(headers: &HeaderMap, disposition: &str, filename: &str) {
    assert_eq!(header_str(headers, "content-type"), "application/pdf");
    assert_eq!(
        header_str(headers, "content-disposition"),
        format!("{disposition}; filename=\"{filename}\"")
    );
    assert_eq!(header_str(headers, "x-content-type-options"), "nosniff");
    assert_eq!(header_str(headers, "cache-control"), "private, no-store");
}

async fn seed_wallet_and_method(pool: &PgPool, wallet_name: &str, method_name: &str) -> Uuid {
    let wallet_id = payments::create_wallet(
        pool,
        CreateWalletInput {
            name: wallet_name.to_string(),
        },
    )
    .await
    .expect("create wallet");

    payments::create_method(
        pool,
        CreateMethodInput {
            name: method_name.to_string(),
            wallet_id,
        },
    )
    .await
    .expect("create method")
}

async fn seed_product(pool: &PgPool, actor: Uuid, label: &str) -> Uuid {
    let product_id = catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: None,
            barcode: None,
            name: format!("{PRODUCT_NAME} {label}"),
            description: None,
            cost: None,
            price: Some(dec!(100.00)),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect("create product");

    catalog::record_movement(
        pool,
        RecordMovementInput {
            product_id,
            reason: MovementReason::Purchase,
            quantity: dec!(20),
            unit_cost: None,
            note: None,
            actor_id: actor,
        },
    )
    .await
    .expect("record stock");

    product_id
}

async fn seed_customer(
    pool: &PgPool,
    name: &str,
    tax_id: &str,
    credit_limit: Option<Decimal>,
) -> Uuid {
    customers::create_customer(
        pool,
        CreateCustomerInput {
            name: name.to_string(),
            tax_id: Some(tax_id.to_string()),
            email: None,
            phone: None,
            credit_limit,
            payment_term_days: None,
        },
    )
    .await
    .expect("create customer")
}

async fn seed_supplier(pool: &PgPool, name: &str, tax_id: &str) -> Uuid {
    suppliers::create_supplier(
        pool,
        CreateSupplierInput {
            name: name.to_string(),
            tax_id: Some(tax_id.to_string()),
            email: None,
            phone: None,
            credit_limit: None,
            payment_term_days: None,
        },
    )
    .await
    .expect("create supplier")
}

struct ReceiptSeed {
    customer_id: Uuid,
    sale_doc_number: i64,
    receipt_id: Uuid,
    operational_payment_id: Uuid,
    payment_doc_number: i64,
}

async fn seed_receipt(pool: &PgPool, actor: Uuid, label: &str) -> ReceiptSeed {
    let customer_id =
        seed_customer(pool, CUSTOMER_NAME, CUSTOMER_TAX_ID, Some(dec!(50000.00))).await;
    let product_id = seed_product(pool, actor, label).await;
    let method_id =
        seed_wallet_and_method(pool, &format!("{label} Wallet"), &format!("{label} Method")).await;

    let (sale_id, _) = sales::open_draft(pool, actor).await.expect("open sale");
    sales::set_customer(pool, sale_id, Some(customer_id))
        .await
        .expect("set customer");
    sales::add_item(pool, sale_id, product_id, dec!(2))
        .await
        .expect("add item");
    sales::complete_with_on_account(pool, sale_id, actor, &[], dec!(200.00))
        .await
        .expect("complete sale on account");
    let sale_doc_number: i64 = sqlx::query_scalar("SELECT doc_number FROM sales WHERE id = $1")
        .bind(sale_id)
        .fetch_one(pool)
        .await
        .expect("sale doc number");

    let allocations = [(sale_id, dec!(200.00))];
    let collected = customer_accounts::collect(
        pool,
        customer_id,
        CollectInput {
            payment_method_id: method_id,
            amount: dec!(250.00),
            allocations: &allocations,
            idempotency_key: None,
            reference_number: Some(DEFAULT_PAYMENT_REFERENCE),
            note: Some(DEFAULT_PAYMENT_NOTE),
            actor,
        },
    )
    .await
    .expect("collect receipt");

    ReceiptSeed {
        customer_id,
        sale_doc_number,
        receipt_id: collected.entry_id,
        operational_payment_id: collected
            .operational_payment_id
            .expect("receipt operational payment id"),
        payment_doc_number: collected.doc_number.expect("receipt payment doc number"),
    }
}

struct SupplierPaymentSeed {
    supplier_id: Uuid,
    purchase_doc_number: i64,
    payment_id: Uuid,
    operational_payment_id: Uuid,
    payment_doc_number: i64,
}

async fn seed_supplier_payment(pool: &PgPool, actor: Uuid, label: &str) -> SupplierPaymentSeed {
    let supplier_id = seed_supplier(pool, SUPPLIER_NAME, SUPPLIER_TAX_ID).await;
    let product_id = seed_product(pool, actor, label).await;
    let method_id =
        seed_wallet_and_method(pool, &format!("{label} Wallet"), &format!("{label} Method")).await;

    let (purchase_id, _) = purchases::open_draft(pool, actor)
        .await
        .expect("open purchase draft");
    purchases::set_supplier(pool, purchase_id, Some(supplier_id))
        .await
        .expect("set supplier");
    purchases::add_item(pool, purchase_id, product_id, dec!(2), dec!(100.00))
        .await
        .expect("add item");
    purchases::complete_with_options(
        pool,
        purchase_id,
        actor,
        &[],
        dec!(200.00),
        Some("Weekly order"),
        None,
        None,
        None,
    )
    .await
    .expect("complete purchase on account");
    let purchase_doc_number: i64 =
        sqlx::query_scalar("SELECT doc_number FROM purchases WHERE id = $1")
            .bind(purchase_id)
            .fetch_one(pool)
            .await
            .expect("purchase doc number");

    let allocations = [(purchase_id, dec!(150.00))];
    let recorded = supplier_accounts::record_payment(
        pool,
        supplier_id,
        RecordPaymentInput {
            payment_method_id: method_id,
            amount: dec!(150.00),
            allocations: &allocations,
            idempotency_key: None,
            reference_number: Some("WIRE-1"),
            note: Some("Partial wire"),
            actor,
        },
    )
    .await
    .expect("record supplier payment");

    SupplierPaymentSeed {
        supplier_id,
        purchase_doc_number,
        payment_id: recorded.entry_id,
        operational_payment_id: recorded
            .operational_payment_id
            .expect("supplier payment operational id"),
        payment_doc_number: recorded.doc_number.expect("supplier payment doc number"),
    }
}

async fn create_category(pool: &PgPool, cookie: &str, name: &str) -> Uuid {
    let (status, _, bytes) = send_raw(
        pool,
        "POST",
        "/api/v1/expense-categories",
        Some(cookie),
        Some(json!({ "name": name })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create category");
    let body = parse_json(&bytes);
    Uuid::parse_str(body["id"].as_str().expect("category id")).expect("uuid")
}

async fn create_expense(pool: &PgPool, cookie: &str, body: Value) -> Value {
    let (status, _, bytes) =
        send_raw(pool, "POST", "/api/v1/expenses", Some(cookie), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "create expense");
    parse_json(&bytes)
}

#[sqlx::test]
async fn unauthenticated_treasury_and_expense_pdf_endpoints_return_401(pool: PgPool) {
    for (label, uri) in [
        (
            "operational payment",
            format!("/api/v1/payments/{}/pdf", Uuid::now_v7()),
        ),
        (
            "customer receipt",
            format!(
                "/api/v1/customers/{}/receipts/{}/pdf",
                Uuid::now_v7(),
                Uuid::now_v7()
            ),
        ),
        (
            "supplier payment",
            format!(
                "/api/v1/suppliers/{}/payments/{}/pdf",
                Uuid::now_v7(),
                Uuid::now_v7()
            ),
        ),
        (
            "expense",
            format!("/api/v1/expenses/{}/pdf", Uuid::now_v7()),
        ),
    ] {
        let (status, headers, _) = send_raw(&pool, "GET", &uri, None, None).await;
        assert_problem(status, &headers, StatusCode::UNAUTHORIZED, label);
    }
}

#[sqlx::test]
async fn missing_and_mismatched_treasury_pdf_endpoints_return_404(pool: PgPool) {
    let (manager_id, manager_password) =
        seed_user_with_password(&pool, "treasury_pdf_404", Role::Manager).await;
    let cookie = login_cookie(&pool, "treasury_pdf_404", &manager_password).await;

    for (label, uri) in [
        (
            "unknown payment",
            format!("/api/v1/payments/{}/pdf", Uuid::now_v7()),
        ),
        (
            "unknown customer receipt",
            format!(
                "/api/v1/customers/{}/receipts/{}/pdf",
                Uuid::now_v7(),
                Uuid::now_v7()
            ),
        ),
        (
            "unknown supplier payment",
            format!(
                "/api/v1/suppliers/{}/payments/{}/pdf",
                Uuid::now_v7(),
                Uuid::now_v7()
            ),
        ),
        (
            "unknown expense",
            format!("/api/v1/expenses/{}/pdf", Uuid::now_v7()),
        ),
    ] {
        let (status, headers, _) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
        assert_problem(status, &headers, StatusCode::NOT_FOUND, label);
    }

    let receipt = seed_receipt(&pool, manager_id, "mismatch_receipt").await;
    let other_customer = seed_customer(
        &pool,
        OTHER_CUSTOMER_NAME,
        OTHER_CUSTOMER_TAX_ID,
        Some(dec!(1000.00)),
    )
    .await;
    for (label, uri) in [
        (
            "mismatched customer",
            format!(
                "/api/v1/customers/{other_customer}/receipts/{}/pdf",
                receipt.receipt_id
            ),
        ),
        (
            "unknown receipt",
            format!(
                "/api/v1/customers/{}/receipts/{}/pdf",
                receipt.customer_id,
                Uuid::now_v7()
            ),
        ),
    ] {
        let (status, headers, _) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
        assert_problem(status, &headers, StatusCode::NOT_FOUND, label);
    }

    let payment = seed_supplier_payment(&pool, manager_id, "mismatch_payment").await;
    let other_supplier = seed_supplier(&pool, OTHER_SUPPLIER_NAME, OTHER_SUPPLIER_TAX_ID).await;
    for (label, uri) in [
        (
            "mismatched supplier",
            format!(
                "/api/v1/suppliers/{other_supplier}/payments/{}/pdf",
                payment.payment_id
            ),
        ),
        (
            "unknown supplier payment",
            format!(
                "/api/v1/suppliers/{}/payments/{}/pdf",
                payment.supplier_id,
                Uuid::now_v7()
            ),
        ),
    ] {
        let (status, headers, _) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
        assert_problem(status, &headers, StatusCode::NOT_FOUND, label);
    }
}

#[sqlx::test]
async fn invalid_query_params_return_400_for_treasury_and_expense_pdf_endpoints(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "treasury_pdf_badq", Role::Owner).await;
    let cookie = login_cookie(&pool, "treasury_pdf_badq", &password).await;

    let bases = [
        (
            "payment",
            format!("/api/v1/payments/{}/pdf", Uuid::now_v7()),
        ),
        (
            "customer receipt",
            format!(
                "/api/v1/customers/{}/receipts/{}/pdf",
                Uuid::now_v7(),
                Uuid::now_v7()
            ),
        ),
        (
            "supplier payment",
            format!(
                "/api/v1/suppliers/{}/payments/{}/pdf",
                Uuid::now_v7(),
                Uuid::now_v7()
            ),
        ),
        (
            "expense",
            format!("/api/v1/expenses/{}/pdf", Uuid::now_v7()),
        ),
    ];
    for (label, base) in bases {
        for query in ["format=letter", "disposition=download", "lang=fr"] {
            let uri = format!("{base}?{query}");
            let (status, headers, _) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
            assert_problem(status, &headers, StatusCode::BAD_REQUEST, label);
        }
    }
}

#[sqlx::test]
async fn treasury_pdf_uses_settings_locale_when_lang_is_omitted(pool: PgPool) {
    let (owner_id, password) =
        seed_user_with_password(&pool, "settings_locale_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "settings_locale_owner", &password).await;
    let receipt = seed_receipt(&pool, owner_id, "settings_locale_receipt").await;

    let (status, _, _) = send_raw(
        &pool,
        "PATCH",
        "/api/v1/settings",
        Some(&cookie),
        Some(json!({ "locale": "es" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "update settings locale");

    let uri = format!(
        "/api/v1/customers/{}/receipts/{}/pdf",
        receipt.customer_id, receipt.receipt_id
    );
    let (status, headers, bytes) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(
        &headers,
        "inline",
        &format!("PAG-{}.pdf", receipt.payment_doc_number),
    );
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Cobro a cliente"),
            "settings locale must localize receipt PDF title"
        );
        assert!(
            text.contains("Crédito disponible"),
            "settings locale must localize receipt PDF labels"
        );
        assert!(
            text.contains("Comprobante interno — No válido como factura"),
            "settings locale must localize receipt PDF footer notice"
        );
        assert!(
            !text.contains("Customer receipt"),
            "settings locale must not fall back to English receipt title"
        );
    }

    let (status, headers, bytes) =
        send_raw(&pool, "GET", &format!("{uri}?lang=en"), Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(
        &headers,
        "inline",
        &format!("PAY-{}.pdf", receipt.payment_doc_number),
    );
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Customer receipt"),
            "lang override must render English receipt title"
        );
        assert!(
            text.contains("Available credit"),
            "lang override must render English receipt labels"
        );
        assert!(
            text.contains("Internal document — Not a tax invoice"),
            "lang override must render English receipt footer notice"
        );
    }
}

#[sqlx::test]
async fn operational_payment_a4_pdf_headers_details_watermark_and_localization(pool: PgPool) {
    let (owner_id, password) =
        seed_user_with_password(&pool, "payment_pdf_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "payment_pdf_owner", &password).await;
    let receipt = seed_receipt(&pool, owner_id, "payment_pdf").await;
    let uri = format!("/api/v1/payments/{}/pdf", receipt.operational_payment_id);

    let (status, headers, bytes) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(
        &headers,
        "inline",
        &format!("PAY-{}.pdf", receipt.payment_doc_number),
    );
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(text.contains("Payment"), "payment PDF must show title");
        assert!(
            text.contains("Customer receipt"),
            "payment PDF must show kind"
        );
        assert!(text.contains("Inflow"), "payment PDF must show direction");
        assert!(
            text.contains(CUSTOMER_NAME),
            "payment PDF must show customer"
        );
        assert!(text.contains("250.00"), "payment PDF must show total");
        assert!(
            text.contains("payment_pdf Method"),
            "payment PDF must show tender method"
        );
        assert!(
            text.contains("payment_pdf Wallet"),
            "payment PDF must show tender wallet"
        );
        assert!(
            text.contains(DEFAULT_PAYMENT_REFERENCE),
            "payment PDF must show tender reference"
        );
        assert!(
            text.contains(DEFAULT_PAYMENT_NOTE),
            "payment PDF must show payment note"
        );
        assert!(
            text.contains("payment_pdf_owner"),
            "payment PDF must show operator"
        );
        assert!(
            text.contains("Internal document — Not a tax invoice"),
            "payment PDF must include standard footer notice"
        );
    }

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("{uri}?lang=es&disposition=attachment"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(
        &headers,
        "attachment",
        &format!("PAG-{}.pdf", receipt.payment_doc_number),
    );
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(text.contains("Pago"), "es payment PDF must be localized");
        assert!(
            text.contains("Cobro a cliente"),
            "es payment PDF must show localized kind"
        );
        assert!(
            text.contains("Ingreso"),
            "es payment PDF must show localized direction"
        );
        assert!(
            text.contains("Comprobante interno — No válido como factura"),
            "es payment PDF must include localized footer notice"
        );
    }

    for query in ["format=ticket80", "format=ticket80&lang=es"] {
        let uri = format!("{uri}?{query}");
        let (status, headers, _) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
        assert_problem(
            status,
            &headers,
            StatusCode::BAD_REQUEST,
            "payment ticket80",
        );
    }

    payments::reverse_operational_payment(
        &pool,
        receipt.operational_payment_id,
        ReversePaymentInput {
            reason: REVERSAL_REASON_MARKER.to_string(),
            idempotency_key: None,
            actor_id: owner_id,
            can_manage_payroll: true,
        },
    )
    .await
    .expect("reverse payment");

    let (status, _, bytes) =
        send_raw(&pool, "GET", &format!("{uri}?lang=en"), Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Reversed"),
            "reversed payment must show status"
        );
        assert!(
            text.contains("REVERSED"),
            "reversed payment must render watermark"
        );
        assert!(
            text.contains(REVERSAL_REASON_MARKER),
            "reversed payment must show reversal reason"
        );
    }

    let (status, _, bytes) =
        send_raw(&pool, "GET", &format!("{uri}?lang=es"), Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("REVERTIDO"),
            "es reversed payment must render watermark"
        );
    }
}

#[sqlx::test]
async fn customer_receipt_a4_ticket80_pdf_headers_details_localization_and_reversal(pool: PgPool) {
    let (owner_id, password) =
        seed_user_with_password(&pool, "receipt_pdf_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "receipt_pdf_owner", &password).await;
    let receipt = seed_receipt(&pool, owner_id, "receipt_pdf").await;
    let uri = format!(
        "/api/v1/customers/{}/receipts/{}/pdf",
        receipt.customer_id, receipt.receipt_id
    );

    let (status, headers, a4_bytes) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(
        &headers,
        "inline",
        &format!("PAY-{}.pdf", receipt.payment_doc_number),
    );
    assert!(a4_bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&a4_bytes) {
        assert!(
            text.contains("Customer receipt"),
            "receipt PDF must show title"
        );
        assert!(
            text.contains(CUSTOMER_NAME),
            "receipt PDF must show customer"
        );
        assert!(
            text.contains(CUSTOMER_TAX_ID),
            "receipt PDF must show customer tax id"
        );
        assert!(
            text.contains("Available credit"),
            "receipt PDF must show available credit label"
        );
        assert!(
            text.contains("50.00"),
            "receipt PDF must show available credit amount"
        );
        assert!(
            text.contains("Amount: 250.00"),
            "receipt PDF must show collected amount"
        );
        assert!(
            text.contains("Allocated: 200.00"),
            "receipt PDF must show allocated total"
        );
        assert!(
            text.contains(&format!("S-{}", receipt.sale_doc_number)),
            "receipt PDF must show allocated sale document"
        );
        assert!(
            text.contains("receipt_pdf Method"),
            "receipt PDF must show tender method"
        );
        assert!(
            text.contains("receipt_pdf Wallet"),
            "receipt PDF must show tender wallet"
        );
        assert!(
            text.contains(DEFAULT_PAYMENT_REFERENCE),
            "receipt PDF must show tender reference"
        );
        assert!(
            text.contains(DEFAULT_PAYMENT_NOTE),
            "receipt PDF must show receipt note"
        );
        assert!(
            text.contains("receipt_pdf_owner"),
            "receipt PDF must show operator"
        );
        assert!(
            text.contains("Internal document — Not a tax invoice"),
            "receipt PDF must include standard footer notice"
        );
        assert!(
            !text.contains("Price updates breakdown"),
            "receipt PDF without price adjustments must not render the breakdown section"
        );
    }

    let (status, headers, ticket_bytes) = send_raw(
        &pool,
        "GET",
        &format!("{uri}?format=ticket80&disposition=attachment"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(
        &headers,
        "attachment",
        &format!("PAY-{}.pdf", receipt.payment_doc_number),
    );
    assert!(ticket_bytes.starts_with(b"%PDF-"));
    assert_ne!(
        ticket_bytes, a4_bytes,
        "ticket80 layout must differ from A4"
    );

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("{uri}?lang=es&format=ticket80&disposition=attachment"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(
        &headers,
        "attachment",
        &format!("PAG-{}.pdf", receipt.payment_doc_number),
    );
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Cobro a cliente"),
            "es receipt PDF must show localized title"
        );
        assert!(
            text.contains("Crédito disponible"),
            "es receipt PDF must show available credit label"
        );
        assert!(
            text.contains("50,00"),
            "es receipt PDF must show localized available credit"
        );
        assert!(
            text.contains("Importe: 250,00"),
            "es receipt PDF must show localized amount"
        );
        assert!(
            text.contains("Asignado: 200,00"),
            "es receipt PDF must show localized allocated total"
        );
        assert!(
            text.contains("Comprobante interno — No válido como factura"),
            "es receipt PDF must include localized footer notice"
        );
        assert!(
            !text.contains("Detalle de actualizaciones de precio"),
            "es receipt PDF without price adjustments must not render the breakdown section"
        );
    }

    payments::reverse_operational_payment(
        &pool,
        receipt.operational_payment_id,
        ReversePaymentInput {
            reason: REVERSAL_REASON_MARKER.to_string(),
            idempotency_key: None,
            actor_id: owner_id,
            can_manage_payroll: true,
        },
    )
    .await
    .expect("reverse receipt");

    let (status, _, bytes) =
        send_raw(&pool, "GET", &format!("{uri}?lang=en"), Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Reversed"),
            "reversed receipt must show status"
        );
        assert!(
            text.contains("REVERSED"),
            "reversed receipt must render watermark"
        );
        assert!(
            text.contains(REVERSAL_REASON_MARKER),
            "reversed receipt must show reversal reason"
        );
    }

    let (status, _, bytes) =
        send_raw(&pool, "GET", &format!("{uri}?lang=es"), Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("REVERTIDO"),
            "es reversed receipt must render watermark"
        );
    }
}

#[sqlx::test]
async fn supplier_payment_a4_pdf_headers_details_localization_and_reversal(pool: PgPool) {
    let (owner_id, password) =
        seed_user_with_password(&pool, "supplier_payment_pdf_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "supplier_payment_pdf_owner", &password).await;
    let payment = seed_supplier_payment(&pool, owner_id, "supplier_payment_pdf").await;
    let uri = format!(
        "/api/v1/suppliers/{}/payments/{}/pdf",
        payment.supplier_id, payment.payment_id
    );

    let (status, headers, bytes) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(
        &headers,
        "inline",
        &format!("PAY-{}.pdf", payment.payment_doc_number),
    );
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Supplier payment"),
            "supplier payment PDF must show title"
        );
        assert!(
            text.contains(SUPPLIER_NAME),
            "supplier payment PDF must show supplier"
        );
        assert!(
            text.contains(SUPPLIER_TAX_ID),
            "supplier payment PDF must show supplier tax id"
        );
        assert!(
            text.contains("Amount: 150.00"),
            "supplier payment PDF must show amount"
        );
        assert!(
            text.contains("Allocated: 150.00"),
            "supplier payment PDF must show allocated total"
        );
        assert!(
            text.contains(&format!("P-{}", payment.purchase_doc_number)),
            "supplier payment PDF must show allocated purchase document"
        );
        assert!(
            text.contains("supplier_payment_pdf Method"),
            "supplier payment PDF must show tender method"
        );
        assert!(
            text.contains("supplier_payment_pdf Wallet"),
            "supplier payment PDF must show tender wallet"
        );
        assert!(
            text.contains("WIRE-1"),
            "supplier payment PDF must show reference"
        );
        assert!(
            text.contains("Partial wire"),
            "supplier payment PDF must show note"
        );
        assert!(
            text.contains("supplier_payment_pdf_owner"),
            "supplier payment PDF must show operator"
        );
        assert!(
            text.contains("Internal document — Not a tax invoice"),
            "supplier payment PDF must include standard footer notice"
        );
    }

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("{uri}?lang=es&disposition=attachment"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(
        &headers,
        "attachment",
        &format!("PAG-{}.pdf", payment.payment_doc_number),
    );
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Pago a proveedor"),
            "es supplier payment PDF must be localized"
        );
        assert!(
            text.contains("Proveedor"),
            "es supplier payment PDF must show supplier label"
        );
        assert!(
            text.contains("Importe: 150,00"),
            "es supplier payment PDF must show localized amount"
        );
        assert!(
            text.contains("Asignado: 150,00"),
            "es supplier payment PDF must show localized allocated total"
        );
        assert!(
            text.contains("Comprobante interno — No válido como factura"),
            "es supplier payment PDF must include localized footer notice"
        );
    }

    for query in ["format=ticket80", "format=ticket80&lang=es"] {
        let uri = format!("{uri}?{query}");
        let (status, headers, _) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
        assert_problem(
            status,
            &headers,
            StatusCode::BAD_REQUEST,
            "supplier payment ticket80",
        );
    }

    payments::reverse_operational_payment(
        &pool,
        payment.operational_payment_id,
        ReversePaymentInput {
            reason: REVERSAL_REASON_MARKER.to_string(),
            idempotency_key: None,
            actor_id: owner_id,
            can_manage_payroll: true,
        },
    )
    .await
    .expect("reverse supplier payment");

    let (status, _, bytes) =
        send_raw(&pool, "GET", &format!("{uri}?lang=en"), Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Reversed"),
            "reversed supplier payment must show status"
        );
        assert!(
            text.contains("REVERSED"),
            "reversed supplier payment must render watermark"
        );
        assert!(
            text.contains(REVERSAL_REASON_MARKER),
            "reversed supplier payment must show reversal reason"
        );
    }

    let (status, _, bytes) =
        send_raw(&pool, "GET", &format!("{uri}?lang=es"), Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("REVERTIDO"),
            "es reversed supplier payment must render watermark"
        );
    }
}

#[sqlx::test]
async fn expense_a4_pdf_headers_details_localization_void_watermark_and_ticket_rejection(
    pool: PgPool,
) {
    let (_, password) = seed_user_with_password(&pool, "expense_pdf_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "expense_pdf_owner", &password).await;
    let category_id = create_category(&pool, &cookie, "PDF Utilities").await;
    let supplier_id = seed_supplier(&pool, SUPPLIER_NAME, SUPPLIER_TAX_ID).await;
    let method_id = seed_wallet_and_method(&pool, "Bank Wallet", "Bank Transfer").await;

    let created = create_expense(
        &pool,
        &cookie,
        json!({
            "category_id": category_id,
            "supplier_id": supplier_id,
            "payee_name": "Acme Utility",
            "document_type": "invoice",
            "external_reference": "INV-100",
            "description": "Monthly electricity bill",
            "note": "Main office",
            "expense_date": "2026-02-10",
            "due_date": "2026-02-20",
            "total": "150.00",
            "idempotency_key": null,
            "payments": [{
                "payment_method_id": method_id,
                "amount": "40.00",
                "reference_number": "TRF-1",
                "note": "First installment"
            }]
        }),
    )
    .await;
    let expense_id = Uuid::parse_str(created["id"].as_str().expect("expense id")).expect("uuid");
    let expense_doc_number = created["doc_number"].as_i64().expect("expense doc number");
    let payment_id = Uuid::parse_str(
        created["payments"][0]["id"]
            .as_str()
            .expect("expense payment id"),
    )
    .expect("uuid");
    let payment_doc_number = created["payments"][0]["doc_number"]
        .as_i64()
        .expect("expense payment doc number");
    let uri = format!("/api/v1/expenses/{expense_id}/pdf");

    let (status, headers, bytes) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(
        &headers,
        "inline",
        &format!("EXP-{expense_doc_number:06}.pdf"),
    );
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(text.contains("Expense"), "expense PDF must show title");
        assert!(
            text.contains("PDF Utilities"),
            "expense PDF must show category"
        );
        assert!(text.contains("Acme Utility"), "expense PDF must show payee");
        assert!(
            text.contains(SUPPLIER_NAME),
            "expense PDF must show supplier"
        );
        assert!(
            text.contains("Invoice"),
            "expense PDF must show document type"
        );
        assert!(
            text.contains("INV-100"),
            "expense PDF must show external reference"
        );
        assert!(
            text.contains("Monthly electricity bill"),
            "expense PDF must show description"
        );
        assert!(text.contains("Main office"), "expense PDF must show note");
        assert!(
            text.contains("Total: 150.00"),
            "expense PDF must show total"
        );
        assert!(
            text.contains("Paid: 40.00"),
            "expense PDF must show paid total"
        );
        assert!(
            text.contains("Outstanding: 110.00"),
            "expense PDF must show outstanding balance"
        );
        assert!(
            text.contains("Partially paid"),
            "expense PDF must show status"
        );
        assert!(
            text.contains(&format!("PAY-{payment_doc_number}")),
            "expense PDF must show payment document number"
        );
        assert!(
            text.contains("Bank Transfer"),
            "expense PDF must show tender method"
        );
        assert!(
            text.contains("Bank Wallet"),
            "expense PDF must show tender wallet"
        );
        assert!(
            text.contains("TRF-1"),
            "expense PDF must show tender reference"
        );
        assert!(
            text.contains("First installment"),
            "expense PDF must show tender note"
        );
        assert!(
            text.contains("expense_pdf_owner"),
            "expense PDF must show operator"
        );
        assert!(
            text.contains("Internal document — Not a tax invoice"),
            "expense PDF must include standard footer notice"
        );
    }

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("{uri}?lang=es&disposition=attachment"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(
        &headers,
        "attachment",
        &format!("EXP-{expense_doc_number:06}.pdf"),
    );
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(text.contains("Gasto"), "es expense PDF must be localized");
        assert!(
            text.contains("Categoría"),
            "es expense PDF must show category label"
        );
        assert!(
            text.contains("Beneficiario"),
            "es expense PDF must show payee label"
        );
        assert!(
            text.contains("Proveedor"),
            "es expense PDF must show supplier label"
        );
        assert!(
            text.contains("Factura"),
            "es expense PDF must show document type"
        );
        assert!(
            text.contains("Referencia externa"),
            "es expense PDF must show external reference label"
        );
        assert!(
            text.contains("Descripción"),
            "es expense PDF must show description label"
        );
        assert!(
            text.contains("Total: 150,00"),
            "es expense PDF must show localized total"
        );
        assert!(
            text.contains("Pagado: 40,00"),
            "es expense PDF must show localized paid total"
        );
        assert!(
            text.contains("Saldo pendiente: 110,00"),
            "es expense PDF must show localized outstanding balance"
        );
        assert!(
            text.contains("Pago parcial"),
            "es expense PDF must show localized status"
        );
        assert!(
            text.contains("Comprobante de pago: PAG-"),
            "es expense PDF must show payment document label"
        );
        assert!(
            text.contains("Comprobante interno — No válido como factura"),
            "es expense PDF must include localized footer notice"
        );
    }

    for query in ["format=ticket80", "format=ticket80&lang=es"] {
        let uri = format!("{uri}?{query}");
        let (status, headers, _) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
        assert_problem(
            status,
            &headers,
            StatusCode::BAD_REQUEST,
            "expense ticket80",
        );
    }

    // An expense has no draft state (ExpenseStatus is pending/partial/paid/voided),
    // so a pending expense is printable immediately and a voided one carries the watermark.
    let pending = create_expense(
        &pool,
        &cookie,
        json!({
            "category_id": category_id,
            "supplier_id": null,
            "payee_name": "Pending Payee",
            "document_type": "receipt",
            "external_reference": "PEND-1",
            "description": "Pending bill",
            "note": null,
            "expense_date": "2026-02-10",
            "due_date": null,
            "total": "75.00",
            "idempotency_key": null,
            "payments": []
        }),
    )
    .await;
    let pending_id = Uuid::parse_str(pending["id"].as_str().expect("pending id")).expect("uuid");
    let pending_uri = format!("/api/v1/expenses/{pending_id}/pdf");
    let (status, headers, bytes) = send_raw(&pool, "GET", &pending_uri, Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(
        &headers,
        "inline",
        &format!(
            "EXP-{:06}.pdf",
            pending["doc_number"].as_i64().expect("doc")
        ),
    );
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Pending"),
            "pending expense must render status"
        );
        assert!(
            !text.contains("VOID"),
            "active expense must not render a void watermark"
        );
    }

    let (status, _, _) = send_raw(
        &pool,
        "POST",
        &format!("/api/v1/expenses/{pending_id}/void"),
        Some(&cookie),
        Some(json!({ "reason": "Entered by mistake" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "void expense");

    let (status, _, bytes) = send_raw(
        &pool,
        "GET",
        &format!("{pending_uri}?lang=en"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(text.contains("Voided"), "voided expense must show status");
        assert!(
            text.contains("VOID"),
            "voided expense must render watermark"
        );
    }

    let (status, _, bytes) = send_raw(
        &pool,
        "GET",
        &format!("{pending_uri}?lang=es"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Anulado"),
            "es voided expense must localize status"
        );
        assert!(
            text.contains("ANULADO"),
            "es voided expense must render localized watermark"
        );
    }

    let (status, _, _) = send_raw(
        &pool,
        "POST",
        &format!("/api/v1/payments/{payment_id}/reverse"),
        Some(&cookie),
        Some(json!({ "reason": REVERSAL_REASON_MARKER })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse expense payment");

    let (status, _, bytes) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Paid: 0.00"),
            "reversed payment updates paid total"
        );
        assert!(
            text.contains("Outstanding: 150.00"),
            "reversed payment updates outstanding"
        );
        assert!(
            text.contains("Status: Reversed"),
            "reversed payment shows status"
        );
        assert!(
            text.contains("Reversal reason: "),
            "reversed payment shows reason label"
        );
        assert!(
            text.contains(REVERSAL_REASON_MARKER),
            "reversed payment shows reason"
        );
    }
    let (status, _, bytes) =
        send_raw(&pool, "GET", &format!("{uri}?lang=es"), Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Pagado: 0,00"),
            "es reversed payment updates paid total"
        );
        assert!(
            text.contains("Saldo pendiente: 150,00"),
            "es reversed payment updates outstanding"
        );
        assert!(
            text.contains("Estado: Revertida"),
            "es reversed payment localizes status"
        );
        assert!(
            text.contains("Motivo de reversión"),
            "es reversed payment localizes reason"
        );
    }
}

#[sqlx::test]
async fn employee_payment_pdf_redacts_details_for_manager_and_shows_them_for_owner(pool: PgPool) {
    let (_, owner_password) = seed_user_with_password(&pool, "redaction_owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "redaction_owner", &owner_password).await;
    let (_, manager_password) =
        seed_user_with_password(&pool, "redaction_manager", Role::Manager).await;
    let manager_cookie = login_cookie(&pool, "redaction_manager", &manager_password).await;
    let (employee_id, _) = seed_user_with_password(&pool, EMPLOYEE_MARKER, Role::Manager).await;
    let method_id = seed_wallet_and_method(&pool, "Payroll Wallet", "Payroll Method").await;

    let (status, _, profile_bytes) = send_raw(
        &pool,
        "POST",
        "/api/v1/payroll/profiles",
        Some(&owner_cookie),
        Some(json!({
            "user_id": employee_id,
            "pay_frequency": "monthly",
            "base_salary": "1000.00"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create payroll profile");
    let profile = parse_json(&profile_bytes);
    let profile_id = Uuid::parse_str(profile["id"].as_str().expect("profile id")).expect("uuid");

    let (status, _, settlement_bytes) = send_raw(
        &pool,
        "POST",
        "/api/v1/payroll/settlements",
        Some(&owner_cookie),
        Some(json!({
            "payroll_profile_id": profile_id,
            "period_start": "2026-01-01",
            "period_end": "2026-01-31",
            "settlement_date": "2026-01-31",
            "base_amount": "300.00",
            "apply_advances": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create settlement");
    let settlement = parse_json(&settlement_bytes);
    let settlement_id =
        Uuid::parse_str(settlement["id"].as_str().expect("settlement id")).expect("uuid");
    let settlement_doc_number: i64 =
        sqlx::query_scalar("SELECT doc_number FROM payroll_settlements WHERE id = $1")
            .bind(settlement_id)
            .fetch_one(&pool)
            .await
            .expect("settlement doc number");
    let settlement_number = format!("PAY-{settlement_doc_number:06}");

    let (status, _, paid_bytes) = send_raw(
        &pool,
        "POST",
        &format!("/api/v1/payroll/settlements/{settlement_id}/payments"),
        Some(&owner_cookie),
        Some(json!({
            "tenders": [{
                "payment_method_id": method_id,
                "amount": "100.00",
                "reference_number": TENDER_REF_MARKER,
                "note": TENDER_NOTE_MARKER
            }],
            "note": PAYMENT_NOTE_MARKER,
            "idempotency_key": null
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create employee payment");
    let paid = parse_json(&paid_bytes);
    let payment_id = Uuid::parse_str(
        paid["payments"][0]["id"]
            .as_str()
            .expect("employee payment id"),
    )
    .expect("uuid");
    let payment_doc_number = paid["payments"][0]["doc_number"]
        .as_i64()
        .expect("payment doc number");

    let (status, _, _) = send_raw(
        &pool,
        "POST",
        &format!("/api/v1/payments/{payment_id}/reverse"),
        Some(&owner_cookie),
        Some(json!({ "reason": REVERSAL_REASON_MARKER })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse employee payment");

    let uri = format!("/api/v1/payments/{payment_id}/pdf?lang=en");
    let (status, headers, owner_bytes) =
        send_raw(&pool, "GET", &uri, Some(&owner_cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", &format!("PAY-{payment_doc_number}.pdf"));
    assert!(owner_bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&owner_bytes) {
        assert!(
            text.contains(EMPLOYEE_MARKER),
            "owner employee payment PDF must show employee name"
        );
        assert!(
            text.contains(&settlement_number),
            "owner employee payment PDF must show settlement document"
        );
        assert!(
            text.contains(PAYMENT_NOTE_MARKER),
            "owner employee payment PDF must show payment note"
        );
        assert!(
            text.contains(TENDER_REF_MARKER),
            "owner employee payment PDF must show tender reference"
        );
        assert!(
            text.contains(TENDER_NOTE_MARKER),
            "owner employee payment PDF must show tender note"
        );
        assert!(
            text.contains(REVERSAL_REASON_MARKER),
            "owner employee payment PDF must show reversal reason"
        );
        assert!(
            text.contains("REVERSED"),
            "reversed employee payment PDF must render watermark"
        );
    }

    let (status, headers, manager_bytes) =
        send_raw(&pool, "GET", &uri, Some(&manager_cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", &format!("PAY-{payment_doc_number}.pdf"));
    assert!(manager_bytes.starts_with(b"%PDF-"));

    let raw_lossy = String::from_utf8_lossy(&manager_bytes);
    for marker in [
        EMPLOYEE_MARKER,
        settlement_number.as_str(),
        PAYMENT_NOTE_MARKER,
        TENDER_REF_MARKER,
        TENDER_NOTE_MARKER,
        REVERSAL_REASON_MARKER,
    ] {
        assert!(
            !raw_lossy.contains(marker),
            "manager employee payment PDF bytes must not contain redacted data"
        );
    }
    if let Some(text) = extract_pdf_text_if_available(&manager_bytes) {
        for marker in [
            EMPLOYEE_MARKER,
            settlement_number.as_str(),
            PAYMENT_NOTE_MARKER,
            TENDER_REF_MARKER,
            TENDER_NOTE_MARKER,
            REVERSAL_REASON_MARKER,
        ] {
            assert!(
                !text.contains(marker),
                "manager employee payment PDF text must not contain redacted data"
            );
        }
        assert!(
            text.contains(&format!("PAY-{payment_doc_number}")),
            "manager employee payment PDF must still show payment number"
        );
        assert!(
            text.contains("100.00"),
            "manager employee payment PDF must still show total"
        );
        assert!(
            text.contains("Payroll Method"),
            "manager employee payment PDF must still show tender method"
        );
        assert!(
            text.contains("Payroll Wallet"),
            "manager employee payment PDF must still show tender wallet"
        );
        assert!(
            text.contains("REVERSED"),
            "manager employee payment PDF must still show reversal watermark"
        );
    }

    let detail_uri = format!("/api/v1/payments/{payment_id}");
    let (status, _, manager_detail_bytes) =
        send_raw(&pool, "GET", &detail_uri, Some(&manager_cookie), None).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "manager payment detail must be readable"
    );
    let manager_detail = parse_json(&manager_detail_bytes);
    assert!(
        manager_detail["employee_name"].is_null(),
        "manager payment detail must redact sensitive payroll field"
    );
    assert!(
        manager_detail["payroll_profile_id"].is_null(),
        "manager payment detail must redact sensitive payroll field"
    );
    assert!(
        manager_detail["payroll_settlement_id"].is_null(),
        "manager payment detail must redact sensitive payroll field"
    );
    assert!(
        manager_detail["payroll_settlement_doc_number"].is_null(),
        "manager payment detail must redact sensitive payroll field"
    );
    assert!(
        manager_detail["note"].is_null(),
        "manager payment detail must redact sensitive payroll field"
    );
    assert!(
        manager_detail["reversal_reason"].is_null(),
        "manager payment detail must redact sensitive payroll field"
    );
    assert!(
        manager_detail["tenders"][0]["reference_number"].is_null(),
        "manager payment detail must redact sensitive payroll field"
    );
    assert!(
        manager_detail["tenders"][0]["note"].is_null(),
        "manager payment detail must redact sensitive payroll field"
    );

    let (status, _, owner_detail_bytes) =
        send_raw(&pool, "GET", &detail_uri, Some(&owner_cookie), None).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "owner payment detail must be readable"
    );
    let owner_detail = parse_json(&owner_detail_bytes);
    assert_eq!(
        owner_detail["employee_name"], EMPLOYEE_MARKER,
        "owner payment detail must include employee name"
    );
    assert_eq!(
        owner_detail["payroll_profile_id"],
        profile_id.to_string(),
        "owner payment detail must include payroll profile id"
    );
    assert_eq!(
        owner_detail["payroll_settlement_id"],
        settlement_id.to_string(),
        "owner payment detail must include payroll settlement id"
    );
    assert_eq!(
        owner_detail["payroll_settlement_doc_number"],
        json!(settlement_doc_number),
        "owner payment detail must include payroll settlement document number"
    );
    assert_eq!(
        owner_detail["note"], PAYMENT_NOTE_MARKER,
        "owner payment detail must include payment note"
    );
    assert_eq!(
        owner_detail["reversal_reason"], REVERSAL_REASON_MARKER,
        "owner payment detail must include reversal reason"
    );
    assert_eq!(
        owner_detail["tenders"][0]["reference_number"], TENDER_REF_MARKER,
        "owner payment detail must include tender reference"
    );
    assert_eq!(
        owner_detail["tenders"][0]["note"], TENDER_NOTE_MARKER,
        "owner payment detail must include tender note"
    );
}

#[sqlx::test]
async fn treasury_and_expense_pdfs_never_expose_private_bank_fields(pool: PgPool) {
    let (owner_id, owner_password) =
        seed_user_with_password(&pool, "treasury_privacy_owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "treasury_privacy_owner", &owner_password).await;
    let (_, manager_password) =
        seed_user_with_password(&pool, "treasury_privacy_manager", Role::Manager).await;
    let manager_cookie = login_cookie(&pool, "treasury_privacy_manager", &manager_password).await;

    let bank_markers = [
        "SECRET-BANK-NAME-9911",
        "SECRET-BANK-ACCT-8822",
        "SECRET-BANK-HOLDER-7733",
        "SECRET-BANK-NOTE-6644",
    ];
    let (status, _, _) = send_raw(
        &pool,
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({
            "trade_name": "Public Trade Sentinel",
            "legal_name": "Public Legal Entity LLC",
            "tax_id": "30-99887766-5",
            "address": "742 Evergreen Terrace",
            "phone": "+54 11 4000-5000",
            "email": "public@example.com",
            "document_footer": "CUSTOM-FOOTER-SENTINEL-300",
            "bank_name": bank_markers[0],
            "bank_account": bank_markers[1],
            "bank_account_holder": bank_markers[2],
            "bank_note": bank_markers[3]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let receipt = seed_receipt(&pool, owner_id, "privacy_receipt").await;
    let supplier_payment = seed_supplier_payment(&pool, owner_id, "privacy_payment").await;

    let category_id = create_category(&pool, &owner_cookie, "Privacy Category").await;
    let method_id = seed_wallet_and_method(&pool, "Privacy Wallet", "Privacy Method").await;
    let expense = create_expense(
        &pool,
        &owner_cookie,
        json!({
            "category_id": category_id,
            "supplier_id": null,
            "payee_name": "Privacy Payee",
            "document_type": "invoice",
            "external_reference": "PRIV-1",
            "description": "Privacy check",
            "note": null,
            "expense_date": "2026-02-10",
            "due_date": null,
            "total": "25.00",
            "idempotency_key": null,
            "payments": [{
                "payment_method_id": method_id,
                "amount": "25.00",
                "reference_number": null,
                "note": null
            }]
        }),
    )
    .await;
    let expense_id = Uuid::parse_str(expense["id"].as_str().expect("expense id")).expect("uuid");

    for (label, uri) in [
        (
            "operational payment",
            format!(
                "/api/v1/payments/{}/pdf?lang=en",
                receipt.operational_payment_id
            ),
        ),
        (
            "customer receipt",
            format!(
                "/api/v1/customers/{}/receipts/{}/pdf?lang=en",
                receipt.customer_id, receipt.receipt_id
            ),
        ),
        (
            "supplier payment",
            format!(
                "/api/v1/suppliers/{}/payments/{}/pdf?lang=en",
                supplier_payment.supplier_id, supplier_payment.payment_id
            ),
        ),
        (
            "expense",
            format!("/api/v1/expenses/{expense_id}/pdf?lang=en"),
        ),
    ] {
        let (status, _, bytes) = send_raw(&pool, "GET", &uri, Some(&manager_cookie), None).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "manager must be able to read treasury/expense PDF"
        );
        let _ = label;
        assert!(bytes.starts_with(b"%PDF-"));

        let raw_lossy = String::from_utf8_lossy(&bytes);
        for marker in bank_markers {
            assert!(
                !raw_lossy.contains(marker),
                "raw PDF bytes must never contain private banking data"
            );
        }

        if let Some(extracted) = extract_pdf_text_if_available(&bytes) {
            assert!(
                extracted.contains("Public Trade Sentinel"),
                "PDF must render the public trade name"
            );
            assert!(
                extracted.contains("CUSTOM-FOOTER-SENTINEL-300"),
                "PDF must render the custom document footer"
            );
            for marker in bank_markers {
                assert!(
                    !extracted.contains(marker),
                    "extracted PDF text must never contain private banking data"
                );
            }
        }
    }
}

#[sqlx::test]
async fn customer_receipt_pdf_shows_debit_note_allocations_and_price_breakdown(pool: PgPool) {
    let (owner_id, password) =
        seed_user_with_password(&pool, "receipt_dn_pdf_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "receipt_dn_pdf_owner", &password).await;
    let customer_id =
        seed_customer(&pool, CUSTOMER_NAME, CUSTOMER_TAX_ID, Some(dec!(50000.00))).await;
    let product_id = catalog::create_product(
        &pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: Some("BAG-RCPT-PDF".to_string()),
            barcode: None,
            name: "Bags Receipt PDF".to_string(),
            description: None,
            cost: None,
            price: Some(dec!(100.00)),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect("create product");
    catalog::record_movement(
        &pool,
        RecordMovementInput {
            product_id,
            reason: MovementReason::Purchase,
            quantity: dec!(20),
            unit_cost: None,
            note: None,
            actor_id: owner_id,
        },
    )
    .await
    .expect("record stock");
    let method_id = seed_wallet_and_method(&pool, "Receipt DN Wallet", "Receipt DN Method").await;

    let (sale_id, _) = sales::open_draft(&pool, owner_id).await.expect("open sale");
    sales::set_customer(&pool, sale_id, Some(customer_id))
        .await
        .expect("set customer");
    sales::add_item(&pool, sale_id, product_id, dec!(2))
        .await
        .expect("add item");
    sales::complete_with_on_account(&pool, sale_id, owner_id, &[], dec!(200.00))
        .await
        .expect("complete sale on account");
    let sale_doc_number: i64 = sqlx::query_scalar("SELECT doc_number FROM sales WHERE id = $1")
        .bind(sale_id)
        .fetch_one(&pool)
        .await
        .expect("sale doc number");

    sqlx::query("UPDATE products SET price = $2 WHERE id = $1")
        .bind(product_id)
        .bind(dec!(120.00))
        .execute(&pool)
        .await
        .expect("update product price");

    let (status, _, _) = send_raw(
        &pool,
        "PATCH",
        "/api/v1/settings",
        Some(&cookie),
        Some(json!({
            "unpaid_sale_price_update_enabled": true,
            "unpaid_sale_price_update_timing": "immediately",
            "unpaid_sale_price_update_direction": "up_only",
            "unpaid_sale_price_update_allow_waive": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "configure price updates");

    let (status, _, bytes) = send_raw(
        &pool,
        "POST",
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "230.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "collect receipt with debit note"
    );
    let receipt = parse_json(&bytes);
    let receipt_id = receipt["receipt_id"].as_str().expect("receipt id");
    let payment_doc_number = receipt["doc_number"].as_i64().expect("payment doc number");
    let dn_doc_number = receipt["emitted_debit_notes"][0]["doc_number"]
        .as_i64()
        .expect("debit note doc number");
    let uri = format!("/api/v1/customers/{customer_id}/receipts/{receipt_id}/pdf");

    let (status, headers, a4_en) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", &format!("PAY-{payment_doc_number}.pdf"));
    assert!(a4_en.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&a4_en) {
        for expected in [
            "Customer receipt",
            &format!("S-{sale_doc_number}"),
            &format!("DN-{dn_doc_number} (S-{sale_doc_number})"),
            "Price updates breakdown",
            "Unpaid share: 100% — Total: 40.00",
            "Bags Receipt PDF",
            "2 unit",
            "100.00 → 120.00",
            "Delta: 40.00",
        ] {
            assert!(
                text.contains(expected),
                "A4 receipt PDF must contain {expected:?}; got:\n{text}"
            );
        }
    }

    let (status, headers, ticket_es) = send_raw(
        &pool,
        "GET",
        &format!("{uri}?lang=es&format=ticket80&disposition=attachment"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(
        &headers,
        "attachment",
        &format!("PAG-{payment_doc_number}.pdf"),
    );
    assert!(ticket_es.starts_with(b"%PDF-"));
    assert_ne!(
        ticket_es, a4_en,
        "ticket80 receipt layout must differ from A4"
    );
    if let Some(text) = extract_pdf_text_if_available(&ticket_es) {
        for expected in [
            "Cobro a cliente",
            &format!("V-{sale_doc_number}"),
            &format!("ND-{dn_doc_number} (V-{sale_doc_number})"),
            "Detalle de actualizaciones de precio",
            "Parte impaga: 100% — Total: 40,00",
            "Bags Receipt PDF",
            "2 unit",
            "100,00 → 120,00",
            "Diferencia: 40,00",
        ] {
            assert!(
                text.contains(expected),
                "es ticket80 receipt PDF must contain {expected:?}; got:\n{text}"
            );
        }
    }
}

#[sqlx::test]
async fn partial_receipt_pdf_shows_emitted_debit_note_price_breakdown(pool: PgPool) {
    let (owner_id, password) =
        seed_user_with_password(&pool, "partial_receipt_dn_pdf_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "partial_receipt_dn_pdf_owner", &password).await;
    let customer_id =
        seed_customer(&pool, CUSTOMER_NAME, CUSTOMER_TAX_ID, Some(dec!(50000.00))).await;
    let product_id = catalog::create_product(
        &pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: Some("BAG-PARTIAL-PDF".to_string()),
            barcode: None,
            name: "Bags Partial PDF".to_string(),
            description: None,
            cost: None,
            price: Some(dec!(125.00)),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect("create product");
    catalog::record_movement(
        &pool,
        RecordMovementInput {
            product_id,
            reason: MovementReason::Purchase,
            quantity: dec!(20),
            unit_cost: None,
            note: None,
            actor_id: owner_id,
        },
    )
    .await
    .expect("record stock");
    let method_id =
        seed_wallet_and_method(&pool, "Partial Receipt Wallet", "Partial Receipt Method").await;

    let (sale_id, _) = sales::open_draft(&pool, owner_id).await.expect("open sale");
    sales::set_customer(&pool, sale_id, Some(customer_id))
        .await
        .expect("set customer");
    sales::add_item(&pool, sale_id, product_id, dec!(2))
        .await
        .expect("add item");
    sales::complete_with_on_account(&pool, sale_id, owner_id, &[], dec!(250.00))
        .await
        .expect("complete sale on account");
    let sale_doc_number: i64 = sqlx::query_scalar("SELECT doc_number FROM sales WHERE id = $1")
        .bind(sale_id)
        .fetch_one(&pool)
        .await
        .expect("sale doc number");

    sqlx::query("UPDATE products SET price = $2 WHERE id = $1")
        .bind(product_id)
        .bind(dec!(147.50))
        .execute(&pool)
        .await
        .expect("update product price");

    let (status, _, _) = send_raw(
        &pool,
        "PATCH",
        "/api/v1/settings",
        Some(&cookie),
        Some(json!({
            "unpaid_sale_price_update_enabled": true,
            "unpaid_sale_price_update_timing": "immediately",
            "unpaid_sale_price_update_direction": "up_only",
            "unpaid_sale_price_update_allow_waive": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "configure price updates");

    let (status, _, bytes) = send_raw(
        &pool,
        "POST",
        &format!("/api/v1/customers/{customer_id}/receipts"),
        Some(&cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": "100.00",
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "collect partial receipt with emitted debit note"
    );
    let receipt = parse_json(&bytes);
    assert_eq!(receipt["balance"], "195.00");
    let receipt_id = receipt["receipt_id"].as_str().expect("receipt id");
    let payment_doc_number = receipt["doc_number"].as_i64().expect("payment doc number");
    let dn_doc_number = receipt["emitted_debit_notes"][0]["doc_number"]
        .as_i64()
        .expect("debit note doc number");
    let uri = format!("/api/v1/customers/{customer_id}/receipts/{receipt_id}/pdf");

    let cases = [
        (
            "A4 en",
            "",
            "inline",
            "PAY-",
            "Customer receipt",
            "S-",
            "DN-",
            "Price updates breakdown",
            "Unpaid share: 100% — Total: 45.00",
            "2 unit",
            "125.00 → 147.50",
            "Delta: 45.00",
        ),
        (
            "ticket80 en",
            "?format=ticket80",
            "inline",
            "PAY-",
            "Customer receipt",
            "S-",
            "DN-",
            "Price updates breakdown",
            "Unpaid share: 100% — Total: 45.00",
            "2 unit",
            "125.00 → 147.50",
            "Delta: 45.00",
        ),
        (
            "A4 es",
            "?lang=es",
            "inline",
            "PAG-",
            "Cobro a cliente",
            "V-",
            "ND-",
            "Detalle de actualizaciones de precio",
            "Parte impaga: 100% — Total: 45,00",
            "2 unit",
            "125,00 → 147,50",
            "Diferencia: 45,00",
        ),
        (
            "ticket80 es",
            "?lang=es&format=ticket80&disposition=attachment",
            "attachment",
            "PAG-",
            "Cobro a cliente",
            "V-",
            "ND-",
            "Detalle de actualizaciones de precio",
            "Parte impaga: 100% — Total: 45,00",
            "2 unit",
            "125,00 → 147,50",
            "Diferencia: 45,00",
        ),
    ];

    for (
        label,
        query,
        disposition,
        payment_prefix,
        title,
        sale_prefix,
        dn_prefix,
        breakdown_title,
        unpaid_line,
        quantity_line,
        price_line,
        delta_line,
    ) in cases
    {
        let (status, headers, bytes) =
            send_raw(&pool, "GET", &format!("{uri}{query}"), Some(&cookie), None).await;
        assert_eq!(status, StatusCode::OK, "{label} receipt PDF");
        assert_pdf_contract(
            &headers,
            disposition,
            &format!("{payment_prefix}{payment_doc_number}.pdf"),
        );
        assert!(bytes.starts_with(b"%PDF-"), "{label} must return a PDF");
        if let Some(text) = extract_pdf_text_if_available(&bytes) {
            let expected = [
                title.to_string(),
                format!("{sale_prefix}{sale_doc_number}"),
                format!("{dn_prefix}{dn_doc_number} ({sale_prefix}{sale_doc_number})"),
                breakdown_title.to_string(),
                unpaid_line.to_string(),
                "Bags Partial PDF".to_string(),
                quantity_line.to_string(),
                price_line.to_string(),
                delta_line.to_string(),
            ];
            for expected in &expected {
                assert!(
                    text.contains(expected.as_str()),
                    "{label} receipt PDF must contain {expected:?}; got:\n{text}"
                );
            }
        }
    }
}

#[sqlx::test]
async fn unpaid_sales_pdf_a4_ticket80_headers_details_and_localization(pool: PgPool) {
    let (owner_id, password) =
        seed_user_with_password(&pool, "unpaid_sales_pdf_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "unpaid_sales_pdf_owner", &password).await;

    // Unauthenticated requests are rejected before customer lookup.
    let (status, headers, _) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/customers/{}/unpaid-sales/pdf", Uuid::now_v7()),
        None,
        None,
    )
    .await;
    assert_problem(
        status,
        &headers,
        StatusCode::UNAUTHORIZED,
        "unpaid sales pdf",
    );

    // Unknown customer returns 404.
    let (status, headers, _) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/customers/{}/unpaid-sales/pdf", Uuid::now_v7()),
        Some(&cookie),
        None,
    )
    .await;
    assert_problem(
        status,
        &headers,
        StatusCode::NOT_FOUND,
        "unknown customer unpaid sales pdf",
    );

    let customer_id =
        seed_customer(&pool, CUSTOMER_NAME, CUSTOMER_TAX_ID, Some(dec!(50000.00))).await;
    let product_id = seed_product(&pool, owner_id, "unpaid_pdf").await;
    let product_name = format!("{PRODUCT_NAME} unpaid_pdf");
    let (sale_id, _) = sales::open_draft(&pool, owner_id).await.expect("open sale");
    sales::set_customer(&pool, sale_id, Some(customer_id))
        .await
        .expect("set customer");
    sales::add_item(&pool, sale_id, product_id, dec!(2))
        .await
        .expect("add item");
    sales::complete_with_on_account(&pool, sale_id, owner_id, &[], dec!(200.00))
        .await
        .expect("complete sale on account");
    let sale_doc_number: i64 = sqlx::query_scalar("SELECT doc_number FROM sales WHERE id = $1")
        .bind(sale_id)
        .fetch_one(&pool)
        .await
        .expect("sale doc number");

    let uri = format!("/api/v1/customers/{customer_id}/unpaid-sales/pdf");

    // Invalid format query returns 400.
    let (status, headers, _) = send_raw(
        &pool,
        "GET",
        &format!("{uri}?format=letter"),
        Some(&cookie),
        None,
    )
    .await;
    assert_problem(
        status,
        &headers,
        StatusCode::BAD_REQUEST,
        "invalid unpaid sales pdf format",
    );

    // Default is inline A4 in English.
    let (status, headers, a4_bytes) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", "unpaid-sales-PanaderiaCentral.pdf");
    assert!(a4_bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&a4_bytes) {
        for expected in [
            "Unpaid sales summary",
            CUSTOMER_NAME,
            &format!("S-{sale_doc_number}"),
            product_name.as_str(),
        ] {
            assert!(
                text.contains(expected),
                "A4 unpaid sales PDF must contain {expected:?}; got:\n{text}"
            );
        }
    }

    // Ticket 80mm with attachment disposition.
    let (status, headers, ticket_bytes) = send_raw(
        &pool,
        "GET",
        &format!("{uri}?format=ticket80&disposition=attachment"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "attachment", "unpaid-sales-PanaderiaCentral.pdf");
    assert!(ticket_bytes.starts_with(b"%PDF-"));
    assert_ne!(
        ticket_bytes, a4_bytes,
        "ticket80 unpaid sales layout must differ from A4"
    );
    if let Some(text) = extract_pdf_text_if_available(&ticket_bytes) {
        for expected in [
            CUSTOMER_NAME,
            &format!("S-{sale_doc_number}"),
            product_name.as_str(),
        ] {
            assert!(
                text.contains(expected),
                "ticket80 unpaid sales PDF must contain {expected:?}; got:\n{text}"
            );
        }
    }

    // Spanish locale localizes the title and filename.
    let (status, headers, es_bytes) =
        send_raw(&pool, "GET", &format!("{uri}?lang=es"), Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", "ventas-impagas-PanaderiaCentral.pdf");
    assert!(es_bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&es_bytes) {
        assert!(
            text.contains("Resumen de ventas impagas"),
            "es unpaid sales PDF must localize title; got:\n{text}"
        );
        assert!(
            text.contains(CUSTOMER_NAME),
            "es unpaid sales PDF must show customer name; got:\n{text}"
        );
        assert!(
            text.contains(&format!("V-{sale_doc_number}")),
            "es unpaid sales PDF must show localized sale document; got:\n{text}"
        );
        assert!(
            text.contains(product_name.as_str()),
            "es unpaid sales PDF must show product name; got:\n{text}"
        );
    }
}

#[sqlx::test]
async fn unpaid_sales_pdf_includes_active_debit_notes_and_excludes_reversed(pool: PgPool) {
    let (owner_id, password) =
        seed_user_with_password(&pool, "unpaid_sales_dn_pdf_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "unpaid_sales_dn_pdf_owner", &password).await;

    let customer_id =
        seed_customer(&pool, CUSTOMER_NAME, CUSTOMER_TAX_ID, Some(dec!(50000.00))).await;
    let product_id = seed_product(&pool, owner_id, "unpaid_dn_pdf").await;
    let product_name = format!("{PRODUCT_NAME} unpaid_dn_pdf");
    let (sale_id, _) = sales::open_draft(&pool, owner_id).await.expect("open sale");
    sales::set_customer(&pool, sale_id, Some(customer_id))
        .await
        .expect("set customer");
    sales::add_item(&pool, sale_id, product_id, dec!(2))
        .await
        .expect("add item");
    sales::complete_with_on_account(&pool, sale_id, owner_id, &[], dec!(200.00))
        .await
        .expect("complete sale on account");
    let sale_doc_number: i64 = sqlx::query_scalar("SELECT doc_number FROM sales WHERE id = $1")
        .bind(sale_id)
        .fetch_one(&pool)
        .await
        .expect("sale doc number");

    sqlx::query("UPDATE products SET price = $2 WHERE id = $1")
        .bind(product_id)
        .bind(dec!(120.00))
        .execute(&pool)
        .await
        .expect("update product price");

    let (status, _, _) = send_raw(
        &pool,
        "PATCH",
        "/api/v1/settings",
        Some(&cookie),
        Some(json!({
            "unpaid_sale_price_update_enabled": true,
            "unpaid_sale_price_update_timing": "immediately",
            "unpaid_sale_price_update_direction": "up_only",
            "unpaid_sale_price_update_allow_waive": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "configure price updates");

    let (status, _, emitted_bytes) = send_raw(
        &pool,
        "POST",
        &format!("/api/v1/customers/{customer_id}/debit-notes"),
        Some(&cookie),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "emit debit note");
    let emitted = parse_json(&emitted_bytes);
    let dn_id = emitted["debit_notes"][0]["id"]
        .as_str()
        .expect("debit note id");
    let dn_doc_number = emitted["debit_notes"][0]["doc_number"]
        .as_i64()
        .expect("debit note doc number");

    let summary_uri = format!("/api/v1/customers/{customer_id}/unpaid-sales");
    let (status, _, summary_bytes) =
        send_raw(&pool, "GET", &summary_uri, Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK, "unpaid sales summary");
    let summary = parse_json(&summary_bytes);
    let sale = summary["sales"]
        .as_array()
        .unwrap()
        .iter()
        .find(|sale| sale["sale_id"] == sale_id.to_string())
        .expect("sale in unpaid summary");
    assert_eq!(sale["debit_notes"][0]["id"], dn_id);
    assert_eq!(sale["debit_notes"][0]["doc_number"], dn_doc_number);
    assert_eq!(sale["debit_notes"][0]["total"], "40.00");
    assert_eq!(sale["debit_notes"][0]["unpaid_ratio"], "1.000000");

    let uri = format!("/api/v1/customers/{customer_id}/unpaid-sales/pdf");
    let cases = [
        (
            "A4 en",
            "",
            "inline",
            "unpaid-sales-PanaderiaCentral.pdf",
            "Unpaid sales summary",
            "S-",
            "DN-",
            "Price updates breakdown",
            "Unpaid share: 100% — Total: 40.00",
            "100.00 → 120.00",
            "Delta: 40.00",
        ),
        (
            "ticket80 en",
            "?format=ticket80",
            "inline",
            "unpaid-sales-PanaderiaCentral.pdf",
            "Unpaid sales summary",
            "S-",
            "DN-",
            "Price updates breakdown",
            "Unpaid share: 100% — Total: 40.00",
            "100.00 → 120.00",
            "Delta: 40.00",
        ),
        (
            "A4 es",
            "?lang=es",
            "inline",
            "ventas-impagas-PanaderiaCentral.pdf",
            "Resumen de ventas impagas",
            "V-",
            "ND-",
            "Detalle de actualizaciones de precio",
            "Parte impaga: 100% — Total: 40,00",
            "100,00 → 120,00",
            "Diferencia: 40,00",
        ),
        (
            "ticket80 es",
            "?lang=es&format=ticket80&disposition=attachment",
            "attachment",
            "ventas-impagas-PanaderiaCentral.pdf",
            "Resumen de ventas impagas",
            "V-",
            "ND-",
            "Detalle de actualizaciones de precio",
            "Parte impaga: 100% — Total: 40,00",
            "100,00 → 120,00",
            "Diferencia: 40,00",
        ),
    ];

    for (
        label,
        query,
        disposition,
        filename,
        title,
        sale_prefix,
        dn_prefix,
        breakdown_title,
        unpaid_line,
        price_line,
        delta_line,
    ) in cases
    {
        let (status, headers, bytes) =
            send_raw(&pool, "GET", &format!("{uri}{query}"), Some(&cookie), None).await;
        assert_eq!(status, StatusCode::OK, "{label} unpaid sales PDF");
        assert_pdf_contract(&headers, disposition, filename);
        assert!(bytes.starts_with(b"%PDF-"), "{label} must return a PDF");
        if let Some(text) = extract_pdf_text_if_available(&bytes) {
            let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let expected = [
                title.to_string(),
                format!("{sale_prefix}{sale_doc_number}"),
                breakdown_title.to_string(),
                format!("{dn_prefix}{dn_doc_number}"),
                unpaid_line.to_string(),
                product_name.clone(),
                "2 unit".to_string(),
                price_line.to_string(),
                delta_line.to_string(),
            ];
            for expected in &expected {
                assert!(
                    normalized.contains(expected.as_str()),
                    "{label} unpaid sales PDF must contain {expected:?}; got:\n{text}"
                );
            }
        }
    }

    let (status, _, _) = send_raw(
        &pool,
        "POST",
        &format!("/api/v1/customers/{customer_id}/debit-notes/{dn_id}/reverse"),
        Some(&cookie),
        Some(json!({ "reason": "Corrected price" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse debit note");

    let (status, _, summary_bytes) =
        send_raw(&pool, "GET", &summary_uri, Some(&cookie), None).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "unpaid sales summary after reversal"
    );
    let summary = parse_json(&summary_bytes);
    let sale = summary["sales"]
        .as_array()
        .unwrap()
        .iter()
        .find(|sale| sale["sale_id"] == sale_id.to_string())
        .expect("sale after reversal");
    assert_eq!(
        sale["debit_notes"],
        json!([]),
        "reversed debit note must be excluded from the summary"
    );

    let (status, _, bytes) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK, "unpaid sales PDF after reversal");
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            !normalized.contains(&format!("DN-{dn_doc_number}")),
            "reversed debit note must not appear in the PDF; got:\n{text}"
        );
        assert!(
            !normalized.contains("Price updates breakdown"),
            "reversed debit note section heading must not appear; got:\n{text}"
        );
    }
}
