//! Live proportional price-update engine for unpaid customer sales.
//!
//! The pure [`compute_sale_price_update`] function revalues only the unpaid
//! share of the unreturned items. The loaders read the current open debt,
//! unreturned quantities, latest re-based unit price, and catalog price from
//! Postgres without mutating anything.

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::{Decimal, RoundingStrategy};
use sqlx::{FromRow, PgExecutor};
use uuid::Uuid;

use crate::money::round_money;
use crate::settings::model::{
    AppSettings, UnpaidSalePriceUpdateDirection, UnpaidSalePriceUpdateTiming,
};

/// The subset of store settings that drives price-update eligibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PriceUpdateSettings {
    pub enabled: bool,
    pub timing: UnpaidSalePriceUpdateTiming,
    pub direction: UnpaidSalePriceUpdateDirection,
}

impl From<&AppSettings> for PriceUpdateSettings {
    fn from(settings: &AppSettings) -> Self {
        Self {
            enabled: settings.unpaid_sale_price_update_enabled,
            timing: settings.unpaid_sale_price_update_timing,
            direction: settings.unpaid_sale_price_update_direction,
        }
    }
}

/// One sale line fed into the pure pricing engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SalePricingItemInput {
    pub sale_item_id: Uuid,
    pub product_id: Uuid,
    pub product_name: String,
    pub sku: Option<String>,
    pub unit_code: String,
    pub net_quantity: Decimal,
    pub baseline_unit_price: Decimal,
    pub current_catalog_price: Decimal,
    pub prior_line_effective_subtotal: Decimal,
}

/// One completed sale with its live open debt and unreturned line details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SalePricingInput {
    pub sale_id: Uuid,
    pub doc_number: Option<i64>,
    pub customer_id: Uuid,
    pub completed_at: DateTime<Utc>,
    pub due_date: Option<NaiveDate>,
    pub original_sale_total: Decimal,
    pub open_outstanding: Decimal,
    pub items: Vec<SalePricingItemInput>,
}

/// One changed sale line in a calculated price-update preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SalePriceUpdateItem {
    pub sale_item_id: Uuid,
    pub product_id: Uuid,
    pub product_name: String,
    pub sku: Option<String>,
    pub unit_code: String,
    pub net_quantity: Decimal,
    pub previous_unit_price: Decimal,
    pub new_unit_price: Decimal,
    pub delta_amount: Decimal,
}

/// Calculated debit-note preview for one eligible sale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SalePriceUpdatePreview {
    pub sale_id: Uuid,
    pub doc_number: Option<i64>,
    pub customer_id: Uuid,
    pub completed_at: DateTime<Utc>,
    pub due_date: Option<NaiveDate>,
    pub original_sale_total: Decimal,
    pub open_outstanding: Decimal,
    pub baseline_basket_total: Decimal,
    pub new_basket_total: Decimal,
    pub total_delta: Decimal,
    pub unpaid_ratio: Decimal,
    pub items: Vec<SalePriceUpdateItem>,
}

/// Customer-level price-update preview with aggregate totals and per-sale detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomerPriceUpdatePreview {
    pub customer_id: Uuid,
    pub customer_name: String,
    pub customer_tax_id: Option<String>,
    pub open_outstanding_total: Decimal,
    pub baseline_basket_total: Decimal,
    pub new_basket_total: Decimal,
    pub total_delta: Decimal,
    pub sales: Vec<SalePriceUpdatePreview>,
}

struct EffectiveItem<'a> {
    input: &'a SalePricingItemInput,
    new_unit_price: Decimal,
    base_line: Decimal,
    now_line: Decimal,
}

struct ChangedItem<'a> {
    input: &'a SalePricingItemInput,
    new_unit_price: Decimal,
    weight: Decimal,
    floor: Decimal,
    delta: Decimal,
}

/// Overflow-safe proportional share `total * weight / weight_total`.
///
/// Multiplying `total` by a schema-valid extreme `weight` can exceed
/// `Decimal`'s range even when the final share fits, so try the quotient
/// first and fall back to the normalized share before giving up.
fn scaled_share(total: Decimal, weight: Decimal, weight_total: Decimal) -> Decimal {
    if let Some(numerator) = total.checked_mul(weight)
        && let Some(value) = numerator.checked_div(weight_total)
    {
        return value;
    }
    if let Some(factor) = total.checked_div(weight_total)
        && let Some(value) = factor.checked_mul(weight)
    {
        return value;
    }
    if let Some(share) = weight.checked_div(weight_total)
        && let Some(value) = total.checked_mul(share)
    {
        return value;
    }
    Decimal::ZERO
}

