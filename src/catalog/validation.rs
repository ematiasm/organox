//! Catalog input validation.
//!
//! Rules validated here provide useful messages to the user. Those that cannot
//! be entrusted to code (sign, append-only, services without stock) are also
//! enforced in the DB: input validation is not the last line of defense.

use rust_decimal::Decimal;

use super::model::MovementReason;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValidationError {
    #[error("the name cannot be blank")]
    NameBlank,

    #[error("the name exceeds {max} characters")]
    NameTooLong { max: usize },

    #[error("the SKU exceeds {max} characters")]
    SkuTooLong { max: usize },

    #[error("the barcode exceeds {max} characters")]
    BarcodeTooLong { max: usize },

    #[error("the price cannot be negative")]
    PriceNegative,

    #[error("the price has more than 2 decimal places")]
    PricePrecision,

    #[error("the price cannot exceed {max}")]
    PriceTooLarge { max: Decimal },

    #[error("the cost cannot be negative")]
    CostNegative,

    #[error("the cost has more than 2 decimal places")]
    CostPrecision,

    #[error("the cost cannot exceed {max}")]
    CostTooLarge { max: Decimal },

    #[error("the markup percent cannot be negative")]
    MarkupNegative,

    #[error("the markup percent has more than 2 decimal places")]
    MarkupPrecision,

    #[error("the markup percent cannot exceed {max}")]
    MarkupTooLarge { max: Decimal },

    #[error("the markup percent needs a cost to be a percentage of: set the cost first")]
    MarkupNeedsCost,

    #[error("send the price or the markup percent, not both: each one determines the other")]
    AmbiguousPriceInput,

    #[error("minimum stock cannot be negative")]
    MinStockNegative,

    #[error("minimum stock cannot exceed {max}")]
    MinStockTooLarge { max: Decimal },

    #[error("maximum stock cannot be negative")]
    MaxStockNegative,

    #[error("maximum stock cannot exceed {max}")]
    MaxStockTooLarge { max: Decimal },

    #[error("minimum stock and maximum stock must both be set or both be null")]
    StockBoundsPaired,

    #[error("maximum stock cannot be less than minimum stock")]
    MaxStockBelowMinStock,

    #[error(
        "send minimum stock and maximum stock together: omit both, send both values, or clear both with null"
    )]
    StockBoundsPartial,

    #[error("the quantity must be a whole number: this product is measured in {unit}")]
    QuantityNotWhole { unit: String },

    #[error("minimum stock must be a whole number in {unit}")]
    MinStockNotWhole { unit: String },

    #[error("maximum stock must be a whole number in {unit}")]
    MaxStockNotWhole { unit: String },

    #[error("the quantity must be greater than zero")]
    QuantityNotPositive,

    #[error("the quantity has more than 3 decimal places")]
    QuantityPrecision,

    #[error("the quantity cannot exceed {max}")]
    QuantityTooLarge { max: Decimal },

    #[error("the unit cost cannot be negative")]
    UnitCostNegative,

    #[error("the unit cost has more than 2 decimal places")]
    UnitCostPrecision,

    #[error("the unit cost cannot exceed {max}")]
    UnitCostTooLarge { max: Decimal },

    #[error("a service does not track stock")]
    ServiceHasNoStock,

    #[error("{}", non_manual_reason_detail(*reason))]
    NonManualReason { reason: MovementReason },

    #[error("the quantity was cancelled and insufficient stock remained")]
    InsufficientStock,

    #[error("the product was not found")]
    ProductNotFound,

    #[error("the product group was not found")]
    GroupNotFound,

    #[error("the product group is inactive: reactivate it before assigning products")]
    GroupInactive,

    #[error("the category was not found")]
    CategoryNotFound,

    #[error("the category is inactive: reactivate it before assigning products")]
    CategoryInactive,

    #[error("the unit code cannot be blank")]
    UnitCodeBlank,

    #[error("the unit code exceeds {max} characters")]
    UnitCodeTooLong { max: usize },

    #[error("the unit was not found")]
    UnitNotFound,

    #[error("the unit is inactive: reactivate it before assigning products")]
    UnitInactive,

    #[error("a product always has a unit: send a unit_id or omit the field")]
    UnitRequired,

    #[error("the unit code and allows_fractional cannot be changed after creation")]
    UnitImmutableField,

    #[error("a service cannot belong to a product group")]
    ServiceInGroup,

    #[error("a unifying cost requires share_cost: enable it to give every member the same cost")]
    CostRequiresShareCost,

    #[error("a unifying price requires share_price: enable it to give every member the same price")]
    PriceRequiresSharePrice,

    #[error(
        "a unifying category requires share_category: enable it to give every member the same category"
    )]
    CategoryRequiresShareCategory,

    #[error("the group members have different costs: {costs}. Send a cost to unify them")]
    GroupCostsDiverge { costs: String },

    #[error("the group members have different prices: {prices}. Send a price to unify them")]
    GroupPricesDiverge { prices: String },

    /// `[A, none]` is a divergence too: a member with no category does not agree
    /// with one that has a category (S9).
    #[error(
        "the group members have different categories: {}. Send a category to unify them",
        category_list_with_none(categories, *uncategorized)
    )]
    GroupCategoriesDiverge {
        categories: String,
        uncategorized: bool,
    },

    #[error(
        "the group shares the cost {cost}: send that cost, or update the product with confirm_group_sync to unify the group"
    )]
    GroupSharedCost { cost: Decimal },

    #[error(
        "the group shares the price {price}: send that price, or update the product with confirm_group_sync to unify the group"
    )]
    GroupSharedPrice { price: Decimal },

    #[error(
        "the group shares the category {category}: send that category, or update the product with confirm_group_sync to unify the group"
    )]
    GroupSharedCategory { category: String },

    #[error("bulk pricing requires at least one product")]
    BulkPricingEmpty,

    #[error("bulk pricing cannot update more than {max} products at once")]
    BulkPricingTooMany { max: usize },

    #[error("duplicate product in bulk pricing request")]
    BulkPricingDuplicateProduct,

    #[error("conflicting costs for products in shared-cost group \"{group_name}\"")]
    BulkPricingGroupCostConflict { group_name: String },

    #[error("conflicting prices for products in shared-price group \"{group_name}\"")]
    BulkPricingGroupPriceConflict { group_name: String },

    /// The group's members all carry no category, so the group shares none: a
    /// product that carries one diverges from it, and only a confirmed write can
    /// unify the group (S9). Same shape as [`ValidationError::GroupSharedCategory`].
    #[error(
        "the group shares no category: send no category, or update the product with confirm_group_sync to unify the group"
    )]
    GroupSharesNoCategory,
}

