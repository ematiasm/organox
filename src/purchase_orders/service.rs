//! Purchase-order (Pedido) use cases.
//!
//! Generation resolves a supplier per product without persisting the fallback,
//! subtracts pending quantities from draft/confirmed orders, and creates one
//! draft per supplier in a single transaction. Pedidos never touch stock or
//! the ledger.

use rust_decimal::Decimal;
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

use super::model::{
    ActiveSupplierCost, GenerationPreviewLine, PurchaseOrder, SupplierResolutionReason,
};
use super::repository::{self, NewDraftLine, RepoError};
use crate::settings::model::OrderSupplierFallback;

#[derive(Debug, thiserror::Error)]
pub enum PurchaseOrderError {
    #[error("purchase order not found")]
    NotFound,

    #[error("supplier not found")]
    SupplierNotFound,

    #[error("the supplier is deactivated and cannot be used for a purchase order")]
    SupplierInactive,

    #[error("product not found")]
    ProductNotFound,

    #[error("the product is deactivated and cannot be added to a purchase order")]
    ProductInactive,

    #[error("a service does not track stock and cannot be added to a purchase order")]
    ServiceNotPurchasable,

    #[error("at least one line is required to create a purchase order")]
    EmptyLines,

    #[error("duplicate product in the same supplier purchase order")]
    DuplicateProduct,

    #[error("the quantity must be greater than zero")]
    QuantityNotPositive,

    #[error("the quantity has more than 3 decimal places")]
    QuantityPrecision,

    #[error("the quantity exceeds the allowed maximum")]
    QuantityTooLarge,

    #[error("the quantity must be a whole number: this product is measured in {unit}")]
    QuantityNotWhole { unit: String },

    #[error("the unit cost must be greater than zero")]
    UnitCostNotPositive,

    #[error("the unit cost has more than 2 decimal places")]
    UnitCostPrecision,

    #[error("the unit cost exceeds the allowed maximum")]
    UnitCostTooLarge,

    #[error("no positive estimated cost is available for {product}: send unit_cost")]
    MissingEstimatedCost { product: String },

    #[error("the purchase order total exceeds the allowed maximum")]
    TotalTooLarge,

    #[error("the purchase order is not a draft and cannot be modified")]
    NotEditable,

    #[error("only a draft purchase order can be confirmed")]
    NotDraftToConfirm,

    #[error("only a draft purchase order can be discarded")]
    NotDraftToDiscard,

    #[error("only a confirmed purchase order can be cancelled")]
    NotConfirmedToCancel,

    #[error("only a confirmed purchase order can be converted to a purchase")]
    NotConfirmedToConvert,

    #[error("at least one line is required to confirm a purchase order")]
    EmptyOrder,

    #[error("duplicate product in the same purchase order")]
    DuplicateLine,

    #[error("the purchase order has a linked purchase; discard the linked purchase draft first")]
    LinkedPurchaseExists,

    #[error("send quantity or unit_cost to update a purchase order item")]
    NoItemChanges,

    #[error("{}", crate::error::QUANTITY_RULE_CONFLICT_MESSAGE)]
    QuantityRuleConflict,

    #[error("internal purchase order error")]
    Internal(RepoError),
}

pub struct NewPurchaseOrderLine {
    pub product_id: Uuid,
    pub supplier_id: Uuid,
    pub quantity: Decimal,
    pub unit_cost: Option<Decimal>,
}

fn validate_quantity(raw: Decimal) -> Result<Decimal, PurchaseOrderError> {
    if raw <= Decimal::ZERO {
        return Err(PurchaseOrderError::QuantityNotPositive);
    }
    if raw.normalize().scale() > crate::catalog::validation::QUANTITY_SCALE {
        return Err(PurchaseOrderError::QuantityPrecision);
    }
    if raw > crate::money::MAX_QUANTITY {
        return Err(PurchaseOrderError::QuantityTooLarge);
    }
    Ok(raw)
}