/// Compute the proportional price-update preview for one sale, or `None` when
/// the sale is not eligible or no cent of difference remains.
pub fn compute_sale_price_update(
    input: &SalePricingInput,
    settings: &PriceUpdateSettings,
    business_today: NaiveDate,
) -> Option<SalePriceUpdatePreview> {
    if !settings.enabled {
        return None;
    }
    if input.open_outstanding <= Decimal::ZERO {
        return None;
    }
    if matches!(settings.timing, UnpaidSalePriceUpdateTiming::AfterDueDate) {
        let due_date = input.due_date?;
        if due_date >= business_today {
            return None;
        }
    }

    let mut effective_items: Vec<EffectiveItem<'_>> = Vec::new();
    let mut v_base = Decimal::ZERO;
    let mut v_now = Decimal::ZERO;
    for item in &input.items {
        if item.net_quantity <= Decimal::ZERO {
            continue;
        }
        let new_unit_price = match settings.direction {
            UnpaidSalePriceUpdateDirection::UpOnly => {
                item.current_catalog_price.max(item.baseline_unit_price)
            }
            UnpaidSalePriceUpdateDirection::Both => item.current_catalog_price.max(Decimal::ZERO),
        };
        let base_line = round_money(item.net_quantity.checked_mul(item.baseline_unit_price)?);
        let now_line = round_money(item.net_quantity.checked_mul(new_unit_price)?);
        v_base = v_base.checked_add(base_line)?;
        v_now = v_now.checked_add(now_line)?;
        effective_items.push(EffectiveItem {
            input: item,
            new_unit_price,
            base_line,
            now_line,
        });
    }
    if effective_items.is_empty() || v_base <= Decimal::ZERO {
        return None;
    }

    let exact_ratio = input
        .open_outstanding
        .checked_div(v_base)?
        .min(Decimal::ONE);
    let min_ratio = Decimal::new(1, 6);
    let unpaid_ratio = exact_ratio
        .round_dp_with_strategy(6, RoundingStrategy::MidpointAwayFromZero)
        .max(min_ratio)
        .min(Decimal::ONE);

    let delta_basket = v_now.checked_sub(v_base)?;
    let raw_delta = round_money(exact_ratio.checked_mul(delta_basket)?);
    let total_delta = if raw_delta < Decimal::ZERO {
        round_money(raw_delta.max(-input.open_outstanding))
    } else {
        raw_delta
    };
    if total_delta.is_zero() {
        return None;
    }

    let mut changed: Vec<ChangedItem<'_>> = Vec::new();
    for item in effective_items {
        let weight = item.now_line.checked_sub(item.base_line)?;
        if weight.is_zero() {
            continue;
        }
        let floor = -item.input.prior_line_effective_subtotal.max(Decimal::ZERO);
        changed.push(ChangedItem {
            input: item.input,
            new_unit_price: item.new_unit_price,
            weight,
            floor,
            delta: Decimal::ZERO,
        });
    }
    if changed.is_empty() {
        return None;
    }

    let weight_total = changed
        .iter()
        .try_fold(Decimal::ZERO, |acc, item| acc.checked_add(item.weight))?;
    if weight_total.is_zero() {
        return None;
    }

    for item in &mut changed {
        let ideal = scaled_share(total_delta, item.weight, weight_total);
        item.delta = round_money(ideal).max(item.floor);
    }

    let rounded_total = changed
        .iter()
        .try_fold(Decimal::ZERO, |acc, item| acc.checked_add(item.delta))?;
    let mut residual = total_delta.checked_sub(rounded_total)?;
    if !residual.is_zero() {
        let mut order: Vec<usize> = (0..changed.len()).collect();
        order.sort_by(|&a, &b| {
            changed[b]
                .weight
                .abs()
                .cmp(&changed[a].weight.abs())
                .then_with(|| {
                    changed[a]
                        .input
                        .sale_item_id
                        .cmp(&changed[b].input.sale_item_id)
                })
        });
        for idx in order {
            if residual.is_zero() {
                break;
            }
            if residual > Decimal::ZERO {
                changed[idx].delta = changed[idx].delta.checked_add(residual)?;
                residual = Decimal::ZERO;
            } else {
                let room = changed[idx].delta.checked_sub(changed[idx].floor)?;
                if room > Decimal::ZERO {
                    let take = room.min(-residual);
                    changed[idx].delta = changed[idx].delta.checked_sub(take)?;
                    residual = residual.checked_add(take)?;
                }
            }
        }
    }
    if !residual.is_zero() {
        return None;
    }

    let items: Vec<SalePriceUpdateItem> = changed
        .into_iter()
        .map(|item| SalePriceUpdateItem {
            sale_item_id: item.input.sale_item_id,
            product_id: item.input.product_id,
            product_name: item.input.product_name.clone(),
            sku: item.input.sku.clone(),
            unit_code: item.input.unit_code.clone(),
            net_quantity: item.input.net_quantity,
            previous_unit_price: item.input.baseline_unit_price,
            new_unit_price: item.new_unit_price,
            delta_amount: item.delta,
        })
        .collect();

    Some(SalePriceUpdatePreview {
        sale_id: input.sale_id,
        doc_number: input.doc_number,
        customer_id: input.customer_id,
        completed_at: input.completed_at,
        due_date: input.due_date,
        original_sale_total: input.original_sale_total,
        open_outstanding: input.open_outstanding,
        baseline_basket_total: round_money(v_base),
        new_basket_total: round_money(v_now),
        total_delta,
        unpaid_ratio,
        items,
    })
}

