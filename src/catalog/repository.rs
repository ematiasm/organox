//! Catalog data access.
//!
//! This module's important query is `list_products`: stock is calculated with
//! an aggregate subquery, not a column. The index
//! `stock_movements (product_id, created_at DESC)` makes it cheap.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

use super::model::{
    CatalogItem, CatalogItemKind, Category, CategorySummary, CategoryWithProductCount,
    MovementReason, MovementSource, Product, ProductGroup, ProductGroupSummary,
    ProductGroupWithMemberCount, ProductKind, ProductUnit, ProductUnitSummary,
    ProductUnitWithProductCount, ProductWithStock, StockMovementSource,
};
use super::validation::ValidationError;

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("product not found")]
    NotFound,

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

    #[error("the product has movements: deactivate it instead of deleting it")]
    HasMovements,

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Raw `products` row mapping 1:1 to the table.
///
/// Exists because `sqlx::query!` needs an explicit destination type and the
/// domain `Product` uses newtypes. The conversion lives in `From`.
struct ProductRow {
    id: Uuid,
    kind: ProductKind,
    sku: Option<String>,
    barcode: Option<String>,
    name: String,
    description: Option<String>,
    cost: Option<Decimal>,
    price: Option<Decimal>,
    min_stock: Option<Decimal>,
    max_stock: Option<Decimal>,
    group_id: Option<Uuid>,
    category_id: Option<Uuid>,
    unit_id: Uuid,
    is_active: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl From<ProductRow> for Product {
    fn from(row: ProductRow) -> Self {
        Product {
            id: row.id,
            kind: row.kind,
            sku: row.sku,
            barcode: row.barcode,
            name: row.name,
            description: row.description,
            cost: row.cost,
            price: row.price,
            min_stock: row.min_stock,
            max_stock: row.max_stock,
            group_id: row.group_id,
            category_id: row.category_id,
            unit_id: row.unit_id,
            is_active: row.is_active,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// The joined group of a product row, or `None` when it belongs to no group.
///
/// `products.group_id` is a foreign key, so an id always brings its columns
/// with it: a missing summary with a present id would be a broken constraint,
/// not a product without a group.
fn group_summary(
    id: Option<Uuid>,
    name: Option<String>,
    share_cost: Option<bool>,
    share_price: Option<bool>,
    share_category: Option<bool>,
) -> Option<ProductGroupSummary> {
    Some(ProductGroupSummary {
        id: id?,
        name: name?,
        share_cost: share_cost?,
        share_price: share_price?,
        share_category: share_category?,
    })
}

/// The joined category of a product row, or `None` when uncategorized.
fn category_summary(id: Option<Uuid>, name: Option<String>) -> Option<CategorySummary> {
    Some(CategorySummary {
        id: id?,
        name: name?,
    })
}

/// The joined unit of a product row. `products.unit_id` is `NOT NULL` and the
/// read queries join `product_units`, so the summary always exists.
fn unit_summary(
    id: Uuid,
    code: String,
    name: String,
    allows_fractional: bool,
) -> ProductUnitSummary {
    ProductUnitSummary {
        id,
        code,
        name,
        allows_fractional,
    }
}

pub struct NewProduct<'a> {
    pub kind: ProductKind,
    pub sku: Option<&'a str>,
    pub barcode: Option<&'a str>,
    pub name: &'a str,
    pub description: Option<&'a str>,
    pub cost: Option<Decimal>,
    pub price: Option<Decimal>,
    pub min_stock: Option<Decimal>,
    pub max_stock: Option<Decimal>,
    pub group_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    pub unit_id: Uuid,
}

/// Generic over the executor so a create can join the service transaction: the
/// group lock and the membership write must see the same snapshot.
pub async fn create_product<'e, E>(executor: E, new: NewProduct<'_>) -> Result<Uuid, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let id = Uuid::now_v7();

    sqlx::query!(
        r#"
        INSERT INTO products (id, kind, sku, barcode, name, description, cost, price, min_stock, max_stock, group_id, category_id, unit_id)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
        "#,
        id,
        new.kind as ProductKind,
        new.sku,
        new.barcode,
        new.name,
        new.description,
        new.cost,
        new.price,
        new.min_stock,
        new.max_stock,
        new.group_id,
        new.category_id,
        new.unit_id,
    )
    .execute(executor)
    .await
    .map_err(|err| {
        if is_sku_violation(&err) {
            RepoError::SkuTaken
        } else if is_barcode_violation(&err) {
            RepoError::BarcodeTaken
        } else {
            RepoError::Database(err)
        }
    })?;

    Ok(id)
}

fn is_sku_violation(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db_err) if db_err.constraint() == Some("products_sku_unique"))
}

fn is_barcode_violation(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db_err) if db_err.constraint() == Some("products_barcode_unique"))
}

fn is_category_name_violation(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db_err) if db_err.constraint() == Some("categories_name_unique"))
}

fn is_unit_code_violation(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db_err) if db_err.constraint() == Some("product_units_code_unique"))
}

fn is_unit_name_violation(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db_err) if db_err.constraint() == Some("product_units_name_unique"))
}

fn map_unit_violation(err: sqlx::Error) -> RepoError {
    if is_unit_code_violation(&err) {
        RepoError::UnitCodeTaken
    } else if is_unit_name_violation(&err) {
        RepoError::UnitNameTaken
    } else {
        RepoError::Database(err)
    }
}

/// Catalog query with calculated stock.
///
/// The `LEFT JOIN LATERAL` with `SUM` runs once per product and uses the index.
/// It avoids the common mistake of `N+1` queries or adding a column that must
/// later be reconciled.
///
/// The sign is applied in SQL with `CASE`, replicating `MovementReason::sign`.
/// This is the only deliberate duplication of that rule and integration tests
/// cover it by comparing both paths.
/// A page of products plus the number of products the filters match in total.
///
/// `pattern` are the finished `LIKE` patterns built by [`crate::search::patterns`],
/// one per word the operator typed, not the operator's text: escaping and
/// splitting happen once, in the service, and this layer only binds them. A raw
/// string here would silently lose substring matching.
///
/// `total` is what lets a client tell a full page from the last page. Without
/// it a caller that pages by `limit`/`offset` can only guess whether more rows
/// exist, which is how the product list truncated silently at 50 (issue #22).
#[allow(clippy::too_many_arguments)]
pub async fn list_products(
    pool: &PgPool,
    kind: Option<ProductKind>,
    include_inactive: bool,
    pattern: Option<&[String]>,
    group_id: Option<Uuid>,
    category_id: Option<Uuid>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ProductWithStock>, i64), RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.kind AS "kind: ProductKind",
            p.sku,
            p.barcode,
            p.name,
            p.description,
            p.cost,
            p.price,
            p.min_stock,
            p.max_stock,
            p.group_id,
            g.name AS "group_name?",
            g.share_cost AS "group_share_cost?",
            g.share_price AS "group_share_price?",
            g.share_category AS "group_share_category?",
            p.category_id,
            c.name AS "category_name?",
            p.unit_id,
            u.code AS "unit_code!",
            u.name AS "unit_name!",
            u.allows_fractional AS "unit_allows_fractional!",
            p.is_active,
            p.created_at,
            p.updated_at,
            s.stock,
            -- Latest unit cost actually paid, for the UI warning that compares
            -- it with the manual cost. `purchase_items_product_id_idx` serves
            -- the lookup and the join keeps returned goods out: a purchase
            -- return is a separate document, not a lower price.
            (
                SELECT pi.unit_cost
                FROM purchase_items pi
                JOIN purchases pu ON pu.id = pi.purchase_id
                WHERE pi.product_id = p.id
                  AND pu.status = 'completed'
                ORDER BY pu.completed_at DESC, pu.id DESC
                LIMIT 1
            ) AS last_purchase_unit_cost,
            -- Window function, not a second query: the count of every matching
            -- row is computed in the same pass as the page. `COUNT(*) OVER ()`
            -- is evaluated after the WHERE clause and before LIMIT/OFFSET, so it
            -- is the total, and it survives an empty page because the row set
            -- it counts is the filtered one.
            COUNT(*) OVER () AS "total!"
        FROM products p
        LEFT JOIN public.product_groups g ON g.id = p.group_id
        LEFT JOIN public.categories c ON c.id = p.category_id
        JOIN public.product_units u ON u.id = p.unit_id
        LEFT JOIN LATERAL (
            SELECT COALESCE(SUM(
                CASE m.reason
                    WHEN 'purchase'                 THEN m.quantity
                    WHEN 'return'                   THEN m.quantity
                    WHEN 'purchase_return_reversal' THEN m.quantity
                    WHEN 'adjustment'               THEN m.quantity
                    WHEN 'sale'                     THEN -m.quantity
                    WHEN 'purchase_return'          THEN -m.quantity
                    WHEN 'credit_note_reversal'     THEN -m.quantity
                    WHEN 'loss'                     THEN -m.quantity
                END
            ), 0) AS stock
            FROM stock_movements m
            WHERE m.product_id = p.id
        ) s ON true
        WHERE ($1::product_kind IS NULL OR p.kind = $1::product_kind)
          AND ($2::bool OR p.is_active)
          -- A product matches the search through its own name or SKU, or
          -- through the name of its group: searching a group name lists its
          -- variants, which is what makes the group a catalog item.
          AND public.search_matches(
              $3::text[],
              concat_ws(' ', p.name, p.sku, p.barcode, g.name)
          )
          AND ($4::uuid IS NULL OR p.group_id = $4::uuid)
          AND ($5::uuid IS NULL OR p.category_id = $5::uuid)
        ORDER BY p.name, p.id
        LIMIT $6 OFFSET $7
        "#,
        kind as Option<ProductKind>,
        include_inactive,
        pattern,
        group_id,
        category_id,
        limit,
        offset,
    )
    .fetch_all(pool)
    .await?;

    // Every row of a page carries the same total, so any row answers for it.
    // An empty page carries none, which is why the caller re-counts in that
    // case instead of trusting a zero it cannot distinguish from "no rows".
    let total = rows.first().map(|r| r.total).unwrap_or(-1);

    let items = rows
        .into_iter()
        .map(|r| {
            let kind = r.kind;
            let group = group_summary(
                r.group_id,
                r.group_name,
                r.group_share_cost,
                r.group_share_price,
                r.group_share_category,
            );
            let category = category_summary(r.category_id, r.category_name);
            let product = Product::from(ProductRow {
                id: r.id,
                kind,
                sku: r.sku,
                barcode: r.barcode,
                name: r.name,
                description: r.description,
                cost: r.cost,
                price: r.price,
                min_stock: r.min_stock,
                max_stock: r.max_stock,
                group_id: r.group_id,
                category_id: r.category_id,
                unit_id: r.unit_id,
                is_active: r.is_active,
                created_at: r.created_at,
                updated_at: r.updated_at,
            });

            ProductWithStock {
                // For a service stock is `None`, not `Some(0)`: "not applicable"
                // and "zero units" are different things.
                stock: kind
                    .tracks_stock()
                    .then_some(r.stock.unwrap_or(Decimal::ZERO)),
                product,
                last_purchase_unit_cost: r.last_purchase_unit_cost,
                group,
                category,
                unit: unit_summary(
                    r.unit_id,
                    r.unit_code,
                    r.unit_name,
                    r.unit_allows_fractional,
                ),
            }
        })
        .collect();

    Ok((items, total))
}

