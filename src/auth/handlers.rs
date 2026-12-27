//! Authentication HTTP handlers.
//!
//! Limited responsibility: translate HTTP ↔ use cases. No SQL, business rules,
//! or authorization decisions (those live in the service and extractors).

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tower_cookies::Cookies;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::AppState;
use crate::auth::extract::{AuthUser, removal_cookie, session_cookie};
use crate::auth::model::Role;
use crate::auth::service::{self, AuthError, LoginOutcome};
use crate::error::AppError;
use crate::extract::{AppJson, AppPath};

pub fn router(state: AppState) -> Router<AppState> {
    router_with_body_limit(state, crate::routes::AUTH_BODY_LIMIT_BYTES)
}

pub fn router_with_body_limit(state: AppState, body_limit_bytes: usize) -> Router<AppState> {
    use axum::middleware::from_fn_with_state;
    use axum::routing::{get, patch, post, put};
    use tower_http::limit::RequestBodyLimitLayer;

    // Apply the IP limit ONLY to credential-checking and unauthenticated
    // account-creation routes (`login`, `password`, `setup`). Applying it to
    // the entire API would penalize a legitimate polling frontend and add
    // nothing against brute force.
    let guarded_auth = Router::new()
        .route("/setup", post(setup))
        .route("/auth/login", post(login))
        .route("/auth/password", post(change_password))
        .route_layer(from_fn_with_state(
            state.clone(),
            crate::ratelimit::middleware::limit_by_ip,
        ));

    Router::new()
        .merge(guarded_auth)
        .route("/setup/status", get(setup_status))
        .route("/auth/logout", post(logout))
        .route("/auth/me", axum::routing::get(me))
        .route("/users", get(list_users).post(create_user))
        .route("/users/{id}", patch(update_user))
        .route("/users/{id}/password", put(reset_password))
        // Auth payloads carry at most a user profile and two bounded passwords, so
        // cap them well below the global router limit before JSON buffering.
        .route_layer(RequestBodyLimitLayer::new(body_limit_bytes))
}

// --- DTOs ---------------------------------------------------------------
//
// Never serialize the domain struct. These types are the HTTP contract.

