//! End-to-end HTTP and repository tests for the owner-only business profile
//! (`/api/v1/business-profile`) and its first-run setup persistence.

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use organox::auth::model::Role;
use organox::business_profile::model::{BusinessProfileData, PublicLetterhead};
use organox::business_profile::repository;
use organox::business_profile::service::{
    BusinessProfileError, BusinessProfilePatch, load_public_letterhead, update_business_profile,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

use common::{app, seed_user_with_password, test_password};

async fn send(
    app: axum::Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, String, Value) {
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
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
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

const PROFILE_FIELDS: [&str; 11] = [
    "trade_name",
    "legal_name",
    "address",
    "phone",
    "email",
    "tax_id",
    "document_footer",
    "bank_name",
    "bank_account",
    "bank_account_holder",
    "bank_note",
];

#[sqlx::test]
async fn business_profile_requires_authentication(pool: PgPool) {
    let (status, _, _) = send(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, _) = send(
        app(pool),
        "PATCH",
        "/api/v1/business-profile",
        None,
        Some(json!({ "trade_name": "Store" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn owner_reads_and_updates_tri_state_manager_is_forbidden(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let (_, manager_pw) = seed_user_with_password(&pool, "manager", Role::Manager).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;
    let manager_cookie = login_cookie(&pool, "manager", &manager_pw).await;

    // The seeded singleton reads back empty for the owner.
    let (status, _, body) = send(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    for field in PROFILE_FIELDS {
        assert!(
            body[field].is_null(),
            "seeded {field} must be null, got {body}"
        );
    }
    assert!(body["updated_at"].is_string());

    // Managers cannot even read bank data, let alone write it.
    let (status, _, _) = send(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile",
        Some(&manager_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, content_type, _) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&manager_cookie),
        Some(json!({ "trade_name": "Store" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(content_type.starts_with("application/problem+json"));

    // Owner sets every field; values are trimmed and the email normalized.
    let (status, _, first) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({
            "trade_name": "  Almacen Don Jose  ",
            "legal_name": "Don Jose SRL",
            "address": "Av. Siempre Viva 742",
            "phone": "+54 11 5555 0100",
            "email": "Contacto@Ejemplo.COM",
            "tax_id": "30-70999888-1",
            "document_footer": "  Gracias por su compra  ",
            "bank_name": "Banco Ejemplo",
            "bank_account": "0170099820000001234567",
            "bank_account_holder": "Don Jose SRL",
            "bank_note": "Cuenta operativa"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["trade_name"], "Almacen Don Jose");
    assert_eq!(first["legal_name"], "Don Jose SRL");
    assert_eq!(first["address"], "Av. Siempre Viva 742");
    assert_eq!(first["phone"], "+54 11 5555 0100");
    assert_eq!(first["email"], "contacto@ejemplo.com");
    assert_eq!(first["tax_id"], "30-70999888-1");
    assert_eq!(first["bank_name"], "Banco Ejemplo");
    assert_eq!(first["bank_account"], "0170099820000001234567");
    assert_eq!(first["bank_account_holder"], "Don Jose SRL");
    assert_eq!(first["bank_note"], "Cuenta operativa");

    // Omitted fields keep their current values.
    let (status, _, second) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({ "phone": "+54 11 5555 0199" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second["phone"], "+54 11 5555 0199");
    assert_eq!(second["trade_name"], "Almacen Don Jose");
    assert_eq!(second["bank_account"], "0170099820000001234567");

    // Explicit null clears one field; a blank string clears too.
    let (status, _, third) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({ "bank_account": null, "bank_note": "   " })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(third["bank_account"].is_null());
    assert!(third["bank_note"].is_null());
    assert_eq!(third["bank_name"], "Banco Ejemplo");

    // Empty PATCH is a no-op and preserves updated_at.
    let (status, _, noop) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(noop["updated_at"], third["updated_at"]);
    assert_eq!(noop["trade_name"], "Almacen Don Jose");
}

#[sqlx::test]
async fn patch_rejects_invalid_email_and_overlong_fields_leaving_row_unchanged(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;

    let (status, _, saved) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({
            "trade_name": "Almacen Don Jose",
            "email": "contacto@ejemplo.com",
            "bank_account": "0170099820000001234567"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["trade_name"], "Almacen Don Jose");

    for bad in [
        json!({ "email": "not-an-email" }),
        json!({ "email": "a@b" }),
        json!({ "phone": "1".repeat(41) }),
        json!({ "trade_name": "x".repeat(201) }),
        json!({ "tax_id": "1".repeat(33) }),
        json!({ "bank_account": "1".repeat(65) }),
    ] {
        let (status, content_type, body) = send(
            app(pool.clone()),
            "PATCH",
            "/api/v1/business-profile",
            Some(&owner_cookie),
            Some(bad.clone()),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid patch {bad} must return 422, got {body}"
        );
        assert!(content_type.starts_with("application/problem+json"));
    }

    // Every rejection left the stored profile exactly as it was.
    let (status, _, readback) = send(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(readback["trade_name"], "Almacen Don Jose");
    assert_eq!(readback["email"], "contacto@ejemplo.com");
    assert_eq!(readback["bank_account"], "0170099820000001234567");
    assert_eq!(readback["updated_at"], saved["updated_at"]);
}

#[sqlx::test]
async fn document_footer_roundtrip_trim_blank_and_length_bounds(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let (_, manager_pw) = seed_user_with_password(&pool, "manager", Role::Manager).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;
    let manager_cookie = login_cookie(&pool, "manager", &manager_pw).await;

    // Managers still cannot write the footer (owner-only PATCH).
    let (status, content_type, _) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&manager_cookie),
        Some(json!({ "document_footer": "Manager footer" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(content_type.starts_with("application/problem+json"));

    // Values are trimmed and survive a GET roundtrip.
    let (status, _, saved) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({ "document_footer": "  Gracias por su compra  " })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "saved: {saved}");
    assert_eq!(saved["document_footer"], "Gracias por su compra");

    let (status, _, readback) = send(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(readback["document_footer"], "Gracias por su compra");

    // Exactly 300 characters is accepted; one more is rejected with 422 and
    // leaves the stored value and updated_at untouched.
    let max_footer = "x".repeat(300);
    let (status, _, saved_max) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({ "document_footer": max_footer })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "300 chars: {saved_max}");
    assert_eq!(saved_max["document_footer"], max_footer);

    let overlong = "x".repeat(301);
    let (status, content_type, body) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({ "document_footer": overlong })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "301 chars: {body}"
    );
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(
        body["detail"],
        "the document footer must be at most 300 characters"
    );

    let (_, _, after_rejection) = send(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(after_rejection["document_footer"], max_footer);
    assert_eq!(after_rejection["updated_at"], saved_max["updated_at"]);

    // Blank clears to null; explicit null also clears.
    let (status, _, cleared) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({ "document_footer": "   " })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(cleared["document_footer"].is_null());

    let (status, _, refilled) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({ "document_footer": "Footer" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(refilled["document_footer"], "Footer");

    let (status, _, cleared_null) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({ "document_footer": null })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(cleared_null["document_footer"].is_null());
}

#[sqlx::test]
async fn document_footer_unicode_omission_and_control_rejection(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;

    // A 300-character multibyte footer surrounded by spaces is trimmed and
    // roundtrips through the API unchanged.
    let footer = "ñ".repeat(300);
    let padded = format!("  {footer}  ");
    let (status, _, saved) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({
            "trade_name": "Almacen Don Jose",
            "document_footer": padded,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "saved: {saved}");
    assert_eq!(saved["document_footer"], footer);

    let (status, _, readback) = send(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(readback["document_footer"], footer);

    // Patching a different field leaves the omitted footer untouched.
    let (status, _, patched) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({ "legal_name": "Don Jose SRL" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "patched: {patched}");
    assert_eq!(patched["legal_name"], "Don Jose SRL");
    assert_eq!(patched["document_footer"], footer);

    // Capture the raw row as JSON so every rejection must leave it exactly as
    // it was, including `updated_at`.
    let row_before: String = sqlx::query_scalar(
        "SELECT row_to_json(bp)::text FROM business_profile bp WHERE bp.id = true",
    )
    .fetch_one(&pool)
    .await
    .expect("snapshot business_profile row");

    for (bad, expected_detail) in [
        (
            json!({ "document_footer": "ñ".repeat(301) }),
            "the document footer must be at most 300 characters",
        ),
        (
            json!({ "document_footer": "a\nb" }),
            "the document footer must not contain control characters",
        ),
    ] {
        let (status, content_type, body) = send(
            app(pool.clone()),
            "PATCH",
            "/api/v1/business-profile",
            Some(&owner_cookie),
            Some(bad.clone()),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid footer patch {bad} must return 422, got {body}"
        );
        assert!(content_type.starts_with("application/problem+json"));
        assert_eq!(body["detail"], expected_detail);

        let row_after: String = sqlx::query_scalar(
            "SELECT row_to_json(bp)::text FROM business_profile bp WHERE bp.id = true",
        )
        .fetch_one(&pool)
        .await
        .expect("snapshot business_profile row after rejection");
        assert_eq!(
            row_after, row_before,
            "rejected patch {bad} must leave the DB row byte-identical"
        );
    }
}

#[sqlx::test]
async fn load_public_letterhead_projects_only_public_fields_and_logo(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;

    let (status, _, _) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({
            "trade_name": "Almacen Don Jose",
            "legal_name": "Don Jose SRL",
            "address": "Av. Siempre Viva 742",
            "phone": "+54 11 5555 0100",
            "email": "contacto@ejemplo.com",
            "tax_id": "30-70999888-1",
            "document_footer": "Gracias por su compra",
            "bank_name": "Banco Secreto",
            "bank_account": "CBU-SECRETO-123",
            "bank_account_holder": "Titular Secreto",
            "bank_note": "Nota bancaria privada"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Before any upload: no logo in the projection. The struct literal also
    // pins the exact public field set (no bank fields can be present).
    let without_logo = load_public_letterhead(&pool).await.expect("letterhead");
    assert_eq!(
        without_logo,
        PublicLetterhead {
            trade_name: Some("Almacen Don Jose".to_string()),
            legal_name: Some("Don Jose SRL".to_string()),
            address: Some("Av. Siempre Viva 742".to_string()),
            phone: Some("+54 11 5555 0100".to_string()),
            email: Some("contacto@ejemplo.com".to_string()),
            tax_id: Some("30-70999888-1".to_string()),
            document_footer: Some("Gracias por su compra".to_string()),
            logo: None,
        }
    );

    let png = png_bytes(128);
    let (status, _, _) = upload(pool.clone(), Some(&owner_cookie), "image/png", &png).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let letterhead = load_public_letterhead(&pool)
        .await
        .expect("letterhead with logo");
    let logo = letterhead
        .logo
        .as_ref()
        .expect("stored logo must be projected");
    assert_eq!(logo.data, png);
    assert_eq!(logo.content_type, "image/png");

    // None of the owner-only bank values may leak through the projection.
    let rendered = format!("{letterhead:?}");
    for bank_marker in [
        "Banco Secreto",
        "CBU-SECRETO-123",
        "Titular Secreto",
        "Nota bancaria privada",
    ] {
        assert!(
            !rendered.contains(bank_marker),
            "public letterhead leaked an owner-only bank field"
        );
    }
}

#[sqlx::test]
async fn setup_persists_business_fields_atomically(pool: PgPool) {
    let password = test_password();

    // Invalid business email rejects setup with 422 and creates no owner.
    let (status, content_type, _) = send(
        app(pool.clone()),
        "POST",
        "/api/v1/setup",
        None,
        Some(json!({
            "username": "owner",
            "display_name": "Store Owner",
            "password": password,
            "trade_name": "Almacen Don Jose",
            "business_email": "not-an-email"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(content_type.starts_with("application/problem+json"));

    let (status, _, setup_status) =
        send(app(pool.clone()), "GET", "/api/v1/setup/status", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(setup_status["needs_setup"], true);

    let empty = repository::get(&pool).await.expect("read business profile");
    assert_eq!(empty.trade_name, None);
    assert_eq!(empty.email, None);

    // An overlong document footer rejects setup with 422 and creates no owner.
    let (status, content_type, _) = send(
        app(pool.clone()),
        "POST",
        "/api/v1/setup",
        None,
        Some(json!({
            "username": "owner",
            "display_name": "Store Owner",
            "password": password,
            "trade_name": "Almacen Don Jose",
            "document_footer": "x".repeat(301)
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(content_type.starts_with("application/problem+json"));
    let (status, _, setup_status) =
        send(app(pool.clone()), "GET", "/api/v1/setup/status", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(setup_status["needs_setup"], true);
    let (user_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users")
        .fetch_one(&pool)
        .await
        .expect("count users");
    assert_eq!(user_count, 0, "rejected setup must not create an owner");

    // Valid setup persists owner and business profile atomically.
    let (status, _, body) = send(
        app(pool.clone()),
        "POST",
        "/api/v1/setup",
        None,
        Some(json!({
            "username": "owner",
            "display_name": "Store Owner",
            "password": password,
            "trade_name": "Almacen Don Jose",
            "legal_name": "Don Jose SRL",
            "address": "Av. Siempre Viva 742",
            "phone": "+54 11 5555 0100",
            "business_email": "Contacto@Ejemplo.COM",
            "tax_id": "30-70999888-1",
            "document_footer": "  Gracias por su compra  ",
            "bank_name": "Banco Ejemplo",
            "bank_account": "0170099820000001234567",
            "bank_account_holder": "Don Jose SRL",
            "bank_note": "Cuenta operativa",
            "timezone": "America/Argentina/Buenos_Aires",
            "locale": "es"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["user"]["role"], "owner");

    let saved = repository::get(&pool).await.expect("read business profile");
    assert_eq!(saved.trade_name.as_deref(), Some("Almacen Don Jose"));
    assert_eq!(saved.legal_name.as_deref(), Some("Don Jose SRL"));
    assert_eq!(saved.address.as_deref(), Some("Av. Siempre Viva 742"));
    assert_eq!(saved.phone.as_deref(), Some("+54 11 5555 0100"));
    assert_eq!(saved.email.as_deref(), Some("contacto@ejemplo.com"));
    assert_eq!(saved.tax_id.as_deref(), Some("30-70999888-1"));
    assert_eq!(
        saved.document_footer.as_deref(),
        Some("Gracias por su compra")
    );
    assert_eq!(saved.bank_name.as_deref(), Some("Banco Ejemplo"));
    assert_eq!(
        saved.bank_account.as_deref(),
        Some("0170099820000001234567")
    );
    assert_eq!(saved.bank_account_holder.as_deref(), Some("Don Jose SRL"));
    assert_eq!(saved.bank_note.as_deref(), Some("Cuenta operativa"));

    // The persisted footer is served back by the business profile endpoint.
    let owner_cookie = login_cookie(&pool, "owner", &password).await;
    let (status, _, profile) = send(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(profile["document_footer"], "Gracias por su compra");
}

#[sqlx::test]
async fn setup_without_business_fields_keeps_empty_profile_and_settings(pool: PgPool) {
    let password = test_password();
    let (status, _, _) = send(
        app(pool.clone()),
        "POST",
        "/api/v1/setup",
        None,
        Some(json!({
            "username": "owner",
            "display_name": "Store Owner",
            "password": password
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Existing behavior preserved: settings keep their seeded defaults.
    let saved_settings = organox::settings::repository::get(&pool)
        .await
        .expect("read settings");
    assert_eq!(saved_settings.timezone, "UTC");

    let empty = repository::get(&pool).await.expect("read business profile");
    for field in PROFILE_FIELDS {
        let value = match field {
            "trade_name" => &empty.trade_name,
            "legal_name" => &empty.legal_name,
            "address" => &empty.address,
            "phone" => &empty.phone,
            "email" => &empty.email,
            "tax_id" => &empty.tax_id,
            "document_footer" => &empty.document_footer,
            "bank_name" => &empty.bank_name,
            "bank_account" => &empty.bank_account,
            "bank_account_holder" => &empty.bank_account_holder,
            _ => &empty.bank_note,
        };
        assert_eq!(value, &None, "seeded {field} must be None");
    }
}

#[sqlx::test]
async fn concurrent_owner_patches_do_not_revert_each_other(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;

    let (status, _, _) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({
            "trade_name": "Almacen Don Jose",
            "bank_account": "0170099820000001234567"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Two overlapping owner PATCHes touching disjoint fields: the merge in
    // the update transaction must serialize on the singleton row, so the
    // later commit cannot silently revert the earlier one's field.
    let (first, second) = tokio::join!(
        send(
            app(pool.clone()),
            "PATCH",
            "/api/v1/business-profile",
            Some(&owner_cookie),
            Some(json!({ "trade_name": "Almacen Nuevo" })),
        ),
        send(
            app(pool.clone()),
            "PATCH",
            "/api/v1/business-profile",
            Some(&owner_cookie),
            Some(json!({ "bank_account": "0170099820000007654321" })),
        ),
    );
    assert_eq!(first.0, StatusCode::OK, "first concurrent patch");
    assert_eq!(second.0, StatusCode::OK, "second concurrent patch");

    let (status, _, readback) = send(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        readback["trade_name"], "Almacen Nuevo",
        "the trade_name patch must survive the concurrent bank patch: {readback}"
    );
    assert_eq!(
        readback["bank_account"], "0170099820000007654321",
        "the bank_account patch must survive the concurrent trade_name patch: {readback}"
    );
}

/// Two overlapping read-modify-write merges on the singleton row must not
/// revert each other: the second merge blocks on the FOR UPDATE row lock
/// until the first commits, then re-reads the committed row. This is the
/// deterministic detector for the lost-update the service merge relies on
/// `get_for_update` to prevent (the HTTP test above is a pin; its race
/// window is too small to trip reliably).
#[sqlx::test]
async fn overlapping_locked_merges_keep_both_patches(pool: PgPool) {
    let seed = BusinessProfileData {
        trade_name: Some("Almacen Don Jose".into()),
        bank_account: Some("0170099820000001234567".into()),
        ..Default::default()
    };
    repository::replace(&pool, &seed).await.expect("seed");

    // The server-side sleep between locked read and replace guarantees the
    // two merge windows overlap, so the second merge always reads while the
    // first holds the row lock.
    async fn merge(pool: &PgPool, trade: Option<&str>, bank: Option<&str>) {
        let mut tx = pool.begin().await.expect("begin");
        let current = repository::get_for_update(&mut *tx)
            .await
            .expect("locked read");
        sqlx::query("SELECT pg_sleep(0.05)")
            .execute(&mut *tx)
            .await
            .expect("hold the window open");
        let mut merged = BusinessProfileData::from(&current);
        if let Some(value) = trade {
            merged.trade_name = Some(value.to_string());
        }
        if let Some(value) = bank {
            merged.bank_account = Some(value.to_string());
        }
        repository::replace(&mut *tx, &merged)
            .await
            .expect("replace");
        tx.commit().await.expect("commit");
    }

    tokio::join!(
        merge(&pool, Some("Almacen Nuevo"), None),
        merge(&pool, None, Some("0170099820000007654321")),
    );

    let row = repository::get(&pool).await.expect("read");
    assert_eq!(row.trade_name.as_deref(), Some("Almacen Nuevo"));
    assert_eq!(row.bank_account.as_deref(), Some("0170099820000007654321"));
}

/// The merge's row-lock wait is bounded by `lock_timeout`: while another
/// transaction holds the singleton row lock, a PATCH gives up with SQLSTATE
/// 55P03 after PROFILE_LOCK_TIMEOUT instead of waiting unboundedly (the
/// HTTP layer maps that to 409). Once the holder commits, the same PATCH
/// goes through.
#[sqlx::test]
async fn patch_lock_wait_is_bounded_by_lock_timeout(pool: PgPool) {
    // Hold the row lock from a transaction that stays open across the patch.
    let mut holder = pool.begin().await.expect("begin holder");
    repository::get_for_update(&mut *holder)
        .await
        .expect("locked read");

    let patch = || BusinessProfilePatch {
        trade_name: Some(Some("Almacen Nuevo")),
        ..Default::default()
    };

    let started = std::time::Instant::now();
    let timed_out = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        update_business_profile(&pool, Role::Owner, patch()),
    )
    .await
    .expect("the lock wait must be bounded, not hang");
    let elapsed = started.elapsed();

    match timed_out {
        Err(BusinessProfileError::Internal(sqlx::Error::Database(db)))
            if db.code().as_deref() == Some("55P03") => {}
        other => panic!("expected a 55P03 lock-timeout error, got {other:?}"),
    }
    assert!(
        elapsed >= std::time::Duration::from_secs(4),
        "the wait must run to the 5s lock_timeout bound, gave up after {elapsed:?}"
    );

    // The rejected patch left the profile untouched.
    let row = repository::get(&pool).await.expect("read");
    assert_eq!(row.trade_name, None);

    holder.commit().await.expect("commit holder");

    let updated = update_business_profile(&pool, Role::Owner, patch())
        .await
        .expect("the same patch succeeds once the lock is released");
    assert_eq!(updated.trade_name.as_deref(), Some("Almacen Nuevo"));
}

/// While another transaction holds the singleton row lock, an owner PATCH
/// answers 409 after the lock_timeout bound, leaves the stored row
/// untouched, and succeeds once the lock is released.
#[sqlx::test]
async fn http_patch_returns_409_while_the_row_lock_is_held(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;

    let mut holder = pool.begin().await.expect("begin holder");
    repository::get_for_update(&mut *holder)
        .await
        .expect("locked read");

    let started = std::time::Instant::now();
    let (status, content_type, body) = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        send(
            app(pool.clone()),
            "PATCH",
            "/api/v1/business-profile",
            Some(&owner_cookie),
            Some(json!({ "trade_name": "Almacen Nuevo" })),
        ),
    )
    .await
    .expect("the lock wait must be bounded, not hang");
    let elapsed = started.elapsed();

    assert_eq!(status, StatusCode::CONFLICT, "got {status} with {body}");
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(body["title"], "Conflict");
    assert_eq!(body["status"], 409);
    assert_eq!(
        body["detail"], "the business profile is being updated, try again",
        "unexpected problem detail: {body}"
    );
    assert!(
        elapsed >= std::time::Duration::from_secs(4),
        "the HTTP wait must run to the 5s lock_timeout bound, gave up after {elapsed:?}"
    );

    let row = repository::get(&pool).await.expect("read");
    assert_eq!(row.trade_name, None, "the rejected PATCH must not write");

    holder.commit().await.expect("commit holder");

    let (status, _, body) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        Some(json!({ "trade_name": "Almacen Nuevo" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["trade_name"], "Almacen Nuevo");
}

// --- Business logo (`/api/v1/business-profile/logo`) ---------------------

/// Send a request with a raw body and return the raw response bytes plus
/// headers, for the binary logo endpoints.
async fn send_raw(
    app: axum::Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    content_type: Option<&str>,
    body: Vec<u8>,
    if_none_match: Option<&str>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    if let Some(ct) = content_type {
        builder = builder.header(header::CONTENT_TYPE, ct);
    }
    if let Some(etag) = if_none_match {
        builder = builder.header(header::IF_NONE_MATCH, etag);
    }
    let resp = app
        .oneshot(builder.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
}

/// Build a one-field `multipart/form-data` body by hand (no extra dev
/// dependency), returning the body and the `Content-Type` header value.
fn multipart_body(field: &str, part_content_type: &str, data: &[u8]) -> (Vec<u8>, String) {
    let boundary = "organox-test-boundary-42";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"logo.bin\"\r\nContent-Type: {part_content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (body, format!("multipart/form-data; boundary={boundary}"))
}

fn png_bytes(total_len: usize) -> Vec<u8> {
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    bytes.resize(total_len.max(bytes.len()), 0);
    bytes
}

fn jpeg_bytes() -> Vec<u8> {
    let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0];
    bytes.extend_from_slice(&[0u8; 64]);
    bytes
}

async fn upload(
    pool: PgPool,
    cookie: Option<&str>,
    part_content_type: &str,
    data: &[u8],
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let (body, content_type) = multipart_body("logo", part_content_type, data);
    send_raw(
        app(pool),
        "PUT",
        "/api/v1/business-profile/logo",
        cookie,
        Some(&content_type),
        body,
        None,
    )
    .await
}

/// The logo endpoints enforce the split: reads for any authenticated user,
/// writes owner-only, and nothing without a session.
#[sqlx::test]
async fn business_logo_auth_matrix(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let (_, manager_pw) = seed_user_with_password(&pool, "manager", Role::Manager).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;
    let manager_cookie = login_cookie(&pool, "manager", &manager_pw).await;
    let png = png_bytes(128);

    // Unauthenticated: every route answers 401 and stores nothing.
    let (status, _, _) = send_raw(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile/logo",
        None,
        None,
        Vec::new(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "anonymous GET: {status}");
    let (status, _, _) = upload(pool.clone(), None, "image/png", &png).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "anonymous PUT: {status}");

    // Manager: reads are allowed (404 before any upload), writes are 403.
    let (status, _, _) = send_raw(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile/logo",
        Some(&manager_cookie),
        None,
        Vec::new(),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "manager GET empty (no logo stored): {status}"
    );
    let (status, _, _) = upload(pool.clone(), Some(&manager_cookie), "image/png", &png).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "manager PUT: {status}");
    let (status, _, _) = send_raw(
        app(pool.clone()),
        "DELETE",
        "/api/v1/business-profile/logo",
        Some(&manager_cookie),
        None,
        Vec::new(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "manager DELETE: {status}");

    // Nothing was stored by the rejected writes; the owner sees has_logo false.
    let (status, _, body) = send(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["has_logo"], false,
        "rejected writes must store no logo: {body}"
    );
}

/// An owner upload is stored byte-for-byte, served to every authenticated
/// user with the canonical detected type and a strong ETag, and the profile
/// JSON reports `has_logo` without ever carrying the bytes.
#[sqlx::test]
async fn business_logo_upload_then_authenticated_read_with_etag(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let (_, manager_pw) = seed_user_with_password(&pool, "manager", Role::Manager).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;
    let manager_cookie = login_cookie(&pool, "manager", &manager_pw).await;
    let png = png_bytes(256);

    let (status, _, upload_body) =
        upload(pool.clone(), Some(&owner_cookie), "image/png", &png).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "owner PUT: {status}");
    assert!(upload_body.is_empty(), "PUT must answer without a body");

    for (who, cookie) in [("owner", &owner_cookie), ("manager", &manager_cookie)] {
        let (status, headers, bytes) = send_raw(
            app(pool.clone()),
            "GET",
            "/api/v1/business-profile/logo",
            Some(cookie),
            None,
            Vec::new(),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{who} GET: {status}");
        assert_eq!(bytes, png, "{who} GET must return the stored bytes exactly");
        assert_eq!(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("image/png"),
            "{who} GET content type must be the detected canonical type"
        );
        let etag = headers
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .expect("GET must carry an ETag")
            .to_string();
        assert!(
            etag.starts_with('"') && etag.ends_with('"') && etag.len() > 2,
            "strong ETag expected, got {etag}"
        );
        let cache = headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            cache.contains("private"),
            "Cache-Control must be private, got {cache}"
        );

        let (status, _, bytes) = send_raw(
            app(pool.clone()),
            "GET",
            "/api/v1/business-profile/logo",
            Some(cookie),
            None,
            Vec::new(),
            Some(&etag),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::NOT_MODIFIED,
            "{who} conditional GET: {status}"
        );
        assert!(bytes.is_empty(), "304 must not carry a body");
    }

    // The profile JSON gains has_logo and never the image bytes.
    let (status, _, body) = send(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["has_logo"], true,
        "profile must report the stored logo: {body}"
    );
    assert!(
        body.get("logo_data").is_none(),
        "profile JSON must not carry bytes: {body}"
    );
    assert!(
        body.get("logo_content_type").is_none(),
        "profile JSON must not carry the blob type: {body}"
    );
}

/// Empty, oversize, wrong-field and non-raster (SVG/garbage) uploads are
/// rejected with 422 and leave the previously stored logo untouched.
#[sqlx::test]
async fn business_logo_invalid_uploads_leave_stored_logo_unchanged(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;
    let png = png_bytes(128);

    let (status, _, _) = upload(pool.clone(), Some(&owner_cookie), "image/png", &png).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // SVG (script-bearing) even when the part declares an image type.
    let (status, _, _) = upload(
        pool.clone(),
        Some(&owner_cookie),
        "image/svg+xml",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>",
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "SVG upload: {status}"
    );

    // Garbage bytes.
    let (status, _, _) = upload(
        pool.clone(),
        Some(&owner_cookie),
        "image/png",
        b"not an image at all",
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "garbage upload: {status}"
    );

    // Empty file.
    let (status, _, _) = upload(pool.clone(), Some(&owner_cookie), "image/png", b"").await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "empty upload: {status}"
    );

    // One byte over the 512 KiB cap, with a valid PNG signature.
    let oversize = png_bytes(524_289);
    let (status, _, _) = upload(pool.clone(), Some(&owner_cookie), "image/png", &oversize).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "oversize upload: {status}"
    );

    // Wrong multipart field name.
    let (body, content_type) = multipart_body("image", "image/png", &png);
    let (status, _, _) = send_raw(
        app(pool.clone()),
        "PUT",
        "/api/v1/business-profile/logo",
        Some(&owner_cookie),
        Some(&content_type),
        body,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "wrong-field upload: {status}"
    );

    // The original logo survived every rejection, byte-for-byte.
    let (status, headers, bytes) = send_raw(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile/logo",
        Some(&owner_cookie),
        None,
        Vec::new(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        bytes, png,
        "rejected uploads must not replace the stored logo"
    );
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
}

/// Delete clears the stored logo (owner-only, idempotent): afterwards reads
/// answer an empty `204` and the profile reports `has_logo: false`.
#[sqlx::test]
async fn business_logo_delete_clears(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let (_, manager_pw) = seed_user_with_password(&pool, "manager", Role::Manager).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;
    let manager_cookie = login_cookie(&pool, "manager", &manager_pw).await;
    let jpeg = jpeg_bytes();

    let (status, _, _) = upload(pool.clone(), Some(&owner_cookie), "image/jpeg", &jpeg).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // A manager cannot delete it.
    let (status, _, _) = send_raw(
        app(pool.clone()),
        "DELETE",
        "/api/v1/business-profile/logo",
        Some(&manager_cookie),
        None,
        Vec::new(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, bytes) = send_raw(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile/logo",
        Some(&manager_cookie),
        None,
        Vec::new(),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "manager DELETE must not clear the logo"
    );
    assert_eq!(bytes, jpeg);

    let (status, _, _) = send_raw(
        app(pool.clone()),
        "DELETE",
        "/api/v1/business-profile/logo",
        Some(&owner_cookie),
        None,
        Vec::new(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "owner DELETE: {status}");

    let (status, _, _) = send_raw(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile/logo",
        Some(&owner_cookie),
        None,
        Vec::new(),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "GET after delete (no logo stored): {status}"
    );

    // Idempotent: deleting again still answers 204.
    let (status, _, _) = send_raw(
        app(pool.clone()),
        "DELETE",
        "/api/v1/business-profile/logo",
        Some(&owner_cookie),
        None,
        Vec::new(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "second DELETE: {status}");

    let (status, _, body) = send(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile",
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["has_logo"], false,
        "profile must report no logo after delete: {body}"
    );
}

/// Boundary and canonicalization edges: exactly 512 KiB is accepted, a WebP
/// declared as JPEG is stored and served as its detected canonical type, a
/// rejected SVG leaves even `updated_at` untouched, and stale/`*`
/// `If-None-Match` values follow the strong-ETag rules.
#[sqlx::test]
async fn business_logo_boundary_canonical_type_and_rejection_invariants(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &owner_pw).await;

    // Exactly at the 512 KiB cap: accepted (the cap is inclusive).
    let (status, _, _) = upload(
        pool.clone(),
        Some(&cookie),
        "image/png",
        &png_bytes(524_288),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "512 KiB exactly: {status}");

    // WebP bytes declaring image/jpeg: stored/served as detected image/webp.
    let mut webp = b"RIFF".to_vec();
    webp.extend_from_slice(&[0, 0, 0, 0]);
    webp.extend_from_slice(b"WEBP");
    webp.extend_from_slice(&[0u8; 32]);
    let (status, _, _) = upload(pool.clone(), Some(&cookie), "image/jpeg", &webp).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, headers, bytes) = send_raw(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile/logo",
        Some(&cookie),
        None,
        Vec::new(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, webp);
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("image/webp"),
        "the detected canonical type wins over the declared one"
    );

    // SVG lying about its type: 422 and `updated_at` does not move.
    let before = repository::get(&pool).await.expect("read before");
    let (status, _, _) = upload(
        pool.clone(),
        Some(&cookie),
        "image/png",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>",
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let after = repository::get(&pool).await.expect("read after");
    assert_eq!(
        after.updated_at, before.updated_at,
        "a rejected upload must not bump updated_at"
    );

    // Stale ETag: full 200 body. `*`: 304.
    let (status, _, bytes) = send_raw(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile/logo",
        Some(&cookie),
        None,
        Vec::new(),
        Some("\"deadbeefdeadbeef\""),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "stale ETag must serve the body");
    assert_eq!(bytes, webp);
    let (status, _, bytes) = send_raw(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile/logo",
        Some(&cookie),
        None,
        Vec::new(),
        Some("*"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED, "'*' must answer 304");
    assert!(bytes.is_empty());
}

/// Serve-side hardening (review advisory R1-serve-response-hardening): the
/// served `Content-Type` is re-derived from the stored bytes, never echoed
/// from the stored column, and every logo response carries
/// `X-Content-Type-Options: nosniff`. Stored bytes that are not a supported
/// raster image (only reachable by writing the row outside the API) are
/// answered as absent instead of being served.
#[sqlx::test]
async fn business_logo_served_type_is_rederived_with_nosniff(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &owner_pw).await;
    let png = png_bytes(128);

    let (status, _, _) = upload(pool.clone(), Some(&cookie), "image/png", &png).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Poison the stored type column directly, bypassing the upload gate:
    // the response must still be the canonical detected image/png.
    sqlx::query("UPDATE business_profile SET logo_content_type = 'text/html' WHERE id = true")
        .execute(&pool)
        .await
        .expect("poison stored content type");
    let (status, headers, bytes) = send_raw(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile/logo",
        Some(&cookie),
        None,
        Vec::new(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, png);
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("image/png"),
        "served type must be re-derived from the bytes, not echoed from the column"
    );
    assert_eq!(
        headers
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );

    // Poison the bytes themselves (SVG under an image/png label): the row
    // can only reach this state outside the API, and the endpoint must
    // refuse to serve it as an image — answered as absent (empty 204).
    sqlx::query("UPDATE business_profile SET logo_data = $1, logo_content_type = 'image/png' WHERE id = true")
        .bind(b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>".as_slice())
        .execute(&pool)
        .await
        .expect("poison stored bytes");
    let (status, headers, bytes) = send_raw(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile/logo",
        Some(&cookie),
        None,
        Vec::new(),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "non-raster stored bytes must not be served: {status}"
    );
    assert!(bytes.is_empty());
    assert_eq!(
        headers
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
}

/// The `304` logo answer carries the same hardening headers as `200`:
/// `nosniff` plus the current strong `ETag` (advisory R1-serve-response-hardening).
#[sqlx::test]
async fn business_logo_not_modified_carries_nosniff_and_etag(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &owner_pw).await;
    let png = png_bytes(96);

    let (status, _, _) = upload(pool.clone(), Some(&cookie), "image/png", &png).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, headers, _) = send_raw(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile/logo",
        Some(&cookie),
        None,
        Vec::new(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let etag = headers
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .expect("ETag on 200")
        .to_string();

    let (status, headers, bytes) = send_raw(
        app(pool.clone()),
        "GET",
        "/api/v1/business-profile/logo",
        Some(&cookie),
        None,
        Vec::new(),
        Some(&etag),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(bytes.is_empty());
    assert_eq!(
        headers.get(header::ETAG).and_then(|v| v.to_str().ok()),
        Some(etag.as_str())
    );
    assert_eq!(
        headers
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff"),
        "304 must carry nosniff"
    );
}
