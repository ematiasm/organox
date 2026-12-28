//! End-to-end HTTP integration tests for the commercial document A4 PDF
//! endpoints: purchases, purchase orders, credit notes, and purchase returns.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use chrono::NaiveDate;
use organox::auth::model::Role;
use organox::catalog::model::{MovementReason, ProductKind};
use organox::catalog::service::{self as catalog, CreateProductInput, RecordMovementInput};
use organox::credit_notes::model::{CreditNoteSurplusMode, ReturnLine as CreditNoteLine};
use organox::credit_notes::service::{self as credit_notes, ReverseCreditNoteInput};
use organox::customers::service::{self as customers, CreateCustomerInput};
use organox::payments::service::{self as payments, CreateMethodInput, CreateWalletInput};
use organox::purchase_orders::service::{self as purchase_orders, NewPurchaseOrderLine};
use organox::purchase_returns::model::{ReturnLine as PurchaseReturnLine, SurplusMode};
use organox::purchase_returns::service::{
    self as purchase_returns, CreatePurchaseReturnInput, ReversePurchaseReturnInput,
};
use organox::purchases::model::PurchasePaymentInput;
use organox::purchases::service as purchases;
use organox::sales::model::SalePaymentInput;
use organox::sales::service as sales;
use organox::suppliers::service::{self as suppliers, CreateSupplierInput};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::common::{app, seed_user_with_password};

const SUPPLIER_NAME: &str = "Molino del Sur SA";
const SUPPLIER_TAX_ID: &str = "30-55511122-3";
const PRODUCT_NAME: &str = "Harina 000";
const PRODUCT_SKU: &str = "HAR-000";
const CUSTOMER_NAME: &str = "Panaderia Central";
const CUSTOMER_TAX_ID: &str = "30-77788899-1";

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

static PRODUCT_SEQ: AtomicU64 = AtomicU64::new(1);

async fn seed_product_with_stock(
    pool: &PgPool,
    actor: Uuid,
    name: &str,
    sku: Option<&str>,
    price: Decimal,
    qty: Decimal,
) -> Uuid {
    let mut unique_name = name.to_string();
    let mut unique_sku = sku.map(ToOwned::to_owned);
    if let Some(sku_value) = sku {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM products WHERE sku = $1)")
                .bind(sku_value)
                .fetch_one(pool)
                .await
                .expect("check product sku");
        if exists {
            let seq = PRODUCT_SEQ.fetch_add(1, Ordering::Relaxed);
            unique_name = format!("{name} ({seq})");
            unique_sku = Some(format!("{sku_value}-{seq}"));
        }
    }
    let product_id = catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: unique_sku,
            barcode: None,
            name: unique_name,
            description: None,
            cost: None,
            price: Some(price),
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
            quantity: qty,
            unit_cost: None,
            note: None,
            actor_id: actor,
        },
    )
    .await
    .expect("record stock");

    product_id
}

async fn seed_supplier(pool: &PgPool) -> Uuid {
    if let Some(existing) =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM suppliers WHERE tax_id = $1")
            .bind(SUPPLIER_TAX_ID)
            .fetch_optional(pool)
            .await
            .expect("lookup supplier")
    {
        return existing;
    }
    suppliers::create_supplier(
        pool,
        CreateSupplierInput {
            name: SUPPLIER_NAME.to_string(),
            tax_id: Some(SUPPLIER_TAX_ID.to_string()),
            email: None,
            phone: None,
            credit_limit: None,
            payment_term_days: None,
        },
    )
    .await
    .expect("create supplier")
}

