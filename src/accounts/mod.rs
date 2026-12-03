//! The account domain both ledgers share: position, aging, money rules and
//! the pure allocation planners.
//!
//! `customer_accounts` and `supplier_accounts` are two ledgers over the same
//! rules: an entry moves a balance, money is applied oldest first, a
//! refund only hands back what nobody spent, and a page is bounded the same
//! way on both sides of the counter. This module owns that shared half —
//! types and pure functions only. It never touches SQL: the tables, queries
//! and repositories stay one per entity, and every helper reports an
//! entity-neutral error that each ledger maps to its own, so no
//! user-visible message, HTTP status or error variant changes shape or
//! wording.
//!
//! What deliberately stays out: the customer-only `CreditLimitExceeded` and
//! every entity-specific sentence keep living in the module whose HTTP
//! surface they answer.

mod aging;
mod errors;
mod planner;
mod position;
mod validation;

pub use aging::{AccountReportTotals, AgingBuckets};
pub use errors::{AmountError, IdempotencyKeyError, PlanError};
pub use planner::{
    PlannedCreditApplication, UnappliedEntry, ensure_distinct_ids, plan_credit_application,
    plan_refund_attribution,
};
pub use position::{AccountBalances, AccountPosition, refundable_credit};
pub use validation::{MAX_IDEMPOTENCY_KEY_LEN, normalize_idempotency_key, validate_amount};

use sqlx::PgPool;

/// Default and largest page for one account's statement.
///
/// The service clamps whatever it is given; the handler applies the default
/// first. Both read the same pair so the two layers can never disagree about
/// what a bounded statement page is.
pub const STATEMENT_DEFAULT_LIMIT: i64 = 100;
pub const STATEMENT_MAX_LIMIT: i64 = 500;

/// Default and largest page for the bounded write logs and the portfolio
/// aging reports.
pub const LIST_DEFAULT_LIMIT: i64 = 50;
pub const LIST_MAX_LIMIT: i64 = 200;

/// Open a read-only repeatable-read transaction so multi-query read surfaces
/// observe one consistent ledger snapshot without blocking concurrent
/// writers. Both account services wrap this and map a transport failure to
/// their own "internal" variant — the client did nothing wrong and cannot
/// be told what to fix.
pub async fn begin_read_snapshot(
    pool: &PgPool,
) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}