#[derive(Serialize, ToSchema)]
pub struct SetupStatusResponse {
    pub needs_setup: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct SetupRequest {
    #[schema(example = "owner")]
    pub username: String,
    #[schema(example = "Store Owner")]
    pub display_name: String,
    #[serde(default)]
    #[schema(example = "owner@example.com")]
    pub email: Option<String>,
    pub password: String,
    /// Optional initial IANA business timezone (defaults to `UTC` when omitted).
    #[serde(default)]
    #[schema(example = "America/Argentina/Buenos_Aires")]
    pub timezone: Option<String>,
    /// Optional initial default store UI locale (`en` or `es`, defaults to `en` when omitted).
    #[serde(default)]
    #[schema(value_type = Option<crate::settings::model::AppLocale>, example = "es")]
    pub locale: Option<String>,
    /// Optional initial business profile fields, stored atomically with the
    /// first owner. Every field is optional and blank means absent.
    #[serde(default)]
    #[schema(example = "Almacen Don Jose")]
    pub trade_name: Option<String>,
    #[serde(default)]
    #[schema(example = "Don Jose SRL")]
    pub legal_name: Option<String>,
    #[serde(default)]
    #[schema(example = "Av. Siempre Viva 742")]
    pub address: Option<String>,
    #[serde(default)]
    #[schema(example = "+54 11 5555 0100")]
    pub phone: Option<String>,
    #[serde(default)]
    #[schema(example = "contacto@ejemplo.com")]
    pub business_email: Option<String>,
    #[serde(default)]
    #[schema(example = "30-70999888-1")]
    pub tax_id: Option<String>,
    #[serde(default)]
    #[schema(example = "Gracias por su compra")]
    pub document_footer: Option<String>,
    #[serde(default)]
    #[schema(example = "Banco Ejemplo")]
    pub bank_name: Option<String>,
    #[serde(default)]
    pub bank_account: Option<String>,
    #[serde(default)]
    #[schema(example = "Don Jose SRL")]
    pub bank_account_holder: Option<String>,
    #[serde(default)]
    pub bank_note: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct LoginRequest {
    #[schema(example = "owner")]
    pub username: String,
    pub password: String,
}

#[derive(Serialize, ToSchema)]
pub struct UserResponse {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub email: Option<String>,
    pub role: Role,
    pub is_active: bool,
}

#[derive(Serialize, ToSchema)]
pub struct LoginResponse {
    pub user: UserResponse,
    pub expires_at: DateTime<Utc>,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateUserRequest {
    #[schema(example = "jperez")]
    pub username: String,
    #[schema(example = "Juan Perez")]
    pub display_name: String,
    #[serde(default)]
    #[schema(example = "juan@example.com")]
    pub email: Option<String>,
    pub password: String,
    pub role: Role,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateUserRequest {
    #[schema(example = "Juan Perez")]
    pub display_name: Option<String>,
    /// Optional staff email: absent leaves it untouched, `null` or empty string
    /// clears it, a non-empty string sets it.
    #[serde(default, deserialize_with = "crate::http::present_option")]
    #[schema(value_type = Option<String>, example = "juan@example.com")]
    pub email: Option<Option<String>>,
    pub is_active: Option<bool>,
}

#[derive(Serialize, ToSchema)]
pub struct CreateUserResponse {
    pub id: Uuid,
}

#[derive(Deserialize, ToSchema)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Deserialize, ToSchema)]
pub struct ResetPasswordRequest {
    pub new_password: String,
}

// --- Handlers -----------------------------------------------------------

fn request_user_agent(headers: &HeaderMap) -> Option<&str> {
    let agent = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())?;
    // The session table does not grow on the client's schedule.
    Some(crate::text::truncate_chars(
        agent,
        crate::text::MAX_USER_AGENT_LEN,
    ))
}

/// Report whether the installation still needs its initial `owner` account.
#[utoipa::path(
    get,
    operation_id = "setup_status",
    path = "/api/v1/setup/status",
    tag = "auth",
    responses(
        (status = 200, description = "Whether initial setup is required", body = SetupStatusResponse),
    )
)]
async fn setup_status(
    State(state): State<AppState>,
) -> Result<Json<SetupStatusResponse>, AppError> {
    let needs_setup = service::needs_setup(&state.pool).await?;
    Ok(Json(SetupStatusResponse { needs_setup }))
}

/// Create the initial `owner` account on an empty database and start a session.
///
/// Fails with `409 Conflict` as soon as any user exists.
#[utoipa::path(
    post,
    operation_id = "setup_initial_owner",
    path = "/api/v1/setup",
    tag = "auth",
    request_body = SetupRequest,
    responses(
        (status = 201, description = "Initial owner created and session started", body = LoginResponse,
         headers(("Set-Cookie", description = "session=<token>; HttpOnly; SameSite=Strict"))),
        (status = 409, description = "Initial setup has already been completed", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid email, password, timezone, locale, or business profile", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 429, description = "Too many requests from this IP", body = crate::openapi::Problem,
         content_type = "application/problem+json",
         headers(("Retry-After", description = "Seconds until retry"))),
    )
)]
async fn setup(
    State(state): State<AppState>,
    cookies: Cookies,
    headers: HeaderMap,
    AppJson(body): AppJson<SetupRequest>,
) -> Result<(StatusCode, Json<LoginResponse>), AppError> {
    let user_agent = request_user_agent(&headers);
    let (user, session) = service::setup_initial_owner(
        &state.pool,
        &body.username,
        &body.display_name,
        body.email.as_deref(),
        &body.password,
        user_agent,
        body.timezone.as_deref(),
        body.locale.as_deref(),
        crate::business_profile::service::BusinessProfileInput {
            trade_name: body.trade_name.as_deref(),
            legal_name: body.legal_name.as_deref(),
            address: body.address.as_deref(),
            phone: body.phone.as_deref(),
            email: body.business_email.as_deref(),
            tax_id: body.tax_id.as_deref(),
            document_footer: body.document_footer.as_deref(),
            bank_name: body.bank_name.as_deref(),
            bank_account: body.bank_account.as_deref(),
            bank_account_holder: body.bank_account_holder.as_deref(),
            bank_note: body.bank_note.as_deref(),
        },
    )
    .await?;

    cookies.add(session_cookie(
        session.token.as_str().to_string(),
        session.expires_at,
        state.cookie_secure,
    ));

    Ok((
        StatusCode::CREATED,
        Json(LoginResponse {
            user: UserResponse {
                id: user.id,
                username: user.username,
                display_name: user.display_name,
                email: user.email,
                role: user.role,
                is_active: user.is_active,
            },
            expires_at: session.expires_at,
        }),
    ))
}