/// The number of products the same filters match, ignoring the page.
///
/// Only the empty-page case of [`list_products`] needs this: `COUNT(*) OVER ()`
/// reports nothing when the page holds no rows, and an offset past the end is a
/// real case once a client pages by `offset` (a product deleted between two
/// requests is enough). Returning 0 there would tell the client the catalog is
/// empty instead of telling it to come back to an earlier page.
pub async fn count_products(
    pool: &PgPool,
    kind: Option<ProductKind>,
    include_inactive: bool,
    pattern: Option<&[String]>,
    group_id: Option<Uuid>,
    category_id: Option<Uuid>,
) -> Result<i64, RepoError> {
    let total = sqlx::query!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM products p
        LEFT JOIN public.product_groups g ON g.id = p.group_id
        WHERE ($1::product_kind IS NULL OR p.kind = $1::product_kind)
          AND ($2::bool OR p.is_active)
          -- The same predicate as `list_products`: a re-count that searched
          -- less would report a total the page can never reach.
          AND public.search_matches(
              $3::text[],
              concat_ws(' ', p.name, p.sku, p.barcode, g.name)
          )
          AND ($4::uuid IS NULL OR p.group_id = $4::uuid)
          AND ($5::uuid IS NULL OR p.category_id = $5::uuid)
        "#,
        kind as Option<ProductKind>,
        include_inactive,
        pattern,
        group_id,
        category_id,
    )
    .fetch_one(pool)
    .await?;

    Ok(total.count)
}

/// A page of matched catalog items — groups plus standalone catalog items —
/// together with the number of items the search matches in total.
///
/// Two statements, deliberately in this order (S21, D9):
///
/// 1. The matched set is built and paginated first. One row per active group
///    (matching its own name, or the name/SKU of one of its active members) and
///    one row per active standalone catalog item matching its own name/SKU.
///    `COUNT(*) OVER ()` is computed over that CTE — after the filters and
///    before `LIMIT`/`OFFSET` — so `total` counts matches, not the page.
/// 2. Only the ids that page kept are expanded into full product rows, with the
///    stock `LATERAL` and the last-purchase-cost subquery. Those per-product
///    reads are what would make the whole search expensive, and running them
///    after the page keeps them proportional to the page instead of the match
///    set.
///
/// `kind` and `include_inactive` are the catalogue's own filters
/// ([`list_products`]), so a client that needs a narrower offer than "everything
/// active" does not have to filter the page it receives: a caller asking for
/// services gets no group at all, because a group hit is made of product
/// variants; `include_inactive` drops every `is_active` test, the member
/// lookups included.
///
/// The SQL `ORDER BY` is what places items by name then id and members by name
/// then id; assembly below only groups the loaded rows under their item, so it
/// never reorders across a page boundary.
pub async fn search_catalog(
    pool: &PgPool,
    kind: Option<ProductKind>,
    include_inactive: bool,
    pattern: Option<&[String]>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<CatalogItem>, i64), RepoError> {
    let rows = sqlx::query!(
        r#"
        WITH matched AS (
            SELECT
                'group'::text AS kind,
                pg.id AS item_id,
                pg.name AS item_name,
                pg.share_cost,
                pg.share_price,
                pg.share_category,
                -- The member the operator's text hit, so the client can point
                -- at the variant it searched for. `NULL` when only the group
                -- name matched. A membership-index probe, not the stock work,
                -- so it is cheap on every matched group.
                (
                    SELECT m.id
                    FROM products m
                    WHERE m.group_id = pg.id
                      AND ($2::bool OR m.is_active)
                      AND public.search_matches(
                          $3::text[],
                          concat_ws(' ', m.name, m.sku, m.barcode)
                      )
                    ORDER BY m.name, m.id
                    LIMIT 1
                ) AS matched_product_id
            FROM product_groups pg
            WHERE ($2::bool OR pg.is_active)
              -- A group is a catalog item made of product variants, so a
              -- caller asking for services rules every group out.
              AND $1::product_kind IS DISTINCT FROM 'service'::public.product_kind
              AND public.search_matches(
                  $3::text[],
                  concat_ws(
                      ' ',
                      pg.name,
                      -- A group is a catalog item: its variants make it findable.
                      (
                          SELECT string_agg(
                              concat_ws(' ', m.name, m.sku, m.barcode),
                              ' '
                          )
                          FROM products m
                          WHERE m.group_id = pg.id
                            AND ($2::bool OR m.is_active)
                      )
                  )
              )
            UNION ALL
            -- Standalone items (products and services) are their own hit: no
            -- group, so no equivalents to offer.
            SELECT
                'product'::text AS kind,
                p.id AS item_id,
                p.name AS item_name,
                false AS share_cost,
                false AS share_price,
                false AS share_category,
                NULL::uuid AS matched_product_id
            FROM products p
            WHERE ($2::bool OR p.is_active)
              AND p.group_id IS NULL
              AND ($1::product_kind IS NULL OR p.kind = $1::product_kind)
              AND public.search_matches(
                  $3::text[],
                  concat_ws(' ', p.name, p.sku, p.barcode)
              )
        )
        SELECT
            kind AS "kind!",
            item_id AS "item_id!",
            item_name AS "item_name!",
            share_cost AS "share_cost!",
            share_price AS "share_price!",
            share_category AS "share_category!",
            matched_product_id,
            COUNT(*) OVER () AS "total!"
        FROM matched
        ORDER BY item_name, item_id
        LIMIT $4 OFFSET $5
        "#,
        kind as Option<ProductKind>,
        include_inactive,
        pattern,
        limit,
        offset,
    )
    .fetch_all(pool)
    .await?;

    // An empty page carries no `COUNT(*) OVER ()` value, and an offset past the
    // end is a real case once a client pages by `offset`. Re-count so a stale
    // page link reports the real number of matches instead of zero.
    if rows.is_empty() {
        let total = count_catalog_items(pool, kind, include_inactive, pattern).await?;
        return Ok((Vec::new(), total));
    }

    let total = rows[0].total;
    let group_ids: Vec<Uuid> = rows
        .iter()
        .filter(|row| row.kind == "group")
        .map(|row| row.item_id)
        .collect();
    let product_ids: Vec<Uuid> = rows
        .iter()
        .filter(|row| row.kind != "group")
        .map(|row| row.item_id)
        .collect();

    // (2) The full rows, for the page's ids only. `is_active` is what keeps an
    // inactive sibling out of `members`: a POS must never offer one for sale.
    // The catalogue's `include_inactive` drops that rule with the others, for a
    // caller that is editing the catalog rather than selling from it.
    let loaded = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.kind AS "kind: ProductKind",
            p.sku,
            p.barcode,
            p.name,
            p.description,
            p.cost,
            p.price,
            p.min_stock,
            p.max_stock,
            p.group_id,
            g.name AS "group_name?",
            g.share_cost AS "group_share_cost?",
            g.share_price AS "group_share_price?",
            g.share_category AS "group_share_category?",
            p.category_id,
            c.name AS "category_name?",
            p.unit_id,
            u.code AS "unit_code!",
            u.name AS "unit_name!",
            u.allows_fractional AS "unit_allows_fractional!",
            p.is_active,
            p.created_at,
            p.updated_at,
            s.stock,
            (
                SELECT pi.unit_cost
                FROM purchase_items pi
                JOIN purchases pu ON pu.id = pi.purchase_id
                WHERE pi.product_id = p.id
                  AND pu.status = 'completed'
                ORDER BY pu.completed_at DESC, pu.id DESC
                LIMIT 1
            ) AS last_purchase_unit_cost
        FROM products p
        LEFT JOIN public.product_groups g ON g.id = p.group_id
        LEFT JOIN public.categories c ON c.id = p.category_id
        JOIN public.product_units u ON u.id = p.unit_id
        LEFT JOIN LATERAL (
            SELECT COALESCE(SUM(
                CASE m.reason
                    WHEN 'purchase'                 THEN m.quantity
                    WHEN 'return'                   THEN m.quantity
                    WHEN 'purchase_return_reversal' THEN m.quantity
                    WHEN 'adjustment'               THEN m.quantity
                    WHEN 'sale'                     THEN -m.quantity
                    WHEN 'purchase_return'          THEN -m.quantity
                    WHEN 'credit_note_reversal'     THEN -m.quantity
                    WHEN 'loss'                     THEN -m.quantity
                END
            ), 0) AS stock
            FROM stock_movements m
            WHERE m.product_id = p.id
        ) s ON true
        WHERE ($1::bool OR p.is_active)
          AND (p.id = ANY($2::uuid[]) OR p.group_id = ANY($3::uuid[]))
        ORDER BY p.name, p.id
        "#,
        include_inactive,
        &product_ids,
        &group_ids,
    )
    .fetch_all(pool)
    .await?;

    // (3) Group the loaded rows under the item they belong to. Both maps keep
    // the order the query returned, which is `p.name, p.id`.
    let mut standalone: HashMap<Uuid, ProductWithStock> = HashMap::new();
    let mut members: HashMap<Uuid, Vec<ProductWithStock>> = HashMap::new();
    for row in loaded {
        let kind = row.kind;
        let group_id = row.group_id;
        let group = group_summary(
            row.group_id,
            row.group_name,
            row.group_share_cost,
            row.group_share_price,
            row.group_share_category,
        );
        let category = category_summary(row.category_id, row.category_name);
        let product = Product::from(ProductRow {
            id: row.id,
            kind,
            sku: row.sku,
            barcode: row.barcode,
            name: row.name,
            description: row.description,
            cost: row.cost,
            price: row.price,
            min_stock: row.min_stock,
            max_stock: row.max_stock,
            group_id: row.group_id,
            category_id: row.category_id,
            unit_id: row.unit_id,
            is_active: row.is_active,
            created_at: row.created_at,
            updated_at: row.updated_at,
        });
        let item = ProductWithStock {
            stock: kind
                .tracks_stock()
                .then_some(row.stock.unwrap_or(Decimal::ZERO)),
            product,
            last_purchase_unit_cost: row.last_purchase_unit_cost,
            group,
            category,
            unit: unit_summary(
                row.unit_id,
                row.unit_code,
                row.unit_name,
                row.unit_allows_fractional,
            ),
        };

        match group_id {
            Some(id) => members.entry(id).or_default().push(item),
            None => {
                standalone.insert(item.product.id, item);
            }
        }
    }

    let items = rows
        .into_iter()
        .filter_map(|row| {
            if row.kind == "group" {
                return Some(CatalogItem {
                    kind: CatalogItemKind::Group,
                    group: Some(ProductGroupSummary {
                        id: row.item_id,
                        name: row.item_name,
                        share_cost: row.share_cost,
                        share_price: row.share_price,
                        share_category: row.share_category,
                    }),
                    product: None,
                    matched_product_id: row.matched_product_id,
                    members: members.remove(&row.item_id).unwrap_or_default(),
                });
            }

            // A standalone item deactivated between the two statements has no
            // row to return, and a `product` hit without a product would be a
            // shape a client cannot render. Drop it: the re-count above keeps
            // the total exact for the next request.
            standalone.remove(&row.item_id).map(|product| CatalogItem {
                kind: CatalogItemKind::Product,
                group: None,
                product: Some(product),
                matched_product_id: None,
                members: Vec::new(),
            })
        })
        .collect();

    Ok((items, total))
}