fn validate_unit_cost(raw: Decimal) -> Result<Decimal, PurchaseOrderError> {
    if raw <= Decimal::ZERO {
        return Err(PurchaseOrderError::UnitCostNotPositive);
    }
    if raw.normalize().scale() > crate::catalog::validation::MONEY_SCALE {
        return Err(PurchaseOrderError::UnitCostPrecision);
    }
    if raw > crate::money::MAX_UNIT_PRICE {
        return Err(PurchaseOrderError::UnitCostTooLarge);
    }
    Ok(raw)
}

fn resolve_supplier<'a>(
    active: &'a [ActiveSupplierCost],
    setting: OrderSupplierFallback,
    latest_completed_supplier_ids: &[Uuid],
) -> (Option<&'a ActiveSupplierCost>, SupplierResolutionReason) {
    if let Some(preferred) = active.iter().find(|row| row.is_preferred) {
        return (Some(preferred), SupplierResolutionReason::Preferred);
    }

    match active.len() {
        0 => (None, SupplierResolutionReason::NoActiveSupplier),
        1 => (
            Some(&active[0]),
            SupplierResolutionReason::OnlyActiveSupplier,
        ),
        _ => match setting {
            OrderSupplierFallback::Manual => (None, SupplierResolutionReason::Manual),
            OrderSupplierFallback::LowestCost => {
                let minimum = active
                    .iter()
                    .map(|row| row.current_cost)
                    .min()
                    .expect("active list is non-empty");
                let mut winners = active.iter().filter(|row| row.current_cost == minimum);
                let first = winners.next().expect("minimum has a winner");
                if winners.next().is_some() {
                    (None, SupplierResolutionReason::Tie)
                } else {
                    (Some(first), SupplierResolutionReason::LowestCost)
                }
            }
            OrderSupplierFallback::LastSupplier => match latest_completed_supplier_ids {
                [] => (None, SupplierResolutionReason::NoActiveSupplier),
                [only] => match active.iter().find(|row| row.supplier_id == *only) {
                    Some(row) => (Some(row), SupplierResolutionReason::LastSupplier),
                    None => (None, SupplierResolutionReason::NoActiveSupplier),
                },
                _ => (None, SupplierResolutionReason::Tie),
            },
        },
    }
}

pub async fn generation_preview(
    pool: &PgPool,
) -> Result<Vec<GenerationPreviewLine>, PurchaseOrderError> {
    let settings = crate::settings::repository::get(pool)
        .await
        .map_err(RepoError::Database)?;
    let fallback = settings.order_supplier_fallback;
    let candidates = repository::list_generation_candidates(pool).await?;
    let pending = repository::pending_quantities(pool).await?;

    let mut lines = Vec::new();
    for candidate in candidates {
        let current_stock = crate::catalog::repository::current_stock(pool, candidate.id)
            .await
            .map_err(RepoError::from)?;
        if current_stock > candidate.min_stock {
            continue;
        }
        let pending_quantity = pending.get(&candidate.id).copied().unwrap_or(Decimal::ZERO);
        let suggested_quantity = candidate.max_stock - (current_stock + pending_quantity);
        if suggested_quantity <= Decimal::ZERO {
            continue;
        }

        let active = repository::active_supplier_costs(pool, candidate.id).await?;
        let latest_completed_supplier_ids = if fallback == OrderSupplierFallback::LastSupplier
            && active.len() > 1
            && !active.iter().any(|row| row.is_preferred)
        {
            repository::latest_completed_supplier_ids(pool, candidate.id).await?
        } else {
            Vec::new()
        };
        let (resolved, reason) =
            resolve_supplier(&active, fallback, &latest_completed_supplier_ids);
        let estimated_unit_cost = resolved
            .map(|row| row.current_cost)
            .or(candidate.cost)
            .filter(|cost| *cost > Decimal::ZERO);

        lines.push(GenerationPreviewLine {
            product_id: candidate.id,
            product_name: candidate.name,
            product_sku: candidate.sku,
            unit_code: candidate.unit_code,
            unit_allows_fractional: candidate.unit_allows_fractional,
            current_stock,
            min_stock: candidate.min_stock,
            max_stock: candidate.max_stock,
            pending_quantity,
            suggested_quantity,
            supplier_id: resolved.map(|row| row.supplier_id),
            supplier_name: resolved.map(|row| row.supplier_name.clone()),
            resolution_reason: reason,
            estimated_unit_cost,
        });
    }

    Ok(lines)
}

