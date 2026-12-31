//! Customer account use cases: collections and credit refunds.
//!
//! One transaction, one order: the customer lock first (S5), the replay
//! lookup under it and before anything is written, then the method, the
//! wallet movement and the ledger entry. A rejection anywhere rolls the whole
//! transaction back — the wallet never moves money the ledger refused to book,
//! and the ledger never books money no wallet saw.

use std::collections::{HashMap, HashSet};

use rust_decimal::Decimal;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::accounts::{AmountError, IdempotencyKeyError, LIST_MAX_LIMIT, STATEMENT_MAX_LIMIT};
use crate::customer_accounts::model::{
    AccountStatement, AccountStatementEntry, CustomerUnpaidSalesSummary, ReceiptDetail,
    ReceiptLogItem, ReceivablesSummary, StatementOrder, UnpaidSaleDetail,
};
use crate::customer_accounts::repository::{self, RepoError};
use crate::debit_notes::model::{DebitNoteDetail, DebitNoteTriggerSource};
use crate::debit_notes::pricing::{
    self as debit_pricing, PriceUpdateSettings, SalePriceUpdatePreview,
};
use crate::debit_notes::repository as debit_notes_repo;
use crate::payments::operational::{
    PaymentTextError, normalize_reference_number, normalize_tender_note,
};
use crate::payments::repository as wallets;
use crate::settings::model::AppSettings;
use crate::settings::repository as settings_repo;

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

    #[error(transparent)]
    InvalidPaymentText(#[from] PaymentTextError),

    /// The ledger's own typed rejections, each with a sentence the operator
    /// can act on: a bad amount, a sale that is not payable, allocations
    /// beyond what a sale owes or the receipt collected, or a refund beyond
    /// usable credit.
    #[error("{0}")]
    Validation(RepoError),

    #[error("internal: {0}")]
    Internal(RepoError),

    #[error("permission denied")]
    Forbidden,

    #[error("waiving price updates is not allowed")]
    WaiveNotAllowed,

    #[error(
        "the expected price adjustment total {expected} does not match the emitted total {actual}"
    )]
    PriceAdjustmentMismatch { expected: Decimal, actual: Decimal },

    #[error("internal: {0}")]
    InternalText(String),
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
            RepoError::AmountTooLarge { max } => ReceiptsError::AmountTooLarge { max },
            RepoError::InvalidPaymentText(err) => ReceiptsError::InvalidPaymentText(err),
            RepoError::NonPositiveAmount
            | RepoError::TooManyDecimals { .. }
            | RepoError::SaleOfAnotherCustomer
            | RepoError::SaleNotChargeable
            | RepoError::OutstandingExceeded { .. }
            | RepoError::ReceiptOverAllocated { .. }
            | RepoError::DuplicateAllocation { .. }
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

fn map_debit_note_error(err: debit_notes_repo::RepoError) -> ReceiptsError {
    match err {
        debit_notes_repo::RepoError::CustomerNotFound => ReceiptsError::CustomerNotFound,
        debit_notes_repo::RepoError::CustomerBusy => ReceiptsError::CustomerBusy,
        debit_notes_repo::RepoError::Database(db) => {
            ReceiptsError::Internal(RepoError::Database(db))
        }
        other => ReceiptsError::InternalText(other.to_string()),
    }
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
    pub reference_number: Option<&'a str>,
    pub note: Option<&'a str>,
    pub actor: Uuid,
}

/// The receipt as recorded (or as it already was), plus what the account says
/// right after: the balance, the usable credit, and what each allocated sale
/// still owes.
pub struct CollectedReceipt {
    pub entry_id: Uuid,
    pub wallet_movement_id: Uuid,
    pub operational_payment_id: Option<Uuid>,
    pub doc_number: Option<i64>,
    pub reference_number: Option<String>,
    pub balance: Decimal,
    pub available_credit: Decimal,
    /// Each allocated sale and its outstanding amount after the receipt.
    pub allocations: Vec<(Uuid, Decimal)>,
    /// Debit notes emitted atomically by this receipt.
    pub emitted_debit_notes: Vec<DebitNoteDetail>,
    pub replayed: bool,
}