async fn seed_customer(pool: &PgPool) -> Uuid {
    customers::create_customer(
        pool,
        CreateCustomerInput {
            name: CUSTOMER_NAME.to_string(),
            tax_id: Some(CUSTOMER_TAX_ID.to_string()),
            email: None,
            phone: None,
            credit_limit: Some(dec!(50000.00)),
            payment_term_days: None,
        },
    )
    .await
    .expect("create customer")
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

async fn seed_completed_purchase(pool: &PgPool, actor: Uuid) -> (Uuid, i64) {
    let supplier_id = seed_supplier(pool).await;
    let product_id = seed_product_with_stock(
        pool,
        actor,
        PRODUCT_NAME,
        Some(PRODUCT_SKU),
        dec!(150.00),
        dec!(1),
    )
    .await;
    let method_id = seed_wallet_and_method(pool, "Caja Compras", "Bank Transfer").await;

    let (draft_id, _) = purchases::open_draft(pool, actor)
        .await
        .expect("open draft");
    purchases::set_supplier(pool, draft_id, Some(supplier_id))
        .await
        .expect("set supplier");
    purchases::add_item(pool, draft_id, product_id, dec!(4), dec!(125.50))
        .await
        .expect("add item");
    let purchase_date = NaiveDate::from_ymd_opt(2026, 3, 10).unwrap();
    let due_date = NaiveDate::from_ymd_opt(2026, 4, 10).unwrap();
    let completed = purchases::complete_with_options(
        pool,
        draft_id,
        actor,
        &[PurchasePaymentInput {
            payment_method_id: method_id,
            amount: dec!(300.00),
            reference_number: Some("TRF-7788".to_string()),
            note: Some("First transfer".to_string()),
        }],
        dec!(202.00),
        Some("Weekly flour order"),
        Some(purchase_date),
        Some("SUP-INV-1001"),
        Some(Some(due_date)),
    )
    .await
    .expect("complete purchase");

    (completed.purchase_id, completed.doc_number)
}

async fn seed_confirmed_purchase_order(pool: &PgPool, actor: Uuid) -> (Uuid, i64) {
    let supplier_id = seed_supplier(pool).await;
    let product_id = seed_product_with_stock(
        pool,
        actor,
        PRODUCT_NAME,
        Some(PRODUCT_SKU),
        dec!(150.00),
        dec!(1),
    )
    .await;
    let orders = purchase_orders::create_drafts(
        pool,
        actor,
        &[NewPurchaseOrderLine {
            product_id,
            supplier_id,
            quantity: dec!(6),
            unit_cost: Some(dec!(110.25)),
        }],
    )
    .await
    .expect("create draft order");
    let order_id = orders[0].id;
    purchase_orders::update_note(pool, order_id, Some("Deliver before Friday"))
        .await
        .expect("update note");
    let confirmed = purchase_orders::confirm(pool, order_id, actor)
        .await
        .expect("confirm order");
    (
        order_id,
        confirmed.doc_number.expect("confirmed doc number"),
    )
}

async fn seed_credit_note(pool: &PgPool, actor: Uuid) -> (Uuid, i64) {
    let customer_id = seed_customer(pool).await;
    let product_id = seed_product_with_stock(
        pool,
        actor,
        PRODUCT_NAME,
        Some(PRODUCT_SKU),
        dec!(100.00),
        dec!(10),
    )
    .await;
    let method_id = seed_wallet_and_method(pool, "Caja Ventas", "Cash").await;

    let (sale_id, _) = sales::open_draft(pool, actor).await.expect("open sale");
    sales::set_customer(pool, sale_id, Some(customer_id))
        .await
        .expect("set customer");
    sales::add_item(pool, sale_id, product_id, dec!(2))
        .await
        .expect("add item");
    sales::complete_with_on_account(
        pool,
        sale_id,
        actor,
        &[SalePaymentInput {
            payment_method_id: method_id,
            amount: dec!(150.00),
            reference_number: None,
            note: None,
        }],
        dec!(50.00),
    )
    .await
    .expect("complete sale");

    let created = credit_notes::create_with_options(
        pool,
        sale_id,
        actor,
        "Damaged bags",
        &[CreditNoteLine {
            product_id,
            quantity: dec!(2),
        }],
        CreditNoteSurplusMode::WalletRefund,
        None,
    )
    .await
    .expect("create credit note");

    (created.note.id, created.note.doc_number)
}

async fn seed_purchase_return(pool: &PgPool, actor: Uuid) -> (Uuid, i64) {
    let supplier_id = seed_supplier(pool).await;
    let product_id = seed_product_with_stock(
        pool,
        actor,
        PRODUCT_NAME,
        Some(PRODUCT_SKU),
        dec!(150.00),
        dec!(1),
    )
    .await;
    let method_id = seed_wallet_and_method(pool, "Caja Devoluciones", "Return Cash").await;

    let (draft_id, _) = purchases::open_draft(pool, actor)
        .await
        .expect("open draft");
    purchases::set_supplier(pool, draft_id, Some(supplier_id))
        .await
        .expect("set supplier");
    purchases::add_item(pool, draft_id, product_id, dec!(4), dec!(125.50))
        .await
        .expect("add item");
    purchases::complete(
        pool,
        draft_id,
        actor,
        &[PurchasePaymentInput {
            payment_method_id: method_id,
            amount: dec!(300.00),
            reference_number: None,
            note: None,
        }],
        dec!(202.00),
        None,
    )
    .await
    .expect("complete purchase");

    let created = purchase_returns::create(
        pool,
        CreatePurchaseReturnInput {
            purchase_id: draft_id,
            actor,
            reason: "Wrong quality",
            lines: &[PurchaseReturnLine {
                product_id,
                quantity: dec!(4),
            }],
            surplus_mode: SurplusMode::WalletRefund,
            idempotency_key: None,
        },
    )
    .await
    .expect("create purchase return");

    (created.ret.id, created.ret.doc_number)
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

#[sqlx::test]
async fn unauthenticated_commercial_pdf_endpoints_return_401(pool: PgPool) {
    for (label, uri) in [
        (
            "purchase",
            format!("/api/v1/purchases/{}/pdf", Uuid::now_v7()),
        ),
        (
            "purchase-order",
            format!("/api/v1/purchase-orders/{}/pdf", Uuid::now_v7()),
        ),
        (
            "credit-note",
            format!("/api/v1/credit-notes/{}/pdf", Uuid::now_v7()),
        ),
        (
            "purchase-return",
            format!("/api/v1/purchase-returns/{}/pdf", Uuid::now_v7()),
        ),
    ] {
        let (status, headers, _) = send_raw(&pool, "GET", &uri, None, None).await;
        assert_problem(status, &headers, StatusCode::UNAUTHORIZED, label);
    }
}

#[sqlx::test]
async fn missing_commercial_pdf_endpoints_return_404(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "commercial_404", Role::Manager).await;
    let cookie = login_cookie(&pool, "commercial_404", &password).await;

    for (label, uri) in [
        (
            "purchase",
            format!("/api/v1/purchases/{}/pdf", Uuid::now_v7()),
        ),
        (
            "purchase-order",
            format!("/api/v1/purchase-orders/{}/pdf", Uuid::now_v7()),
        ),
        (
            "credit-note",
            format!("/api/v1/credit-notes/{}/pdf", Uuid::now_v7()),
        ),
        (
            "purchase-return",
            format!("/api/v1/purchase-returns/{}/pdf", Uuid::now_v7()),
        ),
    ] {
        let (status, headers, _) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
        assert_problem(status, &headers, StatusCode::NOT_FOUND, label);
    }
}

#[sqlx::test]
async fn invalid_query_params_return_400_for_all_commercial_pdf_endpoints(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "commercial_badq", Role::Owner).await;
    let cookie = login_cookie(&pool, "commercial_badq", &password).await;

    let bases = [
        (
            "purchase",
            format!("/api/v1/purchases/{}/pdf", Uuid::now_v7()),
        ),
        (
            "purchase-order",
            format!("/api/v1/purchase-orders/{}/pdf", Uuid::now_v7()),
        ),
        (
            "credit-note",
            format!("/api/v1/credit-notes/{}/pdf", Uuid::now_v7()),
        ),
        (
            "purchase-return",
            format!("/api/v1/purchase-returns/{}/pdf", Uuid::now_v7()),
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
async fn draft_purchase_and_draft_purchase_order_pdf_return_409(pool: PgPool) {
    let (owner_id, password) =
        seed_user_with_password(&pool, "commercial_draft", Role::Manager).await;
    let cookie = login_cookie(&pool, "commercial_draft", &password).await;

    let (draft_purchase_id, _) = purchases::open_draft(&pool, owner_id)
        .await
        .expect("purchase draft");
    let supplier_id = seed_supplier(&pool).await;
    let product_id =
        seed_product_with_stock(&pool, owner_id, PRODUCT_NAME, None, dec!(10.00), dec!(1)).await;
    let draft_orders = purchase_orders::create_drafts(
        &pool,
        owner_id,
        &[NewPurchaseOrderLine {
            product_id,
            supplier_id,
            quantity: dec!(2),
            unit_cost: Some(dec!(5.00)),
        }],
    )
    .await
    .expect("draft order");
    let draft_order_id = draft_orders[0].id;

    for (label, uri) in [
        (
            "purchase draft",
            format!("/api/v1/purchases/{draft_purchase_id}/pdf"),
        ),
        (
            "purchase-order draft",
            format!("/api/v1/purchase-orders/{draft_order_id}/pdf"),
        ),
    ] {
        let (status, headers, body) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
        assert_problem(status, &headers, StatusCode::CONFLICT, label);
        let parsed: Value = serde_json::from_slice(&body).expect("problem JSON");
        assert_eq!(parsed["status"], 409);
    }
}

#[sqlx::test]
async fn completed_purchase_a4_pdf_headers_details_and_localization(pool: PgPool) {
    let (owner_id, password) =
        seed_user_with_password(&pool, "purchase_pdf_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "purchase_pdf_owner", &password).await;
    let (purchase_id, doc_number) = seed_completed_purchase(&pool, owner_id).await;

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/purchases/{purchase_id}/pdf"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", &format!("P-{doc_number}.pdf"));
    assert!(bytes.starts_with(b"%PDF-"));

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/purchases/{purchase_id}/pdf?format=a4&disposition=attachment"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "attachment", &format!("P-{doc_number}.pdf"));
    assert!(bytes.starts_with(b"%PDF-"));

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/purchases/{purchase_id}/pdf?lang=es"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", &format!("C-{doc_number}.pdf"));
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(text.contains("Compra"), "es purchase PDF must be localized");
        assert!(
            text.contains("Proveedor"),
            "es purchase PDF must show supplier label"
        );
        assert!(
            text.contains("Comprobante interno — No válido como factura"),
            "es purchase PDF must include localized footer notice"
        );
    }

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/purchases/{purchase_id}/pdf?lang=en"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", &format!("P-{doc_number}.pdf"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(text.contains("Purchase"), "en purchase PDF must show title");
        assert!(
            text.contains(SUPPLIER_NAME),
            "purchase PDF must show supplier"
        );
        assert!(
            text.contains(SUPPLIER_TAX_ID),
            "purchase PDF must show supplier tax id"
        );
        assert!(
            text.contains(PRODUCT_NAME),
            "purchase PDF must show product"
        );
        assert!(text.contains(PRODUCT_SKU), "purchase PDF must show SKU");
        assert!(text.contains("502.00"), "purchase PDF must show total");
        assert!(
            text.contains("202.00"),
            "purchase PDF must show on-account amount"
        );
        assert!(
            text.contains("TRF-7788"),
            "purchase PDF must show payment reference"
        );
        assert!(
            text.contains("Weekly flour order"),
            "purchase PDF must show note"
        );
        assert!(
            text.contains("SUP-INV-1001"),
            "purchase PDF must show external reference"
        );
        assert!(
            text.contains("purchase_pdf_owner"),
            "purchase PDF must show operator"
        );
        assert!(
            text.contains("Internal document — Not a tax invoice"),
            "purchase PDF must include standard footer notice"
        );
    }

    for query in ["format=ticket80", "format=ticket80&lang=es"] {
        let uri = format!("/api/v1/purchases/{purchase_id}/pdf?{query}");
        let (status, headers, _) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
        assert_problem(
            status,
            &headers,
            StatusCode::BAD_REQUEST,
            "purchase ticket80",
        );
    }
}

#[sqlx::test]
async fn purchase_order_a4_pdf_headers_details_cancel_watermark_and_localization(pool: PgPool) {
    let (owner_id, password) = seed_user_with_password(&pool, "po_pdf_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "po_pdf_owner", &password).await;
    let (order_id, doc_number) = seed_confirmed_purchase_order(&pool, owner_id).await;

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}/pdf"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", &format!("{doc_number}.pdf"));
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(text.contains("Purchase order"), "PO PDF must show title");
        assert!(
            text.contains("Confirmed"),
            "PO PDF must show confirmed status"
        );
        assert!(text.contains(SUPPLIER_NAME), "PO PDF must show supplier");
        assert!(
            text.contains(SUPPLIER_TAX_ID),
            "PO PDF must show supplier tax id"
        );
        assert!(text.contains(PRODUCT_NAME), "PO PDF must show product");
        assert!(text.contains("661.50"), "PO PDF must show total");
        assert!(
            text.contains("Deliver before Friday"),
            "PO PDF must show note"
        );
        assert!(text.contains("po_pdf_owner"), "PO PDF must show operator");
        assert!(
            text.contains("Internal document — Not a tax invoice"),
            "PO PDF must include standard footer notice"
        );
    }

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}/pdf?lang=es&disposition=attachment"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "attachment", &format!("N.{doc_number}.pdf"));
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Pedido de compra"),
            "es PO PDF must be localized"
        );
        assert!(
            text.contains("Proveedor"),
            "es PO PDF must show supplier label"
        );
        assert!(
            text.contains("Comprobante interno — No válido como factura"),
            "es PO PDF must include localized footer notice"
        );
    }

    for query in ["format=ticket80", "format=ticket80&lang=es"] {
        let uri = format!("/api/v1/purchase-orders/{order_id}/pdf?{query}");
        let (status, headers, _) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
        assert_problem(
            status,
            &headers,
            StatusCode::BAD_REQUEST,
            "purchase-order ticket80",
        );
    }

    purchase_orders::cancel(&pool, order_id, owner_id)
        .await
        .expect("cancel order");

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}/pdf?lang=en"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", &format!("{doc_number}.pdf"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(text.contains("Cancelled"), "cancelled PO must show status");
        assert!(
            text.contains("CANCELLED"),
            "cancelled PO must render watermark"
        );
    }

    let (status, _, bytes) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/purchase-orders/{order_id}/pdf?lang=es"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("CANCELADO"),
            "es cancelled PO must render watermark"
        );
    }
}

