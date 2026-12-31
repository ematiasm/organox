//! Stock-adjustment domain types.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::catalog::model::MovementReason;

/// Why the stock adjustment exists.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, utoipa::ToSchema,
)]
#[sqlx(type_name = "stock_adjustment_reason", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum StockAdjustmentReason {
    Damage,
    Expiration,
    Loss,
    CountCorrection,
}

impl StockAdjustmentReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Damage => "damage",
            Self::Expiration => "expiration",
            Self::Loss => "loss",
            Self::CountCorrection => "count_correction",
        }
    }

    /// Loss-type reasons strictly remove stock; only a physical count may add.
    pub fn allows_direction(self, direction: StockAdjustmentDirection) -> bool {
        match self {
            Self::Damage | Self::Expiration | Self::Loss => {
                direction == StockAdjustmentDirection::Out
            }
            Self::CountCorrection => true,
        }
    }
}

impl fmt::Display for StockAdjustmentReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for StockAdjustmentReason {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "damage" => Ok(Self::Damage),
            "expiration" => Ok(Self::Expiration),
            "loss" => Ok(Self::Loss),
            "count_correction" => Ok(Self::CountCorrection),
            other => Err(format!(
                "unknown stock adjustment reason: {other:?} (valid: damage, expiration, loss, count_correction)"
            )),
        }
    }
}

/// Whether an item adds stock or removes stock.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, utoipa::ToSchema,
)]
#[sqlx(type_name = "stock_adjustment_direction", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum StockAdjustmentDirection {
    In,
    Out,
}

impl StockAdjustmentDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Out => "out",
        }
    }
}

impl fmt::Display for StockAdjustmentDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for StockAdjustmentDirection {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "in" => Ok(Self::In),
            "out" => Ok(Self::Out),
            other => Err(format!(
                "unknown stock adjustment direction: {other:?} (valid: in, out)"
            )),
        }
    }
}

/// The ledger reason a posted item writes.
///
/// Loss-type reasons always remove stock and record `loss`; count corrections
/// record `adjustment` when adding and `adjustment_out` when removing.
pub fn movement_reason_for(
    reason: StockAdjustmentReason,
    direction: StockAdjustmentDirection,
) -> Option<MovementReason> {
    match (reason, direction) {
        (
            StockAdjustmentReason::Damage
            | StockAdjustmentReason::Expiration
            | StockAdjustmentReason::Loss,
            StockAdjustmentDirection::Out,
        ) => Some(MovementReason::Loss),
        (StockAdjustmentReason::CountCorrection, StockAdjustmentDirection::In) => {
            Some(MovementReason::Adjustment)
        }
        (StockAdjustmentReason::CountCorrection, StockAdjustmentDirection::Out) => {
            Some(MovementReason::AdjustmentOut)
        }
        _ => None,
    }
}

/// The mirrored ledger reason a reversal writes for an original item.
pub fn reversal_movement_reason_for(
    reason: StockAdjustmentReason,
    direction: StockAdjustmentDirection,
) -> Option<MovementReason> {
    match (reason, direction) {
        (
            StockAdjustmentReason::Damage
            | StockAdjustmentReason::Expiration
            | StockAdjustmentReason::Loss,
            StockAdjustmentDirection::Out,
        ) => Some(MovementReason::LossReversal),
        (StockAdjustmentReason::CountCorrection, StockAdjustmentDirection::In) => {
            Some(MovementReason::AdjustmentReversal)
        }
        (StockAdjustmentReason::CountCorrection, StockAdjustmentDirection::Out) => {
            Some(MovementReason::AdjustmentOutReversal)
        }
        _ => None,
    }
}

/// Stored adjustment header with reversal metadata and operator attribution.
#[derive(Debug, Clone)]
pub struct StockAdjustment {
    pub id: Uuid,
    pub doc_number: i64,
    pub reason: StockAdjustmentReason,
    pub note: String,
    pub created_by: Uuid,
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
    pub reversed_at: Option<DateTime<Utc>>,
    pub reversed_by: Option<Uuid>,
    pub reversed_by_operator: Option<crate::auth::ActorRef>,
    pub reversal_reason: Option<String>,
}

impl StockAdjustment {
    pub fn is_reversed(&self) -> bool {
        self.reversed_at.is_some()
    }
}

/// One adjustment line joined with its product name, SKU, and unit code.
#[derive(Debug, Clone)]
pub struct StockAdjustmentItem {
    pub id: Uuid,
    pub product_id: Uuid,
    pub product_name: String,
    pub sku: Option<String>,
    pub unit_code: String,
    pub direction: StockAdjustmentDirection,
    pub quantity: Decimal,
    pub unit_cost: Option<Decimal>,
    pub note: Option<String>,
}

impl StockAdjustmentItem {
    /// Rounded line cost using the frozen cost snapshot, floor zero when the
    /// product had no cost at posting time.
    pub fn line_cost(&self) -> Decimal {
        crate::money::round_money(self.quantity * self.unit_cost.unwrap_or(Decimal::ZERO))
    }
}

