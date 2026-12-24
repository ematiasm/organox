//! Catalog use cases.
//!
//! Business rules that live here and nowhere else:
//!  * a service has no stock movements;
//!  * an outflow cannot leave stock negative;
//!  * a product with movements is deactivated, not deleted;
//!  * stock verification and movement creation happen in the same transaction.

use rust_decimal::Decimal;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::model::{
    CatalogItem, CategoryWithProductCount, MovementReason, ProductGroupWithMemberCount,
    ProductKind, ProductUnitWithProductCount, ProductWithStock, StockMovementSource,
};
use super::repository::{
    self, CategoryUpdate, GroupUpdate, MovementRow, NewCategory, NewGroup, NewMovement, NewProduct,
    NewUnit, ProductUpdate, RepoError, UnitUpdate,
};
use super::validation::{self, ValidationError};
use crate::money::{MAX_UNIT_PRICE, round_money};

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error(transparent)]
    Validation(#[from] ValidationError),

    #[error("the SKU is already in use")]
    SkuTaken,

    #[error("the barcode is already in use")]
    BarcodeTaken,

    #[error("the category name is already in use")]
    CategoryNameTaken,

    #[error("the unit code is already in use")]
    UnitCodeTaken,

    #[error("the unit name is already in use")]
    UnitNameTaken,

    #[error("the fallback unit cannot be deactivated")]
    UnitIsFallback,

    #[error("product not found")]
    NotFound,

    #[error("insufficient stock: available {}, requested {}", normalize_quantity(*available), normalize_quantity(*requested))]
    InsufficientStock {
        available: Decimal,
        requested: Decimal,
    },

    #[error("internal catalog error")]
    Internal(#[from] RepoError),

    /// A cost edit that would spread to the group needs the operator's consent
    /// (S15). The count is what the client has to warn about.
    #[error("the edit also updates {siblings} other variant(s) in the group")]
    GroupSyncNotConfirmed { siblings: i64 },

    /// The guard for the shared sale price: a price edit that would spread to
    /// the group needs the operator's consent (S5).
    #[error("the edit also updates the price of {siblings} other variant(s) in the group")]
    GroupPriceSyncNotConfirmed { siblings: i64 },

    /// The same guard for the shared category: a category edit that would
    /// spread to the group needs the operator's consent (S5).
    #[error("the edit also updates the category of {siblings} other variant(s) in the group")]
    GroupCategorySyncNotConfirmed { siblings: i64 },

    /// The membership the decision was based on moved while this transaction
    /// waited for the group row (D6). No retry loop: the client retries.
    #[error("the product group changed concurrently; retry the request")]
    GroupChangedConcurrently,

    /// `PATCH` to a non-fractional unit for a product with fractional
    /// history (S3/S4).
    #[error(
        "the unit {unit} does not allow fractions and this product already has fractional quantities"
    )]
    FractionalHistoryUnit { unit: String },

    /// A `23514` from the quantity triggers reached the write despite the
    /// Rust pre-checks (a concurrent commit in between). Answered with the
    /// fixed shared message, never the trigger's text (S3).
    #[error("{}", crate::error::QUANTITY_RULE_CONFLICT_MESSAGE)]
    QuantityRuleConflict,
}

