//! Payments use cases: validation, then the repository.
//!
//! The rules live here rather than in the handlers so the HTTP layer stays a
//! translator, and so the sale completion (which is not an HTTP request) can
//! reuse the same validation.

use rust_decimal::Decimal;
use uuid::Uuid;

use super::model::{PaymentMethod, WalletMovement, WalletMovementKind, WalletWithBalance};
use super::operational_reads::{
    self, OperationalPaymentDetail, OperationalPaymentsFilter, OperationalPaymentsPage,
};
use super::repository::{self, RepoError};
use super::reversals::{self, PaymentReversalError};
use crate::accounts::{IdempotencyKeyError, MAX_IDEMPOTENCY_KEY_LEN, normalize_idempotency_key};
use crate::ledger::normalize_reversal_reason;
use crate::money::MAX_AMOUNT;

/// Long enough for "Cuenta corriente Banco Nación", short enough that it still
/// fits a row in a settings table. The DB only rejects blanks, so this bound is
/// the app's business.
const MAX_NAME_LEN: usize = 60;

#[derive(Debug, thiserror::Error)]
pub enum PaymentsError {
    #[error("wallet not found")]
    WalletNotFound,

    #[error("the wallet is deactivated and cannot receive manual movements")]
    WalletInactive,

    #[error("payment method not found")]
    MethodNotFound,

    #[error("operational payment not found")]
    PaymentNotFound,

    #[error("the name is already in use")]
    NameTaken,

    #[error("the counterparty account is busy, retry")]
    AccountBusy,

    #[error("only owners can reverse employee payments")]
    PayrollAccessRequired,

    #[error("{0}")]
    PaymentNotReversible(&'static str),

    #[error("this payment has already been reversed")]
    AlreadyReversed,

    #[error("this idempotency key was already used with a different reversal payload")]
    IdempotencyConflict,

    #[error(
        "cannot reverse payment because its credit has an active credit refund; reverse the credit refund first"
    )]
    DownstreamCreditRefundActive,

    #[error(
        "cannot reverse payment because its tender funded an active return refund; reverse the return first"
    )]
    ActiveReturnRefundConflict,

    #[error("{0}")]
    Validation(String),

    #[error("internal: {0}")]
    Internal(RepoError),
}

impl From<RepoError> for PaymentsError {
    /// Domain-relevant repository failures keep their identity so the handler
    /// can answer 404 or 409 instead of a blanket 500.
    fn from(err: RepoError) -> Self {
        match err {
            RepoError::WalletNotFound => PaymentsError::WalletNotFound,
            RepoError::WalletInactive => PaymentsError::WalletInactive,
            RepoError::MethodNotFound => PaymentsError::MethodNotFound,
            RepoError::NameTaken => PaymentsError::NameTaken,
            RepoError::InvalidPaymentData(_) | RepoError::Database(_) => {
                PaymentsError::Internal(err)
            }
        }
    }
}

impl From<PaymentReversalError> for PaymentsError {
    fn from(err: PaymentReversalError) -> Self {
        match err {
            PaymentReversalError::PaymentNotFound => PaymentsError::PaymentNotFound,
            PaymentReversalError::PaymentNotReversible(msg) => {
                PaymentsError::PaymentNotReversible(msg)
            }
            PaymentReversalError::AccountBusy => PaymentsError::AccountBusy,
            PaymentReversalError::PayrollAccessRequired => PaymentsError::PayrollAccessRequired,
            PaymentReversalError::AlreadyReversed => PaymentsError::AlreadyReversed,
            PaymentReversalError::IdempotencyConflict => PaymentsError::IdempotencyConflict,
            PaymentReversalError::DownstreamCreditRefundActive => {
                PaymentsError::DownstreamCreditRefundActive
            }
            PaymentReversalError::ActiveReturnRefundConflict => {
                PaymentsError::ActiveReturnRefundConflict
            }
            PaymentReversalError::Internal(repo) => PaymentsError::Internal(repo),
        }
    }
}

pub struct CreateWalletInput {
    pub name: String,
}

pub struct UpdateWalletInput {
    pub name: Option<String>,
    pub is_active: Option<bool>,
}

pub struct CreateMethodInput {
    pub name: String,
    pub wallet_id: Uuid,
}

pub struct UpdateMethodInput {
    pub name: Option<String>,
    pub wallet_id: Option<Uuid>,
    pub is_active: Option<bool>,
}

