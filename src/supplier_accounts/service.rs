//! Supplier account use cases: payments, credit refunds, account statements,
//! logs, and payables aging reports.
//!
//! Mirrors [`crate::customer_accounts::service`]: one transaction, one lock
//! order — the supplier advisory lock (`seed = 1`) first, replay lookup under
//! that lock before anything is written, then method validation, wallet
//! movement, and ledger entry. A rejection anywhere rolls the whole transaction
//! back.

use rust_decimal::Decimal;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::accounts::{AmountError, IdempotencyKeyError, LIST_MAX_LIMIT, STATEMENT_MAX_LIMIT};
use crate::payments::model::WalletMovementKind;
use crate::payments::repository as wallets;
use crate::supplier_accounts::model::{
    PayablesSummary, StatementOrder, SupplierAccountPosition, SupplierAccountStatement,
    SupplierAccountStatementEntry, SupplierPaymentLogItem,
};
use crate::supplier_accounts::repository::{self, RepoError};

/// Longest accepted idempotency key, in characters after trimming. Re-exported
/// from [`crate::accounts`], which both account ledgers share.
pub use crate::accounts::MAX_IDEMPOTENCY_KEY_LEN;

#[derive(Debug, thiserror::Error)]
pub enum SupplierAccountError {
    #[error("the payment method is unknown or inactive")]
    MethodUnavailable,

    #[error("supplier not found")]
    SupplierNotFound,

    #[error("purchase not found")]
    PurchaseNotFound,

    #[error("the supplier account is busy, retry")]
    SupplierBusy,

    #[error("that document is already recorded in the ledger")]
    AlreadyRecorded,

    #[error("this idempotency key was already used with a different request payload")]
    IdempotencyConflict,

    #[error("the amount must be at most {max}")]
    AmountTooLarge { max: Decimal },

    #[error("a credit refund needs a reason")]
    RefundNoteRequired,

    #[error("an idempotency key cannot be blank")]
    IdempotencyKeyMissing,

    #[error("the idempotency key exceeds {MAX_IDEMPOTENCY_KEY_LEN} characters")]
    IdempotencyKeyTooLong,

    /// Typed rejections from the payables ledger with actionable messages.
    #[error("{0}")]
    Validation(RepoError),

    #[error("internal: {0}")]
    Internal(RepoError),
}

impl From<RepoError> for SupplierAccountError {
    fn from(err: RepoError) -> Self {
        match err {
            RepoError::SupplierNotFound => SupplierAccountError::SupplierNotFound,
            RepoError::PurchaseNotFound => SupplierAccountError::PurchaseNotFound,
            RepoError::SupplierBusy => SupplierAccountError::SupplierBusy,
            RepoError::AlreadyRecorded => SupplierAccountError::AlreadyRecorded,
            RepoError::IdempotencyConflict => SupplierAccountError::IdempotencyConflict,
            RepoError::AmountTooLarge { max } => SupplierAccountError::AmountTooLarge { max },
            RepoError::NonPositiveAmount
            | RepoError::TooManyDecimals { .. }
            | RepoError::PurchaseOfAnotherSupplier
            | RepoError::PurchaseNotChargeable
            | RepoError::OutstandingExceeded { .. }
            | RepoError::PaymentOverAllocated { .. }
            | RepoError::DuplicateAllocation { .. }
            | RepoError::MovementOfAnotherSupplier
            | RepoError::CreditRefundExceedsCredit { .. } => SupplierAccountError::Validation(err),
            other => SupplierAccountError::Internal(other),
        }
    }
}

impl From<sqlx::Error> for SupplierAccountError {
    fn from(err: sqlx::Error) -> Self {
        SupplierAccountError::Internal(RepoError::Database(err))
    }
}

impl From<wallets::RepoError> for SupplierAccountError {
    fn from(err: wallets::RepoError) -> Self {
        match err {
            wallets::RepoError::Database(err) => {
                SupplierAccountError::Internal(RepoError::Database(err))
            }
            other => SupplierAccountError::Internal(RepoError::Database(sqlx::Error::Protocol(
                format!("payments repository: {other}"),
            ))),
        }
    }
}

