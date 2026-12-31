//! Application logic. The binary (`main.rs`) only assembles and starts it.

pub mod accounts;
pub mod auth;
pub mod business_profile;
pub mod catalog;
pub mod config;
pub mod credit_notes;
pub mod customer_accounts;
pub mod customers;
pub mod db;
pub mod debit_notes;
pub mod error;
pub mod expenses;
pub mod extract;
pub mod http;
pub mod ledger;
pub mod money;
pub mod openapi;
pub mod paging;
pub mod payments;
pub mod payroll;
pub mod pdf;
pub mod purchase_orders;
pub mod purchase_returns;
pub mod purchases;
pub mod ratelimit;
pub mod routes;
pub mod sales;
pub mod search;
pub mod settings;
pub mod stock_adjustments;
pub mod supplier_accounts;
pub mod suppliers;
pub mod telemetry;
pub mod text;

use sqlx::PgPool;
use std::path::PathBuf;
use std::sync::Arc;

use crate::ratelimit::AccountLimiter;

/// State shared by all handlers.
///
/// Cheap `Clone`: `PgPool` internally uses an `Arc`. Dependencies are added
/// here as they arise.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    /// Per-account failed-attempt limit. Lives in Postgres.
    pub account_limiter: AccountLimiter,
    /// Per-IP request limit. Lives in memory, shared between requests through
    /// the `Arc`.
    pub ip_limiter: Arc<crate::ratelimit::IpLimiter>,
    /// Session cookies use `Secure` except on plain HTTP. `Secure` keeps the
    /// cookie off unencrypted connections, but the browser then drops it over
    /// `http://` entirely: login succeeds and every later request returns 401.
    /// A deployment served over plain HTTP — a LAN address, or a tailnet IP
    /// where the WireGuard layer already encrypts the traffic — sets this to
    /// `false` on purpose (see `compose.prod.yaml` and S17 in
    /// `odd/tasks/ui-admin.md`).
    pub cookie_secure: bool,
    /// Whether to mount Swagger UI (`/api/v1/docs`) and `/api/v1/openapi.json`.
    /// Defaults to `false` so production deployments do not expose API docs
    /// unless explicitly enabled (`APP_ENABLE_DOCS=true`).
    pub enable_docs: bool,
    /// Directory containing the built SPA assets served by the fallback route.
    /// Defaults to `frontend/build` (`APP_FRONTEND_DIR`).
    pub frontend_dir: PathBuf,
}

impl AppState {
    pub fn new(pool: PgPool, cookie_secure: bool) -> Self {
        Self::with_policies(
            pool,
            cookie_secure,
            crate::ratelimit::AccountPolicy::default(),
            crate::ratelimit::IpPolicy::default(),
        )
    }

    pub fn with_policies(
        pool: PgPool,
        cookie_secure: bool,
        account_policy: crate::ratelimit::AccountPolicy,
        ip_policy: crate::ratelimit::IpPolicy,
    ) -> Self {
        Self {
            account_limiter: AccountLimiter::new(pool.clone(), account_policy),
            ip_limiter: Arc::new(crate::ratelimit::IpLimiter::new(ip_policy)),
            pool,
            cookie_secure,
            enable_docs: false,
            frontend_dir: PathBuf::from(crate::config::DEFAULT_FRONTEND_DIR),
        }
    }

    /// Enable or disable mounting `/api/v1/docs` and `/api/v1/openapi.json`.
    pub fn with_docs(mut self, enable_docs: bool) -> Self {
        self.enable_docs = enable_docs;
        self
    }

    /// Override the directory from which SPA static assets and `index.html` are served.
    pub fn with_frontend_dir(mut self, frontend_dir: impl Into<PathBuf>) -> Self {
        self.frontend_dir = frontend_dir.into();
        self
    }
}
