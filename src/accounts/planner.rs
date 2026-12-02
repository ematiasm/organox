//! Pure allocation planners shared by both account ledgers.
//!
//! Planning is separated from writing on purpose: the caller reads the
//! unapplied entries under its advisory lock, hands them to a planner here,
//! and executes exactly the rows the planner produced. The planners touch no
//! SQL and no state — the same plan from the same inputs is the whole
//! contract.

use rust_decimal::Decimal;
use std::collections::HashSet;
use uuid::Uuid;

use super::errors::{AmountError, PlanError};
use super::validation::validate_amount;

/// One ledger entry that still carries unallocated and unrefunded money, and
/// how much of it the next allocation or refund may consume.
#[derive(Debug, Clone)]
pub struct UnappliedEntry {
    pub entry_id: Uuid,
    pub available: Decimal,
}

/// The allocations a credit application plans to write: one row per entry it
/// spends, and the total it applied.
#[derive(Debug, Clone)]
pub struct PlannedCreditApplication {
    pub ids: Vec<Uuid>,
    pub entry_ids: Vec<Uuid>,
    pub amounts: Vec<Decimal>,
    pub applied: Decimal,
}

/// A repeated id in one allocation list is the same allocation twice. The
/// engine's `UNIQUE (entry_id, ...)` would refuse it, but as an untyped
/// database error and only after the entry had been written; refusing it
/// here keeps the rejection typed and the ledger untouched. Returns the id
/// that appeared twice.
pub fn ensure_distinct_ids(allocations: &[(Uuid, Decimal)]) -> Result<(), Uuid> {
    let mut seen = HashSet::new();
    for (id, _) in allocations {
        if !seen.insert(*id) {
            return Err(*id);
        }
    }
    Ok(())
}

/// Spend `remaining` across the unapplied entries oldest first, planning one
/// allocation per entry until the request is covered.
///
/// The entries must arrive in the order the caller wants them consumed; the
/// planner preserves that order. A remainder nobody could cover means the
/// caps derived from the locked snapshot disagreed with the ledger's own
/// invariants, and a share that broke the money rules is refused rather than
/// rounded.
pub fn plan_credit_application(
    entries: Vec<UnappliedEntry>,
    mut remaining: Decimal,
) -> Result<PlannedCreditApplication, PlanError> {
    let mut ids = Vec::new();
    let mut entry_ids = Vec::new();
    let mut amounts = Vec::new();
    let mut applied = Decimal::ZERO;

    for entry in entries {
        if remaining.is_zero() {
            break;
        }
        let take = remaining.min(entry.available);
        validate_amount(take).map_err(PlanError::Amount)?;
        ids.push(Uuid::now_v7());
        entry_ids.push(entry.entry_id);
        amounts.push(take);
        applied += take;
        remaining -= take;
    }

    if !remaining.is_zero() {
        return Err(PlanError::Uncovered);
    }

    Ok(PlannedCreditApplication {
        ids,
        entry_ids,
        amounts,
        applied,
    })
}

/// Attribute a refund across the entries that hold it, one share per entry
/// consumed, until the whole refund is placed. Pure selection only: the
/// caller executes the rows.
///
/// The entries must arrive in the order the caller wants them consumed (the
/// refunding wallet's entries first, then oldest-first), and the planner
/// preserves that order. A remainder nobody could cover means the caps
/// derived from the locked snapshot disagreed with the ledger's own
/// invariants. A share that broke the money rules is refused rather than
/// rounded — the ledger column is `numeric(14, 2)`, so Postgres would round
/// a sub-cent share silently, and a typed rejection beats that write.
pub fn plan_refund_attribution(
    entries: Vec<UnappliedEntry>,
    mut remaining: Decimal,
) -> Result<Vec<(Uuid, Decimal)>, PlanError> {
    let mut attribution = Vec::new();
    for entry in entries {
        if remaining.is_zero() {
            break;
        }
        let take = remaining.min(entry.available);
        validate_amount(take).map_err(PlanError::Amount)?;
        attribution.push((entry.entry_id, take));
        remaining -= take;
    }

    if !remaining.is_zero() {
        return Err(PlanError::Uncovered);
    }

    Ok(attribution)
}

