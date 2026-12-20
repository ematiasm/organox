//! Shared Postgres numeric column ceilings and checked `Decimal` arithmetic.
//!
//! Every monetary and quantity column in Postgres uses one of three precisions:
//! - `numeric(12, 2)`: unit prices and unit costs ([`MAX_UNIT_PRICE`])
//! - `numeric(12, 3)`: quantities and minimum stock ([`MAX_QUANTITY`])
//! - `numeric(14, 2)`: totals, payments, credit limits, and ledger entries ([`MAX_AMOUNT`])
//!
//! Validating inputs and intermediate sums against these bounds with checked
//! arithmetic turns `rust_decimal` overflow panics and Postgres SQLSTATE `22003`
//! (`numeric_value_out_of_range`) errors into `422 Unprocessable Entity`
//! responses.

use rust_decimal::{Decimal, RoundingStrategy};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const fn from_u64_scale(n: u64, scale: u32) -> Decimal {
    Decimal::from_parts(n as u32, (n >> 32) as u32, 0, false, scale)
}

/// Maximum value representable in `numeric(12, 2)` (10 integer digits + 2 decimals).
pub const MAX_UNIT_PRICE: Decimal = from_u64_scale(999_999_999_999, 2);

/// Maximum value representable in `numeric(12, 3)` (9 integer digits + 3 decimals).
pub const MAX_QUANTITY: Decimal = from_u64_scale(999_999_999_999, 3);

/// Maximum value representable in `numeric(14, 2)` (12 integer digits + 2 decimals).
pub const MAX_AMOUNT: Decimal = from_u64_scale(99_999_999_999_999, 2);

/// Add two quantities without panicking, ensuring the sum fits in `numeric(12, 3)`.
pub fn checked_add_quantity(a: Decimal, b: Decimal) -> Option<Decimal> {
    a.checked_add(b)
        .filter(|sum| *sum <= MAX_QUANTITY && *sum >= -MAX_QUANTITY)
}

/// Add two monetary amounts without panicking, ensuring the sum fits in `numeric(14, 2)`.
pub fn checked_add_amount(a: Decimal, b: Decimal) -> Option<Decimal> {
    a.checked_add(b)
        .filter(|sum| *sum <= MAX_AMOUNT && *sum >= -MAX_AMOUNT)
}

/// Round a monetary value to 2 decimal places using half-away-from-zero,
/// matching Postgres `ROUND(..., 2)` and `numeric(..., 2)` casts.
///
/// Normalizes `-0.00` to `0.00` so formatting never emits a negative zero.
pub fn round_money(value: Decimal) -> Decimal {
    let rounded = value.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
    if rounded.is_zero() {
        Decimal::ZERO
    } else {
        rounded
    }
}

/// Format a monetary value with exactly 2 decimal places using [`round_money`]
/// so `Display` never falls back to banker's rounding on values with >2 decimals.
pub fn format_money(value: Decimal) -> String {
    format!("{:.2}", round_money(value))
}

/// Format a derived ratio (a markup percent) with exactly 2 decimal places,
/// using the same half-away-from-zero rule as money, so a sale price and the
/// percent that produced it never disagree about rounding.
pub fn format_percent(value: Decimal) -> String {
    format!("{:.2}", round_money(value))
}

/// Percentage change from `previous` to `current`: `(current - previous) * 100 / previous`.
///
/// Returns `None` when `previous` is zero or on checked arithmetic overflow.
pub fn cost_change_percent(previous: Decimal, current: Decimal) -> Option<Decimal> {
    if previous.is_zero() {
        return None;
    }
    current
        .checked_sub(previous)?
        .checked_mul(Decimal::ONE_HUNDRED)?
        .checked_div(previous)
}

/// Quantity without extra zeros: `"12.5"`, not `"12.500"`.
///
/// The column is `numeric(12,3)` and `SUM` returns the full scale; displaying
/// the value raw would leak a storage detail into the HTTP contract.
pub fn format_quantity(value: Decimal) -> String {
    value.normalize().to_string()
}

/// Compute a single document line's rounded subtotal (`ROUND(quantity * unit_price, 2)`
/// half-away-from-zero).
pub fn line_subtotal(quantity: Decimal, unit_price: Decimal) -> Decimal {
    round_money(quantity * unit_price)
}