/// The category list as the divergence message names it: `Drinks, Snacks`, or
/// `Drinks and none` when a member carries no category at all (S9).
fn category_list_with_none(categories: &str, uncategorized: bool) -> String {
    if uncategorized {
        format!("{categories} and none")
    } else {
        categories.to_string()
    }
}

pub const MAX_NAME_LEN: usize = 200;
/// Unit codes are symbols (`g`, `kg`, `ml`): the DB check allows 16 chars.
pub const MAX_UNIT_CODE_LEN: usize = 16;
pub const MAX_SKU_LEN: usize = 64;
pub const MAX_BARCODE_LEN: usize = 64;
/// The shared bound: see `crate::text`, which owns text limits.
pub use crate::text::MAX_NOTE_LEN;

/// Quantities are stored in `numeric(12,3)`. Validating scale at the boundary
/// prevents Postgres from silently rounding `1.0004` to `1.000`.
pub const QUANTITY_SCALE: u32 = 3;
/// Money uses `numeric(12,2)`.
pub const MONEY_SCALE: u32 = 2;
/// A markup is a ratio, not money: two decimals is what an operator types
/// (`35.50`), and the derived sale price is rounded once, with `round_money`.
pub const MARKUP_SCALE: u32 = 2;
/// Above this a markup is a typo, not a business decision: at a cost of 1 it
/// already prices an item past the `numeric(12,2)` ceiling.
pub const MAX_MARKUP_PERCENT: Decimal = Decimal::from_parts(1_000_000, 0, 0, false, 0);

