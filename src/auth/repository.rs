//! Authentication data access.
//!
//! All auth SQL lives here. Queries use `sqlx` macros so the compiler checks
//! types and column names against the real DB.
//!
//! Inevitable consequence: compilation requires a reachable DB via
//! `DATABASE_URL`, or the `cargo sqlx prepare` cache committed in `.sqlx/`.

use chrono::{DateTime, Utc};
use sqlx::{Executor, PgPool};
use uuid::Uuid;

use super::model::{
    ActorRef, PasswordHash, Role, SESSION_MAX_LIFETIME, SESSION_REFRESH_INTERVAL, SESSION_TTL,
};
use super::token::TokenHash;
use super::validation::{ValidatedDisplayName, ValidatedEmail, ValidatedUsername};

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("the username is already registered")]
    UsernameTaken,

    #[error("the email is already registered")]
    EmailTaken,

    /// Cryptographic failure (hasher unavailable, corrupt hash). This is a bug
    /// or broken dependency, never an invalid credential.
    #[error("cryptographic failure")]
    Crypto,

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

fn map_unique_violation(err: sqlx::Error) -> RepoError {
    if let sqlx::Error::Database(ref db_err) = err {
        match db_err.constraint() {
            Some("users_username_unique") => return RepoError::UsernameTaken,
            Some("users_email_unique") => return RepoError::EmailTaken,
            _ => {}
        }
    }
    RepoError::Database(err)
}

pub struct NewUser<'a> {
    pub username: &'a ValidatedUsername,
    pub display_name: &'a ValidatedDisplayName,
    pub email: Option<&'a ValidatedEmail>,
    pub password_hash: &'a PasswordHash,
    pub role: Role,
}

pub struct FoundUser {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub email: Option<String>,
    pub password_hash: PasswordHash,
    pub role: Role,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub struct FoundSession {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub email: Option<String>,
    pub role: Role,
    pub needs_refresh: bool,
}

/// Public fields of a user, ready for the HTTP DTO.
#[derive(Debug)]
pub struct ListedUser {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub email: Option<String>,
    pub role: Role,
    pub is_active: bool,
}

/// Tri-state profile/status update applied by an owner via `PATCH /users/{id}`.
pub struct UserUpdate<'a> {
    pub display_name: Option<&'a ValidatedDisplayName>,
    /// `None` leaves `email` untouched; `Some(None)` clears it; `Some(Some(e))` sets it.
    pub email: Option<Option<&'a ValidatedEmail>>,
    pub is_active: Option<bool>,
}

/// The id is a UUID v7 generated in the app: time-sortable and unpredictable.
///
/// Accepts any Postgres executor so initial setup can create the first user
/// and its session in a single transaction.
pub async fn create_user<'e, E>(executor: E, new: NewUser<'_>) -> Result<Uuid, RepoError>
where
    E: Executor<'e, Database = sqlx::Postgres>,
{
    let id = Uuid::now_v7();

    sqlx::query!(
        r#"
        INSERT INTO users (id, username, display_name, email, password_hash, role)
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
        id,
        new.username.as_str(),
        new.display_name.as_str(),
        new.email.map(ValidatedEmail::as_str),
        new.password_hash.as_str(),
        new.role as Role,
    )
    .execute(executor)
    .await
    .map_err(map_unique_violation)?;

    Ok(id)
}

/// Returns `true` when at least one user account exists.
pub async fn has_any_user<'e, E>(executor: E) -> Result<bool, RepoError>
where
    E: Executor<'e, Database = sqlx::Postgres>,
{
    let row = sqlx::query!(
        r#"
        SELECT EXISTS (SELECT 1 FROM users) AS "exists!"
        "#
    )
    .fetch_one(executor)
    .await?;

    Ok(row.exists)
}

/// Serialize concurrent first-run setup attempts until the enclosing
/// transaction commits or rolls back.
///
/// Uses `hashtextextended` with seed `2` (following `customer_accounts` = 0
/// and `supplier_accounts` = 1) so the advisory lock namespace stays disjoint.
pub async fn lock_initial_setup(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
) -> Result<(), RepoError> {
    sqlx::query!(
        r#"
        SELECT pg_advisory_xact_lock(hashtextextended('organox:setup', 2))
        "#
    )
    .execute(&mut **tx)
    .await?;

    Ok(())
}