/// The number of catalog items the same search matches, ignoring the page.
///
/// Only the empty-page case of [`search_catalog`] needs it, for the reason
/// documented on [`count_products`]: the matched set is in the CTE, the page is
/// not, so the same filters have to be stated again.
async fn count_catalog_items(
    pool: &PgPool,
    kind: Option<ProductKind>,
    include_inactive: bool,
    pattern: Option<&[String]>,
) -> Result<i64, RepoError> {
    let total = sqlx::query!(
        r#"
        WITH matched AS (
            SELECT pg.id
            FROM product_groups pg
            WHERE ($2::bool OR pg.is_active)
              AND $1::product_kind IS DISTINCT FROM 'service'::public.product_kind
              AND public.search_matches(
                  $3::text[],
                  concat_ws(
                      ' ',
                      pg.name,
                      (
                          SELECT string_agg(
                              concat_ws(' ', m.name, m.sku, m.barcode),
                              ' '
                          )
                          FROM products m
                          WHERE m.group_id = pg.id
                            AND ($2::bool OR m.is_active)
                      )
                  )
              )
            UNION ALL
            SELECT p.id
            FROM products p
            WHERE ($2::bool OR p.is_active)
              AND p.group_id IS NULL
              AND ($1::product_kind IS NULL OR p.kind = $1::product_kind)
              AND public.search_matches(
                  $3::text[],
                  concat_ws(' ', p.name, p.sku, p.barcode)
              )
        )
        SELECT COUNT(*) AS "count!" FROM matched
        "#,
        kind as Option<ProductKind>,
        include_inactive,
        pattern,
    )
    .fetch_one(pool)
    .await?;

    Ok(total.count)
}

pub async fn find_product(pool: &PgPool, id: Uuid) -> Result<Option<ProductWithStock>, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.kind AS "kind: ProductKind",
            p.sku,
            p.barcode,
            p.name,
            p.description,
            p.cost,
            p.price,
            p.min_stock,
            p.max_stock,
            p.group_id,
            g.name AS "group_name?",
            g.share_cost AS "group_share_cost?",
            g.share_price AS "group_share_price?",
            g.share_category AS "group_share_category?",
            p.category_id,
            c.name AS "category_name?",
            p.unit_id,
            u.code AS "unit_code!",
            u.name AS "unit_name!",
            u.allows_fractional AS "unit_allows_fractional!",
            p.is_active,
            p.created_at,
            p.updated_at,
            s.stock,
            (
                SELECT pi.unit_cost
                FROM purchase_items pi
                JOIN purchases pu ON pu.id = pi.purchase_id
                WHERE pi.product_id = p.id
                  AND pu.status = 'completed'
                ORDER BY pu.completed_at DESC, pu.id DESC
                LIMIT 1
            ) AS last_purchase_unit_cost
        FROM products p
        LEFT JOIN public.product_groups g ON g.id = p.group_id
        LEFT JOIN public.categories c ON c.id = p.category_id
        JOIN public.product_units u ON u.id = p.unit_id
        LEFT JOIN LATERAL (
            SELECT COALESCE(SUM(
                CASE m.reason
                    WHEN 'purchase'                 THEN m.quantity
                    WHEN 'return'                   THEN m.quantity
                    WHEN 'purchase_return_reversal' THEN m.quantity
                    WHEN 'adjustment'               THEN m.quantity
                    WHEN 'sale'                     THEN -m.quantity
                    WHEN 'purchase_return'          THEN -m.quantity
                    WHEN 'credit_note_reversal'     THEN -m.quantity
                    WHEN 'loss'                     THEN -m.quantity
                END
            ), 0) AS stock
            FROM stock_movements m
            WHERE m.product_id = p.id
        ) s ON true
        WHERE p.id = $1
        "#,
        id
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|r| {
        let kind = r.kind;
        let group = group_summary(
            r.group_id,
            r.group_name,
            r.group_share_cost,
            r.group_share_price,
            r.group_share_category,
        );
        let category = category_summary(r.category_id, r.category_name);
        let product = Product::from(ProductRow {
            id: r.id,
            kind,
            sku: r.sku,
            barcode: r.barcode,
            name: r.name,
            description: r.description,
            cost: r.cost,
            price: r.price,
            min_stock: r.min_stock,
            max_stock: r.max_stock,
            group_id: r.group_id,
            category_id: r.category_id,
            unit_id: r.unit_id,
            is_active: r.is_active,
            created_at: r.created_at,
            updated_at: r.updated_at,
        });

        ProductWithStock {
            stock: kind
                .tracks_stock()
                .then_some(r.stock.unwrap_or(Decimal::ZERO)),
            product,
            last_purchase_unit_cost: r.last_purchase_unit_cost,
            group,
            category,
            unit: unit_summary(
                r.unit_id,
                r.unit_code,
                r.unit_name,
                r.unit_allows_fractional,
            ),
        }
    }))
}

/// The numbers a cost write reads off a product row.
///
/// Deliberately not [`Product`]: the cost rules need the stored pair and the
/// membership, nothing else, and they read the row twice (once without a lock
/// to learn the group, once under it to write).
pub struct ProductCostState {
    pub kind: ProductKind,
    pub cost: Option<Decimal>,
    pub price: Option<Decimal>,
    pub min_stock: Option<Decimal>,
    pub max_stock: Option<Decimal>,
    pub group_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    pub unit_id: Uuid,
    /// The stored unit's code and fraction rule, joined in the same reads:
    /// an update validates `min_stock` and blocked unit/kind transitions
    /// against them without a second query.
    pub unit_code: String,
    pub unit_allows_fractional: bool,
}

/// Read that state **without** a lock.
///
/// Only the lock order makes this safe: the answer decides which group rows to
/// lock first, and the row is re-read under its own lock before anything is
/// written.
pub async fn product_cost_state<'e, E>(
    executor: E,
    id: Uuid,
) -> Result<Option<ProductCostState>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let row = sqlx::query!(
        r#"SELECT p.kind AS "kind: ProductKind", p.cost, p.price, p.min_stock, p.max_stock, p.group_id, p.category_id, p.unit_id, u.code AS "unit_code!", u.allows_fractional AS "unit_allows_fractional!" FROM products p JOIN product_units u ON u.id = p.unit_id WHERE p.id = $1"#,
        id
    )
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|r| ProductCostState {
        kind: r.kind,
        cost: r.cost,
        price: r.price,
        min_stock: r.min_stock,
        max_stock: r.max_stock,
        group_id: r.group_id,
        category_id: r.category_id,
        unit_id: r.unit_id,
        unit_code: r.unit_code,
        unit_allows_fractional: r.unit_allows_fractional,
    }))
}

/// The same state, with the row locked until commit.
///
/// Every write derives from the pair read here, so a concurrent price edit must
/// commit first instead of being overwritten with a price calculated from a
/// stale pair.
pub async fn lock_product_cost_state<'e, E>(
    executor: E,
    id: Uuid,
) -> Result<Option<ProductCostState>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let row = sqlx::query!(
        r#"SELECT p.kind AS "kind: ProductKind", p.cost, p.price, p.min_stock, p.max_stock, p.group_id, p.category_id, p.unit_id, u.code AS "unit_code!", u.allows_fractional AS "unit_allows_fractional!" FROM products p JOIN product_units u ON u.id = p.unit_id WHERE p.id = $1 FOR UPDATE OF p"#,
        id
    )
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|r| ProductCostState {
        kind: r.kind,
        cost: r.cost,
        price: r.price,
        min_stock: r.min_stock,
        max_stock: r.max_stock,
        group_id: r.group_id,
        category_id: r.category_id,
        unit_id: r.unit_id,
        unit_code: r.unit_code,
        unit_allows_fractional: r.unit_allows_fractional,
    }))
}