/// Boundary money validation in precedence order: sign, precision,
/// magnitude. The rule lives in [`crate::accounts`]; only the mapping onto
/// this endpoint's error type is here, so every message and status stays
/// exactly what it was.
fn validate_amount(amount: Decimal) -> Result<(), SupplierAccountError> {
    crate::accounts::validate_amount(amount).map_err(|err| match err {
        AmountError::NonPositive => SupplierAccountError::Validation(RepoError::NonPositiveAmount),
        AmountError::TooManyDecimals { amount } => {
            SupplierAccountError::Validation(RepoError::TooManyDecimals { amount })
        }
        AmountError::TooLarge { max } => SupplierAccountError::AmountTooLarge { max },
    })
}

// --- Supplier payments --------------------------------------------------

/// One payment against a supplier's account. The explicit allocations are the
/// operator's; whatever they leave over is allocated oldest-first across the
/// open purchases inside the same transaction, and only the remainder after
/// that pass becomes unapplied advance credit.
pub struct RecordPaymentInput<'a> {
    pub payment_method_id: Uuid,
    pub amount: Decimal,
    pub allocations: &'a [(Uuid, Decimal)],
    pub idempotency_key: Option<&'a str>,
    pub note: Option<&'a str>,
    pub actor: Uuid,
}

/// The recorded (or replayed) supplier payment together with the account
/// position and remaining outstanding balance on each allocated purchase.
pub struct RecordedPayment {
    pub entry_id: Uuid,
    pub wallet_movement_id: Uuid,
    pub balance: Decimal,
    pub available_credit: Decimal,
    /// Each allocated purchase and its outstanding payable after this payment.
    pub allocations: Vec<(Uuid, Decimal)>,
    pub replayed: bool,
}

/// The balance, the usable credit and what each allocated purchase still
/// owes, read inside the transaction that answered the request. Only the two
/// balances are needed here — the response never carries what the other
/// purchases owe — so the lightweight read serves it instead of the full
/// position scan.
async fn position_with_outstanding(
    conn: &mut PgConnection,
    supplier_id: Uuid,
    purchase_ids: impl Iterator<Item = Uuid>,
) -> Result<(Decimal, Decimal, Vec<(Uuid, Decimal)>), RepoError> {
    let balances = repository::account_balances_in(conn, supplier_id).await?;
    let mut outstanding = Vec::new();
    for purchase_id in purchase_ids {
        let owed = repository::outstanding_for_purchase_in(conn, purchase_id).await?;
        outstanding.push((purchase_id, owed));
    }
    Ok((balances.balance, balances.available_credit, outstanding))
}

/// Validate and trim an optional idempotency key, matching `credit_notes`,
/// `purchase_returns`, and `customer_accounts`: whitespace is not an identity,
/// blank strings are rejected with `422`, and the 100-character cap counts
/// trimmed characters. The rule lives in [`crate::accounts`]; only the
/// mapping onto this endpoint's error type is here.
pub fn normalize_idempotency_key(raw: Option<&str>) -> Result<Option<&str>, SupplierAccountError> {
    crate::accounts::normalize_idempotency_key(raw).map_err(|err| match err {
        IdempotencyKeyError::Missing => SupplierAccountError::IdempotencyKeyMissing,
        IdempotencyKeyError::TooLong => SupplierAccountError::IdempotencyKeyTooLong,
    })
}

