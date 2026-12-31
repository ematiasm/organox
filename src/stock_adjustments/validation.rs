//! Stock-adjustment input validation and canonical idempotency hashing.

use std::collections::HashSet;

use rust_decimal::Decimal;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::model::{StockAdjustmentDirection, StockAdjustmentItemInput, StockAdjustmentReason};

pub use crate::accounts::MAX_IDEMPOTENCY_KEY_LEN;
pub use crate::text::MAX_NOTE_LEN;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValidationError {
    #[error("a note is required")]
    NoteRequired,

    #[error("the note exceeds {MAX_NOTE_LEN} characters")]
    NoteTooLong,

    #[error("an item note exceeds {MAX_NOTE_LEN} characters")]
    ItemNoteTooLong,

    #[error("a stock adjustment needs at least one item")]
    ItemsRequired,

    #[error("the quantity must be greater than zero")]
    QuantityNotPositive,

    #[error("the quantity has more than 3 decimal places")]
    QuantityPrecision,

    #[error("the quantity exceeds the allowed maximum")]
    QuantityTooLarge,

    #[error("reason {reason} only allows out items")]
    DirectionNotAllowed { reason: StockAdjustmentReason },

    #[error("a product appears twice in the same stock adjustment")]
    DuplicateProduct,

    #[error("an idempotency key cannot be blank")]
    IdempotencyKeyMissing,

    #[error("the idempotency key is longer than {MAX_IDEMPOTENCY_KEY_LEN} characters")]
    IdempotencyKeyTooLong,
}

/// One validated, trimmed item with an already-normalized optional note.
#[derive(Debug, Clone)]
pub struct ValidatedItem {
    pub product_id: Uuid,
    pub direction: StockAdjustmentDirection,
    pub quantity: Decimal,
    pub note: Option<String>,
}

/// Fully validated create request, sorted by `product_id ASC` for deterministic
/// locking, inserts, and idempotency fingerprints.
#[derive(Debug, Clone)]
pub struct NormalizedCreate {
    pub reason: StockAdjustmentReason,
    pub note: String,
    pub items: Vec<ValidatedItem>,
    pub idempotency_key: Option<String>,
}

fn normalize_optional_note(raw: Option<&str>) -> Result<Option<String>, ValidationError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_NOTE_LEN {
        return Err(ValidationError::ItemNoteTooLong);
    }
    Ok(Some(trimmed.to_string()))
}

