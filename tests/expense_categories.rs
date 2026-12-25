//! Expense categories API integration tests (S2, S7).
//!
//! Covers authentication, seeded defaults, deterministic ordering, strict name
//! validation, case-insensitive uniqueness, deactivate/reactivate lifecycle,
//! and owner-only RBAC.

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use common::{app, seed_user_with_password};
use organox::auth::model::Role;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const SEEDED_SORTED: &[&str] = &[
    "Freight & Shipping",
    "Maintenance",
    "Miscellaneous",
    "Rent",
    "Supplies",
    "Taxes & Fees",
    "Utilities",
];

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
    resp.headers()
        .get(header::SET_COOKIE)
        .expect("Set-Cookie header")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

async fn send(
    pool: &PgPool,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, String, Value) {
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
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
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

async fn owner_and_manager(pool: &PgPool) -> (String, String) {
    let (_, owner_pw) = seed_user_with_password(pool, "owner", Role::Owner).await;
    let (_, manager_pw) = seed_user_with_password(pool, "manager", Role::Manager).await;
    let owner = login_cookie(pool, "owner", &owner_pw).await;
    let manager = login_cookie(pool, "manager", &manager_pw).await;
    (owner, manager)
}

async fn category_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM expense_categories")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn expense_category_endpoints_require_a_session(pool: PgPool) {
    for (method, uri, body) in [
        ("GET", "/api/v1/expense-categories", None),
        (
            "POST",
            "/api/v1/expense-categories",
            Some(json!({ "name": "New" })),
        ),
        (
            "PATCH",
            "/api/v1/expense-categories/00000000-0000-4000-8000-000000000101",
            Some(json!({ "name": "Renamed" })),
        ),
    ] {
        let (status, content_type, _) = send(&pool, method, uri, None, body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
        assert!(
            content_type.starts_with("application/problem+json"),
            "{method} {uri}: {content_type}"
        );
    }
}

#[sqlx::test]
async fn seeded_categories_are_listed_in_deterministic_order_for_owner_and_manager(pool: PgPool) {
    let (owner, manager) = owner_and_manager(&pool).await;

    for cookie in [&owner, &manager] {
        let (status, _, body) = send(
            &pool,
            "GET",
            "/api/v1/expense-categories",
            Some(cookie),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let items = body["items"].as_array().expect("items array");
        let names: Vec<&str> = items
            .iter()
            .map(|item| item["name"].as_str().expect("name"))
            .collect();
        assert_eq!(names, SEEDED_SORTED);
        for item in items {
            assert_eq!(item["is_active"], true);
            assert!(item["id"].is_string());
            assert!(item["created_at"].is_string());
            assert!(item["updated_at"].is_string());
        }
    }
}

#[sqlx::test]
async fn owner_creates_category_with_trimmed_name_and_duplicates_conflict(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let before = category_count(&pool).await;

    let (status, _, created) = send(
        &pool,
        "POST",
        "/api/v1/expense-categories",
        Some(&owner),
        Some(json!({ "name": "  Office Supplies  " })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["name"], "Office Supplies");
    assert_eq!(created["is_active"], true);
    let id = created["id"].as_str().expect("created id").to_string();

    let stored: String = sqlx::query_scalar("SELECT name FROM expense_categories WHERE id = $1")
        .bind(Uuid::parse_str(&id).unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored, "Office Supplies");

    let (status, _, list) = send(
        &pool,
        "GET",
        "/api/v1/expense-categories",
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["name"] == "Office Supplies")
    );

    // Duplicate case-insensitively with surrounding spaces/tabs.
    let (status, content_type, problem) = send(
        &pool,
        "POST",
        "/api/v1/expense-categories",
        Some(&owner),
        Some(json!({ "name": "\toffice supplies  " })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(content_type.starts_with("application/problem+json"));
    assert!(
        problem["detail"]
            .as_str()
            .is_some_and(|detail| !detail.trim().is_empty())
    );
    assert_eq!(category_count(&pool).await, before + 1);

    // "Line\nBreak" and Unicode format characters (R3-001) are rejected.
    let long = "x".repeat(201);
    for invalid in [
        "   ".to_string(),
        "\t\t".to_string(),
        "\n".to_string(),
        "Line\nBreak".to_string(),
        "Bell\u{0007}Name".to_string(),
        "Zero\u{200B}Width".to_string(),
        "Bom\u{FEFF}Name".to_string(),
        "Bidi\u{200E}Name".to_string(),
        "Override\u{202E}Name".to_string(),
        "Joiner\u{2060}Name".to_string(),
        "Soft\u{00AD}Hyphen".to_string(),
        long,
    ] {
        let (status, content_type, _) = send(
            &pool,
            "POST",
            "/api/v1/expense-categories",
            Some(&owner),
            Some(json!({ "name": invalid })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid name should be rejected: {invalid:?}"
        );
        assert!(content_type.starts_with("application/problem+json"));
    }
    assert_eq!(category_count(&pool).await, before + 1);
}

#[sqlx::test]
async fn owner_renames_deactivates_and_reactivates_category(pool: PgPool) {
    let (owner, _) = owner_and_manager(&pool).await;
    let utilities = "00000000-0000-4000-8000-000000000101";

    let (status, _, renamed) = send(
        &pool,
        "PATCH",
        &format!("/api/v1/expense-categories/{utilities}"),
        Some(&owner),
        Some(json!({ "name": "  Power & Water  " })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(renamed["name"], "Power & Water");
    assert_eq!(renamed["is_active"], true);
    assert_eq!(renamed["id"], utilities);

    let (status, _, deactivated) = send(
        &pool,
        "PATCH",
        &format!("/api/v1/expense-categories/{utilities}"),
        Some(&owner),
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deactivated["is_active"], false);

    let (_, _, active_list) = send(
        &pool,
        "GET",
        "/api/v1/expense-categories",
        Some(&owner),
        None,
    )
    .await;
    assert!(
        !active_list["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == utilities),
        "default list must hide inactive categories"
    );

    let (_, _, all_list) = send(
        &pool,
        "GET",
        "/api/v1/expense-categories?include_inactive=true",
        Some(&owner),
        None,
    )
    .await;
    let inactive_item = all_list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == utilities)
        .expect("include_inactive must return inactive category");
    assert_eq!(inactive_item["is_active"], false);

    let (status, _, reactivated) = send(
        &pool,
        "PATCH",
        &format!("/api/v1/expense-categories/{utilities}"),
        Some(&owner),
        Some(json!({ "is_active": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reactivated["is_active"], true);

    // Renaming to an existing category name is a conflict.
    let (status, _, _) = send(
        &pool,
        "PATCH",
        &format!("/api/v1/expense-categories/{utilities}"),
        Some(&owner),
        Some(json!({ "name": " rent " })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Invalid rename leaves the stored name unchanged.
    for invalid in ["   ".to_string(), "\t\n".to_string(), "x".repeat(201)] {
        let (status, _, _) = send(
            &pool,
            "PATCH",
            &format!("/api/v1/expense-categories/{utilities}"),
            Some(&owner),
            Some(json!({ "name": invalid })),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let stored: String = sqlx::query_scalar("SELECT name FROM expense_categories WHERE id = $1")
        .bind(Uuid::parse_str(utilities).unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored, "Power & Water");

    // Empty patch is invalid.
    let (status, content_type, _) = send(
        &pool,
        "PATCH",
        &format!("/api/v1/expense-categories/{utilities}"),
        Some(&owner),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(content_type.starts_with("application/problem+json"));

    // Unknown category is 404.
    let unknown = Uuid::now_v7();
    let (status, _, _) = send(
        &pool,
        "PATCH",
        &format!("/api/v1/expense-categories/{unknown}"),
        Some(&owner),
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn manager_can_list_but_cannot_manage_expense_categories(pool: PgPool) {
    let (owner, manager) = owner_and_manager(&pool).await;
    let before = category_count(&pool).await;
    let utilities = "00000000-0000-4000-8000-000000000101";

    for uri in ["/api/v1/expense-categories"] {
        let (status, _, body) = send(&pool, "GET", uri, Some(&manager), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["items"].as_array().unwrap().len(), 7);
    }

    // R1-001: the management listing (include_inactive=true) is owner-only.
    let (status, content_type, _) = send(
        &pool,
        "GET",
        "/api/v1/expense-categories?include_inactive=true",
        Some(&manager),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(content_type.starts_with("application/problem+json"));

    let (status, _, body) = send(
        &pool,
        "GET",
        "/api/v1/expense-categories?include_inactive=true",
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 7);

    let (status, content_type, _) = send(
        &pool,
        "POST",
        "/api/v1/expense-categories",
        Some(&manager),
        Some(json!({ "name": "Manager Category" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(content_type.starts_with("application/problem+json"));
    assert_eq!(category_count(&pool).await, before);

    let (status, content_type, _) = send(
        &pool,
        "PATCH",
        &format!("/api/v1/expense-categories/{utilities}"),
        Some(&manager),
        Some(json!({ "name": "Manager Rename", "is_active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(content_type.starts_with("application/problem+json"));

    let stored: (String, bool) =
        sqlx::query_as("SELECT name, is_active FROM expense_categories WHERE id = $1")
            .bind(Uuid::parse_str(utilities).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored, ("Utilities".to_string(), true));
}
