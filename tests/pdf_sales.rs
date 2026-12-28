//! End-to-end HTTP integration tests for `GET /api/v1/sales/{id}/pdf`.

use std::io::Write;
use std::process::{Command, Stdio};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::{NaiveDate, Utc};
use organox::auth::model::Role;
use organox::business_profile::service as business_profile;
use organox::catalog::model::{MovementReason, ProductKind};
use organox::catalog::service::{self as catalog, CreateProductInput, RecordMovementInput};
use organox::customers::service::{self as customers, CreateCustomerInput};
use organox::payments::service::{self as payments, CreateMethodInput, CreateWalletInput};
use organox::pdf::sales::build_sale_payload;
use organox::pdf::{PdfFormat, resolve_pdf_context};
use organox::sales::model::SalePaymentInput;
use organox::sales::service as sales;
use organox::settings::model::AppLocale;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::common::{app, seed_user_with_password};

const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAIAQMAAAD+wSzIAAAAIGNIUk0AAHomAACAhAAA+gAAAIDoAAB1MAAA6mAAADqYAAAXcJy6UTwAAAADUExURcgeHhaI+J4AAAAHdElNRQfqDBsXDRcW9+GkAAAAJXRFWHRkYXRlOmNyZWF0ZQAyMDI2LTEyLTI3VDIzOjEzOjIzKzAwOjAwQ6u4NwAAACV0RVh0ZGF0ZTptb2RpZnkAMjAyNi0xMi0yN1QyMzoxMzoyMyswMDowMDL2AIsAAAAodEVYdGRhdGU6dGltZXN0YW1wADIwMjYtMTItMjdUMjM6MTM6MjMrMDA6MDBl4yFUAAAAC0lEQVQI12NgQAUAABAAAaHFIcEAAAAASUVORK5CYII=";
const JPEG_B64: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAMCAgICAgMCAgIDAwMDBAYEBAQEBAgGBgUGCQgKCgkICQkKDA8MCgsOCwkJDRENDg8QEBEQCgwSExIQEw8QEBD/2wBDAQMDAwQDBAgEBAgQCwkLEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBD/wAARCAAIAAgDAREAAhEBAxEB/8QAFAABAAAAAAAAAAAAAAAAAAAACP/EABQQAQAAAAAAAAAAAAAAAAAAAAD/xAAVAQEBAAAAAAAAAAAAAAAAAAAHCP/EABQRAQAAAAAAAAAAAAAAAAAAAAD/2gAMAwEAAhEDEQA/AC0qMdP/2Q==";
const WEBP_B64: &str =
    "UklGRjQAAABXRUJQVlA4ICgAAABwAQCdASoIAAgAAgA0JaACdAF1AAD+71EuuLmyIo/+Ur/43f7suYQA";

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
    app: axum::Router,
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

    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
}

