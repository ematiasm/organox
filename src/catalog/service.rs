//! Catalog use cases.
//!
//! Business rules that live here and nowhere else:
//!  * a service has no stock movements;
//!  * an outflow cannot leave stock negative;
//!  * a product with movements is deactivated, not deleted;
//!  * stock verification and movement creation happen in the same transaction.

use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use super::model::{MovementReason, ProductGroupWithMemberCount, ProductKind, ProductWithStock};
use super::repository::{
    self, GroupUpdate, MovementRow, NewGroup, NewMovement, NewProduct, ProductUpdate, RepoError,
};
use super::validation::{self, ValidationError};
use crate::money::{MAX_UNIT_PRICE, round_money};

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error(transparent)]
    Validation(#[from] ValidationError),

    #[error("the SKU is already in use")]
    SkuTaken,

    #[error("product not found")]
    NotFound,

    #[error("insufficient stock: available {}, requested {}", normalize_quantity(*available), normalize_quantity(*requested))]
    InsufficientStock {
        available: Decimal,
        requested: Decimal,
    },

    #[error("internal catalog error")]
    Internal(#[from] RepoError),
}

pub struct CreateProductInput {
    pub kind: ProductKind,
    pub sku: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub cost: Option<Decimal>,
    pub price: Option<Decimal>,
    /// States the sale price the other way round. Never stored.
    pub markup_percent: Option<Decimal>,
    pub min_stock: Option<Decimal>,
}

pub async fn create_product(
    pool: &PgPool,
    input: CreateProductInput,
) -> Result<Uuid, CatalogError> {
    create_product_with_group(pool, input, None).await
}

/// [`create_product`], plus the group the product joins on creation.
///
/// Membership is validated before the row exists: a rejected assignment must
/// not leave a product behind. Cost inheritance inside a `share_cost` group is
/// a separate rule and does not happen here; this only records membership.
pub async fn create_product_with_group(
    pool: &PgPool,
    input: CreateProductInput,
    group_id: Option<Uuid>,
) -> Result<Uuid, CatalogError> {
    let name = validation::validate_name(&input.name)?;
    let sku = validation::validate_sku(input.sku.as_deref())?;
    let price = validation::validate_price(input.price)?;
    let cost = validation::validate_cost(input.cost)?;
    let markup_percent = validation::validate_markup_percent(input.markup_percent)?;
    let min_stock = validation::validate_min_stock(input.min_stock)?;

    // A new row has nothing stored, so only the request can drive the pair.
    let (cost, price) = resolve_cost_and_price(None, None, cost, price, markup_percent)?;

    // A service cannot have minimum stock: it has no stock. The DB enforces
    // this with a CHECK, so reject it here to give a useful message rather
    // than leave the engine as the only defense.
    if input.kind == ProductKind::Service && min_stock.is_some() {
        return Err(ValidationError::ServiceHasNoStock.into());
    }

    ensure_group_assignable(pool, input.kind, group_id).await?;

    let id = repository::create_product(
        pool,
        NewProduct {
            kind: input.kind,
            sku: sku.as_deref(),
            name: &name,
            description: input.description.as_deref(),
            cost,
            price,
            min_stock,
            group_id,
        },
    )
    .await
    .map_err(map_repo_error)?;

    Ok(id)
}

/// A page of products and how many the filters match in total.
#[allow(clippy::too_many_arguments)]
pub async fn list_products(
    pool: &PgPool,
    kind: Option<ProductKind>,
    include_inactive: bool,
    search: Option<&str>,
    group_id: Option<Uuid>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ProductWithStock>, i64), CatalogError> {
    // Defensive cap: a `limit` of 10 million is a per-query DoS.
    let limit = limit.clamp(1, 200);
    let offset = offset.max(0);

    let search = search.map(str::trim).filter(|s| !s.is_empty());
    // Escaped here, once, so the SQL binds a finished pattern: `%` and `_`
    // typed by an operator are text, not wildcards.
    let pattern = search.map(crate::search::contains);

    let (items, total) = repository::list_products(
        pool,
        kind,
        include_inactive,
        pattern.as_deref(),
        group_id,
        limit,
        offset,
    )
    .await
    .map_err(map_repo_error)?;

    // An offset past the last product returns an empty page, and a page with no
    // rows carries no `COUNT(*) OVER ()` value. Re-count so a stale page link
    // reports the real total instead of claiming the catalog is empty.
    let total = if total < 0 {
        repository::count_products(pool, kind, include_inactive, pattern.as_deref(), group_id)
            .await
            .map_err(map_repo_error)?
    } else {
        total
    };

    Ok((items, total))
}

pub async fn get_product(pool: &PgPool, id: Uuid) -> Result<ProductWithStock, CatalogError> {
    repository::find_product(pool, id)
        .await
        .map_err(map_repo_error)?
        .ok_or(CatalogError::NotFound)
}

pub struct UpdateProductInput {
    pub sku: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub cost: Option<Decimal>,
    pub price: Option<Decimal>,
    /// States the sale price the other way round. Never stored.
    pub markup_percent: Option<Decimal>,
    pub min_stock: Option<Decimal>,
    pub is_active: Option<bool>,
}

pub async fn update_product(
    pool: &PgPool,
    id: Uuid,
    input: UpdateProductInput,
) -> Result<(), CatalogError> {
    update_product_with_group(pool, id, input, None).await
}

/// [`update_product`], plus the tri-state membership change of a product PATCH.
///
/// `group_id` states the three cases D1 requires: `None` leaves membership
/// untouched, `Some(None)` removes the product from its group, and
/// `Some(Some(id))` assigns or moves it. The target group is validated inside
/// the same transaction that locks the product row, so a rejection leaves the
/// stored row untouched.
pub async fn update_product_with_group(
    pool: &PgPool,
    id: Uuid,
    input: UpdateProductInput,
    group_id: Option<Option<Uuid>>,
) -> Result<(), CatalogError> {
    let mut tx = pool.begin().await.map_err(RepoError::Database)?;

    // Lock the priced row before deriving from it: a concurrent explicit price
    // edit must commit first, so this request cannot overwrite it with a price
    // calculated from a stale pair.
    let existing = sqlx::query!(
        r#"SELECT kind AS "kind: ProductKind", cost, price
           FROM products WHERE id = $1 FOR UPDATE"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(RepoError::Database)?
    .ok_or(CatalogError::NotFound)?;

    let name = input
        .name
        .as_deref()
        .map(validation::validate_name)
        .transpose()?;
    let sku = match input.sku.as_deref() {
        Some(raw) => validation::validate_sku(Some(raw))?,
        None => None,
    };
    let price = validation::validate_price(input.price)?;
    let cost = validation::validate_cost(input.cost)?;
    let markup_percent = validation::validate_markup_percent(input.markup_percent)?;
    let min_stock = validation::validate_min_stock(input.min_stock)?;

    if existing.kind == ProductKind::Service && min_stock.is_some() {
        return Err(ValidationError::ServiceHasNoStock.into());
    }

    // Omitted is "unchanged"; an explicit null is "clear". Only a target id
    // needs the group rules, and clearing never does.
    let (group_id_changed, group_id_value) = match group_id {
        None => (false, None),
        Some(None) => (true, None),
        Some(Some(target)) => {
            ensure_group_assignable(&mut *tx, existing.kind, Some(target)).await?;
            (true, Some(target))
        }
    };

    // The stored pair decides what a lone cost edit means: it either keeps the
    // margin this row already had or leaves the price alone.
    let (cost, price) =
        resolve_cost_and_price(existing.cost, existing.price, cost, price, markup_percent)?;

    repository::update_product(
        &mut *tx,
        id,
        ProductUpdate {
            sku: sku.as_deref(),
            name: name.as_deref(),
            description: input.description.as_deref(),
            cost,
            price,
            min_stock,
            is_active: input.is_active,
            group_id_changed,
            group_id_value,
        },
    )
    .await
    .map_err(map_repo_error)?;

    tx.commit().await.map_err(RepoError::Database)?;
    Ok(())
}

/// Reject a membership the group rules forbid, before anything is written.
///
/// Three rules, each with its own message because each one is fixed
/// differently: a service can never join a group, an unknown id is a typo, and
/// an inactive group has to be reactivated first.
async fn ensure_group_assignable<'e, E>(
    executor: E,
    kind: ProductKind,
    group_id: Option<Uuid>,
) -> Result<(), CatalogError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let Some(group_id) = group_id else {
        return Ok(());
    };
    if kind == ProductKind::Service {
        return Err(ValidationError::ServiceInGroup.into());
    }

    let is_active = repository::group_is_active(executor, group_id)
        .await
        .map_err(map_repo_error)?
        .ok_or(ValidationError::GroupNotFound)?;
    if !is_active {
        return Err(ValidationError::GroupInactive.into());
    }
    Ok(())
}

