//! Customer account use cases: collections and credit refunds.
//!
//! One transaction, one order: the customer lock first (S5), the replay
//! lookup under it and before anything is written, then the method, the
//! wallet movement and the ledger entry. A rejection anywhere rolls the whole
//! transaction back — the wallet never moves money the ledger refused to book,
//! and the ledger never books money no wallet saw.

use rust_decimal::Decimal;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::accounts::{AmountError, IdempotencyKeyError, LIST_MAX_LIMIT, STATEMENT_MAX_LIMIT};
use crate::customer_accounts::model::{
    AccountPosition, AccountStatement, AccountStatementEntry, ReceiptLogItem, ReceivablesSummary,
    StatementOrder,
};
use crate::customer_accounts::repository::{self, RepoError};
use crate::payments::model::WalletMovementKind;
use crate::payments::repository as wallets;

/// Longest accepted idempotency key, in characters after trimming. Re-exported
/// from [`crate::accounts`], which both account ledgers share.
pub use crate::accounts::MAX_IDEMPOTENCY_KEY_LEN;

#[derive(Debug, thiserror::Error)]
pub enum ReceiptsError {
    #[error("the payment method is unknown or inactive")]
    MethodUnavailable,

    #[error("customer not found")]
    CustomerNotFound,

    #[error("sale not found")]
    SaleNotFound,

    #[error("the customer account is busy, retry")]
    CustomerBusy,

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

    /// The ledger's own typed rejections, each with a sentence the operator
    /// can act on: a bad amount, a sale that is not payable, allocations
    /// beyond what a sale owes or the receipt collected, or a refund beyond
    /// usable credit.
    #[error("{0}")]
    Validation(RepoError),

    #[error("internal: {0}")]
    Internal(RepoError),
}

impl From<RepoError> for ReceiptsError {
    /// Domain-relevant ledger failures keep their identity so the handler can
    /// answer 404, 409 or 422 instead of a blanket 500; everything else is the
    /// server's problem, not the client's.
    fn from(err: RepoError) -> Self {
        match err {
            RepoError::CustomerNotFound => ReceiptsError::CustomerNotFound,
            RepoError::SaleNotFound => ReceiptsError::SaleNotFound,
            RepoError::CustomerBusy => ReceiptsError::CustomerBusy,
            RepoError::AlreadyRecorded => ReceiptsError::AlreadyRecorded,
            RepoError::IdempotencyConflict => ReceiptsError::IdempotencyConflict,
            RepoError::AmountTooLarge { max } => ReceiptsError::AmountTooLarge { max },
            RepoError::NonPositiveAmount
            | RepoError::TooManyDecimals { .. }
            | RepoError::SaleOfAnotherCustomer
            | RepoError::SaleNotChargeable
            | RepoError::OutstandingExceeded { .. }
            | RepoError::ReceiptOverAllocated { .. }
            | RepoError::DuplicateAllocation { .. }
            | RepoError::MovementOfAnotherCustomer
            | RepoError::CreditRefundExceedsCredit { .. } => ReceiptsError::Validation(err),
            other => ReceiptsError::Internal(other),
        }
    }
}

impl From<sqlx::Error> for ReceiptsError {
    /// A transaction that fails to open or commit is infrastructure, never a
    /// rule: the client did nothing wrong and cannot be told what to fix.
    fn from(err: sqlx::Error) -> Self {
        ReceiptsError::Internal(RepoError::Database(err))
    }
}

impl From<wallets::RepoError> for ReceiptsError {
    /// The payments repository's failures are the server's problem here: the
    /// method's existence is decided by the `Option` it returns, not by an
    /// error, and a movement insert that fails is a database problem — the
    /// endpoint's own rules have already passed by then.
    fn from(err: wallets::RepoError) -> Self {
        match err {
            wallets::RepoError::Database(err) => ReceiptsError::Internal(RepoError::Database(err)),
            other => ReceiptsError::Internal(RepoError::Database(sqlx::Error::Protocol(format!(
                "payments repository: {other}"
            )))),
        }
    }
}

