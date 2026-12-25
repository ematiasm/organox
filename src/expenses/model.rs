use chrono::{DateTime, Utc};
use uuid::Uuid;

/// A row of the `expense_categories` catalog.
#[derive(Debug, Clone)]
pub struct ExpenseCategory {
    pub id: Uuid,
    pub name: String,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