pub async fn deactivate_product(pool: &PgPool, id: Uuid) -> Result<(), CatalogError> {
    repository::deactivate_product(pool, id)
        .await
        .map_err(map_repo_error)
}

// --- Product groups -----------------------------------------------------

pub struct CreateGroupInput {
    pub name: String,
    pub description: Option<String>,
    pub share_cost: bool,
}

/// Create a group and return it, so the caller never has to re-read the row it
/// just wrote.
pub async fn create_group(
    pool: &PgPool,
    input: CreateGroupInput,
) -> Result<ProductGroupWithMemberCount, CatalogError> {
    // A group is named like a product: the same rule, the same 422.
    let name = validation::validate_name(&input.name)?;

    let id = repository::create_group(
        pool,
        NewGroup {
            name: &name,
            description: input.description.as_deref(),
            share_cost: input.share_cost,
        },
    )
    .await
    .map_err(map_repo_error)?;

    get_group(pool, id).await
}

/// A page of groups and how many the filters match in total.
pub async fn list_groups(
    pool: &PgPool,
    include_inactive: bool,
    search: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ProductGroupWithMemberCount>, i64), CatalogError> {
    // The same clamp as the product list: a `limit` of 10 million is a DoS.
    let limit = limit.clamp(1, 200);
    let offset = offset.max(0);

    let search = search.map(str::trim).filter(|s| !s.is_empty());
    let pattern = search.map(crate::search::contains);

    let (items, total) =
        repository::list_groups(pool, include_inactive, pattern.as_deref(), limit, offset)
            .await
            .map_err(map_repo_error)?;

    // An offset past the last group returns an empty page, which carries no
    // `COUNT(*) OVER ()` value: re-count so a stale page link reports the real
    // total instead of claiming there are no groups.
    let total = if total < 0 {
        repository::count_groups(pool, include_inactive, pattern.as_deref())
            .await
            .map_err(map_repo_error)?
    } else {
        total
    };

    Ok((items, total))
}