/// Validate and normalize a create request before touching the database.
pub fn validate_create(
    reason: StockAdjustmentReason,
    note: &str,
    items: &[StockAdjustmentItemInput],
    idempotency_key: Option<&str>,
) -> Result<NormalizedCreate, ValidationError> {
    let note = note.trim();
    if note.is_empty() {
        return Err(ValidationError::NoteRequired);
    }
    if note.chars().count() > MAX_NOTE_LEN {
        return Err(ValidationError::NoteTooLong);
    }

    let idempotency_key =
        crate::accounts::normalize_idempotency_key(idempotency_key).map_err(|err| match err {
            crate::accounts::IdempotencyKeyError::Missing => ValidationError::IdempotencyKeyMissing,
            crate::accounts::IdempotencyKeyError::TooLong => ValidationError::IdempotencyKeyTooLong,
        })?;

    if items.is_empty() {
        return Err(ValidationError::ItemsRequired);
    }

    let mut seen = HashSet::with_capacity(items.len());
    let mut validated = Vec::with_capacity(items.len());
    for item in items {
        if !reason.allows_direction(item.direction) {
            return Err(ValidationError::DirectionNotAllowed { reason });
        }
        if item.quantity <= Decimal::ZERO {
            return Err(ValidationError::QuantityNotPositive);
        }
        if item.quantity.round_dp(3) != item.quantity {
            return Err(ValidationError::QuantityPrecision);
        }
        if item.quantity > crate::money::MAX_QUANTITY {
            return Err(ValidationError::QuantityTooLarge);
        }
        if !seen.insert(item.product_id) {
            return Err(ValidationError::DuplicateProduct);
        }
        validated.push(ValidatedItem {
            product_id: item.product_id,
            direction: item.direction,
            quantity: item.quantity,
            note: normalize_optional_note(item.note.as_deref())?,
        });
    }
    validated.sort_by_key(|item| item.product_id);

    Ok(NormalizedCreate {
        reason,
        note: note.to_string(),
        items: validated,
        idempotency_key: idempotency_key.map(str::to_string),
    })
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

/// Canonical SHA-256 fingerprint of the normalized create payload, stored next
/// to `idempotency_key` so a retry with a different payload is a `409` instead
/// of a silent replay.
pub fn create_payload_hash(
    reason: StockAdjustmentReason,
    note: &str,
    items: &[ValidatedItem],
) -> String {
    let canonical = json!({
        "reason": reason.as_str(),
        "note": note.trim(),
        "items": items
            .iter()
            .map(|item| json!({
                "product_id": item.product_id.to_string(),
                "direction": item.direction.as_str(),
                "quantity": crate::money::format_quantity(item.quantity),
                "note": item.note,
            }))
            .collect::<Vec<_>>(),
    })
    .to_string();
    sha256_hex(&canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn raw(
        product_id: Uuid,
        direction: StockAdjustmentDirection,
        qty: Decimal,
    ) -> StockAdjustmentItemInput {
        StockAdjustmentItemInput {
            product_id,
            direction,
            quantity: qty,
            note: None,
        }
    }

    #[test]
    fn note_is_required_trimmed_and_bounded() {
        let product = Uuid::now_v7();
        let items = [raw(product, StockAdjustmentDirection::Out, dec!(1))];
        assert_eq!(
            validate_create(StockAdjustmentReason::Damage, "   ", &items, None).unwrap_err(),
            ValidationError::NoteRequired
        );
        let normalized =
            validate_create(StockAdjustmentReason::Damage, "  Broken  ", &items, None).unwrap();
        assert_eq!(normalized.note, "Broken");
        let long = "x".repeat(MAX_NOTE_LEN + 1);
        assert_eq!(
            validate_create(StockAdjustmentReason::Damage, &long, &items, None).unwrap_err(),
            ValidationError::NoteTooLong
        );
    }

    #[test]
    fn direction_duplicates_and_quantity_rules_are_enforced() {
        let a = Uuid::now_v7();
        let b = Uuid::now_v7();
        let out = [raw(a, StockAdjustmentDirection::Out, dec!(1))];
        assert!(matches!(
            validate_create(
                StockAdjustmentReason::Loss,
                "x",
                &[raw(a, StockAdjustmentDirection::In, dec!(1))],
                None
            ),
            Err(ValidationError::DirectionNotAllowed { .. })
        ));
        assert_eq!(
            validate_create(
                StockAdjustmentReason::Damage,
                "x",
                &[
                    raw(a, StockAdjustmentDirection::Out, dec!(1)),
                    raw(a, StockAdjustmentDirection::Out, dec!(2))
                ],
                None
            )
            .unwrap_err(),
            ValidationError::DuplicateProduct
        );
        assert_eq!(
            validate_create(
                StockAdjustmentReason::Damage,
                "x",
                &[raw(a, StockAdjustmentDirection::Out, dec!(0))],
                None
            )
            .unwrap_err(),
            ValidationError::QuantityNotPositive
        );
        assert_eq!(
            validate_create(
                StockAdjustmentReason::Damage,
                "x",
                &[raw(a, StockAdjustmentDirection::Out, dec!(1.2345))],
                None
            )
            .unwrap_err(),
            ValidationError::QuantityPrecision
        );
        let sorted = validate_create(
            StockAdjustmentReason::Damage,
            "x",
            &[
                raw(b, StockAdjustmentDirection::Out, dec!(1)),
                raw(a, StockAdjustmentDirection::Out, dec!(2)),
            ],
            None,
        )
        .unwrap();
        assert_eq!(sorted.items[0].product_id, a);
        assert_eq!(sorted.items[1].product_id, b);
        assert!(validate_create(StockAdjustmentReason::Damage, "x", &out, None).is_ok());
    }

    #[test]
    fn idempotency_hash_is_stable_across_equivalent_payloads() {
        let a = Uuid::now_v7();
        let b = Uuid::now_v7();
        let one = validate_create(
            StockAdjustmentReason::CountCorrection,
            "  Count  ",
            &[
                raw(a, StockAdjustmentDirection::In, dec!(1.0)),
                raw(b, StockAdjustmentDirection::Out, dec!(2.500)),
            ],
            None,
        )
        .unwrap();
        let two = validate_create(
            StockAdjustmentReason::CountCorrection,
            "Count",
            &[
                raw(b, StockAdjustmentDirection::Out, dec!(2.5)),
                raw(a, StockAdjustmentDirection::In, dec!(1.000)),
            ],
            None,
        )
        .unwrap();
        let h1 = create_payload_hash(one.reason, &one.note, &one.items);
        let h2 = create_payload_hash(two.reason, &two.note, &two.items);
        assert_eq!(h1, h2);

        let changed = validate_create(
            StockAdjustmentReason::CountCorrection,
            "Count",
            &[raw(a, StockAdjustmentDirection::In, dec!(2))],
            None,
        )
        .unwrap();
        let h3 = create_payload_hash(changed.reason, &changed.note, &changed.items);
        assert_ne!(h1, h3);
    }
}