pub async fn find_user_by_username(
    pool: &PgPool,
    username: &ValidatedUsername,
) -> Result<Option<FoundUser>, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT
            id,
            username::text AS "username!",
            display_name,
            email::text AS "email?",
            password_hash,
            role AS "role: Role",
            is_active,
            created_at,
            updated_at
        FROM users
        WHERE username = $1
        "#,
        username.as_str()
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|r| FoundUser {
        id: r.id,
        username: r.username,
        display_name: r.display_name,
        email: r.email,
        password_hash: PasswordHash::from_phc(r.password_hash),
        role: r.role,
        is_active: r.is_active,
        created_at: r.created_at,
        updated_at: r.updated_at,
    }))
}

/// Find a user by id, including the stored hash needed to check a password.
pub async fn find_user_by_id<'e, E>(executor: E, id: Uuid) -> Result<Option<FoundUser>, RepoError>
where
    E: Executor<'e, Database = sqlx::Postgres>,
{
    let row = sqlx::query!(
        r#"
        SELECT
            id,
            username::text AS "username!",
            display_name,
            email::text AS "email?",
            password_hash,
            role AS "role: Role",
            is_active,
            created_at,
            updated_at
        FROM users
        WHERE id = $1
        "#,
        id
    )
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|r| FoundUser {
        id: r.id,
        username: r.username,
        display_name: r.display_name,
        email: r.email,
        password_hash: PasswordHash::from_phc(r.password_hash),
        role: r.role,
        is_active: r.is_active,
        created_at: r.created_at,
        updated_at: r.updated_at,
    }))
}

/// Resolve a user's public `ActorRef` (`id`, `display_name`) for historical
/// document attribution. Deliberately omits `is_active` so deactivated staff
/// remain resolvable on documents they created or completed.
pub async fn find_actor_ref<'e, E>(
    executor: E,
    user_id: Uuid,
) -> Result<Option<ActorRef>, RepoError>
where
    E: Executor<'e, Database = sqlx::Postgres>,
{
    let row = sqlx::query!(
        r#"
        SELECT id, display_name
        FROM users
        WHERE id = $1
        "#,
        user_id
    )
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|r| ActorRef {
        id: r.id,
        display_name: r.display_name,
    }))
}

/// Every user, active first then ordered by username.
pub async fn list_users(pool: &PgPool) -> Result<Vec<ListedUser>, RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            id,
            username::text AS "username!",
            display_name,
            email::text AS "email?",
            role AS "role: Role",
            is_active
        FROM users
        ORDER BY is_active DESC, username ASC
        "#
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| ListedUser {
            id: r.id,
            username: r.username,
            display_name: r.display_name,
            email: r.email,
            role: r.role,
            is_active: r.is_active,
        })
        .collect())
}

/// Lock all active `owner` rows in the current transaction and return how many
/// active owners exist *other* than `exclude_user_id`.
///
/// Serializes concurrent deactivations so two owners cannot deactivate each
/// other simultaneously and brick the single-tenant store.
pub async fn count_other_active_owners_for_update(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    exclude_user_id: Uuid,
) -> Result<usize, RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT id
        FROM users
        WHERE role = 'owner'
          AND is_active
        FOR UPDATE
        "#
    )
    .fetch_all(&mut **tx)
    .await?;

    Ok(rows.into_iter().filter(|r| r.id != exclude_user_id).count())
}

/// Apply a partial profile/status update and return the updated user row.
pub async fn update_user<'e, E>(
    executor: E,
    id: Uuid,
    patch: UserUpdate<'_>,
) -> Result<Option<ListedUser>, RepoError>
where
    E: Executor<'e, Database = sqlx::Postgres>,
{
    let set_email = patch.email.is_some();
    let email_val = patch.email.flatten().map(ValidatedEmail::as_str);

    let row = sqlx::query!(
        r#"
        UPDATE users
        SET display_name = COALESCE($2, display_name),
            email        = CASE WHEN $3 THEN $4 ELSE email END,
            is_active    = COALESCE($5, is_active)
        WHERE id = $1
        RETURNING
            id,
            username::text AS "username!",
            display_name,
            email::text AS "email?",
            role AS "role: Role",
            is_active
        "#,
        id,
        patch.display_name.map(ValidatedDisplayName::as_str),
        set_email,
        email_val,
        patch.is_active,
    )
    .fetch_optional(executor)
    .await
    .map_err(map_unique_violation)?;

    Ok(row.map(|r| ListedUser {
        id: r.id,
        username: r.username,
        display_name: r.display_name,
        email: r.email,
        role: r.role,
        is_active: r.is_active,
    }))
}