pub struct ManualMovementInput {
    pub kind: WalletMovementKind,
    pub amount: Decimal,
    pub note: Option<String>,
    pub actor_id: Uuid,
}

pub struct ReversePaymentInput {
    pub reason: String,
    pub idempotency_key: Option<String>,
    pub actor_id: Uuid,
    pub can_manage_payroll: bool,
}

fn clean_name(raw: &str) -> Result<String, PaymentsError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(PaymentsError::Validation(
            "the name must not be blank".to_string(),
        ));
    }
    if name.chars().count() > MAX_NAME_LEN {
        return Err(PaymentsError::Validation(format!(
            "the name must be at most {MAX_NAME_LEN} characters"
        )));
    }
    Ok(name.to_string())
}

pub async fn create_wallet(
    pool: &sqlx::PgPool,
    input: CreateWalletInput,
) -> Result<Uuid, PaymentsError> {
    let name = clean_name(&input.name)?;
    Ok(repository::create_wallet(pool, &name).await?)
}

pub async fn update_wallet(
    pool: &sqlx::PgPool,
    id: Uuid,
    input: UpdateWalletInput,
) -> Result<(), PaymentsError> {
    let name = input.name.map(|raw| clean_name(&raw)).transpose()?;
    repository::update_wallet(
        pool,
        id,
        repository::WalletUpdate {
            name: name.as_deref(),
            is_active: input.is_active,
        },
    )
    .await?;
    Ok(())
}

pub async fn list_wallets(
    pool: &sqlx::PgPool,
    include_inactive: bool,
) -> Result<Vec<WalletWithBalance>, PaymentsError> {
    Ok(repository::list_wallets(pool, include_inactive).await?)
}

pub async fn get_wallet(pool: &sqlx::PgPool, id: Uuid) -> Result<WalletWithBalance, PaymentsError> {
    Ok(repository::get_wallet(pool, id).await?)
}

pub async fn create_method(
    pool: &sqlx::PgPool,
    input: CreateMethodInput,
) -> Result<Uuid, PaymentsError> {
    let name = clean_name(&input.name)?;
    Ok(repository::create_method(
        pool,
        repository::NewMethod {
            name: &name,
            wallet_id: input.wallet_id,
        },
    )
    .await?)
}

pub async fn update_method(
    pool: &sqlx::PgPool,
    id: Uuid,
    input: UpdateMethodInput,
) -> Result<(), PaymentsError> {
    let name = input.name.map(|raw| clean_name(&raw)).transpose()?;
    repository::update_method(
        pool,
        id,
        repository::MethodUpdate {
            name: name.as_deref(),
            wallet_id: input.wallet_id,
            is_active: input.is_active,
        },
    )
    .await?;
    Ok(())
}

pub async fn list_methods(
    pool: &sqlx::PgPool,
    include_inactive: bool,
) -> Result<Vec<PaymentMethod>, PaymentsError> {
    Ok(repository::list_methods(pool, include_inactive).await?)
}

pub async fn list_movements(
    pool: &sqlx::PgPool,
    wallet_id: Uuid,
    limit: i64,
    before_id: Option<Uuid>,
) -> Result<Vec<WalletMovement>, PaymentsError> {
    list_movements_for_viewer(pool, wallet_id, limit, before_id, false).await
}

/// List wallet movements for a viewer with payroll visibility derived from
/// `can_manage_payroll`.
pub async fn list_movements_for_viewer(
    pool: &sqlx::PgPool,
    wallet_id: Uuid,
    limit: i64,
    before_id: Option<Uuid>,
    can_manage_payroll: bool,
) -> Result<Vec<WalletMovement>, PaymentsError> {
    // Proving the wallet exists first turns a typo in the id into a 404 instead
    // of an empty list that looks like "no movements yet". A primary-key probe
    // costs one index lookup instead of summing the whole ledger via get_wallet.
    let limit = limit.clamp(1, 200);
    if !repository::wallet_exists(pool, wallet_id).await? {
        return Err(PaymentsError::WalletNotFound);
    }
    Ok(repository::list_movements(pool, wallet_id, limit, before_id, can_manage_payroll).await?)
}