#[derive(Debug, FromRow)]
struct PricingRow {
    customer_id: Uuid,
    customer_name: String,
    customer_tax_id: Option<String>,
    sale_id: Option<Uuid>,
    sale_doc_number: Option<i64>,
    completed_at: Option<DateTime<Utc>>,
    due_date: Option<NaiveDate>,
    original_sale_total: Option<Decimal>,
    open_outstanding: Option<Decimal>,
    sale_item_id: Option<Uuid>,
    product_id: Option<Uuid>,
    product_name: Option<String>,
    sku: Option<String>,
    unit_code: Option<String>,
    net_quantity: Option<Decimal>,
    baseline_unit_price: Option<Decimal>,
    current_catalog_price: Option<Decimal>,
    prior_line_effective_subtotal: Option<Decimal>,
}

struct CustomerAccumulator {
    customer_id: Uuid,
    customer_name: String,
    customer_tax_id: Option<String>,
    sales: Vec<SalePricingInput>,
}

async fn load_rows<'e, E: PgExecutor<'e>>(
    executor: E,
    customer_id: Option<Uuid>,
) -> Result<Vec<PricingRow>, sqlx::Error> {
    sqlx::query_as::<_, PricingRow>(
        r#"
        WITH charge_lines AS (
            SELECT s.id AS sale_id,
                   jl.id AS line_id,
                   (jl.debit + jl.credit) AS charged
            FROM sales s
            JOIN customers c ON c.id = s.customer_id
            JOIN journal_entries je ON je.sale_id = s.id
            JOIN journal_lines jl ON jl.entry_id = je.id
            WHERE s.status = 'completed'
              AND je.entry_type = 'sale_completion'
              AND jl.line_kind = 'charge'
              AND jl.account_id = c.ledger_account_id
              AND ($1::uuid IS NULL OR s.customer_id = $1)
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = je.id
              )
            UNION ALL
            SELECT dn.sale_id AS sale_id,
                   jl.id AS line_id,
                   (jl.debit + jl.credit) AS charged
            FROM debit_notes dn
            JOIN sales s ON s.id = dn.sale_id
            JOIN customers c ON c.id = s.customer_id
            JOIN journal_entries je ON je.debit_note_id = dn.id
            JOIN journal_lines jl ON jl.entry_id = je.id
            WHERE s.status = 'completed'
              AND je.entry_type = 'debit_note'
              AND jl.line_kind = 'charge'
              AND jl.account_id = c.ledger_account_id
              AND ($1::uuid IS NULL OR s.customer_id = $1)
              AND NOT EXISTS (
                  SELECT 1
                  FROM journal_entries rev
                  WHERE rev.reverses_entry_id = je.id
              )
        ),
        sale_outstanding AS (
            SELECT cl.sale_id,
                   COALESCE(SUM(
                       cl.charged - COALESCE((
                           SELECT SUM(a.amount)
                           FROM ledger_allocations a
                           JOIN journal_lines src ON src.id = a.source_line_id
                           WHERE a.target_line_id = cl.line_id
                             AND NOT EXISTS (
                                 SELECT 1
                                 FROM journal_entries rev
                                 WHERE rev.reverses_entry_id = src.entry_id
                             )
                       ), 0)
                   ), 0)::numeric(20,2) AS open_outstanding
            FROM charge_lines cl
            GROUP BY cl.sale_id
        ),
        sale_data AS (
            SELECT s.customer_id,
                   s.id AS sale_id,
                   s.doc_number AS sale_doc_number,
                   s.completed_at,
                   s.due_date,
                   s.total::numeric(20,2) AS original_sale_total,
                   so.open_outstanding,
                   si.id AS sale_item_id,
                   si.product_id,
                   si.product_name,
                   si.sku,
                   si.unit_code,
                   si.created_at AS sale_item_created_at,
                   (si.quantity - COALESCE((
                       SELECT SUM(cni.quantity)
                       FROM credit_note_items cni
                       WHERE cni.sale_item_id = si.id
                         AND NOT EXISTS (
                             SELECT 1
                             FROM journal_entries je
                             JOIN journal_entries rev ON rev.reverses_entry_id = je.id
                             WHERE je.credit_note_id = cni.credit_note_id
                               AND je.entry_type = 'credit_note'
                         )
                   ), 0))::numeric(12,3) AS net_quantity,
                   COALESCE((
                       SELECT dni.new_unit_price
                       FROM debit_note_items dni
                       JOIN debit_notes dn ON dn.id = dni.debit_note_id
                       JOIN journal_entries je ON je.debit_note_id = dn.id
                       WHERE dni.sale_item_id = si.id
                         AND je.entry_type = 'debit_note'
                         AND NOT EXISTS (
                             SELECT 1
                             FROM journal_entries rev
                             WHERE rev.reverses_entry_id = je.id
                         )
                       ORDER BY dn.doc_number DESC, dni.id DESC
                       LIMIT 1
                   ), si.unit_price)::numeric(12,2) AS baseline_unit_price,
                   COALESCE(p.price, si.unit_price)::numeric(12,2) AS current_catalog_price,
                   (ROUND(si.quantity * si.unit_price, 2) + COALESCE((
                       SELECT SUM(dni.delta_amount)
                       FROM debit_note_items dni
                       JOIN debit_notes dn ON dn.id = dni.debit_note_id
                       JOIN journal_entries je ON je.debit_note_id = dn.id
                       WHERE dni.sale_item_id = si.id
                         AND je.entry_type = 'debit_note'
                         AND NOT EXISTS (
                             SELECT 1
                             FROM journal_entries rev
                             WHERE rev.reverses_entry_id = je.id
                         )
                   ), 0))::numeric(20,2) AS prior_line_effective_subtotal
            FROM sales s
            JOIN sale_outstanding so ON so.sale_id = s.id
            JOIN sale_items si ON si.sale_id = s.id
            JOIN products p ON p.id = si.product_id
            WHERE s.status = 'completed'
              AND s.total IS NOT NULL
              AND so.open_outstanding > 0
              AND ($1::uuid IS NULL OR s.customer_id = $1)
        )
        SELECT c.id AS customer_id,
               c.name AS customer_name,
               c.tax_id AS customer_tax_id,
               sd.sale_id,
               sd.sale_doc_number,
               sd.completed_at,
               sd.due_date,
               sd.original_sale_total,
               sd.open_outstanding,
               sd.sale_item_id,
               sd.product_id,
               sd.product_name,
               sd.sku,
               sd.unit_code,
               sd.net_quantity,
               sd.baseline_unit_price,
               sd.current_catalog_price,
               sd.prior_line_effective_subtotal
        FROM customers c
        LEFT JOIN sale_data sd ON sd.customer_id = c.id
        WHERE ($1::uuid IS NULL OR c.id = $1)
          AND ($1::uuid IS NOT NULL OR sd.sale_id IS NOT NULL)
        ORDER BY lower(c.name) ASC,
                 c.id ASC,
                 sd.completed_at ASC,
                 sd.sale_id ASC,
                 sd.sale_item_created_at ASC,
                 sd.sale_item_id ASC
        "#,
    )
    .bind(customer_id)
    .fetch_all(executor)
    .await
}