pub async fn get_group(
    pool: &PgPool,
    id: Uuid,
) -> Result<ProductGroupWithMemberCount, CatalogError> {
    repository::find_group(pool, id)
        .await
        .map_err(map_repo_error)?
        .ok_or(CatalogError::NotFound)
}

/// A group together with its members, which is what the detail route returns.
pub struct GroupDetail {
    pub group: ProductGroupWithMemberCount,
    /// Every member, inactive ones included: deactivating a variant hides it
    /// from the catalog, not from its group.
    pub members: Vec<ProductWithStock>,
}

pub async fn get_group_detail(pool: &PgPool, id: Uuid) -> Result<GroupDetail, CatalogError> {
    let group = get_group(pool, id).await?;
    let members = repository::list_group_members(pool, id)
        .await
        .map_err(map_repo_error)?;
    Ok(GroupDetail { group, members })
}

pub struct UpdateGroupInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub share_cost: Option<bool>,
    pub is_active: Option<bool>,
}

/// Update only the fields sent.
///
/// Enabling `share_cost` on members with divergent costs is a cost write and is
/// rejected or unified by the propagation rules, not here: this route changes
/// the flag and nothing else.
pub async fn update_group(
    pool: &PgPool,
    id: Uuid,
    input: UpdateGroupInput,
) -> Result<(), CatalogError> {
    let name = input
        .name
        .as_deref()
        .map(validation::validate_name)
        .transpose()?;

    repository::update_group(
        pool,
        id,
        GroupUpdate {
            name: name.as_deref(),
            description: input.description.as_deref(),
            share_cost: input.share_cost,
            is_active: input.is_active,
        },
    )
    .await
    .map_err(map_repo_error)
}