/// Log in.
///
/// Returns the `session` cookie (HttpOnly, SameSite=Strict) and the user.
///
/// `429` means the account is locked after failed attempts; includes
/// `Retry-After` with the remaining seconds.
#[utoipa::path(
    post,
    operation_id = "auth_login",
    path = "/api/v1/auth/login",
    tag = "auth",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Session started", body = LoginResponse,
         headers(("Set-Cookie", description = "session=<token>; HttpOnly; SameSite=Strict"))),
        (status = 401, description = "Invalid credentials", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 429, description = "Account locked after failed attempts", body = crate::openapi::Problem,
         content_type = "application/problem+json",
         headers(("Retry-After", description = "Seconds until retry"))),
    )
)]
async fn login(
    State(state): State<AppState>,
    cookies: Cookies,
    headers: HeaderMap,
    AppJson(body): AppJson<LoginRequest>,
) -> Result<Response, AppError> {
    let user_agent = request_user_agent(&headers);

    match service::login(
        &state.pool,
        &state.account_limiter,
        &body.username,
        &body.password,
        user_agent,
    )
    .await?
    {
        LoginOutcome::InvalidCredentials => Err(AppError::Unauthorized),
        LoginOutcome::Locked { until } => {
            // Compute the remaining seconds and report them via `Retry-After`.
            // Without this the client cannot know whether to wait 2 seconds or 2 days.
            let secs = (until - chrono::Utc::now()).num_seconds().max(1) as u64;
            tracing::warn!(
                username = %body.username,
                retry_after_secs = secs,
                "login locked due to failed attempts"
            );
            Err(AppError::TooManyRequests {
                retry_after_secs: secs,
            })
        }
        LoginOutcome::Authenticated { user, session } => {
            cookies.add(session_cookie(
                session.token.as_str().to_string(),
                session.expires_at,
                state.cookie_secure,
            ));

            Ok(Json(LoginResponse {
                user: UserResponse {
                    id: user.id,
                    username: user.username,
                    display_name: user.display_name,
                    email: user.email,
                    role: user.role,
                    is_active: user.is_active,
                },
                expires_at: session.expires_at,
            })
            .into_response())
        }
    }
}

