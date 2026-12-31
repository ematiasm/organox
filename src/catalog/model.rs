//! Catalog types.
//!
//! Layer decision: stock **is not a field**. It is the signed sum of movements.
//! `Product` has no `stock`, and `ProductWithStock` adds it as a query result,
//! never as something stored and editable.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

/// A catalog item may or may not track stock.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, utoipa::ToSchema,
)]
#[sqlx(type_name = "product_kind", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum ProductKind {
    Product,
    Service,
}

impl ProductKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProductKind::Product => "product",
            ProductKind::Service => "service",
        }
    }

    /// Only products track stock. This rule is consulted by the service before
    /// accepting a movement, and also enforced by the DB with
    /// `products_service_has_no_min_stock`.
    pub fn tracks_stock(self) -> bool {
        matches!(self, ProductKind::Product)
    }
}

impl fmt::Display for ProductKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProductKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "product" | "producto" => Ok(ProductKind::Product),
            "service" | "servicio" => Ok(ProductKind::Service),
            other => Err(format!("unknown kind: {other:?} (valid: product, service)")),
        }
    }
}

/// Why stock was moved.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, utoipa::ToSchema,
)]
#[sqlx(type_name = "movement_reason", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum MovementReason {
    Purchase,
    Sale,
    /// Goods a customer brought back. They rejoin stock because the sale that
    /// took them out is being corrected, not because someone counted them.
    Return,
    /// Goods sent back to a supplier against a completed purchase. They leave
    /// stock with the frozen unit cost from the purchase line.
    PurchaseReturn,
    /// Goods leaving stock again because a previously issued credit note was
    /// reversed.
    CreditNoteReversal,
    /// Goods rejoining stock because a previously issued purchase return was
    /// reversed.
    PurchaseReturnReversal,
    Adjustment,
    Loss,
    /// Outflow recorded by a physical count correction adjustment.
    AdjustmentOut,
    /// Contra-entry subtracting a reversed positive count-correction adjustment.
    AdjustmentReversal,
    /// Contra-entry restoring a reversed negative count-correction adjustment.
    AdjustmentOutReversal,
    /// Contra-entry restoring stock from a reversed loss/damage/expiration adjustment.
    LossReversal,
}

/// The document that originated a stock movement.
///
/// Points at the document whose completion, posting, or reversal wrote it. A
/// credit note travels with its sale, a purchase return with its purchase, and
/// a stock adjustment with its document number, so clients can open or render
/// the originating document without a second lookup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MovementSource {
    Sale { id: Uuid },
    Purchase { id: Uuid },
    CreditNote { id: Uuid, sale_id: Uuid },
    PurchaseReturn { id: Uuid, purchase_id: Uuid },
    StockAdjustment { id: Uuid, doc_number: i64 },
}

impl MovementReason {
    pub fn as_str(self) -> &'static str {
        match self {
            MovementReason::Purchase => "purchase",
            MovementReason::Sale => "sale",
            MovementReason::Return => "return",
            MovementReason::PurchaseReturn => "purchase_return",
            MovementReason::CreditNoteReversal => "credit_note_reversal",
            MovementReason::PurchaseReturnReversal => "purchase_return_reversal",
            MovementReason::Adjustment => "adjustment",
            MovementReason::Loss => "loss",
            MovementReason::AdjustmentOut => "adjustment_out",
            MovementReason::AdjustmentReversal => "adjustment_reversal",
            MovementReason::AdjustmentOutReversal => "adjustment_out_reversal",
            MovementReason::LossReversal => "loss_reversal",
        }
    }

    /// The sign the reason applies to stock. Quantity is always stored positive;
    /// PostgreSQL derives the same sign in `stock_movements.signed_quantity`.
    pub fn sign(self) -> i8 {
        match self {
            MovementReason::Purchase
            | MovementReason::Return
            | MovementReason::PurchaseReturnReversal
            | MovementReason::Adjustment
            | MovementReason::LossReversal
            | MovementReason::AdjustmentOutReversal => 1,
            MovementReason::Sale
            | MovementReason::PurchaseReturn
            | MovementReason::CreditNoteReversal
            | MovementReason::Loss
            | MovementReason::AdjustmentOut
            | MovementReason::AdjustmentReversal => -1,
        }
    }

    /// This movement's signed contribution to stock.
    pub fn signed_effect(self, quantity: Decimal) -> Decimal {
        quantity * Decimal::from(self.sign())
    }

    /// Reasons an operator may record directly through `record_movement`.
    pub fn is_manual(self) -> bool {
        match self {
            MovementReason::Purchase
            | MovementReason::Sale
            | MovementReason::Adjustment
            | MovementReason::Loss => true,
            MovementReason::Return
            | MovementReason::PurchaseReturn
            | MovementReason::CreditNoteReversal
            | MovementReason::PurchaseReturnReversal
            | MovementReason::AdjustmentOut
            | MovementReason::AdjustmentReversal
            | MovementReason::AdjustmentOutReversal
            | MovementReason::LossReversal => false,
        }
    }
}

