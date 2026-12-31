//! Stock-adjustment use cases.
//!
//! Request-shape validation happens before any database work; the repository
//! owns the transaction that locks products, checks derived stock, and writes
//! the document, items, and stock movements atomically.

use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use super::model::{
    CreatedStockAdjustment, StockAdjustmentDetail, StockAdjustmentItemInput,
    StockAdjustmentListFilter, StockAdjustmentReason, StockAdjustmentSummary,
};
use super::repository::{self, NewStockAdjustment, RepoError};
use super::validation::{self, NormalizedCreate, ValidationError};
use crate::accounts::{IdempotencyKeyError, normalize_idempotency_key};
use crate::ledger::normalize_reversal_reason;

#[derive(Debug, thiserror::Error)]
pub enum StockAdjustmentsError {
    #[error(transparent)]
    Validation(#[from] ValidationError),

    #[error("stock adjustment not found")]
    NotFound,

    #[error("product not found")]
    ProductNotFound,

    #[error("the product {product_name} does not track stock")]
    ProductNotStocked { product_name: String },

    #[error("the product {product_name} is deactivated")]
    ProductInactive { product_name: String },

    #[error("the quantity must be a whole number: this product is measured in {unit}")]
    QuantityNotWhole { unit: String },

    #[error("insufficient stock for {product_name}: available {available}, requested {required}")]
    InsufficientStock {
        product_name: String,
        available: Decimal,
        required: Decimal,
    },

    #[error("an idempotency key cannot be blank")]
    IdempotencyKeyMissing,

    #[error(
        "the idempotency key is longer than {} characters",
        validation::MAX_IDEMPOTENCY_KEY_LEN
    )]
    IdempotencyKeyTooLong,

    #[error("this idempotency key was already used with a different request")]
    IdempotencyConflict,

    #[error("this stock adjustment has already been reversed")]
    AlreadyReversed,

    #[error("the stock adjustment or product is busy, retry")]
    Busy,

    #[error("{}", crate::error::QUANTITY_RULE_CONFLICT_MESSAGE)]
    QuantityRuleConflict,

    #[error("{0}")]
    ReversalValidation(String),

    #[error("internal stock-adjustment error")]
    Internal(#[from] RepoError),
}

pub struct CreateStockAdjustmentInput<'a> {
    pub actor_id: Uuid,
    pub reason: StockAdjustmentReason,
    pub note: &'a str,
    pub items: &'a [StockAdjustmentItemInput],
    pub idempotency_key: Option<&'a str>,
}

pub struct ReverseStockAdjustmentInput {
    pub actor_id: Uuid,
    pub reason: String,
    pub idempotency_key: Option<String>,
}

fn map_repo_error(err: RepoError) -> StockAdjustmentsError {
    match err {
        RepoError::ProductNotFound => StockAdjustmentsError::ProductNotFound,
        RepoError::ProductDoesNotTrackStock { product_name } => {
            StockAdjustmentsError::ProductNotStocked { product_name }
        }
        RepoError::ProductInactive { product_name } => {
            StockAdjustmentsError::ProductInactive { product_name }
        }
        RepoError::QuantityNotWhole { unit } => StockAdjustmentsError::QuantityNotWhole { unit },
        RepoError::InsufficientStock {
            product_name,
            available,
            required,
        } => StockAdjustmentsError::InsufficientStock {
            product_name,
            available,
            required,
        },
        RepoError::IdempotencyConflict => StockAdjustmentsError::IdempotencyConflict,
        RepoError::ConcurrentReplayMissing => {
            StockAdjustmentsError::Internal(RepoError::Database(sqlx::Error::Protocol(
                "the stock adjustment replayed by idempotency key is missing".into(),
            )))
        }
        RepoError::NotFound => StockAdjustmentsError::NotFound,
        RepoError::AlreadyReversed => StockAdjustmentsError::AlreadyReversed,
        RepoError::Busy => StockAdjustmentsError::Busy,
        RepoError::Database(sql) if crate::error::is_quantity_rule_violation(&sql) => {
            crate::error::log_quantity_rule_violation(&sql);
            StockAdjustmentsError::QuantityRuleConflict
        }
        RepoError::Database(sql) => StockAdjustmentsError::Internal(RepoError::Database(sql)),
    }
}

pub async fn create(
    pool: &PgPool,
    input: CreateStockAdjustmentInput<'_>,
) -> Result<CreatedStockAdjustment, StockAdjustmentsError> {
    let normalized: NormalizedCreate =
        validation::validate_create(input.reason, input.note, input.items, input.idempotency_key)?;
    let idempotency_hash = normalized.idempotency_key.as_deref().map(|_| {
        validation::create_payload_hash(normalized.reason, &normalized.note, &normalized.items)
    });

    repository::create(
        pool,
        NewStockAdjustment {
            reason: normalized.reason,
            note: &normalized.note,
            items: &normalized.items,
            created_by: input.actor_id,
            idempotency_key: normalized.idempotency_key.as_deref(),
            idempotency_hash: idempotency_hash.as_deref(),
        },
    )
    .await
    .map_err(map_repo_error)
}

pub async fn get(
    pool: &PgPool,
    adjustment_id: Uuid,
) -> Result<StockAdjustmentDetail, StockAdjustmentsError> {
    repository::find_detail(pool, adjustment_id)
        .await
        .map_err(map_repo_error)?
        .ok_or(StockAdjustmentsError::NotFound)
}

pub async fn list(
    pool: &PgPool,
    filter: StockAdjustmentListFilter,
) -> Result<(Vec<StockAdjustmentSummary>, i64), StockAdjustmentsError> {
    let filter = StockAdjustmentListFilter {
        limit: filter.limit.clamp(1, 200),
        offset: filter.offset.max(0),
        ..filter
    };
    repository::list(pool, &filter)
        .await
        .map_err(map_repo_error)
}

pub async fn reverse(
    pool: &PgPool,
    adjustment_id: Uuid,
    input: ReverseStockAdjustmentInput,
) -> Result<StockAdjustmentDetail, StockAdjustmentsError> {
    let reason = normalize_reversal_reason(&input.reason)
        .map_err(|err| StockAdjustmentsError::ReversalValidation(err.to_string()))?;
    let idempotency_key =
        normalize_idempotency_key(input.idempotency_key.as_deref()).map_err(|err| match err {
            IdempotencyKeyError::Missing => StockAdjustmentsError::IdempotencyKeyMissing,
            IdempotencyKeyError::TooLong => StockAdjustmentsError::IdempotencyKeyTooLong,
        })?;

    repository::reverse(
        pool,
        adjustment_id,
        &reason,
        idempotency_key,
        input.actor_id,
    )
    .await
    .map_err(map_repo_error)
}