fn non_manual_reason_detail(reason: MovementReason) -> String {
    match reason {
        MovementReason::Return => {
            "return stock movements can only be written through a credit note".into()
        }
        MovementReason::PurchaseReturn => {
            "purchase_return stock movements can only be written through a purchase return".into()
        }
        MovementReason::CreditNoteReversal => {
            "credit_note_reversal stock movements can only be written by reversing a credit note"
                .into()
        }
        MovementReason::PurchaseReturnReversal => {
            "purchase_return_reversal stock movements can only be written by reversing a purchase return"
                .into()
        }
        other => format!("{other} stock movements cannot be recorded manually"),
    }
}

pub fn validate_name(raw: &str) -> Result<String, ValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ValidationError::NameBlank);
    }
    if trimmed.chars().count() > MAX_NAME_LEN {
        return Err(ValidationError::NameTooLong { max: MAX_NAME_LEN });
    }
    Ok(trimmed.to_string())
}

pub fn validate_unit_code(raw: &str) -> Result<String, ValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ValidationError::UnitCodeBlank);
    }
    if trimmed.chars().count() > MAX_UNIT_CODE_LEN {
        return Err(ValidationError::UnitCodeTooLong {
            max: MAX_UNIT_CODE_LEN,
        });
    }
    Ok(trimmed.to_string())
}

/// An empty SKU becomes `None`: "" and NULL must not be two ways of saying
/// "no SKU", or the partial unique index treats them differently.
pub fn validate_sku(raw: Option<&str>) -> Result<Option<String>, ValidationError> {
    let Some(raw) = raw else { return Ok(None) };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_SKU_LEN {
        return Err(ValidationError::SkuTooLong { max: MAX_SKU_LEN });
    }
    Ok(Some(trimmed.to_string()))
}

/// An empty barcode becomes `None`: "" and NULL must not be two ways of saying
/// "no barcode", or the partial unique index treats them differently.
pub fn validate_barcode(raw: Option<&str>) -> Result<Option<String>, ValidationError> {
    let Some(raw) = raw else { return Ok(None) };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_BARCODE_LEN {
        return Err(ValidationError::BarcodeTooLong {
            max: MAX_BARCODE_LEN,
        });
    }
    Ok(Some(trimmed.to_string()))
}

pub fn validate_price(raw: Option<Decimal>) -> Result<Option<Decimal>, ValidationError> {
    let Some(price) = raw else { return Ok(None) };
    if price.is_sign_negative() {
        return Err(ValidationError::PriceNegative);
    }
    if price.normalize().scale() > MONEY_SCALE {
        return Err(ValidationError::PricePrecision);
    }
    if price > crate::money::MAX_UNIT_PRICE {
        return Err(ValidationError::PriceTooLarge {
            max: crate::money::MAX_UNIT_PRICE,
        });
    }
    Ok(Some(price))
}

/// The manual unit cost of a catalog item.
///
/// Same bounds as `price`: both are `numeric(12,2)`, and a negative cost would
/// make a derived sale price quietly meaningless.
pub fn validate_cost(raw: Option<Decimal>) -> Result<Option<Decimal>, ValidationError> {
    let Some(cost) = raw else { return Ok(None) };
    if cost.is_sign_negative() {
        return Err(ValidationError::CostNegative);
    }
    if cost.normalize().scale() > MONEY_SCALE {
        return Err(ValidationError::CostPrecision);
    }
    if cost > crate::money::MAX_UNIT_PRICE {
        return Err(ValidationError::CostTooLarge {
            max: crate::money::MAX_UNIT_PRICE,
        });
    }
    Ok(Some(cost))
}

/// A markup percent is input only: the product row stores cost and price, and
/// the percent is computed from them on read.
pub fn validate_markup_percent(raw: Option<Decimal>) -> Result<Option<Decimal>, ValidationError> {
    let Some(markup) = raw else { return Ok(None) };
    if markup.is_sign_negative() {
        return Err(ValidationError::MarkupNegative);
    }
    if markup.normalize().scale() > MARKUP_SCALE {
        return Err(ValidationError::MarkupPrecision);
    }
    if markup > MAX_MARKUP_PERCENT {
        return Err(ValidationError::MarkupTooLarge {
            max: MAX_MARKUP_PERCENT,
        });
    }
    Ok(Some(markup))
}

