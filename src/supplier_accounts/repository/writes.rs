//! Every write path of the supplier account ledger: charges, payments and
//! their allocations, purchase returns and their credits, and credit refunds,
//! plus the lock and credit-authorization steps every writer passes through.

use rust_decimal::Decimal;
use sqlx::PgConnection;
use uuid::Uuid;

use super::reads::{account_balances_in, outstanding_by_purchase_in, outstanding_for_purchase_in};
use super::{NewSupplierCreditRefund, NewSupplierPayment, RecordedSupplierPayment, RepoError};
use crate::accounts::{
    AccountBalances, AmountError, PlanError, UnappliedEntry, ensure_distinct_ids,
    plan_credit_application, plan_refund_attribution, refundable_credit,
};
use crate::db::violated_constraint;
use crate::supplier_accounts::model::SupplierAccountEntryKind;

/// Map the shared money rules onto this ledger's typed rejections.
fn amount_error_to_repo(err: AmountError) -> RepoError {
    match err {
        AmountError::NonPositive => RepoError::NonPositiveAmount,
        AmountError::TooManyDecimals { amount } => RepoError::TooManyDecimals { amount },
        AmountError::TooLarge { max } => RepoError::AmountTooLarge { max },
    }
}

/// An amount a money writer accepts: positive, and no finer than cents. The
/// column is `numeric(14, 2)`, so Postgres would silently round a third
/// decimal instead of rejecting it — and a ledger that rounds what the
/// operator typed is a ledger nobody can audit.
fn ensure_cents(amount: Decimal) -> Result<(), RepoError> {
    crate::accounts::validate_amount(amount).map_err(amount_error_to_repo)
}

/// Map a planner rejection onto this ledger's typed rejections: an
/// uncovered plan is an impossible ledger violation, not a client error.
fn plan_error_to_repo(err: PlanError) -> RepoError {
    match err {
        PlanError::Amount(err) => amount_error_to_repo(err),
        PlanError::Uncovered => RepoError::CreditApplicationBroken,
    }
}

/// Proof that this transaction holds the supplier's advisory lock.
///
/// The only constructor is [`lock_supplier`]: the field is private, so no
/// caller can fabricate the proof, and a writer that takes `&SupplierLock`
/// can only be reached by a transaction that took the lock first. Writers
/// read their supplier from the proof, so the id the lock vouches for and
/// the id the writer bills can never disagree.
#[derive(Debug, Clone, Copy)]
pub struct SupplierLock {
    supplier_id: Uuid,
}

impl SupplierLock {
    /// The supplier this lock vouches for: a writer's only source of the id.
    pub fn supplier_id(&self) -> Uuid {
        self.supplier_id
    }
}

