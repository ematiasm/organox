//! The position of one account: what it owes, what it holds in credit, and
//! what is still open.

use rust_decimal::Decimal;

/// Everything the account says about one party at a point in time.
///
/// Customer or supplier, the shape is the same. Two quantities describe an
/// account, and they are not the same thing:
///
/// - the **balance** is debt the account carries (the customer owes, or the
///   business owes the supplier) when positive, and credit held in the
///   holder's favour when negative;
/// - the **available credit** is money collected or paid that no document has
///   been charged against yet.
///
/// The invariant that ties both books together lives in
/// [`AccountPosition::is_consistent`].
#[derive(Debug, Clone)]
pub struct AccountPosition {
    /// Positive: the account carries debt. Negative: the holder holds credit.
    pub balance: Decimal,
    /// Money collected or paid that no document has been charged against
    /// yet. Never negative, and equal to `max(-balance, 0)`.
    pub available_credit: Decimal,
    /// Sum of what every open document still owes.
    pub outstanding_total: Decimal,
}

/// The two sums every account writer actually gates on.
///
/// Deliberately without `outstanding_total`: that third number costs three
/// more CTEs — per-document charges, cancellations and allocations joined
/// into a debt list — and no write guard or refund ever reads it. The
/// guards gate on these two sums alone, so a lightweight read exists for
/// them; whoever needs the full picture (statements, reports) asks for
/// [`AccountPosition`] and pays for the debt list it actually uses.
#[derive(Debug, Clone)]
pub struct AccountBalances {
    /// Positive: the account carries debt. Negative: the holder holds credit.
    pub balance: Decimal,
    /// Money collected or paid that no document has been charged against
    /// yet.
    pub available_credit: Decimal,
}

impl AccountPosition {
    /// The one identity the two books must always satisfy, plus the floor
    /// and mutual-exclusivity invariant:
    /// `balance == outstanding_total - available_credit`,
    /// `available_credit >= 0`, and
    /// `(outstanding_total == 0 || available_credit == 0)`.
    pub fn is_consistent(&self) -> bool {
        self.balance == self.outstanding_total - self.available_credit
            && self.available_credit >= Decimal::ZERO
            && (self.outstanding_total == Decimal::ZERO || self.available_credit == Decimal::ZERO)
    }
}

/// The credit a refund may actually hand back: the smaller of the credit the
/// account still holds unapplied and what the negative balance says was
/// never spent on debt, floored at zero because an account that owes has
/// nothing to claim back at all.
///
/// Either quantity alone could lie — unapplied credit next to open debt, or
/// a negative balance with the credit already refunded — so the refund sees
/// the smaller of the two.
pub fn refundable_credit(balances: &AccountBalances) -> Decimal {
    balances
        .available_credit
        .min(-balances.balance)
        .max(Decimal::ZERO)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn position_invariant_enforces_identity_floor_and_mutual_exclusivity() {
        let debt_only = AccountPosition {
            balance: dec!(100.00),
            available_credit: Decimal::ZERO,
            outstanding_total: dec!(100.00),
        };
        assert!(debt_only.is_consistent());

        let credit_only = AccountPosition {
            balance: dec!(-40.00),
            available_credit: dec!(40.00),
            outstanding_total: Decimal::ZERO,
        };
        assert!(credit_only.is_consistent());

        let settled = AccountPosition {
            balance: Decimal::ZERO,
            available_credit: Decimal::ZERO,
            outstanding_total: Decimal::ZERO,
        };
        assert!(settled.is_consistent());

        let negative_credit = AccountPosition {
            balance: dec!(130.00),
            available_credit: dec!(-30.00),
            outstanding_total: dec!(100.00),
        };
        assert!(!negative_credit.is_consistent());

        let both_debt_and_credit = AccountPosition {
            balance: dec!(60.00),
            available_credit: dec!(40.00),
            outstanding_total: dec!(100.00),
        };
        assert!(!both_debt_and_credit.is_consistent());
    }

    #[test]
    fn a_refund_may_only_hand_back_credit_the_account_actually_holds() {
        let debt_only = AccountBalances {
            balance: dec!(100.00),
            available_credit: Decimal::ZERO,
        };
        assert_eq!(refundable_credit(&debt_only), Decimal::ZERO);

        let credit = AccountBalances {
            balance: dec!(-40.00),
            available_credit: dec!(40.00),
        };
        assert_eq!(refundable_credit(&credit), dec!(40.00));

        // Unapplied credit beside open debt: the balance wins, because the
        // unapplied number alone could be stale.
        let credit_beside_debt = AccountBalances {
            balance: dec!(50.00),
            available_credit: dec!(30.00),
        };
        assert_eq!(refundable_credit(&credit_beside_debt), Decimal::ZERO);

        // A negative balance beyond what was never spent: the credit wins.
        let credit_beyond_balance = AccountBalances {
            balance: dec!(-40.00),
            available_credit: dec!(10.00),
        };
        assert_eq!(refundable_credit(&credit_beyond_balance), dec!(10.00));
    }
}
