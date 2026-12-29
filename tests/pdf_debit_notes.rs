//! End-to-end HTTP integration tests for the debit-note PDF endpoint
//! (`GET /api/v1/customers/{id}/debit-notes/{debit_note_id}/pdf`).

use std::io::Write;
use std::process::{Command, Stdio};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use organox::auth::model::Role;
use organox::catalog::model::{MovementReason, ProductKind};
use organox::catalog::service::{self as catalog, CreateProductInput, RecordMovementInput};
use organox::customers::service::{self as customers, CreateCustomerInput};
use organox::sales::service as sales;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::common::{app, seed_user_with_password};

const CUSTOMER_NAME: &str = "Panaderia Debit PDF";
const CUSTOMER_TAX_ID: &str = "30-70999888-1";
const OTHER_CUSTOMER_NAME: &str = "Other Debit PDF";
const OTHER_CUSTOMER_TAX_ID: &str = "30-70999888-2";
const PRODUCT_NAME: &str = "Bags Debit PDF";
const PRODUCT_SKU: &str = "BAG-DN-PDF";
const REVERSAL_REASON: &str = "PDF reversal reason";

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

async fn seed_customer(pool: &PgPool, name: &str, tax_id: &str) -> Uuid {
    customers::create_customer(
        pool,
        CreateCustomerInput {
            name: name.to_string(),
            tax_id: Some(tax_id.to_string()),
            email: None,
            phone: None,
            credit_limit: Some(dec!(50000.00)),
            payment_term_days: None,
        },
    )
    .await
    .expect("create customer")
}

async fn seed_product(pool: &PgPool, actor: Uuid) -> Uuid {
    let product_id = catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: Some(PRODUCT_SKU.to_string()),
            barcode: None,
            name: PRODUCT_NAME.to_string(),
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
            quantity: dec!(100),
            unit_cost: None,
            note: None,
            actor_id: actor,
        },
    )
    .await
    .expect("record stock");

    product_id
}

async fn seed_sale_on_account(
    pool: &PgPool,
    actor: Uuid,
    customer_id: Uuid,
    product_id: Uuid,
) -> (Uuid, i64) {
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
    (sale_id, sale_doc_number)
}

