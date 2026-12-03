//! Customer account ledger tests.
//!
//! What these protect, in order of importance:
//!  1. Balance, usable credit and outstanding amounts always satisfy the
//!     invariant that ties the debt ledger to the sales it came from.
//!  2. The ledger is append-only, and no entry can be stored with the sign its
//!     kind forbids: a receipt stored positive would double a debt.
//!  3. A sale is charged once, a receipt cannot pay more than it collected, and
//!     it can never pay another customer's sale.
//!
//! These go through the SQL contract and the read model directly. The slice has
//! no HTTP surface yet, and a constraint test *has* to bypass any writer: a test
//! that inserts through the repository only proves the repository would not have
//! written the bad row, not that the database would have rejected it.
//!
//! Not covered here on purpose: the `credit_note` kind, which needs a real note
//! document and is pinned by the credit-note slice that writes it.

use std::time::Duration;

use organox::customer_accounts::{repository, service};
use organox::payments::repository as wallets;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::{Connection, PgPool};
use uuid::Uuid;

// --- Fixtures -----------------------------------------------------------

async fn seed_customer(pool: &PgPool, name: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO customers (id, name) VALUES ($1, $2)")
        .bind(id)
        .bind(name)
        .execute(pool)
        .await
        .expect("customer");
    id
}

/// A completed sale with no items: enough to own a debt, nothing else.
async fn seed_completed_sale(pool: &PgPool, customer_id: Uuid, total: Decimal) -> Uuid {
    let id = Uuid::now_v7();
    let actor = Uuid::now_v7();
    let name: String = sqlx::query_scalar("SELECT name FROM customers WHERE id = $1")
        .bind(customer_id)
        .fetch_one(pool)
        .await
        .expect("customer name");

    sqlx::query(
        r#"
        INSERT INTO sales (id, status, total, created_by, completed_by, completed_at,
                           customer_id, customer_name)
        VALUES ($1, 'completed', $2, $3, $3, now(), $4, $5)
        "#,
    )
    .bind(id)
    .bind(total)
    .bind(actor)
    .bind(customer_id)
    .bind(name)
    .execute(pool)
    .await
    .expect("sale");

    id
}

async fn seed_draft_sale(pool: &PgPool) -> Uuid {
    let id = Uuid::now_v7();
    let actor = Uuid::now_v7();
    sqlx::query("INSERT INTO sales (id, created_by) VALUES ($1, $2)")
        .bind(id)
        .bind(actor)
        .execute(pool)
        .await
        .expect("draft sale");
    id
}

/// A wallet movement that belongs to a customer's account: raw SQL on purpose,
/// like every fixture here, so the ledger's own tests never depend on the
/// service layer above it.
async fn seed_customer_movement(
    pool: &PgPool,
    customer_id: Uuid,
    kind: &str,
    amount: Decimal,
) -> Uuid {
    let wallet = Uuid::now_v7();
    let method = Uuid::now_v7();
    let movement = Uuid::now_v7();
    let suffix = Uuid::new_v4();

    sqlx::query("INSERT INTO wallets (id, name) VALUES ($1, $2)")
        .bind(wallet)
        .bind(format!("Wallet {suffix}"))
        .execute(pool)
        .await
        .expect("wallet");
    sqlx::query("INSERT INTO payment_methods (id, name, wallet_id) VALUES ($1, $2, $3)")
        .bind(method)
        .bind(format!("Method {suffix}"))
        .bind(wallet)
        .execute(pool)
        .await
        .expect("method");
    sqlx::query(
        r#"
        INSERT INTO wallet_movements (id, wallet_id, kind, amount, customer_id, payment_method_id)
        VALUES ($1, $2, $3::wallet_movement_kind, $4, $5, $6)
        "#,
    )
    .bind(movement)
    .bind(wallet)
    .bind(kind)
    .bind(amount)
    .bind(customer_id)
    .bind(method)
    .execute(pool)
    .await
    .expect("customer account movement");

    movement
}

async fn seed_account_payment(pool: &PgPool, customer_id: Uuid, amount: Decimal) -> Uuid {
    seed_customer_movement(pool, customer_id, "account_payment", amount).await
}

async fn seed_account_payment_refund(pool: &PgPool, customer_id: Uuid, amount: Decimal) -> Uuid {
    seed_customer_movement(pool, customer_id, "account_payment_refund", amount).await
}

struct NewEntry<'a> {
    customer: Uuid,
    kind: &'a str,
    amount: Decimal,
    sale: Option<Uuid>,
    movement: Option<Uuid>,
    note: Option<&'a str>,
}

impl<'a> NewEntry<'a> {
    fn charge(customer: Uuid, sale: Uuid, amount: Decimal) -> Self {
        Self {
            customer,
            kind: "sale_charge",
            amount,
            sale: Some(sale),
            movement: None,
            note: None,
        }
    }

    fn receipt(customer: Uuid, movement: Uuid, amount: Decimal) -> Self {
        Self {
            customer,
            kind: "receipt",
            amount: -amount,
            sale: None,
            movement: Some(movement),
            note: None,
        }
    }
}

async fn insert_entry<'e, E>(executor: E, entry: NewEntry<'_>) -> Result<Uuid, sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
    let id = Uuid::now_v7();
    let actor = Uuid::now_v7();

    sqlx::query(
        r#"
        INSERT INTO customer_account_entries
            (id, customer_id, kind, amount, sale_id, wallet_movement_id, note, created_by)
        VALUES ($1, $2, $3::customer_account_entry_kind, $4, $5, $6, $7, $8)
        "#,
    )
    .bind(id)
    .bind(entry.customer)
    .bind(entry.kind)
    .bind(entry.amount)
    .bind(entry.sale)
    .bind(entry.movement)
    .bind(entry.note)
    .bind(actor)
    .execute(executor)
    .await?;

    Ok(id)
}

async fn allocate<'e, E>(
    executor: E,
    entry: Uuid,
    sale: Uuid,
    amount: Decimal,
) -> Result<(), sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query(
        "INSERT INTO customer_account_allocations (id, entry_id, sale_id, amount) VALUES ($1, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(entry)
    .bind(sale)
    .bind(amount)
    .execute(executor)
    .await?;

    Ok(())
}

// --- The read model -----------------------------------------------------

#[sqlx::test]
async fn an_account_without_entries_owes_nothing(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");

    assert_eq!(position.balance, Decimal::ZERO);
    assert_eq!(position.available_credit, Decimal::ZERO);
    assert_eq!(position.outstanding_total, Decimal::ZERO);
    assert!(position.is_consistent());

    assert!(
        repository::outstanding_by_sale(&pool, customer)
            .await
            .expect("debts")
            .is_empty()
    );
}

#[sqlx::test]
async fn the_balance_is_the_signed_sum_of_the_entries(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let movement = seed_account_payment(&pool, customer, dec!(150.00)).await;

    insert_entry(&pool, NewEntry::charge(customer, sale, dec!(100.00)))
        .await
        .expect("charge");
    insert_entry(&pool, NewEntry::receipt(customer, movement, dec!(150.00)))
        .await
        .expect("receipt");

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");

    // 100 charged - 150 collected (raw unallocated rows break mutual exclusivity)
    assert_eq!(position.balance, dec!(-50.00));
    assert_eq!(position.available_credit, dec!(150.00));
    assert_eq!(position.outstanding_total, dec!(100.00));
    assert!(!position.is_consistent());
}

#[sqlx::test]
async fn allocating_a_receipt_lowers_the_outstanding_and_the_usable_credit(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let movement = seed_account_payment(&pool, customer, dec!(150.00)).await;

    insert_entry(&pool, NewEntry::charge(customer, sale, dec!(100.00)))
        .await
        .expect("charge");
    let receipt = insert_entry(&pool, NewEntry::receipt(customer, movement, dec!(150.00)))
        .await
        .expect("receipt");

    allocate(&pool, receipt, sale, dec!(60.00))
        .await
        .expect("allocation");

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");

    // The receipt already moved the balance when it arrived; allocating it says
    // which sale the money paid, and only that changes.
    assert_eq!(position.balance, dec!(-50.00));
    assert_eq!(position.available_credit, dec!(90.00));
    assert_eq!(position.outstanding_total, dec!(40.00));
    assert!(!position.is_consistent());

    let debts = repository::outstanding_by_sale(&pool, customer)
        .await
        .expect("debts");
    assert_eq!(debts.len(), 1);
    assert_eq!(debts[0].charged, dec!(100.00));
    assert_eq!(debts[0].allocated, dec!(60.00));
    assert_eq!(debts[0].outstanding, dec!(40.00));
}

#[sqlx::test]
async fn a_fully_paid_sale_leaves_the_debt_list(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(40.00)).await;
    let movement = seed_account_payment(&pool, customer, dec!(40.00)).await;

    insert_entry(&pool, NewEntry::charge(customer, sale, dec!(40.00)))
        .await
        .expect("charge");
    let receipt = insert_entry(&pool, NewEntry::receipt(customer, movement, dec!(40.00)))
        .await
        .expect("receipt");
    allocate(&pool, receipt, sale, dec!(40.00))
        .await
        .expect("allocation");

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");

    assert_eq!(position.balance, Decimal::ZERO);
    assert_eq!(position.outstanding_total, Decimal::ZERO);
    assert!(position.is_consistent());
    assert!(
        repository::outstanding_by_sale(&pool, customer)
            .await
            .expect("debts")
            .is_empty()
    );
}

// --- The table contract -------------------------------------------------

#[sqlx::test]
async fn an_entry_cannot_be_stored_with_the_sign_its_kind_forbids(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let movement = seed_account_payment(&pool, customer, dec!(50.00)).await;

    // A receipt stored positive would add debt where it removes it.
    let receipt_positive = insert_entry(
        &pool,
        NewEntry {
            customer,
            kind: "receipt",
            amount: dec!(50.00),
            sale: None,
            movement: Some(movement),
            note: None,
        },
    )
    .await;
    assert!(receipt_positive.is_err(), "a positive receipt was stored");

    let charge_negative = insert_entry(
        &pool,
        NewEntry {
            customer,
            kind: "sale_charge",
            amount: dec!(-100.00),
            sale: Some(sale),
            movement: None,
            note: None,
        },
    )
    .await;
    assert!(charge_negative.is_err(), "a negative charge was stored");

    let zero = insert_entry(
        &pool,
        NewEntry {
            customer,
            kind: "sale_charge",
            amount: Decimal::ZERO,
            sale: Some(sale),
            movement: None,
            note: None,
        },
    )
    .await;
    assert!(zero.is_err(), "a zero entry was stored");
}

#[sqlx::test]
async fn an_entry_must_name_the_document_its_kind_needs(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let movement = seed_account_payment(&pool, customer, dec!(50.00)).await;

    // A charge without its sale is debt from nowhere.
    let charge_without_sale = insert_entry(
        &pool,
        NewEntry {
            customer,
            kind: "sale_charge",
            amount: dec!(100.00),
            sale: None,
            movement: None,
            note: None,
        },
    )
    .await;
    assert!(
        charge_without_sale.is_err(),
        "a charge without a sale was stored"
    );

    // Debt must never claim money no wallet saw.
    let receipt_without_movement = insert_entry(
        &pool,
        NewEntry {
            customer,
            kind: "receipt",
            amount: dec!(-50.00),
            sale: None,
            movement: None,
            note: None,
        },
    )
    .await;
    assert!(
        receipt_without_movement.is_err(),
        "a receipt without a movement was stored"
    );

    // A charge cannot also claim a movement: it never moved money.
    let charge_with_movement = insert_entry(
        &pool,
        NewEntry {
            customer,
            kind: "sale_charge",
            amount: dec!(100.00),
            sale: Some(sale),
            movement: Some(movement),
            note: None,
        },
    )
    .await;
    assert!(
        charge_with_movement.is_err(),
        "a charge pointing at a movement was stored"
    );
}

#[sqlx::test]
async fn the_ledger_cannot_be_rewritten(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let entry = insert_entry(&pool, NewEntry::charge(customer, sale, dec!(100.00)))
        .await
        .expect("charge");

    let update = sqlx::query("UPDATE customer_account_entries SET amount = $2 WHERE id = $1")
        .bind(entry)
        .bind(dec!(10.00))
        .execute(&pool)
        .await;
    assert!(update.is_err(), "an entry was updated");

    let delete = sqlx::query("DELETE FROM customer_account_entries WHERE id = $1")
        .bind(entry)
        .execute(&pool)
        .await;
    assert!(delete.is_err(), "an entry was deleted");

    let amount: Decimal =
        sqlx::query_scalar("SELECT amount FROM customer_account_entries WHERE id = $1")
            .bind(entry)
            .fetch_one(&pool)
            .await
            .expect("row still there");
    assert_eq!(amount, dec!(100.00));
}

#[sqlx::test]
async fn a_sale_is_charged_to_the_account_once(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;

    insert_entry(&pool, NewEntry::charge(customer, sale, dec!(100.00)))
        .await
        .expect("first charge");

    let second = insert_entry(&pool, NewEntry::charge(customer, sale, dec!(100.00))).await;
    assert!(second.is_err(), "the same sale was charged twice");
}

#[sqlx::test]
async fn a_wallet_movement_backs_at_most_one_entry(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let movement = seed_account_payment(&pool, customer, dec!(100.00)).await;

    insert_entry(&pool, NewEntry::receipt(customer, movement, dec!(40.00)))
        .await
        .expect("first receipt");

    let second = insert_entry(&pool, NewEntry::receipt(customer, movement, dec!(40.00))).await;
    assert!(second.is_err(), "one movement backed two entries");
}

#[sqlx::test]
async fn only_a_receipt_can_be_allocated_to_a_sale(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let charge = insert_entry(&pool, NewEntry::charge(customer, sale, dec!(100.00)))
        .await
        .expect("charge");

    let result = allocate(&pool, charge, sale, dec!(10.00)).await;
    assert!(result.is_err(), "a charge was allocated");
}