impl fmt::Display for MovementReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MovementReason {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "purchase" | "compra" => Ok(MovementReason::Purchase),
            "sale" | "venta" => Ok(MovementReason::Sale),
            "return" => Ok(MovementReason::Return),
            "purchase_return" => Ok(MovementReason::PurchaseReturn),
            "credit_note_reversal" => Ok(MovementReason::CreditNoteReversal),
            "purchase_return_reversal" => Ok(MovementReason::PurchaseReturnReversal),
            "adjustment" | "ajuste" => Ok(MovementReason::Adjustment),
            "loss" | "perdida" | "p\u{e9}rdida" => Ok(MovementReason::Loss),
            "adjustment_out" => Ok(MovementReason::AdjustmentOut),
            "adjustment_reversal" => Ok(MovementReason::AdjustmentReversal),
            "adjustment_out_reversal" => Ok(MovementReason::AdjustmentOutReversal),
            "loss_reversal" => Ok(MovementReason::LossReversal),
            other => Err(format!(
                "unknown reason: {other:?} (valid: purchase, sale, return, purchase_return, credit_note_reversal, purchase_return_reversal, adjustment, loss, adjustment_out, adjustment_reversal, adjustment_out_reversal, loss_reversal)"
            )),
        }
    }
}

/// Which document produced a stock movement, if any.
///
/// Mirrors the five nullable document foreign keys on `stock_movements`.
/// Document writers set only the column matching their document type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StockMovementSource {
    Manual,
    Sale(Uuid),
    Purchase(Uuid),
    CreditNote(Uuid),
    PurchaseReturn(Uuid),
    StockAdjustment(Uuid),
}

impl StockMovementSource {
    pub fn sale_id(self) -> Option<Uuid> {
        match self {
            Self::Sale(id) => Some(id),
            _ => None,
        }
    }

    pub fn purchase_id(self) -> Option<Uuid> {
        match self {
            Self::Purchase(id) => Some(id),
            _ => None,
        }
    }

    pub fn credit_note_id(self) -> Option<Uuid> {
        match self {
            Self::CreditNote(id) => Some(id),
            _ => None,
        }
    }

    pub fn purchase_return_id(self) -> Option<Uuid> {
        match self {
            Self::PurchaseReturn(id) => Some(id),
            _ => None,
        }
    }

    pub fn stock_adjustment_id(self) -> Option<Uuid> {
        match self {
            Self::StockAdjustment(id) => Some(id),
            _ => None,
        }
    }
}

/// A product group as stored in the DB.
///
/// One row above `products` (1:N), so variants of one retail item or the
/// cross-reference equivalents of one part share a name without a variant
/// table: `products` stays the atomic sellable/stockable SKU. The group policies
/// are [`ProductGroup::share_cost`], [`ProductGroup::share_price`] and
/// [`ProductGroup::share_category`]; the shared values themselves stay derived
/// from the members.
#[derive(Debug, Clone)]
pub struct ProductGroup {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    /// When true the group's members share one cost. Enforced by the cost
    /// propagation rules, never by a stored cost on this row.
    pub share_cost: bool,
    /// When true the group's members share one sale price. Enforced by the
    /// price propagation rules, never by a stored price on this row.
    pub share_price: bool,
    /// When true the group's members share one category. Enforced by the
    /// category propagation rules, never by a stored category on this row.
    pub share_category: bool,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A group plus how many products belong to it.
///
/// `member_count` is a query result, never a stored column: a counter would
/// have to be kept in step with every assignment.
#[derive(Debug, Clone)]
pub struct ProductGroupWithMemberCount {
    pub group: ProductGroup,
    pub member_count: i64,
}

/// The group a product belongs to, in the shape a product response carries it.
///
/// Deliberately small: enough to render membership (and the shared-cost,
/// shared-price and shared-category badges) without a second request.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ProductGroupSummary {
    pub id: Uuid,
    pub name: String,
    pub share_cost: bool,
    pub share_price: bool,
    pub share_category: bool,
}