async fn configure_price_updates(pool: &PgPool, cookie: &str) {
    let (status, _, _) = send_raw(
        pool,
        "PATCH",
        "/api/v1/settings",
        Some(cookie),
        Some(json!({
            "unpaid_sale_price_update_enabled": true,
            "unpaid_sale_price_update_timing": "immediately",
            "unpaid_sale_price_update_direction": "up_only",
            "unpaid_sale_price_update_allow_waive": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "configure price updates");
}

#[sqlx::test]
async fn unauthenticated_debit_note_pdf_returns_401(pool: PgPool) {
    let uri = format!(
        "/api/v1/customers/{}/debit-notes/{}/pdf",
        Uuid::now_v7(),
        Uuid::now_v7()
    );
    let (status, headers, _) = send_raw(&pool, "GET", &uri, None, None).await;
    assert_problem(status, &headers, StatusCode::UNAUTHORIZED, "debit note pdf");
}

#[sqlx::test]
async fn debit_note_pdf_supports_formats_languages_reversal_and_customer_binding(pool: PgPool) {
    let (owner_id, password) = seed_user_with_password(&pool, "dn_pdf_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "dn_pdf_owner", &password).await;
    let customer_id = seed_customer(&pool, CUSTOMER_NAME, CUSTOMER_TAX_ID).await;
    let other_customer_id = seed_customer(&pool, OTHER_CUSTOMER_NAME, OTHER_CUSTOMER_TAX_ID).await;
    let product_id = seed_product(&pool, owner_id).await;
    let (_sale_id, sale_doc_number) =
        seed_sale_on_account(&pool, owner_id, customer_id, product_id).await;

    sqlx::query("UPDATE products SET price = $2 WHERE id = $1")
        .bind(product_id)
        .bind(dec!(120.00))
        .execute(&pool)
        .await
        .expect("update product price");
    configure_price_updates(&pool, &cookie).await;

    let (status, _, bytes) = send_raw(
        &pool,
        "POST",
        &format!("/api/v1/customers/{customer_id}/debit-notes"),
        Some(&cookie),
        Some(json!({ "note": "First update" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "emit debit note");
    let emitted = parse_json(&bytes);
    let debit_note = &emitted["debit_notes"][0];
    let dn_id = debit_note["id"].as_str().expect("debit note id");
    let dn_doc_number = debit_note["doc_number"].as_i64().expect("debit note doc");
    let dn_uri = format!("/api/v1/customers/{customer_id}/debit-notes/{dn_id}/pdf");

    // Wrong customer hides the document behind 404.
    let (status, headers, _) = send_raw(
        &pool,
        "GET",
        &format!("/api/v1/customers/{other_customer_id}/debit-notes/{dn_id}/pdf"),
        Some(&cookie),
        None,
    )
    .await;
    assert_problem(
        status,
        &headers,
        StatusCode::NOT_FOUND,
        "wrong customer debit note pdf",
    );

    let (status, headers, _) = send_raw(
        &pool,
        "GET",
        &format!(
            "/api/v1/customers/{customer_id}/debit-notes/{}/pdf",
            Uuid::now_v7()
        ),
        Some(&cookie),
        None,
    )
    .await;
    assert_problem(
        status,
        &headers,
        StatusCode::NOT_FOUND,
        "unknown debit note pdf",
    );

    // Default A4 English PDF.
    let (status, headers, a4_en) = send_raw(&pool, "GET", &dn_uri, Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", &format!("DN-{dn_doc_number}.pdf"));
    assert!(a4_en.starts_with(b"%PDF-"));
    if let Some(text) = extract_pdf_text_if_available(&a4_en) {
        for expected in [
            "Debit note",
            &format!("DN-{dn_doc_number}"),
            &format!("S-{sale_doc_number}"),
            "Origin sale",
            CUSTOMER_NAME,
            CUSTOMER_TAX_ID,
            "dn_pdf_owner",
            "Trigger source",
            "Manual (customer)",
            "Unpaid share",
            "100%",
            "Previous price",
            "New price",
            "Delta",
            PRODUCT_NAME,
            PRODUCT_SKU,
            "2 unit",
            "100.00",
            "120.00",
            "40.00",
            "Total: 40.00",
            "First update",
            "Internal document — Not a tax invoice",
        ] {
            assert!(
                text.contains(expected),
                "en debit note PDF must contain {expected:?}; got:\n{text}"
            );
        }
    }

    // Ticket80 Spanish PDF with attachment disposition.
    let (status, headers, ticket_es) = send_raw(
        &pool,
        "GET",
        &format!("{dn_uri}?lang=es&format=ticket80&disposition=attachment"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "attachment", &format!("ND-{dn_doc_number}.pdf"));
    assert!(ticket_es.starts_with(b"%PDF-"));
    assert_ne!(ticket_es, a4_en, "ticket80 layout must differ from A4");
    if let Some(text) = extract_pdf_text_if_available(&ticket_es) {
        for expected in [
            "Nota de débito",
            &format!("ND-{dn_doc_number}"),
            &format!("V-{sale_doc_number}"),
            "Venta de origen",
            "Cliente",
            "CUIT",
            CUSTOMER_NAME,
            CUSTOMER_TAX_ID,
            "Origen",
            "Manual (cliente)",
            "Parte impaga",
            "100%",
            PRODUCT_NAME,
            PRODUCT_SKU,
            "100,00",
            "120,00",
            "40,00",
            "Total: 40,00",
            "Comprobante interno — No válido como factura",
        ] {
            assert!(
                text.contains(expected),
                "es ticket80 debit note PDF must contain {expected:?}; got:\n{text}"
            );
        }
    }

    // Reversal must show the watermark, status and reversal metadata.
    let (status, _, _) = send_raw(
        &pool,
        "POST",
        &format!("/api/v1/customers/{customer_id}/debit-notes/{dn_id}/reverse"),
        Some(&cookie),
        Some(json!({ "reason": REVERSAL_REASON })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse debit note");

    let (status, headers, reversed_en) = send_raw(&pool, "GET", &dn_uri, Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", &format!("DN-{dn_doc_number}.pdf"));
    if let Some(text) = extract_pdf_text_if_available(&reversed_en) {
        for expected in [
            "Reversed",
            "REVERSED",
            "Reversal reason",
            REVERSAL_REASON,
            "Reversed at",
        ] {
            assert!(
                text.contains(expected),
                "reversed debit note PDF must contain {expected:?}; got:\n{text}"
            );
        }
    }

    let (status, _, reversed_es) = send_raw(
        &pool,
        "GET",
        &format!("{dn_uri}?lang=es"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    if let Some(text) = extract_pdf_text_if_available(&reversed_es) {
        for expected in [
            "Revertida",
            "REVERTIDO",
            "Motivo de reversión",
            REVERSAL_REASON,
            "Precio anterior",
            "Precio nuevo",
            "Diferencia",
        ] {
            assert!(
                text.contains(expected),
                "es reversed debit note PDF must contain {expected:?}; got:\n{text}"
            );
        }
    }
}