/// Shared money validation at the boundary, in published precedence order:
/// sign, then precision, then column magnitude. The rule lives in
/// [`crate::accounts`]; only the mapping onto this endpoint's error type is
/// here, so every message and status stays exactly what it was.
fn validate_amount(amount: Decimal) -> Result<(), ReceiptsError> {
    crate::accounts::validate_amount(amount).map_err(|err| match err {
        AmountError::NonPositive => ReceiptsError::Validation(RepoError::NonPositiveAmount),
        AmountError::TooManyDecimals { amount } => {
            ReceiptsError::Validation(RepoError::TooManyDecimals { amount })
        }
        AmountError::TooLarge { max } => ReceiptsError::AmountTooLarge { max },
    })
}

/// One collection as the operator decided it. The explicit allocations are
/// theirs; whatever they leave over is allocated oldest-first across the open
/// sales inside the same transaction, and only the remainder after that pass
/// — money carrying no row anywhere — is what an available credit is.
pub struct CollectInput<'a> {
    pub payment_method_id: Uuid,
    pub amount: Decimal,
    pub allocations: &'a [(Uuid, Decimal)],
    pub idempotency_key: Option<&'a str>,
    pub note: Option<&'a str>,
    pub actor: Uuid,
}

/// The receipt as recorded (or as it already was), plus what the account says
/// right after: the balance, the usable credit, and what each allocated sale
/// still owes.
pub struct CollectedReceipt {
    pub entry_id: Uuid,
    pub wallet_movement_id: Uuid,
    pub balance: Decimal,
    pub available_credit: Decimal,
    /// Each allocated sale and its outstanding amount after the receipt.
    pub allocations: Vec<(Uuid, Decimal)>,
    pub replayed: bool,
}

/// The balance, the usable credit and what each allocated sale still owes,
/// read inside the transaction that answered the request, so the response
/// reports one consistent snapshot rather than two reads that could straddle
/// a commit. Only the two balances are needed here — the response never
/// carries what the other sales owe — so the lightweight read serves it
/// instead of the full position scan.
async fn position_with_outstanding(
    conn: &mut PgConnection,
    customer_id: Uuid,
    sale_ids: impl Iterator<Item = Uuid>,
) -> Result<(Decimal, Decimal, Vec<(Uuid, Decimal)>), RepoError> {
    let balances = repository::account_balances_in(conn, customer_id).await?;
    let mut outstanding = Vec::new();
    for sale_id in sale_ids {
        let owed = repository::outstanding_for_sale_in(conn, sale_id).await?;
        outstanding.push((sale_id, owed));
    }
    Ok((balances.balance, balances.available_credit, outstanding))
}

/// Collect money against a customer's account.
///
/// The replay is answered before anything is written, under the lock: the
/// first receipt already consumed the money a retry would claim, so only the
/// recorded entry — not the request that retried it — can be the answer. The
/// lookup happening under the same lock as the write is what makes it
/// race-free: two copies of one request serialize, and the second sees the
/// first.
///
/// `record_receipt` re-validates inside the same transaction, under the
/// proof this service passes down — deliberate: the ledger owns its own
/// rules, and this endpoint never trusts its own read of them. The lock
/// itself is taken once, right here, and carried instead of re-taken.
/// Validate and trim an optional idempotency key, matching `credit_notes` and
/// `purchase_returns`: whitespace is not an identity, blank strings are
/// rejected with `422`, and the 100-character cap counts trimmed characters.
/// The rule lives in [`crate::accounts`]; only the mapping onto this
/// endpoint's error type is here.
pub fn normalize_idempotency_key(raw: Option<&str>) -> Result<Option<&str>, ReceiptsError> {
    crate::accounts::normalize_idempotency_key(raw).map_err(|err| match err {
        IdempotencyKeyError::Missing => ReceiptsError::IdempotencyKeyMissing,
        IdempotencyKeyError::TooLong => ReceiptsError::IdempotencyKeyTooLong,
    })
}