/// Pay money against a supplier's account (`supplier_account_payment` wallet
/// outflow + `payment` ledger entry + allocations: explicit first, then the
/// oldest open purchases) in one transaction.
pub async fn record_payment(
    pool: &PgPool,
    supplier_id: Uuid,
    input: RecordPaymentInput<'_>,
) -> Result<RecordedPayment, SupplierAccountError> {
    let idempotency_key = normalize_idempotency_key(input.idempotency_key)?;
    validate_amount(input.amount)?;
    let idempotency_hash = idempotency_key.map(|_| {
        crate::money::payment_idempotency_hash(
            input.payment_method_id,
            input.amount,
            input.allocations,
            input.note,
        )
    });

    let mut tx = pool.begin().await?;
    let lock = repository::lock_supplier(&mut tx, supplier_id).await?;

    if let Some(key) = idempotency_key
        && let Some(existing) = repository::payment_by_key_in(&mut tx, supplier_id, key).await?
    {
        if existing.idempotency_hash.as_deref() != idempotency_hash.as_deref() {
            return Err(SupplierAccountError::IdempotencyConflict);
        }
        let (balance, available_credit, allocations) =
            position_with_outstanding(&mut tx, supplier_id, existing.purchase_ids.iter().copied())
                .await?;
        tx.commit().await?;

        return Ok(RecordedPayment {
            entry_id: existing.entry_id,
            wallet_movement_id: existing.wallet_movement_id,
            balance,
            available_credit,
            allocations,
            replayed: true,
        });
    }

    let method = wallets::find_method(&mut *tx, input.payment_method_id)
        .await?
        .ok_or(SupplierAccountError::MethodUnavailable)?;
    if !method.is_active || !method.wallet_is_active {
        return Err(SupplierAccountError::MethodUnavailable);
    }

    let movement_id = wallets::insert_movement(
        &mut *tx,
        wallets::NewWalletMovement {
            wallet_id: method.wallet_id,
            kind: WalletMovementKind::SupplierAccountPayment,
            amount: input.amount,
            sale_id: None,
            purchase_id: None,
            payment_method_id: Some(method.id),
            credit_note_id: None,
            purchase_return_id: None,
            customer_id: None,
            supplier_id: Some(supplier_id),
            note: input.note,
            created_by: Some(input.actor),
        },
    )
    .await?;

    let recorded = repository::record_payment(
        &mut tx,
        &lock,
        repository::NewSupplierPayment {
            wallet_movement_id: movement_id,
            amount: input.amount,
            allocations: input.allocations,
            idempotency_key,
            idempotency_hash: idempotency_hash.as_deref(),
            note: input.note,
            created_by: input.actor,
        },
    )
    .await?;

    let (balance, available_credit, allocations) = position_with_outstanding(
        &mut tx,
        supplier_id,
        recorded.allocated_purchase_ids.iter().copied(),
    )
    .await?;

    tx.commit().await?;

    Ok(RecordedPayment {
        entry_id: recorded.entry_id,
        wallet_movement_id: movement_id,
        balance,
        available_credit,
        allocations,
        // A replay was answered above, before anything was written; a
        // payment that reached the repository is always fresh.
        replayed: false,
    })
}

// --- Credit refunds -----------------------------------------------------

pub struct RefundCreditInput<'a> {
    pub payment_method_id: Uuid,
    pub amount: Decimal,
    pub note: &'a str,
    pub idempotency_key: Option<&'a str>,
    pub actor: Uuid,
}

pub struct RefundedCredit {
    pub entry_id: Uuid,
    pub wallet_movement_id: Uuid,
    pub balance: Decimal,
    pub available_credit: Decimal,
    pub replayed: bool,
}