/// A product category as stored in the DB.
///
/// Flat 1:N taxonomy above `products` so both stockable products and services
/// can be organized and filtered without affecting per-SKU tables or groups.
#[derive(Debug, Clone)]
pub struct Category {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A category plus how many products (and services) belong to it.
///
/// `product_count` is a query result, never a stored column.
#[derive(Debug, Clone)]
pub struct CategoryWithProductCount {
    pub category: Category,
    pub product_count: i64,
}

/// The category a product or service belongs to, in the shape a product
/// response carries it.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct CategorySummary {
    pub id: Uuid,
    pub name: String,
}

/// A product unit of measure as stored in the DB.
///
/// Flat configuration table, like [`Category`]: `code` is the short symbol
/// (`g`, `kg`) and `name` is the operator-facing label. Both are unique
/// case-insensitively across active and inactive rows. `code` and
/// `allows_fractional` are immutable after creation (also enforced by the
/// DB trigger from migration 0016).
#[derive(Debug, Clone)]
pub struct ProductUnit {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub allows_fractional: bool,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A unit plus how many products carry it.
///
/// `product_count` is a query result, never a stored column.
#[derive(Debug, Clone)]
pub struct ProductUnitWithProductCount {
    pub unit: ProductUnit,
    pub product_count: i64,
}

/// The unit a product is measured in, in the shape a product response
/// carries it.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ProductUnitSummary {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub allows_fractional: bool,
}

/// What a catalog search hit is.
///
/// Flat, beside the hit's payload fields, so the OpenAPI and TypeScript types
/// stay simple (D2): a client discriminates on this instead of on which of the
/// payload fields is null.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CatalogItemKind {
    /// A group together with its equivalent variants.
    Group,
    /// A standalone catalog item: a product or a service in no group.
    Product,
}

/// One hit of the catalog search: a group with its equivalents, or a standalone
/// catalog item.
///
/// The two shapes share one flat type because a client renders the same card
/// for both; `group` and `product` are the payload of each kind and
/// `matched_product_id` says which variant the operator's text hit.
#[derive(Debug, Clone)]
pub struct CatalogItem {
    pub kind: CatalogItemKind,
    /// The matched group. Present exactly when [`CatalogItem::kind`] is
    /// [`CatalogItemKind::Group`].
    pub group: Option<ProductGroupSummary>,
    /// The matched standalone item. Present exactly when
    /// [`CatalogItem::kind`] is [`CatalogItemKind::Product`].
    pub product: Option<ProductWithStock>,
    /// The variant whose name, SKU, or barcode matched. `None` for a standalone
    /// item and for a group matched only by its own name.
    pub matched_product_id: Option<Uuid>,
    /// The group's active equivalents, each with calculated stock and pricing.
    /// Empty for a standalone item.
    pub members: Vec<ProductWithStock>,
}

