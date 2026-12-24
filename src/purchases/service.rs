//! Purchases use cases.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use super::model::{Purchase, PurchasePaymentInput, PurchaseStatus};
use super::repository::{self, CompletedPurchase, RepoError};
use crate::accounts::{IdempotencyKeyError, MAX_IDEMPOTENCY_KEY_LEN};

/// Maximum `numeric(12, 3)` quantity accepted at the boundary.
fn max_quantity() -> Decimal {
    crate::money::MAX_QUANTITY
}

/// Maximum `numeric(12, 2)` unit cost accepted at the boundary.
fn max_unit_cost() -> Decimal {
    crate::money::MAX_UNIT_PRICE
}

#[derive(Debug, thiserror::Error)]
pub enum PurchaseError {
    #[error("purchase not found")]
    NotFound,

    #[error("product not found")]
    ProductNotFound,

    #[error("the product is deactivated and cannot be added to a purchase")]
    ProductInactive,

    #[error("a service does not track stock and cannot be added to a purchase")]
    ServiceNotPurchasable,

    #[error("the purchase is already closed and cannot be modified")]
    NotEditable,

    #[error("the linked purchase order is no longer confirmed and cannot be converted")]
    LinkedPurchaseOrderNotConfirmed,

    #[error("this idempotency key was already used by another purchase")]
    IdempotencyKeyConflict,

    #[error("an idempotency key cannot be blank")]
    IdempotencyKeyMissing,

    #[error("the idempotency key is longer than {MAX_IDEMPOTENCY_KEY_LEN} characters")]
    IdempotencyKeyTooLong,

    #[error("the purchase is empty and cannot be completed")]
    EmptyPurchase,

    #[error("a supplier is required to complete a purchase")]
    SupplierRequired,

    #[error("supplier not found")]
    SupplierNotFound,

    #[error("the supplier is deactivated and cannot be used for a purchase")]
    SupplierInactive,

    #[error("the quantity must be greater than zero")]
    QuantityNotPositive,

    #[error("the quantity has more than 3 decimal places")]
    QuantityPrecision,

    #[error("the quantity exceeds the allowed maximum")]
    QuantityTooLarge,

    #[error("the quantity must be a whole number: this product is measured in {unit}")]
    QuantityNotWhole { unit: String },

    #[error("{}", crate::error::QUANTITY_RULE_CONFLICT_MESSAGE)]
    QuantityRuleConflict,

    #[error("the unit cost cannot be negative")]
    UnitCostNegative,

    #[error("the unit cost has more than 2 decimal places")]
    UnitCostPrecision,

    #[error("the unit cost exceeds the allowed maximum")]
    UnitCostTooLarge,

    #[error("the purchase total exceeds the allowed maximum")]
    TotalTooLarge,

    #[error("the payment amount must be greater than zero")]
    PaymentAmountNotPositive,

    #[error("the payment amount has more than 2 decimal places")]
    PaymentAmountPrecision,

    #[error("the payment amount exceeds the allowed maximum")]
    PaymentAmountTooLarge,

    #[error("the payments ({paid:.2}) do not add up to the purchase total ({total:.2})")]
    PaymentMismatch {
        total: Decimal,
        paid: Decimal,
        on_account: Decimal,
    },

    #[error("the payment method is unknown or inactive")]
    PaymentMethodUnavailable,

    #[error("the on-account amount cannot be negative")]
    OnAccountNegative,

    #[error("the on-account amount has more than 2 decimal places")]
    OnAccountPrecision,

    #[error("the on-account amount exceeds the allowed maximum")]
    OnAccountTooLarge,

    #[error("the supplier account is busy, retry")]
    SupplierAccountBusy,