/// Options for one collection that belong to the authenticated caller and the
/// request's price-update guard rather than to the payment itself.
#[derive(Default)]
pub struct CollectOptions {
    pub apply_price_updates: Option<bool>,
    pub expected_price_adjustment_total: Option<Decimal>,
    pub can_manage_settings: bool,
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

struct ReceiptPriceUpdateContext<'a> {
    customer_id: Uuid,
    amount: Decimal,
    allocations: &'a [(Uuid, Decimal)],
    actor: Uuid,
    note: Option<&'a str>,
    idempotency_key: Option<&'a str>,
    idempotency_hash: Option<&'a str>,
    settings: &'a AppSettings,
}

async fn emit_receipt_price_updates(
    tx: &mut Transaction<'_, Postgres>,
    context: ReceiptPriceUpdateContext<'_>,
) -> Result<Vec<DebitNoteDetail>, ReceiptsError> {
    let ReceiptPriceUpdateContext {
        customer_id,
        amount,
        allocations,
        actor,
        note,
        idempotency_key,
        idempotency_hash,
        settings,
    } = context;
    let price_settings = PriceUpdateSettings::from(settings);
    let today = settings_repo::business_today(&mut **tx).await?;
    let preview: crate::debit_notes::pricing::CustomerPriceUpdatePreview =
        debit_pricing::preview_customer_price_updates(
            &mut **tx,
            customer_id,
            &price_settings,
            today,
        )
        .await?;
    if preview.sales.is_empty() {
        return Ok(Vec::new());
    }

    let open_sales = repository::outstanding_by_sale_in(tx, customer_id).await?;
    let preview_by_sale: HashMap<Uuid, &SalePriceUpdatePreview> = preview
        .sales
        .iter()
        .map(|sale| (sale.sale_id, sale))
        .collect();

    let mut touched: HashSet<Uuid> = HashSet::new();
    for &(sale_id, allocation_amount) in allocations {
        if allocation_amount > Decimal::ZERO {
            touched.insert(sale_id);
        }
    }

    let explicit_total: Decimal = allocations.iter().map(|(_, value)| *value).sum();
    let mut remaining = (amount - explicit_total).max(Decimal::ZERO);
    for sale in &open_sales {
        let delta = preview_by_sale
            .get(&sale.sale_id)
            .map(|sale_preview| sale_preview.total_delta)
            .unwrap_or(Decimal::ZERO);
        let updated_outstanding = sale.outstanding.checked_add(delta).ok_or_else(|| {
            ReceiptsError::InternalText("price-update outstanding overflowed".into())
        })?;
        let named: Decimal = allocations
            .iter()
            .filter(|(sale_id, _)| *sale_id == sale.sale_id)
            .map(|(_, value)| *value)
            .sum();
        let room = (updated_outstanding - named).max(Decimal::ZERO);
        let top_up = remaining.min(room);
        remaining -= top_up;
        let extinguishing_decrease = delta < Decimal::ZERO
            && updated_outstanding == Decimal::ZERO
            && sale.outstanding > Decimal::ZERO;
        if named + top_up > Decimal::ZERO || (remaining > Decimal::ZERO && extinguishing_decrease) {
            touched.insert(sale.sale_id);
        }
    }

    let mut emitted = Vec::new();
    for sale_preview in &preview.sales {
        if !touched.contains(&sale_preview.sale_id) {
            continue;
        }
        let detail = debit_notes_repo::emit_debit_note_in(
            tx,
            actor,
            sale_preview,
            DebitNoteTriggerSource::Receipt,
            note,
            idempotency_key,
            idempotency_hash,
        )
        .await
        .map_err(map_debit_note_error)?;
        emitted.push(detail);
    }
    Ok(emitted)
}

