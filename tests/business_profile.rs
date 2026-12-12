//! End-to-end HTTP and repository tests for the owner-only business profile
//! (`/api/v1/business-profile`) and its first-run setup persistence.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use organox::auth::model::Role;
use organox::business_profile::model::BusinessProfileData;
use organox::business_profile::repository;
use organox::business_profile::service::{
    BusinessProfileError, BusinessProfilePatch, update_business_profile,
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

const PROFILE_FIELDS: [&str; 10] = [
    "trade_name",
    "legal_name",
    "address",
    "phone",
    "email",
    "tax_id",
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
    assert_eq!(saved.bank_name.as_deref(), Some("Banco Ejemplo"));
    assert_eq!(
        saved.bank_account.as_deref(),
        Some("0170099820000001234567")
    );
    assert_eq!(saved.bank_account_holder.as_deref(), Some("Don Jose SRL"));
    assert_eq!(saved.bank_note.as_deref(), Some("Cuenta operativa"));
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