/// Checked version of [`line_subtotal`], returning `None` on overflow or if
/// the rounded subtotal exceeds `numeric(14, 2)`.
pub fn checked_line_subtotal(quantity: Decimal, unit_price: Decimal) -> Option<Decimal> {
    let rounded = round_money(quantity.checked_mul(unit_price)?);
    (rounded <= MAX_AMOUNT && rounded >= -MAX_AMOUNT).then_some(rounded)
}

/// Compute `SUM(ROUND(quantity * unit_price, 2))` using half-away-from-zero
/// per-line rounding and checked arithmetic, returning `None` on overflow or
/// if any line or the document total exceeds `numeric(14, 2)`.
pub fn checked_document_total(
    lines: impl IntoIterator<Item = (Decimal, Decimal)>,
) -> Option<Decimal> {
    let mut sum = Decimal::ZERO;
    for (quantity, unit_price) in lines {
        let subtotal = checked_line_subtotal(quantity, unit_price)?;
        sum = checked_add_amount(sum, subtotal)?;
    }
    Some(sum)
}

/// Merge a payment's explicit allocations with an oldest-first fill of the
/// amount they leave over.
///
/// `open` lists every open document with what it still owes, oldest first.
/// Explicit amounts are kept as given (the caller has already validated
/// them); the remainder then tops up each open document to its outstanding,
/// in order, so a document named explicitly is topped up in the same row
/// instead of being allocated twice. Whatever is left after every document
/// is settled stays unallocated: that surplus, and only that, is credit.
///
/// The result follows `open`'s order and never allocates more than `amount`.
pub fn allocate_oldest_first<T: Copy + PartialEq>(
    amount: Decimal,
    explicit: &[(T, Decimal)],
    open: impl IntoIterator<Item = (T, Decimal)>,
) -> Vec<(T, Decimal)> {
    let explicit_total: Decimal = explicit.iter().map(|(_, value)| *value).sum();
    let mut remaining = (amount - explicit_total).max(Decimal::ZERO);
    let mut open_ids = Vec::new();
    let mut filled = Vec::new();

    for (id, outstanding) in open {
        open_ids.push(id);
        let named = explicit
            .iter()
            .find(|(other, _)| *other == id)
            .map_or(Decimal::ZERO, |(_, value)| *value);
        let top_up = remaining.min((outstanding - named).max(Decimal::ZERO));
        remaining -= top_up;
        if named + top_up > Decimal::ZERO {
            filled.push((id, named + top_up));
        }
    }

    // Explicit entries outside `open` are kept so the caller's validation,
    // not this merge, decides what happens to them.
    let mut merged: Vec<(T, Decimal)> = explicit
        .iter()
        .copied()
        .filter(|(id, _)| !open_ids.contains(id))
        .collect();
    merged.extend(filled);
    merged
}