/// List projection: header fields plus derived item count and total cost.
#[derive(Debug, Clone)]
pub struct StockAdjustmentSummary {
    pub id: Uuid,
    pub doc_number: i64,
    pub reason: StockAdjustmentReason,
    pub note: String,
    pub is_reversed: bool,
    pub item_count: i64,
    pub total_cost: Decimal,
    pub created_by: Uuid,
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
    pub reversed_at: Option<DateTime<Utc>>,
    pub reversed_by: Option<Uuid>,
    pub reversed_by_operator: Option<crate::auth::ActorRef>,
    pub reversal_reason: Option<String>,
}

/// Full document projection with its lines.
#[derive(Debug, Clone)]
pub struct StockAdjustmentDetail {
    pub summary: StockAdjustmentSummary,
    pub items: Vec<StockAdjustmentItem>,
}

/// Result of creating an adjustment, distinguishing fresh (`201`) from replay (`200`).
#[derive(Debug, Clone)]
pub struct CreatedStockAdjustment {
    pub detail: StockAdjustmentDetail,
    pub replayed: bool,
}

impl std::ops::Deref for CreatedStockAdjustment {
    type Target = StockAdjustmentDetail;

    fn deref(&self) -> &Self::Target {
        &self.detail
    }
}

/// Caller-supplied item for creating an adjustment.
#[derive(Debug, Clone)]
pub struct StockAdjustmentItemInput {
    pub product_id: Uuid,
    pub direction: StockAdjustmentDirection,
    pub quantity: Decimal,
    pub note: Option<String>,
}

/// List status filter: active documents or reversed ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StockAdjustmentStatus {
    Active,
    Reversed,
}

impl StockAdjustmentStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Reversed => "reversed",
        }
    }
}

/// Query filter and pagination for `GET /api/v1/stock-adjustments`.
#[derive(Debug, Clone, Default)]
pub struct StockAdjustmentListFilter {
    pub reason: Option<StockAdjustmentReason>,
    pub status: Option<StockAdjustmentStatus>,
    pub product_id: Option<Uuid>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub q: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posting_and_reversal_reasons_map_deterministically() {
        for reason in [
            StockAdjustmentReason::Damage,
            StockAdjustmentReason::Expiration,
            StockAdjustmentReason::Loss,
        ] {
            assert_eq!(
                movement_reason_for(reason, StockAdjustmentDirection::Out),
                Some(MovementReason::Loss)
            );
            assert_eq!(
                reversal_movement_reason_for(reason, StockAdjustmentDirection::Out),
                Some(MovementReason::LossReversal)
            );
            assert_eq!(
                movement_reason_for(reason, StockAdjustmentDirection::In),
                None
            );
            assert_eq!(
                reversal_movement_reason_for(reason, StockAdjustmentDirection::In),
                None
            );
        }

        assert_eq!(
            movement_reason_for(
                StockAdjustmentReason::CountCorrection,
                StockAdjustmentDirection::In
            ),
            Some(MovementReason::Adjustment)
        );
        assert_eq!(
            movement_reason_for(
                StockAdjustmentReason::CountCorrection,
                StockAdjustmentDirection::Out
            ),
            Some(MovementReason::AdjustmentOut)
        );
        assert_eq!(
            reversal_movement_reason_for(
                StockAdjustmentReason::CountCorrection,
                StockAdjustmentDirection::In
            ),
            Some(MovementReason::AdjustmentReversal)
        );
        assert_eq!(
            reversal_movement_reason_for(
                StockAdjustmentReason::CountCorrection,
                StockAdjustmentDirection::Out
            ),
            Some(MovementReason::AdjustmentOutReversal)
        );
    }

    #[test]
    fn loss_reasons_reject_in_direction_while_count_accepts_both() {
        assert!(!StockAdjustmentReason::Damage.allows_direction(StockAdjustmentDirection::In));
        assert!(!StockAdjustmentReason::Expiration.allows_direction(StockAdjustmentDirection::In));
        assert!(!StockAdjustmentReason::Loss.allows_direction(StockAdjustmentDirection::In));
        assert!(
            StockAdjustmentReason::CountCorrection.allows_direction(StockAdjustmentDirection::In)
        );
        assert!(
            StockAdjustmentReason::CountCorrection.allows_direction(StockAdjustmentDirection::Out)
        );
    }

    #[test]
    fn item_line_cost_rounds_frozen_cost_and_defaults_null_cost_to_zero() {
        let item = StockAdjustmentItem {
            id: Uuid::now_v7(),
            product_id: Uuid::now_v7(),
            product_name: "Flour".into(),
            sku: None,
            unit_code: "unit".into(),
            direction: StockAdjustmentDirection::Out,
            quantity: rust_decimal_macros::dec!(2.5),
            unit_cost: Some(rust_decimal_macros::dec!(12.50)),
            note: None,
        };
        assert_eq!(item.line_cost(), rust_decimal_macros::dec!(31.25));

        let free = StockAdjustmentItem {
            unit_cost: None,
            ..item
        };
        assert_eq!(free.line_cost(), Decimal::ZERO);
    }
}