#[sqlx::test]
async fn an_allocation_cannot_exceed_its_receipt(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let first = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let second = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let movement = seed_account_payment(&pool, customer, dec!(50.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let receipt = insert_entry(&mut *tx, NewEntry::receipt(customer, movement, dec!(50.00)))
        .await
        .expect("receipt");

    // Each row fits on its own; together they do not. Only the deferred
    // constraint sees that, and only at commit.
    allocate(&mut *tx, receipt, first, dec!(30.00))
        .await
        .expect("first allocation");
    allocate(&mut *tx, receipt, second, dec!(30.00))
        .await
        .expect("second allocation");

    let commit = tx.commit().await;
    assert!(commit.is_err(), "a receipt paid more than it collected");
}

#[sqlx::test]
async fn an_allocation_cannot_pay_another_customers_sale(pool: PgPool) {
    let ana = seed_customer(&pool, "Ana").await;
    let beto = seed_customer(&pool, "Beto").await;
    let beto_sale = seed_completed_sale(&pool, beto, dec!(100.00)).await;
    let movement = seed_account_payment(&pool, ana, dec!(100.00)).await;

    let receipt = insert_entry(&pool, NewEntry::receipt(ana, movement, dec!(100.00)))
        .await
        .expect("receipt");

    let result = allocate(&pool, receipt, beto_sale, dec!(50.00)).await;
    assert!(result.is_err(), "a customer paid somebody else's sale");
}

#[sqlx::test]
async fn an_allocation_cannot_pay_a_sale_that_is_not_completed(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let draft = seed_draft_sale(&pool).await;
    let movement = seed_account_payment(&pool, customer, dec!(100.00)).await;

    let receipt = insert_entry(&pool, NewEntry::receipt(customer, movement, dec!(100.00)))
        .await
        .expect("receipt");

    let result = allocate(&pool, receipt, draft, dec!(50.00)).await;
    assert!(result.is_err(), "a draft sale was paid from the account");
}

// --- The write side -----------------------------------------------------

/// A draft that already has a customer: the state the POS is in while the
/// cashier is still adding items. The shared `seed_draft_sale` cannot serve a
/// charge test — its sale has no customer, and a customerless sale is
/// rejected as somebody else's before its status is ever looked at.
async fn seed_customer_draft_sale(pool: &PgPool, customer_id: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sales (id, status, created_by, customer_id) VALUES ($1, 'draft', $2, $3)",
    )
    .bind(id)
    .bind(Uuid::now_v7())
    .bind(customer_id)
    .execute(pool)
    .await
    .expect("draft sale");
    id
}

#[sqlx::test]
async fn charging_a_sale_raises_the_debt(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");
    tx.commit().await.expect("commit");

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(100.00));
    assert_eq!(position.outstanding_total, dec!(100.00));
    assert_eq!(position.available_credit, Decimal::ZERO);
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn a_receipt_collects_money_and_pays_the_sale(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let movement = seed_account_payment(&pool, customer, dec!(60.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");
    repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: movement,
            amount: dec!(60.00),
            allocations: &[(sale, dec!(60.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await
    .expect("receipt");
    tx.commit().await.expect("commit");

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(40.00));
    assert_eq!(position.available_credit, Decimal::ZERO);
    assert_eq!(position.outstanding_total, dec!(40.00));
    assert!(position.is_consistent());

    let debts = repository::outstanding_by_sale(&pool, customer)
        .await
        .expect("debts");
    assert_eq!(debts.len(), 1);
    assert_eq!(debts[0].allocated, dec!(60.00));
}

#[sqlx::test]
async fn a_receipt_can_leave_money_unapplied(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let movement = seed_account_payment(&pool, customer, dec!(150.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");
    repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: movement,
            amount: dec!(150.00),
            allocations: &[(sale, dec!(100.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await
    .expect("receipt");
    tx.commit().await.expect("commit");

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(-50.00));
    assert_eq!(position.available_credit, dec!(50.00));
    assert_eq!(position.outstanding_total, Decimal::ZERO);
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn a_replayed_receipt_returns_the_first_one(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let wallet = wallets::create_wallet(&pool, "Till").await.expect("wallet");
    let method = wallets::create_method(
        &pool,
        wallets::NewMethod {
            name: "Cash",
            wallet_id: wallet,
        },
    )
    .await
    .expect("method");

    // One request, sent twice with the same idempotency key: the replay must
    // be decided by the key, not by anything about the money, and it is the
    // service that owns that answer.
    let first = service::collect(
        &pool,
        customer,
        service::CollectInput {
            payment_method_id: method,
            amount: dec!(60.00),
            allocations: &[],
            idempotency_key: Some("till-close"),
            note: None,
            actor: Uuid::now_v7(),
        },
    )
    .await
    .expect("first receipt");
    assert!(!first.replayed);

    let second = service::collect(
        &pool,
        customer,
        service::CollectInput {
            payment_method_id: method,
            amount: dec!(60.00),
            allocations: &[],
            idempotency_key: Some("till-close"),
            note: None,
            actor: Uuid::now_v7(),
        },
    )
    .await
    .expect("replay");
    assert!(second.replayed);
    assert_eq!(second.entry_id, first.entry_id);
    assert_eq!(second.wallet_movement_id, first.wallet_movement_id);

    let receipts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1 AND kind = 'receipt'",
    )
    .bind(customer)
    .fetch_one(&pool)
    .await
    .expect("receipt count");
    assert_eq!(receipts, 1);

    // The service owns the replay; the repository underneath keeps only the
    // constraint backstop, so a duplicate key that bypasses the service is
    // refused instead of silently answered.
    let movement = seed_account_payment(&pool, customer, dec!(60.00)).await;
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result = repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: movement,
            amount: dec!(60.00),
            allocations: &[],
            idempotency_key: Some("till-close"),
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await;
    tx.rollback().await.expect("rollback");
    assert!(matches!(
        result,
        Err(repository::RepoError::AlreadyRecorded)
    ));

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(-60.00));
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn a_receipt_cannot_allocate_more_than_the_sale_owes(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");
    tx.commit().await.expect("commit");

    let movement = seed_account_payment(&pool, customer, dec!(100.00)).await;
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result = repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: movement,
            amount: dec!(100.00),
            allocations: &[(sale, dec!(150.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await;
    assert!(matches!(
        result,
        Err(repository::RepoError::OutstandingExceeded { .. })
    ));
    tx.rollback().await.expect("rollback");

    // The rejection must leave nothing behind: the ledger is append-only, so
    // half a receipt could never be taken back.
    let receipts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1 AND kind = 'receipt'",
    )
    .bind(customer)
    .fetch_one(&pool)
    .await
    .expect("receipt count");
    assert_eq!(receipts, 0);

    let allocations: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM customer_account_allocations a
        JOIN customer_account_entries e ON e.id = a.entry_id
        WHERE e.customer_id = $1
        "#,
    )
    .bind(customer)
    .fetch_one(&pool)
    .await
    .expect("allocation count");
    assert_eq!(allocations, 0);
}

#[sqlx::test]
async fn a_receipt_cannot_allocate_more_than_it_collected(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let first = seed_completed_sale(&pool, customer, dec!(200.00)).await;
    let second = seed_completed_sale(&pool, customer, dec!(200.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, first, dec!(200.00), Uuid::now_v7())
        .await
        .expect("first charge");
    repository::record_charge(
        &mut tx,
        &lock_customer,
        second,
        dec!(200.00),
        Uuid::now_v7(),
    )
    .await
    .expect("second charge");
    tx.commit().await.expect("commit");

    let movement = seed_account_payment(&pool, customer, dec!(100.00)).await;
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result = repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: movement,
            amount: dec!(100.00),
            allocations: &[(first, dec!(100.00)), (second, dec!(100.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await;
    assert!(matches!(
        result,
        Err(repository::RepoError::ReceiptOverAllocated { .. })
    ));
    tx.rollback().await.expect("rollback");

    let receipts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1 AND kind = 'receipt'",
    )
    .bind(customer)
    .fetch_one(&pool)
    .await
    .expect("receipt count");
    assert_eq!(receipts, 0);

    let allocations: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM customer_account_allocations a
        JOIN customer_account_entries e ON e.id = a.entry_id
        WHERE e.customer_id = $1
        "#,
    )
    .bind(customer)
    .fetch_one(&pool)
    .await
    .expect("allocation count");
    assert_eq!(allocations, 0);
}

#[sqlx::test]
async fn an_amount_with_three_decimals_is_rejected(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result =
        repository::record_charge(&mut tx, &lock_customer, sale, dec!(10.005), Uuid::now_v7())
            .await;
    assert!(matches!(
        result,
        Err(repository::RepoError::TooManyDecimals { .. })
    ));
    tx.rollback().await.expect("rollback");

    // `numeric(14, 2)` would have rounded the third decimal away; the rejection
    // is the point.
    let entries: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1")
            .bind(customer)
            .fetch_one(&pool)
            .await
            .expect("entry count");
    assert_eq!(entries, 0);
}

#[sqlx::test]
async fn a_charge_on_another_customers_sale_is_rejected(pool: PgPool) {
    let ana = seed_customer(&pool, "Ana").await;
    let beto = seed_customer(&pool, "Beto").await;
    let beto_sale = seed_completed_sale(&pool, beto, dec!(100.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let result =
        repository::record_charge(&mut tx, &lock_ana, beto_sale, dec!(100.00), Uuid::now_v7())
            .await;
    assert!(matches!(
        result,
        Err(repository::RepoError::SaleOfAnotherCustomer)
    ));
    tx.rollback().await.expect("rollback");
}

#[sqlx::test]
async fn a_charge_on_a_draft_sale_is_rejected(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let draft = seed_customer_draft_sale(&pool, customer).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result =
        repository::record_charge(&mut tx, &lock_customer, draft, dec!(100.00), Uuid::now_v7())
            .await;
    assert!(matches!(
        result,
        Err(repository::RepoError::SaleNotChargeable)
    ));
    tx.rollback().await.expect("rollback");
}

#[sqlx::test]
async fn the_same_sale_cannot_be_charged_twice(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
        .await
        .expect("first charge");
    tx.commit().await.expect("commit");

    // The typed error, not a raw unique-index violation leaking out.
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let second =
        repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
            .await;
    assert!(matches!(second, Err(repository::RepoError::AlreadyCharged)));
    tx.rollback().await.expect("rollback");

    let charges: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_entries WHERE sale_id = $1 AND kind = 'sale_charge'",
    )
    .bind(sale)
    .fetch_one(&pool)
    .await
    .expect("charge count");
    assert_eq!(charges, 1);
}

/// One collection attempt in its own transaction. The timeout is what turns a
/// lock that never comes into a failed test instead of a process that hangs.
async fn collect_within_ten_seconds(
    pool: PgPool,
    customer: Uuid,
    sale: Uuid,
    movement: Uuid,
) -> Result<(), repository::RepoError> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut tx = pool.begin().await.expect("transaction");
        let lock_customer = repository::lock_customer(&mut tx, customer)
            .await
            .expect("lock");
        let result = repository::record_receipt(
            &mut tx,
            &lock_customer,
            repository::NewReceipt {
                wallet_movement_id: movement,
                amount: dec!(60.00),
                allocations: &[(sale, dec!(60.00))],
                idempotency_key: None,
                idempotency_hash: None,
                note: None,
                created_by: Uuid::now_v7(),
            },
        )
        .await;
        if result.is_ok() {
            tx.commit().await.expect("commit");
        } else {
            tx.rollback().await.expect("rollback");
        }
        result.map(|_| ())
    })
    .await
    .expect("receipt within 10 s")
}

#[sqlx::test]
async fn two_concurrent_receipts_cannot_over_collect(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");
    tx.commit().await.expect("commit");

    let movement_a = seed_account_payment(&pool, customer, dec!(60.00)).await;
    let movement_b = seed_account_payment(&pool, customer, dec!(60.00)).await;

    // Two connections, two transactions: only the advisory lock can serialize
    // them, and this test is the proof that it does.
    let pool_a = pool.clone();
    let first = tokio::spawn(async move {
        collect_within_ten_seconds(pool_a, customer, sale, movement_a).await
    });
    let pool_b = pool.clone();
    let second = tokio::spawn(async move {
        collect_within_ten_seconds(pool_b, customer, sale, movement_b).await
    });

    let first = first.await.expect("task a");
    let second = second.await.expect("task b");

    let collected = [first, second].iter().filter(|r| r.is_ok()).count();
    assert_eq!(collected, 1, "two concurrent receipts both collected");

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(40.00));
    assert_eq!(position.available_credit, Decimal::ZERO);
    assert_eq!(position.outstanding_total, dec!(40.00));
    assert!(position.is_consistent());

    let debts = repository::outstanding_by_sale(&pool, customer)
        .await
        .expect("debts");
    assert_eq!(debts.len(), 1);
    assert_eq!(debts[0].allocated, dec!(60.00));
}

#[sqlx::test]
async fn a_receipt_cannot_disagree_with_its_wallet_movement(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let movement = seed_account_payment(&pool, customer, dec!(100.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result = repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: movement,
            amount: dec!(60.00),
            allocations: &[(sale, dec!(60.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await;

    assert!(
        matches!(
            result,
            Err(repository::RepoError::ReceiptDoesNotMatchMovement { .. })
        ),
        "a receipt recorded money the movement did not carry"
    );
    tx.rollback().await.expect("rollback");

    let entries: i64 = sqlx::query_scalar("SELECT count(*) FROM customer_account_entries")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(entries, 0, "the rejected receipt left an entry behind");
}

// --- Credit notes -------------------------------------------------------

/// A note document the ledger can point at. The ledger only needs the note to
/// exist for this sale; how its total splits between debt and cash belongs to
/// the credit-note slice that writes it.
async fn seed_credit_note(pool: &PgPool, sale_id: Uuid, total: Decimal) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO credit_notes (id, sale_id, total, reason, created_by) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(sale_id)
    .bind(total)
    .bind("wrong price charged")
    .bind(Uuid::now_v7())
    .execute(pool)
    .await
    .expect("credit note");
    id
}

#[sqlx::test]
async fn a_credit_note_cancels_debt_and_lowers_the_outstanding(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let note = seed_credit_note(&pool, sale, dec!(30.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");
    repository::record_credit_note(
        &mut tx,
        &lock_customer,
        sale,
        note,
        dec!(30.00),
        Uuid::now_v7(),
    )
    .await
    .expect("credit note");
    tx.commit().await.expect("commit");

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(70.00));
    assert_eq!(position.available_credit, Decimal::ZERO);
    assert_eq!(position.outstanding_total, dec!(70.00));
    assert!(position.is_consistent());

    let debts = repository::outstanding_by_sale(&pool, customer)
        .await
        .expect("debts");
    assert_eq!(debts.len(), 1);
    assert_eq!(debts[0].cancelled, dec!(30.00));
    assert_eq!(debts[0].outstanding, dec!(70.00));
}

#[sqlx::test]
async fn a_credit_note_cannot_cancel_more_than_the_sale_owes(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let note = seed_credit_note(&pool, sale, dec!(150.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");
    let result = repository::record_credit_note(
        &mut tx,
        &lock_customer,
        sale,
        note,
        dec!(150.00),
        Uuid::now_v7(),
    )
    .await;
    assert!(matches!(
        result,
        Err(repository::RepoError::OutstandingExceeded {
            requested,
            outstanding
        }) if requested == dec!(150.00) && outstanding == dec!(100.00)
    ));
    tx.rollback().await.expect("rollback");

    // Cancelling debt that does not exist must leave no entry behind.
    let notes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1 AND kind = 'credit_note'",
    )
    .bind(customer)
    .fetch_one(&pool)
    .await
    .expect("note count");
    assert_eq!(notes, 0);
}

#[sqlx::test]
async fn a_credit_note_cannot_cancel_another_customers_debt(pool: PgPool) {
    let ana = seed_customer(&pool, "Ana").await;
    let beto = seed_customer(&pool, "Beto").await;
    let beto_sale = seed_completed_sale(&pool, beto, dec!(100.00)).await;
    let note = seed_credit_note(&pool, beto_sale, dec!(30.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let result = repository::record_credit_note(
        &mut tx,
        &lock_ana,
        beto_sale,
        note,
        dec!(30.00),
        Uuid::now_v7(),
    )
    .await;
    assert!(matches!(
        result,
        Err(repository::RepoError::SaleOfAnotherCustomer)
    ));
    tx.rollback().await.expect("rollback");
}

#[sqlx::test]
async fn a_credit_note_is_recorded_once(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let note = seed_credit_note(&pool, sale, dec!(30.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");
    repository::record_credit_note(
        &mut tx,
        &lock_customer,
        sale,
        note,
        dec!(30.00),
        Uuid::now_v7(),
    )
    .await
    .expect("first record");
    tx.commit().await.expect("commit");

    // The replay asks for less than the sale still owes, so only the note's
    // own identity can refuse it.
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let second = repository::record_credit_note(
        &mut tx,
        &lock_customer,
        sale,
        note,
        dec!(10.00),
        Uuid::now_v7(),
    )
    .await;
    assert!(matches!(
        second,
        Err(repository::RepoError::AlreadyRecorded)
    ));
    tx.rollback().await.expect("rollback");

    let notes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1 AND kind = 'credit_note'",
    )
    .bind(customer)
    .fetch_one(&pool)
    .await
    .expect("note count");
    assert_eq!(notes, 1);
}

// --- Credit refunds -----------------------------------------------------

#[sqlx::test]
async fn a_credit_refund_returns_money_and_clears_the_credit(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let collected = seed_account_payment(&pool, customer, dec!(150.00)).await;
    let refunded = seed_account_payment_refund(&pool, customer, dec!(50.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");
    repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: collected,
            amount: dec!(150.00),
            allocations: &[(sale, dec!(100.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await
    .expect("receipt");
    repository::record_credit_refund(
        &mut tx,
        &lock_customer,
        refunded,
        dec!(50.00),
        Some("customer asked for the credit back"),
        Uuid::now_v7(),
    )
    .await
    .expect("refund");
    tx.commit().await.expect("commit");

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, Decimal::ZERO);
    assert_eq!(position.available_credit, Decimal::ZERO);
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn a_credit_refund_cannot_exceed_the_usable_credit(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let movement = seed_account_payment_refund(&pool, customer, dec!(10.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");
    tx.commit().await.expect("commit");

    // The customer owes 100 and holds nothing: debt is not money the shop can
    // hand back.
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result = repository::record_credit_refund(
        &mut tx,
        &lock_customer,
        movement,
        dec!(10.00),
        None,
        Uuid::now_v7(),
    )
    .await;
    assert!(matches!(
        result,
        Err(repository::RepoError::CreditRefundExceedsCredit {
            available,
            ..
        }) if available == Decimal::ZERO
    ));
    tx.rollback().await.expect("rollback");

    let refunds: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1 AND kind = 'credit_refund'",
    )
    .bind(customer)
    .fetch_one(&pool)
    .await
    .expect("refund count");
    assert_eq!(refunds, 0);
}

#[sqlx::test]
async fn a_credit_refund_is_recorded_once_per_movement(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let collected = seed_account_payment(&pool, customer, dec!(150.00)).await;
    let refunded = seed_account_payment_refund(&pool, customer, dec!(30.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");
    repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: collected,
            amount: dec!(150.00),
            allocations: &[(sale, dec!(100.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await
    .expect("receipt");
    repository::record_credit_refund(
        &mut tx,
        &lock_customer,
        refunded,
        dec!(30.00),
        None,
        Uuid::now_v7(),
    )
    .await
    .expect("first refund");
    tx.commit().await.expect("commit");

    // The first refund consumed part of the credit, so affordability alone
    // could no longer tell this apart from a fresh refund: the movement is
    // what identifies the replay.
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let second = repository::record_credit_refund(
        &mut tx,
        &lock_customer,
        refunded,
        dec!(30.00),
        None,
        Uuid::now_v7(),
    )
    .await;
    assert!(matches!(
        second,
        Err(repository::RepoError::AlreadyRecorded)
    ));
    tx.rollback().await.expect("rollback");

    let refunds: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1 AND kind = 'credit_refund'",
    )
    .bind(customer)
    .fetch_one(&pool)
    .await
    .expect("refund count");
    assert_eq!(refunds, 1);
}

#[sqlx::test]
async fn refunded_credit_cannot_be_allocated_again(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(150.00)).await;

    // 150 collected and nothing allocated: the whole amount is usable credit.
    let collected = seed_account_payment(&pool, customer, dec!(150.00)).await;
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let receipt = repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: collected,
            amount: dec!(150.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await
    .expect("receipt")
    .entry_id;
    tx.commit().await.expect("commit");

    // 30 of that money is handed back, so only 120 may still pay a sale.
    let refunded = seed_account_payment_refund(&pool, customer, dec!(30.00)).await;
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_credit_refund(
        &mut tx,
        &lock_customer,
        refunded,
        dec!(30.00),
        None,
        Uuid::now_v7(),
    )
    .await
    .expect("refund");
    tx.commit().await.expect("commit");

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(150.00), Uuid::now_v7())
        .await
        .expect("charge");
    tx.commit().await.expect("commit");

    // Each individual ceiling passes: the receipt collected 150 and the sale
    // owes 150. Only the customer-level credit says 30 of it is already gone.
    let mut tx = pool.begin().await.expect("transaction");
    let result = repository::allocate(&mut tx, receipt, sale, dec!(150.00)).await;
    assert!(
        matches!(
            result,
            Err(repository::RepoError::AllocationExceedsCredit { .. })
        ),
        "allocated money that had already been handed back"
    );
    tx.rollback().await.expect("rollback");

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.available_credit, dec!(120.00));
    assert_eq!(
        position.balance,
        position.outstanding_total - position.available_credit
    );
}

/// One receipt may back a sale only once. The batch path checks that set in
/// memory; the single allocation path relies on the unique constraint, which
/// must surface as `DuplicateAllocation` and not as a `500`.
#[sqlx::test]
async fn allocating_the_same_sale_twice_is_a_typed_conflict(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let collected = seed_account_payment(&pool, customer, dec!(100.00)).await;
    let actor = Uuid::now_v7();

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let receipt = repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: collected,
            amount: dec!(100.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .expect("receipt")
    .entry_id;
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), actor)
        .await
        .expect("charge");

    repository::allocate(&mut tx, receipt, sale, dec!(40.00))
        .await
        .expect("first allocation");

    // Half the receipt is still free and the sale still owes half, so the caps
    // pass and only the once-per-sale constraint can reject this one.
    let second = repository::allocate(&mut tx, receipt, sale, dec!(40.00)).await;
    assert!(
        matches!(
            second,
            Err(repository::RepoError::DuplicateAllocation { sale_id }) if sale_id == sale
        ),
        "second allocation of the same sale: {second:?}"
    );
    tx.rollback().await.expect("rollback");
}

// --- The review advisories -----------------------------------------------

/// A wallet movement that collected part of a sale at the till. The account's
/// charge may only name the part of the total this movement did not collect,
/// and the sale kinds are also what a receipt must never be backed by.
async fn seed_sale_payment(pool: &PgPool, sale_id: Uuid, amount: Decimal) -> Uuid {
    let wallet = Uuid::now_v7();
    let method = Uuid::now_v7();
    let movement = Uuid::now_v7();
    let suffix = Uuid::new_v4();

    sqlx::query("INSERT INTO wallets (id, name) VALUES ($1, $2)")
        .bind(wallet)
        .bind(format!("Wallet {suffix}"))
        .execute(pool)
        .await
        .expect("wallet");
    sqlx::query("INSERT INTO payment_methods (id, name, wallet_id) VALUES ($1, $2, $3)")
        .bind(method)
        .bind(format!("Method {suffix}"))
        .bind(wallet)
        .execute(pool)
        .await
        .expect("method");
    sqlx::query(
        r#"
        INSERT INTO wallet_movements (id, wallet_id, kind, amount, sale_id, payment_method_id)
        VALUES ($1, $2, 'sale_payment', $3, $4, $5)
        "#,
    )
    .bind(movement)
    .bind(wallet)
    .bind(amount)
    .bind(sale_id)
    .bind(method)
    .execute(pool)
    .await
    .expect("sale payment");

    movement
}

#[sqlx::test]
async fn a_charge_cannot_exceed_the_unpaid_part_of_the_sale(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    seed_sale_payment(&pool, sale, dec!(60.00)).await;

    // 60 of the 100 were collected at the till, so only 40 may go on the
    // account: charging the collected part again would bill the customer for
    // money they already handed over.
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result =
        repository::record_charge(&mut tx, &lock_customer, sale, dec!(50.00), Uuid::now_v7()).await;
    assert!(matches!(
        result,
        Err(repository::RepoError::ChargeExceedsSaleTotal { requested, available })
            if requested == dec!(50.00) && available == dec!(40.00)
    ));
    tx.rollback().await.expect("rollback");

    // The unpaid part is exactly what a charge may carry.
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(40.00), Uuid::now_v7())
        .await
        .expect("charge of the unpaid part");
    tx.commit().await.expect("commit");
}

#[sqlx::test]
async fn a_charge_cannot_exceed_a_sale_without_payments(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result =
        repository::record_charge(&mut tx, &lock_customer, sale, dec!(150.00), Uuid::now_v7())
            .await;
    assert!(matches!(
        result,
        Err(repository::RepoError::ChargeExceedsSaleTotal { requested, available })
            if requested == dec!(150.00) && available == dec!(100.00)
    ));
    tx.rollback().await.expect("rollback");

    let charges: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_entries WHERE sale_id = $1 AND kind = 'sale_charge'",
    )
    .bind(sale)
    .fetch_one(&pool)
    .await
    .expect("charge count");
    assert_eq!(charges, 0);
}

#[sqlx::test]
async fn a_credit_note_must_belong_to_the_sale_it_cancels(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let charged = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let other = seed_completed_sale(&pool, customer, dec!(100.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(
        &mut tx,
        &lock_customer,
        charged,
        dec!(100.00),
        Uuid::now_v7(),
    )
    .await
    .expect("charge");
    repository::record_charge(&mut tx, &lock_customer, other, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");
    tx.commit().await.expect("commit");

    // Both sales owe enough, so the only thing this entry can be refused for
    // is the document: the note is about the first sale, not the second.
    let note = seed_credit_note(&pool, charged, dec!(30.00)).await;
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result = repository::record_credit_note(
        &mut tx,
        &lock_customer,
        other,
        note,
        dec!(30.00),
        Uuid::now_v7(),
    )
    .await;
    assert!(matches!(
        result,
        Err(repository::RepoError::CreditNoteMismatch)
    ));
    tx.rollback().await.expect("rollback");

    let notes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1 AND kind = 'credit_note'",
    )
    .bind(customer)
    .fetch_one(&pool)
    .await
    .expect("note count");
    assert_eq!(notes, 0);
}

#[sqlx::test]
async fn a_credit_note_cannot_cancel_more_than_the_note_carries(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let note = seed_credit_note(&pool, sale, dec!(20.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");
    let result = repository::record_credit_note(
        &mut tx,
        &lock_customer,
        sale,
        note,
        dec!(30.00),
        Uuid::now_v7(),
    )
    .await;
    assert!(matches!(
        result,
        Err(repository::RepoError::CreditNoteExceeded { requested, available })
            if requested == dec!(30.00) && available == dec!(20.00)
    ));
    tx.rollback().await.expect("rollback");

    let notes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1 AND kind = 'credit_note'",
    )
    .bind(customer)
    .fetch_one(&pool)
    .await
    .expect("note count");
    assert_eq!(notes, 0);
}

#[sqlx::test]
async fn a_receipt_cannot_name_the_same_sale_twice(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let movement = seed_account_payment(&pool, customer, dec!(60.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result = repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: movement,
            amount: dec!(60.00),
            // Both rows fit every per-row ceiling; only the repetition is
            // wrong, and it must be refused before the entry is written.
            allocations: &[(sale, dec!(30.00)), (sale, dec!(30.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await;
    assert!(matches!(
        result,
        Err(repository::RepoError::DuplicateAllocation { sale_id }) if sale_id == sale
    ));
    tx.rollback().await.expect("rollback");

    let receipts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1 AND kind = 'receipt'",
    )
    .bind(customer)
    .fetch_one(&pool)
    .await
    .expect("receipt count");
    assert_eq!(receipts, 0, "the rejected receipt left an entry behind");
}

#[sqlx::test]
async fn a_receipt_cannot_be_backed_by_a_sale_payment(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let movement = seed_sale_payment(&pool, sale, dec!(60.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result = repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: movement,
            amount: dec!(60.00),
            allocations: &[(sale, dec!(60.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await;
    assert!(matches!(
        result,
        Err(repository::RepoError::MovementNotFromAnAccount { kind })
            if kind == "sale_payment"
    ));
    tx.rollback().await.expect("rollback");

    let entries: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1")
            .bind(customer)
            .fetch_one(&pool)
            .await
            .expect("entry count");
    assert_eq!(entries, 0, "the rejected receipt left an entry behind");
}

#[sqlx::test]
async fn a_receipt_backed_by_another_customers_movement_is_rejected(pool: PgPool) {
    let ana = seed_customer(&pool, "Ana").await;
    let beto = seed_customer(&pool, "Beto").await;
    let movement = seed_account_payment(&pool, beto, dec!(60.00)).await;

    // The money exists, the amount agrees and the kind is not the till's own
    // accounting of a sale: only the customer binding can refuse this, and it
    // is the one a receipt cannot live without — collecting Beto's money
    // against Ana's debt would move money between two people's accounts.
    let mut tx = pool.begin().await.expect("transaction");
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let result = repository::record_receipt(
        &mut tx,
        &lock_ana,
        repository::NewReceipt {
            wallet_movement_id: movement,
            amount: dec!(60.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await;
    assert!(
        matches!(
            result,
            Err(repository::RepoError::MovementOfAnotherCustomer)
        ),
        "a receipt was backed by another customer's movement"
    );
    tx.rollback().await.expect("rollback");

    // The rejection must leave nothing behind: no entry for Ana, and Beto's
    // movement still backs nothing.
    let entries: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1")
            .bind(ana)
            .fetch_one(&pool)
            .await
            .expect("entry count");
    assert_eq!(entries, 0, "the rejected receipt left an entry behind");

    let backing: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_entries WHERE wallet_movement_id = $1",
    )
    .bind(movement)
    .fetch_one(&pool)
    .await
    .expect("backing count");
    assert_eq!(backing, 0);
}

#[sqlx::test]
async fn allocating_a_receipt_succeeds_and_moves_the_debt(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let movement = seed_account_payment(&pool, customer, dec!(60.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let receipt = repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: movement,
            amount: dec!(60.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await
    .expect("receipt");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");

    // The success path `allocate` never had: money already collected, pointed
    // at the sale it pays after the fact.
    repository::allocate(&mut tx, receipt.entry_id, sale, dec!(60.00))
        .await
        .expect("allocation");
    tx.commit().await.expect("commit");

    let allocations: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_allocations WHERE entry_id = $1 AND sale_id = $2",
    )
    .bind(receipt.entry_id)
    .bind(sale)
    .fetch_one(&pool)
    .await
    .expect("allocation count");
    assert_eq!(allocations, 1);

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(40.00));
    assert_eq!(position.available_credit, Decimal::ZERO);
    assert_eq!(position.outstanding_total, dec!(40.00));
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn the_outstanding_total_agrees_with_the_sale_list(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let first = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let second = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let movement = seed_account_payment(&pool, customer, dec!(60.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, first, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");
    repository::record_charge(
        &mut tx,
        &lock_customer,
        second,
        dec!(100.00),
        Uuid::now_v7(),
    )
    .await
    .expect("charge");
    repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: movement,
            amount: dec!(60.00),
            allocations: &[(first, dec!(40.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await
    .expect("receipt");
    tx.commit().await.expect("commit");

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    let debts = repository::outstanding_by_sale(&pool, customer)
        .await
        .expect("debts");

    // One statement, one snapshot: the scalar the position carries is the sum
    // of the rows the statement's own definition lists, so the two surfaces
    // cannot disagree.
    let listed: Decimal = debts.iter().map(|debt| debt.outstanding).sum();
    assert_eq!(position.outstanding_total, listed);
    assert_eq!(position.outstanding_total, dec!(140.00));
    assert!(position.is_consistent());

    // The statement service answers its position from the same single query
    // the full read runs — not from the rows it lists — so the two surfaces
    // cannot disagree; pin it end to end.
    let statement = service::account_statement(
        &pool,
        customer,
        organox::customer_accounts::model::StatementOrder::OldestFirst,
        100,
        0,
    )
    .await
    .expect("statement");
    assert_eq!(statement.position.outstanding_total, listed);
    assert_eq!(statement.position.balance, position.balance);
    assert_eq!(
        statement.position.available_credit,
        position.available_credit
    );
}

// --- The lightweight balances read --------------------------------------

/// The two-CTE read every write guard uses must agree with the full five-CTE
/// position on exactly the two fields it answers. The ledger below carries
/// every balance-moving kind — charges, a receipt with allocations, a credit
/// refund, a credit note, a credit note whose paid surplus is kept as customer
/// credit, and a sale the remaining credit was applied to — plus a fully
/// settled sale the debt list's `> 0` filter drops. (A sale over-allocated
/// into a negative outstanding cannot exist: the deferred
/// `customer_account_allocations_fit_the_sale` ceiling refuses it at commit,
/// which is what the test above this one proves.)
#[sqlx::test]
async fn the_light_balances_read_agrees_with_the_full_position_query(pool: PgPool) {
    let actor = Uuid::now_v7();
    let customer = seed_customer(&pool, "Luz").await;
    let first = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let second = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let collected = seed_account_payment(&pool, customer, dec!(150.00)).await;
    let refunded = seed_account_payment_refund(&pool, customer, dec!(20.00)).await;
    let note = seed_credit_note(&pool, second, dec!(30.00)).await;
    // A second note large enough that its surplus outlives the sale's debt:
    // it cancels the remaining 40.00 and keeps 30.00 as advance credit.
    let surplus_note = seed_credit_note(&pool, second, dec!(70.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, first, dec!(100.00), actor)
        .await
        .expect("first charge");
    repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: collected,
            amount: dec!(150.00),
            allocations: &[(first, dec!(100.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .expect("receipt");
    repository::record_credit_refund(
        &mut tx,
        &lock_customer,
        refunded,
        dec!(20.00),
        Some("customer asked for the credit back"),
        actor,
    )
    .await
    .expect("refund");

    // The second charge mirrors a checkout: one balances read gates it, and
    // that same reading caps the automatic credit application.
    let balances = repository::account_balances_in(&mut tx, customer)
        .await
        .expect("balances");
    repository::record_charge(&mut tx, &lock_customer, second, dec!(100.00), actor)
        .await
        .expect("second charge");
    let applied = repository::apply_available_credit(
        &mut tx,
        &lock_customer,
        second,
        dec!(100.00),
        balances.available_credit,
    )
    .await
    .expect("credit applied");
    assert_eq!(applied, balances.available_credit);

    repository::record_credit_note(&mut tx, &lock_customer, second, note, dec!(30.00), actor)
        .await
        .expect("note");

    // A credit note whose surplus becomes customer credit, written the way
    // the credit-note slice writes it: the note cancels the rest of the
    // sale's debt, then the paid surplus is kept as advance credit — the
    // `credit_note_credit` kind the light query counts specially.
    repository::record_credit_note(
        &mut tx,
        &lock_customer,
        second,
        surplus_note,
        dec!(40.00),
        actor,
    )
    .await
    .expect("surplus note cancels the rest");
    repository::record_credit_note_credit(
        &mut tx,
        &lock_customer,
        surplus_note,
        dec!(30.00),
        Some("surplus kept as credit"),
        actor,
    )
    .await
    .expect("surplus credit");
    tx.commit().await.expect("commit");

    // The ledger really carries every kind the two sums count.
    let kinds: Vec<(String, i64)> = sqlx::query_as(
        "SELECT kind::text, COUNT(*) FROM customer_account_entries WHERE customer_id = $1 GROUP BY kind ORDER BY kind",
    )
    .bind(customer)
    .fetch_all(&pool)
    .await
    .expect("kinds");
    assert_eq!(
        kinds,
        vec![
            ("credit_note".into(), 2),
            ("credit_note_credit".into(), 1),
            ("credit_refund".into(), 1),
            ("receipt".into(), 1),
            ("sale_charge".into(), 2),
        ]
    );

    // The agreement: the lightweight read and the full query, one snapshot.
    let mut tx = pool.begin().await.expect("transaction");
    let light = repository::account_balances_in(&mut tx, customer)
        .await
        .expect("light read");
    let full = repository::account_position_in(&mut tx, customer)
        .await
        .expect("full read");
    tx.commit().await.expect("commit");

    assert_eq!(light.balance, full.balance);
    assert_eq!(light.available_credit, full.available_credit);
    assert!(full.is_consistent());
}

/// What a refund answers must be what the ledger says on the next, separate
/// read — and joined with the outstanding it cannot have changed, it must
/// satisfy the ledger's invariant.
#[sqlx::test]
async fn a_credit_refund_answers_with_a_state_the_next_read_confirms(pool: PgPool) {
    let actor = Uuid::now_v7();
    let customer = seed_customer(&pool, "Rosa").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let collected = seed_account_payment(&pool, customer, dec!(150.00)).await;

    let wallet = Uuid::now_v7();
    let method = Uuid::now_v7();
    sqlx::query("INSERT INTO wallets (id, name) VALUES ($1, $2)")
        .bind(wallet)
        .bind("Refund wallet")
        .execute(&pool)
        .await
        .expect("wallet");
    sqlx::query("INSERT INTO payment_methods (id, name, wallet_id) VALUES ($1, $2, $3)")
        .bind(method)
        .bind("Refund method")
        .bind(wallet)
        .execute(&pool)
        .await
        .expect("method");

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), actor)
        .await
        .expect("charge");
    repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: collected,
            amount: dec!(150.00),
            allocations: &[(sale, dec!(100.00))],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .expect("receipt");
    tx.commit().await.expect("commit");

    let before = repository::account_position(&pool, customer)
        .await
        .expect("position before");

    let refunded = service::refund_credit(
        &pool,
        customer,
        service::RefundCreditInput {
            payment_method_id: method,
            amount: dec!(20.00),
            note: "credit back",
            idempotency_key: None,
            actor,
        },
    )
    .await
    .expect("refund");

    // A fresh read in its own transaction confirms the returned state.
    let after = repository::account_position(&pool, customer)
        .await
        .expect("position after");
    assert_eq!(refunded.balance, after.balance);
    assert_eq!(refunded.available_credit, after.available_credit);

    // The refund moved no document's debt: outstanding is what it was.
    assert_eq!(after.outstanding_total, before.outstanding_total);

    // What the response carries, joined with the outstanding it cannot have
    // changed, satisfies the ledger's invariant.
    let answered = organox::customer_accounts::model::AccountPosition {
        balance: refunded.balance,
        available_credit: refunded.available_credit,
        outstanding_total: after.outstanding_total,
    };
    assert!(answered.is_consistent());
}

#[sqlx::test]
async fn an_allocation_beyond_the_sale_charge_is_rejected_by_the_engine(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let movement = seed_account_payment(&pool, customer, dec!(60.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let receipt = insert_entry(&mut *tx, NewEntry::receipt(customer, movement, dec!(60.00)))
        .await
        .expect("receipt");

    // The sale carries no charge, so the allocation claims a debt that was
    // never on the account. The per-row checks pass — the receipt exists, the
    // sale is completed and belongs to the customer — and only the deferred
    // engine ceiling can refuse it, at commit.
    allocate(&mut *tx, receipt, sale, dec!(50.00))
        .await
        .expect("insert accepted before the constraint fires");

    let commit = tx.commit().await;
    assert!(
        commit.is_err(),
        "an allocation paid a sale that was never charged"
    );
}

// --- Credit limits ------------------------------------------------------

/// Set the customer's credit limit straight on the row. These tests exercise
/// the gate, not the registry route that writes the field, so the limit is
/// fixture state like the customer itself.
async fn set_credit_limit(pool: &PgPool, customer: Uuid, limit: Option<Decimal>) {
    sqlx::query("UPDATE customers SET credit_limit = $2 WHERE id = $1")
        .bind(customer)
        .bind(limit)
        .execute(pool)
        .await
        .expect("credit limit");
}

/// How many entries one customer's ledger carries: the "nothing was written"
/// assertion of every rejected gate below.
async fn entry_count(pool: &PgPool, customer: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1")
        .bind(customer)
        .fetch_one(pool)
        .await
        .expect("entry count")
}

#[sqlx::test]
async fn a_charge_beyond_the_credit_limit_is_rejected(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    set_credit_limit(&pool, customer, Some(dec!(100.00))).await;
    let sale = seed_completed_sale(&pool, customer, dec!(60.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(60.00), Uuid::now_v7())
        .await
        .expect("opening charge");
    tx.commit().await.expect("commit");

    // The customer owes 60 of a 100 limit, so 50 more does not fit: the
    // exposure after the sale would be 110, and the message names the 40
    // the customer still has available.
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result = repository::authorize_credit(&mut tx, &lock_customer, dec!(50.00)).await;
    assert!(matches!(
        result,
        Err(repository::RepoError::CreditLimitExceeded { requested, available })
            if requested == dec!(110.00) && available == dec!(40.00)
    ));
    tx.rollback().await.expect("rollback");

    // A gate authorizes; it never writes. The ledger still says one charge.
    assert_eq!(entry_count(&pool, customer).await, 1);
    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(60.00));
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn a_customer_without_a_limit_can_owe_any_amount(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(5000.00)).await;

    // NULL is the default and means no limit: the gate is the activity check
    // alone, and the account takes whatever the completion asks for.
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::authorize_credit(&mut tx, &lock_customer, dec!(5000.00))
        .await
        .expect("no limit to exceed");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(5000.00), Uuid::now_v7())
        .await
        .expect("charge");
    tx.commit().await.expect("commit");

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(5000.00));
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn a_zero_limit_is_cash_only(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    set_credit_limit(&pool, customer, Some(Decimal::ZERO)).await;

    // Zero is a limit, not the absence of one: the customer may buy, but
    // nothing on account.
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result = repository::authorize_credit(&mut tx, &lock_customer, dec!(1.00)).await;
    assert!(matches!(
        result,
        Err(repository::RepoError::CreditLimitExceeded { available, .. })
            if available == Decimal::ZERO
    ));
    tx.rollback().await.expect("rollback");
    assert_eq!(entry_count(&pool, customer).await, 0);

    // A customer holding money in the shop's favour is different: the charge
    // first spends that money, and only what it leaves over is credit. A
    // 30 charge against 50 held never asks for credit at all.
    let movement = seed_account_payment(&pool, customer, dec!(50.00)).await;
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: movement,
            amount: dec!(50.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await
    .expect("receipt");
    repository::authorize_credit(&mut tx, &lock_customer, dec!(30.00))
        .await
        .expect("money already in the customer's favour is not credit");
    tx.commit().await.expect("commit");

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(-50.00));
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn the_limit_counts_what_the_customer_already_owes(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    set_credit_limit(&pool, customer, Some(dec!(100.00))).await;
    let sale = seed_completed_sale(&pool, customer, dec!(60.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(60.00), Uuid::now_v7())
        .await
        .expect("opening charge");
    tx.commit().await.expect("commit");

    // The ceiling is on the exposure, not on the single sale: 40 still fits,
    // 41 does not, and the difference is exactly the debt already carried.
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::authorize_credit(&mut tx, &lock_customer, dec!(40.00))
        .await
        .expect("40 fits the remaining limit");
    let result = repository::authorize_credit(&mut tx, &lock_customer, dec!(41.00)).await;
    assert!(matches!(
        result,
        Err(repository::RepoError::CreditLimitExceeded { requested, available })
            if requested == dec!(101.00) && available == dec!(40.00)
    ));
    tx.rollback().await.expect("rollback");

    assert_eq!(entry_count(&pool, customer).await, 1);
}

#[sqlx::test]
async fn an_inactive_customer_cannot_be_charged(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    sqlx::query("UPDATE customers SET is_active = false WHERE id = $1")
        .bind(customer)
        .execute(&pool)
        .await
        .expect("deactivate");

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result = repository::authorize_credit(&mut tx, &lock_customer, dec!(50.00)).await;
    assert!(matches!(
        result,
        Err(repository::RepoError::CustomerInactive)
    ));
    tx.rollback().await.expect("rollback");

    assert_eq!(entry_count(&pool, customer).await, 0);
}

#[sqlx::test]
async fn lowering_the_limit_below_the_balance_blocks_only_new_credit(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(120.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(120.00), Uuid::now_v7())
        .await
        .expect("charge");
    tx.commit().await.expect("commit");

    set_credit_limit(&pool, customer, Some(dec!(100.00))).await;

    // The limit is now below the balance, and that is allowed: the operator
    // decided no NEW credit leaves the shop. The existing 120 is untouched —
    // lowering a number on the registry rewrites nothing on the ledger.
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let result = repository::authorize_credit(&mut tx, &lock_customer, dec!(1.00)).await;
    assert!(
        matches!(
            result,
            Err(repository::RepoError::CreditLimitExceeded { available, .. })
                if available == Decimal::ZERO
        ),
        "a new charge is blocked"
    );
    tx.rollback().await.expect("rollback");

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(120.00), "the existing debt stays");
    assert_eq!(entry_count(&pool, customer).await, 1);
    assert!(position.is_consistent());
}

/// Authorizing nothing is always allowed. A customer whose limit was lowered
/// below what they already owe is over it by definition, and a no-op charge
/// must not answer "refused": that sentence says nothing about this charge.
#[sqlx::test]
async fn authorizing_nothing_is_allowed_even_over_the_limit(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(120.00)).await;
    insert_entry(&pool, NewEntry::charge(customer, sale, dec!(120.00)))
        .await
        .expect("charge");

    sqlx::query("UPDATE customers SET credit_limit = 100.00 WHERE id = $1")
        .bind(customer)
        .execute(&pool)
        .await
        .expect("limit");

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::authorize_credit(&mut tx, &lock_customer, Decimal::ZERO)
        .await
        .expect("a zero charge needs no credit");

    let refused = repository::authorize_credit(&mut tx, &lock_customer, dec!(1.00)).await;
    assert!(
        matches!(
            refused,
            Err(repository::RepoError::CreditLimitExceeded { .. })
        ),
        "the limit stopped applying once the customer was already over it"
    );
    tx.rollback().await.expect("rollback");
}

/// The refusal sentence is part of what a reviewer and an operator read. It
/// names the exposure the charge would produce, never the charge itself: the
/// value it carries includes the balance the customer already had.
/// Plain `#[test]`: formatting a sentence needs no database, and paying for one
/// would hide that this assertion is about wording alone.
#[test]
fn the_refusal_sentence_names_the_exposure_not_the_charge() {
    let sentence = repository::RepoError::CreditLimitExceeded {
        requested: dec!(121.00),
        available: Decimal::ZERO,
    }
    .to_string();

    assert!(sentence.contains("the account would reach"), "{sentence}");
    assert!(sentence.contains("is available"), "{sentence}");
    assert!(
        !sentence.contains("the charge of"),
        "the sentence calls the post-charge exposure a charge: {sentence}"
    );
}

/// A negative amount is out of domain and every money writer rejects it, so the
/// gate must not bless it as "nothing to authorize": only an exact zero is a
/// no-op.
#[sqlx::test]
async fn a_negative_amount_is_not_authorized_as_nothing(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(120.00)).await;
    insert_entry(&pool, NewEntry::charge(customer, sale, dec!(120.00)))
        .await
        .expect("charge");
    sqlx::query("UPDATE customers SET credit_limit = 100.00 WHERE id = $1")
        .bind(customer)
        .execute(&pool)
        .await
        .expect("limit");

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let refused = repository::authorize_credit(&mut tx, &lock_customer, dec!(-1.00)).await;
    match refused {
        Err(repository::RepoError::CreditLimitExceeded {
            requested,
            available,
        }) => {
            // 120 already owed, minus the 1 the negative amount subtracts.
            assert_eq!(requested, dec!(119.00));
            // A 100 limit against 120 of exposure leaves nothing available.
            assert_eq!(available, Decimal::ZERO);
        }
        other => panic!("a negative amount slipped through the ceiling: {other:?}"),
    }
    tx.rollback().await.expect("rollback");
}

// --- Credit application --------------------------------------------------

/// The credit the account can spend is consumed oldest receipt first: a
/// sale that takes only part of the credit draws it all from the older
/// receipt, and the newer one keeps everything it collected.
#[sqlx::test]
async fn applying_credit_consumes_the_oldest_receipt_first(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;

    // Two advance receipts in two committed transactions: their `created_at`
    // values order them, and only that ordering decides which one pays.
    let older_movement = seed_account_payment(&pool, customer, dec!(50.00)).await;
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let older = repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: older_movement,
            amount: dec!(50.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await
    .expect("older receipt")
    .entry_id;
    tx.commit().await.expect("commit");

    let newer_movement = seed_account_payment(&pool, customer, dec!(30.00)).await;
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let newer = repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: newer_movement,
            amount: dec!(30.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await
    .expect("newer receipt")
    .entry_id;
    tx.commit().await.expect("commit");

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(100.00), Uuid::now_v7())
        .await
        .expect("charge");
    tx.commit().await.expect("commit");

    // The sale takes only 20 of the 80 the customer holds.
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let balances = repository::account_balances_in(&mut tx, customer)
        .await
        .expect("balances");
    let applied = repository::apply_available_credit(
        &mut tx,
        &lock_customer,
        sale,
        dec!(20.00),
        balances.available_credit,
    )
    .await
    .expect("credit applied");
    tx.commit().await.expect("commit");

    assert_eq!(applied, dec!(20.00));

    // The one allocation row names the older receipt; the newer one was
    // never touched.
    let (entry_id, amount): (Uuid, Decimal) = sqlx::query_as(
        "SELECT entry_id, amount FROM customer_account_allocations WHERE sale_id = $1",
    )
    .bind(sale)
    .fetch_one(&pool)
    .await
    .expect("allocation");
    assert_eq!((entry_id, amount), (older, dec!(20.00)));
    let newer_allocations: i64 =
        sqlx::query_scalar("SELECT count(*) FROM customer_account_allocations WHERE entry_id = $1")
            .bind(newer)
            .fetch_one(&pool)
            .await
            .expect("allocation count");
    assert_eq!(newer_allocations, 0, "the newer receipt paid first");

    // 80 collected, 20 spent on the sale: 60 stays usable, the sale keeps
    // owing 80, and the books balance.
    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.available_credit, dec!(60.00));
    assert_eq!(position.outstanding_total, dec!(80.00));
    assert_eq!(position.balance, dec!(20.00));
    assert_eq!(
        position.balance,
        position.outstanding_total - position.available_credit
    );
}

/// The application never exceeds the usable credit, even when the receipts
/// carry more: money already handed back as a refund sits inside the receipt's
/// own remainder, and only the customer-level ceiling can refuse it.
#[sqlx::test]
async fn applying_credit_never_exceeds_the_usable_credit(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(200.00)).await;

    // 150 collected, then 50 handed back while the balance is still in the
    // customer's favour (a refund is only allowed against money actually
    // held): the receipt now carries 150 of unallocated money, but only 100
    // of it is the customer's to spend.
    let collected = seed_account_payment(&pool, customer, dec!(150.00)).await;
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_receipt(
        &mut tx,
        &lock_customer,
        repository::NewReceipt {
            wallet_movement_id: collected,
            amount: dec!(150.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await
    .expect("receipt");
    tx.commit().await.expect("commit");

    let refunded = seed_account_payment_refund(&pool, customer, dec!(50.00)).await;
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_credit_refund(
        &mut tx,
        &lock_customer,
        refunded,
        dec!(50.00),
        None,
        Uuid::now_v7(),
    )
    .await
    .expect("refund");
    tx.commit().await.expect("commit");

    // Only now does the debt exist, larger than the credit that can pay it.
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(200.00), Uuid::now_v7())
        .await
        .expect("charge");
    tx.commit().await.expect("commit");

    // `up_to` is the whole charge and the sale owes all of it; only the
    // usable credit can stop the application at 100.
    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    let balances = repository::account_balances_in(&mut tx, customer)
        .await
        .expect("balances");
    let applied = repository::apply_available_credit(
        &mut tx,
        &lock_customer,
        sale,
        dec!(200.00),
        balances.available_credit,
    )
    .await
    .expect("credit applied");
    tx.commit().await.expect("commit");

    assert_eq!(
        applied,
        dec!(100.00),
        "the application spent refunded money"
    );

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.available_credit, Decimal::ZERO);
    assert_eq!(position.outstanding_total, dec!(100.00));
    assert_eq!(position.balance, dec!(100.00));
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn applying_credit_consumes_more_than_100_receipts_oldest_first(pool: PgPool) {
    let customer = seed_customer(&pool, "Ana").await;
    let sale = seed_completed_sale(&pool, customer, dec!(120.50)).await;
    let actor = Uuid::now_v7();

    let wallet = Uuid::now_v7();
    let method = Uuid::now_v7();
    sqlx::query("INSERT INTO wallets (id, name) VALUES ($1, 'Cash')")
        .bind(wallet)
        .execute(&pool)
        .await
        .expect("wallet");
    sqlx::query("INSERT INTO payment_methods (id, name, wallet_id) VALUES ($1, 'Cash', $2)")
        .bind(method)
        .bind(wallet)
        .execute(&pool)
        .await
        .expect("method");

    let mut tx = pool.begin().await.expect("transaction");
    for _ in 0..125 {
        let movement = Uuid::now_v7();
        sqlx::query(
            r#"
            INSERT INTO wallet_movements
                (id, wallet_id, kind, amount, customer_id, payment_method_id)
            VALUES ($1, $2, 'account_payment', $3, $4, $5)
            "#,
        )
        .bind(movement)
        .bind(wallet)
        .bind(dec!(1.00))
        .bind(customer)
        .bind(method)
        .execute(&mut *tx)
        .await
        .expect("movement");
        let lock_customer = repository::lock_customer(&mut tx, customer)
            .await
            .expect("lock");
        repository::record_receipt(
            &mut tx,
            &lock_customer,
            repository::NewReceipt {
                wallet_movement_id: movement,
                amount: dec!(1.00),
                allocations: &[],
                idempotency_key: None,
                idempotency_hash: None,
                note: None,
                created_by: actor,
            },
        )
        .await
        .expect("receipt");
    }
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock");
    repository::record_charge(&mut tx, &lock_customer, sale, dec!(120.50), actor)
        .await
        .expect("charge");
    tx.commit().await.expect("commit seed");

    let ordered_receipts: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM customer_account_entries
         WHERE customer_id = $1 AND kind = 'receipt'
         ORDER BY created_at, id",
    )
    .bind(customer)
    .fetch_all(&pool)
    .await
    .expect("ordered receipts");
    assert_eq!(ordered_receipts.len(), 125);

    let mut tx = pool.begin().await.expect("transaction");
    let lock_customer = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock customer");
    let balances = repository::account_balances_in(&mut tx, customer)
        .await
        .expect("balances");
    let applied = repository::apply_available_credit(
        &mut tx,
        &lock_customer,
        sale,
        dec!(120.50),
        balances.available_credit,
    )
    .await
    .expect("credit applied");
    tx.commit().await.expect("commit apply");

    assert_eq!(applied, dec!(120.50));

    let allocs: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT a.entry_id, a.amount
         FROM customer_account_allocations a
         JOIN customer_account_entries e ON e.id = a.entry_id
         WHERE a.sale_id = $1
         ORDER BY e.created_at, e.id",
    )
    .bind(sale)
    .fetch_all(&pool)
    .await
    .expect("allocations");
    assert_eq!(allocs.len(), 121);
    let expected: Vec<(Uuid, Decimal)> = ordered_receipts[..120]
        .iter()
        .map(|&id| (id, dec!(1.00)))
        .chain(std::iter::once((ordered_receipts[120], dec!(0.50))))
        .collect();
    assert_eq!(allocs, expected);

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.available_credit, dec!(4.50));
    assert_eq!(position.outstanding_total, Decimal::ZERO);
    assert_eq!(position.balance, dec!(-4.50));
    assert!(position.is_consistent());
}

#[sqlx::test]
async fn account_movements_cannot_back_entries_of_the_opposite_direction(pool: PgPool) {
    let ana = seed_customer(&pool, "Ana").await;
    let wallet = Uuid::now_v7();
    let method = Uuid::now_v7();
    sqlx::query("INSERT INTO wallets (id, name) VALUES ($1, 'Cash')")
        .bind(wallet)
        .execute(&pool)
        .await
        .expect("wallet");
    sqlx::query("INSERT INTO payment_methods (id, name, wallet_id) VALUES ($1, 'Cash', $2)")
        .bind(method)
        .bind(wallet)
        .execute(&pool)
        .await
        .expect("method");

    let inflow = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements
            (id, wallet_id, kind, amount, payment_method_id, customer_id)
         VALUES ($1, $2, 'account_payment', $3, $4, $5)",
    )
    .bind(inflow)
    .bind(wallet)
    .bind(dec!(50.00))
    .bind(method)
    .bind(ana)
    .execute(&pool)
    .await
    .expect("inflow");

    let outflow = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements
            (id, wallet_id, kind, amount, payment_method_id, customer_id)
         VALUES ($1, $2, 'account_payment_refund', $3, $4, $5)",
    )
    .bind(outflow)
    .bind(wallet)
    .bind(dec!(50.00))
    .bind(method)
    .bind(ana)
    .execute(&pool)
    .await
    .expect("outflow");

    // A receipt cannot be backed by an `account_payment_refund`.
    let mut tx = pool.begin().await.expect("tx");
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let receipt_err = repository::record_receipt(
        &mut tx,
        &lock_ana,
        repository::NewReceipt {
            wallet_movement_id: outflow,
            amount: dec!(50.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await;
    assert!(matches!(
        receipt_err,
        Err(repository::RepoError::MovementNotFromAnAccount { ref kind })
            if kind == "account_payment_refund"
    ));
    tx.rollback().await.expect("rollback");

    // A credit refund cannot be backed by an `account_payment`.
    let mut tx = pool.begin().await.expect("tx");
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let refund_err = repository::record_credit_refund(
        &mut tx,
        &lock_ana,
        inflow,
        dec!(50.00),
        Some("wrong direction"),
        Uuid::now_v7(),
    )
    .await;
    assert!(matches!(
        refund_err,
        Err(repository::RepoError::MovementNotFromAnAccount { ref kind })
            if kind == "account_payment"
    ));
    tx.rollback().await.expect("rollback");
}

#[sqlx::test]
async fn credit_refund_attribution_blocks_manual_allocate_prefers_same_wallet_and_enforces_triggers(
    pool: PgPool,
) {
    let actor = Uuid::now_v7();
    let ana = seed_customer(&pool, "Ana Refund Attribution").await;

    let wallet_a = Uuid::now_v7();
    let method_a = Uuid::now_v7();
    let wallet_b = Uuid::now_v7();
    let method_b = Uuid::now_v7();
    for (w, w_name, m, m_name) in [
        (wallet_a, "Cash A", method_a, "Cash Method A"),
        (wallet_b, "Card B", method_b, "Card Method B"),
    ] {
        sqlx::query("INSERT INTO wallets (id, name) VALUES ($1, $2)")
            .bind(w)
            .bind(w_name)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO payment_methods (id, name, wallet_id) VALUES ($1, $2, $3)")
            .bind(m)
            .bind(m_name)
            .bind(w)
            .execute(&pool)
            .await
            .unwrap();
    }

    let insert_mv = |wallet: Uuid, method: Uuid, kind: &'static str, amount: Decimal| {
        let pool = pool.clone();
        async move {
            let id = Uuid::now_v7();
            sqlx::query(
                r#"
                INSERT INTO wallet_movements (id, wallet_id, kind, amount, payment_method_id, customer_id)
                VALUES ($1, $2, $3::wallet_movement_kind, $4, $5, $6)
                "#,
            )
            .bind(id)
            .bind(wallet)
            .bind(kind)
            .bind(amount)
            .bind(method)
            .bind(ana)
            .execute(&pool)
            .await
            .unwrap();
            id
        }
    };

    // Case 1: Receipt 1 ($100, Wallet A) refunded in full, then Receipt 2 ($50, Wallet B).
    // Manual allocate() on refunded Receipt 1 MUST fail with available = 0 even though
    // account-level unapplied_credit is 50.
    let mv_r1 = insert_mv(wallet_a, method_a, "account_payment", dec!(100.00)).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let r1 = repository::record_receipt(
        &mut tx,
        &lock_ana,
        repository::NewReceipt {
            wallet_movement_id: mv_r1,
            amount: dec!(100.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    tx.commit().await.unwrap();

    let mv_ref1 = insert_mv(wallet_a, method_a, "account_payment_refund", dec!(100.00)).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let (ref1, _) = repository::record_credit_refund(
        &mut tx,
        &lock_ana,
        mv_ref1,
        dec!(100.00),
        Some("full refund"),
        actor,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let mv_r2 = insert_mv(wallet_b, method_b, "account_payment", dec!(50.00)).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let r2 = repository::record_receipt(
        &mut tx,
        &lock_ana,
        repository::NewReceipt {
            wallet_movement_id: mv_r2,
            amount: dec!(50.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    tx.commit().await.unwrap();

    let sale1 = seed_completed_sale(&pool, ana, dec!(50.00)).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    repository::record_charge(&mut tx, &lock_ana, sale1, dec!(50.00), actor)
        .await
        .unwrap();
    let err = repository::allocate(&mut tx, r1, sale1, dec!(50.00))
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        repository::RepoError::AllocationExceedsCredit {
            requested,
            available
        } if requested == dec!(50.00) && available == Decimal::ZERO
    ));

    // Direct SQL insert bypassing repository must also be rejected by Postgres trigger.
    let raw_res = sqlx::query(
        "INSERT INTO customer_account_allocations (id, entry_id, sale_id, amount) VALUES ($1, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(r1)
    .bind(sale1)
    .bind(dec!(50.00))
    .execute(&mut *tx)
    .await;
    assert!(raw_res.is_ok(), "deferred trigger runs at commit");
    let commit_err = tx.commit().await.unwrap_err();
    assert!(
        commit_err
            .to_string()
            .contains("allocations (50.00) plus refunds (100.00) exceed"),
        "expected receipt ceiling trigger error, got: {commit_err}"
    );

    // Append-only trigger on customer_account_credit_refund_allocations.
    let del_err = sqlx::query(
        "DELETE FROM customer_account_credit_refund_allocations WHERE refund_entry_id = $1",
    )
    .bind(ref1)
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(
        del_err.to_string().contains("append-only"),
        "expected append-only error, got: {del_err}"
    );

    // Unattributed credit_refund raw SQL insert must fail at COMMIT.
    let mv_orphan = insert_mv(wallet_b, method_b, "account_payment_refund", dec!(10.00)).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, wallet_movement_id, created_by)
         VALUES ($1, $2, 'credit_refund', $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(ana)
    .bind(dec!(10.00))
    .bind(mv_orphan)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .unwrap();
    let orphan_err = tx.commit().await.unwrap_err();
    assert!(
        orphan_err.to_string().contains("must be fully attributed"),
        "expected completeness trigger error, got: {orphan_err}"
    );

    // Allocating from Receipt 2 succeeds and settles sale1.
    let mut tx = pool.begin().await.unwrap();
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    repository::record_charge(&mut tx, &lock_ana, sale1, dec!(50.00), actor)
        .await
        .unwrap();
    repository::allocate(&mut tx, r2, sale1, dec!(50.00))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // Case 2: Both Receipt 3 ($100, Wallet A) and Receipt 4 ($50, Wallet B) are open.
    // Refunding $50 via Wallet B prefers Receipt 4 (same wallet), leaving Receipt 3 ($100)
    // fully intact; then refunding $40 via Wallet A leaves $60 on Receipt 3.
    let mv_r3 = insert_mv(wallet_a, method_a, "account_payment", dec!(100.00)).await;
    let mv_r4 = insert_mv(wallet_b, method_b, "account_payment", dec!(50.00)).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let r3 = repository::record_receipt(
        &mut tx,
        &lock_ana,
        repository::NewReceipt {
            wallet_movement_id: mv_r3,
            amount: dec!(100.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    let r4 = repository::record_receipt(
        &mut tx,
        &lock_ana,
        repository::NewReceipt {
            wallet_movement_id: mv_r4,
            amount: dec!(50.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    tx.commit().await.unwrap();

    let mv_ref_b = insert_mv(wallet_b, method_b, "account_payment_refund", dec!(50.00)).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let (ref_b, _) = repository::record_credit_refund(
        &mut tx,
        &lock_ana,
        mv_ref_b,
        dec!(50.00),
        Some("refund card"),
        actor,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let consumed_by_b: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT receipt_entry_id, amount FROM customer_account_credit_refund_allocations WHERE refund_entry_id = $1",
    )
    .bind(ref_b)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(consumed_by_b, vec![(r4, dec!(50.00))]);

    let mv_ref_a = insert_mv(wallet_a, method_a, "account_payment_refund", dec!(40.00)).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    repository::record_credit_refund(
        &mut tx,
        &lock_ana,
        mv_ref_a,
        dec!(40.00),
        Some("partial cash refund"),
        actor,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let sale2 = seed_completed_sale(&pool, ana, dec!(80.00)).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    repository::record_charge(&mut tx, &lock_ana, sale2, dec!(80.00), actor)
        .await
        .unwrap();
    let balances = repository::account_balances_in(&mut tx, ana).await.unwrap();
    let applied = repository::apply_available_credit(
        &mut tx,
        &lock_ana,
        sale2,
        dec!(80.00),
        balances.available_credit,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(applied, dec!(60.00));

    let alloc_entries: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT entry_id, amount FROM customer_account_allocations WHERE sale_id = $1",
    )
    .bind(sale2)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(alloc_entries, vec![(r3, dec!(60.00))]);
}

#[sqlx::test]
async fn credit_refund_attribution_spans_two_wallets_one_row_each_in_plan_order(pool: PgPool) {
    let actor = Uuid::now_v7();
    let ana = seed_customer(&pool, "Ana Refund Span").await;

    let wallet_a = Uuid::now_v7();
    let method_a = Uuid::now_v7();
    let wallet_b = Uuid::now_v7();
    let method_b = Uuid::now_v7();
    for (w, w_name, m, m_name) in [
        (wallet_a, "Cash Span A", method_a, "Cash Span Method A"),
        (wallet_b, "Card Span B", method_b, "Card Span Method B"),
    ] {
        sqlx::query("INSERT INTO wallets (id, name) VALUES ($1, $2)")
            .bind(w)
            .bind(w_name)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO payment_methods (id, name, wallet_id) VALUES ($1, $2, $3)")
            .bind(m)
            .bind(m_name)
            .bind(w)
            .execute(&pool)
            .await
            .unwrap();
    }

    let insert_mv = |wallet: Uuid, method: Uuid, kind: &'static str, amount: Decimal| {
        let pool = pool.clone();
        async move {
            let id = Uuid::now_v7();
            sqlx::query(
                r#"
                INSERT INTO wallet_movements (id, wallet_id, kind, amount, payment_method_id, customer_id)
                VALUES ($1, $2, $3::wallet_movement_kind, $4, $5, $6)
                "#,
            )
            .bind(id)
            .bind(wallet)
            .bind(kind)
            .bind(amount)
            .bind(method)
            .bind(ana)
            .execute(&pool)
            .await
            .unwrap();
            id
        }
    };

    // Receipt 1 ($100, Wallet A) and Receipt 2 ($30, Wallet B): the refund
    // below must consume both, crossing the wallet-preference boundary.
    let mv_r1 = insert_mv(wallet_a, method_a, "account_payment", dec!(100.00)).await;
    let mv_r2 = insert_mv(wallet_b, method_b, "account_payment", dec!(30.00)).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let r1 = repository::record_receipt(
        &mut tx,
        &lock_ana,
        repository::NewReceipt {
            wallet_movement_id: mv_r1,
            amount: dec!(100.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    let r2 = repository::record_receipt(
        &mut tx,
        &lock_ana,
        repository::NewReceipt {
            wallet_movement_id: mv_r2,
            amount: dec!(30.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    tx.commit().await.unwrap();

    // Refunding $120 via Wallet A prefers the same wallet's Receipt 1 in
    // full ($100), then the remainder ($20) from Receipt 2.
    let mv_ref = insert_mv(wallet_a, method_a, "account_payment_refund", dec!(120.00)).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let (refund_entry, _) = repository::record_credit_refund(
        &mut tx,
        &lock_ana,
        mv_ref,
        dec!(120.00),
        Some("cross-wallet span"),
        actor,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // What this observes: one allocation row per consumed receipt, the
    // planner's amounts, ids ascending in plan order, and the 0033
    // completeness trigger satisfied at commit (the sum equals the refund).
    // What it cannot observe: whether one statement or several wrote the
    // rows — a per-row loop produces the same table state.
    let rows: Vec<(Uuid, Uuid, Decimal)> = sqlx::query_as(
        "SELECT id, receipt_entry_id, amount FROM customer_account_credit_refund_allocations WHERE refund_entry_id = $1 ORDER BY id",
    )
    .bind(refund_entry)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2, "one allocation row per receipt consumed");
    assert_eq!((rows[0].1, rows[0].2), (r1, dec!(100.00)));
    assert_eq!((rows[1].1, rows[1].2), (r2, dec!(20.00)));
    assert!(rows[0].0 < rows[1].0, "allocation ids ascend in plan order");
    assert_eq!(rows.iter().map(|row| row.2).sum::<Decimal>(), dec!(120.00));
}

#[sqlx::test]
async fn credit_refund_cross_wallet_split_idempotency_and_negative_triggers(pool: PgPool) {
    let actor = Uuid::now_v7();
    let ana = seed_customer(&pool, "Ana Split").await;
    let beto = seed_customer(&pool, "Beto Other").await;

    let wallet_a = Uuid::now_v7();
    let method_a = Uuid::now_v7();
    let wallet_b = Uuid::now_v7();
    let method_b = Uuid::now_v7();
    for (w, w_name, m, m_name) in [
        (wallet_a, "Cash Split A", method_a, "Cash Split Method A"),
        (wallet_b, "Card Split B", method_b, "Card Split Method B"),
    ] {
        sqlx::query("INSERT INTO wallets (id, name) VALUES ($1, $2)")
            .bind(w)
            .bind(w_name)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO payment_methods (id, name, wallet_id) VALUES ($1, $2, $3)")
            .bind(m)
            .bind(m_name)
            .bind(w)
            .execute(&pool)
            .await
            .unwrap();
    }

    let insert_mv = |customer: Uuid,
                     wallet: Uuid,
                     method: Uuid,
                     kind: &'static str,
                     amount: Decimal| {
        let pool = pool.clone();
        async move {
            let id = Uuid::now_v7();
            sqlx::query(
                r#"
                INSERT INTO wallet_movements (id, wallet_id, kind, amount, payment_method_id, customer_id)
                VALUES ($1, $2, $3::wallet_movement_kind, $4, $5, $6)
                "#,
            )
            .bind(id)
            .bind(wallet)
            .bind(kind)
            .bind(amount)
            .bind(method)
            .bind(customer)
            .execute(&pool)
            .await
            .unwrap();
            id
        }
    };

    // R1 ($40, Wallet A), R2 ($30, Wallet B), R3 ($50, Wallet A).
    let mv_r1 = insert_mv(ana, wallet_a, method_a, "account_payment", dec!(40.00)).await;
    let mv_r2 = insert_mv(ana, wallet_b, method_b, "account_payment", dec!(30.00)).await;
    let mv_r3 = insert_mv(ana, wallet_a, method_a, "account_payment", dec!(50.00)).await;
    let mv_beto = insert_mv(beto, wallet_a, method_a, "account_payment", dec!(20.00)).await;

    let mut tx = pool.begin().await.unwrap();
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let r1 = repository::record_receipt(
        &mut tx,
        &lock_ana,
        repository::NewReceipt {
            wallet_movement_id: mv_r1,
            amount: dec!(40.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    let r2 = repository::record_receipt(
        &mut tx,
        &lock_ana,
        repository::NewReceipt {
            wallet_movement_id: mv_r2,
            amount: dec!(30.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    let r3 = repository::record_receipt(
        &mut tx,
        &lock_ana,
        repository::NewReceipt {
            wallet_movement_id: mv_r3,
            amount: dec!(50.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    let lock_beto = repository::lock_customer(&mut tx, beto)
        .await
        .expect("lock");
    let beto_r = repository::record_receipt(
        &mut tx,
        &lock_beto,
        repository::NewReceipt {
            wallet_movement_id: mv_beto,
            amount: dec!(20.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    tx.commit().await.unwrap();

    // Refund $100 via Wallet A: must consume R1 ($40, Wallet A), R3 ($50, Wallet A),
    // then spill $10 into R2 (Wallet B), leaving $20 on R2.
    let refund_out = organox::customer_accounts::service::refund_credit(
        &pool,
        ana,
        organox::customer_accounts::service::RefundCreditInput {
            payment_method_id: method_a,
            amount: dec!(100.00),
            note: "split refund",
            idempotency_key: Some("split-ref-key"),
            actor,
        },
    )
    .await
    .unwrap();
    assert!(!refund_out.replayed);

    let rows: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT receipt_entry_id, amount
         FROM customer_account_credit_refund_allocations
         WHERE refund_entry_id = $1
         ORDER BY id",
    )
    .bind(refund_out.entry_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![(r1, dec!(40.00)), (r3, dec!(50.00)), (r2, dec!(10.00))]
    );

    // Idempotent replay writes no duplicate attribution rows.
    let replay = organox::customer_accounts::service::refund_credit(
        &pool,
        ana,
        organox::customer_accounts::service::RefundCreditInput {
            payment_method_id: method_a,
            amount: dec!(100.00),
            note: "split refund",
            idempotency_key: Some("split-ref-key"),
            actor,
        },
    )
    .await
    .unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.entry_id, refund_out.entry_id);
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_credit_refund_allocations WHERE refund_entry_id = $1",
    )
    .bind(refund_out.entry_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 3);

    // Remaining $20 on R2 can be allocated, nothing more.
    let sale = seed_completed_sale(&pool, ana, dec!(50.00)).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let charge_id = repository::record_charge(&mut tx, &lock_ana, sale, dec!(50.00), actor)
        .await
        .unwrap();
    let balances = repository::account_balances_in(&mut tx, ana).await.unwrap();
    let applied = repository::apply_available_credit(
        &mut tx,
        &lock_ana,
        sale,
        dec!(50.00),
        balances.available_credit,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(applied, dec!(20.00));

    // UPDATE append-only trigger.
    let upd_err = sqlx::query(
        "UPDATE customer_account_credit_refund_allocations SET amount = 1.00 WHERE refund_entry_id = $1",
    )
    .bind(refund_out.entry_id)
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(upd_err.to_string().contains("append-only"));

    // Cross-customer attribution rejected by BEFORE INSERT trigger.
    let cross_err = sqlx::query(
        "INSERT INTO customer_account_credit_refund_allocations (id, refund_entry_id, receipt_entry_id, amount)
         VALUES ($1, $2, $3, 1.00)",
    )
    .bind(Uuid::now_v7())
    .bind(refund_out.entry_id)
    .bind(beto_r)
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(cross_err.to_string().contains("another customer"));

    // Wrong kinds rejected by BEFORE INSERT trigger.
    let bad_receipt_err = sqlx::query(
        "INSERT INTO customer_account_credit_refund_allocations (id, refund_entry_id, receipt_entry_id, amount)
         VALUES ($1, $2, $3, 1.00)",
    )
    .bind(Uuid::now_v7())
    .bind(refund_out.entry_id)
    .bind(charge_id)
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(
        bad_receipt_err
            .to_string()
            .contains("only consume a receipt")
    );

    let bad_refund_err = sqlx::query(
        "INSERT INTO customer_account_credit_refund_allocations (id, refund_entry_id, receipt_entry_id, amount)
         VALUES ($1, $2, $3, 1.00)",
    )
    .bind(Uuid::now_v7())
    .bind(r1)
    .bind(r2)
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(bad_refund_err.to_string().contains("only a credit_refund"));

    // Over-attributing an already-committed refund rejected at commit by fit_refund trigger.
    // Give r4 enough amount to settle any remaining open debt and still carry unallocated credit.
    let mv_r4 = insert_mv(ana, wallet_b, method_b, "account_payment", dec!(100.00)).await;
    let mut tx = pool.begin().await.unwrap();
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let r4 = repository::record_receipt(
        &mut tx,
        &lock_ana,
        repository::NewReceipt {
            wallet_movement_id: mv_r4,
            amount: dec!(100.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .unwrap()
    .entry_id;
    tx.commit().await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO customer_account_credit_refund_allocations (id, refund_entry_id, receipt_entry_id, amount)
         VALUES ($1, $2, $3, 1.00)",
    )
    .bind(Uuid::now_v7())
    .bind(refund_out.entry_id)
    .bind(r4)
    .execute(&mut *tx)
    .await
    .unwrap();
    let over_err = tx.commit().await.unwrap_err();
    assert!(
        over_err
            .to_string()
            .contains("exceed the credit_refund amount"),
        "expected fit_refund trigger error, got: {over_err}"
    );
}

#[sqlx::test(migrations = false)]
async fn migration_0033_backfill_handles_clean_and_pre_fix_corrupted_ledgers(pool: PgPool) {
    let mut pre_0033: Vec<_> = std::fs::read_dir("migrations")
        .expect("read migrations dir")
        .filter_map(|e| e.ok())
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.ends_with(".sql") && !name.ends_with(".down.sql") && name.as_str() < "0033_"
        })
        .collect();
    pre_0033.sort_by_key(|e| e.file_name());
    assert!(!pre_0033.is_empty(), "expected migrations 0001..0032");

    for entry in pre_0033 {
        let sql = std::fs::read_to_string(entry.path()).expect("read migration");
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&pool)
            .await
            .unwrap_or_else(|err| panic!("failed migration {:?}: {err}", entry.file_name()));
    }

    let actor = Uuid::now_v7();
    let wallet_a = Uuid::now_v7();
    let method_a = Uuid::now_v7();
    let wallet_b = Uuid::now_v7();
    let method_b = Uuid::now_v7();
    for (w, wn, m, mn) in [
        (wallet_a, "Backfill Cash", method_a, "Backfill Cash M"),
        (wallet_b, "Backfill Bank", method_b, "Backfill Bank M"),
    ] {
        sqlx::query("INSERT INTO wallets (id, name) VALUES ($1, $2)")
            .bind(w)
            .bind(wn)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO payment_methods (id, name, wallet_id) VALUES ($1, $2, $3)")
            .bind(m)
            .bind(mn)
            .bind(w)
            .execute(&pool)
            .await
            .unwrap();
    }

    // Customer A: pre-0033 Issue #102 bug state + adjustment_out.
    // R1 ($100, Wallet A, t1), Refund ($100, Wallet A, t2), R2 ($50, Wallet B, t3),
    // Sale 1 ($50) allocated to R1 ($50), plus adjustment_out ($10).
    let cust_a = seed_customer(&pool, "Pre0033 Bug Customer").await;
    let sale_a = seed_completed_sale(&pool, cust_a, dec!(50.00)).await;
    let mv_ca_r1 = Uuid::now_v7();
    let mv_ca_ref = Uuid::now_v7();
    let mv_ca_r2 = Uuid::now_v7();
    for (id, w, m, kind, amt) in [
        (
            mv_ca_r1,
            wallet_a,
            method_a,
            "account_payment",
            dec!(100.00),
        ),
        (
            mv_ca_ref,
            wallet_a,
            method_a,
            "account_payment_refund",
            dec!(100.00),
        ),
        (mv_ca_r2, wallet_b, method_b, "account_payment", dec!(50.00)),
    ] {
        sqlx::query(
            "INSERT INTO wallet_movements (id, wallet_id, kind, amount, payment_method_id, customer_id)
             VALUES ($1, $2, $3::wallet_movement_kind, $4, $5, $6)",
        )
        .bind(id)
        .bind(w)
        .bind(kind)
        .bind(amt)
        .bind(m)
        .bind(cust_a)
        .execute(&pool)
        .await
        .unwrap();
    }
    let ca_r1 = Uuid::now_v7();
    let ca_ref = Uuid::now_v7();
    let ca_r2 = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, wallet_movement_id, created_by, created_at)
         VALUES ($1, $2, 'receipt', -100.00, $3, $4, now() - interval '3 hours'),
                ($5, $2, 'credit_refund', 100.00, $6, $4, now() - interval '2 hours'),
                ($7, $2, 'receipt', -50.00, $8, $4, now() - interval '1 hour')",
    )
    .bind(ca_r1)
    .bind(cust_a)
    .bind(mv_ca_r1)
    .bind(actor)
    .bind(ca_ref)
    .bind(mv_ca_ref)
    .bind(ca_r2)
    .bind(mv_ca_r2)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, sale_id, created_by)
         VALUES ($1, $2, 'sale_charge', 50.00, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(cust_a)
    .bind(sale_a)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, note, created_by)
         VALUES ($1, $2, 'adjustment_out', -10.00, 'pre-fix adj', $3)",
    )
    .bind(Uuid::now_v7())
    .bind(cust_a)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO customer_account_allocations (id, entry_id, sale_id, amount)
         VALUES ($1, $2, $3, 50.00)",
    )
    .bind(Uuid::now_v7())
    .bind(ca_r1)
    .bind(sale_a)
    .execute(&pool)
    .await
    .unwrap();

    // Customer B: clean multi-receipt with same-wallet refund.
    // R1 ($40, Wallet A, t1), R2 ($60, Wallet B, t2), Refund ($60, Wallet B, t3).
    let cust_b = seed_customer(&pool, "Pre0033 Clean Customer").await;
    let mv_cb_r1 = Uuid::now_v7();
    let mv_cb_r2 = Uuid::now_v7();
    let mv_cb_ref = Uuid::now_v7();
    for (id, w, m, kind, amt) in [
        (mv_cb_r1, wallet_a, method_a, "account_payment", dec!(40.00)),
        (mv_cb_r2, wallet_b, method_b, "account_payment", dec!(60.00)),
        (
            mv_cb_ref,
            wallet_b,
            method_b,
            "account_payment_refund",
            dec!(60.00),
        ),
    ] {
        sqlx::query(
            "INSERT INTO wallet_movements (id, wallet_id, kind, amount, payment_method_id, customer_id)
             VALUES ($1, $2, $3::wallet_movement_kind, $4, $5, $6)",
        )
        .bind(id)
        .bind(w)
        .bind(kind)
        .bind(amt)
        .bind(m)
        .bind(cust_b)
        .execute(&pool)
        .await
        .unwrap();
    }
    let cb_r1 = Uuid::now_v7();
    let cb_r2 = Uuid::now_v7();
    let cb_ref = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO customer_account_entries (id, customer_id, kind, amount, wallet_movement_id, created_by, created_at)
         VALUES ($1, $2, 'receipt', -40.00, $3, $4, now() - interval '3 hours'),
                ($5, $2, 'receipt', -60.00, $6, $4, now() - interval '2 hours'),
                ($7, $2, 'credit_refund', 60.00, $8, $4, now() - interval '1 hour')",
    )
    .bind(cb_r1)
    .bind(cust_b)
    .bind(mv_cb_r1)
    .bind(actor)
    .bind(cb_r2)
    .bind(mv_cb_r2)
    .bind(cb_ref)
    .bind(mv_cb_ref)
    .execute(&pool)
    .await
    .unwrap();

    // Supplier S: pre-0033 Issue #102 bug state + purchase_return_credit.
    let supp_s = Uuid::now_v7();
    sqlx::query("INSERT INTO suppliers (id, name) VALUES ($1, 'Pre0033 Supplier')")
        .bind(supp_s)
        .execute(&pool)
        .await
        .unwrap();
    let purch_s = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchases (id, status, supplier_id, supplier_name, total, created_by, completed_by, completed_at)
         VALUES ($1, 'completed', $2, 'Pre0033 Supplier', 50.00, $3, $3, now())",
    )
    .bind(purch_s)
    .bind(supp_s)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();
    let ret_s = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, surplus_mode, reason, created_by)
         VALUES ($1, $2, 50.00, 'supplier_credit', 'pre-0033 credit', $3)",
    )
    .bind(ret_s)
    .bind(purch_s)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();
    let mv_sp1 = Uuid::now_v7();
    let mv_sref = Uuid::now_v7();
    for (id, kind) in [
        (mv_sp1, "supplier_account_payment"),
        (mv_sref, "supplier_account_refund"),
    ] {
        sqlx::query(
            "INSERT INTO wallet_movements (id, wallet_id, kind, amount, payment_method_id, supplier_id)
             VALUES ($1, $2, $3::wallet_movement_kind, 100.00, $4, $5)",
        )
        .bind(id)
        .bind(wallet_a)
        .bind(kind)
        .bind(method_a)
        .bind(supp_s)
        .execute(&pool)
        .await
        .unwrap();
    }
    let sp1 = Uuid::now_v7();
    let sref = Uuid::now_v7();
    let src = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO supplier_account_entries (id, supplier_id, kind, amount, wallet_movement_id, created_by, created_at)
         VALUES ($1, $2, 'payment', -100.00, $3, $4, now() - interval '3 hours'),
                ($5, $2, 'credit_refund', 100.00, $6, $4, now() - interval '2 hours')",
    )
    .bind(sp1)
    .bind(supp_s)
    .bind(mv_sp1)
    .bind(actor)
    .bind(sref)
    .bind(mv_sref)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO supplier_account_entries (id, supplier_id, kind, amount, purchase_return_id, created_by, created_at)
         VALUES ($1, $2, 'purchase_return_credit', -50.00, $3, $4, now() - interval '1 hour')",
    )
    .bind(src)
    .bind(supp_s)
    .bind(ret_s)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO supplier_account_entries (id, supplier_id, kind, amount, purchase_id, created_by)
         VALUES ($1, $2, 'purchase_charge', 50.00, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(supp_s)
    .bind(purch_s)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO supplier_account_allocations (id, entry_id, purchase_id, amount)
         VALUES ($1, $2, $3, 50.00)",
    )
    .bind(Uuid::now_v7())
    .bind(sp1)
    .bind(purch_s)
    .execute(&pool)
    .await
    .unwrap();

    // Now run migration 0033 on top of the populated pre-0033 database!
    let sql_0033 = std::fs::read_to_string("migrations/0033_credit_refund_allocations.sql")
        .expect("read migration 0033");
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql_0033))
        .execute(&pool)
        .await
        .expect("migration 0033 backfill must succeed");

    // Verify Customer A backfill: $50 on R1 (remaining unallocated) + $50 on R2.
    let ca_attrs: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT receipt_entry_id, amount
         FROM customer_account_credit_refund_allocations
         WHERE refund_entry_id = $1
         ORDER BY receipt_entry_id",
    )
    .bind(ca_ref)
    .fetch_all(&pool)
    .await
    .unwrap();
    let mut expected_ca = vec![(ca_r1, dec!(50.00)), (ca_r2, dec!(50.00))];
    expected_ca.sort_by_key(|(id, _)| *id);
    assert_eq!(ca_attrs, expected_ca);

    // Verify Customer B backfill: $60 on R2 (same wallet), leaving R1 ($40) intact.
    let cb_attrs: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT receipt_entry_id, amount
         FROM customer_account_credit_refund_allocations
         WHERE refund_entry_id = $1",
    )
    .bind(cb_ref)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(cb_attrs, vec![(cb_r2, dec!(60.00))]);

    // Verify Supplier S backfill: $50 on Payment 1 + $50 on purchase_return_credit.
    let s_attrs: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT source_entry_id, amount
         FROM supplier_account_credit_refund_allocations
         WHERE refund_entry_id = $1
         ORDER BY source_entry_id",
    )
    .bind(sref)
    .fetch_all(&pool)
    .await
    .unwrap();
    let mut expected_s = vec![(sp1, dec!(50.00)), (src, dec!(50.00))];
    expected_s.sort_by_key(|(id, _)| *id);
    assert_eq!(s_attrs, expected_s);
}

#[sqlx::test]
async fn ensure_movement_backing_enforces_exact_kind_whitelist_for_receipts_and_refunds(
    pool: PgPool,
) {
    let actor = Uuid::now_v7();
    let ana = seed_customer(&pool, "Ana Whitelist").await;
    let sale = seed_completed_sale(&pool, ana, dec!(100.00)).await;
    let note = seed_credit_note(&pool, sale, dec!(25.00)).await;

    // Give Ana $100 of unapplied credit so affordability never masks the backing check.
    let initial_mv = seed_account_payment(&pool, ana, dec!(100.00)).await;
    let mut tx = pool.begin().await.expect("tx");
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    repository::record_receipt(
        &mut tx,
        &lock_ana,
        repository::NewReceipt {
            wallet_movement_id: initial_mv,
            amount: dec!(100.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .expect("initial receipt");
    tx.commit().await.expect("commit");

    let wallet = Uuid::now_v7();
    let method = Uuid::now_v7();
    sqlx::query("INSERT INTO wallets (id, name) VALUES ($1, 'Whitelist Wallet')")
        .bind(wallet)
        .execute(&pool)
        .await
        .expect("wallet");
    sqlx::query(
        "INSERT INTO payment_methods (id, name, wallet_id) VALUES ($1, 'Whitelist Cash', $2)",
    )
    .bind(method)
    .bind(wallet)
    .execute(&pool)
    .await
    .expect("method");

    let supplier = Uuid::now_v7();
    sqlx::query("INSERT INTO suppliers (id, name) VALUES ($1, 'Whitelist Supplier')")
        .bind(supplier)
        .execute(&pool)
        .await
        .expect("supplier");
    let purchase = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchases (id, status, supplier_id, supplier_name, total, created_by, completed_by, completed_at)
         VALUES ($1, 'completed', $2, 'Whitelist Supplier', 100.00, $3, $3, now())",
    )
    .bind(purchase)
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("purchase");
    let purchase_return = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchase_returns (id, purchase_id, total, surplus_mode, reason, created_by)
         VALUES ($1, $2, 25.00, 'wallet_refund', 'whitelist test', $3)",
    )
    .bind(purchase_return)
    .bind(purchase)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("purchase return");

    let amount = dec!(25.00);
    let mut non_account_movements: Vec<(&str, Uuid)> = Vec::new();

    for kind in ["supplier_account_payment", "supplier_account_refund"] {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO wallet_movements (id, wallet_id, kind, amount, payment_method_id, supplier_id)
             VALUES ($1, $2, $3::wallet_movement_kind, $4, $5, $6)",
        )
        .bind(id)
        .bind(wallet)
        .bind(kind)
        .bind(amount)
        .bind(method)
        .bind(supplier)
        .execute(&pool)
        .await
        .expect(kind);
        non_account_movements.push((kind, id));
    }

    let purchase_payment_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, kind, amount, payment_method_id, purchase_id)
         VALUES ($1, $2, 'purchase_payment', $3, $4, $5)",
    )
    .bind(purchase_payment_id)
    .bind(wallet)
    .bind(amount)
    .bind(method)
    .bind(purchase)
    .execute(&pool)
    .await
    .expect("purchase_payment");
    non_account_movements.push(("purchase_payment", purchase_payment_id));

    let purchase_refund_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, kind, amount, payment_method_id, purchase_id, purchase_return_id)
         VALUES ($1, $2, 'purchase_refund', $3, $4, $5, $6)",
    )
    .bind(purchase_refund_id)
    .bind(wallet)
    .bind(amount)
    .bind(method)
    .bind(purchase)
    .bind(purchase_return)
    .execute(&pool)
    .await
    .expect("purchase_refund");
    non_account_movements.push(("purchase_refund", purchase_refund_id));

    let sale_payment_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, kind, amount, payment_method_id, sale_id)
         VALUES ($1, $2, 'sale_payment', $3, $4, $5)",
    )
    .bind(sale_payment_id)
    .bind(wallet)
    .bind(amount)
    .bind(method)
    .bind(sale)
    .execute(&pool)
    .await
    .expect("sale_payment");
    non_account_movements.push(("sale_payment", sale_payment_id));

    let sale_refund_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, kind, amount, payment_method_id, sale_id, credit_note_id)
         VALUES ($1, $2, 'sale_refund', $3, $4, $5, $6)",
    )
    .bind(sale_refund_id)
    .bind(wallet)
    .bind(amount)
    .bind(method)
    .bind(sale)
    .bind(note)
    .execute(&pool)
    .await
    .expect("sale_refund");
    non_account_movements.push(("sale_refund", sale_refund_id));

    for kind in ["expense", "adjustment_in", "adjustment_out"] {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO wallet_movements (id, wallet_id, kind, amount)
             VALUES ($1, $2, $3::wallet_movement_kind, $4)",
        )
        .bind(id)
        .bind(wallet)
        .bind(kind)
        .bind(amount)
        .execute(&pool)
        .await
        .expect(kind);
        non_account_movements.push((kind, id));
    }

    let account_payment_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, kind, amount, payment_method_id, customer_id)
         VALUES ($1, $2, 'account_payment', $3, $4, $5)",
    )
    .bind(account_payment_id)
    .bind(wallet)
    .bind(amount)
    .bind(method)
    .bind(ana)
    .execute(&pool)
    .await
    .expect("account_payment");

    let account_payment_refund_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, kind, amount, payment_method_id, customer_id)
         VALUES ($1, $2, 'account_payment_refund', $3, $4, $5)",
    )
    .bind(account_payment_refund_id)
    .bind(wallet)
    .bind(amount)
    .bind(method)
    .bind(ana)
    .execute(&pool)
    .await
    .expect("account_payment_refund");

    // Receipts accept only `account_payment`.
    for &(expected_kind, mv_id) in non_account_movements.iter().chain(std::iter::once(&(
        "account_payment_refund",
        account_payment_refund_id,
    ))) {
        let mut tx = pool.begin().await.expect("tx");
        let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
        let err = repository::record_receipt(
            &mut tx,
            &lock_ana,
            repository::NewReceipt {
                wallet_movement_id: mv_id,
                amount,
                allocations: &[],
                idempotency_key: None,
                idempotency_hash: None,
                note: None,
                created_by: actor,
            },
        )
        .await
        .err();
        assert!(
            matches!(
                err,
                Some(repository::RepoError::MovementNotFromAnAccount { ref kind })
                    if kind == expected_kind
            ),
            "record_receipt must reject `{expected_kind}` with MovementNotFromAnAccount, got {err:?}",
        );
        tx.rollback().await.expect("rollback");
    }

    // Credit refunds accept only `account_payment_refund`.
    for &(expected_kind, mv_id) in non_account_movements
        .iter()
        .chain(std::iter::once(&("account_payment", account_payment_id)))
    {
        let mut tx = pool.begin().await.expect("tx");
        let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
        let err = repository::record_credit_refund(
            &mut tx,
            &lock_ana,
            mv_id,
            amount,
            Some("wrong kind"),
            actor,
        )
        .await;
        assert!(
            matches!(
                err,
                Err(repository::RepoError::MovementNotFromAnAccount { ref kind })
                    if kind == expected_kind
            ),
            "record_credit_refund must reject `{expected_kind}` with MovementNotFromAnAccount, got {err:?}",
        );
        tx.rollback().await.expect("rollback");
    }

    let entries: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1")
            .bind(ana)
            .fetch_one(&pool)
            .await
            .expect("entry count");
    assert_eq!(entries, 1, "rejected writes must not leave entries behind");
}

#[sqlx::test]
async fn a_credit_refund_backed_by_another_customers_movement_is_rejected(pool: PgPool) {
    let actor = Uuid::now_v7();
    let ana = seed_customer(&pool, "Ana Refund Owner").await;
    let beto = seed_customer(&pool, "Beto Refund Owner").await;

    let ana_payment = seed_account_payment(&pool, ana, dec!(100.00)).await;
    let mut tx = pool.begin().await.expect("tx");
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    repository::record_receipt(
        &mut tx,
        &lock_ana,
        repository::NewReceipt {
            wallet_movement_id: ana_payment,
            amount: dec!(100.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
        },
    )
    .await
    .expect("receipt");
    tx.commit().await.expect("commit");

    let wallet = Uuid::now_v7();
    let method = Uuid::now_v7();
    let beto_refund_mv = Uuid::now_v7();
    sqlx::query("INSERT INTO wallets (id, name) VALUES ($1, 'Beto Refund Wallet')")
        .bind(wallet)
        .execute(&pool)
        .await
        .expect("wallet");
    sqlx::query("INSERT INTO payment_methods (id, name, wallet_id) VALUES ($1, 'Beto Cash', $2)")
        .bind(method)
        .bind(wallet)
        .execute(&pool)
        .await
        .expect("method");
    sqlx::query(
        "INSERT INTO wallet_movements (id, wallet_id, kind, amount, payment_method_id, customer_id)
         VALUES ($1, $2, 'account_payment_refund', 50.00, $3, $4)",
    )
    .bind(beto_refund_mv)
    .bind(wallet)
    .bind(method)
    .bind(beto)
    .execute(&pool)
    .await
    .expect("beto refund movement");

    let mut tx = pool.begin().await.expect("tx");
    let lock_ana = repository::lock_customer(&mut tx, ana).await.expect("lock");
    let err = repository::record_credit_refund(
        &mut tx,
        &lock_ana,
        beto_refund_mv,
        dec!(50.00),
        Some("wrong owner"),
        actor,
    )
    .await;
    assert!(
        matches!(err, Err(repository::RepoError::MovementOfAnotherCustomer)),
        "expected MovementOfAnotherCustomer, got {err:?}",
    );
    tx.rollback().await.expect("rollback");

    let refunds: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM customer_account_entries WHERE customer_id = $1 AND kind = 'credit_refund'",
    )
    .bind(ana)
    .fetch_one(&pool)
    .await
    .expect("refund count");
    assert_eq!(refunds, 0);
}

// --- The lock -----------------------------------------------------------

/// `lock_customer`'s bounded wait exists only for the advisory lock: once
/// the lock is held, the parameter goes back on the default the session
/// STARTED with instead of being forced to `0`. Postgres resets to the
/// database/role configuration, never to a `SET` the session made later, so
/// the test raises the startup default for its own throwaway database and
/// opens a fresh connection to inherit it; a forced
/// `SET LOCAL lock_timeout = 0` would still report `0` here.
#[sqlx::test]
async fn lock_customer_restores_the_sessions_lock_timeout_default(pool: PgPool) {
    let customer = seed_customer(&pool, "TimeoutDefaultCo").await;

    let db: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .expect("database name");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"ALTER DATABASE "{db}" SET lock_timeout = '250ms'"#
    )))
    .execute(&pool)
    .await
    .expect("database default");

    // The test database is dropped when the test ends, so the setting never
    // leaks. A connection opened after the ALTER is the one whose startup
    // default differs from `0`.
    let mut conn = sqlx::postgres::PgConnection::connect_with(&*pool.connect_options())
        .await
        .expect("fresh connection");
    let startup: String = sqlx::query_scalar("SHOW lock_timeout")
        .fetch_one(&mut conn)
        .await
        .expect("startup default");
    assert_eq!(startup, "250ms");

    let mut tx = conn.begin().await.expect("transaction");
    let _lock = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock customer");

    let after: String = sqlx::query_scalar("SHOW lock_timeout")
        .fetch_one(&mut *tx)
        .await
        .expect("lock_timeout after the lock");
    assert_eq!(after, "250ms");

    tx.rollback().await.expect("rollback");
}

/// The wait that times out maps to the busy variant, and Postgres marks the
/// timed-out transaction as aborted: a half-finished writer cannot be
/// retried on the same connection.
#[sqlx::test]
async fn lock_customer_maps_lock_timeout_to_customer_busy_and_aborts_tx(pool: PgPool) {
    let customer = seed_customer(&pool, "BusyLedgerCo").await;

    // Another transaction holds the customer advisory lock (seed 0).
    let mut holder = pool.begin().await.expect("holder");
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(customer.to_string())
        .execute(&mut *holder)
        .await
        .expect("hold");

    let mut waiter = pool.begin().await.expect("waiter");
    let err = tokio::time::timeout(
        Duration::from_secs(15),
        repository::lock_customer(&mut waiter, customer),
    )
    .await
    .expect("lock_customer did not time out within the bound")
    .unwrap_err();
    assert!(matches!(err, repository::RepoError::CustomerBusy));

    // PostgreSQL marks the timed-out transaction as aborted (25P02:
    // rollback-only).
    let follow_up = sqlx::query("SELECT 1").execute(&mut *waiter).await;
    assert!(matches!(
        follow_up,
        Err(sqlx::Error::Database(ref db)) if db.code().as_deref() == Some("25P02")
    ));

    waiter.rollback().await.expect("rollback waiter");
    holder.rollback().await.expect("rollback holder");
}

/// `allocate` is the one balance-changing writer that still acquires the
/// advisory lock itself: while another transaction holds the account, it
/// must answer the busy variant instead of writing unguarded.
#[sqlx::test]
async fn allocate_acquires_the_advisory_lock_and_answers_busy_when_the_account_is_held(
    pool: PgPool,
) {
    let customer = seed_customer(&pool, "HeldAccountCo").await;
    let sale = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let movement = seed_account_payment(&pool, customer, dec!(50.00)).await;

    // A receipt to spend, seeded the way every real receipt is: through the
    // proof-taking writer, in its own committed transaction.
    let mut seed_tx = pool.begin().await.expect("seed transaction");
    let lock = repository::lock_customer(&mut seed_tx, customer)
        .await
        .expect("lock customer");
    let receipt = repository::record_receipt(
        &mut seed_tx,
        &lock,
        repository::NewReceipt {
            wallet_movement_id: movement,
            amount: dec!(50.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await
    .expect("receipt")
    .entry_id;
    seed_tx.commit().await.expect("commit seed");

    // Another transaction holds the customer advisory lock (seed 0).
    let mut holder = pool.begin().await.expect("holder");
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(customer.to_string())
        .execute(&mut *holder)
        .await
        .expect("hold");

    let mut waiter = pool.begin().await.expect("waiter");
    let err = tokio::time::timeout(
        Duration::from_secs(15),
        repository::allocate(&mut waiter, receipt, sale, dec!(10.00)),
    )
    .await
    .expect("allocate did not time out within the bound")
    .unwrap_err();
    assert!(matches!(err, repository::RepoError::CustomerBusy));

    // PostgreSQL marks the timed-out transaction as aborted (25P02:
    // rollback-only), and the ledger shows the allocation never happened.
    let follow_up = sqlx::query("SELECT 1").execute(&mut *waiter).await;
    assert!(matches!(
        follow_up,
        Err(sqlx::Error::Database(ref db)) if db.code().as_deref() == Some("25P02")
    ));
    waiter.rollback().await.expect("rollback waiter");
    holder.rollback().await.expect("rollback holder");

    let allocations: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM customer_account_allocations WHERE entry_id = $1")
            .bind(receipt)
            .fetch_one(&pool)
            .await
            .expect("allocation count");
    assert_eq!(allocations, 0);
}

/// One acquisition holds the account for the whole transaction: the same
/// advisory lock (seed 0) taken before the first writer is still held at
/// the last one, a concurrent transaction cannot take it in between
/// (`pg_try_advisory_xact_lock` answers immediately, so the probe is
/// deterministic), and the several writers below compose correctly under
/// it. It does NOT pin the absence of a reentrant re-lock inside a writer:
/// advisory locks are reentrant within one transaction, so a redundant
/// re-lock would pass this test — that property is enforced by the
/// proof-taking signatures, which leave no writer callable without a
/// lock in scope.
#[sqlx::test]
async fn one_advisory_lock_acquisition_holds_the_account_for_the_whole_transaction(pool: PgPool) {
    let customer = seed_customer(&pool, "OneLockCo").await;
    let first = seed_completed_sale(&pool, customer, dec!(100.00)).await;
    let second = seed_completed_sale(&pool, customer, dec!(60.00)).await;
    let third = seed_completed_sale(&pool, customer, dec!(50.00)).await;
    let movement = seed_account_payment(&pool, customer, dec!(250.00)).await;

    let mut tx = pool.begin().await.expect("transaction");
    let lock = repository::lock_customer(&mut tx, customer)
        .await
        .expect("lock customer");

    // Mid-flight probe: the one acquisition already excludes every other
    // writer on the account, before any writer below has run.
    let mut probe = pool.begin().await.expect("probe");
    let held: bool =
        sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(customer.to_string())
            .fetch_one(&mut *probe)
            .await
            .expect("probe");
    assert!(
        !held,
        "the single acquisition must already hold the account"
    );
    probe.rollback().await.expect("rollback probe");

    // Every balance-changing step a checkout-shaped transaction takes, all
    // under the same proof: authorize, charge, collect, charge once more,
    // and the automatic credit application.
    repository::authorize_credit(&mut tx, &lock, dec!(250.00))
        .await
        .expect("authorize");
    repository::record_charge(&mut tx, &lock, first, dec!(100.00), Uuid::now_v7())
        .await
        .expect("first charge");
    repository::record_charge(&mut tx, &lock, second, dec!(60.00), Uuid::now_v7())
        .await
        .expect("second charge");
    repository::record_receipt(
        &mut tx,
        &lock,
        repository::NewReceipt {
            wallet_movement_id: movement,
            amount: dec!(250.00),
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: Uuid::now_v7(),
        },
    )
    .await
    .expect("receipt");
    repository::record_charge(&mut tx, &lock, third, dec!(50.00), Uuid::now_v7())
        .await
        .expect("third charge");
    let balances = repository::account_balances_in(&mut tx, customer)
        .await
        .expect("balances");
    let applied = repository::apply_available_credit(
        &mut tx,
        &lock,
        third,
        dec!(90.00),
        balances.available_credit,
    )
    .await
    .expect("credit applied");
    tx.commit().await.expect("commit");

    // The receipt paid the first two sales in full and left 40 usable; the
    // third charge took all of it, so nothing was applied beyond it.
    assert_eq!(applied, dec!(50.00));

    let position = repository::account_position(&pool, customer)
        .await
        .expect("position");
    assert_eq!(position.balance, dec!(-40.00));
    assert_eq!(position.available_credit, dec!(40.00));
    assert_eq!(position.outstanding_total, Decimal::ZERO);
    assert!(position.is_consistent());
}
