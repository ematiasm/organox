//! Shared scaffolding for the integration-test crates: a generated password,
//! the default app router, and direct user seeding.

// Each integration crate compiles this module on its own and uses only a
// subset of the helpers; dead-code analysis is per crate, so the unused rest
// would fail `cargo clippy --all-targets -- -D warnings`.
#![allow(dead_code)]

use organox::AppState;
use organox::auth::model::Role;
use organox::auth::repository::{self, NewUser};
use organox::auth::{password, validation};
use organox::routes::router;
use sqlx::PgPool;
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