pub struct CreateProductInput {
    pub kind: ProductKind,
    pub sku: Option<String>,
    pub barcode: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub cost: Option<Decimal>,
    pub price: Option<Decimal>,
    /// States the sale price the other way round. Never stored.
    pub markup_percent: Option<Decimal>,
    pub min_stock: Option<Decimal>,
    pub max_stock: Option<Decimal>,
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
/// not leave a product behind. A group that shares its cost states one number
/// for all its members, so a create either inherits it (when the request omits
/// `cost`) or is rejected with 422; a create never propagates, because it has
/// no confirmation channel (S18).
///
/// The group row is locked **before** the insert (S13): the member costs the
/// inheritance reads are the ones the locked group serializes.
pub async fn create_product_with_group(
    pool: &PgPool,
    input: CreateProductInput,
    group_id: Option<Uuid>,
) -> Result<Uuid, CatalogError> {
    create_product_with_relations(pool, input, group_id, None).await
}

/// [`create_product`], plus optional group and category assignments on creation.
///
/// Both stockable products and services may be assigned to a category; only
/// stockable products may belong to a product group.
///
/// A group that shares its category states one category for all its members, so
/// a create either inherits it (when the request omits `category_id`) or is
/// rejected with 422, exactly like the shared cost (S6, S18). That inherited
/// value may be "no category": a group whose members all carry none shares that
/// none, and a create that names a category diverges from it (S9).
pub async fn create_product_with_relations(
    pool: &PgPool,
    input: CreateProductInput,
    group_id: Option<Uuid>,
    category_id: Option<Uuid>,
) -> Result<Uuid, CatalogError> {
    create_product_with_relations_and_unit(pool, input, group_id, category_id, None).await
}

/// [`create_product_with_relations`], plus an optional unit assignment.
///
/// `unit_id: None` (the unit was omitted) assigns the seeded `unit`
/// fallback row, whose code the migration fixes. An explicit unit must
/// exist and be active, validated inside the create transaction.
pub async fn create_product_with_relations_and_unit(
    pool: &PgPool,
    input: CreateProductInput,
    group_id: Option<Uuid>,
    mut category_id: Option<Uuid>,
    unit_id: Option<Uuid>,
) -> Result<Uuid, CatalogError> {
    let name = validation::validate_name(&input.name)?;
    let sku = validation::validate_sku(input.sku.as_deref())?;
    let barcode = validation::validate_barcode(input.barcode.as_deref())?;
    let mut price = validation::validate_price(input.price)?;
    let mut cost = validation::validate_cost(input.cost)?;
    let markup_percent = validation::validate_markup_percent(input.markup_percent)?;
    let min_stock = validation::validate_min_stock(input.min_stock)?;
    let max_stock = validation::validate_max_stock(input.max_stock)?;

    // A service cannot have stock bounds: it has no stock. The DB enforces
    // this with a CHECK, so reject it here to give a useful message rather
    // than leave the engine as the only defense.
    if input.kind == ProductKind::Service && (min_stock.is_some() || max_stock.is_some()) {
        return Err(ValidationError::ServiceHasNoStock.into());
    }
    let (min_stock, max_stock) = validation::validate_stock_bounds(min_stock, max_stock)?;

    let mut tx = pool.begin().await.map_err(RepoError::Database)?;

    if let Some(target) = group_id {
        let group = lock_group_to_join(&mut tx, input.kind, target).await?;
        if group.share_cost
            && let Some(shared) = shared_group_cost(&mut tx, target).await?
        {
            match cost {
                // Inherit: the group states the cost, so the request does not
                // have to repeat it.
                None => cost = Some(shared),
                Some(explicit) if explicit == shared => {}
                Some(_) => {
                    return Err(ValidationError::GroupSharedCost { cost: shared }.into());
                }
            }
        }
        // Resolve the sale price from the final cost before the price policy
        // runs: a markup states the price just like `price` does, so both are
        // checked against the group's shared price.
        let (resolved_cost, resolved_price) =
            resolve_cost_and_price(None, None, cost, price, markup_percent)?;
        cost = resolved_cost;
        price = resolved_price;
        // The same inheritance for the shared sale price (S5, S18). A create
        // never propagates, so a price that disagrees with the group's is
        // rejected instead of unifying the target group.
        if group.share_price
            && let Some(shared) = shared_group_price(&mut tx, target).await?
        {
            match price {
                None => price = Some(shared),
                Some(explicit) if explicit == shared => {}
                Some(_) => {
                    return Err(ValidationError::GroupSharedPrice { price: shared }.into());
                }
            }
        }
        // The same inheritance for the shared category (S6, S9). A create never
        // propagates, so a category that disagrees with the group's is rejected
        // instead of unifying the target group. A group whose members all carry
        // no category shares that "none": the product inherits it by staying
        // uncategorized, and a category the request names would diverge.
        if group.share_category {
            match shared_group_category(&mut tx, target).await? {
                SharedGroupCategory::One(shared) => match category_id {
                    // Inherit: the group states the category, so the request does
                    // not have to repeat it.
                    None => category_id = Some(shared.id),
                    Some(explicit) if explicit == shared.id => {}
                    Some(_) => {
                        return Err(ValidationError::GroupSharedCategory {
                            category: shared.name,
                        }
                        .into());
                    }
                },
                SharedGroupCategory::None => {
                    if category_id.is_some() {
                        return Err(ValidationError::GroupSharesNoCategory.into());
                    }
                }
                // Nobody shares anything: no members, or members that disagree.
                // There is no value to inherit and none to diverge from.
                SharedGroupCategory::Unset => {}
            }
        }
    }

    if let Some(target_category) = category_id {
        validate_category_for_assignment(&mut tx, target_category).await?;
    }

    let (unit_id, unit_assignment) = match unit_id {
        Some(target) => {
            let assignment = validate_unit_for_assignment(&mut tx, target).await?;
            (target, assignment)
        }
        None => repository::find_unit_by_code(&mut *tx, "unit")
            .await
            .map_err(map_repo_error)?
            .ok_or(ValidationError::UnitNotFound)?,
    };
    validation::validate_whole_stock_bounds(
        min_stock,
        max_stock,
        &unit_assignment.code,
        unit_assignment.allows_fractional,
    )?;

    // A new row has nothing stored, so only the request can drive the pair.
    // The group branch already resolved it after inheriting the shared cost.
    let (cost, price) = if group_id.is_some() {
        (cost, price)
    } else {
        resolve_cost_and_price(None, None, cost, price, markup_percent)?
    };

    let id = repository::create_product(
        &mut *tx,
        NewProduct {
            kind: input.kind,
            sku: sku.as_deref(),
            barcode: barcode.as_deref(),
            name: &name,
            description: input.description.as_deref(),
            cost,
            price,
            min_stock,
            max_stock,
            group_id,
            category_id,
            unit_id,
        },
    )
    .await
    .map_err(map_repo_error)?;

    tx.commit().await.map_err(RepoError::Database)?;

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
    list_products_filtered(
        pool,
        kind,
        include_inactive,
        search,
        group_id,
        None,
        limit,
        offset,
    )
    .await
}

/// [`list_products`], with optional `category_id` filtering.
#[allow(clippy::too_many_arguments)]
pub async fn list_products_filtered(
    pool: &PgPool,
    kind: Option<ProductKind>,
    include_inactive: bool,
    search: Option<&str>,
    group_id: Option<Uuid>,
    category_id: Option<Uuid>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ProductWithStock>, i64), CatalogError> {
    // Defensive cap: a `limit` of 10 million is a per-query DoS.
    let limit = limit.clamp(1, 200);
    let offset = offset.max(0);

    let search = search.and_then(crate::search::normalize);
    // Escaped here, once, so the SQL binds a finished pattern: `%` and `_`
    // typed by an operator are text, not wildcards.
    let pattern = search.map(|term| crate::search::patterns(&term));

    let (items, total) = repository::list_products(
        pool,
        kind,
        include_inactive,
        pattern.as_deref(),
        group_id,
        category_id,
        limit,
        offset,
    )
    .await
    .map_err(map_repo_error)?;

    // An offset past the last product returns an empty page, and a page with no
    // rows carries no `COUNT(*) OVER ()` value. Re-count so a stale page link
    // reports the real total instead of claiming the catalog is empty.
    let total = if total < 0 {
        repository::count_products(
            pool,
            kind,
            include_inactive,
            pattern.as_deref(),
            group_id,
            category_id,
        )
        .await
        .map_err(map_repo_error)?
    } else {
        total
    };

    Ok((items, total))
}

/// A page of group-aware catalog search hits and how many the search matches in
/// total.
///
/// Same search semantics as the product list: the text is trimmed, a blank box
/// means no filter, and it is escaped once into a literal pattern so `%` and `_`
/// typed by an operator are characters, not wildcards. `kind` and
/// `include_inactive` are the product list's filters, with the one difference
/// the hit shape forces: a group is made of product variants, so asking for
/// services returns no group. The two-stage query that keeps the per-product
/// stock work on the page lives in the repository.
pub async fn search_catalog(
    pool: &PgPool,
    kind: Option<ProductKind>,
    include_inactive: bool,
    search: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<CatalogItem>, i64), CatalogError> {
    // The same clamp as the product list: a `limit` of 10 million is a DoS.
    let limit = limit.clamp(1, 200);
    let offset = offset.max(0);

    let search = search.and_then(crate::search::normalize);
    let pattern = search.map(|term| crate::search::patterns(&term));

    repository::search_catalog(
        pool,
        kind,
        include_inactive,
        pattern.as_deref(),
        limit,
        offset,
    )
    .await
    .map_err(map_repo_error)
}

pub async fn get_product(pool: &PgPool, id: Uuid) -> Result<ProductWithStock, CatalogError> {
    repository::find_product(pool, id)
        .await
        .map_err(map_repo_error)?
        .ok_or(CatalogError::NotFound)
}

pub struct UpdateProductInput {
    pub sku: Option<String>,
    /// Tri-state barcode: `None` leaves it untouched, `Some(None)` clears it,
    /// and `Some(Some(raw))` trims and sets it (or clears it when blank).
    pub barcode: Option<Option<String>>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub cost: Option<Decimal>,
    pub price: Option<Decimal>,
    /// States the sale price the other way round. Never stored.
    pub markup_percent: Option<Decimal>,
    /// Tri-state minimum stock paired with `max_stock`: `None` leaves both
    /// untouched, `Some(Some(value))` sets both, and `Some(None)` with a
    /// matching `max_stock` clears both.
    pub min_stock: Option<Option<Decimal>>,
    pub max_stock: Option<Option<Decimal>>,
    pub is_active: Option<bool>,
}

pub async fn update_product(
    pool: &PgPool,
    id: Uuid,
    input: UpdateProductInput,
) -> Result<(), CatalogError> {
    update_product_with_group(pool, id, input, None, false).await
}

/// [`update_product`], plus the tri-state membership change of a product PATCH.
///
/// `group_id` states the three cases D1 requires: `None` leaves membership
/// untouched, `Some(None)` removes the product from its group, and
/// `Some(Some(id))` assigns or moves it.
///
/// `confirm_group_sync` is the operator's consent to a grouped write: in a
/// `share_cost`, `share_price` or `share_category` group the value belongs to
/// every variant, so changing it rewrites the siblings too (S5, S15, S16). One
/// confirmation covers every changing policy, guarded in cost -> price ->
/// category order.
///
/// Lock order, which is the whole point of this function: the (unlocked) read
/// that learns the group, then the single **group** row the write belongs to,
/// then the product rows. A product-first transaction would meet a propagation
/// from the other side and deadlock, so the group lock is taken before any
/// `products` row (S13, S34).
///
/// A cost, price or markup write, a category write and a membership assignment
/// take the group row: any of them can depend on a group policy. A rename, a
/// SKU, a `min_stock` or `is_active` toggle writes one product row and never
/// queues behind an in-flight shared write (S32, S33).
pub async fn update_product_with_group(
    pool: &PgPool,
    id: Uuid,
    input: UpdateProductInput,
    group_id: Option<Option<Uuid>>,
    confirm_group_sync: bool,
) -> Result<(), CatalogError> {
    update_product_with_relations(pool, id, input, group_id, None, confirm_group_sync).await
}

/// [`update_product_with_group`], plus tri-state `category_id` assignment.
///
/// A `category_id` edit on a member of a `share_category` group is a group
/// write exactly like a cost edit on a member of a `share_cost` one: it needs
/// `confirm_group_sync` and then propagates the category to every member,
/// inactive ones included (S5). Updating `category_id` on any other group stays
/// one product row. Leaving `category_id` unchanged (omitted or equal to the
/// current value) is allowed even if the existing category was later
/// deactivated.
///
/// "No category" is a value under that policy (S9): joining a group whose
/// members all carry none with a category diverges (`422` unless confirmed,
/// which unifies the target group to that category), and an explicit
/// `category_id: null` on a join states a clear instead of the omission that
/// would inherit the group's category.
pub async fn update_product_with_relations(
    pool: &PgPool,
    id: Uuid,
    input: UpdateProductInput,
    group_id: Option<Option<Uuid>>,
    category_id: Option<Option<Uuid>>,
    confirm_group_sync: bool,
) -> Result<(), CatalogError> {
    update_product_with_relations_and_unit(
        pool,
        id,
        input,
        group_id,
        category_id,
        None,
        confirm_group_sync,
    )
    .await
}

/// [`update_product_with_relations`], plus tri-state `unit_id` assignment.
///
/// Omitted preserves the stored unit, `null` is rejected (the column is
/// `NOT NULL`), and a stated unit must be active unless it is the unit the
/// product already carries. Validated inside the update transaction, after
/// the product row is locked, exactly like the category assignment. A move
/// to a non-fractional unit with fractional history is blocked (`409`, S4);
/// the database trigger is the backstop.
#[allow(clippy::too_many_arguments)]
pub async fn update_product_with_relations_and_unit(
    pool: &PgPool,
    id: Uuid,
    input: UpdateProductInput,
    group_id: Option<Option<Uuid>>,
    category_id: Option<Option<Uuid>>,
    unit_id: Option<Option<Uuid>>,
    confirm_group_sync: bool,
) -> Result<(), CatalogError> {
    let mut tx = pool.begin().await.map_err(RepoError::Database)?;

    // (1) Which group the product belongs to now, and the pair an edit derives
    // from. Read *without* a lock: the answer only decides which group row this
    // transaction takes first, and the row is re-read under its own lock below.
    let preview = repository::product_cost_state(&mut *tx, id)
        .await
        .map_err(map_repo_error)?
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
    let (barcode_changed, barcode_value) = match input.barcode {
        None => (false, None),
        Some(None) => (true, None),
        Some(Some(raw)) => (true, validation::validate_barcode(Some(raw.as_str()))?),
    };
    let input_price = validation::validate_price(input.price)?;
    let input_cost = validation::validate_cost(input.cost)?;
    let input_markup = validation::validate_markup_percent(input.markup_percent)?;
    let stock_bounds = validation::validate_stock_bounds_update(input.min_stock, input.max_stock)?;

    // The kind this write ends with is the stored kind (`PATCH` never changes
    // it), and the stock bounds it ends with: a service must not strand stored
    // bounds, and joining a group is judged on that stored kind.
    let effective_kind = preview.kind;
    let (effective_min_stock, effective_max_stock) = match stock_bounds {
        Some((min, max)) => (min, max),
        None => (preview.min_stock, preview.max_stock),
    };
    if effective_kind == ProductKind::Service
        && (effective_min_stock.is_some() || effective_max_stock.is_some())
    {
        return Err(ValidationError::ServiceHasNoStock.into());
    }

    // Omitted is "unchanged"; an explicit null is "clear". Assigning a group
    // states a target; anything else keeps the group the product has now.
    let assigning = group_id.is_some();
    let assigning_target = match group_id {
        Some(Some(target)) => Some(target),
        _ => None,
    };
    let new_group_id = match group_id {
        Some(value) => value,
        None => preview.group_id,
    };

    // A supplied cost or price, a supplied category and a stated membership
    // are the things whose meaning depends on the group, and the ones that can
    // read or rewrite its shared cost, price or category (S5, S32, S33).
    // Everything else is one product row.
    let cost_write = input_cost.is_some() || assigning;
    let price_write = input_price.is_some() || input_markup.is_some();
    let category_write = category_id.is_some();
    let group_write = cost_write || price_write || category_write;

    // (2) ONE group row FIRST (S13, S34), and it is always the group the
    // product belongs to *after* the write: the destination when the request
    // assigns one, none at all when the request clears membership or is not a
    // cost write, and otherwise the group the product is in now. A move
    // therefore never holds the group it leaves — PostgreSQL keeps a row lock
    // until commit, so it is the product lock ORDER below that has to exclude
    // the deadlock, not a second group row.
    let locked_group: Option<(Uuid, repository::LockedGroup)> = if !group_write {
        None
    } else if let Some(target) = assigning_target {
        // The destination's policy comes with its exists/active/service rules.
        Some((
            target,
            lock_group_to_join(&mut tx, effective_kind, target).await?,
        ))
    } else if assigning {
        // `group_id: null`: the product ends up standalone, so there is no group
        // row to hold.
        None
    } else if let Some(current) = preview.group_id {
        let group = repository::lock_group(&mut *tx, current)
            .await
            .map_err(map_repo_error)?
            .ok_or(ValidationError::GroupNotFound)?;
        Some((current, group))
    } else {
        None
    };

    // (3) The product rows in ONE statement ordered by id: the edited row plus,
    // only when the locked group shares its cost, its price or its category
    // (the cases where the member set decides an inheritance or a rewrite),
    // every member of that group. The ascending order is the global order
    // (S13, S34): two
    // crossing moves ask for their rows the same way and one waits at the first
    // shared row instead of forming a cycle. Locking the edited row on its own
    // first would break it.
    //
    // The row is re-read here, under its own lock, because the membership the
    // decision above was taken from can have moved while this transaction waited
    // for the group (D6). A cost or category write, or an assignment derived
    // from that membership, would propagate to variants that are no longer
    // siblings, so abort instead of guessing. Any other edit does not depend on
    // the group at all: it writes this one row and leaves `group_id` untouched
    // (S32).
    let locked = match &locked_group {
        Some((gid, group)) if group.share_cost || group.share_price || group.share_category => {
            repository::lock_product_cost_state_and_members(&mut *tx, id, *gid)
                .await
                .map_err(map_repo_error)?
        }
        _ => repository::lock_product_cost_state(&mut *tx, id)
            .await
            .map_err(map_repo_error)?,
    }
    .ok_or(CatalogError::NotFound)?;
    if group_write && locked.group_id != preview.group_id {
        return Err(CatalogError::GroupChangedConcurrently);
    }

    let (mut category_id_changed, mut category_id_value) = match category_id {
        None => (false, None),
        Some(None) => (true, None),
        Some(Some(target)) => {
            if Some(target) != locked.category_id {
                validate_category_for_assignment(&mut tx, target).await?;
            }
            (true, Some(target))
        }
    };

    let (unit_id_value, unit_id_changed, target_unit) = match unit_id {
        None => (None, false, None),
        Some(None) => {
            return Err(ValidationError::UnitRequired.into());
        }
        Some(Some(target)) => {
            let assignment = if Some(target) != Some(locked.unit_id) {
                Some(validate_unit_for_assignment(&mut tx, target).await?)
            } else {
                None
            };
            (Some(target), true, assignment)
        }
    };

    // The unit this write ends with: the locked target's summary when the
    // request states a different unit, else the stored one the locked row
    // already carries. Stock bounds are judged against it, and the blocked
    // unit transition is pre-checked against the locked history below.
    let (effective_unit_code, effective_unit_allows_fractional) = match &target_unit {
        Some(assignment) => (assignment.code.clone(), assignment.allows_fractional),
        None => (locked.unit_code.clone(), locked.unit_allows_fractional),
    };
    let (effective_min_stock, effective_max_stock) = match stock_bounds {
        Some((min, max)) => (min, max),
        None => (locked.min_stock, locked.max_stock),
    };
    validation::validate_whole_stock_bounds(
        effective_min_stock,
        effective_max_stock,
        &effective_unit_code,
        effective_unit_allows_fractional,
    )?;
    if unit_id_changed
        && unit_id_value != Some(locked.unit_id)
        && !effective_unit_allows_fractional
        && repository::has_fractional_quantity_history(&mut *tx, id)
            .await
            .map_err(map_repo_error)?
    {
        return Err(CatalogError::FractionalHistoryUnit {
            unit: effective_unit_code.clone(),
        });
    }

    // The policy that applies after the write, read from the one group this
    // transaction locked: it is always the post-write group, so no lock means
    // no shared cost, price or category. `None` when the product ends up
    // standalone (a clear leaves a group whose siblings are never rewritten)
    // and `None` when this transaction took no group lock: with no group row
    // there is no policy decision, no confirmation guard and no propagation
    // (S33).
    let shares_cost = locked_group
        .as_ref()
        .is_some_and(|(gid, group)| Some(*gid) == new_group_id && group.share_cost);
    let shares_price = locked_group
        .as_ref()
        .is_some_and(|(gid, group)| Some(*gid) == new_group_id && group.share_price);
    let shares_category = locked_group
        .as_ref()
        .is_some_and(|(gid, group)| Some(*gid) == new_group_id && group.share_category);
    let moved = assigning_target.is_some() && new_group_id != preview.group_id;

    // (4) The writes. The stored pair decides what a lone cost edit means: it
    // either keeps the margin this row already had or leaves the price alone.
    let (mut cost, mut price) = resolve_cost_and_price(
        locked.cost,
        locked.price,
        input_cost,
        input_price,
        input_markup,
    )?;

    // The one cost every member of the destination group is about to carry, if
    // this edit spreads.
    let mut unify = None;
    let price_stated = input_price.is_some() || input_markup.is_some();
    if shares_cost {
        let destination = new_group_id.expect("a shared-cost destination is a group");
        if moved {
            // Joining a group that already shares one cost (S18): inherit it
            // when the request omits the cost, accept it when it agrees, and
            // reject a different one unless the operator accepted rewriting the
            // whole target group.
            if let Some(shared) = shared_group_cost(&mut tx, destination).await? {
                match input_cost {
                    None => {
                        (cost, price) = resolve_cost_and_price(
                            locked.cost,
                            locked.price,
                            Some(shared),
                            input_price,
                            input_markup,
                        )?;
                    }
                    Some(explicit) if explicit == shared => {}
                    Some(explicit) => {
                        if !confirm_group_sync {
                            return Err(ValidationError::GroupSharedCost { cost: shared }.into());
                        }
                        unify = Some(explicit);
                    }
                }
            }
        } else if input_cost.is_some() && cost != locked.cost {
            // An edit on a product that stays where it is (S15, S16). The cost
            // spreads; a price or markup is handled by the price policy below.
            let siblings = repository::count_group_siblings(&mut *tx, destination, id)
                .await
                .map_err(map_repo_error)?;
            if siblings > 0 {
                if !confirm_group_sync {
                    return Err(CatalogError::GroupSyncNotConfirmed { siblings });
                }
                unify = cost;
            }
        }
    }

    // The same guard for the shared sale price (S5). A member of a
    // `share_price` group states one price for every variant, so joining
    // inherits it, a conflicting explicit price is rejected unless the operator
    // accepts unifying the target group, and a price that actually changes on a
    // member with siblings needs confirmation. A markup edit and a cost edit
    // whose ratio moves the price reach this guard through the same resolved
    // `price`. Some(price) below is the value every member will carry.
    let mut unify_price = None;
    if shares_price {
        let destination = new_group_id.expect("a shared-price destination is a group");
        if moved {
            // Resolve a stated price or markup from the final cost after any
            // shared-cost inheritance above, so a move is judged against the
            // destination's cost rather than the mover's old cost.
            if price_stated {
                let (_, resolved_price) = resolve_cost_and_price(
                    locked.cost,
                    locked.price,
                    cost,
                    input_price,
                    input_markup,
                )?;
                price = resolved_price;
            }
            if let Some(shared) = shared_group_price(&mut tx, destination).await? {
                if price_stated {
                    if let Some(explicit) = price
                        && explicit != shared
                    {
                        if !confirm_group_sync {
                            return Err(ValidationError::GroupSharedPrice { price: shared }.into());
                        }
                        unify_price = Some(explicit);
                    }
                } else {
                    // Inherit: joining a group that states one sale price adopts
                    // it instead of keeping a ratio derived from the old row.
                    price = Some(shared);
                }
            }
        } else if let Some(new_price) = price
            && Some(new_price) != locked.price
        {
            let siblings = repository::count_group_siblings(&mut *tx, destination, id)
                .await
                .map_err(map_repo_error)?;
            if siblings > 0 {
                if !confirm_group_sync {
                    return Err(CatalogError::GroupPriceSyncNotConfirmed { siblings });
                }
                unify_price = Some(new_price);
            }
        }
    }

    // The same guard for the shared category (S5). Only the category spreads,
    // and a category edit that keeps the stored value needs no confirmation.
    // The nested `Option` is the same three states the request has: no
    // propagation, propagate a clear, or propagate one category. The move
    // branch also has to tell an omitted category from an explicit `null`, and
    // `category_id_value` alone cannot: both are `None` (S9).
    let category_cleared = matches!(category_id, Some(None));
    let mut unify_category: Option<Option<Uuid>> = None;
    if shares_category {
        let destination = new_group_id.expect("a shared-category destination is a group");
        if moved {
            // Joining a group that already states one category (S6, S9).
            match shared_group_category(&mut tx, destination).await? {
                SharedGroupCategory::One(shared) => match category_id_value {
                    Some(explicit) if explicit == shared.id => {}
                    Some(explicit) => {
                        if !confirm_group_sync {
                            return Err(ValidationError::GroupSharedCategory {
                                category: shared.name,
                            }
                            .into());
                        }
                        // The unifying category must be active: the rule that
                        // lets this member keep a grandfathered inactive one
                        // does not extend to a new assignment on its siblings.
                        validate_category_for_assignment(&mut tx, explicit).await?;
                        unify_category = Some(Some(explicit));
                    }
                    // An explicit `null` states a clear, which diverges from a
                    // group that shares one category exactly like a different
                    // category does: it needs the consent that unifies the whole
                    // target group to "no category" (S9).
                    None if category_cleared => {
                        if !confirm_group_sync {
                            return Err(ValidationError::GroupSharedCategory {
                                category: shared.name,
                            }
                            .into());
                        }
                        unify_category = Some(None);
                    }
                    // An omitted category inherits the group's, exactly like an
                    // omitted cost: joining a group that states one category
                    // means adopting it.
                    None => {
                        if Some(shared.id) != locked.category_id {
                            validate_category_for_assignment(&mut tx, shared.id).await?;
                        }
                        category_id_value = Some(shared.id);
                        category_id_changed = true;
                    }
                },
                // The target group's one category is "no category" (S9): a
                // member that carries one would diverge from it, and a clear is
                // the state the group already has. A create inherits that none;
                // a move that states a category needs the confirmation that
                // unifies the whole target group to it.
                SharedGroupCategory::None => {
                    let stated = if category_cleared {
                        None
                    } else if category_id_changed {
                        category_id_value
                    } else {
                        locked.category_id
                    };
                    if let Some(explicit) = stated {
                        if !confirm_group_sync {
                            return Err(ValidationError::GroupSharesNoCategory.into());
                        }
                        validate_category_for_assignment(&mut tx, explicit).await?;
                        unify_category = Some(Some(explicit));
                    }
                }
                // Nobody shares anything (no members, or members that disagree):
                // there is no value to inherit and none to diverge from, so the
                // members are left as they are.
                SharedGroupCategory::Unset => {}
            }
        } else if category_id_changed && category_id_value != locked.category_id {
            // An edit on a product that stays where it is (S5): the category
            // spreads, and nothing else does.
            let siblings = repository::count_group_siblings(&mut *tx, destination, id)
                .await
                .map_err(map_repo_error)?;
            if siblings > 0 {
                if !confirm_group_sync {
                    return Err(CatalogError::GroupCategorySyncNotConfirmed { siblings });
                }
                // A confirmed clear spreads too: every member ends up with no
                // category, which is the one state they can all agree on.
                unify_category = Some(category_id_value);
            }
        }
    }

    repository::update_product(
        &mut *tx,
        id,
        ProductUpdate {
            sku: sku.as_deref(),
            barcode_changed,
            barcode_value: barcode_value.as_deref(),
            name: name.as_deref(),
            description: input.description.as_deref(),
            cost,
            price,
            stock_bounds_changed: stock_bounds.is_some(),
            min_stock: stock_bounds.and_then(|(min, _)| min),
            max_stock: stock_bounds.and_then(|(_, max)| max),
            is_active: input.is_active,
            group_id_changed: assigning,
            group_id_value: new_group_id,
            category_id_changed,
            category_id_value,
            unit_id_changed,
            unit_id_value,
        },
    )
    .await
    .map_err(map_repo_error)?;

    if let Some(target_cost) = unify {
        // The edited product is already written and now belongs to the target
        // group, so it is excluded from the members rewritten here. The group
        // the product left is never rewritten: those variants are not its
        // siblings any more, and its row is not held either (S34). This single
        // group stays serialized for the whole member rewrite, bounded by the
        // group size and deliberately uncapped.
        let destination = new_group_id.expect("a shared-cost destination is a group");
        // When the group also shares its sale price, the cost propagation
        // carries the shared price instead of recomputing each sibling's old
        // margin ratio (S5).
        let propagation_price = if shares_price {
            match unify_price.or(price).or(locked.price) {
                Some(price) => Some(price),
                None => shared_group_price(&mut tx, destination).await?,
            }
        } else {
            None
        };
        propagate_group_cost(
            &mut tx,
            destination,
            Some(id),
            target_cost,
            propagation_price,
        )
        .await?;
    }

    if let Some(target_price) = unify_price {
        // Same rewrite for the sale price, on the same locked group row (S5).
        let destination = new_group_id.expect("a shared-price destination is a group");
        propagate_group_price(&mut tx, destination, Some(id), target_price).await?;
    }

    if let Some(target_category) = unify_category {
        // Same rewrite for the category, on the same locked group row (S5).
        let destination = new_group_id.expect("a shared-category destination is a group");
        propagate_group_category(&mut tx, destination, Some(id), target_category).await?;
    }

    tx.commit().await.map_err(RepoError::Database)?;
    Ok(())
}

/// Lock the group a write joins and enforce its membership rules.
///
/// The lock is part of the rule, not an optimization: it is what serializes
/// every cost write of the group (S13). A service can never join a group, an
/// unknown id is a typo, and an inactive group has to be reactivated first.
async fn lock_group_to_join(
    conn: &mut PgConnection,
    kind: ProductKind,
    group_id: Uuid,
) -> Result<repository::LockedGroup, CatalogError> {
    if kind == ProductKind::Service {
        return Err(ValidationError::ServiceInGroup.into());
    }

    let group = repository::lock_group(&mut *conn, group_id)
        .await
        .map_err(map_repo_error)?
        .ok_or(ValidationError::GroupNotFound)?;
    if !group.is_active {
        return Err(ValidationError::GroupInactive.into());
    }
    Ok(group)
}

/// Lock the target category (`FOR KEY SHARE`) and require it to exist and be
/// active before assigning a product or service to it.
async fn validate_category_for_assignment(
    conn: &mut PgConnection,
    category_id: Uuid,
) -> Result<(), CatalogError> {
    let is_active = repository::lock_category_for_assignment(&mut *conn, category_id)
        .await
        .map_err(map_repo_error)?
        .ok_or(ValidationError::CategoryNotFound)?;
    if !is_active {
        return Err(ValidationError::CategoryInactive.into());
    }
    Ok(())
}

/// Lock the target unit (`FOR KEY SHARE`) and require it to exist and be
/// active before assigning a product or service to it. The locked summary
/// rides back so callers validate against the row they locked.
async fn validate_unit_for_assignment(
    conn: &mut PgConnection,
    unit_id: Uuid,
) -> Result<repository::UnitAssignment, CatalogError> {
    let assignment = repository::lock_unit_for_assignment(&mut *conn, unit_id)
        .await
        .map_err(map_repo_error)?
        .ok_or(ValidationError::UnitNotFound)?;
    if !assignment.is_active {
        return Err(ValidationError::UnitInactive.into());
    }
    Ok(assignment)
}

/// A group's shared cost (D4).
///
/// Derived, never stored: the single distinct non-null member cost when every
/// member agrees, and `None` when they disagree or nobody has recorded one.
/// `product_groups` carries the policy, not the number.
async fn shared_group_cost(
    conn: &mut PgConnection,
    group_id: Uuid,
) -> Result<Option<Decimal>, CatalogError> {
    let costs = repository::distinct_group_costs(&mut *conn, group_id)
        .await
        .map_err(map_repo_error)?;
    match costs.as_slice() {
        [only] => Ok(Some(*only)),
        _ => Ok(None),
    }
}

/// A group's shared sale price.
///
/// Derived, never stored, exactly like the shared cost: the single distinct
/// non-null member price when every priced member agrees, and `None` when they
/// disagree or nobody has recorded one.
async fn shared_group_price(
    conn: &mut PgConnection,
    group_id: Uuid,
) -> Result<Option<Decimal>, CatalogError> {
    let prices = repository::distinct_group_prices(&mut *conn, group_id)
        .await
        .map_err(map_repo_error)?;
    match prices.as_slice() {
        [only] => Ok(Some(*only)),
        _ => Ok(None),
    }
}

/// Give every member of a group the same cost, keeping each one's own margin.
///
/// The per-member price comes from [`resolve_cost_and_price`] with the member's
/// stored pair, and `COALESCE` keeps a member that had no cost on its existing
/// price (D5): a first cost is data entry, not a repricing. When the group also
/// shares its price, `shared_price` is carried to every member instead of
/// recomputing each sibling's old margin ratio, so the shared-price invariant
/// holds (S5).
async fn propagate_group_cost(
    conn: &mut PgConnection,
    group_id: Uuid,
    exclude: Option<Uuid>,
    target_cost: Decimal,
    shared_price: Option<Decimal>,
) -> Result<(), CatalogError> {
    let members = repository::lock_group_member_costs(&mut *conn, group_id, exclude)
        .await
        .map_err(map_repo_error)?;

    for member in members {
        let (_, price) = resolve_cost_and_price(
            member.cost,
            member.price,
            Some(target_cost),
            shared_price,
            None,
        )?;
        repository::update_product(
            &mut *conn,
            member.id,
            ProductUpdate {
                sku: None,
                barcode_changed: false,
                barcode_value: None,
                name: None,
                description: None,
                cost: Some(target_cost),
                price,
                stock_bounds_changed: false,
                min_stock: None,
                max_stock: None,
                is_active: None,
                group_id_changed: false,
                group_id_value: None,
                category_id_changed: false,
                category_id_value: None,
                unit_id_changed: false,
                unit_id_value: None,
            },
        )
        .await
        .map_err(map_repo_error)?;
    }

    Ok(())
}

/// The sale prices of a group, as the divergence message names them.
fn format_prices(prices: &[Decimal]) -> String {
    prices
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The costs of a group, as the divergence message names them.
fn format_costs(costs: &[Decimal]) -> String {
    costs
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// A group's shared category (S3).
///
/// Derived, never stored: what the members agree on. "No category" is one of
/// the values they can agree on, so a group whose members all carry none shares
/// none — that is not the same as having no shared value at all (S9).
/// `product_groups` carries the policy, not the category.
enum SharedGroupCategory {
    /// Every member carries this one category.
    One(repository::GroupCategory),
    /// Every member carries no category: the group shares none, and a product
    /// that carries one would diverge from it.
    None,
    /// No value to share: no members at all, or members that disagree.
    Unset,
}

/// What a group's members share, as S9 defines it (see [`SharedGroupCategory`]).
async fn shared_group_category(
    conn: &mut PgConnection,
    group_id: Uuid,
) -> Result<SharedGroupCategory, CatalogError> {
    let repository::GroupCategories {
        named,
        uncategorized,
    } = repository::distinct_group_categories(&mut *conn, group_id)
        .await
        .map_err(map_repo_error)?;
    let mut named = named.into_iter();
    match (named.next(), named.next(), uncategorized) {
        (Some(only), None, false) => Ok(SharedGroupCategory::One(only)),
        // No named category and at least one uncategorized member: every member
        // carries none, so the group's one category is "no category".
        (None, None, true) => Ok(SharedGroupCategory::None),
        _ => Ok(SharedGroupCategory::Unset),
    }
}

/// The categories of a group, as the divergence message names them.
fn format_categories(categories: &[repository::GroupCategory]) -> String {
    categories
        .iter()
        .map(|category| category.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Give every member of a group the same sale price, inactive ones included.
///
/// Same lock order and same absence of an `is_active` filter as
/// [`propagate_group_cost`]: a deactivated variant is rewritten too, so
/// reactivating it cannot resurrect a stale price.
async fn propagate_group_price(
    conn: &mut PgConnection,
    group_id: Uuid,
    exclude: Option<Uuid>,
    target_price: Decimal,
) -> Result<(), CatalogError> {
    let members = repository::lock_group_member_prices(&mut *conn, group_id, exclude)
        .await
        .map_err(map_repo_error)?;

    for member in members {
        repository::update_product(
            &mut *conn,
            member,
            ProductUpdate {
                sku: None,
                barcode_changed: false,
                barcode_value: None,
                name: None,
                description: None,
                cost: None,
                price: Some(target_price),
                stock_bounds_changed: false,
                min_stock: None,
                max_stock: None,
                is_active: None,
                group_id_changed: false,
                group_id_value: None,
                category_id_changed: false,
                category_id_value: None,
                unit_id_changed: false,
                unit_id_value: None,
            },
        )
        .await
        .map_err(map_repo_error)?;
    }

    Ok(())
}

/// Give every member of a group the same category, or clear it on all of them.
///
/// The category is validated once, by the caller, as an active one: propagation
/// is not a new assignment for a member that already carries it, and it must
/// never be one for a member that would newly receive an inactive category
/// (S4). A `None` target clears the category on every member, the only value
/// they can all carry together when the group stops being categorized.
async fn propagate_group_category(
    conn: &mut PgConnection,
    group_id: Uuid,
    exclude: Option<Uuid>,
    target_category: Option<Uuid>,
) -> Result<(), CatalogError> {
    let members = repository::lock_group_member_categories(&mut *conn, group_id, exclude)
        .await
        .map_err(map_repo_error)?;

    for member in members {
        repository::update_product(
            &mut *conn,
            member,
            ProductUpdate {
                sku: None,
                barcode_changed: false,
                barcode_value: None,
                name: None,
                description: None,
                cost: None,
                price: None,
                stock_bounds_changed: false,
                min_stock: None,
                max_stock: None,
                is_active: None,
                group_id_changed: false,
                group_id_value: None,
                category_id_changed: true,
                category_id_value: target_category,
                unit_id_changed: false,
                unit_id_value: None,
            },
        )
        .await
        .map_err(map_repo_error)?;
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
    pub share_price: bool,
    pub share_category: bool,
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
            share_price: input.share_price,
            share_category: input.share_category,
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

    let search = search.and_then(crate::search::normalize);
    let pattern = search.map(|term| crate::search::patterns(&term));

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

pub async fn list_product_supplier_costs(
    pool: &PgPool,
    product_id: Uuid,
) -> Result<Vec<repository::ProductSupplierCostRow>, CatalogError> {
    repository::list_product_supplier_costs(pool, product_id)
        .await
        .map_err(map_repo_error)
}

/// Explicitly set or clear the preferred supplier flag for one product-supplier
/// cost row.
pub async fn set_product_supplier_cost_preferred(
    pool: &PgPool,
    product_id: Uuid,
    supplier_id: Uuid,
    is_preferred: bool,
) -> Result<repository::ProductSupplierCostRow, CatalogError> {
    repository::set_product_supplier_cost_preferred(pool, product_id, supplier_id, is_preferred)
        .await
        .map_err(map_repo_error)
}

/// Maximum number of products allowed in one bulk pricing update request.
pub const MAX_BULK_PRICING_ITEMS: usize = 500;

/// One item in a bulk pricing update request.
pub struct BulkPricingItemInput {
    pub product_id: Uuid,
    pub cost: Decimal,
    pub price: Option<Decimal>,
    pub confirm_group_sync: bool,
}

/// Summary returned after an atomic bulk pricing update.
pub struct BulkPricingResult {
    pub updated_count: usize,
    pub synced_sibling_count: usize,
}

/// Compute the suggested sale price for a catalog cost change using the exact
/// same [`resolve_cost_and_price`] ratio rule as product updates.
///
/// Returns `stored_price` unchanged when the product has no positive prior cost
/// (first-ever cost is data entry, not repricing), and `None` if `stored_price`
/// is missing or if the derived price would exceed `numeric(12,2)`.
pub fn suggest_price_for_cost_change(
    stored_cost: Option<Decimal>,
    stored_price: Option<Decimal>,
    new_cost: Decimal,
) -> Option<Decimal> {
    match resolve_cost_and_price(stored_cost, stored_price, Some(new_cost), None, None) {
        Ok((_, Some(derived))) => Some(derived),
        Ok((_, None)) => stored_price,
        Err(_) => None,
    }
}

/// Apply multiple product cost/price updates in a single atomic transaction.
///
/// Reuses [`resolve_cost_and_price`] and `share_cost` / `share_price` group
/// propagation while preserving global lock order (`product_groups` ASC ->
/// `products` ASC). Rejects conflicting costs within the same `share_cost`
/// group and conflicting prices within the same `share_price` group (`422`).
/// Unconfirmed rewrites of `share_cost` siblings or a `share_price` group's
/// sale price answer `409` without writing anything; one `confirm_group_sync`
/// covers both.
///
/// A `share_price` group expands and locks every member, inactive ones
/// included. One named sale price is written to every member, including
/// requested items without a price and even when the cost is unchanged. When
/// no price is named, the group's current shared sale price is preserved
/// (falling back to the margin-ratio rule only when the group has no shared
/// price yet), and when `share_cost` is also on, the cost propagation carries
/// that same price to every member instead of ratio-derived sibling prices.
///
/// A `share_cost`-only group keeps the baseline behavior: a single named price
/// spreads only with a confirmed cost change, and conflicting prices or no
/// named price keep each sibling's own margin ratio.
pub async fn bulk_update_pricing(
    pool: &PgPool,
    items: Vec<BulkPricingItemInput>,
) -> Result<BulkPricingResult, CatalogError> {
    use std::collections::{BTreeSet, HashMap, HashSet};

    if items.is_empty() {
        return Err(ValidationError::BulkPricingEmpty.into());
    }
    if items.len() > MAX_BULK_PRICING_ITEMS {
        return Err(ValidationError::BulkPricingTooMany {
            max: MAX_BULK_PRICING_ITEMS,
        }
        .into());
    }

    let mut seen = HashSet::with_capacity(items.len());
    for item in &items {
        if !seen.insert(item.product_id) {
            return Err(ValidationError::BulkPricingDuplicateProduct.into());
        }
        validation::validate_cost(Some(item.cost))?;
        if let Some(price) = item.price {
            validation::validate_price(Some(price))?;
        }
    }

    let product_ids: Vec<Uuid> = items.iter().map(|i| i.product_id).collect();
    let item_by_id: HashMap<Uuid, &BulkPricingItemInput> =
        items.iter().map(|i| (i.product_id, i)).collect();

    let mut tx = pool.begin().await.map_err(RepoError::Database)?;

    // (1) Unlocked preview to discover involved groups.
    let previews = repository::preview_product_groups(&mut *tx, &product_ids)
        .await
        .map_err(map_repo_error)?;
    if previews.len() != items.len() {
        return Err(CatalogError::NotFound);
    }
    let preview_group_by_product: HashMap<Uuid, Option<Uuid>> =
        previews.iter().map(|p| (p.id, p.group_id)).collect();

    // (2) Lock involved groups in ascending id order before any products row.
    let ordered_group_ids: Vec<Uuid> = previews
        .iter()
        .filter_map(|p| p.group_id)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let locked_groups = repository::lock_groups_ordered(&mut *tx, &ordered_group_ids)
        .await
        .map_err(map_repo_error)?;
    let locked_group_map: HashMap<Uuid, repository::BulkLockedGroup> =
        locked_groups.into_iter().map(|g| (g.id, g)).collect();
    let sync_group_ids: Vec<Uuid> = locked_group_map
        .values()
        .filter(|g| g.share_cost || g.share_price)
        .map(|g| g.id)
        .collect();

    // (3) Lock every requested product and every member of any shared-policy
    // group in one ascending-id statement.
    let locked_products =
        repository::lock_products_for_bulk_pricing(&mut *tx, &product_ids, &sync_group_ids)
            .await
            .map_err(map_repo_error)?;
    let locked_by_id: HashMap<Uuid, &repository::BulkLockedProduct> =
        locked_products.iter().map(|p| (p.id, p)).collect();

    // Re-verify existence and unchanged group membership under the lock.
    for item in &items {
        let locked = locked_by_id
            .get(&item.product_id)
            .ok_or(CatalogError::NotFound)?;
        let expected_group = preview_group_by_product
            .get(&item.product_id)
            .copied()
            .flatten();
        if locked.group_id != expected_group {
            return Err(CatalogError::GroupChangedConcurrently);
        }
    }

    // Group members by shared-policy group id for conflict & confirmation checks.
    let mut members_by_group: HashMap<Uuid, Vec<&repository::BulkLockedProduct>> = HashMap::new();
    for product in &locked_products {
        if let Some(gid) = product.group_id
            && locked_group_map
                .get(&gid)
                .is_some_and(|g| g.share_cost || g.share_price)
        {
            members_by_group.entry(gid).or_default().push(product);
        }
    }

    // (4) Validate group consistency and confirmation.
    let mut group_target_cost: HashMap<Uuid, Decimal> = HashMap::new();
    let mut group_target_price: HashMap<Uuid, Decimal> = HashMap::new();
    for (&gid, members) in &members_by_group {
        let group = &locked_group_map[&gid];
        let siblings = members.len().saturating_sub(1) as i64;

        // Conflicts are 422 for every requested item of the group.
        let mut chosen_cost: Option<Decimal> = None;
        let mut chosen_price: Option<Decimal> = None;
        let mut conflicting_prices = false;
        for member in members {
            let Some(req) = item_by_id.get(&member.id) else {
                continue;
            };
            if group.share_cost {
                match chosen_cost {
                    None => chosen_cost = Some(req.cost),
                    Some(prev) if prev != req.cost => {
                        return Err(ValidationError::BulkPricingGroupCostConflict {
                            group_name: group.name.clone(),
                        }
                        .into());
                    }
                    Some(_) => {}
                }
            }
            if let Some(price) = req.price {
                match chosen_price {
                    None => chosen_price = Some(price),
                    Some(prev) if prev != price => conflicting_prices = true,
                    Some(_) => {}
                }
            }
        }
        if group.share_price && conflicting_prices {
            return Err(ValidationError::BulkPricingGroupPriceConflict {
                group_name: group.name.clone(),
            }
            .into());
        }

        let mut any_cost_changed = false;
        let mut all_cost_confirmed = true;
        let mut all_named_price_confirmed = true;
        let mut all_requests_confirmed = true;
        for member in members {
            let Some(req) = item_by_id.get(&member.id) else {
                continue;
            };
            if group.share_cost && Some(req.cost) != member.cost {
                any_cost_changed = true;
                if !req.confirm_group_sync {
                    all_cost_confirmed = false;
                }
            }
            if group.share_price && req.price.is_some() && !req.confirm_group_sync {
                all_named_price_confirmed = false;
            }
            if !req.confirm_group_sync {
                all_requests_confirmed = false;
            }
        }

        // Guard order mirrors product writes: cost, then price.
        if group.share_cost && any_cost_changed && siblings > 0 && !all_cost_confirmed {
            return Err(CatalogError::GroupSyncNotConfirmed { siblings });
        }

        let mut share_price_target: Option<Decimal> = None;
        if group.share_price {
            // The shared price is derived from the members: one distinct
            // non-null price when they agree, none when they diverge or carry
            // no price yet.
            let distinct_prices: BTreeSet<Decimal> =
                members.iter().filter_map(|member| member.price).collect();
            let existing_shared_price = if distinct_prices.len() == 1 {
                distinct_prices.into_iter().next()
            } else {
                None
            };
            let target = chosen_price.or(existing_shared_price);
            let price_rewrite = target
                .is_some_and(|price| members.iter().any(|member| member.price != Some(price)));
            if price_rewrite && siblings > 0 {
                let confirmed = if chosen_price.is_some() {
                    all_named_price_confirmed
                } else {
                    all_requests_confirmed
                };
                if !confirmed {
                    return Err(CatalogError::GroupPriceSyncNotConfirmed { siblings });
                }
            }
            share_price_target = target;
        }
        if let Some(target) = share_price_target {
            group_target_price.insert(gid, target);
        }

        if group.share_cost
            && any_cost_changed
            && let Some(target) = chosen_cost
        {
            group_target_cost.insert(gid, target);
            // A share_price group already planned its price above;
            // a share_cost-only group keeps the baseline rule where a
            // single named price spreads only with this cost change.
            if !group.share_price
                && let (Some(price), false) = (chosen_price, conflicting_prices)
            {
                group_target_price.insert(gid, price);
            }
        }
    }

    // (5) Apply requested updates in locked ascending-id order.
    let mut updated_count = 0usize;
    for product in &locked_products {
        let Some(req) = item_by_id.get(&product.id) else {
            continue;
        };
        let group_price = product
            .group_id
            .and_then(|gid| group_target_price.get(&gid).copied());
        let (cost, price) = resolve_cost_and_price(
            product.cost,
            product.price,
            Some(req.cost),
            req.price.or(group_price),
            None,
        )?;
        repository::update_product(
            &mut *tx,
            product.id,
            ProductUpdate {
                sku: None,
                barcode_changed: false,
                barcode_value: None,
                name: None,
                description: None,
                cost,
                price,
                stock_bounds_changed: false,
                min_stock: None,
                max_stock: None,
                is_active: None,
                group_id_changed: false,
                group_id_value: None,
                category_id_changed: false,
                category_id_value: None,
                unit_id_changed: false,
                unit_id_value: None,
            },
        )
        .await
        .map_err(map_repo_error)?;
        updated_count += 1;
    }

    // (6) Sync remaining siblings in any affected shared group.
    let mut synced_sibling_count = 0usize;
    for product in &locked_products {
        if item_by_id.contains_key(&product.id) {
            continue;
        }
        let Some(gid) = product.group_id else {
            continue;
        };
        let target_cost = group_target_cost.get(&gid).copied();
        let target_price = group_target_price.get(&gid).copied();
        if target_cost.is_none() && target_price.is_none() {
            continue;
        }
        if let Some(target_cost) = target_cost {
            // Cost propagation rewrites every sibling; when the group also
            // shares its price, the same shared price rides along instead of
            // recomputing each sibling's margin ratio.
            let (_, price) = resolve_cost_and_price(
                product.cost,
                product.price,
                Some(target_cost),
                target_price,
                None,
            )?;
            repository::update_product(
                &mut *tx,
                product.id,
                ProductUpdate {
                    sku: None,
                    barcode_changed: false,
                    barcode_value: None,
                    name: None,
                    description: None,
                    cost: Some(target_cost),
                    price,
                    stock_bounds_changed: false,
                    min_stock: None,
                    max_stock: None,
                    is_active: None,
                    group_id_changed: false,
                    group_id_value: None,
                    category_id_changed: false,
                    category_id_value: None,
                    unit_id_changed: false,
                    unit_id_value: None,
                },
            )
            .await
            .map_err(map_repo_error)?;
            synced_sibling_count += 1;
        } else if let Some(target_price) = target_price {
            // A share_price-only rewrite: keep the sibling's cost and only
            // write a price that actually changes.
            if product.price == Some(target_price) {
                continue;
            }
            repository::update_product(
                &mut *tx,
                product.id,
                ProductUpdate {
                    sku: None,
                    barcode_changed: false,
                    barcode_value: None,
                    name: None,
                    description: None,
                    cost: None,
                    price: Some(target_price),
                    stock_bounds_changed: false,
                    min_stock: None,
                    max_stock: None,
                    is_active: None,
                    group_id_changed: false,
                    group_id_value: None,
                    category_id_changed: false,
                    category_id_value: None,
                    unit_id_changed: false,
                    unit_id_value: None,
                },
            )
            .await
            .map_err(map_repo_error)?;
            synced_sibling_count += 1;
        }
    }

    tx.commit().await.map_err(RepoError::Database)?;

    Ok(BulkPricingResult {
        updated_count,
        synced_sibling_count,
    })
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
    pub share_price: Option<bool>,
    pub share_category: Option<bool>,
    pub is_active: Option<bool>,
    /// The optional unifying cost: every member receives it when `share_cost`
    /// is, or becomes, `true` (S17).
    pub cost: Option<Decimal>,
    /// The optional unifying sale price: every member receives it when
    /// `share_price` is, or becomes, `true` (S4).
    pub price: Option<Decimal>,
    /// The optional unifying category: every member receives it when
    /// `share_category` is, or becomes, `true` (S4).
    pub category_id: Option<Uuid>,
}

/// Update only the fields sent, and unify the members when a cost, a price or a
/// category is sent.
///
/// Enabling `share_cost`, `share_price` or `share_category` on members that
/// disagree is the one case a flag alone cannot settle: there is no single
/// value to agree on, so it is rejected unless the request names the value that
/// unifies them (S4, S17). Locking the group row first serializes this with
/// every other write of its members' shared values (S13). The guards run in
/// cost -> price -> category order, matching the product write order.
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
    let cost = validation::validate_cost(input.cost)?;
    let price = validation::validate_price(input.price)?;

    let mut tx = pool.begin().await.map_err(RepoError::Database)?;

    // The group row FIRST (S13): the members read and rewritten below cannot
    // move while this transaction holds it.
    let group = repository::lock_group(&mut *tx, id)
        .await
        .map_err(map_repo_error)?
        .ok_or(CatalogError::NotFound)?;

    let share_cost = input.share_cost.unwrap_or(group.share_cost);
    // A cost with no policy has no rule to apply: nothing would keep the
    // members in step afterwards, so the pair is contradictory.
    if cost.is_some() && !share_cost {
        return Err(ValidationError::CostRequiresShareCost.into());
    }
    // Enabling the policy on members that disagree needs a target. Members with
    // no cost do not block it: they are unified by one, they never conflict.
    if !group.share_cost && share_cost && cost.is_none() {
        let divergent = repository::distinct_group_costs(&mut *tx, id)
            .await
            .map_err(map_repo_error)?;
        if divergent.len() > 1 {
            return Err(ValidationError::GroupCostsDiverge {
                costs: format_costs(&divergent),
            }
            .into());
        }
    }

    let share_price = input.share_price.unwrap_or(group.share_price);
    // The same contradiction and divergence rules for the shared sale price.
    if price.is_some() && !share_price {
        return Err(ValidationError::PriceRequiresSharePrice.into());
    }
    if !group.share_price && share_price && price.is_none() {
        let divergent = repository::distinct_group_prices(&mut *tx, id)
            .await
            .map_err(map_repo_error)?;
        if divergent.len() > 1 {
            return Err(ValidationError::GroupPricesDiverge {
                prices: format_prices(&divergent),
            }
            .into());
        }
    }

    let share_category = input.share_category.unwrap_or(group.share_category);
    // The same contradiction for the category: one category nothing keeps in
    // step is not a policy.
    if input.category_id.is_some() && !share_category {
        return Err(ValidationError::CategoryRequiresShareCategory.into());
    }
    // The same for the category, with one difference S9 makes explicit: a
    // member with no category does not agree with one that has a category, so
    // `[A, none]` diverges. `[none, none]` is still an agreement and needs no
    // target, exactly like `[A, A]`.
    if !group.share_category && share_category && input.category_id.is_none() {
        let found = repository::distinct_group_categories(&mut *tx, id)
            .await
            .map_err(map_repo_error)?;
        if found.diverge() {
            return Err(ValidationError::GroupCategoriesDiverge {
                categories: format_categories(&found.named),
                uncategorized: found.uncategorized,
            }
            .into());
        }
    }

    // The unifying category must be an active one. This is the one place the
    // mirror of the cost rule cannot be literal: a cost has no active state, a
    // category does (S4).
    if let Some(target_category) = input.category_id {
        validate_category_for_assignment(&mut tx, target_category).await?;
    }

    repository::update_group(
        &mut *tx,
        id,
        GroupUpdate {
            name: name.as_deref(),
            description: input.description.as_deref(),
            share_cost: input.share_cost,
            share_price: input.share_price,
            share_category: input.share_category,
            is_active: input.is_active,
        },
    )
    .await
    .map_err(map_repo_error)?;

    if let Some(target_cost) = cost {
        // When the group also shares its sale price, carry its shared price
        // through the cost rewrite instead of recomputing each sibling's old
        // margin ratio (S5). A price supplied with the patch wins; otherwise
        // the group's current shared price is preserved.
        let propagation_price = if share_price {
            match price {
                Some(price) => Some(price),
                None => shared_group_price(&mut tx, id).await?,
            }
        } else {
            None
        };
        propagate_group_cost(&mut tx, id, None, target_cost, propagation_price).await?;
    }

    if let Some(target_price) = price {
        propagate_group_price(&mut tx, id, None, target_price).await?;
    }

    if let Some(target_category) = input.category_id {
        propagate_group_category(&mut tx, id, None, Some(target_category)).await?;
    }

    tx.commit().await.map_err(RepoError::Database)?;
    Ok(())
}

pub async fn deactivate_group(pool: &PgPool, id: Uuid) -> Result<(), CatalogError> {
    repository::deactivate_group(pool, id)
        .await
        .map_err(map_repo_error)
}

// --- Categories ---------------------------------------------------------

pub struct CreateCategoryInput {
    pub name: String,
    pub description: Option<String>,
}

/// Create a category and return it with `product_count`.
pub async fn create_category(
    pool: &PgPool,
    input: CreateCategoryInput,
) -> Result<CategoryWithProductCount, CatalogError> {
    let name = validation::validate_name(&input.name)?;
    let description = normalize_optional_text(input.description);

    let id = repository::create_category(
        pool,
        NewCategory {
            name: &name,
            description: description.as_deref(),
        },
    )
    .await
    .map_err(map_repo_error)?;

    get_category(pool, id).await
}

/// A page of categories and how many the filters match in total.
pub async fn list_categories(
    pool: &PgPool,
    include_inactive: bool,
    search: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<CategoryWithProductCount>, i64), CatalogError> {
    let limit = limit.clamp(1, 200);
    let offset = offset.max(0);

    let search = search.and_then(crate::search::normalize);
    let pattern = search.map(|term| crate::search::patterns(&term));

    let (items, total) =
        repository::list_categories(pool, include_inactive, pattern.as_deref(), limit, offset)
            .await
            .map_err(map_repo_error)?;

    let total = if total < 0 {
        repository::count_categories(pool, include_inactive, pattern.as_deref())
            .await
            .map_err(map_repo_error)?
    } else {
        total
    };

    Ok((items, total))
}

pub async fn get_category(
    pool: &PgPool,
    id: Uuid,
) -> Result<CategoryWithProductCount, CatalogError> {
    repository::find_category(pool, id)
        .await
        .map_err(map_repo_error)?
        .ok_or(CatalogError::NotFound)
}

pub struct UpdateCategoryInput {
    pub name: Option<String>,
    /// `None` leaves the description unchanged; `Some(None)` clears it;
    /// `Some(Some(text))` trims and updates it (blank text clears it).
    pub description: Option<Option<String>>,
    pub is_active: Option<bool>,
}

pub async fn update_category(
    pool: &PgPool,
    id: Uuid,
    input: UpdateCategoryInput,
) -> Result<(), CatalogError> {
    let name = input
        .name
        .as_deref()
        .map(validation::validate_name)
        .transpose()?;

    let (description_changed, description_value) = match input.description {
        None => (false, None),
        Some(value) => (true, normalize_optional_text(value)),
    };

    repository::update_category(
        pool,
        id,
        CategoryUpdate {
            name: name.as_deref(),
            description_changed,
            description_value: description_value.as_deref(),
            is_active: input.is_active,
        },
    )
    .await
    .map_err(map_repo_error)
}

pub async fn deactivate_category(pool: &PgPool, id: Uuid) -> Result<(), CatalogError> {
    repository::deactivate_category(pool, id)
        .await
        .map_err(map_repo_error)
}

// --- Product units -------------------------------------------------------

pub struct CreateUnitInput {
    pub code: String,
    pub name: String,
    pub allows_fractional: bool,
}

/// Create a unit and return it with `product_count`.
pub async fn create_unit(
    pool: &PgPool,
    input: CreateUnitInput,
) -> Result<ProductUnitWithProductCount, CatalogError> {
    let code = validation::validate_unit_code(&input.code)?;
    let name = validation::validate_name(&input.name)?;

    let id = repository::create_unit(
        pool,
        NewUnit {
            code: &code,
            name: &name,
            allows_fractional: input.allows_fractional,
        },
    )
    .await
    .map_err(map_repo_error)?;

    get_unit(pool, id).await
}

/// The whole collection of units.
///
/// No pagination or search (S4): a shop manages a handful of units and the
/// product drawer needs all of them.
pub async fn list_units(
    pool: &PgPool,
    include_inactive: bool,
) -> Result<Vec<ProductUnitWithProductCount>, CatalogError> {
    repository::list_units(pool, include_inactive)
        .await
        .map_err(map_repo_error)
}

pub async fn get_unit(
    pool: &PgPool,
    id: Uuid,
) -> Result<ProductUnitWithProductCount, CatalogError> {
    repository::find_unit(pool, id)
        .await
        .map_err(map_repo_error)?
        .ok_or(CatalogError::NotFound)
}

pub struct UpdateUnitInput {
    pub name: Option<String>,
    pub is_active: Option<bool>,
    /// Tri-state as sent: `Some` on the outer option means the request
    /// carried `code` at all, which creation fixes forever.
    pub code: Option<Option<String>>,
    /// Same presence rule for `allows_fractional`.
    pub allows_fractional: Option<Option<bool>>,
}

pub async fn update_unit(
    pool: &PgPool,
    id: Uuid,
    input: UpdateUnitInput,
) -> Result<(), CatalogError> {
    if input.code.is_some() || input.allows_fractional.is_some() {
        return Err(ValidationError::UnitImmutableField.into());
    }

    let name = input
        .name
        .as_deref()
        .map(validation::validate_name)
        .transpose()?;

    if input.is_active == Some(false) {
        ensure_unit_can_be_deactivated(pool, id).await?;
    }

    repository::update_unit(
        pool,
        id,
        UnitUpdate {
            name: name.as_deref(),
            is_active: input.is_active,
        },
    )
    .await
    .map_err(map_repo_error)
}

pub async fn deactivate_unit(pool: &PgPool, id: Uuid) -> Result<(), CatalogError> {
    ensure_unit_can_be_deactivated(pool, id).await?;
    repository::deactivate_unit(pool, id)
        .await
        .map_err(map_repo_error)
}

/// The one guard both deactivation paths share (S4): the seeded `unit`
/// row is the fallback default of `products.unit_id`, so it can never be
/// deactivated. `PATCH` with `is_active: false` and
/// `POST /{id}/deactivate` both reach this function; the database trigger
/// from migration 0016 is the backstop.
async fn ensure_unit_can_be_deactivated(pool: &PgPool, id: Uuid) -> Result<(), CatalogError> {
    let unit = repository::find_unit(pool, id)
        .await
        .map_err(map_repo_error)?
        .ok_or(CatalogError::NotFound)?;
    if unit.unit.code.eq_ignore_ascii_case("unit") {
        return Err(CatalogError::UnitIsFallback);
    }
    Ok(())
}

fn normalize_optional_text(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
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
    // price to pay for not selling nonexistent stock. The joined unit rides
    // along so the whole-quantity rule is judged on the row already loaded.
    let product = sqlx::query!(
        r#"SELECT p.kind AS "kind: ProductKind", u.code AS "unit_code!", u.allows_fractional AS "unit_allows_fractional!" FROM products p JOIN product_units u ON u.id = p.unit_id WHERE p.id = $1 FOR UPDATE OF p"#,
        input.product_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(RepoError::Database)?
    .ok_or(CatalogError::NotFound)?;

    if !product.kind.tracks_stock() {
        return Err(ValidationError::ServiceHasNoStock.into());
    }
    validation::validate_whole_quantity(
        quantity,
        &product.unit_code,
        product.unit_allows_fractional,
    )?;

    // If the movement subtracts, it cannot leave stock negative.
    if input.reason.sign() < 0 {
        let current: Decimal = sqlx::query_scalar!(
            r#"
            SELECT COALESCE(SUM(
                CASE reason
                    WHEN 'purchase'                 THEN quantity
                    WHEN 'return'                   THEN quantity
                    WHEN 'purchase_return_reversal' THEN quantity
                    WHEN 'adjustment'               THEN quantity
                    WHEN 'sale'                     THEN -quantity
                    WHEN 'purchase_return'          THEN -quantity
                    WHEN 'credit_note_reversal'     THEN -quantity
                    WHEN 'loss'                     THEN -quantity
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
            source: StockMovementSource::Manual,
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
        RepoError::BarcodeTaken => CatalogError::BarcodeTaken,
        RepoError::CategoryNameTaken => CatalogError::CategoryNameTaken,
        RepoError::UnitCodeTaken => CatalogError::UnitCodeTaken,
        RepoError::UnitNameTaken => CatalogError::UnitNameTaken,
        RepoError::Database(sql) if crate::error::is_quantity_rule_violation(&sql) => {
            crate::error::log_quantity_rule_violation(&sql);
            CatalogError::QuantityRuleConflict
        }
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
