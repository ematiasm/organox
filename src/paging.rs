//! Direction of a paginated read.
//!
//! A statement is a chronological ledger with a running balance, but a screen
//! usually wants the newest line first. The direction is a wire value, so it
//! lives with the other shared vocabulary rather than inside one module: both
//! account ledgers answer to the same parameter and publish the same schema.

use serde::Deserialize;
use utoipa::ToSchema;

/// Which end of a statement a page starts from.
///
/// The running balance stays chronological either way; this only decides the
/// order the page comes back in, so a screen can open on the newest line with
/// one request instead of walking to the last page first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StatementOrder {
    /// First entry recorded first (the historical default).
    #[default]
    OldestFirst,
    /// Last entry recorded first.
    NewestFirst,
}