/// The same state, with every product row a shared-cost write can touch locked
/// in ONE statement.
///
/// The predicate covers the edited product and every member of `group_id`, and
/// the engine takes the row locks in the ascending `id` order S13 fixes (S34).
/// The single statement is the point: locking the edited row on its own first and
/// the members afterwards would let two crossing moves each hold a row the other
/// asks for, and the engine aborts one with `40P01`. A move therefore takes this
/// statement without ever holding the group it leaves.
///
/// The member set is stable while the caller holds the `product_groups` row: a
/// create, a move in and a group policy write all take that row first. A member
/// that leaves while this statement waits no longer matches the predicate and is
/// skipped by the READ COMMITTED re-check, so the old group's rewrite never
/// resurrects it.
pub async fn lock_product_cost_state_and_members<'e, E>(
    executor: E,
    id: Uuid,
    group_id: Uuid,
) -> Result<Option<ProductCostState>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let rows = sqlx::query!(
        r#"
        SELECT p.id, p.kind AS "kind: ProductKind", p.cost, p.price, p.min_stock, p.max_stock, p.group_id, p.category_id, p.unit_id, u.code AS "unit_code!", u.allows_fractional AS "unit_allows_fractional!"
        FROM products p
        JOIN product_units u ON u.id = p.unit_id
        WHERE p.id = $1 OR p.group_id = $2
        ORDER BY p.id
        FOR UPDATE OF p
        "#,
        id,
        group_id,
    )
    .fetch_all(executor)
    .await?;

    Ok(rows
        .into_iter()
        .find(|r| r.id == id)
        .map(|r| ProductCostState {
            kind: r.kind,
            cost: r.cost,
            price: r.price,
            min_stock: r.min_stock,
            max_stock: r.max_stock,
            group_id: r.group_id,
            category_id: r.category_id,
            unit_id: r.unit_id,
            unit_code: r.unit_code,
            unit_allows_fractional: r.unit_allows_fractional,
        }))
}

pub struct ProductUpdate<'a> {
    pub sku: Option<&'a str>,
    /// Whether the request states a new barcode at all. `false` leaves the
    /// stored `barcode` untouched, which is what an omitted field means.
    pub barcode_changed: bool,
    /// The new barcode when `barcode_changed`: `None` clears it (an explicit
    /// `null` or blank string), `Some` sets or updates it.
    pub barcode_value: Option<&'a str>,
    pub name: Option<&'a str>,
    pub description: Option<&'a str>,
    pub cost: Option<Decimal>,
    pub price: Option<Decimal>,
    /// Whether the request states new stock bounds. Both bounds always move
    /// together because the DB requires them paired; `false` leaves both as
    /// stored.
    pub stock_bounds_changed: bool,
    pub min_stock: Option<Decimal>,
    pub max_stock: Option<Decimal>,
    pub is_active: Option<bool>,
    /// Whether the request states a new membership at all. `false` leaves the
    /// stored `group_id` untouched, which is what an omitted field means.
    pub group_id_changed: bool,
    /// The new membership when `group_id_changed`: `None` clears it (an explicit
    /// `null` in the request), `Some` assigns or moves the product.
    pub group_id_value: Option<Uuid>,
    /// Whether the request states a new category at all. `false` leaves the
    /// stored `category_id` untouched.
    pub category_id_changed: bool,
    /// The new category when `category_id_changed`: `None` clears it (`null`),
    /// `Some` assigns or moves the product/service to that category.
    pub category_id_value: Option<Uuid>,
    /// Whether the request states a new unit at all. `false` leaves the
    /// stored `unit_id` untouched. There is no cleared state: the column is
    /// `NOT NULL`, so a change always carries a value.
    pub unit_id_changed: bool,
    /// The new unit when `unit_id_changed`.
    pub unit_id_value: Option<Uuid>,
}

/// Update only fields that are present.
///
/// `COALESCE($n, column)` makes `NULL` mean "do not touch". It deliberately
/// does not allow setting `price` or `cost` back to NULL (clearing them); that
/// requires an explicit marker, to be added when a real use case calls for it.
///
/// `price` is written here even when the request did not name it: the service
/// derives it from a new `cost` so the row keeps its margin.
///
/// Membership, category, and `barcode` cannot use `COALESCE`: each has three
/// states (unchanged, cleared, assigned) and "cleared" is a `NULL` value, which
/// `COALESCE` would read as "do not touch". The `*_changed`/`*_value` pairs
/// state all three explicitly instead.
pub async fn update_product<'e, E>(
    executor: E,
    id: Uuid,
    update: ProductUpdate<'_>,
) -> Result<(), RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let result = sqlx::query!(
        r#"
        UPDATE products
        SET sku         = COALESCE($2, sku),
            barcode     = CASE WHEN $11::bool THEN $12::text ELSE barcode END,
            name        = COALESCE($3, name),
            description = COALESCE($4, description),
            cost        = COALESCE($5, cost),
            price       = COALESCE($6, price),
            min_stock   = CASE WHEN $7::bool THEN $8::numeric ELSE min_stock END,
            max_stock   = CASE WHEN $7::bool THEN $9::numeric ELSE max_stock END,
            is_active   = COALESCE($10, is_active),
            group_id    = CASE WHEN $13::bool THEN $14::uuid ELSE group_id END,
            category_id = CASE WHEN $15::bool THEN $16::uuid ELSE category_id END,
            unit_id     = CASE WHEN $17::bool THEN $18::uuid ELSE unit_id END
        WHERE id = $1
        "#,
        id,
        update.sku,
        update.name,
        update.description,
        update.cost,
        update.price,
        update.stock_bounds_changed,
        update.min_stock,
        update.max_stock,
        update.is_active,
        update.barcode_changed,
        update.barcode_value,
        update.group_id_changed,
        update.group_id_value,
        update.category_id_changed,
        update.category_id_value,
        update.unit_id_changed,
        update.unit_id_value,
    )
    .execute(executor)
    .await
    .map_err(|err| {
        if is_sku_violation(&err) {
            RepoError::SkuTaken
        } else if is_barcode_violation(&err) {
            RepoError::BarcodeTaken
        } else {
            RepoError::Database(err)
        }
    })?;

    if result.rows_affected() == 0 {
        return Err(RepoError::NotFound);
    }
    Ok(())
}

/// Deactivate a product. Never delete it: it has movement history and the
/// ledger cannot be modified.
///
/// Returns 404 if nonexistent. Idempotent if already inactive.
pub async fn deactivate_product(pool: &PgPool, id: Uuid) -> Result<(), RepoError> {
    let result = sqlx::query!("UPDATE products SET is_active = false WHERE id = $1", id)
        .execute(pool)
        .await?;

    if result.rows_affected() == 0 {
        return Err(RepoError::NotFound);
    }
    Ok(())
}

pub struct NewMovement<'a> {
    pub product_id: Uuid,
    pub reason: MovementReason,
    pub quantity: Decimal,
    pub unit_cost: Option<Decimal>,
    pub note: Option<&'a str>,
    pub created_by: Option<Uuid>,
    pub source: StockMovementSource,
}

/// Generic over the executor to participate in the service transaction: the
/// `SELECT FOR UPDATE` and `INSERT` must see the same snapshot.
pub async fn insert_movement<'e, E>(executor: E, new: NewMovement<'_>) -> Result<Uuid, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let id = Uuid::now_v7();

    sqlx::query!(
        r#"
        INSERT INTO stock_movements
            (id, product_id, reason, quantity, unit_cost, note, created_by,
             sale_id, purchase_id, credit_note_id, purchase_return_id)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
        "#,
        id,
        new.product_id,
        new.reason as MovementReason,
        new.quantity,
        new.unit_cost,
        new.note,
        new.created_by,
        new.source.sale_id(),
        new.source.purchase_id(),
        new.source.credit_note_id(),
        new.source.purchase_return_id(),
    )
    .execute(executor)
    .await
    .map_err(|err| {
        // FK violation = product does not exist. Translate it to avoid leaking
        // constraint names to the client.
        if matches!(&err, sqlx::Error::Database(db) if db.constraint() == Some("stock_movements_product_id_fkey"))
        {
            RepoError::NotFound
        } else {
            RepoError::Database(err)
        }
    })?;

    Ok(id)
}

pub struct MovementRow {
    pub id: Uuid,
    pub reason: MovementReason,
    pub quantity: Decimal,
    pub signed_quantity: Decimal,
    pub unit_cost: Option<Decimal>,
    pub note: Option<String>,
    pub created_by: Option<Uuid>,
    pub operator: Option<crate::auth::ActorRef>,
    pub source: Option<MovementSource>,
    pub created_at: DateTime<Utc>,
}

/// Resolve the originating document from the movement's four typed foreign
/// keys. The database permits at most one at a time, and the joined parent ids
/// turn a credit note or purchase return into a navigable source.
fn movement_source(
    sale_id: Option<Uuid>,
    purchase_id: Option<Uuid>,
    credit_note_id: Option<Uuid>,
    credit_note_sale_id: Option<Uuid>,
    purchase_return_id: Option<Uuid>,
    purchase_return_purchase_id: Option<Uuid>,
) -> Option<MovementSource> {
    if let Some(id) = sale_id {
        Some(MovementSource::Sale { id })
    } else if let Some(id) = purchase_id {
        Some(MovementSource::Purchase { id })
    } else if let Some(id) = credit_note_id {
        credit_note_sale_id.map(|sale_id| MovementSource::CreditNote { id, sale_id })
    } else if let Some(id) = purchase_return_id {
        purchase_return_purchase_id
            .map(|purchase_id| MovementSource::PurchaseReturn { id, purchase_id })
    } else {
        None
    }
}