/// Receive refunded advance credit back from a supplier through a
/// `supplier_account_refund` wallet inflow and a `credit_refund` ledger entry,
/// in one transaction.
pub async fn refund_credit(
    pool: &PgPool,
    supplier_id: Uuid,
    input: RefundCreditInput<'_>,
) -> Result<RefundedCredit, SupplierAccountError> {
    let idempotency_key = normalize_idempotency_key(input.idempotency_key)?;
    validate_amount(input.amount)?;
    let note = input.note.trim();
    if note.is_empty() {
        return Err(SupplierAccountError::RefundNoteRequired);
    }
    let idempotency_hash = idempotency_key.map(|_| {
        crate::money::credit_refund_idempotency_hash(input.payment_method_id, input.amount, note)
    });

    let mut tx = pool.begin().await?;
    let lock = repository::lock_supplier(&mut tx, supplier_id).await?;

    if let Some(key) = idempotency_key
        && let Some(existing) =
            repository::credit_refund_by_key_in(&mut tx, supplier_id, key).await?
    {
        if existing.idempotency_hash.as_deref() != idempotency_hash.as_deref() {
            return Err(SupplierAccountError::IdempotencyConflict);
        }
        let balances = repository::account_balances_in(&mut tx, supplier_id).await?;
        tx.commit().await?;
        return Ok(RefundedCredit {
            entry_id: existing.entry_id,
            wallet_movement_id: existing.wallet_movement_id,
            balance: balances.balance,
            available_credit: balances.available_credit,
            replayed: true,
        });
    }

    let method = wallets::find_method(&mut *tx, input.payment_method_id)
        .await?
        .ok_or(SupplierAccountError::MethodUnavailable)?;
    if !method.is_active || !method.wallet_is_active {
        return Err(SupplierAccountError::MethodUnavailable);
    }

    let movement_id = wallets::insert_movement(
        &mut *tx,
        wallets::NewWalletMovement {
            wallet_id: method.wallet_id,
            kind: WalletMovementKind::SupplierAccountRefund,
            amount: input.amount,
            sale_id: None,
            purchase_id: None,
            payment_method_id: Some(method.id),
            credit_note_id: None,
            purchase_return_id: None,
            customer_id: None,
            supplier_id: Some(supplier_id),
            note: Some(note),
            created_by: Some(input.actor),
        },
    )
    .await?;

    let (entry_id, balances) = repository::record_credit_refund(
        &mut tx,
        &lock,
        repository::NewSupplierCreditRefund {
            wallet_movement_id: movement_id,
            amount: input.amount,
            idempotency_key,
            idempotency_hash: idempotency_hash.as_deref(),
            note: Some(note),
            created_by: input.actor,
        },
    )
    .await?;

    // The refund write returns the post-refund balances it derived from its
    // own affordability reading, so the response needs no second scan of the
    // ledger: the whole transaction reads the balances exactly once.
    tx.commit().await?;

    Ok(RefundedCredit {
        entry_id,
        wallet_movement_id: movement_id,
        balance: balances.balance,
        available_credit: balances.available_credit,
        replayed: false,
    })
}

// --- Read use cases -----------------------------------------------------

/// Open a read-only repeatable-read transaction so multi-query read surfaces
/// observe one consistent ledger snapshot without blocking concurrent writers.
/// The transaction setup lives in [`crate::accounts`]; only the mapping onto
/// this endpoint's error type is here.
async fn begin_read_snapshot(
    pool: &PgPool,
) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, SupplierAccountError> {
    crate::accounts::begin_read_snapshot(pool)
        .await
        .map_err(|err| SupplierAccountError::Internal(RepoError::Database(err)))
}

/// Complete statement for one supplier: ledger entries in the requested order
/// with a running balance, current position, and every purchase with open
/// payable.
pub async fn account_statement(
    pool: &PgPool,
    supplier_id: Uuid,
    order: StatementOrder,
    limit: i64,
    offset: i64,
) -> Result<SupplierAccountStatement, SupplierAccountError> {
    let limit = limit.clamp(1, STATEMENT_MAX_LIMIT);
    let offset = offset.max(0);
    let mut tx = begin_read_snapshot(pool).await?;

    if !repository::supplier_exists_in(&mut tx, supplier_id).await? {
        return Err(SupplierAccountError::SupplierNotFound);
    }

    let balances = repository::account_balances_in(&mut tx, supplier_id).await?;
    let (rows, entries_total) =
        repository::list_entries_in(&mut tx, supplier_id, order, limit, offset).await?;
    // A window past the end carries no count; only re-count when offset > 0,
    // since an empty first page already proves the ledger has zero entries.
    let entries_total = if entries_total < 0 && offset > 0 {
        repository::count_entries_in(&mut tx, supplier_id).await?
    } else {
        entries_total.max(0)
    };
    let outstanding_purchases =
        repository::outstanding_by_purchase_in(&mut tx, supplier_id).await?;
    tx.commit().await?;

    // `outstanding_total` is not a second scan: it is the sum of the open
    // documents this same snapshot just listed. The scalar the full position
    // query computes and the list it backs agree by construction — both take
    // each purchase's charge minus its cancellations minus its allocations
    // with the same `> 0` filter, every `purchase_charge` names an existing
    // purchase (foreign key plus the purchase-link CHECK), and the database's
    // per-purchase ceilings keep every document's outstanding non-negative, so
    // a row one side sums and the other lists can never diverge. The supplier
    // statement tests pin that agreement against the listed purchases.
    let position = SupplierAccountPosition {
        balance: balances.balance,
        available_credit: balances.available_credit,
        outstanding_total: outstanding_purchases
            .iter()
            .map(|purchase| purchase.outstanding)
            .sum(),
    };

    let entries = rows
        .into_iter()
        .map(|(entry, running_balance)| SupplierAccountStatementEntry {
            entry,
            running_balance,
        })
        .collect();

    Ok(SupplierAccountStatement {
        supplier_id,
        position,
        entries,
        entries_total,
        outstanding_purchases,
    })
}