#[sqlx::test]
async fn credit_note_a4_pdf_headers_parent_details_refunds_and_reversal(pool: PgPool) {
    let (owner_id, password) = seed_user_with_password(&pool, "credit_note_pdf", Role::Owner).await;
    let cookie = login_cookie(&pool, "credit_note_pdf", &password).await;
    let (note_id, doc_number) = seed_credit_note(&pool, owner_id).await;

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/credit-notes/{note_id}/pdf"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", &format!("CN-{doc_number}.pdf"));
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Credit note"),
            "credit note PDF must show title"
        );
        assert!(
            text.contains("S-"),
            "credit note PDF must show parent sale reference"
        );
        assert!(
            text.contains(CUSTOMER_NAME),
            "credit note PDF must show customer"
        );
        assert!(
            text.contains(CUSTOMER_TAX_ID),
            "credit note PDF must show customer tax id"
        );
        assert!(
            text.contains(PRODUCT_NAME),
            "credit note PDF must show returned item"
        );
        assert!(text.contains(PRODUCT_SKU), "credit note PDF must show SKU");
        assert!(text.contains("200.00"), "credit note PDF must show total");
        assert!(
            text.contains("50.00"),
            "credit note PDF must show debt cancelled"
        );
        assert!(
            text.contains("Caja Ventas"),
            "credit note PDF must show refund wallet"
        );
        assert!(
            text.contains("Damaged bags"),
            "credit note PDF must show reason"
        );
        assert!(
            text.contains("credit_note_pdf"),
            "credit note PDF must show operator"
        );
    }

    let (status, headers, _) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/credit-notes/{note_id}/pdf?lang=es&disposition=attachment"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "attachment", &format!("NC-{doc_number}.pdf"));

    for query in ["format=ticket80", "format=ticket80&lang=es"] {
        let uri = format!("/api/v1/credit-notes/{note_id}/pdf?{query}");
        let (status, headers, _) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
        assert_problem(
            status,
            &headers,
            StatusCode::BAD_REQUEST,
            "credit-note ticket80",
        );
    }

    credit_notes::reverse(
        &pool,
        note_id,
        ReverseCreditNoteInput {
            reason: "Issued by mistake".to_string(),
            idempotency_key: None,
            actor_id: owner_id,
        },
    )
    .await
    .expect("reverse credit note");

    let (status, _, bytes) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/credit-notes/{note_id}/pdf?lang=en"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Reversed"),
            "reversed credit note must show status"
        );
        assert!(
            text.contains("REVERSED"),
            "reversed credit note must render watermark"
        );
        assert!(
            text.contains("Issued by mistake"),
            "reversed credit note must show reversal reason"
        );
    }

    let (status, _, bytes) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/credit-notes/{note_id}/pdf?lang=es"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("REVERTIDO"),
            "es reversed credit note must render watermark"
        );
        assert!(
            text.contains("Nota de crédito"),
            "es credit note must be localized"
        );
    }
}