/// Product history, newest first.
pub async fn list_movements(
    pool: &PgPool,
    product_id: Uuid,
    limit: i64,
) -> Result<Vec<MovementRow>, RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            m.id,
            m.reason AS "reason: MovementReason",
            m.quantity,
            CASE m.reason
                WHEN 'purchase'                 THEN m.quantity
                WHEN 'return'                   THEN m.quantity
                WHEN 'purchase_return_reversal' THEN m.quantity
                WHEN 'adjustment'               THEN m.quantity
                WHEN 'sale'                     THEN -m.quantity
                WHEN 'purchase_return'          THEN -m.quantity
                WHEN 'credit_note_reversal'     THEN -m.quantity
                WHEN 'loss'                     THEN -m.quantity
            END AS "signed_quantity!",
            m.unit_cost,
            m.note,
            m.created_by,
            u.id AS "operator_id?",
            u.display_name AS "operator_display_name?",
            m.sale_id,
            m.purchase_id,
            m.credit_note_id,
            cn.sale_id AS "credit_note_sale_id?",
            m.purchase_return_id,
            pr.purchase_id AS "purchase_return_purchase_id?",
            m.created_at
        FROM stock_movements m
        LEFT JOIN users u ON u.id = m.created_by
        LEFT JOIN credit_notes cn ON cn.id = m.credit_note_id
        LEFT JOIN purchase_returns pr ON pr.id = m.purchase_return_id
        WHERE m.product_id = $1
        ORDER BY m.created_at DESC, m.id DESC
        LIMIT $2
        "#,
        product_id,
        limit
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| MovementRow {
            id: r.id,
            reason: r.reason,
            quantity: r.quantity,
            signed_quantity: r.signed_quantity,
            unit_cost: r.unit_cost,
            note: r.note,
            created_by: r.created_by,
            operator: crate::auth::ActorRef::from_optional(r.operator_id, r.operator_display_name),
            source: movement_source(
                r.sale_id,
                r.purchase_id,
                r.credit_note_id,
                r.credit_note_sale_id,
                r.purchase_return_id,
                r.purchase_return_purchase_id,
            ),
            created_at: r.created_at,
        })
        .collect())
}

/// Whether a product id exists, without reading the whole row.
///
/// A primary-key probe: `list_movements` needs the answer before it can tell a
/// product with no movements from an id nobody ever created.
pub async fn product_exists(pool: &PgPool, product_id: Uuid) -> Result<bool, RepoError> {
    let found = sqlx::query!(
        r#"SELECT 1 AS found FROM products WHERE id = $1"#,
        product_id
    )
    .fetch_optional(pool)
    .await?;

    Ok(found.is_some())
}

/// Calculated current stock of a product.
pub async fn current_stock(pool: &PgPool, product_id: Uuid) -> Result<Decimal, RepoError> {
    let stock = sqlx::query_scalar!(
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
        product_id
    )
    .fetch_one(pool)
    .await?;

    Ok(stock)
}

// --- Product groups -----------------------------------------------------

pub struct NewGroup<'a> {
    pub name: &'a str,
    pub description: Option<&'a str>,
    pub share_cost: bool,
    pub share_price: bool,
    pub share_category: bool,
}

pub async fn create_group(pool: &PgPool, new: NewGroup<'_>) -> Result<Uuid, RepoError> {
    let id = Uuid::now_v7();

    sqlx::query!(
        r#"
        INSERT INTO product_groups (id, name, description, share_cost, share_price, share_category)
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
        id,
        new.name,
        new.description,
        new.share_cost,
        new.share_price,
        new.share_category,
    )
    .execute(pool)
    .await?;

    Ok(id)
}

/// A page of groups, each with its member count, plus the number of groups the
/// filters match in total.
///
/// `member_count` is a correlated `COUNT(*)` per group, served by the partial
/// index `products_group_id_idx`. The `COUNT(*) OVER ()` total follows the same
/// rule as the product list: computed after the filter and before the page, so
/// an empty offset still reports the real total once the caller re-counts.
pub async fn list_groups(
    pool: &PgPool,
    include_inactive: bool,
    pattern: Option<&[String]>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ProductGroupWithMemberCount>, i64), RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            g.id,
            g.name,
            g.description,
            g.share_cost,
            g.share_price,
            g.share_category,
            g.is_active,
            g.created_at,
            g.updated_at,
            (
                SELECT COUNT(*) FROM products p WHERE p.group_id = g.id
            ) AS "member_count!",
            COUNT(*) OVER () AS "total!"
        FROM product_groups g
        WHERE ($1::bool OR g.is_active)
          AND public.search_matches($2::text[], g.name)
        ORDER BY g.name, g.id
        LIMIT $3 OFFSET $4
        "#,
        include_inactive,
        pattern,
        limit,
        offset,
    )
    .fetch_all(pool)
    .await?;

    let total = rows.first().map(|r| r.total).unwrap_or(-1);

    let items = rows
        .into_iter()
        .map(|r| ProductGroupWithMemberCount {
            group: ProductGroup {
                id: r.id,
                name: r.name,
                description: r.description,
                share_cost: r.share_cost,
                share_price: r.share_price,
                share_category: r.share_category,
                is_active: r.is_active,
                created_at: r.created_at,
                updated_at: r.updated_at,
            },
            member_count: r.member_count,
        })
        .collect();

    Ok((items, total))
}

/// The number of groups the same filters match, ignoring the page. Only the
/// empty-page case of [`list_groups`] needs it, for the reason documented on
/// [`count_products`].
pub async fn count_groups(
    pool: &PgPool,
    include_inactive: bool,
    pattern: Option<&[String]>,
) -> Result<i64, RepoError> {
    let total = sqlx::query!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM product_groups g
        WHERE ($1::bool OR g.is_active)
          AND public.search_matches($2::text[], g.name)
        "#,
        include_inactive,
        pattern,
    )
    .fetch_one(pool)
    .await?;

    Ok(total.count)
}

pub async fn find_group(
    pool: &PgPool,
    id: Uuid,
) -> Result<Option<ProductGroupWithMemberCount>, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT
            g.id,
            g.name,
            g.description,
            g.share_cost,
            g.share_price,
            g.share_category,
            g.is_active,
            g.created_at,
            g.updated_at,
            (
                SELECT COUNT(*) FROM products p WHERE p.group_id = g.id
            ) AS "member_count!"
        FROM product_groups g
        WHERE g.id = $1
        "#,
        id
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|r| ProductGroupWithMemberCount {
        group: ProductGroup {
            id: r.id,
            name: r.name,
            description: r.description,
            share_cost: r.share_cost,
            share_price: r.share_price,
            share_category: r.share_category,
            is_active: r.is_active,
            created_at: r.created_at,
            updated_at: r.updated_at,
        },
        member_count: r.member_count,
    }))
}

/// The policy and state of a group, read under its row lock.
///
/// `share_cost`, `share_price` and `share_category` are the whole group policy:
/// none of the shared values is ever stored on the group, all are derived from
/// its members (D4, S3).
pub struct LockedGroup {
    pub is_active: bool,
    pub share_cost: bool,
    pub share_price: bool,
    pub share_category: bool,
}

/// Lock a group row until commit, returning `None` when no group has that id.
///
/// Every write that can read or change a member's shared cost, price, category
/// or membership calls this **before any `products` row** (S13, S33), and at
/// most one group row is taken per transaction: the group the product belongs
/// to after the write (S34). It is the one serialization point for a group's
/// shared values: two transactions that both want to write the same group's
/// values queue here instead of meeting later on its product rows in an
/// arbitrary order, which is what would deadlock them.
///
/// A move takes the destination only. PostgreSQL keeps a row lock until commit,
/// so holding the group being left as well would freeze a cost edit on the
/// variants that stay behind; the product rows are locked in ascending id order
/// instead, which is what excludes the crossing moves' `40P01`
/// ([`lock_product_cost_state_and_members`]).
pub async fn lock_group<'e, E>(executor: E, id: Uuid) -> Result<Option<LockedGroup>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let row = sqlx::query!(
        r#"SELECT is_active, share_cost, share_price, share_category FROM product_groups WHERE id = $1 FOR UPDATE"#,
        id
    )
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|r| LockedGroup {
        is_active: r.is_active,
        share_cost: r.share_cost,
        share_price: r.share_price,
        share_category: r.share_category,
    }))
}

/// How many other products belong to the group, inactive ones included.
///
/// The number the confirmation guard reports: it is what an unconfirmed cost
/// edit would have overwritten (S15).
pub async fn count_group_siblings<'e, E>(
    executor: E,
    group_id: Uuid,
    product_id: Uuid,
) -> Result<i64, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let count = sqlx::query!(
        r#"SELECT COUNT(*) AS "count!" FROM products WHERE group_id = $1 AND id <> $2"#,
        group_id,
        product_id,
    )
    .fetch_one(executor)
    .await?;

    Ok(count.count)
}

/// A member's stored pair, as a propagation write reads it.
pub struct GroupMemberCost {
    pub id: Uuid,
    pub cost: Option<Decimal>,
    pub price: Option<Decimal>,
}

/// Lock a group's members in ascending id order, inactive ones included.
///
/// Ascending id is the order S13 fixes: every writer of a group's costs takes
/// the product rows the same way, and the group lock above already serializes
/// them, so the order can never be observed reversed.
pub async fn lock_group_member_costs<'e, E>(
    executor: E,
    group_id: Uuid,
    exclude: Option<Uuid>,
) -> Result<Vec<GroupMemberCost>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let rows = sqlx::query!(
        r#"
        SELECT id, cost, price
        FROM products
        WHERE group_id = $1
          AND ($2::uuid IS NULL OR id <> $2::uuid)
        ORDER BY id
        FOR UPDATE
        "#,
        group_id,
        exclude,
    )
    .fetch_all(executor)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| GroupMemberCost {
            id: r.id,
            cost: r.cost,
            price: r.price,
        })
        .collect())
}

/// The distinct non-null costs of a group's members, ascending.
///
/// One value means the members agree and the group has a shared cost (D4);
/// zero means no member has one; two or more means the members diverge, which
/// S17 rejects when `share_cost` is being enabled.
pub async fn distinct_group_costs<'e, E>(
    executor: E,
    group_id: Uuid,
) -> Result<Vec<Decimal>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let costs = sqlx::query!(
        r#"
        SELECT DISTINCT cost AS "cost!"
        FROM products
        WHERE group_id = $1 AND cost IS NOT NULL
        ORDER BY cost
        "#,
        group_id,
    )
    .fetch_all(executor)
    .await?;

    Ok(costs.into_iter().map(|r| r.cost).collect())
}