/// Catalog item as stored in the DB. No stock field: stock is calculated.
///
/// `cost` and `price` are the two numbers an operator edits. There is no stored
/// markup percent: see [`Product::markup_percent`].
#[derive(Debug, Clone)]
pub struct Product {
    pub id: Uuid,
    pub kind: ProductKind,
    pub sku: Option<String>,
    pub barcode: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub cost: Option<Decimal>,
    pub price: Option<Decimal>,
    pub min_stock: Option<Decimal>,
    /// Paired stock upper bound: both `min_stock` and `max_stock` are null or
    /// both are present, with `max_stock >= min_stock >= 0`.
    pub max_stock: Option<Decimal>,
    /// The group this variant belongs to. `None` for a standalone product and
    /// for every service: a group never mixes stockable products with services.
    pub group_id: Option<Uuid>,
    /// Optional category organizing this product or service.
    pub category_id: Option<Uuid>,
    /// Unit of measure this product or service is measured in. Always
    /// present: the column is `NOT NULL` with the seeded `unit` fallback as
    /// its default.
    pub unit_id: Uuid,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Product {
    /// The markup percent implied by [`Product::cost`] and [`Product::price`].
    ///
    /// Derived, never stored: a third stored number could disagree with the two
    /// an operator actually edits. `None` when either is missing, or when the
    /// cost is zero — a percentage of nothing is not a margin.
    ///
    /// `checked_*` rather than arithmetic operators: a value near
    /// `numeric(12,2)`'s ceiling must be a 422, not a panic.
    pub fn markup_percent(&self) -> Option<Decimal> {
        let cost = self.cost?;
        let price = self.price?;
        if cost.is_zero() {
            return None;
        }
        price
            .checked_sub(cost)?
            .checked_mul(Decimal::ONE_HUNDRED)?
            .checked_div(cost)
    }
}

/// Product + calculated stock. `stock` is `None` for services: it is not zero,
/// it is "not applicable". That distinction matters in the API.
#[derive(Debug, Clone)]
pub struct ProductWithStock {
    pub product: Product,
    pub stock: Option<Decimal>,
    /// Unit cost of the last completed purchase of this product, if any. The
    /// manual [`Product::cost`] is never written from a purchase, so this is
    /// what the UI compares it against to warn about a drifted cost.
    pub last_purchase_unit_cost: Option<Decimal>,
    /// The joined group summary, present exactly when [`Product::group_id`] is:
    /// the foreign key guarantees the group row exists.
    pub group: Option<ProductGroupSummary>,
    /// The joined category summary, present exactly when
    /// [`Product::category_id`] is: the foreign key guarantees the row exists.
    pub category: Option<CategorySummary>,
    /// The joined unit summary. `products.unit_id` is `NOT NULL`, so every
    /// product carries one: the foreign key guarantees the row exists.
    pub unit: ProductUnitSummary,
}

/// Whether the product is below the minimum.
///
/// A product without `min_stock` configured is never low: there is no threshold
/// to violate. Neither is a service, because it does not track stock.
pub fn is_low_stock(product: &Product, stock: Option<Decimal>) -> Option<bool> {
    let (min_stock, stock) = (product.min_stock?, stock?);
    Some(stock <= min_stock)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn only_products_track_stock() {
        assert!(ProductKind::Product.tracks_stock());
        assert!(!ProductKind::Service.tracks_stock());
    }

    #[test]
    fn entry_reasons_add_and_exit_reasons_subtract() {
        assert_eq!(MovementReason::Purchase.sign(), 1);
        assert_eq!(MovementReason::Return.sign(), 1);
        assert_eq!(MovementReason::PurchaseReturnReversal.sign(), 1);
        assert_eq!(MovementReason::Adjustment.sign(), 1);
        assert_eq!(MovementReason::LossReversal.sign(), 1);
        assert_eq!(MovementReason::AdjustmentOutReversal.sign(), 1);
        assert_eq!(MovementReason::Sale.sign(), -1);
        assert_eq!(MovementReason::PurchaseReturn.sign(), -1);
        assert_eq!(MovementReason::CreditNoteReversal.sign(), -1);
        assert_eq!(MovementReason::Loss.sign(), -1);
        assert_eq!(MovementReason::AdjustmentOut.sign(), -1);
        assert_eq!(MovementReason::AdjustmentReversal.sign(), -1);
    }

    #[test]
    fn return_reasons_are_not_manual() {
        assert!(MovementReason::Purchase.is_manual());
        assert!(MovementReason::Sale.is_manual());
        assert!(MovementReason::Adjustment.is_manual());
        assert!(MovementReason::Loss.is_manual());
        assert!(!MovementReason::Return.is_manual());
        assert!(!MovementReason::PurchaseReturn.is_manual());
        assert!(!MovementReason::CreditNoteReversal.is_manual());
        assert!(!MovementReason::PurchaseReturnReversal.is_manual());
        assert!(!MovementReason::AdjustmentOut.is_manual());
        assert!(!MovementReason::AdjustmentReversal.is_manual());
        assert!(!MovementReason::AdjustmentOutReversal.is_manual());
        assert!(!MovementReason::LossReversal.is_manual());
    }

    #[test]
    fn signed_effect_never_changes_the_stored_quantity() {
        // Stored quantity is always positive; the sign is derived.
        let qty = dec!(3.5);
        assert_eq!(MovementReason::Sale.signed_effect(qty), dec!(-3.5));
        assert_eq!(
            MovementReason::PurchaseReturn.signed_effect(qty),
            dec!(-3.5)
        );
        assert_eq!(
            MovementReason::CreditNoteReversal.signed_effect(qty),
            dec!(-3.5)
        );
        assert_eq!(MovementReason::Purchase.signed_effect(qty), dec!(3.5));
        // Returned goods add stock: the return is the correction of a sale.
        assert_eq!(MovementReason::Return.signed_effect(qty), dec!(3.5));
        assert_eq!(
            MovementReason::PurchaseReturnReversal.signed_effect(qty),
            dec!(3.5)
        );
    }

    #[test]
    fn enums_parse_from_expected_spellings() {
        assert_eq!(
            ProductKind::from_str("producto").unwrap(),
            ProductKind::Product
        );
        assert_eq!(
            ProductKind::from_str("SERVICE").unwrap(),
            ProductKind::Service
        );
        assert!(ProductKind::from_str("insumo").is_err());

        assert_eq!(
            MovementReason::from_str("venta").unwrap(),
            MovementReason::Sale
        );
        assert_eq!(
            MovementReason::Return.as_str().parse::<MovementReason>(),
            Ok(MovementReason::Return)
        );
        assert_eq!(
            MovementReason::CreditNoteReversal
                .as_str()
                .parse::<MovementReason>(),
            Ok(MovementReason::CreditNoteReversal)
        );
        assert_eq!(
            MovementReason::PurchaseReturnReversal
                .as_str()
                .parse::<MovementReason>(),
            Ok(MovementReason::PurchaseReturnReversal)
        );
        assert_eq!(
            MovementReason::from_str("p\u{e9}rdida").unwrap(),
            MovementReason::Loss
        );
        assert!(MovementReason::from_str("merma").is_err());
    }

    #[test]
    fn markup_percent_is_the_ratio_of_price_to_cost() {
        let mut product = Product {
            id: Uuid::now_v7(),
            kind: ProductKind::Product,
            sku: None,
            barcode: None,
            name: "Harina".into(),
            description: None,
            cost: Some(dec!(100)),
            price: Some(dec!(135)),
            min_stock: None,
            max_stock: None,
            group_id: None,
            category_id: None,
            unit_id: Uuid::now_v7(),
            is_active: true,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };

        assert_eq!(product.markup_percent(), Some(dec!(35)));

        // Selling below cost is a negative markup, not an error: a clearance
        // price is a real decision and the API accepts it.
        product.price = Some(dec!(80));
        assert_eq!(product.markup_percent(), Some(dec!(-20)));

        // No percentage of an unknown or zero basis.
        product.price = None;
        assert_eq!(product.markup_percent(), None);
        product.price = Some(dec!(100));
        product.cost = None;
        assert_eq!(product.markup_percent(), None);
        product.cost = Some(Decimal::ZERO);
        assert_eq!(product.markup_percent(), None);
    }

    #[test]
    fn low_stock_requires_threshold_and_applicable_stock() {
        let mut product = Product {
            id: Uuid::now_v7(),
            kind: ProductKind::Product,
            sku: None,
            barcode: None,
            name: "Harina".into(),
            description: None,
            cost: Some(dec!(80)),
            price: Some(dec!(100)),
            min_stock: None,
            max_stock: None,
            group_id: None,
            category_id: None,
            unit_id: Uuid::now_v7(),
            is_active: true,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };

        // No configured threshold: no alert is possible.
        assert_eq!(is_low_stock(&product, Some(dec!(0))), None);

        product.min_stock = Some(dec!(5));
        assert_eq!(is_low_stock(&product, Some(dec!(3))), Some(true));
        assert_eq!(is_low_stock(&product, Some(dec!(5))), Some(true));
        assert_eq!(is_low_stock(&product, Some(dec!(6))), Some(false));
        // Service: stock does not apply, never alerts.
        assert_eq!(is_low_stock(&product, None), None);
    }
}