pub async fn create_drafts(
    pool: &PgPool,
    actor: Uuid,
    lines: &[NewPurchaseOrderLine],
) -> Result<Vec<PurchaseOrder>, PurchaseOrderError> {
    if lines.is_empty() {
        return Err(PurchaseOrderError::EmptyLines);
    }

    let mut seen = HashSet::with_capacity(lines.len());
    let mut prepared = Vec::with_capacity(lines.len());
    for line in lines {
        if !seen.insert((line.supplier_id, line.product_id)) {
            return Err(PurchaseOrderError::DuplicateProduct);
        }
        let quantity = validate_quantity(line.quantity)?;
        let unit_cost = line.unit_cost.map(validate_unit_cost).transpose()?;
        prepared.push(NewDraftLine {
            product_id: line.product_id,
            supplier_id: line.supplier_id,
            quantity,
            unit_cost,
        });
    }

    let ids = repository::create_drafts(pool, actor, &prepared)
        .await
        .map_err(map_repo_error)?;
    let mut orders = Vec::with_capacity(ids.len());
    for id in ids {
        let order = repository::find_purchase_order(pool, id)
            .await?
            .ok_or(PurchaseOrderError::NotFound)?;
        orders.push(order);
    }
    Ok(orders)
}

pub async fn get_purchase_order(
    pool: &PgPool,
    id: Uuid,
) -> Result<PurchaseOrder, PurchaseOrderError> {
    repository::find_purchase_order(pool, id)
        .await?
        .ok_or(PurchaseOrderError::NotFound)
}

pub async fn list_purchase_orders(
    pool: &PgPool,
    limit: i64,
    offset: i64,
) -> Result<(Vec<PurchaseOrder>, i64), PurchaseOrderError> {
    let (orders, total) = repository::list_purchase_orders(pool, limit, offset).await?;
    let total = if total < 0 {
        repository::count_purchase_orders(pool).await?
    } else {
        total
    };
    Ok((orders, total))
}

pub async fn update_note(
    pool: &PgPool,
    id: Uuid,
    note: Option<&str>,
) -> Result<PurchaseOrder, PurchaseOrderError> {
    let clean_note = crate::text::truncate_note(note);
    repository::update_note(pool, id, clean_note.as_deref())
        .await
        .map_err(map_repo_error)?;
    get_purchase_order(pool, id).await
}

pub async fn add_item(
    pool: &PgPool,
    id: Uuid,
    product_id: Uuid,
    quantity: Decimal,
    unit_cost: Option<Decimal>,
) -> Result<PurchaseOrder, PurchaseOrderError> {
    let quantity = validate_quantity(quantity)?;
    let unit_cost = unit_cost.map(validate_unit_cost).transpose()?;
    repository::add_item(pool, id, product_id, quantity, unit_cost)
        .await
        .map_err(map_repo_error)?;
    get_purchase_order(pool, id).await
}

pub async fn update_item(
    pool: &PgPool,
    id: Uuid,
    item_id: Uuid,
    quantity: Option<Decimal>,
    unit_cost: Option<Decimal>,
) -> Result<PurchaseOrder, PurchaseOrderError> {
    if quantity.is_none() && unit_cost.is_none() {
        return Err(PurchaseOrderError::NoItemChanges);
    }
    let quantity = quantity.map(validate_quantity).transpose()?;
    let unit_cost = unit_cost.map(validate_unit_cost).transpose()?;
    repository::update_item(pool, id, item_id, quantity, unit_cost)
        .await
        .map_err(map_repo_error)?;
    get_purchase_order(pool, id).await
}

