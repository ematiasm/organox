//! Authentication domain types.
//!
//! Layer rule: `PasswordHash` and `Role` are constructed only through validated
//! paths (`PasswordHash::from_phc`, `Role` comes from the DB), and external
//! serialization uses explicit DTOs, never these structs.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Already verified password hash in PHC format (argon2id).
///
/// A deliberate newtype: it cannot be constructed from an arbitrary `String`,
/// only from the hasher output or a DB value already satisfying the
/// `CHECK (password_hash LIKE '$argon2%')` constraint.
#[derive(Clone)]
pub struct PasswordHash(String);

impl PasswordHash {
    pub(crate) fn from_phc(phc: String) -> Self {
        debug_assert!(phc.starts_with("$argon2"), "invalid PHC: {phc}");
        Self(phc)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Never logged or serialized. `Debug` is deliberately redacted.
impl fmt::Debug for PasswordHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PasswordHash(<redacted>)")
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, utoipa::ToSchema,
)]
#[sqlx(type_name = "user_role", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Owner,
    Manager,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Manager => "manager",
        }
    }

    /// The ONLY point of role-based authorization.
    ///
    /// Today, with two roles and no permissions crossing roles, this is a
    /// boolean `match`. When the case "warehouse staff add stock but cannot
    /// see prices" arises, add `permissions`/`role_permissions` and change ONLY
    /// the body of this function (and the other rules): handlers remain untouched.
    pub fn can_manage_users(self) -> bool {
        matches!(self, Role::Owner)
    }

    /// General store settings (`timezone`, default `locale`) are owner-only.
    pub fn can_manage_settings(self) -> bool {
        matches!(self, Role::Owner)
    }

    /// Business profile (identity, contact and bank data) is owner-only to
    /// read and write: bank details never reach manager accounts.
    pub fn can_manage_business_profile(self) -> bool {
        matches!(self, Role::Owner)
    }

    /// Global double-entry trial balance exposes store-wide revenue, purchase,
    /// expense, and balance aggregates and is owner-only.
    pub fn can_view_trial_balance(self) -> bool {
        matches!(self, Role::Owner)
    }

    /// Expense categories are an owner-managed catalog: managers pick from
    /// them but cannot create, edit, or deactivate them.
    pub fn can_manage_expense_categories(self) -> bool {
        matches!(self, Role::Owner)
    }

    /// Voiding an expense reverses its accrual and is owner-only.
    pub fn can_void_expenses(self) -> bool {
        matches!(self, Role::Owner)
    }

    /// The consolidated outflows summary exposes store-wide totals and is
    /// owner-only.
    pub fn can_view_expenses_summary(self) -> bool {
        matches!(self, Role::Owner)
    }

    /// Payroll profiles, employee salaries, and payroll operations are
    /// owner-only confidential data.
    pub fn can_manage_payroll(self) -> bool {
        matches!(self, Role::Owner)
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Role {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "owner" => Ok(Role::Owner),
            "manager" => Ok(Role::Manager),
            other => Err(format!(
                "unknown role: {other:?} (valid roles: owner, manager)"
            )),
        }
    }
}

/// Public, non-sensitive attribution for an operator on business documents.
///
/// Intentionally omits login credentials (`username`, `email`) and `role` so
/// operational endpoints can never leak PII or auth metadata by type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct ActorRef {
    pub id: Uuid,
    pub display_name: String,
}

impl ActorRef {
    /// Construct an `ActorRef` from nullable `LEFT JOIN users` columns.
    pub fn from_optional(id: Option<Uuid>, display_name: Option<String>) -> Option<Self> {
        id.zip(display_name)
            .map(|(id, display_name)| Self { id, display_name })
    }
}

/// User as stored in the database. Never serialized directly to HTTP.
#[derive(Debug, Clone)]
pub struct User {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub email: Option<String>,
    pub role: Role,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl User {
    pub fn can_manage_users(&self) -> bool {
        self.role.can_manage_users()
    }

    pub fn can_manage_settings(&self) -> bool {
        self.role.can_manage_settings()
    }

    pub fn can_manage_business_profile(&self) -> bool {
        self.role.can_manage_business_profile()
    }

    pub fn can_view_trial_balance(&self) -> bool {
        self.role.can_view_trial_balance()
    }

    pub fn can_manage_expense_categories(&self) -> bool {
        self.role.can_manage_expense_categories()
    }

    pub fn can_void_expenses(&self) -> bool {
        self.role.can_void_expenses()
    }

    pub fn can_view_expenses_summary(&self) -> bool {
        self.role.can_view_expenses_summary()
    }

    pub fn can_manage_payroll(&self) -> bool {
        self.role.can_manage_payroll()
    }
}

/// Session lifetime. Sliding: each valid request extends it.
pub const SESSION_TTL: Duration = Duration::from_secs(60 * 60 * 24 * 7); // 7 days

/// Absolute maximum lifetime from creation, even if used every day.
/// Without this cap, a stolen cookie remains valid forever if the attacker
/// uses it frequently.
pub const SESSION_MAX_LIFETIME: Duration = Duration::from_secs(60 * 60 * 24 * 30); // 30 days

/// Minimum extension required before sliding a session forward in Postgres and
/// re-emitting the `session` cookie. Avoids a DB UPDATE and `Set-Cookie` churn
/// on every request while keeping the browser cookie aligned with the server.
pub const SESSION_REFRESH_INTERVAL: Duration = Duration::from_secs(60 * 60); // 1 hour

/// Active session as seen from an already authenticated request.
#[derive(Debug, Clone)]
pub struct Session {
    pub user_id: Uuid,
    pub expires_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::Role;

    #[test]
    fn expense_capabilities_are_owner_only() {
        assert!(Role::Owner.can_manage_expense_categories());
        assert!(Role::Owner.can_void_expenses());
        assert!(Role::Owner.can_view_expenses_summary());

        assert!(!Role::Manager.can_manage_expense_categories());
        assert!(!Role::Manager.can_void_expenses());
        assert!(!Role::Manager.can_view_expenses_summary());
    }

    #[test]
    fn payroll_capability_is_owner_only() {
        assert!(Role::Owner.can_manage_payroll());
        assert!(!Role::Manager.can_manage_payroll());
    }
}
