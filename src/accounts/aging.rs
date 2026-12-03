//! Aging buckets: how long each open document has been waiting.

use rust_decimal::Decimal;

/// Open document debt split into four age buckets computed from each
/// document's `completed_at` timestamp (no due date in this delivery).
#[derive(Debug, Clone, Default)]
pub struct AgingBuckets {
    pub days_0_30: Decimal,
    pub days_31_60: Decimal,
    pub days_61_90: Decimal,
    pub days_90_plus: Decimal,
}

impl AgingBuckets {
    pub fn add(&mut self, other: &AgingBuckets) {
        self.days_0_30 += other.days_0_30;
        self.days_31_60 += other.days_31_60;
        self.days_61_90 += other.days_61_90;
        self.days_90_plus += other.days_90_plus;
    }
}

/// Portfolio totals of an account aging report.
///
/// They always describe the whole report, never the page: `items_total` is
/// how many parties have an open position, and every amount is the sum over
/// all of them. Paging only chooses which parties come back with it.
///
/// `ReceivablesTotals` and `PayablesTotals` are both this struct; the two
/// reports differ in whose debt they describe, not in what a total is.
#[derive(Debug, Clone, Default)]
pub struct AccountReportTotals {
    pub items_total: i64,
    pub total_balance: Decimal,
    pub total_available_credit: Decimal,
    pub total_outstanding: Decimal,
    pub aging: AgingBuckets,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn buckets_accumulate_without_mixing() {
        let mut buckets = AgingBuckets::default();
        buckets.add(&AgingBuckets {
            days_0_30: dec!(10.00),
            days_31_60: dec!(20.00),
            days_61_90: dec!(30.00),
            days_90_plus: dec!(40.00),
        });
        buckets.add(&AgingBuckets {
            days_0_30: dec!(1.00),
            days_31_60: dec!(2.00),
            days_61_90: dec!(3.00),
            days_90_plus: dec!(4.00),
        });
        assert_eq!(buckets.days_0_30, dec!(11.00));
        assert_eq!(buckets.days_31_60, dec!(22.00));
        assert_eq!(buckets.days_61_90, dec!(33.00));
        assert_eq!(buckets.days_90_plus, dec!(44.00));
    }
}