pub async fn list_operational_payments(
    pool: &sqlx::PgPool,
    filter: &OperationalPaymentsFilter,
    can_manage_payroll: bool,
) -> Result<OperationalPaymentsPage, PaymentsError> {
    Ok(operational_reads::list_operational_payments(pool, filter, can_manage_payroll).await?)
}

pub async fn get_operational_payment(
    pool: &sqlx::PgPool,
    id: Uuid,
    can_manage_payroll: bool,
) -> Result<OperationalPaymentDetail, PaymentsError> {
    operational_reads::get_operational_payment(pool, id, can_manage_payroll)
        .await?
        .ok_or(PaymentsError::PaymentNotFound)
}

/// Reverse a standalone operational account payment via an auditable
/// contra-entry after validating the operator reason and optional idempotency
/// key.
pub async fn reverse_operational_payment(
    pool: &sqlx::PgPool,
    id: Uuid,
    input: ReversePaymentInput,
) -> Result<OperationalPaymentDetail, PaymentsError> {
    reversals::ensure_payment_reversal_allowed(pool, id, input.can_manage_payroll).await?;
    let reason = normalize_reversal_reason(&input.reason)
        .map_err(|err| PaymentsError::Validation(err.to_string()))?;
    let idempotency_key =
        normalize_idempotency_key(input.idempotency_key.as_deref()).map_err(|err| match err {
            IdempotencyKeyError::Missing => {
                PaymentsError::Validation("an idempotency key cannot be blank".to_string())
            }
            IdempotencyKeyError::TooLong => PaymentsError::Validation(format!(
                "the idempotency key exceeds {MAX_IDEMPOTENCY_KEY_LEN} characters"
            )),
        })?;

    Ok(reversals::reverse_operational_payment(
        pool,
        id,
        &reason,
        idempotency_key,
        input.actor_id,
        input.can_manage_payroll,
    )
    .await?)
}

/// Record money moving by hand as an adjustment for a mistake.
///
/// Expenses, sale payments, and every other system-owned kind are rejected
/// here on purpose. An expense is recorded in the Expenses module; a
/// `sale_payment` enters the ledger
/// only by charging a sale, which is the only path that also deducts stock and
/// freezes a total. `account_payment` and `account_payment_refund` are rejected
/// for the same reason: each is written only by the account endpoint that also
/// records its ledger counterpart, never letting the wallet and the debt ledger
/// disagree.
pub async fn record_manual_movement(
    pool: &sqlx::PgPool,
    wallet_id: Uuid,
    input: ManualMovementInput,
) -> Result<Uuid, PaymentsError> {
    if let Some(reason) = input.kind.manual_entry_rejection() {
        return Err(PaymentsError::Validation(reason.to_string()));
    }

    if input.amount <= Decimal::ZERO {
        return Err(PaymentsError::Validation(
            "the amount must be greater than zero".to_string(),
        ));
    }

    // Rejected, not silently rounded: asking for 10.005 and storing 10.00 would
    // change the request without saying so. Same rule the catalog applies to
    // prices.
    if input.amount.round_dp(2) != input.amount {
        return Err(PaymentsError::Validation(
            "the amount has more than 2 decimal places".to_string(),
        ));
    }
    let amount = input.amount;

    if amount > MAX_AMOUNT {
        return Err(PaymentsError::Validation(format!(
            "the amount must be at most {}",
            MAX_AMOUNT
        )));
    }

    let note = input
        .note
        .map(|note| note.trim().to_string())
        .filter(|note| !note.is_empty());

    Ok(repository::insert_manual_movement(
        pool,
        repository::NewManualWalletMovement {
            wallet_id,
            kind: input.kind,
            amount,
            note: note.as_deref(),
            created_by: input.actor_id,
        },
    )
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn a_blank_name_is_rejected() {
        assert!(clean_name("   ").is_err());
    }

    #[test]
    fn a_name_is_trimmed() {
        assert_eq!(clean_name("  Caja  ").unwrap(), "Caja");
    }

    #[test]
    fn an_overlong_name_is_rejected() {
        assert!(clean_name(&"x".repeat(MAX_NAME_LEN + 1)).is_err());
    }

    #[test]
    fn the_largest_amount_the_column_holds_is_accepted() {
        assert!(dec!(999999999999.99) <= MAX_AMOUNT);
    }

    #[test]
    fn an_amount_beyond_the_column_is_rejected() {
        assert!(dec!(1000000000000.00) > MAX_AMOUNT);
    }
}