    #[error(transparent)]
    InvalidPaymentText(#[from] crate::payments::operational::PaymentTextError),

    #[error("internal purchase error")]
    Internal(#[from] RepoError),
}

fn validate_line(quantity: Decimal, unit_cost: Decimal) -> Result<(), PurchaseError> {
    if quantity <= Decimal::ZERO {
        return Err(PurchaseError::QuantityNotPositive);
    }
    if quantity.round_dp(3) != quantity {
        return Err(PurchaseError::QuantityPrecision);
    }
    if quantity > max_quantity() {
        return Err(PurchaseError::QuantityTooLarge);
    }
    if unit_cost < Decimal::ZERO {
        return Err(PurchaseError::UnitCostNegative);
    }
    if unit_cost.round_dp(2) != unit_cost {
        return Err(PurchaseError::UnitCostPrecision);
    }
    if unit_cost > max_unit_cost() {
        return Err(PurchaseError::UnitCostTooLarge);
    }
    Ok(())
}

pub async fn open_draft(pool: &PgPool, actor: Uuid) -> Result<(Uuid, bool), PurchaseError> {
    repository::open_or_find_draft(pool, actor)
        .await
        .map_err(map_repo_error)
}

pub async fn get_purchase(pool: &PgPool, id: Uuid) -> Result<Purchase, PurchaseError> {
    repository::find_purchase(pool, id)
        .await
        .map_err(map_repo_error)?
        .ok_or(PurchaseError::NotFound)
}

pub async fn list_purchases(
    pool: &PgPool,
    status: Option<PurchaseStatus>,
    supplier_id: Option<Uuid>,
    supplier_search: Option<&str>,
    product_search: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<Purchase>, i64), PurchaseError> {
    let limit = limit.clamp(1, 200);
    let offset = offset.max(0);
    let supplier_pattern = supplier_search
        .and_then(crate::search::normalize)
        .map(|term| crate::search::patterns(&term));
    let product_pattern = product_search
        .and_then(crate::search::normalize)
        .map(|term| crate::search::patterns(&term));

    let (items, total) = repository::list_purchases(
        pool,
        status,
        supplier_id,
        supplier_pattern.as_deref(),
        product_pattern.as_deref(),
        limit,
        offset,
    )
    .await
    .map_err(map_repo_error)?;

    let total = if total < 0 {
        repository::count_purchases(
            pool,
            status,
            supplier_id,
            supplier_pattern.as_deref(),
            product_pattern.as_deref(),
        )
        .await
        .map_err(map_repo_error)?
    } else {
        total
    };

    Ok((items, total))
}

pub async fn set_supplier(
    pool: &PgPool,
    purchase_id: Uuid,
    supplier_id: Option<Uuid>,
) -> Result<(), PurchaseError> {
    repository::set_supplier(pool, purchase_id, supplier_id)
        .await
        .map_err(map_repo_error)
}

pub async fn set_purchase_date(
    pool: &PgPool,
    purchase_id: Uuid,
    purchase_date: NaiveDate,
) -> Result<(), PurchaseError> {
    repository::set_purchase_date(pool, purchase_id, purchase_date)
        .await
        .map_err(map_repo_error)
}

/// Set or clear the payment due date on a draft purchase.
pub async fn set_due_date(
    pool: &PgPool,
    purchase_id: Uuid,
    due_date: Option<NaiveDate>,
) -> Result<(), PurchaseError> {
    repository::set_due_date(pool, purchase_id, due_date)
        .await
        .map_err(map_repo_error)
}

/// Replace the supplier's own document reference on a draft purchase.
///
/// The operator's text is trimmed and bounded; a blank value clears the field
/// instead of storing whitespace nobody can find again.
pub async fn set_external_reference(
    pool: &PgPool,
    purchase_id: Uuid,
    external_reference: Option<&str>,
) -> Result<(), PurchaseError> {
    let clean = crate::text::truncate_external_reference(external_reference);
    repository::set_external_reference(pool, purchase_id, clean.as_deref())
        .await
        .map_err(map_repo_error)
}

pub async fn add_item(
    pool: &PgPool,
    purchase_id: Uuid,
    product_id: Uuid,
    quantity: Decimal,
    unit_cost: Decimal,
) -> Result<Purchase, PurchaseError> {
    validate_line(quantity, unit_cost)?;
    repository::upsert_item(pool, purchase_id, product_id, quantity, unit_cost)
        .await
        .map_err(map_repo_error)?;
    get_purchase(pool, purchase_id).await
}

pub async fn set_item(
    pool: &PgPool,
    purchase_id: Uuid,
    product_id: Uuid,
    quantity: Decimal,
    unit_cost: Decimal,
) -> Result<Purchase, PurchaseError> {
    validate_line(quantity, unit_cost)?;
    repository::set_item(pool, purchase_id, product_id, quantity, unit_cost)
        .await
        .map_err(map_repo_error)?;
    get_purchase(pool, purchase_id).await
}

pub async fn remove_item(
    pool: &PgPool,
    purchase_id: Uuid,
    product_id: Uuid,
) -> Result<Purchase, PurchaseError> {
    repository::remove_item(pool, purchase_id, product_id)
        .await
        .map_err(map_repo_error)?;
    get_purchase(pool, purchase_id).await
}

pub async fn complete(
    pool: &PgPool,
    purchase_id: Uuid,
    actor: Uuid,
    payments: &[PurchasePaymentInput],
    on_account: Decimal,
    note: Option<&str>,
) -> Result<CompletedPurchase, PurchaseError> {
    complete_with_reference(
        pool,
        purchase_id,
        actor,
        payments,
        on_account,
        note,
        None,
        None,
    )
    .await
}

pub async fn complete_with_date(
    pool: &PgPool,
    purchase_id: Uuid,
    actor: Uuid,
    payments: &[PurchasePaymentInput],
    on_account: Decimal,
    note: Option<&str>,
    purchase_date: Option<NaiveDate>,
) -> Result<CompletedPurchase, PurchaseError> {
    complete_with_reference(
        pool,
        purchase_id,
        actor,
        payments,
        on_account,
        note,
        purchase_date,
        None,
    )
    .await
}

/// Complete a draft, optionally replacing its external document reference.
///
/// `external_reference == None` keeps whatever the draft already carries, so a
/// completion request that omits the field never loses a reference entered
/// earlier. `Some(raw)` normalizes and applies it: non-blank overrides, blank
/// clears.
#[allow(clippy::too_many_arguments)]
pub async fn complete_with_reference(
    pool: &PgPool,
    purchase_id: Uuid,
    actor: Uuid,
    payments: &[PurchasePaymentInput],
    on_account: Decimal,
    note: Option<&str>,
    purchase_date: Option<NaiveDate>,
    external_reference: Option<&str>,
) -> Result<CompletedPurchase, PurchaseError> {
    complete_with_options(
        pool,
        purchase_id,
        actor,
        payments,
        on_account,
        note,
        purchase_date,
        external_reference,
        None,
    )
    .await
}

/// Validate and trim an optional idempotency key using the shared account
/// rules: whitespace is not an identity, blank strings are rejected (`422`),
/// and the 100-character cap counts trimmed characters.
pub fn normalize_idempotency_key(raw: Option<&str>) -> Result<Option<&str>, PurchaseError> {
    crate::accounts::normalize_idempotency_key(raw).map_err(|err| match err {
        IdempotencyKeyError::Missing => PurchaseError::IdempotencyKeyMissing,
        IdempotencyKeyError::TooLong => PurchaseError::IdempotencyKeyTooLong,
    })
}

/// Complete a draft, optionally replacing its `purchase_date`,
/// `external_reference`, and/or `due_date`.
#[allow(clippy::too_many_arguments)]
pub async fn complete_with_options(
    pool: &PgPool,
    purchase_id: Uuid,
    actor: Uuid,
    payments: &[PurchasePaymentInput],
    on_account: Decimal,
    note: Option<&str>,
    purchase_date: Option<NaiveDate>,
    external_reference: Option<&str>,
    due_date: Option<Option<NaiveDate>>,
) -> Result<CompletedPurchase, PurchaseError> {
    complete_with_options_and_key(
        pool,
        purchase_id,
        actor,
        payments,
        on_account,
        note,
        purchase_date,
        external_reference,
        due_date,
        None,
    )
    .await
}

/// Complete a draft, optionally replacing its `purchase_date`,
/// `external_reference`, and/or `due_date`, with an optional idempotency key.
#[allow(clippy::too_many_arguments)]
pub async fn complete_with_options_and_key(
    pool: &PgPool,
    purchase_id: Uuid,
    actor: Uuid,
    payments: &[PurchasePaymentInput],
    on_account: Decimal,
    note: Option<&str>,
    purchase_date: Option<NaiveDate>,
    external_reference: Option<&str>,
    due_date: Option<Option<NaiveDate>>,
    idempotency_key: Option<&str>,
) -> Result<CompletedPurchase, PurchaseError> {
    let idempotency_key = normalize_idempotency_key(idempotency_key)?;
    let clean_note = crate::text::truncate_note(note);
    let clean_reference =
        external_reference.map(|raw| crate::text::truncate_external_reference(Some(raw)));
    repository::complete_with_idempotency(
        pool,
        purchase_id,
        actor,
        payments,
        on_account,
        clean_note.as_deref(),
        purchase_date,
        clean_reference.as_ref().map(|value| value.as_deref()),
        due_date,
        idempotency_key,
    )
    .await
    .map_err(map_repo_error)
}

pub async fn cancel(pool: &PgPool, purchase_id: Uuid) -> Result<(), PurchaseError> {
    repository::cancel(pool, purchase_id)
        .await
        .map_err(map_repo_error)
}

fn map_repo_error(err: RepoError) -> PurchaseError {
    match err {
        RepoError::NotFound => PurchaseError::NotFound,
        RepoError::ProductNotFound => PurchaseError::ProductNotFound,
        RepoError::ProductInactive => PurchaseError::ProductInactive,
        RepoError::ProductDoesNotTrackStock => PurchaseError::ServiceNotPurchasable,
        RepoError::NotEditable => PurchaseError::NotEditable,
        RepoError::LinkedPurchaseOrderNotConfirmed => {
            PurchaseError::LinkedPurchaseOrderNotConfirmed
        }
        RepoError::IdempotencyKeyConflict => PurchaseError::IdempotencyKeyConflict,
        RepoError::EmptyPurchase => PurchaseError::EmptyPurchase,
        RepoError::SupplierRequired => PurchaseError::SupplierRequired,
        RepoError::SupplierNotFound => PurchaseError::SupplierNotFound,
        RepoError::SupplierInactive => PurchaseError::SupplierInactive,
        RepoError::QuantityTooLarge => PurchaseError::QuantityTooLarge,
        RepoError::QuantityNotWhole { unit } => PurchaseError::QuantityNotWhole { unit },
        RepoError::TotalTooLarge => PurchaseError::TotalTooLarge,
        RepoError::PaymentAmountNotPositive => PurchaseError::PaymentAmountNotPositive,
        RepoError::PaymentAmountPrecision => PurchaseError::PaymentAmountPrecision,
        RepoError::PaymentAmountTooLarge => PurchaseError::PaymentAmountTooLarge,
        RepoError::PaymentMismatch {
            total,
            paid,
            on_account,
        } => PurchaseError::PaymentMismatch {
            total,
            paid,
            on_account,
        },
        RepoError::PaymentMethodUnavailable => PurchaseError::PaymentMethodUnavailable,
        RepoError::OnAccountNegative => PurchaseError::OnAccountNegative,
        RepoError::OnAccountPrecision => PurchaseError::OnAccountPrecision,
        RepoError::OnAccountTooLarge => PurchaseError::OnAccountTooLarge,
        RepoError::SupplierAccountBusy => PurchaseError::SupplierAccountBusy,
        RepoError::InvalidPaymentText(err) => PurchaseError::InvalidPaymentText(err),
        RepoError::Database(sql) if crate::error::is_quantity_rule_violation(&sql) => {
            crate::error::log_quantity_rule_violation(&sql);
            PurchaseError::QuantityRuleConflict
        }
        other => PurchaseError::Internal(other),
    }
}
