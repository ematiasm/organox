//! Shared scaffolding for the integration-test crates: a generated password,
//! the default app router, and direct user seeding.

// Each integration crate compiles this module on its own and uses only a
// subset of the helpers; dead-code analysis is per crate, so the unused rest
// would fail `cargo clippy --all-targets -- -D warnings`.
#![allow(dead_code)]

use axum::body::Body;
use axum::http::{Request, StatusCode};
use organox::AppState;
use organox::auth::model::Role;
use organox::auth::repository::{self, NewUser};
use organox::auth::{password, validation};
use organox::routes::router;
use organox::stock_adjustments::model::{
    StockAdjustmentDirection, StockAdjustmentItemInput, StockAdjustmentReason,
};
use organox::stock_adjustments::service as stock_adjustments;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

/// A valid-shaped Argon2 hash used only by direct-SQL fixtures that need a
/// `users` row for an actor foreign key and never log in with that account.
const DB_FIXTURE_PASSWORD_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHQ$c29tZWhhc2g";

/// Inserts a minimal user row directly and returns its ID.
///
/// Database-level tests need a real `users(id)` target for actor columns but
/// do not exercise authentication; hashing a password or going through the
/// auth repository would only slow them down. The username carries the row
/// UUID so repeated calls in one test never collide.
pub async fn seed_actor(pool: &PgPool, label: &str) -> Uuid {
    let id = Uuid::now_v7();
    let username = format!("{label}-{id}");
    sqlx::query(
        "INSERT INTO users (id, username, display_name, password_hash, role)
         VALUES ($1, $2, $3, $4, 'owner')",
    )
    .bind(id)
    .bind(username)
    .bind(label)
    .bind(DB_FIXTURE_PASSWORD_HASH)
    .execute(pool)
    .await
    .expect("seed actor user");
    id
}

/// A password generated per test run, so no credential is written down.
///
/// Not a literal on purpose: `rust/hard-coded-cryptographic-value` flags any
/// fixed value used as a credential, and it is right to — the habit is what
/// leaks into production code. The rest of the repo already carries open
/// instances of that alert; this helper does not add to the pile.
pub fn test_password() -> String {
    format!("pw-{}", Uuid::new_v4())
}

pub fn app(pool: PgPool) -> axum::Router {
    router(AppState::new(pool, false))
}

/// Creates a user and returns both its ID and the generated password, so an
/// HTTP test can log in with the same value.
pub async fn seed_user_with_password(pool: &PgPool, username: &str, role: Role) -> (Uuid, String) {
    let password = test_password();
    let username = validation::ValidatedUsername::parse(username).expect("username");
    let display_name =
        validation::ValidatedDisplayName::parse(username.as_str()).expect("display_name");
    let hash = password::hash(&password).expect("hash");
    let id = repository::create_user(
        pool,
        NewUser {
            username: &username,
            display_name: &display_name,
            email: None,
            password_hash: &hash,
            role,
        },
    )
    .await
    .expect("user");
    (id, password)
}

/// Seeds stock through a real `stock_adjustments` count-correction document.
///
/// Sourceless manual stock movements are retired, so fixtures use documents.
pub async fn seed_stock(pool: &PgPool, actor: Uuid, product_id: Uuid, quantity: Decimal) -> Uuid {
    let items = [StockAdjustmentItemInput {
        product_id,
        direction: StockAdjustmentDirection::In,
        quantity,
        note: None,
    }];
    stock_adjustments::create(
        pool,
        stock_adjustments::CreateStockAdjustmentInput {
            actor_id: actor,
            reason: StockAdjustmentReason::CountCorrection,
            note: "Test fixture stock",
            items: &items,
            idempotency_key: None,
        },
    )
    .await
    .expect("seed stock adjustment")
    .detail
    .summary
    .id
}

/// HTTP twin of [`seed_stock`] for tests that already have a session cookie.
pub async fn seed_stock_http(
    router: &axum::Router,
    cookie: &str,
    product_id: Uuid,
    quantity: &str,
) -> Uuid {
    post_stock_adjustment_http(
        router,
        cookie,
        "count_correction",
        "in",
        product_id,
        quantity,
        "Test fixture stock",
    )
    .await
}

/// Seeds a loss document to remove stock through the real HTTP API.
pub async fn seed_loss_http(
    router: &axum::Router,
    cookie: &str,
    product_id: Uuid,
    quantity: &str,
    note: &str,
) -> Uuid {
    post_stock_adjustment_http(router, cookie, "loss", "out", product_id, quantity, note).await
}

async fn post_stock_adjustment_http(
    router: &axum::Router,
    cookie: &str,
    reason: &str,
    direction: &str,
    product_id: Uuid,
    quantity: &str,
    note: &str,
) -> Uuid {
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/stock-adjustments")
        .header("cookie", cookie)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "reason": reason,
                "note": note,
                "items": [{
                    "product_id": product_id,
                    "direction": direction,
                    "quantity": quantity,
                }]
            })
            .to_string(),
        ))
        .unwrap();
    let response = router.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    assert_eq!(
        status,
        StatusCode::CREATED,
        "seed stock adjustment failed: {body}"
    );
    Uuid::parse_str(body["id"].as_str().expect("stock adjustment id")).expect("uuid")
}