fn build_customer_accumulators(rows: Vec<PricingRow>) -> Vec<CustomerAccumulator> {
    let mut customers: Vec<CustomerAccumulator> = Vec::new();
    for row in rows {
        let needs_customer = customers
            .last()
            .is_none_or(|customer| customer.customer_id != row.customer_id);
        if needs_customer {
            customers.push(CustomerAccumulator {
                customer_id: row.customer_id,
                customer_name: row.customer_name,
                customer_tax_id: row.customer_tax_id,
                sales: Vec::new(),
            });
        }
        let Some(sale_id) = row.sale_id else {
            continue;
        };
        let customer = customers.last_mut().expect("customer was just ensured");
        let needs_sale = customer
            .sales
            .last()
            .is_none_or(|sale| sale.sale_id != sale_id);
        if needs_sale {
            customer.sales.push(SalePricingInput {
                sale_id,
                doc_number: row.sale_doc_number,
                customer_id: row.customer_id,
                completed_at: row.completed_at.expect("sale row has completed_at"),
                due_date: row.due_date,
                original_sale_total: row
                    .original_sale_total
                    .expect("sale row has original_sale_total"),
                open_outstanding: row.open_outstanding.expect("sale row has outstanding"),
                items: Vec::new(),
            });
        }
        let Some(sale_item_id) = row.sale_item_id else {
            continue;
        };
        let sale = customer.sales.last_mut().expect("sale was just ensured");
        sale.items.push(SalePricingItemInput {
            sale_item_id,
            product_id: row.product_id.expect("item row has product_id"),
            product_name: row.product_name.expect("item row has product_name"),
            sku: row.sku,
            unit_code: row.unit_code.expect("item row has unit_code"),
            net_quantity: row.net_quantity.expect("item row has net_quantity"),
            baseline_unit_price: row
                .baseline_unit_price
                .expect("item row has baseline_unit_price"),
            current_catalog_price: row
                .current_catalog_price
                .expect("item row has current_catalog_price"),
            prior_line_effective_subtotal: row
                .prior_line_effective_subtotal
                .expect("item row has prior_line_effective_subtotal"),
        });
    }
    customers
}