/// Replace a password hash, optionally updating display_name/email and
/// ensuring the account is active (used by `create-user --upsert`).
pub async fn upsert_reset_user<'e, E>(
    executor: E,
    id: Uuid,
    hash: &PasswordHash,
    display_name: Option<&ValidatedDisplayName>,
    email: Option<&ValidatedEmail>,
) -> Result<bool, RepoError>
where
    E: Executor<'e, Database = sqlx::Postgres>,
{
    let result = sqlx::query!(
        r#"
        UPDATE users
        SET password_hash = $1,
            display_name  = COALESCE($2, display_name),
            email         = COALESCE($3, email),
            is_active     = true
        WHERE id = $4
        "#,
        hash.as_str(),
        display_name.map(ValidatedDisplayName::as_str),
        email.map(ValidatedEmail::as_str),
        id,
    )
    .execute(executor)
    .await
    .map_err(map_unique_violation)?;

    Ok(result.rows_affected() == 1)
}

/// Replace a password hash. `false` means the user no longer exists.
pub async fn update_password_hash<'e, E>(
    executor: E,
    id: Uuid,
    hash: &PasswordHash,
) -> Result<bool, RepoError>
where
    E: Executor<'e, Database = sqlx::Postgres>,
{
    let result = sqlx::query!(
        r#"
        UPDATE users SET password_hash = $1 WHERE id = $2
        "#,
        hash.as_str(),
        id,
    )
    .execute(executor)
    .await?;

    Ok(result.rows_affected() == 1)
}

/// Revoke every session of a user, optionally sparing one token.
///
/// The caller supplies the executor, normally an open transaction, so the
/// hash change and the revocation commit together. The `user_id` predicate
/// leads so Postgres can use `sessions_user_id_idx`; the same statement serves
/// both rules (keep the caller's session or revoke all of them).
pub async fn delete_sessions_for_user<'e, E>(
    executor: E,
    user_id: Uuid,
    keep_hash: Option<&TokenHash>,
) -> Result<u64, RepoError>
where
    E: Executor<'e, Database = sqlx::Postgres>,
{
    let keep: Option<&[u8]> = keep_hash.map(TokenHash::as_bytes);

    let result = sqlx::query!(
        r#"
        DELETE FROM sessions
        WHERE user_id = $1
          AND ($2::bytea IS NULL OR token_hash <> $2)
        "#,
        user_id,
        keep,
    )
    .execute(executor)
    .await?;

    Ok(result.rows_affected())
}

/// Re-check `is_active` under a `FOR SHARE` row lock inside a session-issuance
/// transaction. `UPDATE users SET is_active = false` acquires `FOR NO KEY UPDATE`,
/// which conflicts with `FOR SHARE` (unlike `FOR KEY SHARE`), serializing login
/// session insertion against concurrent deactivation while still allowing
/// concurrent logins for the same account.
pub async fn is_user_active_for_share<'e, E>(
    executor: E,
    id: Uuid,
) -> Result<Option<bool>, RepoError>
where
    E: Executor<'e, Database = sqlx::Postgres>,
{
    let active = sqlx::query_scalar!(
        r#"
        SELECT is_active
        FROM users
        WHERE id = $1
        FOR SHARE
        "#,
        id,
    )
    .fetch_optional(executor)
    .await?;

    Ok(active)
}

