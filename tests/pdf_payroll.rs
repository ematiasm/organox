//! End-to-end HTTP integration tests for the payroll settlement A4 PDF
//! endpoint: owner-only access, localized content, void/reversal watermarks,
//! signature block, and public-letterhead privacy.

use std::io::Write;
use std::process::{Command, Stdio};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use organox::auth::model::Role;
use organox::auth::repository::{self, NewUser};
use organox::auth::{password, validation};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::common::{self, app, seed_user_with_password};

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

fn extract_pdf_text(pdf_bytes: &[u8]) -> String {
    let mut child = Command::new("pdftotext")
        .args(["-raw", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("pdftotext must be installed to verify rendered PDF text");
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(pdf_bytes)
            .expect("pdftotext must accept PDF bytes on stdin");
    }
    let output = child.wait_with_output().expect("pdftotext must complete");
    assert!(
        output.status.success(),
        "pdftotext must succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("pdftotext output must be UTF-8")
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
    assert_ne!(
        header_str(headers, "content-type"),
        "application/pdf",
        "{label}: rejected request must not return a PDF"
    );
}

fn assert_not_pdf(bytes: &[u8], label: &'static str) {
    assert!(
        !bytes.starts_with(b"%PDF-"),
        "{label}: rejected request must not return PDF bytes"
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

async fn seed_employee(pool: &PgPool, username: &str, display_name: &str) -> Uuid {
    let parsed_username = validation::ValidatedUsername::parse(username).expect("username");
    let parsed_display =
        validation::ValidatedDisplayName::parse(display_name).expect("display name");
    let pwd = common::test_password();
    let hash = password::hash(&pwd).expect("hash");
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
    .expect("create employee")
}

async fn create_profile(
    pool: &PgPool,
    owner_cookie: &str,
    user_id: Uuid,
    base_salary: &str,
) -> Uuid {
    let (status, _, bytes) = send_raw(
        pool,
        "POST",
        "/api/v1/payroll/profiles",
        Some(owner_cookie),
        Some(json!({
            "user_id": user_id,
            "pay_frequency": "monthly",
            "base_salary": base_salary,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create profile");
    let body = parse_json(&bytes);
    Uuid::parse_str(body["id"].as_str().expect("profile id")).expect("uuid")
}

async fn create_wallet_and_method(pool: &PgPool, owner_cookie: &str, label: &str) -> (Uuid, Uuid) {
    let (status, _, bytes) = send_raw(
        pool,
        "POST",
        "/api/v1/wallets",
        Some(owner_cookie),
        Some(json!({ "name": format!("{label} Wallet") })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create wallet");
    let wallet_id =
        Uuid::parse_str(parse_json(&bytes)["id"].as_str().expect("wallet id")).expect("uuid");

    let (status, _, bytes) = send_raw(
        pool,
        "POST",
        "/api/v1/payment-methods",
        Some(owner_cookie),
        Some(json!({
            "name": format!("{label} Method"),
            "wallet_id": wallet_id,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create payment method");
    let method_id =
        Uuid::parse_str(parse_json(&bytes)["id"].as_str().expect("method id")).expect("uuid");
    (wallet_id, method_id)
}

struct SeededSettlement {
    settlement_id: Uuid,
    settlement_doc_number: i64,
    advance_payment_id: Uuid,
    advance_payment_doc_number: i64,
    settlement_payment_doc_number: i64,
    username: String,
}

async fn seed_full_settlement(pool: &PgPool, owner_cookie: &str, label: &str) -> SeededSettlement {
    let username = format!("{label}.worker");
    let employee_id = seed_employee(pool, &username, "Ana Núñez").await;
    let profile_id = create_profile(pool, owner_cookie, employee_id, "500.00").await;
    let (_wallet_id, method_id) = create_wallet_and_method(pool, owner_cookie, label).await;

    // Profile-level salary advance kept as available advance credit.
    let (status, _, bytes) = send_raw(
        pool,
        "POST",
        &format!("/api/v1/payroll/profiles/{profile_id}/payments"),
        Some(owner_cookie),
        Some(json!({
            "tenders": [{
                "payment_method_id": method_id,
                "amount": "200.00",
                "reference_number": "ADV-REF-1",
                "note": "Advance tender note",
            }],
            "apply_to_open_settlements": false,
            "note": "Salary advance",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "record profile advance");
    let advance = parse_json(&bytes);
    let advance_payment_id = Uuid::parse_str(
        advance["payment"]["id"]
            .as_str()
            .expect("advance payment id"),
    )
    .expect("uuid");
    let advance_payment_doc_number = advance["payment"]["doc_number"]
        .as_i64()
        .expect("advance doc number");

    // Settlement with manual additions/deductions, due date, and applied advance.
    let (status, _, bytes) = send_raw(
        pool,
        "POST",
        "/api/v1/payroll/settlements",
        Some(owner_cookie),
        Some(json!({
            "payroll_profile_id": profile_id,
            "period_start": "2026-01-01",
            "period_end": "2026-01-31",
            "settlement_date": "2026-01-31",
            "due_date": "2026-02-05",
            "base_amount": "500.00",
            "items": [
                { "kind": "addition", "label": "Overtime", "amount": "100.00" },
                { "kind": "deduction", "label": "Tax withholding", "amount": "50.00" }
            ],
            "note": "January payroll note",
            "apply_advances": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create settlement");
    let created = parse_json(&bytes);
    let settlement_id =
        Uuid::parse_str(created["id"].as_str().expect("settlement id")).expect("uuid");
    let settlement_doc_number = created["doc_number"]
        .as_i64()
        .expect("settlement doc number");
    assert_eq!(created["paid_total"], "200.00");
    assert_eq!(created["outstanding_total"], "350.00");

    // Second payment with split tender details.
    let (status, _, bytes) = send_raw(
        pool,
        "POST",
        &format!("/api/v1/payroll/settlements/{settlement_id}/payments"),
        Some(owner_cookie),
        Some(json!({
            "apply_advances": false,
            "tenders": [{
                "payment_method_id": method_id,
                "amount": "150.00",
                "reference_number": "TRF-2",
                "note": "Second leg",
            }],
            "note": "Partial settlement payment",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "record settlement payment");
    let updated = parse_json(&bytes);
    assert_eq!(updated["paid_total"], "350.00");
    assert_eq!(updated["outstanding_total"], "200.00");

    let payments = updated["payments"].as_array().expect("payments");
    let settlement_payment = payments
        .iter()
        .find(|payment| payment["note"] == "Partial settlement payment")
        .expect("settlement payment");
    let settlement_payment_doc_number = settlement_payment["doc_number"]
        .as_i64()
        .expect("settlement payment doc number");

    SeededSettlement {
        settlement_id,
        settlement_doc_number,
        advance_payment_id,
        advance_payment_doc_number,
        settlement_payment_doc_number,
        username,
    }
}

#[sqlx::test]
async fn payroll_settlement_pdf_access_control_and_format_rejection(pool: PgPool) {
    let (_, owner_password) =
        seed_user_with_password(&pool, "payroll_pdf_owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "payroll_pdf_owner", &owner_password).await;
    let (_, manager_password) =
        seed_user_with_password(&pool, "payroll_pdf_manager", Role::Manager).await;
    let manager_cookie = login_cookie(&pool, "payroll_pdf_manager", &manager_password).await;
    let seeded = seed_full_settlement(&pool, &owner_cookie, "access").await;
    let uri = format!("/api/v1/payroll/settlements/{}/pdf", seeded.settlement_id);

    let (status, headers, bytes) = send_raw(&pool, "GET", &uri, None, None).await;
    assert_problem(
        status,
        &headers,
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
    );
    assert_not_pdf(&bytes, "unauthenticated");

    let (status, headers, bytes) = send_raw(&pool, "GET", &uri, Some(&manager_cookie), None).await;
    assert_problem(status, &headers, StatusCode::FORBIDDEN, "manager");
    assert_not_pdf(&bytes, "manager");

    let unknown_uri = format!("/api/v1/payroll/settlements/{}/pdf", Uuid::now_v7());
    let (status, headers, bytes) =
        send_raw(&pool, "GET", &unknown_uri, Some(&owner_cookie), None).await;
    assert_problem(
        status,
        &headers,
        StatusCode::NOT_FOUND,
        "unknown settlement",
    );
    assert_not_pdf(&bytes, "unknown settlement");

    for query in [
        "format=ticket80",
        "format=ticket80&lang=es",
        "format=letter",
    ] {
        let (status, headers, bytes) = send_raw(
            &pool,
            "GET",
            &format!("{uri}?{query}"),
            Some(&owner_cookie),
            None,
        )
        .await;
        assert_problem(status, &headers, StatusCode::BAD_REQUEST, "invalid format");
        assert_not_pdf(&bytes, "invalid format");
    }
}

#[sqlx::test]
async fn payroll_settlement_a4_pdf_renders_content_localization_and_privacy(pool: PgPool) {
    let (_, owner_password) =
        seed_user_with_password(&pool, "payroll_content_owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "payroll_content_owner", &owner_password).await;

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
    assert_eq!(status, StatusCode::OK, "update business profile");

    let seeded = seed_full_settlement(&pool, &owner_cookie, "content").await;
    let uri = format!("/api/v1/payroll/settlements/{}/pdf", seeded.settlement_id);
    let filename = format!("PAY-{:06}.pdf", seeded.settlement_doc_number);

    let (status, headers, bytes) = send_raw(&pool, "GET", &uri, Some(&owner_cookie), None).await;
    assert_eq!(status, StatusCode::OK, "english payroll pdf");
    assert_pdf_contract(&headers, "inline", &filename);
    assert!(bytes.starts_with(b"%PDF-"));
    let raw_lossy = String::from_utf8_lossy(&bytes);
    for marker in bank_markers {
        assert!(
            !raw_lossy.contains(marker),
            "raw PDF bytes must never contain private banking data"
        );
    }
    let text = extract_pdf_text(&bytes);
    assert!(text.contains("Payroll settlement"), "title");
    assert!(text.contains("Ana Núñez"), "employee display name");
    assert!(text.contains(&seeded.username), "employee username");
    assert!(text.contains("Period start"), "period start label");
    assert!(text.contains("Jan 1, 2026"), "period start date");
    assert!(text.contains("Period end"), "period end label");
    assert!(text.contains("Jan 31, 2026"), "period end date");
    assert!(text.contains("Settlement date"), "settlement date label");
    assert!(text.contains("Due date"), "due date label");
    assert!(text.contains("Feb 5, 2026"), "due date");
    assert!(text.contains("Base amount: 500.00"), "base amount");
    assert!(text.contains("Additions"), "additions heading");
    assert!(text.contains("Overtime: 100.00"), "addition item");
    assert!(text.contains("Deductions"), "deductions heading");
    assert!(text.contains("Tax withholding: 50.00"), "deduction item");
    assert!(text.contains("Net total: 550.00"), "net total");
    assert!(text.contains("Paid: 350.00"), "paid total");
    assert!(text.contains("Outstanding: 200.00"), "outstanding total");
    assert!(text.contains("Partial"), "status");
    assert!(text.contains("January payroll note"), "settlement note");
    assert!(
        text.contains(&format!("PAY-{}", seeded.advance_payment_doc_number)),
        "advance payment document"
    );
    assert!(
        text.contains(&format!("PAY-{}", seeded.settlement_payment_doc_number)),
        "settlement payment document"
    );
    assert!(text.contains("Kind: Employee payment"), "payment kind");
    assert!(text.contains("Status: Active"), "payment active state");
    assert!(text.contains("content Method"), "tender method");
    assert!(text.contains("content Wallet"), "tender wallet");
    assert!(text.contains("ADV-REF-1"), "advance tender reference");
    assert!(text.contains("TRF-2"), "payment tender reference");
    assert!(text.contains("Advance tender note"), "advance tender note");
    assert!(text.contains("Second leg"), "payment tender note");
    assert!(text.contains("Salary advance"), "advance payment note");
    assert!(
        text.contains("Partial settlement payment"),
        "settlement payment note"
    );
    assert!(text.contains("Allocations"), "allocations heading");
    assert!(text.contains("Amount: 200.00"), "advance allocation");
    assert!(text.contains("Amount: 150.00"), "payment allocation");
    assert!(
        text.contains("Employer signature"),
        "employer signature label"
    );
    assert!(
        text.contains("Employee signature"),
        "employee signature label"
    );
    assert!(text.contains("Public Trade Sentinel"), "public trade name");
    assert!(
        text.contains("CUSTOM-FOOTER-SENTINEL-300"),
        "custom document footer"
    );
    assert!(
        text.contains("Internal document — Not a tax invoice"),
        "standard footer notice"
    );
    for marker in bank_markers {
        assert!(
            !text.contains(marker),
            "extracted PDF text must never contain private banking data"
        );
    }

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("{uri}?lang=es&disposition=attachment"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "spanish payroll pdf");
    assert_pdf_contract(&headers, "attachment", &filename);
    assert!(bytes.starts_with(b"%PDF-"));
    let raw_lossy = String::from_utf8_lossy(&bytes);
    for marker in bank_markers {
        assert!(
            !raw_lossy.contains(marker),
            "raw PDF bytes must never contain private banking data"
        );
    }
    let text = extract_pdf_text(&bytes);
    assert!(text.contains("Liquidación de salarios"), "es title");
    assert!(text.contains("Empleado"), "es employee label");
    assert!(text.contains("Ana Núñez"), "es employee display name");
    assert!(text.contains("Usuario"), "es username label");
    assert!(text.contains(&seeded.username), "es employee username");
    assert!(text.contains("Inicio del período"), "es period start label");
    assert!(text.contains("Fin del período"), "es period end label");
    assert!(text.contains("Fecha de liquidación"), "es settlement date");
    assert!(text.contains("Vencimiento"), "es due date label");
    assert!(text.contains("Monto base: 500,00"), "es base amount");
    assert!(text.contains("Adiciones"), "es additions");
    assert!(text.contains("Overtime: 100,00"), "es addition item");
    assert!(text.contains("Deducciones"), "es deductions");
    assert!(text.contains("Tax withholding: 50,00"), "es deduction item");
    assert!(text.contains("Total neto: 550,00"), "es net total");
    assert!(text.contains("Pagado: 350,00"), "es paid total");
    assert!(
        text.contains("Saldo pendiente: 200,00"),
        "es outstanding total"
    );
    assert!(text.contains("Parcial"), "es status");
    assert!(text.contains("Tipo: Pago a empleado"), "es payment kind");
    assert!(text.contains("Estado: Activo"), "es active state");
    assert!(
        text.contains("Referencia: ADV-REF-1"),
        "es advance reference"
    );
    assert!(text.contains("Referencia: TRF-2"), "es payment reference");
    assert!(text.contains("Billetera:"), "es wallet label");
    assert!(text.contains("Asignaciones"), "es allocations");
    assert!(text.contains("Origen:"), "es allocation source");
    assert!(
        text.contains("Firma del empleador"),
        "es employer signature label"
    );
    assert!(
        text.contains("Firma del empleado"),
        "es employee signature label"
    );
    assert!(
        text.contains("Comprobante interno — No válido como factura"),
        "es standard footer notice"
    );
    assert!(
        text.contains("CUSTOM-FOOTER-SENTINEL-300"),
        "es custom footer"
    );
    for marker in bank_markers {
        assert!(
            !text.contains(marker),
            "es extracted PDF text must never contain private banking data"
        );
    }
}

#[sqlx::test]
async fn payroll_settlement_pdf_renders_reversed_payment_and_void_watermark(pool: PgPool) {
    let (_, owner_password) =
        seed_user_with_password(&pool, "payroll_watermark_owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "payroll_watermark_owner", &owner_password).await;
    let seeded = seed_full_settlement(&pool, &owner_cookie, "watermark").await;
    let uri = format!("/api/v1/payroll/settlements/{}/pdf", seeded.settlement_id);

    let (status, _, _) = send_raw(
        &pool,
        "POST",
        &format!("/api/v1/payments/{}/reverse", seeded.advance_payment_id),
        Some(&owner_cookie),
        Some(json!({ "reason": "Wrong advance" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reverse advance payment");

    let (status, _, bytes) = send_raw(
        &pool,
        "GET",
        &format!("{uri}?lang=en"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let text = extract_pdf_text(&bytes);
    assert!(text.contains("Status: Reversed"), "reversed payment state");
    assert!(
        text.contains("Reversal reason: Wrong advance"),
        "reversed payment reason"
    );
    assert!(text.contains("Reversed at"), "reversed payment timestamp");

    let (status, _, _) = send_raw(
        &pool,
        "POST",
        &format!("/api/v1/payroll/settlements/{}/void", seeded.settlement_id),
        Some(&owner_cookie),
        Some(json!({ "reason": "Entered by mistake" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "void settlement");

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("{uri}?lang=en"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(
        &headers,
        "inline",
        &format!("PAY-{:06}.pdf", seeded.settlement_doc_number),
    );
    assert!(bytes.starts_with(b"%PDF-"));
    let text = extract_pdf_text(&bytes);
    assert!(text.contains("Voided"), "voided status");
    assert!(text.contains("VOID"), "void watermark");
    assert!(text.contains("Entered by mistake"), "void reason rendered");
    assert!(text.contains("Voided at"), "voided timestamp label");

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("{uri}?lang=es"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(
        &headers,
        "inline",
        &format!("PAY-{:06}.pdf", seeded.settlement_doc_number),
    );
    let text = extract_pdf_text(&bytes);
    assert!(text.contains("Anulado"), "es voided status");
    assert!(text.contains("ANULADO"), "es void watermark");
}

#[sqlx::test]
async fn payroll_settlement_pdf_uses_settings_locale_when_lang_is_omitted(pool: PgPool) {
    let (_, owner_password) =
        seed_user_with_password(&pool, "payroll_settings_locale_owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "payroll_settings_locale_owner", &owner_password).await;
    let seeded = seed_full_settlement(&pool, &owner_cookie, "settingslocale").await;

    let (status, _, _) = send_raw(
        &pool,
        "PATCH",
        "/api/v1/settings",
        Some(&owner_cookie),
        Some(json!({ "locale": "es" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "update settings locale");

    let uri = format!("/api/v1/payroll/settlements/{}/pdf", seeded.settlement_id);
    let filename = format!("PAY-{:06}.pdf", seeded.settlement_doc_number);

    let (status, headers, bytes) = send_raw(&pool, "GET", &uri, Some(&owner_cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", &filename);
    assert!(bytes.starts_with(b"%PDF-"));
    let text = extract_pdf_text(&bytes);
    assert!(
        text.contains("Liquidación de salarios"),
        "settings locale must localize title"
    );
    assert!(
        text.contains("Monto base: 500,00"),
        "settings locale must localize body"
    );
    assert!(
        text.contains("Comprobante interno — No válido como factura"),
        "settings locale must localize footer notice"
    );
    assert!(
        !text.contains("Payroll settlement"),
        "must not fall back to English"
    );

    let (status, headers, bytes) = send_raw(
        &pool,
        "GET",
        &format!("{uri}?lang=en"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_pdf_contract(&headers, "inline", &filename);
    assert!(bytes.starts_with(b"%PDF-"));
    let text = extract_pdf_text(&bytes);
    assert!(
        text.contains("Payroll settlement"),
        "lang override must render English title"
    );
    assert!(
        text.contains("Base amount: 500.00"),
        "lang override must render English body"
    );
    assert!(
        text.contains("Internal document — Not a tax invoice"),
        "lang override must render English footer notice"
    );
}