/// Serialize every balance-changing writer for a supplier using a bounded
/// transaction-scoped advisory lock (`seed = 1`, disjoint from
/// `customer_accounts`'s `seed = 0`).
///
/// The wait is bounded, and only the wait for this lock: a writer that never
/// finished would otherwise park every later payment behind it forever, so
/// `pg_advisory_xact_lock` runs under a 5-second `lock_timeout` and the
/// caller answers "busy, retry" when it fires. `SET LOCAL` keeps that bound
/// inside the transaction, and `RESET` afterwards puts the parameter back on
/// the default the session started with — the value from the server,
/// database, or role configuration, which is `0` (unbounded) in this
/// deployment because nothing sets it. A deployment that does configure a
/// default therefore keeps it for the row locks this transaction takes after
/// the gate; forcing `0` here would silently unbind them instead.
///
/// Returns the proof the writers below demand: whoever owns the transaction
/// calls this once and passes the proof down, so a multi-step transaction
/// takes the lock exactly once.
pub async fn lock_supplier(
    conn: &mut PgConnection,
    supplier_id: Uuid,
) -> Result<SupplierLock, RepoError> {
    let found = sqlx::query!(
        r#"SELECT 1 AS found FROM suppliers WHERE id = $1"#,
        supplier_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    if found.is_none() {
        return Err(RepoError::SupplierNotFound);
    }

    sqlx::query!("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *conn)
        .await?;

    let locked = sqlx::query!(
        "SELECT pg_advisory_xact_lock(hashtextextended($1, 1))",
        supplier_id.to_string()
    )
    .execute(&mut *conn)
    .await;

    if let Err(err) = locked {
        if matches!(&err, sqlx::Error::Database(db) if db.code().as_deref() == Some("55P03")) {
            return Err(RepoError::SupplierBusy);
        }
        return Err(err.into());
    }

    sqlx::query!("RESET lock_timeout")
        .execute(&mut *conn)
        .await?;

    Ok(SupplierLock { supplier_id })
}

/// Authorize one on-account purchase charge under the supplier lock order:
/// Lock the supplier account and verify the supplier is active before charging
/// an on-account purchase. `suppliers.credit_limit` is kept as an informational
/// reference cap rather than a hard block so recording received inventory and
/// real payables is never prevented.
///
/// Lock order: the caller already holds the advisory lock — the proof is the
/// evidence — then `suppliers FOR UPDATE` is taken here, the same order every
/// writer follows.
///
/// The balances are read even though no ceiling compares them, so the gate
/// always yields the reading the caller reuses: a completion passes the
/// `available_credit` it read here into its automatic credit application, and
/// the whole completion transaction scans the ledger's sums exactly once.
pub async fn authorize_credit(
    conn: &mut PgConnection,
    lock: &SupplierLock,
    _amount: Decimal,
) -> Result<AccountBalances, RepoError> {
    let supplier_id = lock.supplier_id();

    let is_active = sqlx::query_scalar!(
        "SELECT is_active FROM suppliers WHERE id = $1 FOR UPDATE",
        supplier_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::SupplierNotFound)?;

    if !is_active {
        return Err(RepoError::SupplierInactive);
    }

    account_balances_in(conn, supplier_id).await
}

async fn ensure_chargeable_purchase(
    conn: &mut PgConnection,
    supplier_id: Uuid,
    purchase_id: Uuid,
) -> Result<(), RepoError> {
    let purchase = sqlx::query!(
        r#"SELECT supplier_id, status::text AS "status!" FROM purchases WHERE id = $1"#,
        purchase_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::PurchaseNotFound)?;

    if purchase.supplier_id != Some(supplier_id) {
        return Err(RepoError::PurchaseOfAnotherSupplier);
    }
    if purchase.status != "completed" {
        return Err(RepoError::PurchaseNotChargeable);
    }
    Ok(())
}

/// Verify that the linked `wallet_movements` row exists, matches the exact
/// expected supplier account kind (`supplier_account_payment` or
/// `supplier_account_refund`), carries the exact amount, and belongs to this
/// supplier.
async fn ensure_movement_backing(
    conn: &mut PgConnection,
    supplier_id: Uuid,
    wallet_movement_id: Uuid,
    amount: Decimal,
    expected_kind: &str,
) -> Result<Uuid, RepoError> {
    let movement = sqlx::query!(
        r#"SELECT amount, supplier_id, wallet_id, kind::text AS "kind!" FROM wallet_movements WHERE id = $1"#,
        wallet_movement_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::MovementNotFound)?;

    if movement.amount != amount {
        return Err(RepoError::EntryDoesNotMatchMovement {
            movement: movement.amount,
            entry: amount,
        });
    }

    if movement.kind != expected_kind {
        return Err(RepoError::MovementNotFromSupplierAccount {
            kind: movement.kind,
        });
    }

    if movement.supplier_id != Some(supplier_id) {
        return Err(RepoError::MovementOfAnotherSupplier);
    }

    Ok(movement.wallet_id)
}

/// Charge one completed purchase's unpaid part to the supplier account.
///
/// The caller must already hold the supplier's advisory lock: the proof is
/// the evidence, and this writer never re-takes what its caller already
/// holds.
pub async fn record_charge(
    conn: &mut PgConnection,
    lock: &SupplierLock,
    purchase_id: Uuid,
    amount: Decimal,
    created_by: Uuid,
) -> Result<Uuid, RepoError> {
    ensure_cents(amount)?;
    let supplier_id = lock.supplier_id();
    ensure_chargeable_purchase(conn, supplier_id, purchase_id).await?;

    let purchase = sqlx::query!(
        r#"
        SELECT p.total::numeric(14, 2) AS "total!: Decimal",
               COALESCE(
                   (SELECT SUM(amount) FROM wallet_movements
                    WHERE purchase_id = p.id AND kind = 'purchase_payment'),
                   0
               )::numeric(14, 2) AS "paid_upfront!: Decimal"
        FROM purchases p
        WHERE p.id = $1
        "#,
        purchase_id
    )
    .fetch_one(&mut *conn)
    .await?;

    let available = purchase.total - purchase.paid_upfront;
    if amount > available {
        return Err(RepoError::ChargeExceedsPurchaseTotal {
            requested: amount,
            available,
        });
    }

    let id = Uuid::now_v7();
    sqlx::query!(
        r#"
        INSERT INTO supplier_account_entries (id, supplier_id, kind, amount, purchase_id, created_by)
        VALUES ($1, $2, 'purchase_charge', $3, $4, $5)
        "#,
        id,
        supplier_id,
        amount,
        purchase_id,
        created_by,
    )
    .execute(&mut *conn)
    .await
    .map_err(|err| {
        if violated_constraint(&err) == Some("supplier_account_entries_one_charge_per_purchase") {
            RepoError::AlreadyCharged
        } else {
            RepoError::Database(err)
        }
    })?;

    Ok(id)
}

/// Refuse an allocation that pays more than its purchase still owes, on the
/// same [`outstanding_for_purchase_in`] definition the payable list uses.
async fn ensure_within_outstanding(
    conn: &mut PgConnection,
    purchase_id: Uuid,
    amount: Decimal,
) -> Result<(), RepoError> {
    let outstanding = outstanding_for_purchase_in(conn, purchase_id).await?;
    if amount > outstanding {
        return Err(RepoError::OutstandingExceeded {
            requested: amount,
            outstanding,
        });
    }
    Ok(())
}

/// A repeated purchase in one payment is the same allocation twice. The
/// engine's `UNIQUE (entry_id, purchase_id)` would refuse it, but as an
/// untyped database error and only after the entry had been written;
/// refusing it here keeps the rejection typed and the ledger untouched.
fn ensure_distinct_purchases(allocations: &[(Uuid, Decimal)]) -> Result<(), RepoError> {
    ensure_distinct_ids(allocations)
        .map_err(|purchase_id| RepoError::DuplicateAllocation { purchase_id })
}

/// Each allocation is checked against what its purchase still owes before
/// anything is written; the sum is checked last so a payment that pays one
/// purchase too much names the purchase, not the sum.
async fn ensure_payment_allocations_fit(
    conn: &mut PgConnection,
    supplier_id: Uuid,
    payment: &NewSupplierPayment<'_>,
) -> Result<(), RepoError> {
    let mut allocated = Decimal::ZERO;
    for (purchase_id, amount) in payment.allocations {
        ensure_cents(*amount)?;
        ensure_chargeable_purchase(conn, supplier_id, *purchase_id).await?;
        ensure_within_outstanding(conn, *purchase_id, *amount).await?;
        allocated = crate::money::checked_add_amount(allocated, *amount).ok_or(
            RepoError::AmountTooLarge {
                max: crate::money::MAX_AMOUNT,
            },
        )?;
    }
    if allocated > payment.amount {
        return Err(RepoError::PaymentOverAllocated {
            allocated,
            paid: payment.amount,
        });
    }
    Ok(())
}

/// Insert the payment entry: the ledger's copy of the movement that
/// carried the money.
async fn insert_payment_entry(
    conn: &mut PgConnection,
    entry_id: Uuid,
    supplier_id: Uuid,
    payment: &NewSupplierPayment<'_>,
) -> Result<(), RepoError> {
    sqlx::query!(
        r#"
        INSERT INTO supplier_account_entries
            (id, supplier_id, kind, amount, wallet_movement_id, idempotency_key, idempotency_hash, note, created_by)
        VALUES ($1, $2, 'payment', $3, $4, $5, $6, $7, $8)
        "#,
        entry_id,
        supplier_id,
        -payment.amount,
        payment.wallet_movement_id,
        payment.idempotency_key,
        payment.idempotency_hash,
        payment.note,
        payment.created_by,
    )
    .execute(&mut *conn)
    .await
    .map_err(|err| match violated_constraint(&err) {
        Some("supplier_account_entries_one_entry_per_movement")
        | Some("supplier_account_entries_idempotency") => RepoError::AlreadyRecorded,
        _ => RepoError::Database(err),
    })?;

    Ok(())
}

/// Insert the payment's allocations, one row per purchase it pays.
async fn insert_payment_allocations(
    conn: &mut PgConnection,
    entry_id: Uuid,
    allocations: &[(Uuid, Decimal)],
) -> Result<(), RepoError> {
    for (purchase_id, amount) in allocations {
        sqlx::query!(
            r#"
            INSERT INTO supplier_account_allocations (id, entry_id, purchase_id, amount)
            VALUES ($1, $2, $3, $4)
            "#,
            Uuid::now_v7(),
            entry_id,
            *purchase_id,
            *amount,
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Record one supplier payment and its allocations: the explicit ones first,
/// then whatever the amount leaves over pays the oldest open purchases. Only
/// the surplus after every purchase is settled stays as available credit.
///
/// The idempotency replay is answered by the service, under the same advisory
/// lock, before this runs; the unique index on `idempotency_key` stays as the
/// backstop that keeps a second copy of one request from paying twice.
///
/// The caller must already hold the supplier's advisory lock: the service
/// takes it once and passes the proof down, so the replay lookup, the
/// movement and this write all serialize on the same acquisition.
pub async fn record_payment(
    conn: &mut PgConnection,
    lock: &SupplierLock,
    payment: NewSupplierPayment<'_>,
) -> Result<RecordedSupplierPayment, RepoError> {
    ensure_cents(payment.amount)?;
    let supplier_id = lock.supplier_id();

    ensure_movement_backing(
        conn,
        supplier_id,
        payment.wallet_movement_id,
        payment.amount,
        "supplier_account_payment",
    )
    .await?;

    ensure_distinct_purchases(payment.allocations)?;

    ensure_payment_allocations_fit(conn, supplier_id, &payment).await?;

    let allocations =
        allocate_to_open_purchases(conn, supplier_id, payment.amount, payment.allocations).await?;

    let entry_id = Uuid::now_v7();
    insert_payment_entry(conn, entry_id, supplier_id, &payment).await?;
    insert_payment_allocations(conn, entry_id, &allocations).await?;

    Ok(RecordedSupplierPayment {
        entry_id,
        allocated_purchase_ids: allocations.iter().map(|(id, _)| *id).collect(),
    })
}

/// Merge explicit allocations with an oldest-first fill of the supplier's
/// open purchases, read under the caller's supplier lock.
async fn allocate_to_open_purchases(
    conn: &mut PgConnection,
    supplier_id: Uuid,
    amount: Decimal,
    explicit: &[(Uuid, Decimal)],
) -> Result<Vec<(Uuid, Decimal)>, RepoError> {
    let open = outstanding_by_purchase_in(conn, supplier_id).await?;
    Ok(crate::money::allocate_oldest_first(
        amount,
        explicit,
        open.iter().map(|p| (p.purchase_id, p.outstanding)),
    ))
}

/// The entry an allocation spends from: a payment or a return credit, the
/// supplier it belongs to, and what it paid. Read before locking: the
/// entry is append-only, so this row cannot change under us; only the
/// allocation sum below needs the lock.
async fn payment_entry_for_allocation(
    conn: &mut PgConnection,
    entry_id: Uuid,
) -> Result<(Uuid, Decimal), RepoError> {
    let entry = sqlx::query!(
        r#"
        SELECT supplier_id, kind AS "kind: SupplierAccountEntryKind", amount
        FROM supplier_account_entries
        WHERE id = $1
        "#,
        entry_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::EntryNotFound)?;

    if !matches!(
        entry.kind,
        SupplierAccountEntryKind::Payment | SupplierAccountEntryKind::PurchaseReturnCredit
    ) {
        return Err(RepoError::NotAPayment);
    }

    Ok((entry.supplier_id, -entry.amount))
}

/// What this payment has already been allocated, and the refusal when one
/// more allocation would exceed the money it paid. Returns the allocated
/// sum so the credit ceiling below can account for it.
async fn ensure_allocation_within_payment(
    conn: &mut PgConnection,
    entry_id: Uuid,
    paid: Decimal,
    amount: Decimal,
) -> Result<Decimal, RepoError> {
    let already = sqlx::query_scalar!(
        r#"
        SELECT COALESCE(SUM(amount), 0)::numeric(14, 2) AS "already!: Decimal"
        FROM supplier_account_allocations
        WHERE entry_id = $1
        "#,
        entry_id
    )
    .fetch_one(&mut *conn)
    .await?;

    if already.checked_add(amount).is_none_or(|sum| sum > paid) {
        return Err(RepoError::AllocationExceedsPayment {
            paid,
            allocated: already,
        });
    }

    Ok(already)
}

/// Both the account-level `available_credit` ceiling and this payment's
/// own unrefunded remainder must cover the allocation: money handed back
/// via a `credit_refund` is attributed to specific sources, so a refunded
/// payment cannot be reused to back future purchases even when newer
/// payments keep account-level `available_credit` positive.
async fn ensure_allocation_within_credit(
    conn: &mut PgConnection,
    entry_id: Uuid,
    supplier_id: Uuid,
    paid: Decimal,
    already: Decimal,
    amount: Decimal,
) -> Result<(), RepoError> {
    let refunded = sqlx::query_scalar!(
        r#"
        SELECT COALESCE(SUM(amount), 0)::numeric(14, 2) AS "refunded!: Decimal"
        FROM supplier_account_credit_refund_allocations
        WHERE source_entry_id = $1
        "#,
        entry_id
    )
    .fetch_one(&mut *conn)
    .await?;

    let balances = account_balances_in(conn, supplier_id).await?;
    let entry_available = paid
        .checked_sub(already)
        .and_then(|rem| rem.checked_sub(refunded))
        .unwrap_or(Decimal::ZERO)
        .max(Decimal::ZERO);
    let available = balances.available_credit.min(entry_available);
    if amount > available {
        return Err(RepoError::AllocationExceedsCredit {
            requested: amount,
            available,
        });
    }

    Ok(())
}

/// Write the allocation row.
async fn insert_allocation(
    conn: &mut PgConnection,
    entry_id: Uuid,
    purchase_id: Uuid,
    amount: Decimal,
) -> Result<(), RepoError> {
    sqlx::query!(
        r#"
        INSERT INTO supplier_account_allocations (id, entry_id, purchase_id, amount)
        VALUES ($1, $2, $3, $4)
        "#,
        Uuid::now_v7(),
        entry_id,
        purchase_id,
        amount,
    )
    .execute(&mut *conn)
    .await
    .map_err(|err| match violated_constraint(&err) {
        // The same purchase cannot be backed twice by one payment: the
        // constraint is the last line of defence behind the in-memory set in
        // `record_payment`, and it must read as a rejected allocation instead
        // of a server error.
        Some("supplier_account_allocations_once_per_purchase") => {
            RepoError::DuplicateAllocation { purchase_id }
        }
        _ => RepoError::Database(err),
    })?;

    Ok(())
}

/// Allocate already-paid supplier money to one completed purchase.
///
/// This writer keeps acquiring the lock itself, unlike the writers that take
/// `&SupplierLock`: it is a one-step transaction — no caller ever holds the
/// proof when it runs — and the supplier it must lock is derived from the
/// entry, not supplied by the caller, so a proof parameter could only be
/// checked against data this function reads for itself.
pub async fn allocate(
    conn: &mut PgConnection,
    entry_id: Uuid,
    purchase_id: Uuid,
    amount: Decimal,
) -> Result<(), RepoError> {
    ensure_cents(amount)?;

    let (supplier_id, paid) = payment_entry_for_allocation(conn, entry_id).await?;

    lock_supplier(conn, supplier_id).await?;

    let already = ensure_allocation_within_payment(conn, entry_id, paid, amount).await?;

    ensure_chargeable_purchase(conn, supplier_id, purchase_id).await?;

    ensure_within_outstanding(conn, purchase_id, amount).await?;

    ensure_allocation_within_credit(conn, entry_id, supplier_id, paid, already, amount).await?;

    insert_allocation(conn, entry_id, purchase_id, amount).await
}

/// Spend the business's available unapplied advance credit with this supplier
/// on one newly completed purchase, oldest payment first, returning the amount
/// actually applied (`0` when none was available).
///
/// The account-level ceiling — what the account can actually pay with — comes
/// from the caller as `available_credit`: the completion passes the balances
/// its credit gate already read under the same lock (a `purchase_charge` cannot
/// change `available_credit`, which is `paid - refunded - allocated`, so the
/// gate's reading is still current after the charge), and any other caller
/// reads the balances once itself. What this function re-derives is everything
/// below that ceiling — the purchase's outstanding and every payment's own
/// unallocated remainder — with the database's per-payment ceiling behind
/// them, so a number nobody can vouch for still cannot overspend a single
/// payment.
///
/// The caller must already hold the supplier advisory lock (e.g. via
/// [`authorize_credit`]): the proof is the evidence, and this writer never
/// re-takes what its caller already holds.
pub async fn apply_available_credit(
    conn: &mut PgConnection,
    lock: &SupplierLock,
    purchase_id: Uuid,
    up_to: Decimal,
    available_credit: Decimal,
) -> Result<Decimal, RepoError> {
    let supplier_id = lock.supplier_id();
    let cap = up_to.min(available_credit);
    if cap <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }

    let outstanding = outstanding_for_purchase_in(conn, purchase_id).await?;
    let remaining = cap.min(outstanding);
    if remaining <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }

    ensure_chargeable_purchase(conn, supplier_id, purchase_id).await?;

    let payments = sqlx::query!(
        r#"
        SELECT e.id AS "entry_id!: Uuid",
               (
                   -e.amount
                   - COALESCE(alloc.total, 0)
                   - COALESCE(ref_alloc.total, 0)
               )::numeric(14, 2) AS "available!: Decimal"
        FROM supplier_account_entries e
        LEFT JOIN LATERAL (
            SELECT SUM(a.amount) AS total
            FROM supplier_account_allocations a
            WHERE a.entry_id = e.id
        ) alloc ON true
        LEFT JOIN LATERAL (
            SELECT SUM(ra.amount) AS total
            FROM supplier_account_credit_refund_allocations ra
            WHERE ra.source_entry_id = e.id
        ) ref_alloc ON true
        WHERE e.supplier_id = $1
          AND e.kind IN ('payment', 'purchase_return_credit')
          AND -e.amount - COALESCE(alloc.total, 0) - COALESCE(ref_alloc.total, 0) > 0
        ORDER BY e.created_at, e.id
        "#,
        supplier_id
    )
    .fetch_all(&mut *conn)
    .await?;

    let sources = payments
        .into_iter()
        .map(|payment| UnappliedEntry {
            entry_id: payment.entry_id,
            available: payment.available,
        })
        .collect();
    let planned = plan_credit_application(sources, remaining).map_err(plan_error_to_repo)?;

    sqlx::query!(
        r#"
        INSERT INTO supplier_account_allocations (id, entry_id, purchase_id, amount)
        SELECT id, entry_id, $3, amount
        FROM UNNEST($1::uuid[], $2::uuid[], $4::numeric(14, 2)[])
            AS planned(id, entry_id, amount)
        "#,
        &planned.ids,
        &planned.entry_ids,
        purchase_id,
        &planned.amounts,
    )
    .execute(&mut *conn)
    .await?;

    Ok(planned.applied)
}

/// A replay answers by identity, not by re-running the numbers: the first
/// refund already consumed the credit this one claims, so affordability
/// alone could not tell a replay from a fresh refund that happens to be
/// unaffordable. The lock makes the lookup race-free; the unique index
/// stays as the backstop.
async fn ensure_refund_not_recorded(
    conn: &mut PgConnection,
    wallet_movement_id: Uuid,
) -> Result<(), RepoError> {
    let already = sqlx::query_scalar!(
        r#"
        SELECT id FROM supplier_account_entries
        WHERE wallet_movement_id = $1
        "#,
        wallet_movement_id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    if already.is_some() {
        return Err(RepoError::AlreadyRecorded);
    }

    Ok(())
}

/// Insert the ledger's copy of the refund.
async fn insert_credit_refund_entry(
    conn: &mut PgConnection,
    id: Uuid,
    supplier_id: Uuid,
    refund: &NewSupplierCreditRefund<'_>,
) -> Result<(), RepoError> {
    sqlx::query!(
        r#"
        INSERT INTO supplier_account_entries
            (id, supplier_id, kind, amount, wallet_movement_id, idempotency_key, idempotency_hash, note, created_by)
        VALUES ($1, $2, 'credit_refund', $3, $4, $5, $6, $7, $8)
        "#,
        id,
        supplier_id,
        refund.amount,
        refund.wallet_movement_id,
        refund.idempotency_key,
        refund.idempotency_hash,
        refund.note,
        refund.created_by,
    )
    .execute(&mut *conn)
    .await
    .map_err(|err| match violated_constraint(&err) {
        Some("supplier_account_entries_one_entry_per_movement")
        | Some("supplier_account_entries_idempotency") => RepoError::AlreadyRecorded,
        _ => RepoError::Database(err),
    })?;

    Ok(())
}

/// Attribute the refunded credit to the advance payments or return credits
/// that hold unapplied credit: prefer entries backed by the same wallet
/// first, then oldest-first across remaining sources.
async fn unapplied_sources_wallet_first(
    conn: &mut PgConnection,
    supplier_id: Uuid,
    wallet_id: Uuid,
) -> Result<Vec<UnappliedEntry>, RepoError> {
    let sources = sqlx::query!(
        r#"
        SELECT e.id AS "entry_id!: Uuid",
               (
                   -e.amount
                   - COALESCE(alloc.total, 0)
                   - COALESCE(ref_alloc.total, 0)
               )::numeric(14, 2) AS "available!: Decimal"
        FROM supplier_account_entries e
        LEFT JOIN wallet_movements wm ON wm.id = e.wallet_movement_id
        LEFT JOIN LATERAL (
            SELECT SUM(a.amount) AS total
            FROM supplier_account_allocations a
            WHERE a.entry_id = e.id
        ) alloc ON true
        LEFT JOIN LATERAL (
            SELECT SUM(ra.amount) AS total
            FROM supplier_account_credit_refund_allocations ra
            WHERE ra.source_entry_id = e.id
        ) ref_alloc ON true
        WHERE e.supplier_id = $1
          AND e.kind IN ('payment', 'purchase_return_credit')
          AND -e.amount - COALESCE(alloc.total, 0) - COALESCE(ref_alloc.total, 0) > 0
        ORDER BY CASE WHEN wm.wallet_id = $2 THEN 0 ELSE 1 END, e.created_at, e.id
        "#,
        supplier_id,
        wallet_id,
    )
    .fetch_all(&mut *conn)
    .await?;

    Ok(sources
        .into_iter()
        .map(|source| UnappliedEntry {
            entry_id: source.entry_id,
            available: source.available,
        })
        .collect())
}

/// Attribute the refund across the sources that hold it, one row per source
/// consumed, until the whole refund is placed. The pure FIFO selection comes
/// from [`crate::accounts::plan_refund_attribution`]; this half only
/// executes the rows it planned, all of them in one batched insert. The ids
/// are generated in Rust in plan order — the order the ledger reads the rows
/// back by — so the database never invents ids the plan did not choose, and
/// an empty plan issues no statement at all rather than an insert over empty
/// arrays.
async fn attribute_refund_to_sources(
    conn: &mut PgConnection,
    refund_entry_id: Uuid,
    sources: Vec<UnappliedEntry>,
    amount: Decimal,
) -> Result<(), RepoError> {
    let attribution = plan_refund_attribution(sources, amount).map_err(plan_error_to_repo)?;
    if attribution.is_empty() {
        return Ok(());
    }

    let mut ids = Vec::with_capacity(attribution.len());
    let mut source_ids = Vec::with_capacity(attribution.len());
    let mut amounts = Vec::with_capacity(attribution.len());
    for (source_entry_id, take) in attribution {
        ids.push(Uuid::now_v7());
        source_ids.push(source_entry_id);
        amounts.push(take);
    }

    sqlx::query!(
        r#"
        INSERT INTO supplier_account_credit_refund_allocations
            (id, refund_entry_id, source_entry_id, amount)
        SELECT id, $2, source_entry_id, amount
        FROM UNNEST($1::uuid[], $3::uuid[], $4::numeric(14, 2)[])
            AS planned(id, source_entry_id, amount)
        "#,
        &ids,
        refund_entry_id,
        &source_ids,
        &amounts,
    )
    .execute(&mut *conn)
    .await?;

    Ok(())
}

/// Record cash returned by a supplier against unapplied advance/credit. Stored
/// positive because returning our credit moves the balance toward zero.
///
/// Returns the entry together with the post-refund balances, derived from
/// the one reading the affordability gate performs: a `credit_refund` entry
/// raises `balance` by its amount and lowers `available_credit` (`paid -
/// refunded - allocated`) by the same amount, and nothing a refund writes
/// touches any document's outstanding debt. Deriving the post-write state
/// from the pre-write reading is exact — the affordability gate guarantees
/// `amount <= available_credit`, so the derived credit never goes negative —
/// and it keeps the whole refund transaction at one balances read.
///
/// The caller must already hold the supplier's advisory lock: the service
/// takes it once and passes the proof down, so the replay lookup, the
/// movement and this write all serialize on the same acquisition.
pub async fn record_credit_refund(
    conn: &mut PgConnection,
    lock: &SupplierLock,
    refund: NewSupplierCreditRefund<'_>,
) -> Result<(Uuid, AccountBalances), RepoError> {
    ensure_cents(refund.amount)?;
    let supplier_id = lock.supplier_id();

    let refund_wallet_id = ensure_movement_backing(
        conn,
        supplier_id,
        refund.wallet_movement_id,
        refund.amount,
        "supplier_account_refund",
    )
    .await?;

    ensure_refund_not_recorded(conn, refund.wallet_movement_id).await?;

    let balances = account_balances_in(conn, supplier_id).await?;
    let available = refundable_credit(&balances);
    if refund.amount > available {
        return Err(RepoError::CreditRefundExceedsCredit {
            requested: refund.amount,
            available,
        });
    }

    let id = Uuid::now_v7();
    insert_credit_refund_entry(conn, id, supplier_id, &refund).await?;

    let sources = unapplied_sources_wallet_first(conn, supplier_id, refund_wallet_id).await?;
    attribute_refund_to_sources(conn, id, sources, refund.amount).await?;

    Ok((
        id,
        AccountBalances {
            balance: balances.balance + refund.amount,
            available_credit: balances.available_credit - refund.amount,
        },
    ))
}

/// Cancel open debt on a completed purchase from a purchase return.
///
/// The caller must already hold the supplier advisory lock. Enforces that
/// `amount` does not exceed the purchase's remaining open payable and writes
/// one negative `purchase_return` entry linked to both `purchase_id` and
/// `purchase_return_id`.
pub async fn record_purchase_return(
    conn: &mut PgConnection,
    lock: &SupplierLock,
    purchase_id: Uuid,
    purchase_return_id: Uuid,
    amount: Decimal,
    note: Option<&str>,
    created_by: Uuid,
) -> Result<Uuid, RepoError> {
    ensure_cents(amount)?;
    let supplier_id = lock.supplier_id();
    ensure_chargeable_purchase(conn, supplier_id, purchase_id).await?;

    // Mirror customer_accounts::record_credit_note: the return document itself
    // decides which purchase it belongs to and the maximum amount it carries.
    let ret = sqlx::query!(
        r#"
        SELECT purchase_id, total::numeric(14, 2) AS "total!: Decimal"
        FROM purchase_returns
        WHERE id = $1
        "#,
        purchase_return_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::PurchaseReturnNotFound)?;

    if ret.purchase_id != purchase_id {
        return Err(RepoError::PurchaseReturnMismatch);
    }
    if amount > ret.total {
        return Err(RepoError::PurchaseReturnExceeded {
            requested: amount,
            available: ret.total,
        });
    }

    let outstanding = outstanding_for_purchase_in(conn, purchase_id).await?;
    if amount > outstanding {
        return Err(RepoError::OutstandingExceeded {
            requested: amount,
            outstanding,
        });
    }

    let id = Uuid::now_v7();
    sqlx::query!(
        r#"
        INSERT INTO supplier_account_entries
            (id, supplier_id, kind, amount, purchase_id, purchase_return_id, note, created_by)
        VALUES ($1, $2, 'purchase_return', $3, $4, $5, $6, $7)
        "#,
        id,
        supplier_id,
        -amount,
        purchase_id,
        purchase_return_id,
        note,
        created_by,
    )
    .execute(&mut *conn)
    .await
    .map_err(|err| {
        if violated_constraint(&err)
            == Some("supplier_account_entries_one_return_cancel_per_return")
        {
            RepoError::AlreadyRecorded
        } else {
            RepoError::Database(err)
        }
    })?;

    Ok(id)
}

/// Record the paid surplus of a purchase return as advance credit with the
/// supplier.
///
/// The caller must already hold the supplier advisory lock (and verify the
/// supplier is active). Writes one negative `purchase_return_credit` entry
/// linked to `purchase_return_id` with `purchase_id = NULL`, increasing
/// `available_credit` by `amount` and decreasing `balance` by `amount`.
pub async fn record_purchase_return_credit(
    conn: &mut PgConnection,
    lock: &SupplierLock,
    purchase_return_id: Uuid,
    amount: Decimal,
    note: Option<&str>,
    created_by: Uuid,
) -> Result<Uuid, RepoError> {
    ensure_cents(amount)?;
    let supplier_id = lock.supplier_id();

    let ret = sqlx::query!(
        r#"
        SELECT p.supplier_id, r.total::numeric(14, 2) AS "total!: Decimal"
        FROM purchase_returns r
        JOIN purchases p ON p.id = r.purchase_id
        WHERE r.id = $1
        "#,
        purchase_return_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(RepoError::PurchaseReturnNotFound)?;

    if ret.supplier_id != Some(supplier_id) {
        return Err(RepoError::PurchaseOfAnotherSupplier);
    }
    if amount > ret.total {
        return Err(RepoError::PurchaseReturnExceeded {
            requested: amount,
            available: ret.total,
        });
    }

    let id = Uuid::now_v7();
    sqlx::query!(
        r#"
        INSERT INTO supplier_account_entries
            (id, supplier_id, kind, amount, purchase_return_id, note, created_by)
        VALUES ($1, $2, 'purchase_return_credit', $3, $4, $5, $6)
        "#,
        id,
        supplier_id,
        -amount,
        purchase_return_id,
        note,
        created_by,
    )
    .execute(&mut *conn)
    .await
    .map_err(|err| {
        if violated_constraint(&err)
            == Some("supplier_account_entries_one_return_credit_per_return")
        {
            RepoError::AlreadyRecorded
        } else {
            RepoError::Database(err)
        }
    })?;

    // Like a payment, a return credit pays the oldest open purchases first;
    // only what is left after every purchase is settled stays as credit.
    let allocations = allocate_to_open_purchases(conn, supplier_id, amount, &[]).await?;
    insert_payment_allocations(conn, id, &allocations).await?;

    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty plan must leave the attribution table untouched. The public
    /// refund path never plans empty — its amounts are validated positive
    /// before the planner runs — so this calls the private helper directly
    /// with the one input that plans no rows. The assertion observes the row
    /// count; an insert over empty arrays would leave the same count, so the
    /// no-statement half of the contract rests on the helper's early return,
    /// not on anything observable here.
    #[sqlx::test]
    async fn an_empty_attribution_plan_writes_nothing(pool: sqlx::PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        attribute_refund_to_sources(
            &mut conn,
            Uuid::now_v7(),
            vec![UnappliedEntry {
                entry_id: Uuid::now_v7(),
                available: Decimal::ONE_HUNDRED,
            }],
            Decimal::ZERO,
        )
        .await
        .expect("an empty plan is not an error");

        let written: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM supplier_account_credit_refund_allocations")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
        assert_eq!(written, 0);
    }
}