/// The distinct non-null sale prices of a group's members, ascending.
///
/// One value means the members agree and the group has a shared price;
/// zero means no member has one; two or more means the members diverge, which
/// S4 rejects when `share_price` is being enabled.
pub async fn distinct_group_prices<'e, E>(
    executor: E,
    group_id: Uuid,
) -> Result<Vec<Decimal>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let prices = sqlx::query!(
        r#"
        SELECT DISTINCT price AS "price!"
        FROM products
        WHERE group_id = $1 AND price IS NOT NULL
        ORDER BY price
        "#,
        group_id,
    )
    .fetch_all(executor)
    .await?;

    Ok(prices.into_iter().map(|r| r.price).collect())
}

/// One of the categories a group's members carry, as the divergence message
/// names it.
pub struct GroupCategory {
    pub id: Uuid,
    pub name: String,
}

/// The categories a group's members carry, derived from them (S3).
pub struct GroupCategories {
    /// One entry per distinct category, ordered by name.
    pub named: Vec<GroupCategory>,
    /// Whether at least one member carries no category at all. Members that
    /// carry none are a value of their own: a member with no category diverges
    /// from one that has one (S9).
    pub uncategorized: bool,
}

impl GroupCategories {
    /// Whether the members disagree, counting "no category" as one value (S9):
    /// `[A, none]` diverges, `[none, none]` and `[A, A]` do not.
    ///
    /// `[none, none]` is still an agreement, so enabling the policy on it needs
    /// no target, and `[A, A]` is the ordinary case where there is nothing to
    /// unify.
    pub fn diverge(&self) -> bool {
        self.named.len() > 1 || (self.named.len() == 1 && self.uncategorized)
    }
}

/// The distinct categories of a group's members, ordered by name, and whether a
/// member carries none (S9).
///
/// One value means the members agree and the group has a shared category (S3);
/// zero values with no uncategorized member means the group has no members; and
/// anything else is where the members disagree — two or more categories, or one
/// category next to a member that has none — which S4 rejects when
/// `share_category` is being enabled.
pub async fn distinct_group_categories<'e, E>(
    executor: E,
    group_id: Uuid,
) -> Result<GroupCategories, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    // Names are unique, so a distinct pair is a distinct category, and ordering
    // by name is what makes the divergence message stable. `LEFT JOIN` keeps a
    // member with no category in the set: it is a value the group either shares
    // or diverges on (S9), never an absence the rule can ignore. Both columns are
    // annotated nullable because the outer join's row is: sqlx infers `name` as
    // NOT NULL from the table it comes from, and a member with no category has
    // no name to decode.
    let rows = sqlx::query!(
        r#"
        SELECT DISTINCT p.category_id AS "category_id?", c.name AS "name?"
        FROM products p
        LEFT JOIN categories c ON c.id = p.category_id
        WHERE p.group_id = $1
        ORDER BY c.name
        "#,
        group_id,
    )
    .fetch_all(executor)
    .await?;

    let mut named = Vec::new();
    let mut uncategorized = false;
    for row in rows {
        // `products.category_id` is the nullable side of the join: a member with
        // no category is the row the message has to mention.
        match (row.category_id, row.name) {
            (Some(id), Some(name)) => named.push(GroupCategory { id, name }),
            _ => uncategorized = true,
        }
    }

    Ok(GroupCategories {
        named,
        uncategorized,
    })
}

/// Lock a group's member rows in ascending id order, inactive ones included,
/// for a shared-category rewrite.
///
/// Same order and same absence of an `is_active` filter as
/// [`lock_group_member_costs`]: a deactivated variant is rewritten too, so
/// reactivating it cannot resurrect a stale category.
pub async fn lock_group_member_categories<'e, E>(
    executor: E,
    group_id: Uuid,
    exclude: Option<Uuid>,
) -> Result<Vec<Uuid>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let rows = sqlx::query!(
        r#"
        SELECT id
        FROM products
        WHERE group_id = $1
          AND ($2::uuid IS NULL OR id <> $2::uuid)
        ORDER BY id
        FOR UPDATE
        "#,
        group_id,
        exclude,
    )
    .fetch_all(executor)
    .await?;

    Ok(rows.into_iter().map(|r| r.id).collect())
}

/// Lock a group's member rows in ascending id order, inactive ones included,
/// for a shared-price rewrite.
///
/// Same order and same absence of an `is_active` filter as
/// [`lock_group_member_costs`]: a deactivated variant is rewritten too, so
/// reactivating it cannot resurrect a stale price.
pub async fn lock_group_member_prices<'e, E>(
    executor: E,
    group_id: Uuid,
    exclude: Option<Uuid>,
) -> Result<Vec<Uuid>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let rows = sqlx::query!(
        r#"
        SELECT id
        FROM products
        WHERE group_id = $1
          AND ($2::uuid IS NULL OR id <> $2::uuid)
        ORDER BY id
        FOR UPDATE
        "#,
        group_id,
        exclude,
    )
    .fetch_all(executor)
    .await?;

    Ok(rows.into_iter().map(|r| r.id).collect())
}

pub struct GroupUpdate<'a> {
    pub name: Option<&'a str>,
    pub description: Option<&'a str>,
    pub share_cost: Option<bool>,
    pub share_price: Option<bool>,
    pub share_category: Option<bool>,
    pub is_active: Option<bool>,
}

/// Update only the fields present. `updated_at` is owned by the table trigger,
/// exactly like `products`, so it is never named here.
pub async fn update_group<'e, E>(
    executor: E,
    id: Uuid,
    update: GroupUpdate<'_>,
) -> Result<(), RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let result = sqlx::query!(
        r#"
        UPDATE product_groups
        SET name            = COALESCE($2, name),
            description     = COALESCE($3, description),
            share_cost      = COALESCE($4, share_cost),
            is_active       = COALESCE($5, is_active),
            share_category  = COALESCE($6, share_category),
            share_price     = COALESCE($7, share_price)
        WHERE id = $1
        "#,
        id,
        update.name,
        update.description,
        update.share_cost,
        update.is_active,
        update.share_category,
        update.share_price,
    )
    .execute(executor)
    .await?;

    if result.rows_affected() == 0 {
        return Err(RepoError::NotFound);
    }
    Ok(())
}

/// Soft deactivate a group. Idempotent, and 404 when the id is unknown.
pub async fn deactivate_group(pool: &PgPool, id: Uuid) -> Result<(), RepoError> {
    let result = sqlx::query!(
        r#"UPDATE product_groups SET is_active = false WHERE id = $1"#,
        id
    )
    .execute(pool)
    .await?;

    if result.rows_affected() == 0 {
        return Err(RepoError::NotFound);
    }
    Ok(())
}

// --- Categories ---------------------------------------------------------

pub struct NewCategory<'a> {
    pub name: &'a str,
    pub description: Option<&'a str>,
}

pub async fn create_category(pool: &PgPool, new: NewCategory<'_>) -> Result<Uuid, RepoError> {
    let id = Uuid::now_v7();

    sqlx::query!(
        r#"
        INSERT INTO categories (id, name, description)
        VALUES ($1, $2, $3)
        "#,
        id,
        new.name,
        new.description,
    )
    .execute(pool)
    .await
    .map_err(|err| {
        if is_category_name_violation(&err) {
            RepoError::CategoryNameTaken
        } else {
            RepoError::Database(err)
        }
    })?;

    Ok(id)
}

/// A page of categories, each with its product count, plus the total matching
/// the filters.
pub async fn list_categories(
    pool: &PgPool,
    include_inactive: bool,
    pattern: Option<&[String]>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<CategoryWithProductCount>, i64), RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            c.id,
            c.name,
            c.description,
            c.is_active,
            c.created_at,
            c.updated_at,
            (
                SELECT COUNT(*) FROM products p WHERE p.category_id = c.id
            ) AS "product_count!",
            COUNT(*) OVER () AS "total!"
        FROM categories c
        WHERE ($1::bool OR c.is_active)
          AND public.search_matches($2::text[], c.name)
        ORDER BY lower(c.name), c.id
        LIMIT $3 OFFSET $4
        "#,
        include_inactive,
        pattern,
        limit,
        offset,
    )
    .fetch_all(pool)
    .await?;

    let total = rows.first().map(|r| r.total).unwrap_or(-1);

    let items = rows
        .into_iter()
        .map(|r| CategoryWithProductCount {
            category: Category {
                id: r.id,
                name: r.name,
                description: r.description,
                is_active: r.is_active,
                created_at: r.created_at,
                updated_at: r.updated_at,
            },
            product_count: r.product_count,
        })
        .collect();

    Ok((items, total))
}

/// The number of categories matching the filters, ignoring the page. Used only
/// for the empty-page case of [`list_categories`].
pub async fn count_categories(
    pool: &PgPool,
    include_inactive: bool,
    pattern: Option<&[String]>,
) -> Result<i64, RepoError> {
    let total = sqlx::query!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM categories c
        WHERE ($1::bool OR c.is_active)
          AND public.search_matches($2::text[], c.name)
        "#,
        include_inactive,
        pattern,
    )
    .fetch_one(pool)
    .await?;

    Ok(total.count)
}

pub async fn find_category(
    pool: &PgPool,
    id: Uuid,
) -> Result<Option<CategoryWithProductCount>, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT
            c.id,
            c.name,
            c.description,
            c.is_active,
            c.created_at,
            c.updated_at,
            (
                SELECT COUNT(*) FROM products p WHERE p.category_id = c.id
            ) AS "product_count!"
        FROM categories c
        WHERE c.id = $1
        "#,
        id
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|r| CategoryWithProductCount {
        category: Category {
            id: r.id,
            name: r.name,
            description: r.description,
            is_active: r.is_active,
            created_at: r.created_at,
            updated_at: r.updated_at,
        },
        product_count: r.product_count,
    }))
}