async fn seed_product_with_stock(
    pool: &PgPool,
    actor: Uuid,
    name: &str,
    sku: Option<&str>,
    price: Decimal,
    qty: Decimal,
) -> Uuid {
    let product_id = catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: sku.map(ToOwned::to_owned),
            barcode: None,
            name: name.to_string(),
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

async fn seed_method(pool: &PgPool, wallet_name: &str, method_name: &str) -> Uuid {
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

async fn seed_completed_sale(pool: &PgPool, actor: Uuid) -> (Uuid, i64) {
    let product_id = seed_product_with_stock(
        pool,
        actor,
        "Organic Coffee 1kg",
        Some("COF-001"),
        dec!(1500.50),
        dec!(10),
    )
    .await;
    let method_id = seed_method(pool, "Main Till", "Cash").await;

    let (sale_id, _) = sales::open_draft(pool, actor).await.expect("open draft");
    sales::add_item(pool, sale_id, product_id, dec!(2))
        .await
        .expect("add item");

    let completed = sales::complete(
        pool,
        sale_id,
        actor,
        &[SalePaymentInput {
            payment_method_id: method_id,
            amount: dec!(3001.00),
            reference_number: None,
            note: None,
        }],
    )
    .await
    .expect("complete sale");

    (completed.sale_id, completed.doc_number)
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
}

fn extract_pdf_text_if_available(pdf_bytes: &[u8]) -> Option<String> {
    let mut child = Command::new("pdftotext")
        .args(["-", "-"])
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

#[sqlx::test]
async fn unauthenticated_sale_pdf_returns_401(pool: PgPool) {
    let (owner_id, _) = seed_user_with_password(&pool, "pdf_unauth_owner", Role::Owner).await;
    let (sale_id, _) = seed_completed_sale(&pool, owner_id).await;

    let (status, headers, _) = send_raw(
        app(pool.clone()),
        "GET",
        &format!("/api/v1/sales/{sale_id}/pdf"),
        None,
        None,
    )
    .await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(
        header_str(&headers, "content-type").starts_with("application/problem+json"),
        "expected problem+json error response"
    );
}

#[sqlx::test]
async fn missing_sale_pdf_returns_404(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "pdf_missing_user", Role::Manager).await;
    let cookie = login_cookie(&pool, "pdf_missing_user", &password).await;

    let missing_id = Uuid::now_v7();
    let (status, headers, _) = send_raw(
        app(pool.clone()),
        "GET",
        &format!("/api/v1/sales/{missing_id}/pdf"),
        Some(&cookie),
        None,
    )
    .await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(header_str(&headers, "content-type").starts_with("application/problem+json"));
}

#[sqlx::test]
async fn draft_sale_pdf_returns_409(pool: PgPool) {
    let (user_id, password) = seed_user_with_password(&pool, "pdf_draft_user", Role::Manager).await;
    let cookie = login_cookie(&pool, "pdf_draft_user", &password).await;
    let (draft_id, _) = sales::open_draft(&pool, user_id).await.expect("open draft");

    let (status, headers, body) = send_raw(
        app(pool.clone()),
        "GET",
        &format!("/api/v1/sales/{draft_id}/pdf"),
        Some(&cookie),
        None,
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert!(header_str(&headers, "content-type").starts_with("application/problem+json"));
    let parsed: Value = serde_json::from_slice(&body).expect("problem JSON");
    assert_eq!(parsed["status"], 409);
}

#[sqlx::test]
async fn invalid_query_params_return_400(pool: PgPool) {
    let (owner_id, password) = seed_user_with_password(&pool, "pdf_badq_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "pdf_badq_owner", &password).await;
    let (sale_id, _) = seed_completed_sale(&pool, owner_id).await;

    for uri in [
        format!("/api/v1/sales/{sale_id}/pdf?format=letter"),
        format!("/api/v1/sales/{sale_id}/pdf?disposition=download"),
        format!("/api/v1/sales/{sale_id}/pdf?lang=fr"),
    ] {
        let (status, headers, _) =
            send_raw(app(pool.clone()), "GET", &uri, Some(&cookie), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "expected 400 for {uri}");
        assert!(header_str(&headers, "content-type").starts_with("application/problem+json"));
    }
}

#[sqlx::test]
async fn completed_sale_a4_and_ticket80_return_pdf_with_contract_headers(pool: PgPool) {
    let (user_id, password) = seed_user_with_password(&pool, "pdf_ok_manager", Role::Manager).await;
    let cookie = login_cookie(&pool, "pdf_ok_manager", &password).await;
    let (sale_id, doc_number) = seed_completed_sale(&pool, user_id).await;

    // Default (omitted query) => A4 + inline.
    let (status, headers, bytes) = send_raw(
        app(pool.clone()),
        "GET",
        &format!("/api/v1/sales/{sale_id}/pdf"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(header_str(&headers, "content-type"), "application/pdf");
    assert_eq!(
        header_str(&headers, "content-disposition"),
        format!("inline; filename=\"S-{doc_number}.pdf\"")
    );
    assert_eq!(header_str(&headers, "x-content-type-options"), "nosniff");
    assert_eq!(header_str(&headers, "cache-control"), "private, no-store");
    assert!(bytes.starts_with(b"%PDF-"), "default A4 must be a PDF");

    // Explicit A4.
    let (status, headers, bytes) = send_raw(
        app(pool.clone()),
        "GET",
        &format!("/api/v1/sales/{sale_id}/pdf?format=a4"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(header_str(&headers, "content-type"), "application/pdf");
    assert!(bytes.starts_with(b"%PDF-"), "explicit A4 must be a PDF");

    // Ticket 80mm + attachment.
    let (status, headers, bytes) = send_raw(
        app(pool.clone()),
        "GET",
        &format!("/api/v1/sales/{sale_id}/pdf?format=ticket80&disposition=attachment"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(header_str(&headers, "content-type"), "application/pdf");
    assert_eq!(
        header_str(&headers, "content-disposition"),
        format!("attachment; filename=\"S-{doc_number}.pdf\"")
    );
    assert_eq!(header_str(&headers, "x-content-type-options"), "nosniff");
    assert_eq!(header_str(&headers, "cache-control"), "private, no-store");
    assert!(bytes.starts_with(b"%PDF-"), "ticket80 must be a PDF");
}

#[sqlx::test]
async fn sale_pdf_localization_override_changes_filename_and_payload(pool: PgPool) {
    let (owner_id, password) = seed_user_with_password(&pool, "pdf_lang_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "pdf_lang_owner", &password).await;
    let (sale_id, doc_number) = seed_completed_sale(&pool, owner_id).await;

    let (status_es, headers_es, bytes_es) = send_raw(
        app(pool.clone()),
        "GET",
        &format!("/api/v1/sales/{sale_id}/pdf?lang=es"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status_es, StatusCode::OK);
    assert_eq!(
        header_str(&headers_es, "content-disposition"),
        format!("inline; filename=\"V-{doc_number}.pdf\"")
    );
    assert!(bytes_es.starts_with(b"%PDF-"));

    let (status_en, headers_en, bytes_en) = send_raw(
        app(pool.clone()),
        "GET",
        &format!("/api/v1/sales/{sale_id}/pdf?lang=en"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status_en, StatusCode::OK);
    assert_eq!(
        header_str(&headers_en, "content-disposition"),
        format!("inline; filename=\"S-{doc_number}.pdf\"")
    );
    assert!(bytes_en.starts_with(b"%PDF-"));

    // Verify payload localization and `auto` time-format convention (24h for es, AM/PM for en).
    let sale = sales::get(&pool, sale_id).await.expect("get sale");
    let fixed_now = chrono::DateTime::parse_from_rfc3339("2026-03-05T16:05:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let ctx_es = resolve_pdf_context(&pool, Some(AppLocale::Es))
        .await
        .expect("ctx es");
    let ctx_en = resolve_pdf_context(&pool, Some(AppLocale::En))
        .await
        .expect("ctx en");
    let payload_es = build_sale_payload(&sale, &ctx_es, PdfFormat::A4, fixed_now);
    let payload_en = build_sale_payload(&sale, &ctx_en, PdfFormat::A4, fixed_now);

    assert_eq!(payload_es["title"], "Venta");
    assert_eq!(payload_es["doc_number"], format!("V-{doc_number}"));
    assert_eq!(
        payload_es["standard_notice"],
        "Comprobante interno — No válido como factura"
    );
    let emitted_es = payload_es["emitted_at"].as_str().expect("emitted_at es");
    assert!(
        !emitted_es.contains("AM") && !emitted_es.contains("PM"),
        "es-AR auto time format must be 24h, got {emitted_es:?}"
    );

    assert_eq!(payload_en["title"], "Sale");
    assert_eq!(payload_en["doc_number"], format!("S-{doc_number}"));
    assert_eq!(
        payload_en["standard_notice"],
        "Internal document — Not a tax invoice"
    );
    let emitted_en = payload_en["emitted_at"].as_str().expect("emitted_at en");
    assert!(
        emitted_en.contains("AM") || emitted_en.contains("PM"),
        "en-US auto time format must be 12h AM/PM, got {emitted_en:?}"
    );
}

#[sqlx::test]
async fn sale_pdf_renders_png_jpeg_and_webp_logos(pool: PgPool) {
    let (owner_id, password) = seed_user_with_password(&pool, "pdf_logo_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "pdf_logo_owner", &password).await;
    let (sale_id, _) = seed_completed_sale(&pool, owner_id).await;

    for (label, encoded) in [("png", PNG_B64), ("jpeg", JPEG_B64), ("webp", WEBP_B64)] {
        let logo_bytes = BASE64.decode(encoded).expect("decode test image");
        business_profile::set_logo(&pool, Role::Owner, logo_bytes)
            .await
            .unwrap_or_else(|err| panic!("set {label} logo: {err:?}"));

        for format in ["a4", "ticket80"] {
            let (status, headers, bytes) = send_raw(
                app(pool.clone()),
                "GET",
                &format!("/api/v1/sales/{sale_id}/pdf?format={format}"),
                Some(&cookie),
                None,
            )
            .await;
            assert_eq!(
                status,
                StatusCode::OK,
                "{label} logo must render cleanly in {format}"
            );
            assert_eq!(header_str(&headers, "content-type"), "application/pdf");
            assert!(
                bytes.starts_with(b"%PDF-"),
                "{label} logo {format} response must be a valid PDF"
            );
        }
    }
}

#[sqlx::test]
async fn sale_pdf_never_exposes_bank_fields_and_renders_public_letterhead(pool: PgPool) {
    let (owner_id, password) =
        seed_user_with_password(&pool, "pdf_privacy_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "pdf_privacy_owner", &password).await;
    let (sale_id, _) = seed_completed_sale(&pool, owner_id).await;

    let bank_sentinels = [
        "SECRET-BANK-NAME-9911",
        "SECRET-BANK-ACCT-8822",
        "SECRET-BANK-HOLDER-7733",
        "SECRET-BANK-NOTE-6644",
    ];

    // Populate ALL business_profile fields (both public letterhead and private bank_*).
    let (patch_status, _, _) = send_raw(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&cookie),
        Some(json!({
            "trade_name": "Public Trade Sentinel",
            "legal_name": "Public Legal Entity LLC",
            "tax_id": "30-99887766-5",
            "address": "742 Evergreen Terrace",
            "phone": "+54 11 4000-5000",
            "email": "public@example.com",
            "document_footer": "CUSTOM-FOOTER-SENTINEL-300",
            "bank_name": bank_sentinels[0],
            "bank_account": bank_sentinels[1],
            "bank_account_holder": bank_sentinels[2],
            "bank_note": bank_sentinels[3]
        })),
    )
    .await;
    assert_eq!(patch_status, StatusCode::OK);

    // Check built payload directly for both formats.
    let sale = sales::get(&pool, sale_id).await.expect("get sale");
    let ctx = resolve_pdf_context(&pool, Some(AppLocale::En))
        .await
        .expect("ctx");
    for format in [PdfFormat::A4, PdfFormat::Ticket80] {
        let payload = build_sale_payload(&sale, &ctx, format, Utc::now()).to_string();
        assert!(payload.contains("Public Trade Sentinel"));
        assert!(payload.contains("CUSTOM-FOOTER-SENTINEL-300"));
        for sentinel in bank_sentinels {
            assert!(
                !payload.contains(sentinel),
                "payload for {format:?} must never contain bank sentinel {sentinel}"
            );
        }
    }

    // Request HTTP PDFs as a manager (non-owner) and verify public fields render while bank_* never appear.
    let (_, manager_pw) =
        seed_user_with_password(&pool, "pdf_privacy_manager", Role::Manager).await;
    let manager_cookie = login_cookie(&pool, "pdf_privacy_manager", &manager_pw).await;

    for format in ["a4", "ticket80"] {
        let (status, _, bytes) = send_raw(
            app(pool.clone()),
            "GET",
            &format!("/api/v1/sales/{sale_id}/pdf?format={format}&lang=en"),
            Some(&manager_cookie),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(bytes.starts_with(b"%PDF-"));

        let raw_lossy = String::from_utf8_lossy(&bytes);
        for sentinel in bank_sentinels {
            assert!(
                !raw_lossy.contains(sentinel),
                "raw PDF bytes for {format} must never contain {sentinel}"
            );
        }

        if let Some(extracted) = extract_pdf_text_if_available(&bytes) {
            assert!(
                extracted.contains("Public Trade Sentinel"),
                "{format} PDF text must contain public trade_name"
            );
            assert!(
                extracted.contains("CUSTOM-FOOTER-SENTINEL-300"),
                "{format} PDF text must contain custom document_footer"
            );
            for sentinel in bank_sentinels {
                assert!(
                    !extracted.contains(sentinel),
                    "{format} extracted PDF text must never contain bank sentinel {sentinel}"
                );
            }
        }
    }
}

#[sqlx::test]
async fn completed_sale_with_customer_due_date_multiple_tenders_and_on_account(pool: PgPool) {
    let (owner_id, password) = seed_user_with_password(&pool, "pdf_full_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "pdf_full_owner", &password).await;

    let customer_id = customers::create_customer(
        &pool,
        CreateCustomerInput {
            name: "Acme Wholesale SA".to_string(),
            tax_id: Some("30-71234567-9".to_string()),
            email: Some("billing@acme.example".to_string()),
            phone: None,
            credit_limit: Some(dec!(50000.00)),
            payment_term_days: Some(30),
        },
    )
    .await
    .expect("create customer");

    let prod_a = seed_product_with_stock(
        &pool,
        owner_id,
        "Mate Yerba 500g",
        Some("YRB-500"),
        dec!(1000.00),
        dec!(20),
    )
    .await;
    let prod_b = seed_product_with_stock(
        &pool,
        owner_id,
        "Thermos 1L",
        Some("THM-001"),
        dec!(2500.00),
        dec!(10),
    )
    .await;

    let cash_id = seed_method(&pool, "Till A", "Cash").await;
    let transfer_id = seed_method(&pool, "Bank Wallet", "Bank Transfer").await;

    let (sale_id, _) = sales::open_draft(&pool, owner_id)
        .await
        .expect("open draft");
    sales::set_customer(&pool, sale_id, Some(customer_id))
        .await
        .expect("set customer");
    sales::add_item(&pool, sale_id, prod_a, dec!(2))
        .await
        .expect("add prod_a");
    sales::add_item(&pool, sale_id, prod_b, dec!(1))
        .await
        .expect("add prod_b");
    let due_date = NaiveDate::from_ymd_opt(2026, 4, 15).unwrap();
    sales::set_due_date(&pool, sale_id, Some(due_date))
        .await
        .expect("set due date");

    // Total = 2*1000 + 2500 = 4500.00: 1500 cash + 2000 transfer + 1000 on_account.
    let completed = sales::complete_with_on_account(
        &pool,
        sale_id,
        owner_id,
        &[
            SalePaymentInput {
                payment_method_id: cash_id,
                amount: dec!(1500.00),
                reference_number: None,
                note: Some("Front register".to_string()),
            },
            SalePaymentInput {
                payment_method_id: transfer_id,
                amount: dec!(2000.00),
                reference_number: Some("TRX-9001".to_string()),
                note: Some("Verified receipt".to_string()),
            },
        ],
        dec!(1000.00),
    )
    .await
    .expect("complete multi-tender sale");

    assert!(
        completed.payment_doc_number.is_some(),
        "upfront tenders must create a linked payment_doc_number"
    );

    for format in ["a4", "ticket80"] {
        let (status, headers, bytes) = send_raw(
            app(pool.clone()),
            "GET",
            &format!("/api/v1/sales/{sale_id}/pdf?format={format}&lang=en"),
            Some(&cookie),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "full sale must render in {format}");
        assert_eq!(header_str(&headers, "content-type"), "application/pdf");
        assert!(bytes.starts_with(b"%PDF-"));

        if let Some(extracted) = extract_pdf_text_if_available(&bytes) {
            assert!(
                extracted.contains("Acme Wholesale SA"),
                "{format} must include frozen customer name"
            );
            assert!(
                extracted.contains("30-71234567-9"),
                "{format} must include frozen customer tax_id"
            );
            assert!(
                extracted.contains("TRX-9001"),
                "{format} must include tender reference_number"
            );
            assert!(
                extracted.contains("4,500.00"),
                "{format} must include formatted grand total"
            );
            assert!(
                extracted.contains("1,000.00"),
                "{format} must include formatted on-account amount"
            );
        }
    }
}
