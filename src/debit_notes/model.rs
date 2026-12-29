//! Domain types for append-only debit notes.
//!
//! A debit note is the immutable record of a price update on an unpaid sale:
//! the sale itself never changes. The note freezes its lines and total exactly
//! like a credit note, and the ledger entry linked to it carries the money
//! movement.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::ActorRef;

pub const MAX_IDEMPOTENCY_KEY_LEN: usize = crate::accounts::MAX_IDEMPOTENCY_KEY_LEN;
pub const MAX_NOTE_LEN: usize = crate::text::MAX_NOTE_LEN;

/// Where the price update was triggered from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DebitNoteTriggerSource {
    Receipt,
    ManualCustomer,
    ManualBatch,
}

impl DebitNoteTriggerSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Receipt => "receipt",
            Self::ManualCustomer => "manual_customer",
            Self::ManualBatch => "manual_batch",
        }
    }
}

impl fmt::Display for DebitNoteTriggerSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DebitNoteTriggerSource {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "receipt" => Ok(Self::Receipt),
            "manual_customer" => Ok(Self::ManualCustomer),
            "manual_batch" => Ok(Self::ManualBatch),
            other => Err(format!("unknown debit note trigger source {other:?}")),
        }
    }
}

/// Stored debit note header.
#[derive(Debug, Clone)]
pub struct DebitNote {
    pub id: Uuid,
    pub doc_number: i64,
    pub sale_id: Uuid,
    pub sale_doc_number: Option<i64>,
    pub customer_id: Uuid,
    pub customer_name: String,
    pub customer_tax_id: Option<String>,
    pub total: Decimal,
    pub unpaid_ratio: Decimal,
    pub baseline_basket_total: Decimal,
    pub new_basket_total: Decimal,
    pub trigger_source: DebitNoteTriggerSource,
    pub note: Option<String>,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
    pub is_reversed: bool,
    pub reversal_entry_id: Option<Uuid>,
    pub reversed_at: Option<DateTime<Utc>>,
    pub reversal_reason: Option<String>,
    pub operator: Option<ActorRef>,
}

/// One frozen price-update line of a debit note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebitNoteItem {
    pub id: Uuid,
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

/// A debit note with its frozen lines.
#[derive(Debug, Clone)]
pub struct DebitNoteDetail {
    pub note: DebitNote,
    pub items: Vec<DebitNoteItem>,
}
