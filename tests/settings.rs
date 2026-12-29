//! End-to-end HTTP and repository tests for general store settings
//! (`/api/v1/settings`) and initial setup timezone/locale persistence.

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use organox::auth::model::Role;
use organox::settings::model::{AppLocale, AppTimeFormat};
use organox::settings::repository;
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

#[sqlx::test]
async fn settings_require_authentication(pool: PgPool) {
    let (status, _, _) = send(app(pool.clone()), "GET", "/api/v1/settings", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, _) = send(
        app(pool),
        "PATCH",
        "/api/v1/settings",
        None,
        Some(json!({ "timezone": "UTC" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn defaults_are_readable_by_owner_and_manager_and_writable_only_by_owner(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let (_, manager_pw) = seed_user_with_password(&pool, "manager", Role::Manager).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;
    let manager_cookie = login_cookie(&pool, "manager", &manager_pw).await;

    // Both owner and manager can read seeded defaults.
    for cookie in [&owner_cookie, &manager_cookie] {
        let (status, _, body) = send(
            app(pool.clone()),
            "GET",
            "/api/v1/settings",
            Some(cookie),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["timezone"], "UTC");
        assert_eq!(body["locale"], "en");
        assert_eq!(body["time_format"], "auto");
        assert_eq!(body["allow_out_of_stock_sales"], false);
        assert!(body["updated_at"].is_string());
    }

    // Manager cannot update settings.
    let (status, content_type, _) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&manager_cookie),
        Some(json!({ "timezone": "America/Argentina/Buenos_Aires" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(content_type.starts_with("application/problem+json"));

    // Owner updates timezone only; locale stays untouched.
    let (status, _, first) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&owner_cookie),
        Some(json!({ "timezone": "America/Argentina/Buenos_Aires" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["timezone"], "America/Argentina/Buenos_Aires");
    assert_eq!(first["locale"], "en");
    assert_eq!(first["time_format"], "auto");

    // Owner updates locale only; timezone stays untouched.
    let (status, _, second) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&owner_cookie),
        Some(json!({ "locale": "es" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second["timezone"], "America/Argentina/Buenos_Aires");
    assert_eq!(second["locale"], "es");
    assert_eq!(second["time_format"], "auto");

    // Owner updates the hour format only; timezone and locale stay untouched.
    let (status, _, third) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&owner_cookie),
        Some(json!({ "time_format": "h23" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(third["timezone"], "America/Argentina/Buenos_Aires");
    assert_eq!(third["locale"], "es");
    assert_eq!(third["time_format"], "h23");
    assert_eq!(third["allow_out_of_stock_sales"], false);

    // Owner updates the out-of-stock sales policy only; everything else stays.
    let (status, _, fourth) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&owner_cookie),
        Some(json!({ "allow_out_of_stock_sales": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fourth["timezone"], "America/Argentina/Buenos_Aires");
    assert_eq!(fourth["locale"], "es");
    assert_eq!(fourth["time_format"], "h23");
    assert_eq!(fourth["allow_out_of_stock_sales"], true);

    // Manager cannot update the policy either.
    let (status, _, _) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&manager_cookie),
        Some(json!({ "allow_out_of_stock_sales": false })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Empty PATCH is a no-op and preserves updated_at.
    let (status, _, noop) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&owner_cookie),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(noop["timezone"], "America/Argentina/Buenos_Aires");
    assert_eq!(noop["locale"], "es");
    assert_eq!(noop["time_format"], "h23");
    assert_eq!(noop["allow_out_of_stock_sales"], true);
    assert_eq!(noop["updated_at"], fourth["updated_at"]);

    // Manager sees the persisted updates on GET.
    let (status, _, readback) = send(
        app(pool),
        "GET",
        "/api/v1/settings",
        Some(&manager_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(readback["timezone"], "America/Argentina/Buenos_Aires");
    assert_eq!(readback["locale"], "es");
    assert_eq!(readback["time_format"], "h23");
    assert_eq!(readback["allow_out_of_stock_sales"], true);
}

#[sqlx::test]
async fn patch_rejects_invalid_timezone_locale_and_time_format_with_422(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;

    for bad_tz in ["", "   ", "Mars/Olympus_Mons", "UTC+99"] {
        let (status, content_type, body) = send(
            app(pool.clone()),
            "PATCH",
            "/api/v1/settings",
            Some(&owner_cookie),
            Some(json!({ "timezone": bad_tz })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad timezone {bad_tz:?} must return 422, got {body}"
        );
        assert!(content_type.starts_with("application/problem+json"));
    }

    for bad_locale in ["", "fr", "pt-BR"] {
        let (status, content_type, body) = send(
            app(pool.clone()),
            "PATCH",
            "/api/v1/settings",
            Some(&owner_cookie),
            Some(json!({ "locale": bad_locale })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad locale {bad_locale:?} must return 422, got {body}"
        );
        assert!(content_type.starts_with("application/problem+json"));
    }

    for bad_format in ["", "   ", "24h", "h24", "am-pm"] {
        let (status, content_type, body) = send(
            app(pool.clone()),
            "PATCH",
            "/api/v1/settings",
            Some(&owner_cookie),
            Some(json!({ "time_format": bad_format })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad time format {bad_format:?} must return 422, got {body}"
        );
        assert!(content_type.starts_with("application/problem+json"));
    }
}

#[sqlx::test]
async fn setup_persists_optional_timezone_and_locale_atomically(pool: PgPool) {
    let password = test_password();

    // Invalid timezone rejects setup with 422 and creates no owner user.
    let (status, content_type, _) = send(
        app(pool.clone()),
        "POST",
        "/api/v1/setup",
        None,
        Some(json!({
            "username": "owner",
            "display_name": "Store Owner",
            "password": password,
            "timezone": "Not/A_Zone",
            "locale": "es"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(content_type.starts_with("application/problem+json"));

    let (status, _, setup_status) =
        send(app(pool.clone()), "GET", "/api/v1/setup/status", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(setup_status["needs_setup"], true);

    // Invalid locale rejects setup with 422 and creates no owner user.
    let (status, _, _) = send(
        app(pool.clone()),
        "POST",
        "/api/v1/setup",
        None,
        Some(json!({
            "username": "owner",
            "display_name": "Store Owner",
            "password": password,
            "timezone": "America/Argentina/Buenos_Aires",
            "locale": "fr"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (_, _, setup_status) =
        send(app(pool.clone()), "GET", "/api/v1/setup/status", None, None).await;
    assert_eq!(setup_status["needs_setup"], true);

    // Valid setup persists owner and settings atomically.
    let (status, _, body) = send(
        app(pool.clone()),
        "POST",
        "/api/v1/setup",
        None,
        Some(json!({
            "username": "owner",
            "display_name": "Store Owner",
            "password": password,
            "timezone": "America/Argentina/Buenos_Aires",
            "locale": "es"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["user"]["role"], "owner");

    let saved = repository::get(&pool).await.expect("read settings");
    assert_eq!(saved.timezone, "America/Argentina/Buenos_Aires");
    assert_eq!(saved.locale, AppLocale::Es);
    // Setup does not offer the hour format; the column keeps its `auto` default.
    assert_eq!(saved.time_format, AppTimeFormat::Auto);
}

#[sqlx::test]
async fn setup_without_timezone_or_locale_keeps_defaults(pool: PgPool) {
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

    let saved = repository::get(&pool).await.expect("read settings");
    assert_eq!(saved.timezone, "UTC");
    assert_eq!(saved.locale, AppLocale::En);
}

#[sqlx::test]
async fn order_supplier_fallback_defaults_updates_and_is_owner_only(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let (_, manager_pw) = seed_user_with_password(&pool, "manager", Role::Manager).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;
    let manager_cookie = login_cookie(&pool, "manager", &manager_pw).await;

    // The seeded default is exposed to every authenticated role through GET.
    for cookie in [&owner_cookie, &manager_cookie] {
        let (status, _, body) = send(
            app(pool.clone()),
            "GET",
            "/api/v1/settings",
            Some(cookie),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["order_supplier_fallback"], "last_supplier");
    }

    // Managers can read but never update the fallback mode.
    let (status, content_type, _) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&manager_cookie),
        Some(json!({ "order_supplier_fallback": "manual" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(content_type.starts_with("application/problem+json"));
    let (_, _, readback) = send(
        app(pool.clone()),
        "GET",
        "/api/v1/settings",
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(readback["order_supplier_fallback"], "last_supplier");

    // Owners can persist each supported mode and every role reads it back.
    for mode in ["lowest_cost", "manual", "last_supplier"] {
        let (status, _, body) = send(
            app(pool.clone()),
            "PATCH",
            "/api/v1/settings",
            Some(&owner_cookie),
            Some(json!({ "order_supplier_fallback": mode })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "mode {mode} must be accepted");
        assert_eq!(body["order_supplier_fallback"], mode);

        let (status, _, readback) = send(
            app(pool.clone()),
            "GET",
            "/api/v1/settings",
            Some(&manager_cookie),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(readback["order_supplier_fallback"], mode);
    }

    // Omitting the field in a partial PATCH leaves it unchanged.
    let (status, _, _) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&owner_cookie),
        Some(json!({ "order_supplier_fallback": "manual" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, body) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&owner_cookie),
        Some(json!({ "timezone": "America/Argentina/Buenos_Aires" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["timezone"], "America/Argentina/Buenos_Aires");
    assert_eq!(body["order_supplier_fallback"], "manual");

    let (status, _, noop) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&owner_cookie),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(noop["order_supplier_fallback"], "manual");
    assert_eq!(noop["updated_at"], body["updated_at"]);
}

#[sqlx::test]
async fn patch_rejects_invalid_order_supplier_fallback_with_422(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;

    let (status, _, baseline) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&owner_cookie),
        Some(json!({ "order_supplier_fallback": "manual" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(baseline["order_supplier_fallback"], "manual");

    for bad in ["", "   ", "cheapest", "last", "lowest", "automatic"] {
        let (status, content_type, body) = send(
            app(pool.clone()),
            "PATCH",
            "/api/v1/settings",
            Some(&owner_cookie),
            Some(json!({ "order_supplier_fallback": bad })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad fallback {bad:?} must return 422, got {body}"
        );
        assert!(content_type.starts_with("application/problem+json"));

        let (status, _, readback) = send(
            app(pool.clone()),
            "GET",
            "/api/v1/settings",
            Some(&owner_cookie),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(readback["order_supplier_fallback"], "manual");
        assert_eq!(readback["updated_at"], baseline["updated_at"]);
    }
}

#[sqlx::test]
async fn unpaid_sale_price_update_defaults_updates_and_is_owner_only(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let (_, manager_pw) = seed_user_with_password(&pool, "manager", Role::Manager).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;
    let manager_cookie = login_cookie(&pool, "manager", &manager_pw).await;

    // Both roles can read the disabled-by-default configuration.
    for cookie in [&owner_cookie, &manager_cookie] {
        let (status, _, body) = send(
            app(pool.clone()),
            "GET",
            "/api/v1/settings",
            Some(cookie),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["unpaid_sale_price_update_enabled"], false);
        assert_eq!(body["unpaid_sale_price_update_timing"], "immediately");
        assert_eq!(body["unpaid_sale_price_update_direction"], "up_only");
        assert_eq!(body["unpaid_sale_price_update_allow_waive"], true);
    }

    // Managers can never update any price-update setting.
    let (status, content_type, _) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&manager_cookie),
        Some(json!({
            "unpaid_sale_price_update_enabled": true,
            "unpaid_sale_price_update_timing": "after_due_date",
            "unpaid_sale_price_update_direction": "both",
            "unpaid_sale_price_update_allow_waive": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(content_type.starts_with("application/problem+json"));

    let (status, _, readback) = send(
        app(pool.clone()),
        "GET",
        "/api/v1/settings",
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(readback["unpaid_sale_price_update_enabled"], false);
    assert_eq!(readback["unpaid_sale_price_update_timing"], "immediately");
    assert_eq!(readback["unpaid_sale_price_update_direction"], "up_only");
    assert_eq!(readback["unpaid_sale_price_update_allow_waive"], true);

    // Partial PATCH of the enabled flag leaves the other price-update fields untouched.
    let (status, _, partial) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&owner_cookie),
        Some(json!({ "unpaid_sale_price_update_enabled": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(partial["unpaid_sale_price_update_enabled"], true);
    assert_eq!(partial["unpaid_sale_price_update_timing"], "immediately");
    assert_eq!(partial["unpaid_sale_price_update_direction"], "up_only");
    assert_eq!(partial["unpaid_sale_price_update_allow_waive"], true);
    assert_eq!(partial["timezone"], "UTC");

    // Every accepted timing and direction is persisted and readable by managers too.
    for timing in ["after_due_date", "immediately"] {
        let (status, _, body) = send(
            app(pool.clone()),
            "PATCH",
            "/api/v1/settings",
            Some(&owner_cookie),
            Some(json!({ "unpaid_sale_price_update_timing": timing })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "timing {timing} must be accepted");
        assert_eq!(body["unpaid_sale_price_update_timing"], timing);
        assert_eq!(body["unpaid_sale_price_update_enabled"], true);
    }

    for direction in ["both", "up_only"] {
        let (status, _, body) = send(
            app(pool.clone()),
            "PATCH",
            "/api/v1/settings",
            Some(&owner_cookie),
            Some(json!({ "unpaid_sale_price_update_direction": direction })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "direction {direction} must be accepted"
        );
        assert_eq!(body["unpaid_sale_price_update_direction"], direction);
        assert_eq!(body["unpaid_sale_price_update_enabled"], true);
    }

    // Full update persists all four fields together without touching unrelated settings.
    let (status, _, full) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&owner_cookie),
        Some(json!({
            "unpaid_sale_price_update_enabled": false,
            "unpaid_sale_price_update_timing": "after_due_date",
            "unpaid_sale_price_update_direction": "both",
            "unpaid_sale_price_update_allow_waive": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(full["unpaid_sale_price_update_enabled"], false);
    assert_eq!(full["unpaid_sale_price_update_timing"], "after_due_date");
    assert_eq!(full["unpaid_sale_price_update_direction"], "both");
    assert_eq!(full["unpaid_sale_price_update_allow_waive"], false);
    assert_eq!(full["timezone"], "UTC");

    // Empty PATCH is a no-op preserving updated_at and the persisted values.
    let (status, _, noop) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&owner_cookie),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(noop["updated_at"], full["updated_at"]);
    assert_eq!(noop["unpaid_sale_price_update_enabled"], false);
    assert_eq!(noop["unpaid_sale_price_update_timing"], "after_due_date");
    assert_eq!(noop["unpaid_sale_price_update_direction"], "both");
    assert_eq!(noop["unpaid_sale_price_update_allow_waive"], false);

    let (status, _, readback) = send(
        app(pool),
        "GET",
        "/api/v1/settings",
        Some(&manager_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(readback["unpaid_sale_price_update_enabled"], false);
    assert_eq!(
        readback["unpaid_sale_price_update_timing"],
        "after_due_date"
    );
    assert_eq!(readback["unpaid_sale_price_update_direction"], "both");
    assert_eq!(readback["unpaid_sale_price_update_allow_waive"], false);
}

#[sqlx::test]
async fn patch_rejects_invalid_unpaid_sale_price_update_enums_with_422(pool: PgPool) {
    let (_, owner_pw) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let owner_cookie = login_cookie(&pool, "owner", &owner_pw).await;

    let (status, _, baseline) = send(
        app(pool.clone()),
        "PATCH",
        "/api/v1/settings",
        Some(&owner_cookie),
        Some(json!({
            "unpaid_sale_price_update_enabled": true,
            "unpaid_sale_price_update_timing": "after_due_date",
            "unpaid_sale_price_update_direction": "both",
            "unpaid_sale_price_update_allow_waive": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    for bad in [
        "",
        "   ",
        "immediate",
        "on_due_date",
        "due_date",
        "after_due",
    ] {
        let (status, content_type, body) = send(
            app(pool.clone()),
            "PATCH",
            "/api/v1/settings",
            Some(&owner_cookie),
            Some(json!({
                "unpaid_sale_price_update_timing": bad,
                "unpaid_sale_price_update_enabled": false
            })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad timing {bad:?} must return 422, got {body}"
        );
        assert!(content_type.starts_with("application/problem+json"));

        let (status, _, readback) = send(
            app(pool.clone()),
            "GET",
            "/api/v1/settings",
            Some(&owner_cookie),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            readback["unpaid_sale_price_update_timing"],
            "after_due_date"
        );
        assert_eq!(readback["unpaid_sale_price_update_enabled"], true);
        assert_eq!(readback["updated_at"], baseline["updated_at"]);
    }

    for bad in ["", "   ", "up", "up-only", "both_ways", "increase_only"] {
        let (status, content_type, body) = send(
            app(pool.clone()),
            "PATCH",
            "/api/v1/settings",
            Some(&owner_cookie),
            Some(json!({
                "unpaid_sale_price_update_direction": bad,
                "unpaid_sale_price_update_allow_waive": true
            })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad direction {bad:?} must return 422, got {body}"
        );
        assert!(content_type.starts_with("application/problem+json"));

        let (status, _, readback) = send(
            app(pool.clone()),
            "GET",
            "/api/v1/settings",
            Some(&owner_cookie),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(readback["unpaid_sale_price_update_direction"], "both");
        assert_eq!(readback["unpaid_sale_price_update_allow_waive"], false);
        assert_eq!(readback["updated_at"], baseline["updated_at"]);
    }
}

#[sqlx::test]
async fn business_today_reflects_configured_timezone(pool: PgPool) {
    // Pacific/Kiritimati (UTC+14) and Pacific/Niue (UTC-11) are 25 hours apart,
    // so their local calendar dates always differ by at least 1 day.
    repository::update(&pool, Some("Pacific/Kiritimati"), None, None, None)
        .await
        .expect("set Kiritimati");
    let east_today = repository::business_today(&pool)
        .await
        .expect("business_today east");

    repository::update(&pool, Some("Pacific/Niue"), None, None, None)
        .await
        .expect("set Niue");
    let west_today = repository::business_today(&pool)
        .await
        .expect("business_today west");

    let diff_days = (east_today - west_today).num_days();
    assert!(
        (1..=2).contains(&diff_days),
        "expected Pacific/Kiritimati ({east_today}) to be 1-2 days ahead of Pacific/Niue ({west_today}), got diff={diff_days}"
    );
}