pub async fn deactivate_group(pool: &PgPool, id: Uuid) -> Result<(), CatalogError> {
    repository::deactivate_group(pool, id)
        .await
        .map_err(map_repo_error)
}

pub struct RecordMovementInput {
    pub product_id: Uuid,
    pub reason: MovementReason,
    pub quantity: Decimal,
    pub unit_cost: Option<Decimal>,
    pub note: Option<String>,
    pub actor_id: Uuid,
}

/// Record a stock movement.
///
/// Available stock verification and the INSERT run in the **same transaction**
/// with `SELECT ... FOR UPDATE` on the product. Without this, two simultaneous
/// sales of the last unit can both succeed: each reads stock before the other
/// commits.
pub async fn record_movement(
    pool: &PgPool,
    input: RecordMovementInput,
) -> Result<Uuid, CatalogError> {
    if !input.reason.is_manual() {
        return Err(ValidationError::NonManualReason {
            reason: input.reason,
        }
        .into());
    }
    let quantity = validation::validate_quantity(input.quantity)?;
    let unit_cost = validation::validate_unit_cost(input.unit_cost)?;
    let note = validation::validate_note(input.note.as_deref())?;

    let mut tx = pool.begin().await.map_err(RepoError::Database)?;

    // Lock the product row until commit: serialize concurrent outflows for
    // this product. The cost is per-product contention, not global; the right
    // price to pay for not selling nonexistent stock.
    let kind = sqlx::query_scalar!(
        r#"SELECT kind AS "kind: ProductKind" FROM products WHERE id = $1 FOR UPDATE"#,
        input.product_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(RepoError::Database)?
    .ok_or(CatalogError::NotFound)?;

    if !kind.tracks_stock() {
        return Err(ValidationError::ServiceHasNoStock.into());
    }

    // If the movement subtracts, it cannot leave stock negative.
    if input.reason.sign() < 0 {
        let current: Decimal = sqlx::query_scalar!(
            r#"
            SELECT COALESCE(SUM(
                CASE reason
                    WHEN 'purchase'        THEN quantity
                    WHEN 'return'          THEN quantity
                    WHEN 'adjustment'      THEN quantity
                    WHEN 'sale'            THEN -quantity
                    WHEN 'purchase_return' THEN -quantity
                    WHEN 'loss'            THEN -quantity
                END
            ), 0) AS "stock!"
            FROM stock_movements
            WHERE product_id = $1
            "#,
            input.product_id
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(RepoError::Database)?;

        if current < quantity {
            return Err(CatalogError::InsufficientStock {
                available: current,
                requested: quantity,
            });
        }
    }

    let id = repository::insert_movement(
        &mut *tx,
        NewMovement {
            product_id: input.product_id,
            reason: input.reason,
            quantity,
            unit_cost,
            note: note.as_deref(),
            created_by: Some(input.actor_id),
        },
    )
    .await
    .map_err(map_repo_error)?;

    tx.commit().await.map_err(RepoError::Database)?;

    Ok(id)
}

pub async fn list_movements(
    pool: &PgPool,
    product_id: Uuid,
    limit: i64,
) -> Result<Vec<MovementRow>, CatalogError> {
    // Proving the product exists first turns a typo in the id into a 404
    // instead of an empty list that looks like "this product never moved".
    let limit = limit.clamp(1, 200);
    if !repository::product_exists(pool, product_id)
        .await
        .map_err(map_repo_error)?
    {
        return Err(CatalogError::NotFound);
    }
    repository::list_movements(pool, product_id, limit)
        .await
        .map_err(map_repo_error)
}

/// Remove zeros added by `numeric(12,3)` on `SUM`, so error messages show
/// `12.5`, not `12.500`, just like the API.
fn normalize_quantity(value: Decimal) -> String {
    value.normalize().to_string()
}

/// Resolve the cost and sale price a product write persists.
///
/// The row stores [`model::Product::cost`] and [`model::Product::price`]. The
/// markup percent is never stored: it is their ratio, computed on read. Because
/// three numbers describe two stored values, only one side of the price may
/// drive a write:
///
/// | the request names | what happens |
/// |---|---|
/// | `cost` only | the sale price keeps the exact ratio it had to the old cost |
/// | `price` only | the price is written; the percent follows it on read |
/// | `markup_percent` only | `price = round(cost * (1 + markup/100))` |
/// | `cost` and `markup_percent` | the same, with the cost being written now |
/// | `price` and `markup_percent` | rejected: they state the sale price twice |
///
/// `None` means "leave as stored", matching the repository's `COALESCE`.
fn resolve_cost_and_price(
    stored_cost: Option<Decimal>,
    stored_price: Option<Decimal>,
    input_cost: Option<Decimal>,
    input_price: Option<Decimal>,
    input_markup_percent: Option<Decimal>,
) -> Result<(Option<Decimal>, Option<Decimal>), ValidationError> {
    if input_price.is_some() && input_markup_percent.is_some() {
        return Err(ValidationError::AmbiguousPriceInput);
    }

    let price = match input_markup_percent {
        Some(markup) => {
            // A cost sent in the same request wins over the stored one: the
            // operator states both facts at once and they must agree.
            let basis = input_cost
                .or(stored_cost)
                .filter(|cost| !cost.is_zero())
                .ok_or(ValidationError::MarkupNeedsCost)?;
            Some(price_from_markup(basis, markup)?)
        }
        None => match (input_price, input_cost) {
            (Some(price), _) => Some(price),
            // A cost edit keeps the margin the product already had. Dividing
            // the old pair preserves the ratio exactly; reusing a rounded
            // percent would move the price by a cent for no reason.
            (None, Some(new_cost)) => match (stored_cost, stored_price) {
                (Some(old_cost), Some(old_price)) if !old_cost.is_zero() => {
                    Some(price_from_ratio(new_cost, old_cost, old_price)?)
                }
                // The first cost for a row that already had a price (a catalog
                // that predates `cost`): the price is an existing decision and
                // must not move just because the cost is now recorded.
                _ => None,
            },
            (None, None) => None,
        },
    };

    Ok((input_cost, price))
}

/// `cost * (1 + markup/100)`, rounded once to cents.
fn price_from_markup(cost: Decimal, markup_percent: Decimal) -> Result<Decimal, ValidationError> {
    let hundred = Decimal::ONE_HUNDRED;
    let with_markup = hundred
        .checked_add(markup_percent)
        .ok_or_else(price_too_large)?;
    let scaled = cost.checked_mul(with_markup).ok_or_else(price_too_large)?;
    let exact = scaled.checked_div(hundred).ok_or_else(price_too_large)?;
    checked_price(exact)
}

/// `new_cost * old_price / old_cost`, rounded once to cents.
fn price_from_ratio(
    new_cost: Decimal,
    old_cost: Decimal,
    old_price: Decimal,
) -> Result<Decimal, ValidationError> {
    let scaled = new_cost
        .checked_mul(old_price)
        .ok_or_else(price_too_large)?;
    let exact = scaled.checked_div(old_cost).ok_or_else(price_too_large)?;
    checked_price(exact)
}

/// Apply the `numeric(12,2)` ceiling to a derived value, so a markup that would
/// not fit becomes a 422 instead of a Postgres `22003`.
fn checked_price(exact: Decimal) -> Result<Decimal, ValidationError> {
    let rounded = round_money(exact);
    if rounded > MAX_UNIT_PRICE {
        return Err(price_too_large());
    }
    Ok(rounded)
}

fn price_too_large() -> ValidationError {
    ValidationError::PriceTooLarge {
        max: MAX_UNIT_PRICE,
    }
}

fn map_repo_error(err: RepoError) -> CatalogError {
    match err {
        RepoError::NotFound => CatalogError::NotFound,
        RepoError::SkuTaken => CatalogError::SkuTaken,
        other => CatalogError::Internal(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn a_cost_edit_keeps_the_margin_the_product_already_had() {
        // 100 -> 135 is a 35% markup; doubling the cost must double the price.
        let resolved = resolve_cost_and_price(
            Some(dec!(100)),
            Some(dec!(135)),
            Some(dec!(200)),
            None,
            None,
        )
        .unwrap();
        assert_eq!(resolved, (Some(dec!(200)), Some(dec!(270))));
    }

    #[test]
    fn a_cost_edit_preserves_the_exact_ratio_before_rounding_once() {
        // 3 -> 10 is 233.33...%; a rounded percent would give 13.32 or 13.34.
        let resolved =
            resolve_cost_and_price(Some(dec!(3)), Some(dec!(10)), Some(dec!(4)), None, None)
                .unwrap();
        assert_eq!(resolved, (Some(dec!(4)), Some(dec!(13.33))));
    }

    #[test]
    fn a_first_cost_on_a_priced_row_does_not_move_the_price() {
        // The catalog predates `cost`: adding it to an existing price is data
        // entry, not a repricing.
        let resolved =
            resolve_cost_and_price(None, Some(dec!(100)), Some(dec!(40)), None, None).unwrap();
        assert_eq!(resolved, (Some(dec!(40)), None));
    }

    #[test]
    fn a_zero_previous_cost_cannot_state_a_ratio() {
        let resolved =
            resolve_cost_and_price(Some(dec!(0)), Some(dec!(100)), Some(dec!(40)), None, None)
                .unwrap();
        assert_eq!(resolved, (Some(dec!(40)), None));
    }

    #[test]
    fn a_markup_edit_prices_from_the_stored_cost() {
        let resolved =
            resolve_cost_and_price(Some(dec!(100)), Some(dec!(100)), None, None, Some(dec!(35)))
                .unwrap();
        assert_eq!(resolved, (None, Some(dec!(135))));
    }

    #[test]
    fn a_markup_edit_rounds_the_derived_price_once() {
        // 3 * 1.3333 = 3.9999: the operator sees 4.00, not 3.99.
        let resolved =
            resolve_cost_and_price(Some(dec!(3)), Some(dec!(3)), None, None, Some(dec!(33.33)))
                .unwrap();
        assert_eq!(resolved, (None, Some(dec!(4.00))));
    }

    #[test]
    fn a_zero_markup_sells_at_cost() {
        let resolved =
            resolve_cost_and_price(Some(dec!(100)), None, None, None, Some(dec!(0))).unwrap();
        assert_eq!(resolved, (None, Some(dec!(100))));
    }

    #[test]
    fn a_markup_sent_with_a_new_cost_prices_from_the_new_cost() {
        let resolved = resolve_cost_and_price(
            Some(dec!(100)),
            Some(dec!(135)),
            Some(dec!(200)),
            None,
            Some(dec!(50)),
        )
        .unwrap();
        assert_eq!(resolved, (Some(dec!(200)), Some(dec!(300))));
    }

    #[test]
    fn a_price_edit_never_touches_the_cost() {
        let resolved = resolve_cost_and_price(
            Some(dec!(100)),
            Some(dec!(135)),
            None,
            Some(dec!(149.99)),
            None,
        )
        .unwrap();
        assert_eq!(resolved, (None, Some(dec!(149.99))));
    }

    #[test]
    fn naming_no_price_field_writes_neither() {
        let resolved =
            resolve_cost_and_price(Some(dec!(100)), Some(dec!(135)), None, None, None).unwrap();
        assert_eq!(resolved, (None, None));
    }

    #[test]
    fn a_markup_without_a_positive_basis_is_rejected() {
        assert_eq!(
            resolve_cost_and_price(None, Some(dec!(100)), None, None, Some(dec!(35))).unwrap_err(),
            ValidationError::MarkupNeedsCost
        );
        assert_eq!(
            resolve_cost_and_price(Some(dec!(0)), None, None, None, Some(dec!(35))).unwrap_err(),
            ValidationError::MarkupNeedsCost
        );
    }

    #[test]
    fn stating_the_sale_price_twice_is_rejected() {
        assert_eq!(
            resolve_cost_and_price(
                Some(dec!(100)),
                Some(dec!(135)),
                None,
                Some(dec!(140)),
                Some(dec!(40))
            )
            .unwrap_err(),
            ValidationError::AmbiguousPriceInput
        );
    }

    #[test]
    fn a_derived_price_past_the_column_ceiling_is_rejected() {
        let err = resolve_cost_and_price(
            Some(dec!(9_999_999_999.99)),
            None,
            None,
            None,
            Some(dec!(100)),
        )
        .unwrap_err();
        assert_eq!(
            err,
            ValidationError::PriceTooLarge {
                max: MAX_UNIT_PRICE
            }
        );
    }
}