fn compute_customer_preview(
    accumulator: CustomerAccumulator,
    settings: &PriceUpdateSettings,
    business_today: NaiveDate,
) -> CustomerPriceUpdatePreview {
    let sales: Vec<SalePriceUpdatePreview> = accumulator
        .sales
        .iter()
        .filter_map(|sale| compute_sale_price_update(sale, settings, business_today))
        .collect();

    let mut open_outstanding_total = Decimal::ZERO;
    let mut baseline_basket_total = Decimal::ZERO;
    let mut new_basket_total = Decimal::ZERO;
    let mut total_delta = Decimal::ZERO;
    for sale in &sales {
        open_outstanding_total += sale.open_outstanding;
        baseline_basket_total += sale.baseline_basket_total;
        new_basket_total += sale.new_basket_total;
        total_delta += sale.total_delta;
    }

    CustomerPriceUpdatePreview {
        customer_id: accumulator.customer_id,
        customer_name: accumulator.customer_name,
        customer_tax_id: accumulator.customer_tax_id,
        open_outstanding_total: round_money(open_outstanding_total),
        baseline_basket_total: round_money(baseline_basket_total),
        new_basket_total: round_money(new_basket_total),
        total_delta: round_money(total_delta),
        sales,
    }
}

/// Live price-update preview for one customer. Returns an empty `sales` list
/// when the customer has no eligible open sale.
pub async fn preview_customer_price_updates<'e, E: PgExecutor<'e>>(
    executor: E,
    customer_id: Uuid,
    settings: &PriceUpdateSettings,
    business_today: NaiveDate,
) -> Result<CustomerPriceUpdatePreview, sqlx::Error> {
    if !settings.enabled {
        return Ok(CustomerPriceUpdatePreview {
            customer_id,
            customer_name: String::new(),
            customer_tax_id: None,
            open_outstanding_total: Decimal::ZERO,
            baseline_basket_total: Decimal::ZERO,
            new_basket_total: Decimal::ZERO,
            total_delta: Decimal::ZERO,
            sales: Vec::new(),
        });
    }
    let rows = load_rows(executor, Some(customer_id)).await?;
    let Some(accumulator) = build_customer_accumulators(rows).into_iter().next() else {
        return Ok(CustomerPriceUpdatePreview {
            customer_id,
            customer_name: String::new(),
            customer_tax_id: None,
            open_outstanding_total: Decimal::ZERO,
            baseline_basket_total: Decimal::ZERO,
            new_basket_total: Decimal::ZERO,
            total_delta: Decimal::ZERO,
            sales: Vec::new(),
        });
    };
    let preview = compute_customer_preview(accumulator, settings, business_today);
    Ok(preview)
}