/// Lock a category row with `FOR KEY SHARE` before assigning a product to it.
///
/// Prevents a concurrent deactivation from racing with product assignment while
/// letting concurrent product writes share the lock without blocking each other.
pub async fn lock_category_for_assignment<'e, E>(
    executor: E,
    id: Uuid,
) -> Result<Option<bool>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let row = sqlx::query!(
        r#"SELECT is_active FROM categories WHERE id = $1 FOR KEY SHARE"#,
        id
    )
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|r| r.is_active))
}

pub struct CategoryUpdate<'a> {
    pub name: Option<&'a str>,
    pub description_changed: bool,
    pub description_value: Option<&'a str>,
    pub is_active: Option<bool>,
}

/// Update only the fields present. `updated_at` is owned by the table trigger.
///
/// `description` uses a boolean flag rather than `COALESCE` so `null` clears it.
pub async fn update_category(
    pool: &PgPool,
    id: Uuid,
    update: CategoryUpdate<'_>,
) -> Result<(), RepoError> {
    let result = sqlx::query!(
        r#"
        UPDATE categories
        SET name        = COALESCE($2, name),
            description = CASE WHEN $3::bool THEN $4::text ELSE description END,
            is_active   = COALESCE($5, is_active)
        WHERE id = $1
        "#,
        id,
        update.name,
        update.description_changed,
        update.description_value,
        update.is_active,
    )
    .execute(pool)
    .await
    .map_err(|err| {
        if is_category_name_violation(&err) {
            RepoError::CategoryNameTaken
        } else {
            RepoError::Database(err)
        }
    })?;

    if result.rows_affected() == 0 {
        return Err(RepoError::NotFound);
    }
    Ok(())
}

/// Soft deactivate a category. Idempotent, and 404 when the id is unknown.
pub async fn deactivate_category(pool: &PgPool, id: Uuid) -> Result<(), RepoError> {
    let result = sqlx::query!(
        r#"UPDATE categories SET is_active = false WHERE id = $1"#,
        id
    )
    .execute(pool)
    .await?;

    if result.rows_affected() == 0 {
        return Err(RepoError::NotFound);
    }
    Ok(())
}

// --- Product units -------------------------------------------------------

pub struct NewUnit<'a> {
    pub code: &'a str,
    pub name: &'a str,
    pub allows_fractional: bool,
}

pub async fn create_unit(pool: &PgPool, new: NewUnit<'_>) -> Result<Uuid, RepoError> {
    let id = Uuid::now_v7();

    sqlx::query!(
        r#"
        INSERT INTO product_units (id, code, name, allows_fractional)
        VALUES ($1, $2, $3, $4)
        "#,
        id,
        new.code,
        new.name,
        new.allows_fractional,
    )
    .execute(pool)
    .await
    .map_err(map_unit_violation)?;

    Ok(id)
}

/// The whole collection of units, each with its product count.
///
/// A shop manages a handful of units, so there is no pagination or search
/// (S4): the caller gets every row, inactive ones included when asked.
pub async fn list_units(
    pool: &PgPool,
    include_inactive: bool,
) -> Result<Vec<ProductUnitWithProductCount>, RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            u.id,
            u.code,
            u.name,
            u.allows_fractional,
            u.is_active,
            u.created_at,
            u.updated_at,
            (
                SELECT COUNT(*) FROM products p WHERE p.unit_id = u.id
            ) AS "product_count!"
        FROM product_units u
        WHERE ($1::bool OR u.is_active)
        ORDER BY lower(u.code), u.id
        "#,
        include_inactive,
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| ProductUnitWithProductCount {
            unit: ProductUnit {
                id: r.id,
                code: r.code,
                name: r.name,
                allows_fractional: r.allows_fractional,
                is_active: r.is_active,
                created_at: r.created_at,
                updated_at: r.updated_at,
            },
            product_count: r.product_count,
        })
        .collect())
}

pub async fn find_unit(
    pool: &PgPool,
    id: Uuid,
) -> Result<Option<ProductUnitWithProductCount>, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT
            u.id,
            u.code,
            u.name,
            u.allows_fractional,
            u.is_active,
            u.created_at,
            u.updated_at,
            (
                SELECT COUNT(*) FROM products p WHERE p.unit_id = u.id
            ) AS "product_count!"
        FROM product_units u
        WHERE u.id = $1
        "#,
        id
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|r| ProductUnitWithProductCount {
        unit: ProductUnit {
            id: r.id,
            code: r.code,
            name: r.name,
            allows_fractional: r.allows_fractional,
            is_active: r.is_active,
            created_at: r.created_at,
            updated_at: r.updated_at,
        },
        product_count: r.product_count,
    }))
}

/// A unit resolved for assignment: the fraction rule rides along so the
/// caller can validate `min_stock` and blocked transitions against the very
/// row it locks, with no second query.
pub struct UnitAssignment {
    pub is_active: bool,
    pub code: String,
    pub allows_fractional: bool,
}

/// The seeded unit with this code, case-insensitively: its id plus the
/// fraction rule a create validates `min_stock` against.
///
/// Used for the seeded `unit` fallback a product without an explicit
/// `unit_id` receives. Generic over the executor so the lookup joins the
/// create transaction.
pub async fn find_unit_by_code<'e, E>(
    executor: E,
    code: &str,
) -> Result<Option<(Uuid, UnitAssignment)>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let row = sqlx::query!(
        r#"SELECT id, code, allows_fractional, is_active FROM product_units WHERE lower(code) = lower($1)"#,
        code,
    )
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|r| {
        (
            r.id,
            UnitAssignment {
                is_active: r.is_active,
                code: r.code,
                allows_fractional: r.allows_fractional,
            },
        )
    }))
}

/// Lock a unit row with `FOR KEY SHARE` before assigning a product to it,
/// mirroring [`lock_category_for_assignment`].
pub async fn lock_unit_for_assignment<'e, E>(
    executor: E,
    id: Uuid,
) -> Result<Option<UnitAssignment>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let row = sqlx::query!(
        r#"SELECT is_active, code, allows_fractional FROM product_units WHERE id = $1 FOR KEY SHARE"#,
        id
    )
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|r| UnitAssignment {
        is_active: r.is_active,
        code: r.code,
        allows_fractional: r.allows_fractional,
    }))
}

/// Whether any of the five quantity tables holds a fractional quantity for
/// this product: moving it to a non-fractional unit would invalidate that
/// history (S3).
pub async fn has_fractional_quantity_history<'e, E>(
    executor: E,
    product_id: Uuid,
) -> Result<bool, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let has: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS (SELECT 1 FROM stock_movements WHERE product_id = $1 AND quantity <> trunc(quantity))
            OR EXISTS (SELECT 1 FROM sale_items WHERE product_id = $1 AND quantity <> trunc(quantity))
            OR EXISTS (SELECT 1 FROM purchase_items WHERE product_id = $1 AND quantity <> trunc(quantity))
            OR EXISTS (SELECT 1 FROM credit_note_items WHERE product_id = $1 AND quantity <> trunc(quantity))
            OR EXISTS (SELECT 1 FROM purchase_return_items WHERE product_id = $1 AND quantity <> trunc(quantity))
        "#,
    )
    .bind(product_id)
    .fetch_one(executor)
    .await?;
    Ok(has)
}

pub struct UnitUpdate<'a> {
    pub name: Option<&'a str>,
    pub is_active: Option<bool>,
}

/// Update only the fields present. `code` and `allows_fractional` are not
/// columns this statement may touch: they are fixed at creation.
pub async fn update_unit(pool: &PgPool, id: Uuid, update: UnitUpdate<'_>) -> Result<(), RepoError> {
    let result = sqlx::query!(
        r#"
        UPDATE product_units
        SET name      = COALESCE($2, name),
            is_active = COALESCE($3, is_active)
        WHERE id = $1
        "#,
        id,
        update.name,
        update.is_active,
    )
    .execute(pool)
    .await
    .map_err(map_unit_violation)?;

    if result.rows_affected() == 0 {
        return Err(RepoError::NotFound);
    }
    Ok(())
}

/// Soft deactivate a unit. Idempotent, and 404 when the id is unknown.
/// The caller is responsible for the `unit` fallback guard.
pub async fn deactivate_unit(pool: &PgPool, id: Uuid) -> Result<(), RepoError> {
    let result = sqlx::query!(
        r#"UPDATE product_units SET is_active = false WHERE id = $1"#,
        id
    )
    .execute(pool)
    .await?;

    if result.rows_affected() == 0 {
        return Err(RepoError::NotFound);
    }
    Ok(())
}