pub async fn collect(
    pool: &PgPool,
    customer_id: Uuid,
    input: CollectInput<'_>,
) -> Result<CollectedReceipt, ReceiptsError> {
    let idempotency_key = normalize_idempotency_key(input.idempotency_key)?;

    // The ledger rejects these too, but only after the movement exists: a
    // boundary that publishes a 422 owns the sentence, and the transaction is
    // better off never opening.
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

    // One lock, taken first: every balance-changing writer starts here, so a
    // collection cannot race a completion or another collection. The same
    // read answers the 404: an unknown customer is refused before any method
    // or money is even looked at. The proof it returns carries every account
    // write below, so this transaction takes the lock exactly once.
    let lock = repository::lock_customer(&mut tx, customer_id).await?;

    // A replay is answered before anything is written, and the lookup runs
    // under the lock taken above: two copies of one request serialize here,
    // and the second one sees the first one's receipt instead of racing it.
    if let Some(key) = idempotency_key
        && let Some(existing) = repository::receipt_by_key_in(&mut tx, customer_id, key).await?
    {
        if existing.idempotency_hash.as_deref() != idempotency_hash.as_deref() {
            return Err(ReceiptsError::IdempotencyConflict);
        }
        // The sales the first receipt paid are read back from its own
        // allocations, not re-derived from the request: a replay answers with
        // what happened, not with what was asked the second time. The balance
        // and the credit are the account as it stands when the retry arrives —
        // another writer may have moved it since — which is what the response
        // documents.
        let (balance, available_credit, allocations) =
            position_with_outstanding(&mut tx, customer_id, existing.sale_ids.iter().copied())
                .await?;

        // A commit, not a rollback: nothing was written either way, and the
        // connection simply goes back to the pool.
        tx.commit().await?;

        return Ok(CollectedReceipt {
            entry_id: existing.entry_id,
            wallet_movement_id: existing.wallet_movement_id,
            balance,
            available_credit,
            allocations,
            replayed: true,
        });
    }

    // The method and its wallet are resolved under the lock, in the same
    // transaction that writes the movement: a method switched off between
    // the read and the write cannot collect money it may no longer take.
    let method = wallets::find_method(&mut *tx, input.payment_method_id)
        .await?
        .ok_or(ReceiptsError::MethodUnavailable)?;
    if !method.is_active || !method.wallet_is_active {
        return Err(ReceiptsError::MethodUnavailable);
    }

    // Exactly one movement for the money as collected. No sale, no credit
    // note: the allocations of the receipt say which sales it paid, and a sale
    // link here would double-count money the till already recorded.
    let movement_id = wallets::insert_movement(
        &mut *tx,
        wallets::NewWalletMovement {
            wallet_id: method.wallet_id,
            kind: WalletMovementKind::AccountPayment,
            amount: input.amount,
            sale_id: None,
            purchase_id: None,
            payment_method_id: Some(method.id),
            credit_note_id: None,
            purchase_return_id: None,
            customer_id: Some(customer_id),
            supplier_id: None,
            note: input.note,
            created_by: Some(input.actor),
        },
    )
    .await?;

    let recorded = repository::record_receipt(
        &mut tx,
        &lock,
        repository::NewReceipt {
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
        customer_id,
        recorded.allocated_sale_ids.iter().copied(),
    )
    .await?;

    tx.commit().await?;

    Ok(CollectedReceipt {
        entry_id: recorded.entry_id,
        wallet_movement_id: movement_id,
        balance,
        available_credit,
        allocations,
        // A replay was answered above, before anything was written; a
        // receipt that reached the repository is always fresh.
        replayed: false,
    })
}

// --- Credit refunds (S10) -----------------------------------------------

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

/// Hand collected credit back to a customer through an `account_payment_refund`
/// wallet movement and a `credit_refund` ledger entry, in one transaction.
///
/// The replay lookup runs under the customer lock before anything is written,
/// mirroring [`collect`]: two copies of the same retry serialize, and the
/// second returns the first refund with `replayed = true`.
pub async fn refund_credit(
    pool: &PgPool,
    customer_id: Uuid,
    input: RefundCreditInput<'_>,
) -> Result<RefundedCredit, ReceiptsError> {
    let idempotency_key = normalize_idempotency_key(input.idempotency_key)?;
    validate_amount(input.amount)?;
    let note = input.note.trim();
    if note.is_empty() {
        return Err(ReceiptsError::RefundNoteRequired);
    }
    let idempotency_hash = idempotency_key.map(|_| {
        crate::money::credit_refund_idempotency_hash(input.payment_method_id, input.amount, note)
    });

    let mut tx = pool.begin().await?;
    let lock = repository::lock_customer(&mut tx, customer_id).await?;

    if let Some(key) = idempotency_key
        && let Some(existing) =
            repository::credit_refund_by_key_in(&mut tx, customer_id, key).await?
    {
        if existing.idempotency_hash.as_deref() != idempotency_hash.as_deref() {
            return Err(ReceiptsError::IdempotencyConflict);
        }
        let balances = repository::account_balances_in(&mut tx, customer_id).await?;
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
        .ok_or(ReceiptsError::MethodUnavailable)?;
    if !method.is_active || !method.wallet_is_active {
        return Err(ReceiptsError::MethodUnavailable);
    }

    let movement_id = wallets::insert_movement(
        &mut *tx,
        wallets::NewWalletMovement {
            wallet_id: method.wallet_id,
            kind: WalletMovementKind::AccountPaymentRefund,
            amount: input.amount,
            sale_id: None,
            purchase_id: None,
            payment_method_id: Some(method.id),
            credit_note_id: None,
            purchase_return_id: None,
            customer_id: Some(customer_id),
            supplier_id: None,
            note: Some(note),
            created_by: Some(input.actor),
        },
    )
    .await?;

    let (entry_id, balances) = repository::record_credit_refund_with_key(
        &mut tx,
        &lock,
        repository::NewCreditRefund {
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

// --- Read use cases (S13) -----------------------------------------------

/// Open a read-only repeatable-read transaction so multi-query read surfaces
/// observe one consistent ledger snapshot without blocking concurrent writers.
/// The transaction setup lives in [`crate::accounts`]; only the mapping onto
/// this endpoint's error type is here.
async fn begin_read_snapshot(
    pool: &PgPool,
) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, ReceiptsError> {
    crate::accounts::begin_read_snapshot(pool)
        .await
        .map_err(|err| ReceiptsError::Internal(RepoError::Database(err)))
}

/// Complete statement for one customer: ledger entries in the requested order
/// with a running balance, current position, and every sale with open debt.
pub async fn account_statement(
    pool: &PgPool,
    customer_id: Uuid,
    order: StatementOrder,
    limit: i64,
    offset: i64,
) -> Result<AccountStatement, ReceiptsError> {
    let limit = limit.clamp(1, STATEMENT_MAX_LIMIT);
    let offset = offset.max(0);
    let mut tx = begin_read_snapshot(pool).await?;

    if !repository::customer_exists_in(&mut tx, customer_id).await? {
        return Err(ReceiptsError::CustomerNotFound);
    }

    let balances = repository::account_balances_in(&mut tx, customer_id).await?;
    let (rows, entries_total) =
        repository::list_entries_in(&mut tx, customer_id, order, limit, offset).await?;
    // A window past the end carries no count; only re-count when offset > 0,
    // since an empty first page already proves the ledger has zero entries.
    let entries_total = if entries_total < 0 && offset > 0 {
        repository::count_entries_in(&mut tx, customer_id).await?
    } else {
        entries_total.max(0)
    };
    let outstanding_sales = repository::outstanding_by_sale_in(&mut tx, customer_id).await?;
    tx.commit().await?;

    // `outstanding_total` is not a second scan: it is the sum of the open
    // documents this same snapshot just listed. The scalar the full position
    // query computes and the list it backs agree by construction — both take
    // each sale's charge minus its cancellations minus its allocations with
    // the same `> 0` filter, every `sale_charge` names an existing sale
    // (foreign key plus the `sale_link` CHECK), and the database's per-sale
    // ceilings keep every document's outstanding non-negative, so a row one
    // side sums and the other lists can never diverge.
    // `the_outstanding_total_agrees_with_the_sale_list` pins that agreement
    // against the full query.
    let position = AccountPosition {
        balance: balances.balance,
        available_credit: balances.available_credit,
        outstanding_total: outstanding_sales.iter().map(|sale| sale.outstanding).sum(),
    };

    let entries = rows
        .into_iter()
        .map(|(entry, running_balance)| AccountStatementEntry {
            entry,
            running_balance,
        })
        .collect();

    Ok(AccountStatement {
        customer_id,
        position,
        entries,
        entries_total,
        outstanding_sales,
    })
}

/// Collection write log (`POST /customers/{id}/receipts`), newest first.
pub async fn list_receipts(
    pool: &PgPool,
    customer_id: Uuid,
    limit: i64,
    before_id: Option<Uuid>,
) -> Result<Vec<ReceiptLogItem>, ReceiptsError> {
    let limit = limit.clamp(1, LIST_MAX_LIMIT);
    let mut tx = begin_read_snapshot(pool).await?;

    if !repository::customer_exists_in(&mut tx, customer_id).await? {
        return Err(ReceiptsError::CustomerNotFound);
    }

    let receipts = repository::list_receipts_in(&mut tx, customer_id, limit, before_id).await?;
    tx.commit().await?;
    Ok(receipts)
}

/// One collection by id, however old it is.
///
/// The bounded log answers "what happened recently"; this answers "what is this
/// document", which is what the detail dialog needs once the entry is older
/// than the newest page.
pub async fn get_receipt(
    pool: &PgPool,
    customer_id: Uuid,
    receipt_id: Uuid,
) -> Result<Option<ReceiptLogItem>, ReceiptsError> {
    let mut tx = begin_read_snapshot(pool).await?;

    if !repository::customer_exists_in(&mut tx, customer_id).await? {
        return Err(ReceiptsError::CustomerNotFound);
    }

    let receipt = repository::find_receipt_in(&mut tx, customer_id, receipt_id).await?;
    tx.commit().await?;
    Ok(receipt)
}

/// Portfolio receivables report: customers with `balance != 0` or
/// `available_credit != 0`, aging buckets from open sales, and totals summed
/// across every customer the search matches.
pub async fn receivables(
    pool: &PgPool,
    search: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<ReceivablesSummary, ReceiptsError> {
    let limit = limit.clamp(1, LIST_MAX_LIMIT);
    let offset = offset.max(0);

    // Trimmed, bounded and escaped here, once, so the SQL binds a finished
    // pattern and `%` typed in the report box is text, not a wildcard.
    let pattern = search
        .and_then(crate::search::normalize)
        .map(|term| crate::search::contains(&term));

    let mut tx = begin_read_snapshot(pool).await?;
    // The repository reports totals over the matching report, so paging never
    // changes what the filtered portfolio owes — only which customers come
    // back.
    let (items, totals) =
        repository::list_receivables_in(&mut tx, pattern.as_deref(), limit, offset).await?;
    tx.commit().await?;

    Ok(ReceivablesSummary {
        total_balance: totals.total_balance,
        total_available_credit: totals.total_available_credit,
        total_outstanding: totals.total_outstanding,
        aging: totals.aging,
        items,
        items_total: totals.items_total,
    })
}