fn receipt_idempotency_hash(
    payment_method_id: Uuid,
    amount: Decimal,
    allocations: &[(Uuid, Decimal)],
    note: Option<&str>,
    reference_number: Option<&str>,
    apply_price_updates: bool,
    expected_price_adjustment_total: Option<Decimal>,
) -> String {
    let base = crate::money::payment_idempotency_hash(
        payment_method_id,
        amount,
        allocations,
        note,
        reference_number,
    );
    // Callers that omit both price-update options keep the exact legacy
    // canonical hash, and an explicit `true` with no expected total is the
    // same normalized request as omitting both.
    if apply_price_updates && expected_price_adjustment_total.is_none() {
        return base;
    }

    use sha2::{Digest, Sha256};

    let payload = serde_json::json!({
        "apply_price_updates": apply_price_updates,
        "base_hash": base,
        "expected_price_adjustment_total": expected_price_adjustment_total
            .map(crate::money::format_money),
    })
    .to_string();
    let digest = Sha256::digest(payload.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Collect money against a customer's account.
pub async fn collect(
    pool: &PgPool,
    customer_id: Uuid,
    input: CollectInput<'_>,
) -> Result<CollectedReceipt, ReceiptsError> {
    collect_with_options(pool, customer_id, input, CollectOptions::default()).await
}

/// Collect money against a customer's account, with the caller's price-update
/// choice and optional expected-total concurrency guard.
pub async fn collect_with_options(
    pool: &PgPool,
    customer_id: Uuid,
    input: CollectInput<'_>,
    options: CollectOptions,
) -> Result<CollectedReceipt, ReceiptsError> {
    let idempotency_key = normalize_idempotency_key(input.idempotency_key)?;
    let reference_number = normalize_reference_number(input.reference_number)?;
    let note = normalize_tender_note(input.note)?;

    // The ledger rejects these too, but only after the movement exists: a
    // boundary that publishes a 422 owns the sentence, and the transaction is
    // better off never opening.
    validate_amount(input.amount)?;

    let apply_price_updates = options.apply_price_updates.unwrap_or(true);
    let idempotency_hash = idempotency_key.map(|_| {
        receipt_idempotency_hash(
            input.payment_method_id,
            input.amount,
            input.allocations,
            note.as_deref(),
            reference_number.as_deref(),
            apply_price_updates,
            options.expected_price_adjustment_total,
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
        let emitted_debit_notes = debit_notes_repo::find_debit_notes_by_request_key_in(
            &mut tx,
            DebitNoteTriggerSource::Receipt,
            key,
            Some(customer_id),
        )
        .await?
        .into_iter()
        .map(|(detail, _)| detail)
        .collect();
        let (balance, available_credit, allocations) =
            position_with_outstanding(&mut tx, customer_id, existing.sale_ids.iter().copied())
                .await?;

        // A commit, not a rollback: nothing was written either way, and the
        // connection simply goes back to the pool.
        tx.commit().await?;

        return Ok(CollectedReceipt {
            entry_id: existing.entry_id,
            wallet_movement_id: existing.wallet_movement_id,
            operational_payment_id: existing.operational_payment_id,
            doc_number: existing.doc_number,
            reference_number: existing.reference_number,
            balance,
            available_credit,
            allocations,
            emitted_debit_notes,
            replayed: true,
        });
    }

    let settings = settings_repo::get(&mut *tx).await?;
    let mut emitted_debit_notes = Vec::new();
    if settings.unpaid_sale_price_update_enabled {
        if !apply_price_updates {
            if !options.can_manage_settings {
                return Err(ReceiptsError::Forbidden);
            }
            if !settings.unpaid_sale_price_update_allow_waive {
                return Err(ReceiptsError::WaiveNotAllowed);
            }
        } else {
            emitted_debit_notes = emit_receipt_price_updates(
                &mut tx,
                ReceiptPriceUpdateContext {
                    customer_id,
                    amount: input.amount,
                    allocations: input.allocations,
                    actor: input.actor,
                    note: note.as_deref(),
                    idempotency_key,
                    idempotency_hash: idempotency_hash.as_deref(),
                    settings: &settings,
                },
            )
            .await?;
        }
    }

    if let Some(expected) = options.expected_price_adjustment_total {
        let actual = emitted_debit_notes
            .iter()
            .try_fold(Decimal::ZERO, |acc, detail| {
                acc.checked_add(detail.note.total)
            })
            .ok_or_else(|| {
                ReceiptsError::InternalText("emitted price-update total overflowed".into())
            })?;
        if expected != actual {
            tx.rollback().await?;
            return Err(ReceiptsError::PriceAdjustmentMismatch { expected, actual });
        }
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

    let recorded = repository::record_receipt(
        &mut tx,
        &lock,
        repository::NewReceipt {
            wallet_id: method.wallet_id,
            wallet_account_id: method.wallet_account_id,
            payment_method_id: method.id,
            amount: input.amount,
            allocations: input.allocations,
            idempotency_key,
            idempotency_hash: idempotency_hash.as_deref(),
            reference_number: reference_number.as_deref(),
            note: note.as_deref(),
            created_by: input.actor,
        },
    )
    .await?;

    let emitted_debit_note_ids: Vec<Uuid> = emitted_debit_notes
        .iter()
        .map(|detail| detail.note.id)
        .collect();
    repository::link_receipt_emitted_debit_notes(
        &mut tx,
        recorded.payment_line_id,
        &emitted_debit_note_ids,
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
        wallet_movement_id: recorded.wallet_movement_id,
        operational_payment_id: Some(recorded.operational_payment_id),
        doc_number: Some(recorded.doc_number),
        reference_number: recorded.reference_number,
        balance,
        available_credit,
        allocations,
        emitted_debit_notes,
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
    pub reference_number: Option<&'a str>,
    pub actor: Uuid,
}

pub struct RefundedCredit {
    pub entry_id: Uuid,
    pub wallet_movement_id: Uuid,
    pub operational_payment_id: Option<Uuid>,
    pub doc_number: Option<i64>,
    pub reference_number: Option<String>,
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
    let reference_number = normalize_reference_number(input.reference_number)?;
    validate_amount(input.amount)?;
    let note = normalize_tender_note(Some(input.note))?.ok_or(ReceiptsError::RefundNoteRequired)?;
    let idempotency_hash = idempotency_key.map(|_| {
        crate::money::credit_refund_idempotency_hash(
            input.payment_method_id,
            input.amount,
            &note,
            reference_number.as_deref(),
        )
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
            operational_payment_id: existing.operational_payment_id,
            doc_number: existing.doc_number,
            reference_number: existing.reference_number,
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

    let recorded = repository::record_credit_refund_with_key(
        &mut tx,
        &lock,
        repository::NewCreditRefund {
            wallet_id: method.wallet_id,
            wallet_account_id: method.wallet_account_id,
            payment_method_id: method.id,
            amount: input.amount,
            idempotency_key,
            idempotency_hash: idempotency_hash.as_deref(),
            reference_number: reference_number.as_deref(),
            note: Some(&note),
            created_by: input.actor,
        },
    )
    .await?;

    // The refund write returns the post-refund balances it derived from its
    // own affordability reading, so the response needs no second scan of the
    // ledger: the whole transaction reads the balances exactly once.
    tx.commit().await?;

    Ok(RefundedCredit {
        entry_id: recorded.entry_id,
        wallet_movement_id: recorded.wallet_movement_id,
        operational_payment_id: Some(recorded.operational_payment_id),
        doc_number: Some(recorded.doc_number),
        reference_number: recorded.reference_number,
        balance: recorded.balances.balance,
        available_credit: recorded.balances.available_credit,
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

    // One query, one row: `balance`, `available_credit` and `outstanding_total`
    // come from the same statement, so the position is internally consistent
    // whether or not this transaction is repeatable read.
    let position = repository::account_position_in(&mut tx, customer_id).await?;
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
    let settings = settings_repo::get(&mut *tx).await?;
    let (pending_price_update_total, pending_price_updates) =
        if settings.unpaid_sale_price_update_enabled {
            let today = settings_repo::business_today(&mut *tx).await?;
            let price_settings = PriceUpdateSettings::from(&settings);
            let preview = debit_pricing::preview_customer_price_updates(
                &mut *tx,
                customer_id,
                &price_settings,
                today,
            )
            .await?;
            let total = preview
                .sales
                .iter()
                .try_fold(Decimal::ZERO, |acc, sale| acc.checked_add(sale.total_delta))
                .ok_or_else(|| {
                    ReceiptsError::InternalText("pending price-update total overflowed".to_string())
                })?;
            (crate::money::round_money(total), preview.sales)
        } else {
            (Decimal::ZERO, Vec::new())
        };
    tx.commit().await?;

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
        pending_price_update_total,
        pending_price_updates,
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

/// One collection by id with debit-note-aware allocations and the frozen
/// price-adjustment breakdown of every debit note it allocated.
pub async fn get_receipt_detail(
    pool: &PgPool,
    customer_id: Uuid,
    receipt_id: Uuid,
) -> Result<Option<ReceiptDetail>, ReceiptsError> {
    let mut tx = begin_read_snapshot(pool).await?;

    if !repository::customer_exists_in(&mut tx, customer_id).await? {
        return Err(ReceiptsError::CustomerNotFound);
    }

    let receipt = repository::find_receipt_detail_in(&mut tx, customer_id, receipt_id).await?;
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
        .map(|term| crate::search::patterns(&term));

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

/// Summary of every unpaid sale for one customer, paired with each sale's
/// frozen product line items and active debit notes in a single repeatable-read
/// snapshot.
pub async fn get_unpaid_sales_summary(
    pool: &PgPool,
    customer_id: Uuid,
) -> Result<CustomerUnpaidSalesSummary, ReceiptsError> {
    let mut tx = begin_read_snapshot(pool).await?;

    let Some((customer_name, customer_tax_id)) =
        repository::customer_identity_in(&mut tx, customer_id).await?
    else {
        return Err(ReceiptsError::CustomerNotFound);
    };

    let outstanding_sales = repository::outstanding_by_sale_in(&mut tx, customer_id).await?;
    let sale_ids: Vec<Uuid> = outstanding_sales.iter().map(|s| s.sale_id).collect();
    let mut items_by_sale = repository::sale_items_for_sales_in(&mut tx, &sale_ids).await?;
    let mut debit_notes_by_sale =
        repository::debit_notes_for_sales_in(&mut tx, customer_id, &sale_ids).await?;
    tx.commit().await?;

    let outstanding_total = outstanding_sales
        .iter()
        .try_fold(Decimal::ZERO, |acc, sale| acc.checked_add(sale.outstanding))
        .ok_or_else(|| {
            ReceiptsError::InternalText("unpaid sales outstanding total overflowed".to_string())
        })?;

    let sales = outstanding_sales
        .into_iter()
        .map(|sale| {
            let items = items_by_sale.remove(&sale.sale_id).unwrap_or_default();
            let debit_notes = debit_notes_by_sale
                .remove(&sale.sale_id)
                .unwrap_or_default();
            UnpaidSaleDetail {
                sale_id: sale.sale_id,
                doc_number: sale.doc_number,
                completed_at: sale.completed_at,
                due_date: sale.due_date,
                charged: sale.charged,
                cancelled: sale.cancelled,
                allocated: sale.allocated,
                outstanding: sale.outstanding,
                items,
                debit_notes,
            }
        })
        .collect();

    Ok(CustomerUnpaidSalesSummary {
        customer_id,
        customer_name,
        customer_tax_id,
        outstanding_total: crate::money::round_money(outstanding_total),
        sales,
    })
}