/// Issue a session. `expires_at` is calculated in the DB to avoid depending on
/// the app clock (which may be out of sync with Postgres).
///
/// Accepts any Postgres executor so session rotation can commit in the same
/// transaction as a password change and revocation of previous sessions.
pub async fn create_session<'e, E>(
    executor: E,
    token_hash: &TokenHash,
    user_id: Uuid,
    user_agent: Option<&str>,
) -> Result<DateTime<Utc>, RepoError>
where
    E: Executor<'e, Database = sqlx::Postgres>,
{
    let row = sqlx::query!(
        r#"
        INSERT INTO sessions (token_hash, user_id, user_agent, expires_at)
        VALUES ($1, $2, $3, now() + make_interval(secs => $4))
        RETURNING expires_at
        "#,
        token_hash.as_bytes(),
        user_id,
        user_agent,
        SESSION_TTL.as_secs_f64(),
    )
    .fetch_one(executor)
    .await?;

    Ok(row.expires_at)
}

/// Resolve token → user in one query. `None` covers the three cases where the
/// client must reauthenticate: nonexistent token, expired session, deleted user.
///
/// Also reports `needs_refresh` when sliding the session forward would advance
/// `expires_at` by at least `SESSION_REFRESH_INTERVAL` (or finish advancing it
/// to the 30-day `SESSION_MAX_LIFETIME` cap), so callers only issue an UPDATE
/// and `Set-Cookie` when the browser cookie meaningfully lags the server.
pub async fn find_session_user(
    pool: &PgPool,
    token_hash: &TokenHash,
) -> Result<Option<FoundSession>, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT
            u.id,
            u.username::text AS "username!",
            u.display_name,
            u.email::text AS "email?",
            u.role AS "role: Role",
            (
                LEAST(
                    now() + make_interval(secs => $2),
                    s.created_at + make_interval(secs => $3)
                ) > s.expires_at
                AND (
                    LEAST(
                        now() + make_interval(secs => $2),
                        s.created_at + make_interval(secs => $3)
                    ) >= s.expires_at + make_interval(secs => $4)
                    OR LEAST(
                        now() + make_interval(secs => $2),
                        s.created_at + make_interval(secs => $3)
                    ) = s.created_at + make_interval(secs => $3)
                )
            ) AS "needs_refresh!"
        FROM sessions s
        JOIN users u ON u.id = s.user_id
        WHERE s.token_hash = $1
          AND s.expires_at > now()
          AND u.is_active
        "#,
        token_hash.as_bytes(),
        SESSION_TTL.as_secs_f64(),
        SESSION_MAX_LIFETIME.as_secs_f64(),
        SESSION_REFRESH_INTERVAL.as_secs_f64(),
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|r| FoundSession {
        id: r.id,
        username: r.username,
        display_name: r.display_name,
        email: r.email,
        role: r.role,
        needs_refresh: r.needs_refresh,
    }))
}

/// Extend the session used, respecting the absolute cap from `created_at`:
/// a stolen cookie does not live forever through frequent use.
///
/// Returns the updated `expires_at` so the HTTP layer can re-emit the session
/// cookie with the same deadline. Best-effort: a DB failure is logged and
/// returns `None` without failing the request.
pub async fn touch_session(pool: &PgPool, token_hash: &TokenHash) -> Option<DateTime<Utc>> {
    let result = sqlx::query!(
        r#"
        UPDATE sessions
        SET last_used_at = now(),
            expires_at = LEAST(
                now() + make_interval(secs => $2),
                created_at + make_interval(secs => $3)
            )
        WHERE token_hash = $1
          AND expires_at > now()
        RETURNING expires_at
        "#,
        token_hash.as_bytes(),
        SESSION_TTL.as_secs_f64(),
        SESSION_MAX_LIFETIME.as_secs_f64(),
    )
    .fetch_optional(pool)
    .await;

    match result {
        Ok(row) => row.map(|r| r.expires_at),
        Err(err) => {
            tracing::warn!(error = %err, "could not extend the session");
            None
        }
    }
}

pub async fn delete_session(pool: &PgPool, token_hash: &TokenHash) -> Result<bool, RepoError> {
    let result = sqlx::query!(
        "DELETE FROM sessions WHERE token_hash = $1",
        token_hash.as_bytes()
    )
    .execute(pool)
    .await?;

    Ok(result.rows_affected() > 0)
}

/// Clean up expired sessions. Returns the number deleted.
pub async fn purge_expired_sessions(pool: &PgPool) -> Result<u64, RepoError> {
    let result = sqlx::query!("DELETE FROM sessions WHERE expires_at <= now()")
        .execute(pool)
        .await?;

    Ok(result.rows_affected())
}