pub async fn remove_item(
    pool: &PgPool,
    id: Uuid,
    item_id: Uuid,
) -> Result<PurchaseOrder, PurchaseOrderError> {
    repository::remove_item(pool, id, item_id)
        .await
        .map_err(map_repo_error)?;
    get_purchase_order(pool, id).await
}

pub async fn confirm(
    pool: &PgPool,
    id: Uuid,
    actor: Uuid,
) -> Result<PurchaseOrder, PurchaseOrderError> {
    repository::confirm(pool, id, actor)
        .await
        .map_err(map_repo_error)?;
    get_purchase_order(pool, id).await
}

pub async fn discard_draft(pool: &PgPool, id: Uuid) -> Result<(), PurchaseOrderError> {
    repository::discard_draft(pool, id)
        .await
        .map_err(map_repo_error)
}

pub async fn cancel(
    pool: &PgPool,
    id: Uuid,
    actor: Uuid,
) -> Result<PurchaseOrder, PurchaseOrderError> {
    repository::cancel(pool, id, actor)
        .await
        .map_err(map_repo_error)?;
    get_purchase_order(pool, id).await
}

pub async fn convert(
    pool: &PgPool,
    id: Uuid,
    actor: Uuid,
) -> Result<PurchaseOrder, PurchaseOrderError> {
    repository::convert(pool, id, actor)
        .await
        .map_err(map_repo_error)?;
    get_purchase_order(pool, id).await
}

fn map_repo_error(err: RepoError) -> PurchaseOrderError {
    match err {
        RepoError::NotFound | RepoError::ItemNotFound => PurchaseOrderError::NotFound,
        RepoError::SupplierNotFound => PurchaseOrderError::SupplierNotFound,
        RepoError::SupplierInactive => PurchaseOrderError::SupplierInactive,
        RepoError::ProductNotFound => PurchaseOrderError::ProductNotFound,
        RepoError::ProductInactive => PurchaseOrderError::ProductInactive,
        RepoError::ProductNotPurchasable => PurchaseOrderError::ServiceNotPurchasable,
        RepoError::QuantityNotWhole { unit } => PurchaseOrderError::QuantityNotWhole { unit },
        RepoError::MissingEstimatedCost { product } => {
            PurchaseOrderError::MissingEstimatedCost { product }
        }
        RepoError::TotalTooLarge => PurchaseOrderError::TotalTooLarge,
        RepoError::NotEditable => PurchaseOrderError::NotEditable,
        RepoError::NotDraftToConfirm => PurchaseOrderError::NotDraftToConfirm,
        RepoError::NotDraftToDiscard => PurchaseOrderError::NotDraftToDiscard,
        RepoError::NotConfirmedToCancel => PurchaseOrderError::NotConfirmedToCancel,
        RepoError::NotConfirmedToConvert => PurchaseOrderError::NotConfirmedToConvert,
        RepoError::EmptyOrder => PurchaseOrderError::EmptyOrder,
        RepoError::DuplicateProduct => PurchaseOrderError::DuplicateLine,
        RepoError::LinkedPurchaseExists => PurchaseOrderError::LinkedPurchaseExists,
        RepoError::Database(sql) if crate::error::is_quantity_rule_violation(&sql) => {
            crate::error::log_quantity_rule_violation(&sql);
            PurchaseOrderError::QuantityRuleConflict
        }
        RepoError::Database(_) => PurchaseOrderError::Internal(err),
    }
}

impl From<RepoError> for PurchaseOrderError {
    fn from(err: RepoError) -> Self {
        map_repo_error(err)
    }
}