pub fn validate_min_stock(raw: Option<Decimal>) -> Result<Option<Decimal>, ValidationError> {
    let Some(min) = raw else { return Ok(None) };
    if min.is_sign_negative() {
        return Err(ValidationError::MinStockNegative);
    }
    if min.normalize().scale() > QUANTITY_SCALE {
        return Err(ValidationError::QuantityPrecision);
    }
    if min > crate::money::MAX_QUANTITY {
        return Err(ValidationError::MinStockTooLarge {
            max: crate::money::MAX_QUANTITY,
        });
    }
    Ok(Some(min))
}

pub fn validate_max_stock(raw: Option<Decimal>) -> Result<Option<Decimal>, ValidationError> {
    let Some(max) = raw else { return Ok(None) };
    if max.is_sign_negative() {
        return Err(ValidationError::MaxStockNegative);
    }
    if max.normalize().scale() > QUANTITY_SCALE {
        return Err(ValidationError::QuantityPrecision);
    }
    if max > crate::money::MAX_QUANTITY {
        return Err(ValidationError::MaxStockTooLarge {
            max: crate::money::MAX_QUANTITY,
        });
    }
    Ok(Some(max))
}

/// Paired `(min_stock, max_stock)` stock bounds.
pub type StockBounds = (Option<Decimal>, Option<Decimal>);

/// Stock bounds are one paired setting: both null or both present, and
/// `max_stock >= min_stock >= 0`.
pub fn validate_stock_bounds(
    min_stock: Option<Decimal>,
    max_stock: Option<Decimal>,
) -> Result<StockBounds, ValidationError> {
    match (min_stock, max_stock) {
        (None, None) => Ok((None, None)),
        (Some(min), Some(max)) => {
            if max < min {
                return Err(ValidationError::MaxStockBelowMinStock);
            }
            Ok((Some(min), Some(max)))
        }
        _ => Err(ValidationError::StockBoundsPaired),
    }
}

/// Tri-state bounds update: omitted leaves the pair untouched, both values set
/// it, and both null clears it. Any partial or mixed request is rejected.
pub fn validate_stock_bounds_update(
    min_stock: Option<Option<Decimal>>,
    max_stock: Option<Option<Decimal>>,
) -> Result<Option<StockBounds>, ValidationError> {
    match (min_stock, max_stock) {
        (None, None) => Ok(None),
        (Some(min_raw), Some(max_raw)) => {
            let min = validate_min_stock(min_raw)?;
            let max = validate_max_stock(max_raw)?;
            match (min, max) {
                (None, None) => Ok(Some((None, None))),
                (Some(min), Some(max)) => {
                    if max < min {
                        return Err(ValidationError::MaxStockBelowMinStock);
                    }
                    Ok(Some((Some(min), Some(max))))
                }
                _ => Err(ValidationError::StockBoundsPartial),
            }
        }
        _ => Err(ValidationError::StockBoundsPartial),
    }
}

/// Integrality is `fract().is_zero()`, never `scale() == 0`: `1.000` is a
/// whole quantity written with trailing zeros, and `scale()` would refuse it.
pub fn is_whole(value: Decimal) -> bool {
    value.fract().is_zero()
}

/// Reject a fractional quantity for a product whose unit does not allow
/// fractions (S3). The database trigger is the backstop; this is the error
/// the operator actually sees.
pub fn validate_whole_quantity(
    quantity: Decimal,
    unit_code: &str,
    allows_fractional: bool,
) -> Result<(), ValidationError> {
    if !allows_fractional && !is_whole(quantity) {
        return Err(ValidationError::QuantityNotWhole {
            unit: unit_code.to_string(),
        });
    }
    Ok(())
}

/// The `min_stock` twin of [`validate_whole_quantity`]: a fractional minimum
/// on a whole-unit product would make "keep 2.5 bottles" a stored state.
pub fn validate_whole_min_stock(
    min_stock: Option<Decimal>,
    unit_code: &str,
    allows_fractional: bool,
) -> Result<(), ValidationError> {
    if let Some(min) = min_stock
        && !allows_fractional
        && !is_whole(min)
    {
        return Err(ValidationError::MinStockNotWhole {
            unit: unit_code.to_string(),
        });
    }
    Ok(())
}