/// Every member of a group, inactive ones included and ordered by name then id.
///
/// The row shape is the product list's, so a member carries calculated `stock`
/// and `last_purchase_unit_cost` like any other catalog read.
pub async fn list_group_members(
    pool: &PgPool,
    group_id: Uuid,
) -> Result<Vec<ProductWithStock>, RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.kind AS "kind: ProductKind",
            p.sku,
            p.barcode,
            p.name,
            p.description,
            p.cost,
            p.price,
            p.min_stock,
            p.max_stock,
            p.group_id,
            g.name AS "group_name?",
            g.share_cost AS "group_share_cost?",
            g.share_price AS "group_share_price?",
            g.share_category AS "group_share_category?",
            p.category_id,
            c.name AS "category_name?",
            p.unit_id,
            u.code AS "unit_code!",
            u.name AS "unit_name!",
            u.allows_fractional AS "unit_allows_fractional!",
            p.is_active,
            p.created_at,
            p.updated_at,
            s.stock,
            (
                SELECT pi.unit_cost
                FROM purchase_items pi
                JOIN purchases pu ON pu.id = pi.purchase_id
                WHERE pi.product_id = p.id
                  AND pu.status = 'completed'
                ORDER BY pu.completed_at DESC, pu.id DESC
                LIMIT 1
            ) AS last_purchase_unit_cost
        FROM products p
        LEFT JOIN public.product_groups g ON g.id = p.group_id
        LEFT JOIN public.categories c ON c.id = p.category_id
        JOIN public.product_units u ON u.id = p.unit_id
        LEFT JOIN LATERAL (
            SELECT COALESCE(SUM(
                CASE m.reason
                    WHEN 'purchase'                 THEN m.quantity
                    WHEN 'return'                   THEN m.quantity
                    WHEN 'purchase_return_reversal' THEN m.quantity
                    WHEN 'adjustment'               THEN m.quantity
                    WHEN 'sale'                     THEN -m.quantity
                    WHEN 'purchase_return'          THEN -m.quantity
                    WHEN 'credit_note_reversal'     THEN -m.quantity
                    WHEN 'loss'                     THEN -m.quantity
                END
            ), 0) AS stock
            FROM stock_movements m
            WHERE m.product_id = p.id
        ) s ON true
        WHERE p.group_id = $1
        ORDER BY p.name, p.id
        "#,
        group_id
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| {
            let kind = r.kind;
            let group = group_summary(
                r.group_id,
                r.group_name,
                r.group_share_cost,
                r.group_share_price,
                r.group_share_category,
            );
            let category = category_summary(r.category_id, r.category_name);
            let product = Product::from(ProductRow {
                id: r.id,
                kind,
                sku: r.sku,
                barcode: r.barcode,
                name: r.name,
                description: r.description,
                cost: r.cost,
                price: r.price,
                min_stock: r.min_stock,
                max_stock: r.max_stock,
                group_id: r.group_id,
                category_id: r.category_id,
                unit_id: r.unit_id,
                is_active: r.is_active,
                created_at: r.created_at,
                updated_at: r.updated_at,
            });

            ProductWithStock {
                stock: kind
                    .tracks_stock()
                    .then_some(r.stock.unwrap_or(Decimal::ZERO)),
                product,
                last_purchase_unit_cost: r.last_purchase_unit_cost,
                group,
                category,
                unit: unit_summary(
                    r.unit_id,
                    r.unit_code,
                    r.unit_name,
                    r.unit_allows_fractional,
                ),
            }
        })
        .collect())
}

/// Unlocked preview of `(product_id, group_id)` used to lock involved
/// `product_groups` rows in ascending order before any `products` row.
pub struct ProductGroupPreview {
    pub id: Uuid,
    pub group_id: Option<Uuid>,
}

/// Locked group header for bulk pricing (`name` + shared policies).
pub struct BulkLockedGroup {
    pub id: Uuid,
    pub name: String,
    pub share_cost: bool,
    pub share_price: bool,
}

/// Locked product pricing row for bulk pricing.
pub struct BulkLockedProduct {
    pub id: Uuid,
    pub cost: Option<Decimal>,
    pub price: Option<Decimal>,
    pub group_id: Option<Uuid>,
}

/// Preview the current `group_id` of every product in `product_ids` without
/// taking locks.
pub async fn preview_product_groups<'e, E>(
    executor: E,
    product_ids: &[Uuid],
) -> Result<Vec<ProductGroupPreview>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let rows = sqlx::query!(
        r#"
        SELECT id, group_id
        FROM products
        WHERE id = ANY($1::uuid[])
        "#,
        product_ids
    )
    .fetch_all(executor)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| ProductGroupPreview {
            id: r.id,
            group_id: r.group_id,
        })
        .collect())
}

/// Lock every listed group in ascending `id` order before any `products` row.
pub async fn lock_groups_ordered<'e, E>(
    executor: E,
    group_ids: &[Uuid],
) -> Result<Vec<BulkLockedGroup>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    if group_ids.is_empty() {
        return Ok(Vec::new());
    }

    let rows = sqlx::query!(
        r#"
        SELECT id, name, share_cost, share_price
        FROM product_groups
        WHERE id = ANY($1::uuid[])
        ORDER BY id ASC
        FOR UPDATE
        "#,
        group_ids
    )
    .fetch_all(executor)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| BulkLockedGroup {
            id: r.id,
            name: r.name,
            share_cost: r.share_cost,
            share_price: r.share_price,
        })
        .collect())
}

/// Lock all requested products plus every member of any `share_cost` or
/// `share_price` group being updated, in a single ascending-`id` statement to
/// preserve global lock order.
pub async fn lock_products_for_bulk_pricing<'e, E>(
    executor: E,
    product_ids: &[Uuid],
    sync_group_ids: &[Uuid],
) -> Result<Vec<BulkLockedProduct>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let rows = sqlx::query!(
        r#"
        SELECT id, cost, price, group_id
        FROM products
        WHERE id = ANY($1::uuid[])
           OR group_id = ANY($2::uuid[])
        ORDER BY id ASC
        FOR UPDATE
        "#,
        product_ids,
        sync_group_ids
    )
    .fetch_all(executor)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| BulkLockedProduct {
            id: r.id,
            cost: r.cost,
            price: r.price,
            group_id: r.group_id,
        })
        .collect())
}

/// Per-supplier cost history row recorded for a product from completed purchases.
pub struct ProductSupplierCostRow {
    pub supplier_id: Uuid,
    pub supplier_name: String,
    pub supplier_is_active: bool,
    pub is_preferred: bool,
    pub current_cost: Decimal,
    pub previous_cost: Option<Decimal>,
    pub current_cost_updated_at: DateTime<Utc>,
    pub last_purchase_id: Uuid,
}

/// List every supplier with recorded positive-cost purchases for this product,
/// ordered by most recent cost update first. Returns `NotFound` if the product
/// does not exist.
pub async fn list_product_supplier_costs(
    pool: &PgPool,
    product_id: Uuid,
) -> Result<Vec<ProductSupplierCostRow>, RepoError> {
    let exists = sqlx::query_scalar!(
        "SELECT EXISTS(SELECT 1 FROM products WHERE id = $1)",
        product_id
    )
    .fetch_one(pool)
    .await?
    .unwrap_or(false);
    if !exists {
        return Err(RepoError::NotFound);
    }

    let rows = sqlx::query!(
        r#"
        SELECT
            psc.supplier_id,
            s.name AS supplier_name,
            s.is_active AS supplier_is_active,
            psc.is_preferred,
            psc.current_cost,
            psc.previous_cost,
            psc.current_cost_updated_at,
            psc.last_purchase_id
        FROM product_supplier_costs psc
        JOIN suppliers s ON s.id = psc.supplier_id
        WHERE psc.product_id = $1
        ORDER BY psc.current_cost_updated_at DESC, s.name ASC, psc.supplier_id ASC
        "#,
        product_id
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| ProductSupplierCostRow {
            supplier_id: row.supplier_id,
            supplier_name: row.supplier_name,
            supplier_is_active: row.supplier_is_active,
            is_preferred: row.is_preferred,
            current_cost: row.current_cost,
            previous_cost: row.previous_cost,
            current_cost_updated_at: row.current_cost_updated_at,
            last_purchase_id: row.last_purchase_id,
        })
        .collect())
}

/// Mark exactly one supplier cost row preferred for a product, or unset the
/// target row. The product's rows are locked in ascending id order so two
/// concurrent preference changes serialize and the partial unique index can
/// never observe two preferred rows.
pub async fn set_product_supplier_cost_preferred(
    pool: &PgPool,
    product_id: Uuid,
    supplier_id: Uuid,
    is_preferred: bool,
) -> Result<ProductSupplierCostRow, RepoError> {
    let mut tx = pool.begin().await?;
    let supplier_ids = sqlx::query_scalar!(
        r#"SELECT supplier_id FROM product_supplier_costs WHERE product_id = $1 ORDER BY supplier_id FOR UPDATE"#,
        product_id
    )
    .fetch_all(&mut *tx)
    .await?;
    if !supplier_ids.contains(&supplier_id) {
        return Err(RepoError::NotFound);
    }

    if is_preferred {
        sqlx::query!(
            r#"UPDATE product_supplier_costs SET is_preferred = false WHERE product_id = $1 AND is_preferred AND supplier_id <> $2"#,
            product_id,
            supplier_id
        )
        .execute(&mut *tx)
        .await?;
    }

    let row = sqlx::query!(
        r#"
        WITH updated AS (
            UPDATE product_supplier_costs
            SET is_preferred = $3
            WHERE product_id = $1 AND supplier_id = $2
            RETURNING supplier_id, current_cost, previous_cost,
                      current_cost_updated_at, last_purchase_id, is_preferred
        )
        SELECT
            u.supplier_id,
            s.name AS supplier_name,
            s.is_active AS supplier_is_active,
            u.is_preferred,
            u.current_cost,
            u.previous_cost,
            u.current_cost_updated_at,
            u.last_purchase_id
        FROM updated u
        JOIN suppliers s ON s.id = u.supplier_id
        "#,
        product_id,
        supplier_id,
        is_preferred
    )
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(ProductSupplierCostRow {
        supplier_id: row.supplier_id,
        supplier_name: row.supplier_name,
        supplier_is_active: row.supplier_is_active,
        is_preferred: row.is_preferred,
        current_cost: row.current_cost,
        previous_cost: row.previous_cost,
        current_cost_updated_at: row.current_cost_updated_at,
        last_purchase_id: row.last_purchase_id,
    })
}

/// Ensure a `ValidationError` arrives with its domain variant.
/// Used in the service's error mapping.
impl From<ValidationError> for RepoError {
    fn from(err: ValidationError) -> Self {
        match err {
            ValidationError::ProductNotFound => RepoError::NotFound,
            _ => RepoError::Database(sqlx::Error::Protocol(err.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text names the SKU, the thing the operator typed. An email message
    /// here is a copy-paste from the auth repository that describes a column
    /// this module never touches.
    #[test]
    fn sku_taken_names_the_sku() {
        assert_eq!(RepoError::SkuTaken.to_string(), "the SKU is already in use");
    }

    #[test]
    fn barcode_taken_names_the_barcode() {
        assert_eq!(
            RepoError::BarcodeTaken.to_string(),
            "the barcode is already in use"
        );
    }

    #[test]
    fn category_name_taken_names_the_category() {
        assert_eq!(
            RepoError::CategoryNameTaken.to_string(),
            "the category name is already in use"
        );
    }
}