#[sqlx::test]
async fn purchase_return_a4_pdf_headers_parent_details_refunds_and_reversal(pool: PgPool) {
    let (owner_id, password) =
        seed_user_with_password(&pool, "purchase_return_pdf", Role::Owner).await;
    let cookie = login_cookie(&pool, "purchase_return_pdf", &password).await;
    let (return_id, doc_number) = seed_purchase_return(&pool, owner_id).await;

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/purchase-returns/{return_id}/pdf"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", &format!("PR-{doc_number}.pdf"));
    assert!(bytes.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Purchase return"),
            "purchase return PDF must show title"
        );
        assert!(
            text.contains("P-"),
            "purchase return PDF must show parent purchase reference"
        );
        assert!(
            text.contains(SUPPLIER_NAME),
            "purchase return PDF must show supplier"
        );
        assert!(
            text.contains(SUPPLIER_TAX_ID),
            "purchase return PDF must show supplier tax id"
        );
        assert!(
            text.contains(PRODUCT_NAME),
            "purchase return PDF must show returned item"
        );
        assert!(
            text.contains(PRODUCT_SKU),
            "purchase return PDF must show SKU"
        );
        assert!(
            text.contains("502.00"),
            "purchase return PDF must show total"
        );
        assert!(
            text.contains("202.00"),
            "purchase return PDF must show debt cancelled"
        );
        assert!(
            text.contains("Caja Devoluciones"),
            "purchase return PDF must show refund wallet"
        );
        assert!(
            text.contains("Wrong quality"),
            "purchase return PDF must show reason"
        );
        assert!(
            text.contains("purchase_return_pdf"),
            "purchase return PDF must show operator"
        );
    }

    let (status, headers, _) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/purchase-returns/{return_id}/pdf?lang=es&disposition=attachment"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "attachment", &format!("DP-{doc_number}.pdf"));

    for query in ["format=ticket80", "format=ticket80&lang=es"] {
        let uri = format!("/api/v1/purchase-returns/{return_id}/pdf?{query}");
        let (status, headers, _) = send_raw(&pool, "GET", &uri, Some(&cookie), None).await;
        assert_problem(
            status,
            &headers,
            StatusCode::BAD_REQUEST,
            "purchase-return ticket80",
        );
    }

    purchase_returns::reverse(
        &pool,
        return_id,
        ReversePurchaseReturnInput {
            reason: "Return cancelled by supplier".to_string(),
            idempotency_key: None,
            actor_id: owner_id,
        },
    )
    .await
    .expect("reverse purchase return");

    let (status, _, bytes) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/purchase-returns/{return_id}/pdf?lang=en"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("Reversed"),
            "reversed purchase return must show status"
        );
        assert!(
            text.contains("REVERSED"),
            "reversed purchase return must render watermark"
        );
        assert!(
            text.contains("Return cancelled by supplier"),
            "reversed purchase return must show reversal reason"
        );
    }

    let (status, _, bytes) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/purchase-returns/{return_id}/pdf?lang=es"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&bytes) {
        assert!(
            text.contains("REVERTIDO"),
            "es reversed purchase return must render watermark"
        );
        assert!(
            text.contains("Devolución de compra"),
            "es purchase return must be localized"
        );
    }
}