impl From<AmountError> for PlanError {
    fn from(err: AmountError) -> Self {
        PlanError::Amount(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn entry(available: Decimal) -> UnappliedEntry {
        UnappliedEntry {
            entry_id: Uuid::now_v7(),
            available,
        }
    }

    #[test]
    fn the_application_planner_consumes_entries_in_order_and_fills_partially() {
        let first = entry(dec!(30.00));
        let second = entry(dec!(30.00));
        let order = vec![first.entry_id, second.entry_id];

        let planned = plan_credit_application(vec![first, second], dec!(40.00)).unwrap();
        assert_eq!(planned.entry_ids, order);
        assert_eq!(planned.amounts, vec![dec!(30.00), dec!(10.00)]);
        assert_eq!(planned.applied, dec!(40.00));
        assert_eq!(planned.ids.len(), 2);
    }

    #[test]
    fn the_application_planner_stops_once_the_request_is_covered() {
        let first = entry(dec!(50.00));
        let untouched = entry(dec!(50.00));
        let first_id = first.entry_id;

        let planned = plan_credit_application(vec![first, untouched], dec!(20.00)).unwrap();
        assert_eq!(planned.entry_ids, vec![first_id]);
        assert_eq!(planned.amounts, vec![dec!(20.00)]);
        assert_eq!(planned.applied, dec!(20.00));
        assert_eq!(planned.ids.len(), 1);
    }

    #[test]
    fn the_application_planner_refuses_what_the_entries_cannot_cover() {
        let only = entry(dec!(30.00));
        assert_eq!(
            plan_credit_application(vec![only], dec!(40.00)).unwrap_err(),
            PlanError::Uncovered
        );
    }

    #[test]
    fn a_zero_request_plans_nothing() {
        let planned = plan_credit_application(vec![entry(dec!(50.00))], Decimal::ZERO).unwrap();
        assert!(planned.ids.is_empty());
        assert_eq!(planned.applied, Decimal::ZERO);
    }

    #[test]
    fn an_entry_beyond_cents_is_refused_not_rounded() {
        let fractional = entry(dec!(0.005));
        assert_eq!(
            plan_credit_application(vec![fractional], dec!(1.00)).unwrap_err(),
            PlanError::Amount(AmountError::TooManyDecimals {
                amount: dec!(0.005)
            })
        );
    }

    #[test]
    fn the_attribution_planner_preserves_order_and_fills_partially() {
        let first = entry(dec!(30.00));
        let second = entry(dec!(30.00));
        let order = (first.entry_id, second.entry_id);

        let attribution = plan_refund_attribution(vec![first, second], dec!(40.00)).unwrap();
        assert_eq!(
            attribution,
            vec![(order.0, dec!(30.00)), (order.1, dec!(10.00))]
        );
    }

    #[test]
    fn the_attribution_planner_stops_once_the_refund_is_placed() {
        let first = entry(dec!(50.00));
        let untouched = entry(dec!(50.00));
        let first_id = first.entry_id;

        let attribution = plan_refund_attribution(vec![first, untouched], dec!(20.00)).unwrap();
        assert_eq!(attribution, vec![(first_id, dec!(20.00))]);
    }

    #[test]
    fn the_attribution_planner_refuses_what_the_entries_cannot_cover() {
        let only = entry(dec!(30.00));
        assert_eq!(
            plan_refund_attribution(vec![only], dec!(40.00)),
            Err(PlanError::Uncovered)
        );
    }

    #[test]
    fn an_entry_beyond_cents_is_refused_not_rounded_by_the_attribution_planner() {
        let fractional = entry(dec!(0.005));
        assert_eq!(
            plan_refund_attribution(vec![fractional], dec!(1.00)).unwrap_err(),
            PlanError::Amount(AmountError::TooManyDecimals {
                amount: dec!(0.005)
            })
        );
    }

    #[test]
    fn a_zero_refund_is_attributed_to_no_one() {
        assert_eq!(
            plan_refund_attribution(vec![entry(dec!(50.00))], Decimal::ZERO).unwrap(),
            Vec::new()
        );
    }

    #[test]
    fn duplicate_allocation_ids_are_refused_with_the_id_that_repeated() {
        let a = Uuid::now_v7();
        let b = Uuid::now_v7();
        assert_eq!(ensure_distinct_ids(&[]), Ok(()));
        assert_eq!(
            ensure_distinct_ids(&[(a, dec!(1.00)), (b, dec!(1.00))]),
            Ok(())
        );
        assert_eq!(
            ensure_distinct_ids(&[(a, dec!(1.00)), (b, dec!(1.00)), (a, dec!(1.00))]),
            Err(a)
        );
    }
}