/// Both paired stock bounds follow the same whole-number rule as quantities
/// when the product's unit does not allow fractions.
pub fn validate_whole_stock_bounds(
    min_stock: Option<Decimal>,
    max_stock: Option<Decimal>,
    unit_code: &str,
    allows_fractional: bool,
) -> Result<(), ValidationError> {
    if !allows_fractional {
        if let Some(min) = min_stock
            && !is_whole(min)
        {
            return Err(ValidationError::MinStockNotWhole {
                unit: unit_code.to_string(),
            });
        }
        if let Some(max) = max_stock
            && !is_whole(max)
        {
            return Err(ValidationError::MaxStockNotWhole {
                unit: unit_code.to_string(),
            });
        }
    }
    Ok(())
}

pub fn validate_quantity(raw: Decimal) -> Result<Decimal, ValidationError> {
    if raw <= Decimal::ZERO {
        return Err(ValidationError::QuantityNotPositive);
    }
    if raw.normalize().scale() > QUANTITY_SCALE {
        return Err(ValidationError::QuantityPrecision);
    }
    if raw > crate::money::MAX_QUANTITY {
        return Err(ValidationError::QuantityTooLarge {
            max: crate::money::MAX_QUANTITY,
        });
    }
    Ok(raw)
}

pub fn validate_unit_cost(raw: Option<Decimal>) -> Result<Option<Decimal>, ValidationError> {
    let Some(cost) = raw else { return Ok(None) };
    if cost.is_sign_negative() {
        return Err(ValidationError::UnitCostNegative);
    }
    if cost.normalize().scale() > MONEY_SCALE {
        return Err(ValidationError::UnitCostPrecision);
    }
    if cost > crate::money::MAX_UNIT_PRICE {
        return Err(ValidationError::UnitCostTooLarge {
            max: crate::money::MAX_UNIT_PRICE,
        });
    }
    Ok(Some(cost))
}