#[sqlx::test]
async fn commercial_pdfs_never_expose_private_bank_fields(pool: PgPool) {
    let (owner_id, owner_password) =
        seed_user_with_password(&pool, "commercial_privacy_owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "commercial_privacy_owner", &owner_password).await;
    let (_, manager_password) =
        seed_user_with_password(&pool, "commercial_privacy_manager", Role::Manager).await;
    let manager_cookie = login_cookie(&pool, "commercial_privacy_manager", &manager_password).await;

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

    let (purchase_id, _) = seed_completed_purchase(&pool, owner_id).await;
    let (order_id, _) = seed_confirmed_purchase_order(&pool, owner_id).await;
    let (note_id, _) = seed_credit_note(&pool, owner_id).await;
    let (return_id, _) = seed_purchase_return(&pool, owner_id).await;

    for (label, uri) in [
        (
            "purchase",
            format!("/api/v1/purchases/{purchase_id}/pdf?lang=en"),
        ),
        (
            "purchase-order",
            format!("/api/v1/purchase-orders/{order_id}/pdf?lang=en"),
        ),
        (
            "credit-note",
            format!("/api/v1/credit-notes/{note_id}/pdf?lang=en"),
        ),
        (
            "purchase-return",
            format!("/api/v1/purchase-returns/{return_id}/pdf?lang=en"),
        ),
    ] {
        let (status, _, bytes) = send_raw(&pool, "GET", &uri, Some(&manager_cookie), None).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "manager must be able to read {label} PDF"
        );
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