fn sha256_hex(payload: &str) -> String {
    let digest = Sha256::digest(payload.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Canonical SHA-256 fingerprint for a customer receipt or supplier payment
/// payload, stored alongside `idempotency_key` so retries with a different
/// payload are rejected with `409 Conflict` instead of silently replayed.
///
/// When `reference_number` is `None` (or blank after trimming), the key is
/// omitted from the canonical payload so baseline hashes written before
/// `reference_number` existed still match verbatim on replay.
pub fn payment_idempotency_hash(
    payment_method_id: Uuid,
    amount: Decimal,
    allocations: &[(Uuid, Decimal)],
    note: Option<&str>,
    reference_number: Option<&str>,
) -> String {
    let mut normalized_allocations: Vec<(String, String)> = allocations
        .iter()
        .map(|(doc_id, amt)| (doc_id.to_string(), format_money(*amt)))
        .collect();
    normalized_allocations.sort();
    let normalized_note = note.map(str::trim).filter(|s| !s.is_empty());
    let normalized_reference = reference_number.map(str::trim).filter(|s| !s.is_empty());

    let mut map = serde_json::Map::new();
    map.insert(
        "allocations".to_string(),
        serde_json::json!(normalized_allocations),
    );
    map.insert(
        "amount".to_string(),
        serde_json::json!(format_money(amount)),
    );
    map.insert("note".to_string(), serde_json::json!(normalized_note));
    map.insert(
        "payment_method_id".to_string(),
        serde_json::json!(payment_method_id.to_string()),
    );
    if let Some(reference) = normalized_reference {
        map.insert("reference_number".to_string(), serde_json::json!(reference));
    }

    let canonical = serde_json::Value::Object(map).to_string();
    sha256_hex(&canonical)
}

/// Canonical SHA-256 fingerprint for a customer or supplier credit-refund
/// payload, stored alongside `idempotency_key`.
///
/// When `reference_number` is `None` (or blank after trimming), the key is
/// omitted from the canonical payload so baseline hashes written before
/// `reference_number` existed still match verbatim on replay.
pub fn credit_refund_idempotency_hash(
    payment_method_id: Uuid,
    amount: Decimal,
    note: &str,
    reference_number: Option<&str>,
) -> String {
    let normalized_reference = reference_number.map(str::trim).filter(|s| !s.is_empty());

    let mut map = serde_json::Map::new();
    map.insert(
        "amount".to_string(),
        serde_json::json!(format_money(amount)),
    );
    map.insert("note".to_string(), serde_json::json!(note.trim()));
    map.insert(
        "payment_method_id".to_string(),
        serde_json::json!(payment_method_id.to_string()),
    );
    if let Some(reference) = normalized_reference {
        map.insert("reference_number".to_string(), serde_json::json!(reference));
    }

    let canonical = serde_json::Value::Object(map).to_string();
    sha256_hex(&canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn allocate_oldest_first_fills_open_documents_in_order() {
        let open = [(1, dec!(100.00)), (2, dec!(80.00))];
        assert_eq!(
            allocate_oldest_first(dec!(120.00), &[], open),
            vec![(1, dec!(100.00)), (2, dec!(20.00))]
        );
    }

    #[test]
    fn allocate_oldest_first_tops_up_an_explicit_document_without_duplicating_it() {
        let open = [(1, dec!(100.00)), (2, dec!(100.00))];
        assert_eq!(
            allocate_oldest_first(dec!(120.00), &[(1, dec!(30.00))], open),
            vec![(1, dec!(100.00)), (2, dec!(20.00))]
        );
        // An explicit newer document is honoured before the older one fills.
        assert_eq!(
            allocate_oldest_first(dec!(120.00), &[(2, dec!(50.00))], open),
            vec![(1, dec!(70.00)), (2, dec!(50.00))]
        );
    }

    #[test]
    fn allocate_oldest_first_leaves_only_the_surplus_unallocated() {
        let open = [(1, dec!(70.00)), (2, dec!(50.00))];
        let merged = allocate_oldest_first(dec!(155.00), &[], open);
        assert_eq!(merged, vec![(1, dec!(70.00)), (2, dec!(50.00))]);
        let allocated: Decimal = merged.iter().map(|(_, v)| *v).sum();
        assert_eq!(dec!(155.00) - allocated, dec!(35.00));

        assert!(allocate_oldest_first::<i32>(dec!(10.00), &[], []).is_empty());
    }

    #[test]
    fn column_ceilings_match_postgres_numeric_precisions() {
        assert_eq!(MAX_UNIT_PRICE, Decimal::new(999_999_999_999, 2));
        assert_eq!(MAX_QUANTITY, Decimal::new(999_999_999_999, 3));
        assert_eq!(
            MAX_AMOUNT,
            Decimal::from_i128_with_scale(99_999_999_999_999, 2)
        );
    }

    #[test]
    fn checked_add_quantity_rejects_ceiling_and_decimal_overflow() {
        assert_eq!(
            checked_add_quantity(dec!(500_000_000), dec!(499_999_999.999)),
            Some(MAX_QUANTITY)
        );
        assert_eq!(
            checked_add_quantity(dec!(600_000_000), dec!(600_000_000)),
            None
        );
        assert_eq!(checked_add_quantity(Decimal::MAX, Decimal::ONE), None);
    }

    #[test]
    fn checked_add_amount_rejects_ceiling_and_decimal_overflow() {
        assert_eq!(
            checked_add_amount(dec!(999_999_999_999.00), dec!(0.99)),
            Some(MAX_AMOUNT)
        );
        assert_eq!(checked_add_amount(MAX_AMOUNT, dec!(0.01)), None);
        assert_eq!(checked_add_amount(Decimal::MAX, Decimal::MAX), None);
    }

    #[test]
    fn checked_document_total_enforces_rounding_boundary_and_overflow() {
        // 999_999_999_999.994 rounds down to MAX_AMOUNT in both Rust and Postgres.
        assert_eq!(
            checked_document_total([
                (dec!(1_000_000), dec!(999_999.99)),
                (dec!(1), dec!(9_999.99)),
                (dec!(0.004), dec!(1.00)),
            ]),
            Some(MAX_AMOUNT)
        );

        // 0.005 * 1.00 = 0.005 rounds up to 0.01 under half-away-from-zero (banker's
        // rounding would have rounded to 0.00), pushing the total to 1_000_000_000_000.00
        // (> numeric(14,2)).
        assert_eq!(
            checked_document_total([
                (dec!(1_000_000), dec!(999_999.99)),
                (dec!(1), dec!(9_999.99)),
                (dec!(0.005), dec!(1.00)),
            ]),
            None
        );

        // Valid numeric(12,3) * valid numeric(12,2) exceeding numeric(14,2).
        assert_eq!(
            checked_document_total([(dec!(200_000), dec!(10_000_000.00))]),
            None
        );

        // Decimal::MAX multiplication overflows without panicking.
        assert_eq!(checked_document_total([(Decimal::MAX, dec!(2))]), None);
    }

    #[test]
    fn round_and_format_money_use_half_away_from_zero_and_normalize_negative_zero() {
        // Midpoints with even hundredths digit must round away from zero (matching Postgres).
        assert_eq!(round_money(dec!(0.005)), dec!(0.01));
        assert_eq!(round_money(dec!(1.605)), dec!(1.61));
        assert_eq!(round_money(dec!(0.505)), dec!(0.51));
        assert_eq!(round_money(dec!(2.505)), dec!(2.51));
        assert_eq!(round_money(dec!(-1.605)), dec!(-1.61));
        assert_eq!(round_money(dec!(-2.505)), dec!(-2.51));
        assert_eq!(round_money(dec!(-0.005)), dec!(-0.01));
        assert_eq!(round_money(dec!(-0.004)), dec!(0.00));

        assert_eq!(format_money(dec!(1.605)), "1.61");
        assert_eq!(format_money(dec!(0.505)), "0.51");
        assert_eq!(format_money(dec!(-1.605)), "-1.61");
        assert_eq!(format_money(dec!(-0.004)), "0.00");
        assert_eq!(format_money(-dec!(0.00)), "0.00");

        // Empty documents total zero, and extreme line products fail closed.
        assert_eq!(checked_document_total([]), Some(Decimal::ZERO));
        assert_eq!(checked_line_subtotal(MAX_QUANTITY, MAX_UNIT_PRICE), None);

        // Two 0.500 * 1.01 = 0.505 lines round individually to 0.51 and sum to 1.02.
        assert_eq!(line_subtotal(dec!(0.500), dec!(1.01)), dec!(0.51));
        assert_eq!(
            checked_document_total([(dec!(0.500), dec!(1.01)), (dec!(0.500), dec!(1.01))]),
            Some(dec!(1.02))
        );
    }

    #[test]
    fn payment_idempotency_hash_normalizes_and_detects_changes() {
        let method_a = Uuid::nil();
        let method_b = Uuid::from_u128(1);
        let doc_1 = Uuid::from_u128(10);
        let doc_2 = Uuid::from_u128(20);

        let base = payment_idempotency_hash(
            method_a,
            dec!(100),
            &[(doc_1, dec!(40)), (doc_2, dec!(60.00))],
            Some("  cash register 1 "),
            None,
        );
        // Same semantic payload with different formatting/order must match.
        let normalized = payment_idempotency_hash(
            method_a,
            dec!(100.00),
            &[(doc_2, dec!(60)), (doc_1, dec!(40.00))],
            Some("cash register 1"),
            Some("   "),
        );
        assert_eq!(base, normalized);
        assert_eq!(base.len(), 64);

        // `None` (and blank) must match the exact legacy JSON hash written before
        // `reference_number` existed.
        let legacy = sha256_hex(
            &serde_json::json!({
                "allocations": [
                    [doc_1.to_string(), "40.00"],
                    [doc_2.to_string(), "60.00"],
                ],
                "amount": "100.00",
                "note": "cash register 1",
                "payment_method_id": method_a.to_string(),
            })
            .to_string(),
        );
        assert_eq!(base, legacy);

        // Blank notes normalize to None.
        assert_eq!(
            payment_idempotency_hash(method_a, dec!(50.00), &[], None, None),
            payment_idempotency_hash(method_a, dec!(50), &[], Some("   "), None),
        );

        // Changing any field produces a different digest.
        assert_ne!(
            base,
            payment_idempotency_hash(
                method_b,
                dec!(100.00),
                &[(doc_1, dec!(40.00)), (doc_2, dec!(60.00))],
                Some("cash register 1"),
                None,
            )
        );
        assert_ne!(
            base,
            payment_idempotency_hash(
                method_a,
                dec!(100.01),
                &[(doc_1, dec!(40.00)), (doc_2, dec!(60.00))],
                Some("cash register 1"),
                None,
            )
        );
        assert_ne!(
            base,
            payment_idempotency_hash(
                method_a,
                dec!(100.00),
                &[(doc_1, dec!(50.00)), (doc_2, dec!(50.00))],
                Some("cash register 1"),
                None,
            )
        );
        assert_ne!(
            base,
            payment_idempotency_hash(
                method_a,
                dec!(100.00),
                &[(doc_1, dec!(40.00)), (doc_2, dec!(60.00))],
                Some("other note"),
                None,
            )
        );

        // Reference number trims whitespace and distinguishes None vs Some and distinct values.
        let ref_1 = payment_idempotency_hash(
            method_a,
            dec!(100.00),
            &[(doc_1, dec!(40.00)), (doc_2, dec!(60.00))],
            Some("cash register 1"),
            Some("REF-1"),
        );
        let ref_1_padded = payment_idempotency_hash(
            method_a,
            dec!(100.00),
            &[(doc_1, dec!(40.00)), (doc_2, dec!(60.00))],
            Some("cash register 1"),
            Some("  REF-1  "),
        );
        let ref_2 = payment_idempotency_hash(
            method_a,
            dec!(100.00),
            &[(doc_1, dec!(40.00)), (doc_2, dec!(60.00))],
            Some("cash register 1"),
            Some("REF-2"),
        );
        assert_eq!(ref_1, ref_1_padded);
        assert_ne!(base, ref_1);
        assert_ne!(ref_1, ref_2);
    }

    #[test]
    fn credit_refund_idempotency_hash_normalizes_and_detects_changes() {
        let method_a = Uuid::nil();
        let method_b = Uuid::from_u128(2);

        let base = credit_refund_idempotency_hash(method_a, dec!(75), "  overpayment ", None);
        assert_eq!(
            base,
            credit_refund_idempotency_hash(method_a, dec!(75.00), "overpayment", Some("   "))
        );

        // `None` must match the exact legacy hash written before `reference_number` existed.
        let legacy = sha256_hex(
            &serde_json::json!({
                "amount": "75.00",
                "note": "overpayment",
                "payment_method_id": method_a.to_string(),
            })
            .to_string(),
        );
        assert_eq!(base, legacy);

        assert_ne!(
            base,
            credit_refund_idempotency_hash(method_b, dec!(75.00), "overpayment", None)
        );
        assert_ne!(
            base,
            credit_refund_idempotency_hash(method_a, dec!(75.01), "overpayment", None)
        );
        assert_ne!(
            base,
            credit_refund_idempotency_hash(method_a, dec!(75.00), "different reason", None)
        );

        let ref_1 =
            credit_refund_idempotency_hash(method_a, dec!(75.00), "overpayment", Some("REF-1"));
        let ref_1_padded =
            credit_refund_idempotency_hash(method_a, dec!(75.00), "overpayment", Some(" REF-1 "));
        let ref_2 =
            credit_refund_idempotency_hash(method_a, dec!(75.00), "overpayment", Some("REF-2"));
        assert_eq!(ref_1, ref_1_padded);
        assert_ne!(base, ref_1);
        assert_ne!(ref_1, ref_2);
    }
}