/// End the session on the server, not just the client.
#[utoipa::path(
    post,
    operation_id = "auth_logout",
    path = "/api/v1/auth/logout",
    tag = "auth",
    responses(
        (status = 204, description = "Session deleted"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn logout(
    State(state): State<AppState>,
    user: AuthUser,
    cookies: Cookies,
) -> Result<StatusCode, AppError> {
    // Delete the session from the DB, not just the cookie: if the cookie was
    // stolen, the token stops working on the next request.
    service::logout_by_hash(&state.pool, user.token_hash()).await?;
    cookies.remove(removal_cookie(state.cookie_secure));

    Ok(StatusCode::NO_CONTENT)
}

/// Authenticated user in the current request.
#[utoipa::path(
    get,
    operation_id = "auth_me",
    path = "/api/v1/auth/me",
    tag = "auth",
    responses(
        (status = 200, description = "Current user", body = UserResponse),
        (status = 401, description = "No session or expired session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn me(user: AuthUser) -> Json<UserResponse> {
    Json(UserResponse {
        id: user.id(),
        username: user.username().to_string(),
        display_name: user.display_name().to_string(),
        email: user.email().map(str::to_string),
        role: user.role(),
        is_active: true,
    })
}

/// List every user (active first, then ordered by username). Only `owner`.
#[utoipa::path(
    get,
    operation_id = "auth_list_users",
    path = "/api/v1/users",
    tag = "auth",
    responses(
        (status = 200, description = "Users ordered by status and username", body = Vec<UserResponse>),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Role does not permit managing users", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_users(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<Vec<UserResponse>>, AppError> {
    // Same authorization rule as user creation, before reading the users.
    user.require_user_management()?;

    let users = service::list_users(&state.pool, user.role()).await?;

    Ok(Json(
        users
            .into_iter()
            .map(|found| UserResponse {
                id: found.id,
                username: found.username,
                display_name: found.display_name,
                email: found.email,
                role: found.role,
                is_active: found.is_active,
            })
            .collect(),
    ))
}

/// Create a user. Only `owner`.
#[utoipa::path(
    post,
    operation_id = "auth_create_user",
    path = "/api/v1/users",
    tag = "auth",
    request_body = CreateUserRequest,
    responses(
        (status = 201, description = "User created", body = CreateUserResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Role does not permit managing users", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Username or email is already registered", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid input (username, display name, email, or password)", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn create_user(
    State(state): State<AppState>,
    user: AuthUser,
    AppJson(body): AppJson<CreateUserRequest>,
) -> Result<(StatusCode, Json<CreateUserResponse>), AppError> {
    // 403 before touching the DB or spending an argon2 hash.
    user.require_user_management()?;

    let id = service::create_user(
        &state.pool,
        user.role(),
        &body.username,
        &body.display_name,
        body.email.as_deref(),
        &body.password,
        body.role,
    )
    .await?;

    Ok((StatusCode::CREATED, Json(CreateUserResponse { id })))
}

/// Update a user's display name, optional email, or active status. Only `owner`.
///
/// Deactivating a user revokes all of their sessions atomically and rejects
/// self-deactivation or deactivating the last active `owner`.
#[utoipa::path(
    patch,
    operation_id = "auth_update_user",
    path = "/api/v1/users/{id}",
    tag = "auth",
    request_body = UpdateUserRequest,
    params(("id" = Uuid, Path, description = "Target user id")),
    responses(
        (status = 200, description = "User updated", body = UserResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Role does not permit managing users", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "User not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Email taken, self-deactivation, or last active owner", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid display name or email", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn update_user(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<UpdateUserRequest>,
) -> Result<Json<UserResponse>, AppError> {
    user.require_user_management()?;

    let updated = service::update_user(
        &state.pool,
        user.id(),
        user.role(),
        id,
        service::UpdateUserPatch {
            display_name: body.display_name.as_deref(),
            email: body.email.as_ref().map(|opt| opt.as_deref()),
            is_active: body.is_active,
        },
    )
    .await?;

    Ok(Json(UserResponse {
        id: updated.id,
        username: updated.username,
        display_name: updated.display_name,
        email: updated.email,
        role: updated.role,
        is_active: updated.is_active,
    }))
}

/// Change the current user's password.
///
/// Requires the current password. The new one must satisfy the password rule.
/// Every previous session of the user — including the caller's — is revoked
/// atomically and replaced with a rotated `session` cookie.
///
/// `429` means the account or IP is temporarily throttled after failed
/// attempts; includes `Retry-After` with the remaining seconds.
#[utoipa::path(
    post,
    operation_id = "auth_change_password",
    path = "/api/v1/auth/password",
    tag = "auth",
    request_body = ChangePasswordRequest,
    responses(
        (status = 204, description = "Password changed, previous sessions revoked and caller session rotated",
         headers(("Set-Cookie", description = "session=<new-token>; HttpOnly; SameSite=Strict"))),
        (status = 401, description = "Wrong current password or no session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid new password", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 429, description = "Account locked or IP rate limit exceeded", body = crate::openapi::Problem,
         content_type = "application/problem+json",
         headers(("Retry-After", description = "Seconds until retry"))),
    )
)]
async fn change_password(
    State(state): State<AppState>,
    user: AuthUser,
    cookies: Cookies,
    headers: HeaderMap,
    AppJson(body): AppJson<ChangePasswordRequest>,
) -> Result<StatusCode, AppError> {
    let session = service::change_password(
        &state.pool,
        &state.account_limiter,
        user.id(),
        user.username(),
        &body.current_password,
        &body.new_password,
        request_user_agent(&headers),
    )
    .await?;

    cookies.add(session_cookie(
        session.token.as_str().to_string(),
        session.expires_at,
        state.cookie_secure,
    ));

    Ok(StatusCode::NO_CONTENT)
}

/// Reset another user's password. Only `owner`.
///
/// No current password is requested: the owner cannot know it. Every previous
/// session of the target is revoked atomically; when the owner resets their
/// own password, a rotated `session` cookie is emitted.
#[utoipa::path(
    put,
    operation_id = "auth_reset_password",
    path = "/api/v1/users/{id}/password",
    tag = "auth",
    request_body = ResetPasswordRequest,
    params(("id" = Uuid, Path, description = "Target user id")),
    responses(
        (status = 204, description = "Password reset, target sessions revoked (and rotated Set-Cookie emitted on self-reset)"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Role does not permit managing users", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "User not found", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Invalid new password", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn reset_password(
    State(state): State<AppState>,
    user: AuthUser,
    cookies: Cookies,
    headers: HeaderMap,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<ResetPasswordRequest>,
) -> Result<StatusCode, AppError> {
    // Same owner-only gate as user creation, before any DB work or hashing.
    user.require_user_management()?;

    if let Some(session) = service::reset_password(
        &state.pool,
        user.role(),
        id,
        &body.new_password,
        user.id(),
        request_user_agent(&headers),
    )
    .await?
    {
        cookies.add(session_cookie(
            session.token.as_str().to_string(),
            session.expires_at,
            state.cookie_secure,
        ));
    }

    Ok(StatusCode::NO_CONTENT)
}

// --- Errors -------------------------------------------------------------

impl From<AuthError> for AppError {
    fn from(err: AuthError) -> Self {
        match err {
            AuthError::InvalidCredentials => AppError::Unauthorized,
            // A missing permission is not a missing session: the client must
            // not be told to log in again when logging in changes nothing.
            AuthError::Forbidden => AppError::Forbidden,
            AuthError::AccountLocked { until } => AppError::TooManyRequests {
                retry_after_secs: (until - chrono::Utc::now()).num_seconds().max(1) as u64,
            },
            AuthError::Validation(v) => AppError::Validation(v.to_string()),
            AuthError::InvalidSettings(msg) => AppError::Validation(msg),
            AuthError::InvalidBusinessProfile(msg) => AppError::Validation(msg),
            AuthError::UsernameTaken => {
                AppError::Conflict("the username is already registered".to_string())
            }
            AuthError::EmailTaken => {
                AppError::Conflict("the email is already registered".to_string())
            }
            AuthError::CannotDeactivateSelf => {
                AppError::Conflict("cannot deactivate your own account".to_string())
            }
            AuthError::LastActiveOwner => {
                AppError::Conflict("cannot deactivate the last active owner".to_string())
            }
            AuthError::AlreadyInitialized => {
                AppError::Conflict("initial setup has already been completed".to_string())
            }
            AuthError::NotFound => AppError::NotFound,
            AuthError::Internal(repo_err) => AppError::Internal(repo_err.to_string()),
        }
    }
}

// --- Tests --------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// A missing permission is `403`, not `401`. The service-level `Forbidden`
    /// is defense in depth: the handlers already reject first through
    /// `require_user_management`, so only this conversion decides the code
    /// should that gate ever move.
    #[test]
    fn forbidden_is_403_and_bad_credentials_stay_401() {
        let forbidden = AppError::from(AuthError::Forbidden).into_response();
        assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

        let unauthorized = AppError::from(AuthError::InvalidCredentials).into_response();
        assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    }
}