/// Live price-update previews for every customer that has at least one
/// eligible open sale, ordered by customer name.
pub async fn preview_all_customers_price_updates<'e, E: PgExecutor<'e>>(
    executor: E,
    settings: &PriceUpdateSettings,
    business_today: NaiveDate,
) -> Result<Vec<CustomerPriceUpdatePreview>, sqlx::Error> {
    if !settings.enabled {
        return Ok(Vec::new());
    }
    let rows = load_rows(executor, None).await?;
    let mut previews = Vec::new();
    for accumulator in build_customer_accumulators(rows) {
        let preview = compute_customer_preview(accumulator, settings, business_today);
        if !preview.sales.is_empty() {
            previews.push(preview);
        }
    }
    Ok(previews)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    fn settings(
        timing: UnpaidSalePriceUpdateTiming,
        direction: UnpaidSalePriceUpdateDirection,
    ) -> PriceUpdateSettings {
        PriceUpdateSettings {
            enabled: true,
            timing,
            direction,
        }
    }

    fn immediate(direction: UnpaidSalePriceUpdateDirection) -> PriceUpdateSettings {
        settings(UnpaidSalePriceUpdateTiming::Immediately, direction)
    }

    fn item(
        id: u128,
        quantity: Decimal,
        baseline: Decimal,
        current: Decimal,
        prior_subtotal: Decimal,
    ) -> SalePricingItemInput {
        SalePricingItemInput {
            sale_item_id: Uuid::from_u128(id),
            product_id: Uuid::from_u128(id + 1000),
            product_name: format!("Product {id}"),
            sku: None,
            unit_code: "unit".to_string(),
            net_quantity: quantity,
            baseline_unit_price: baseline,
            current_catalog_price: current,
            prior_line_effective_subtotal: prior_subtotal,
        }
    }

    fn sale(items: Vec<SalePricingItemInput>, outstanding: Decimal) -> SalePricingInput {
        SalePricingInput {
            sale_id: Uuid::from_u128(1),
            doc_number: Some(1),
            customer_id: Uuid::from_u128(2),
            completed_at: Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap(),
            due_date: Some(NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()),
            original_sale_total: dec!(200.00),
            open_outstanding: outstanding,
            items,
        }
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 28).unwrap()
    }

    #[test]
    fn full_unpaid_sale_revalues_the_entire_unreturned_basket() {
        let preview = compute_sale_price_update(
            &sale(
                vec![item(
                    10,
                    dec!(2),
                    dec!(10000.00),
                    dec!(12000.00),
                    dec!(20000.00),
                )],
                dec!(20000.00),
            ),
            &immediate(UnpaidSalePriceUpdateDirection::UpOnly),
            today(),
        )
        .expect("eligible preview");

        assert_eq!(preview.unpaid_ratio, dec!(1.000000));
        assert_eq!(preview.baseline_basket_total, dec!(20000.00));
        assert_eq!(preview.new_basket_total, dec!(24000.00));
        assert_eq!(preview.total_delta, dec!(4000.00));
        assert_eq!(preview.items.len(), 1);
        assert_eq!(preview.items[0].net_quantity, dec!(2));
        assert_eq!(preview.items[0].previous_unit_price, dec!(10000.00));
        assert_eq!(preview.items[0].new_unit_price, dec!(12000.00));
        assert_eq!(preview.items[0].delta_amount, dec!(4000.00));
    }

    #[test]
    fn partial_payment_revalues_only_the_unpaid_proportion() {
        let preview = compute_sale_price_update(
            &sale(
                vec![item(
                    10,
                    dec!(2),
                    dec!(10000.00),
                    dec!(12000.00),
                    dec!(20000.00),
                )],
                dec!(15000.00),
            ),
            &immediate(UnpaidSalePriceUpdateDirection::UpOnly),
            today(),
        )
        .expect("eligible preview");

        assert_eq!(preview.unpaid_ratio, dec!(0.750000));
        assert_eq!(preview.total_delta, dec!(3000.00));
        assert_eq!(preview.items[0].delta_amount, dec!(3000.00));
    }

    #[test]
    fn rounding_residual_is_reconciled_to_the_cent_on_the_largest_item() {
        let preview = compute_sale_price_update(
            &sale(
                vec![
                    item(10, dec!(1), dec!(1.00), dec!(2.00), dec!(1.00)),
                    item(20, dec!(1), dec!(1.00), dec!(2.00), dec!(1.00)),
                    item(30, dec!(1), dec!(1.00), dec!(2.00), dec!(1.00)),
                ],
                dec!(1.00),
            ),
            &immediate(UnpaidSalePriceUpdateDirection::UpOnly),
            today(),
        )
        .expect("eligible preview");

        assert_eq!(preview.total_delta, dec!(1.00));
        let deltas: Vec<Decimal> = preview.items.iter().map(|i| i.delta_amount).collect();
        assert_eq!(deltas, vec![dec!(0.34), dec!(0.33), dec!(0.33)]);
        assert_eq!(deltas.iter().copied().sum::<Decimal>(), preview.total_delta);
    }

    #[test]
    fn up_only_ignores_decreases_while_both_applies_them_without_exceeding_debt() {
        let decreased = sale(
            vec![item(10, dec!(1), dec!(100.00), dec!(80.00), dec!(100.00))],
            dec!(100.00),
        );
        assert_eq!(
            compute_sale_price_update(
                &decreased,
                &immediate(UnpaidSalePriceUpdateDirection::UpOnly),
                today()
            ),
            None
        );

        let preview = compute_sale_price_update(
            &decreased,
            &immediate(UnpaidSalePriceUpdateDirection::Both),
            today(),
        )
        .expect("downward preview");
        assert_eq!(preview.total_delta, dec!(-20.00));
        assert_eq!(preview.items[0].new_unit_price, dec!(80.00));
        assert_eq!(preview.items[0].delta_amount, dec!(-20.00));

        let written_off = compute_sale_price_update(
            &sale(
                vec![item(10, dec!(1), dec!(100.00), dec!(0.00), dec!(100.00))],
                dec!(30.00),
            ),
            &immediate(UnpaidSalePriceUpdateDirection::Both),
            today(),
        )
        .expect("write-down preview");
        assert_eq!(written_off.total_delta, dec!(-30.00));
        assert_eq!(written_off.items[0].delta_amount, dec!(-30.00));
        assert!(written_off.total_delta >= -written_off.open_outstanding);
    }

    #[test]
    fn after_due_date_requires_a_strictly_past_due_date() {
        let after_due = settings(
            UnpaidSalePriceUpdateTiming::AfterDueDate,
            UnpaidSalePriceUpdateDirection::UpOnly,
        );
        let base = sale(
            vec![item(10, dec!(1), dec!(100.00), dec!(120.00), dec!(100.00))],
            dec!(100.00),
        );

        let mut no_due = base.clone();
        no_due.due_date = None;
        assert_eq!(
            compute_sale_price_update(&no_due, &after_due, today()),
            None
        );

        let mut future = base.clone();
        future.due_date = Some(NaiveDate::from_ymd_opt(2027, 1, 1).unwrap());
        assert_eq!(
            compute_sale_price_update(&future, &after_due, today()),
            None
        );

        let mut due_today = base.clone();
        due_today.due_date = Some(today());
        assert_eq!(
            compute_sale_price_update(&due_today, &after_due, today()),
            None
        );

        let mut past = base.clone();
        past.due_date = Some(NaiveDate::from_ymd_opt(2026, 12, 27).unwrap());
        assert!(compute_sale_price_update(&past, &after_due, today()).is_some());

        let immediate = immediate(UnpaidSalePriceUpdateDirection::UpOnly);
        assert!(compute_sale_price_update(&no_due, &immediate, today()).is_some());
        assert!(compute_sale_price_update(&future, &immediate, today()).is_some());
    }

    #[test]
    fn tiny_unpaid_ratio_is_clamped_for_storage_but_not_for_delta_math() {
        let preview = compute_sale_price_update(
            &sale(
                vec![item(
                    10,
                    dec!(1),
                    dec!(30000.00),
                    dec!(48000.00),
                    dec!(30000.00),
                )],
                dec!(0.01),
            ),
            &immediate(UnpaidSalePriceUpdateDirection::UpOnly),
            today(),
        )
        .expect("tiny outstanding still updates by one cent");

        // Exact ratio 0.01 / 30000 rounds to 0.000000 and is clamped to the
        // smallest representable stored ratio, while the delta uses the exact
        // ratio: 0.01 / 30000 * 18000 = 0.006 -> 0.01.
        assert_eq!(preview.unpaid_ratio, dec!(0.000001));
        assert_eq!(preview.total_delta, dec!(0.01));
        assert_eq!(preview.items[0].delta_amount, dec!(0.01));
    }

    #[test]
    fn no_op_cases_return_none() {
        let unchanged = sale(
            vec![item(10, dec!(1), dec!(100.00), dec!(100.00), dec!(100.00))],
            dec!(100.00),
        );
        assert_eq!(
            compute_sale_price_update(
                &unchanged,
                &immediate(UnpaidSalePriceUpdateDirection::UpOnly),
                today()
            ),
            None
        );

        let rounds_to_zero = sale(
            vec![item(10, dec!(1), dec!(100.00), dec!(100.01), dec!(100.00))],
            dec!(0.01),
        );
        assert_eq!(
            compute_sale_price_update(
                &rounds_to_zero,
                &immediate(UnpaidSalePriceUpdateDirection::UpOnly),
                today()
            ),
            None
        );

        let disabled = PriceUpdateSettings {
            enabled: false,
            timing: UnpaidSalePriceUpdateTiming::Immediately,
            direction: UnpaidSalePriceUpdateDirection::UpOnly,
        };
        let eligible = sale(
            vec![item(10, dec!(1), dec!(100.00), dec!(120.00), dec!(100.00))],
            dec!(100.00),
        );
        assert_eq!(
            compute_sale_price_update(&eligible, &disabled, today()),
            None
        );

        let settled = sale(
            vec![item(10, dec!(1), dec!(100.00), dec!(120.00), dec!(100.00))],
            dec!(0.00),
        );
        assert_eq!(
            compute_sale_price_update(
                &settled,
                &immediate(UnpaidSalePriceUpdateDirection::UpOnly),
                today()
            ),
            None
        );

        let fully_returned = sale(
            vec![item(10, dec!(0), dec!(100.00), dec!(120.00), dec!(100.00))],
            dec!(100.00),
        );
        assert_eq!(
            compute_sale_price_update(
                &fully_returned,
                &immediate(UnpaidSalePriceUpdateDirection::UpOnly),
                today()
            ),
            None
        );
    }

    #[test]
    fn fractional_quantity_rounds_each_line_before_computing_delta() {
        let preview = compute_sale_price_update(
            &sale(
                vec![item(10, dec!(1.5), dec!(33.33), dec!(33.34), dec!(50.00))],
                dec!(50.00),
            ),
            &immediate(UnpaidSalePriceUpdateDirection::UpOnly),
            today(),
        )
        .expect("eligible preview");

        assert_eq!(preview.baseline_basket_total, dec!(50.00));
        assert_eq!(preview.new_basket_total, dec!(50.01));
        assert_eq!(preview.total_delta, dec!(0.01));
        assert_eq!(preview.items.len(), 1);
        assert_eq!(preview.items[0].delta_amount, dec!(0.01));
        assert_eq!(
            preview.open_outstanding.checked_add(preview.total_delta),
            Some(dec!(50.01))
        );
    }

    #[test]
    fn unchanged_rounded_line_emits_no_phantom_debit_note() {
        let preview = compute_sale_price_update(
            &sale(
                vec![item(10, dec!(0.5), dec!(33.33), dec!(33.34), dec!(16.67))],
                dec!(16.67),
            ),
            &immediate(UnpaidSalePriceUpdateDirection::UpOnly),
            today(),
        );

        assert_eq!(preview, None);
    }

    #[test]
    fn decrease_never_drives_an_items_effective_subtotal_negative() {
        let preview = compute_sale_price_update(
            &sale(
                vec![
                    item(10, dec!(1), dec!(100.00), dec!(0.00), dec!(10.00)),
                    item(20, dec!(1), dec!(100.00), dec!(90.00), dec!(100.00)),
                ],
                dec!(110.00),
            ),
            &immediate(UnpaidSalePriceUpdateDirection::Both),
            today(),
        )
        .expect("feasible downward preview");

        assert_eq!(preview.total_delta, dec!(-60.50));
        let deltas: Vec<Decimal> = preview.items.iter().map(|i| i.delta_amount).collect();
        assert_eq!(deltas, vec![dec!(-10.00), dec!(-50.50)]);
        assert_eq!(deltas.iter().copied().sum::<Decimal>(), preview.total_delta);
        for item in &preview.items {
            let prior = if item.sale_item_id == Uuid::from_u128(10) {
                dec!(10.00)
            } else {
                dec!(100.00)
            };
            assert!(prior + item.delta_amount >= Decimal::ZERO);
        }
    }
}