/// Payment write log (`POST /suppliers/{id}/payments`), newest first.
pub async fn list_payments(
    pool: &PgPool,
    supplier_id: Uuid,
    limit: i64,
    before_id: Option<Uuid>,
) -> Result<Vec<SupplierPaymentLogItem>, SupplierAccountError> {
    let limit = limit.clamp(1, LIST_MAX_LIMIT);
    let mut tx = begin_read_snapshot(pool).await?;

    if !repository::supplier_exists_in(&mut tx, supplier_id).await? {
        return Err(SupplierAccountError::SupplierNotFound);
    }

    let payments = repository::list_payments_in(&mut tx, supplier_id, limit, before_id).await?;
    tx.commit().await?;
    Ok(payments)
}

/// One supplier payment by id, however old it is.
///
/// The bounded log answers "what happened recently"; this answers "what is this
/// document", which is what the detail dialog needs once the entry is older
/// than the newest page.
pub async fn get_payment(
    pool: &PgPool,
    supplier_id: Uuid,
    payment_id: Uuid,
) -> Result<Option<SupplierPaymentLogItem>, SupplierAccountError> {
    let mut tx = begin_read_snapshot(pool).await?;

    if !repository::supplier_exists_in(&mut tx, supplier_id).await? {
        return Err(SupplierAccountError::SupplierNotFound);
    }

    let payment = repository::find_payment_in(&mut tx, supplier_id, payment_id).await?;
    tx.commit().await?;
    Ok(payment)
}

/// Portfolio payables report: suppliers with `balance != 0` or
/// `available_credit != 0`, aging buckets from open purchases, and totals
/// summed across every supplier the search matches in one consistent
/// read-only snapshot.
pub async fn payables(
    pool: &PgPool,
    search: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<PayablesSummary, SupplierAccountError> {
    let limit = limit.clamp(1, LIST_MAX_LIMIT);
    let offset = offset.max(0);

    // Trimmed, bounded and escaped here, once, so the SQL binds a finished
    // pattern and `%` typed in the report box is text, not a wildcard.
    let pattern = search
        .and_then(crate::search::normalize)
        .map(|term| crate::search::contains(&term));

    let mut tx = begin_read_snapshot(pool).await?;
    // The repository reports totals over the matching report, so paging never
    // changes what the filtered portfolio owes — only which suppliers come
    // back.
    let (items, totals) =
        repository::list_payables_in(&mut tx, pattern.as_deref(), limit, offset).await?;
    tx.commit().await?;

    Ok(PayablesSummary {
        total_balance: totals.total_balance,
        total_available_credit: totals.total_available_credit,
        total_outstanding: totals.total_outstanding,
        aging: totals.aging,
        items,
        items_total: totals.items_total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn validate_amount_enforces_sign_precision_and_magnitude() {
        let max = crate::money::MAX_AMOUNT;
        assert!(validate_amount(dec!(0.01)).is_ok());
        assert!(validate_amount(max).is_ok());
        assert!(matches!(
            validate_amount(dec!(0.00)),
            Err(SupplierAccountError::Validation(
                RepoError::NonPositiveAmount
            ))
        ));
        assert!(matches!(
            validate_amount(dec!(-5.00)),
            Err(SupplierAccountError::Validation(
                RepoError::NonPositiveAmount
            ))
        ));
        assert!(matches!(
            validate_amount(dec!(1.234)),
            Err(SupplierAccountError::Validation(
                RepoError::TooManyDecimals { .. }
            ))
        ));
        assert!(matches!(
            validate_amount(max + dec!(0.01)),
            Err(SupplierAccountError::AmountTooLarge { .. })
        ));
    }
}