pub fn validate_note(raw: Option<&str>) -> Result<Option<String>, ValidationError> {
    Ok(crate::text::truncate_note(raw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn name_is_trimmed_and_blank_rejected() {
        assert_eq!(validate_name("  Harina 000  ").unwrap(), "Harina 000");
        assert_eq!(
            validate_name("   ").unwrap_err(),
            ValidationError::NameBlank
        );
        assert_eq!(validate_name("").unwrap_err(), ValidationError::NameBlank);
    }

    #[test]
    fn empty_sku_becomes_none() {
        assert_eq!(validate_sku(Some("   ")).unwrap(), None);
        assert_eq!(validate_sku(None).unwrap(), None);
        assert_eq!(validate_sku(Some(" HAR-1 ")).unwrap(), Some("HAR-1".into()));
    }

    #[test]
    fn barcode_trims_preserves_leading_zeros_and_enforces_max_len() {
        assert_eq!(validate_barcode(Some("   ")).unwrap(), None);
        assert_eq!(validate_barcode(None).unwrap(), None);
        assert_eq!(
            validate_barcode(Some(" 007790895000997 ")).unwrap(),
            Some("007790895000997".into())
        );
        let too_long = "9".repeat(MAX_BARCODE_LEN + 1);
        assert_eq!(
            validate_barcode(Some(&too_long)).unwrap_err(),
            ValidationError::BarcodeTooLong {
                max: MAX_BARCODE_LEN
            }
        );
    }

    #[test]
    fn price_rejects_negative_and_excess_precision() {
        assert_eq!(
            validate_price(Some(dec!(1500.50))).unwrap(),
            Some(dec!(1500.50))
        );
        assert_eq!(
            validate_price(Some(dec!(-1))).unwrap_err(),
            ValidationError::PriceNegative
        );
        // 10.999 is not silently rounded to 11.00: it is rejected.
        assert_eq!(
            validate_price(Some(dec!(10.999))).unwrap_err(),
            ValidationError::PricePrecision
        );
        // Trailing zeros do not count as precision.
        assert!(validate_price(Some(dec!(10.000))).is_ok());
    }

    #[test]
    fn cost_and_markup_reject_negative_and_excess_precision() {
        assert_eq!(validate_cost(Some(dec!(80))).unwrap(), Some(dec!(80)));
        assert_eq!(
            validate_cost(Some(dec!(-0.01))).unwrap_err(),
            ValidationError::CostNegative
        );
        assert_eq!(
            validate_cost(Some(dec!(10.999))).unwrap_err(),
            ValidationError::CostPrecision
        );
        assert!(validate_cost(Some(dec!(10.000))).is_ok());

        assert_eq!(
            validate_markup_percent(Some(dec!(35.5))).unwrap(),
            Some(dec!(35.5))
        );
        // Zero is a valid markup: selling at cost.
        assert_eq!(
            validate_markup_percent(Some(dec!(0))).unwrap(),
            Some(dec!(0))
        );
        assert_eq!(
            validate_markup_percent(Some(dec!(-1))).unwrap_err(),
            ValidationError::MarkupNegative
        );
        assert_eq!(
            validate_markup_percent(Some(dec!(35.555))).unwrap_err(),
            ValidationError::MarkupPrecision
        );
        assert_eq!(
            validate_markup_percent(Some(dec!(1_000_001))).unwrap_err(),
            ValidationError::MarkupTooLarge {
                max: MAX_MARKUP_PERCENT
            }
        );
    }

    #[test]
    fn quantity_must_be_positive_and_within_scale() {
        assert_eq!(validate_quantity(dec!(3.5)).unwrap(), dec!(3.5));
        assert_eq!(
            validate_quantity(dec!(0)).unwrap_err(),
            ValidationError::QuantityNotPositive
        );
        assert_eq!(
            validate_quantity(dec!(-1)).unwrap_err(),
            ValidationError::QuantityNotPositive
        );
        assert_eq!(
            validate_quantity(dec!(1.0004)).unwrap_err(),
            ValidationError::QuantityPrecision
        );
    }

    #[test]
    fn long_note_is_truncated_not_rejected() {
        let long = "x".repeat(MAX_NOTE_LEN + 50);
        let note = validate_note(Some(&long)).unwrap().unwrap();
        assert_eq!(note.chars().count(), MAX_NOTE_LEN);
    }

    #[test]
    fn numeric_column_ceilings_are_enforced() {
        // numeric(12,2): max 9_999_999_999.99
        assert!(validate_price(Some(dec!(9_999_999_999.99))).is_ok());
        assert!(validate_price(Some(dec!(10_000_000_000.00))).is_err());
        assert!(validate_unit_cost(Some(dec!(9_999_999_999.99))).is_ok());
        assert!(validate_unit_cost(Some(dec!(10_000_000_000.00))).is_err());
        assert!(validate_cost(Some(dec!(9_999_999_999.99))).is_ok());
        assert!(validate_cost(Some(dec!(10_000_000_000.00))).is_err());

        // numeric(12,3): max 999_999_999.999
        assert!(validate_min_stock(Some(dec!(999_999_999.999))).is_ok());
        assert!(validate_min_stock(Some(dec!(1_000_000_000))).is_err());
        assert!(validate_quantity(dec!(999_999_999.999)).is_ok());
        assert!(validate_quantity(dec!(1_000_000_000)).is_err());
    }

    #[test]
    fn non_manual_reason_error_names_the_owning_document() {
        let customer_return = ValidationError::NonManualReason {
            reason: MovementReason::Return,
        }
        .to_string();
        assert_eq!(
            customer_return,
            "return stock movements can only be written through a credit note"
        );

        let supplier_return = ValidationError::NonManualReason {
            reason: MovementReason::PurchaseReturn,
        }
        .to_string();
        assert_eq!(
            supplier_return,
            "purchase_return stock movements can only be written through a purchase return"
        );

        let credit_note_reversal = ValidationError::NonManualReason {
            reason: MovementReason::CreditNoteReversal,
        }
        .to_string();
        assert_eq!(
            credit_note_reversal,
            "credit_note_reversal stock movements can only be written by reversing a credit note"
        );

        let purchase_return_reversal = ValidationError::NonManualReason {
            reason: MovementReason::PurchaseReturnReversal,
        }
        .to_string();
        assert_eq!(
            purchase_return_reversal,
            "purchase_return_reversal stock movements can only be written by reversing a purchase return"
        );
    }
}
