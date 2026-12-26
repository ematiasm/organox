//! Schema and invariant tests for migrations 0007 and 0008
//! (`migrations/0007_payroll_enum.sql`, `migrations/0008_payroll.sql`).
//!
//! These tests exercise raw database constraints, triggers, and views so the
//! payroll sub-ledger invariants hold even when application code is bypassed.

use crate::common::seed_actor;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

const OPERATING_EXPENSES_ID: &str = "00000000-0000-4000-8000-000000000003";
const PAYROLL_EXPENSES_ID: &str = "00000000-0000-4000-8000-000000000006";

fn db_error_code(err: &sqlx::Error) -> Option<String> {
    match err {
        sqlx::Error::Database(db_err) => db_err.code().map(|c| c.into_owned()),
        _ => None,
    }
}

fn db_error_constraint(err: &sqlx::Error) -> Option<String> {
    match err {
        sqlx::Error::Database(db_err) => db_err.constraint().map(str::to_string),
        _ => None,
    }
}

fn assert_check_violation(err: &sqlx::Error, constraint: &str) {
    assert_eq!(
        db_error_code(err).as_deref(),
        Some("23514"),
        "expected check violation, got: {err}"
    );
    assert_eq!(
        db_error_constraint(err).as_deref(),
        Some(constraint),
        "unexpected constraint: {err}"
    );
}

fn assert_unique_violation(err: &sqlx::Error, constraint: &str) {
    assert_eq!(
        db_error_code(err).as_deref(),
        Some("23505"),
        "expected unique violation, got: {err}"
    );
    assert_eq!(
        db_error_constraint(err).as_deref(),
        Some(constraint),
        "unexpected constraint: {err}"
    );
}

#[derive(Debug, Clone, Copy)]
struct WalletFixture {
    wallet_id: Uuid,
    ledger_account_id: Uuid,
    payment_method_id: Uuid,
}

#[derive(Debug, Clone, Copy)]
struct ProfileFixture {
    profile_id: Uuid,
    ledger_account_id: Uuid,
}

struct EmployeePaymentFixture {
    profile_line_id: Uuid,
    entry_id: Uuid,
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
struct SettlementBalance {
    settlement_id: Uuid,
    payroll_profile_id: Uuid,
    net_total: Decimal,
    paid_total: Decimal,
    outstanding_total: Decimal,
    is_voided: bool,
    status: String,
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
struct EmployeeBalance {
    payroll_profile_id: Uuid,
    user_id: Uuid,
    ledger_account_id: Uuid,
    accrued_total: Decimal,
    paid_total: Decimal,
    allocated_total: Decimal,
    payable_balance: Decimal,
    advance_credit: Decimal,
    net_balance: Decimal,
}

async fn seed_wallet(pool: &PgPool) -> WalletFixture {
    let account_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO ledger_accounts (id, kind, normal_side)
         VALUES ($1, 'wallet', 'debit')",
    )
    .bind(account_id)
    .execute(pool)
    .await
    .expect("seed wallet ledger account");

    let wallet_id = Uuid::now_v7();
    sqlx::query("INSERT INTO wallets (id, ledger_account_id, name) VALUES ($1, $2, $3)")
        .bind(wallet_id)
        .bind(account_id)
        .bind(format!("Cashbox-{wallet_id}"))
        .execute(pool)
        .await
        .expect("seed wallet");

    let method_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO payment_methods (id, name, wallet_id)
         VALUES ($1, $2, $3)",
    )
    .bind(method_id)
    .bind(format!("Cash-{method_id}"))
    .bind(wallet_id)
    .execute(pool)
    .await
    .expect("seed payment method");

    WalletFixture {
        wallet_id,
        ledger_account_id: account_id,
        payment_method_id: method_id,
    }
}

async fn seed_payroll_profile(
    pool: &PgPool,
    label: &str,
    pay_frequency: &str,
    base_salary: Decimal,
) -> ProfileFixture {
    let user_id = seed_actor(pool, label).await;
    let account_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO ledger_accounts (id, kind, normal_side)
         VALUES ($1, 'employee_ap', 'credit')",
    )
    .bind(account_id)
    .execute(pool)
    .await
    .expect("seed employee_ap ledger account");

    let profile_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO payroll_profiles
            (id, user_id, ledger_account_id, pay_frequency, base_salary)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(profile_id)
    .bind(user_id)
    .bind(account_id)
    .bind(pay_frequency)
    .bind(base_salary)
    .execute(pool)
    .await
    .expect("seed payroll profile");

    ProfileFixture {
        profile_id,
        ledger_account_id: account_id,
    }
}

#[allow(clippy::too_many_arguments)]
async fn insert_settlement(
    conn: &mut PgConnection,
    actor: Uuid,
    profile_id: Uuid,
    base_amount: Decimal,
    additions_total: Decimal,
    deductions_total: Decimal,
    net_total: Decimal,
    settlement_date: NaiveDate,
    idempotency_key: Option<&str>,
    items: &[(&str, &str, Decimal)],
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO payroll_settlements
            (id, payroll_profile_id, period_start, period_end, settlement_date,
             base_amount, additions_total, deductions_total, net_total,
             idempotency_key, created_by)
         VALUES ($1, $2, DATE '2026-01-01', DATE '2026-01-31', $3,
                 $4, $5, $6, $7, $8, $9)",
    )
    .bind(id)
    .bind(profile_id)
    .bind(settlement_date)
    .bind(base_amount)
    .bind(additions_total)
    .bind(deductions_total)
    .bind(net_total)
    .bind(idempotency_key)
    .bind(actor)
    .execute(&mut *conn)
    .await?;

    for (position, (kind, label, amount)) in items.iter().enumerate() {
        let position = i32::try_from(position).expect("item position fits i32");
        sqlx::query(
            "INSERT INTO payroll_settlement_items
                (id, payroll_settlement_id, position, kind, label, amount)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(Uuid::now_v7())
        .bind(id)
        .bind(position)
        .bind(*kind)
        .bind(*label)
        .bind(*amount)
        .execute(&mut *conn)
        .await?;
    }

    Ok(id)
}

async fn seed_settlement(
    pool: &PgPool,
    actor: Uuid,
    profile_id: Uuid,
    settlement_date: NaiveDate,
    base_amount: Decimal,
) -> Uuid {
    let mut tx = pool.begin().await.expect("begin seed settlement");
    let id = insert_settlement(
        &mut tx,
        actor,
        profile_id,
        base_amount,
        dec!(0),
        dec!(0),
        base_amount,
        settlement_date,
        None,
        &[],
    )
    .await
    .expect("insert settlement");
    tx.commit().await.expect("commit seed settlement");
    id
}

async fn post_payroll_accrual(
    conn: &mut PgConnection,
    actor: Uuid,
    settlement_id: Uuid,
    profile_account_id: Uuid,
    amount: Decimal,
) -> Result<(Uuid, Uuid), sqlx::Error> {
    let entry_id = Uuid::now_v7();
    let charge_line_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, payroll_settlement_id, created_by)
         VALUES ($1, 'payroll', $2, $3)",
    )
    .bind(entry_id)
    .bind(settlement_id)
    .bind(actor)
    .execute(&mut *conn)
    .await?;

    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $4, 'expense_leg', $6, 0.00),
           ($2, $3, 2, $5, 'charge',      0.00, $6)",
    )
    .bind(Uuid::now_v7())
    .bind(charge_line_id)
    .bind(entry_id)
    .bind(Uuid::parse_str(PAYROLL_EXPENSES_ID).unwrap())
    .bind(profile_account_id)
    .bind(amount)
    .execute(&mut *conn)
    .await?;

    Ok((entry_id, charge_line_id))
}

async fn reverse_entry(
    conn: &mut PgConnection,
    actor: Uuid,
    entry_id: Uuid,
) -> Result<Uuid, sqlx::Error> {
    let original: Vec<(Uuid, Uuid, Decimal, Decimal)> = sqlx::query_as(
        "SELECT id, account_id, debit, credit
         FROM journal_lines
         WHERE entry_id = $1
         ORDER BY line_no ASC",
    )
    .bind(entry_id)
    .fetch_all(&mut *conn)
    .await?;

    let reversal_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by)
         VALUES ($1, 'reversal', $2, $3)",
    )
    .bind(reversal_id)
    .bind(entry_id)
    .bind(actor)
    .execute(&mut *conn)
    .await?;

    for (idx, (line_id, account_id, debit, credit)) in original.into_iter().enumerate() {
        let line_no = i16::try_from(idx + 1).expect("reversal line_no fits i16");
        sqlx::query(
            "INSERT INTO journal_lines
                (id, entry_id, line_no, account_id, line_kind, debit, credit,
                 counterpart_line_id)
             VALUES ($1, $2, $3, $4, 'reversal_leg', $5, $6, $7)",
        )
        .bind(Uuid::now_v7())
        .bind(reversal_id)
        .bind(line_no)
        .bind(account_id)
        .bind(credit)
        .bind(debit)
        .bind(line_id)
        .execute(&mut *conn)
        .await?;
    }

    Ok(reversal_id)
}

async fn post_employee_payment(
    conn: &mut PgConnection,
    actor: Uuid,
    profile: ProfileFixture,
    wallet: WalletFixture,
    payroll_settlement_id: Option<Uuid>,
    amount: Decimal,
) -> Result<EmployeePaymentFixture, sqlx::Error> {
    let entry_id = Uuid::now_v7();
    let cash_line_id = Uuid::now_v7();
    let profile_line_id = Uuid::now_v7();

    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, payroll_settlement_id, created_by)
         VALUES ($1, 'payment', $2, $3)",
    )
    .bind(entry_id)
    .bind(payroll_settlement_id)
    .bind(actor)
    .execute(&mut *conn)
    .await?;

    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg', 0.00, $6, $7, NULL),
           ($2, $3, 2, $5, 'payment',  $6, 0.00, NULL, $1)",
    )
    .bind(cash_line_id)
    .bind(profile_line_id)
    .bind(entry_id)
    .bind(wallet.ledger_account_id)
    .bind(profile.ledger_account_id)
    .bind(amount)
    .bind(wallet.payment_method_id)
    .execute(&mut *conn)
    .await?;

    let (payment_id, _doc_number): (Uuid, i64) = sqlx::query_as(
        "INSERT INTO payments
            (kind, direction, total, journal_entry_id, payroll_profile_id,
             payroll_settlement_id, created_by)
         VALUES ('employee_payment', 'outflow', $1, $2, $3, $4, $5)
         RETURNING id, doc_number",
    )
    .bind(amount)
    .bind(entry_id)
    .bind(profile.profile_id)
    .bind(payroll_settlement_id)
    .bind(actor)
    .fetch_one(&mut *conn)
    .await?;

    sqlx::query(
        "INSERT INTO payment_tenders
            (payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id)
         VALUES ($1, 1, $2, $3, $4, $5)",
    )
    .bind(payment_id)
    .bind(wallet.payment_method_id)
    .bind(wallet.wallet_id)
    .bind(amount)
    .bind(cash_line_id)
    .execute(&mut *conn)
    .await?;

    Ok(EmployeePaymentFixture {
        profile_line_id,
        entry_id,
    })
}

async fn settlement_balance(pool: &PgPool, settlement_id: Uuid) -> SettlementBalance {
    sqlx::query_as::<_, SettlementBalance>(
        "SELECT settlement_id, payroll_profile_id, net_total, paid_total,
                outstanding_total, is_voided, status
         FROM ledger_payroll_settlement_balances
         WHERE settlement_id = $1",
    )
    .bind(settlement_id)
    .fetch_one(pool)
    .await
    .expect("read payroll settlement balance view")
}

async fn employee_balance(pool: &PgPool, profile_id: Uuid) -> EmployeeBalance {
    sqlx::query_as::<_, EmployeeBalance>(
        "SELECT payroll_profile_id, user_id, ledger_account_id, accrued_total,
                paid_total, allocated_total, payable_balance, advance_credit,
                net_balance
         FROM ledger_employee_balances
         WHERE payroll_profile_id = $1",
    )
    .bind(profile_id)
    .fetch_one(pool)
    .await
    .expect("read employee balance view")
}

#[sqlx::test]
async fn payroll_enums_control_account_and_ledger_account_constraints(pool: PgPool) {
    let employee_ap_label: Vec<String> = sqlx::query_scalar(
        "SELECT e.enumlabel::text
         FROM pg_enum e
         JOIN pg_type t ON t.oid = e.enumtypid
         WHERE t.typname = 'ledger_account_kind'
           AND e.enumlabel = 'employee_ap'",
    )
    .fetch_all(&pool)
    .await
    .expect("inspect employee_ap enum label");
    assert_eq!(employee_ap_label, vec!["employee_ap".to_string()]);

    let payroll_label: Vec<String> = sqlx::query_scalar(
        "SELECT e.enumlabel::text
         FROM pg_enum e
         JOIN pg_type t ON t.oid = e.enumtypid
         WHERE t.typname = 'journal_entry_type'
           AND e.enumlabel = 'payroll'",
    )
    .fetch_all(&pool)
    .await
    .expect("inspect payroll enum label");
    assert_eq!(payroll_label, vec!["payroll".to_string()]);

    let account: Option<(String, String, String)> = sqlx::query_as(
        "SELECT code, kind::text, normal_side::text
         FROM ledger_accounts
         WHERE id = $1",
    )
    .bind(Uuid::parse_str(PAYROLL_EXPENSES_ID).unwrap())
    .fetch_optional(&pool)
    .await
    .expect("read payroll_expenses control account");
    assert_eq!(
        account,
        Some((
            "payroll_expenses".to_string(),
            "expense".to_string(),
            "debit".to_string(),
        ))
    );

    let err = sqlx::query(
        "INSERT INTO ledger_accounts (id, code, kind, normal_side)
         VALUES ($1, 'bad_employee_ap', 'employee_ap', 'debit')",
    )
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .expect_err("employee_ap with debit normal side must be rejected");
    assert_check_violation(&err, "ledger_accounts_normal_side_matches_kind");

    let err = sqlx::query(
        "INSERT INTO ledger_accounts (id, code, kind, normal_side)
         VALUES ($1, 'employee_code', 'employee_ap', 'credit')",
    )
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .expect_err("employee_ap with a system code must be rejected");
    assert_check_violation(&err, "ledger_accounts_system_code_required");

    let account_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO ledger_accounts (id, kind, normal_side)
         VALUES ($1, 'employee_ap', 'credit')",
    )
    .bind(account_id)
    .execute(&pool)
    .await
    .expect("employee_ap with no code must be accepted");
}

#[sqlx::test]
async fn payroll_profiles_are_one_to_one_immutable_and_match_account_kind(pool: PgPool) {
    let first_user = seed_actor(&pool, "worker-a").await;
    let second_user = seed_actor(&pool, "worker-b").await;

    let first_account = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO ledger_accounts (id, kind, normal_side)
         VALUES ($1, 'employee_ap', 'credit')",
    )
    .bind(first_account)
    .execute(&pool)
    .await
    .expect("seed first employee account");

    let profile_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO payroll_profiles
            (id, user_id, ledger_account_id, pay_frequency, base_salary, hire_date, note)
         VALUES ($1, $2, $3, 'monthly', 50000.00, DATE '2025-01-10', 'initial')",
    )
    .bind(profile_id)
    .bind(first_user)
    .bind(first_account)
    .execute(&pool)
    .await
    .expect("insert payroll profile");

    let second_account = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO ledger_accounts (id, kind, normal_side)
         VALUES ($1, 'employee_ap', 'credit')",
    )
    .bind(second_account)
    .execute(&pool)
    .await
    .expect("seed second employee account");

    let err = sqlx::query(
        "INSERT INTO payroll_profiles
            (id, user_id, ledger_account_id, pay_frequency, base_salary)
         VALUES ($1, $2, $3, 'monthly', 1000.00)",
    )
    .bind(Uuid::now_v7())
    .bind(first_user)
    .bind(second_account)
    .execute(&pool)
    .await
    .expect_err("duplicate user_id must be rejected");
    assert_unique_violation(&err, "payroll_profiles_user_id_key");

    let err = sqlx::query(
        "INSERT INTO payroll_profiles
            (id, user_id, ledger_account_id, pay_frequency, base_salary)
         VALUES ($1, $2, $3, 'monthly', 1000.00)",
    )
    .bind(Uuid::now_v7())
    .bind(second_user)
    .bind(first_account)
    .execute(&pool)
    .await
    .expect_err("duplicate ledger_account_id must be rejected");
    assert_unique_violation(&err, "payroll_profiles_ledger_account_id_key");

    let customer_account = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO ledger_accounts (id, kind, normal_side)
         VALUES ($1, 'customer_ar', 'debit')",
    )
    .bind(customer_account)
    .execute(&pool)
    .await
    .expect("seed customer account");

    let third_user = seed_actor(&pool, "worker-c").await;
    let err = sqlx::query(
        "INSERT INTO payroll_profiles
            (id, user_id, ledger_account_id, pay_frequency, base_salary)
         VALUES ($1, $2, $3, 'monthly', 1000.00)",
    )
    .bind(Uuid::now_v7())
    .bind(third_user)
    .bind(customer_account)
    .execute(&pool)
    .await
    .expect_err("non employee_ap ledger account must be rejected");
    assert!(
        err.to_string().contains("employee_ap"),
        "unexpected account kind error: {err}"
    );

    let err = sqlx::query(
        "INSERT INTO payroll_profiles
            (id, user_id, ledger_account_id, pay_frequency, base_salary)
         VALUES ($1, $2, $3, 'yearly', 1000.00)",
    )
    .bind(Uuid::now_v7())
    .bind(first_user)
    .bind(second_account)
    .execute(&pool)
    .await
    .expect_err("invalid pay_frequency must be rejected");
    assert_check_violation(&err, "payroll_profiles_pay_frequency_valid");

    let negative_user = seed_actor(&pool, "worker-d").await;
    let err = sqlx::query(
        "INSERT INTO payroll_profiles
            (id, user_id, ledger_account_id, pay_frequency, base_salary)
         VALUES ($1, $2, $3, 'monthly', -1.00)",
    )
    .bind(Uuid::now_v7())
    .bind(negative_user)
    .bind(second_account)
    .execute(&pool)
    .await
    .expect_err("negative base_salary must be rejected");
    assert_check_violation(&err, "payroll_profiles_base_salary_not_negative");

    let blank_note_user = seed_actor(&pool, "worker-e").await;
    let err = sqlx::query(
        "INSERT INTO payroll_profiles
            (id, user_id, ledger_account_id, pay_frequency, base_salary, note)
         VALUES ($1, $2, $3, 'monthly', 1000.00, '   ')",
    )
    .bind(Uuid::now_v7())
    .bind(blank_note_user)
    .bind(second_account)
    .execute(&pool)
    .await
    .expect_err("blank payroll profile note must be rejected");
    assert_check_violation(&err, "payroll_profiles_note_not_blank");

    let err = sqlx::query("DELETE FROM payroll_profiles WHERE id = $1")
        .bind(profile_id)
        .execute(&pool)
        .await
        .expect_err("deleting a payroll profile must be rejected");
    assert!(
        err.to_string().contains("cannot delete"),
        "unexpected delete error: {err}"
    );

    for (label, sql, bind_id) in [
        (
            "id",
            "UPDATE payroll_profiles SET id = $2 WHERE id = $1",
            Some(Uuid::now_v7()),
        ),
        (
            "user_id",
            "UPDATE payroll_profiles SET user_id = $2 WHERE id = $1",
            Some(second_user),
        ),
        (
            "created_at",
            "UPDATE payroll_profiles SET created_at = now() - interval '1 day' WHERE id = $1",
            None,
        ),
    ] {
        let mut query = sqlx::query(sql).bind(profile_id);
        if let Some(value) = bind_id {
            query = query.bind(value);
        }
        let err = query.execute(&pool).await.expect_err(&format!(
            "updating immutable field {label} must be rejected"
        ));
        assert!(
            err.to_string().contains("immutable")
                || err.to_string().contains("cannot be changed")
                || err.to_string().contains("cannot change"),
            "unexpected error for {label}: {err}"
        );
    }

    let another_account = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO ledger_accounts (id, kind, normal_side)
         VALUES ($1, 'employee_ap', 'credit')",
    )
    .bind(another_account)
    .execute(&pool)
    .await
    .expect("seed another employee account");
    let err = sqlx::query("UPDATE payroll_profiles SET ledger_account_id = $2 WHERE id = $1")
        .bind(profile_id)
        .bind(another_account)
        .execute(&pool)
        .await
        .expect_err("ledger_account_id must be immutable");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected ledger_account_id error: {err}"
    );

    let before: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM payroll_profiles WHERE id = $1")
            .bind(profile_id)
            .fetch_one(&pool)
            .await
            .expect("read updated_at");
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    let updated: (
        String,
        Decimal,
        bool,
        Option<String>,
        chrono::DateTime<chrono::Utc>,
    ) = sqlx::query_as(
        "UPDATE payroll_profiles
             SET pay_frequency = 'biweekly', base_salary = 55000.00,
                 is_active = false, note = 'updated'
             WHERE id = $1
             RETURNING pay_frequency, base_salary, is_active, note, updated_at",
    )
    .bind(profile_id)
    .fetch_one(&pool)
    .await
    .expect("mutable profile fields must update");
    assert_eq!(updated.0, "biweekly");
    assert_eq!(updated.1, dec!(55000.00));
    assert!(!updated.2);
    assert_eq!(updated.3.as_deref(), Some("updated"));
    assert!(updated.4 > before, "profile update must bump updated_at");
}

#[sqlx::test]
async fn payroll_settlements_constraints_immutability_and_item_totals(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let other_actor = seed_actor(&pool, "other-actor").await;
    let profile = seed_payroll_profile(&pool, "worker", "monthly", dec!(50000.00)).await;
    let other_profile =
        seed_payroll_profile(&pool, "other-worker", "monthly", dec!(40000.00)).await;
    let settlement_date = NaiveDate::from_ymd_opt(2026, 2, 15).unwrap();

    let mut tx = pool.begin().await.expect("begin settlement with items");
    let settlement_id = insert_settlement(
        &mut tx,
        actor,
        profile.profile_id,
        dec!(1000.00),
        dec!(100.00),
        dec!(50.00),
        dec!(1050.00),
        settlement_date,
        Some("pay-1"),
        &[
            ("addition", "Bonus", dec!(100.00)),
            ("deduction", "Advance tax", dec!(50.00)),
        ],
    )
    .await
    .expect("insert settlement with matching items");
    tx.commit().await.expect("commit settlement with items");

    let doc_number: i64 =
        sqlx::query_scalar("SELECT doc_number FROM payroll_settlements WHERE id = $1")
            .bind(settlement_id)
            .fetch_one(&pool)
            .await
            .expect("read settlement doc_number");
    assert!(doc_number > 0);

    let mut tx = pool.begin().await.expect("begin duplicate idempotency tx");
    let err = insert_settlement(
        &mut tx,
        actor,
        profile.profile_id,
        dec!(500.00),
        dec!(0),
        dec!(0),
        dec!(500.00),
        settlement_date,
        Some("pay-1"),
        &[],
    )
    .await
    .expect_err("duplicate idempotency_key must be rejected");
    tx.rollback().await.expect("rollback duplicate idempotency");
    assert_unique_violation(&err, "payroll_settlements_idempotency_key_unique");

    let null_key_one = seed_settlement(
        &pool,
        actor,
        profile.profile_id,
        settlement_date,
        dec!(100.00),
    )
    .await;
    let null_key_two = seed_settlement(
        &pool,
        actor,
        profile.profile_id,
        settlement_date,
        dec!(200.00),
    )
    .await;
    assert_ne!(null_key_one, null_key_two);
    let second_doc_number: i64 =
        sqlx::query_scalar("SELECT doc_number FROM payroll_settlements WHERE id = $1")
            .bind(null_key_two)
            .fetch_one(&pool)
            .await
            .expect("read second doc_number");
    assert!(second_doc_number > doc_number);

    #[allow(clippy::too_many_arguments)]
    async fn try_insert_settlement_header(
        pool: &PgPool,
        actor: Uuid,
        profile_id: Uuid,
        base: Decimal,
        additions: Decimal,
        deductions: Decimal,
        net: Decimal,
        note: Option<&str>,
        idempotency_key: Option<&str>,
    ) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO payroll_settlements
                (id, payroll_profile_id, period_start, period_end, settlement_date,
                 base_amount, additions_total, deductions_total, net_total,
                 note, idempotency_key, created_by)
             VALUES ($1, $2, DATE '2026-01-01', DATE '2026-01-31',
                     DATE '2026-02-15', $3, $4, $5, $6, $7, $8, $9)
             RETURNING id",
        )
        .bind(id)
        .bind(profile_id)
        .bind(base)
        .bind(additions)
        .bind(deductions)
        .bind(net)
        .bind(note)
        .bind(idempotency_key)
        .bind(actor)
        .fetch_one(pool)
        .await?;
        Ok(id)
    }

    let err = try_insert_settlement_header(
        &pool,
        actor,
        profile.profile_id,
        dec!(-1),
        dec!(0),
        dec!(0),
        dec!(100),
        None,
        None,
    )
    .await
    .expect_err("negative base_amount must be rejected");
    assert_check_violation(&err, "payroll_settlements_base_amount_not_negative");

    let err = try_insert_settlement_header(
        &pool,
        actor,
        profile.profile_id,
        dec!(100),
        dec!(0),
        dec!(0),
        dec!(90),
        None,
        None,
    )
    .await
    .expect_err("net_total mismatch must be rejected");
    assert_check_violation(&err, "payroll_settlements_net_total_valid");

    let err = try_insert_settlement_header(
        &pool,
        actor,
        profile.profile_id,
        dec!(0),
        dec!(0),
        dec!(0),
        dec!(0),
        None,
        None,
    )
    .await
    .expect_err("net_total must be positive");
    assert_check_violation(&err, "payroll_settlements_net_total_valid");

    let err = try_insert_settlement_header(
        &pool,
        actor,
        profile.profile_id,
        dec!(100),
        dec!(-1),
        dec!(0),
        dec!(99),
        None,
        None,
    )
    .await
    .expect_err("negative additions_total must be rejected");
    assert_check_violation(&err, "payroll_settlements_additions_total_not_negative");

    let err = try_insert_settlement_header(
        &pool,
        actor,
        profile.profile_id,
        dec!(100),
        dec!(0),
        dec!(-1),
        dec!(101),
        None,
        None,
    )
    .await
    .expect_err("negative deductions_total must be rejected");
    assert_check_violation(&err, "payroll_settlements_deductions_total_not_negative");

    let err = try_insert_settlement_header(
        &pool,
        actor,
        profile.profile_id,
        dec!(100),
        dec!(0),
        dec!(0),
        dec!(100),
        Some("   "),
        None,
    )
    .await
    .expect_err("blank note must be rejected");
    assert_check_violation(&err, "payroll_settlements_note_not_blank");

    let err = try_insert_settlement_header(
        &pool,
        actor,
        profile.profile_id,
        dec!(100),
        dec!(0),
        dec!(0),
        dec!(100),
        None,
        Some("   "),
    )
    .await
    .expect_err("blank idempotency key must be rejected");
    assert_check_violation(&err, "payroll_settlements_idempotency_key_not_blank");

    let err = sqlx::query(
        "INSERT INTO payroll_settlements
            (id, payroll_profile_id, period_start, period_end, settlement_date,
             base_amount, additions_total, deductions_total, net_total, created_by)
         VALUES ($1, $2, DATE '2026-02-01', DATE '2026-01-31', DATE '2026-02-15',
                 100.00, 0.00, 0.00, 100.00, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(profile.profile_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("inverted period must be rejected");
    assert_check_violation(&err, "payroll_settlements_period_order_check");

    let err = sqlx::query(
        "INSERT INTO payroll_settlements
            (id, payroll_profile_id, period_start, period_end, settlement_date, due_date,
             base_amount, additions_total, deductions_total, net_total, created_by)
         VALUES ($1, $2, DATE '2026-01-01', DATE '2026-01-31', DATE '2026-02-15',
                 DATE '2026-02-14', 100.00, 0.00, 0.00, 100.00, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(profile.profile_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("due_date before settlement_date must be rejected");
    assert_check_violation(&err, "payroll_settlements_due_date_check");

    for (label, position, kind, item_label, amount, constraint) in [
        (
            "negative position",
            -1,
            "addition",
            "Bonus",
            dec!(10),
            "payroll_settlement_items_position_not_negative",
        ),
        (
            "invalid kind",
            10,
            "other",
            "Bonus",
            dec!(10),
            "payroll_settlement_items_kind_valid",
        ),
        (
            "blank label",
            11,
            "addition",
            "   ",
            dec!(10),
            "payroll_settlement_items_label_not_blank",
        ),
        (
            "zero amount",
            12,
            "addition",
            "Bonus",
            dec!(0),
            "payroll_settlement_items_amount_positive",
        ),
    ] {
        let err = sqlx::query(
            "INSERT INTO payroll_settlement_items
                (id, payroll_settlement_id, position, kind, label, amount)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(Uuid::now_v7())
        .bind(settlement_id)
        .bind(position)
        .bind(kind)
        .bind(item_label)
        .bind(amount)
        .execute(&pool)
        .await
        .expect_err(label);
        assert_check_violation(&err, constraint);
    }

    let err = sqlx::query(
        "INSERT INTO payroll_settlement_items
            (id, payroll_settlement_id, position, kind, label, amount)
         VALUES ($1, $2, 0, 'addition', 'Duplicate position', 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(settlement_id)
    .execute(&pool)
    .await
    .expect_err("duplicate item position must be rejected");
    assert_unique_violation(&err, "payroll_settlement_items_settlement_position_key");

    let mut tx = pool.begin().await.expect("begin mismatched totals tx");
    insert_settlement(
        &mut tx,
        actor,
        profile.profile_id,
        dec!(1000.00),
        dec!(100.00),
        dec!(0),
        dec!(1100.00),
        settlement_date,
        None,
        &[("addition", "Bonus", dec!(50.00))],
    )
    .await
    .expect("insert mismatched settlement");
    let err = tx
        .commit()
        .await
        .expect_err("item totals mismatch must fail at commit");
    assert!(
        err.to_string().contains("items totals"),
        "unexpected totals error: {err}"
    );

    let err = sqlx::query("DELETE FROM payroll_settlements WHERE id = $1")
        .bind(settlement_id)
        .execute(&pool)
        .await
        .expect_err("deleting a settlement must be rejected");
    assert!(
        err.to_string().contains("cannot delete") || err.to_string().contains("immutable"),
        "unexpected delete error: {err}"
    );

    for (label, sql, bind_value) in [
        (
            "base_amount",
            "UPDATE payroll_settlements SET base_amount = 2000.00 WHERE id = $1",
            None,
        ),
        (
            "net_total",
            "UPDATE payroll_settlements SET net_total = 2000.00 WHERE id = $1",
            None,
        ),
        (
            "payroll_profile_id",
            "UPDATE payroll_settlements SET payroll_profile_id = $2 WHERE id = $1",
            Some(other_profile.profile_id),
        ),
        (
            "period_start",
            "UPDATE payroll_settlements SET period_start = DATE '2025-12-01' WHERE id = $1",
            None,
        ),
        (
            "settlement_date",
            "UPDATE payroll_settlements SET settlement_date = DATE '2026-02-16' WHERE id = $1",
            None,
        ),
        (
            "idempotency_key",
            "UPDATE payroll_settlements SET idempotency_key = 'changed' WHERE id = $1",
            None,
        ),
        (
            "created_by",
            "UPDATE payroll_settlements SET created_by = $2 WHERE id = $1",
            Some(other_actor),
        ),
    ] {
        let mut query = sqlx::query(sql).bind(settlement_id);
        if let Some(value) = bind_value {
            query = query.bind(value);
        }
        let err = query.execute(&pool).await.expect_err(&format!(
            "updating immutable settlement field {label} must be rejected"
        ));
        assert!(
            err.to_string().contains("immutable") || err.to_string().contains("only due_date"),
            "unexpected error for {label}: {err}"
        );
    }

    let err =
        sqlx::query("UPDATE payroll_settlements SET due_date = DATE '2026-02-14' WHERE id = $1")
            .bind(settlement_id)
            .execute(&pool)
            .await
            .expect_err("due_date before settlement_date must be rejected");
    assert_check_violation(&err, "payroll_settlements_due_date_check");

    let before: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM payroll_settlements WHERE id = $1")
            .bind(settlement_id)
            .fetch_one(&pool)
            .await
            .expect("read settlement updated_at");
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    let updated: (
        Option<NaiveDate>,
        Option<String>,
        chrono::DateTime<chrono::Utc>,
    ) = sqlx::query_as(
        "UPDATE payroll_settlements
             SET due_date = DATE '2026-03-01', note = 'updated'
             WHERE id = $1
             RETURNING due_date, note, updated_at",
    )
    .bind(settlement_id)
    .fetch_one(&pool)
    .await
    .expect("due_date and note update must succeed");
    assert_eq!(
        updated.0,
        Some(NaiveDate::from_ymd_opt(2026, 3, 1).unwrap())
    );
    assert_eq!(updated.1.as_deref(), Some("updated"));
    assert!(
        updated.2 > before,
        "mutable settlement update must bump updated_at"
    );

    let item_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM payroll_settlement_items WHERE payroll_settlement_id = $1 LIMIT 1",
    )
    .bind(settlement_id)
    .fetch_one(&pool)
    .await
    .expect("read settlement item id");

    let err = sqlx::query("UPDATE payroll_settlement_items SET amount = 200.00 WHERE id = $1")
        .bind(item_id)
        .execute(&pool)
        .await
        .expect_err("settlement items must be append-only on update");
    assert!(
        err.to_string().contains("append-only"),
        "unexpected item update error: {err}"
    );

    let err = sqlx::query("DELETE FROM payroll_settlement_items WHERE id = $1")
        .bind(item_id)
        .execute(&pool)
        .await
        .expect_err("settlement items must be append-only on delete");
    assert!(
        err.to_string().contains("append-only"),
        "unexpected item delete error: {err}"
    );
}

#[sqlx::test]
async fn payroll_ledger_views_advances_void_and_reallocation(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let profile = seed_payroll_profile(&pool, "worker-a", "monthly", dec!(50000.00)).await;
    let other_profile = seed_payroll_profile(&pool, "worker-b", "monthly", dec!(40000.00)).await;
    let wallet = seed_wallet(&pool).await;
    let settlement_date = NaiveDate::from_ymd_opt(2026, 2, 15).unwrap();

    let mut tx = pool.begin().await.expect("begin create expenses seed");
    let category_id: Uuid =
        sqlx::query_scalar("SELECT id FROM expense_categories WHERE name = 'Utilities'")
            .fetch_one(&mut *tx)
            .await
            .expect("seeded expense category");
    let expense_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO expenses
            (id, category_id, payee_name, document_type, description, expense_date,
             total, created_by)
         VALUES ($1, $2, 'Acme', 'invoice', 'Test expense', DATE '2026-01-15', 10.00, $3)",
    )
    .bind(expense_id)
    .bind(category_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("seed expense");
    tx.commit().await.expect("commit expense seed");

    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'payroll', $2)",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("payroll entry without settlement must be rejected");
    assert_check_violation(&err, "journal_entries_source_matches_type");

    let settlement_a = seed_settlement(
        &pool,
        actor,
        profile.profile_id,
        settlement_date,
        dec!(1000.00),
    )
    .await;

    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, payroll_settlement_id, created_by)
         VALUES ($1, 'receipt', $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(settlement_a)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("receipt entry with payroll_settlement_id must be rejected");
    assert_check_violation(&err, "journal_entries_source_matches_type");

    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, payroll_settlement_id, created_by)
         VALUES ($1, 'expense', $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(settlement_a)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("expense entry with payroll_settlement_id must be rejected");
    assert_check_violation(&err, "journal_entries_source_matches_type");

    let err = sqlx::query(
        "INSERT INTO journal_entries
            (id, entry_type, expense_id, payroll_settlement_id, created_by)
         VALUES ($1, 'payment', $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(expense_id)
    .bind(settlement_a)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("journal entry with two document sources must be rejected");
    assert_eq!(
        db_error_code(&err).as_deref(),
        Some("23514"),
        "expected check violation: {err}"
    );

    let mut tx = pool.begin().await.expect("begin accrual tx");
    let (accrual_entry, charge_line_a) = post_payroll_accrual(
        &mut tx,
        actor,
        settlement_a,
        profile.ledger_account_id,
        dec!(1000.00),
    )
    .await
    .expect("post payroll accrual");
    tx.commit().await.expect("commit payroll accrual");

    let balance = settlement_balance(&pool, settlement_a).await;
    assert_eq!(
        balance,
        SettlementBalance {
            settlement_id: settlement_a,
            payroll_profile_id: profile.profile_id,
            net_total: dec!(1000.00),
            paid_total: dec!(0.00),
            outstanding_total: dec!(1000.00),
            is_voided: false,
            status: "pending".to_string(),
        }
    );

    let mut tx = pool.begin().await.expect("begin duplicate accrual tx");
    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, payroll_settlement_id, created_by)
         VALUES ($1, 'payroll', $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(settlement_a)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect_err("second payroll accrual for a settlement must be rejected");
    tx.rollback().await.expect("rollback duplicate accrual");
    assert_unique_violation(&err, "journal_entries_one_per_payroll_settlement");

    let settlement_b = seed_settlement(
        &pool,
        actor,
        profile.profile_id,
        settlement_date,
        dec!(500.00),
    )
    .await;

    // Payroll accrual charge must post to the settlement's profile account.
    let mut tx = pool.begin().await.expect("begin wrong profile line tx");
    let temp_entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, payroll_settlement_id, created_by)
         VALUES ($1, 'payroll', $2, $3)",
    )
    .bind(temp_entry)
    .bind(settlement_b)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert temp payroll header");
    let err = sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES ($1, $2, 1, $3, 'charge', 0.00, 100.00)",
    )
    .bind(Uuid::now_v7())
    .bind(temp_entry)
    .bind(other_profile.ledger_account_id)
    .execute(&mut *tx)
    .await
    .expect_err("charge on another employee account must be rejected");
    tx.rollback().await.expect("rollback wrong profile line");
    assert!(
        err.to_string().contains("payroll settlement profile"),
        "unexpected wrong profile error: {err}"
    );

    // Payroll expense_leg must post to the seeded payroll_expenses account.
    let mut tx = pool.begin().await.expect("begin wrong expense line tx");
    let temp_entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, payroll_settlement_id, created_by)
         VALUES ($1, 'payroll', $2, $3)",
    )
    .bind(temp_entry)
    .bind(settlement_b)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert temp payroll header");
    let err = sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES ($1, $2, 1, $3, 'expense_leg', 100.00, 0.00)",
    )
    .bind(Uuid::now_v7())
    .bind(temp_entry)
    .bind(Uuid::parse_str(OPERATING_EXPENSES_ID).unwrap())
    .execute(&mut *tx)
    .await
    .expect_err("payroll expense on wrong expense account must be rejected");
    tx.rollback().await.expect("rollback wrong expense line");
    assert!(
        err.to_string().contains("payroll_expenses"),
        "unexpected wrong expense error: {err}"
    );

    // employee_ap line-side and counterpart rules.
    let invalid_lines = [
        (
            "charge",
            dec!(100.00),
            dec!(0),
            None,
            "employee_ap charge line must post to credit",
        ),
        (
            "payment",
            dec!(0),
            dec!(100.00),
            None,
            "employee_ap payment line must post to debit",
        ),
        (
            "payment",
            dec!(100.00),
            dec!(0),
            None,
            "requires counterpart_line_id",
        ),
        (
            "payment",
            dec!(100.00),
            dec!(0),
            Some("payment_method"),
            "must not set payment_method_id",
        ),
        (
            "return_credit",
            dec!(0),
            dec!(100.00),
            None,
            "invalid line_kind",
        ),
    ];
    for (line_kind, debit, credit, payment_method, expected) in invalid_lines {
        let mut tx = pool.begin().await.expect("begin invalid employee line tx");
        let entry_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, created_by)
             VALUES ($1, 'payment', $2)",
        )
        .bind(entry_id)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .expect("insert temp payment header");
        let payment_method_id = payment_method.map(|_| wallet.payment_method_id);
        let err = sqlx::query(
            "INSERT INTO journal_lines
                (id, entry_id, line_no, account_id, line_kind, debit, credit,
                 payment_method_id)
             VALUES ($1, $2, 1, $3, $4::journal_line_kind, $5, $6, $7)",
        )
        .bind(Uuid::now_v7())
        .bind(entry_id)
        .bind(profile.ledger_account_id)
        .bind(line_kind)
        .bind(debit)
        .bind(credit)
        .bind(payment_method_id)
        .execute(&mut *tx)
        .await
        .expect_err(expected);
        tx.rollback().await.expect("rollback invalid employee line");
        assert!(
            err.to_string().contains(expected),
            "expected `{expected}`, got: {err}"
        );
    }

    // Settlement-directed payment line must post to the settlement profile account.
    let mut tx = pool.begin().await.expect("begin wrong payment profile tx");
    let temp_entry = Uuid::now_v7();
    let cash_line = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, payroll_settlement_id, created_by)
         VALUES ($1, 'payment', $2, $3)",
    )
    .bind(temp_entry)
    .bind(settlement_a)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert temp payment header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id)
         VALUES ($1, $2, 1, $3, 'cash_leg', 0.00, 100.00, $4)",
    )
    .bind(cash_line)
    .bind(temp_entry)
    .bind(wallet.ledger_account_id)
    .bind(wallet.payment_method_id)
    .execute(&mut *tx)
    .await
    .expect("insert temp cash leg");
    let err = sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             counterpart_line_id)
         VALUES ($1, $2, 2, $3, 'payment', 100.00, 0.00, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(temp_entry)
    .bind(other_profile.ledger_account_id)
    .bind(cash_line)
    .execute(&mut *tx)
    .await
    .expect_err("payment line on another employee account must be rejected");
    tx.rollback().await.expect("rollback wrong payment profile");
    assert!(
        err.to_string().contains("payroll settlement profile"),
        "unexpected wrong payment profile error: {err}"
    );

    // Advance payment with no settlement link; allocation later drains it.
    let mut tx = pool.begin().await.expect("begin advance payment tx");
    let advance = post_employee_payment(&mut tx, actor, profile, wallet, None, dec!(600.00))
        .await
        .expect("post advance employee payment");
    tx.commit().await.expect("commit advance payment");

    let balance = settlement_balance(&pool, settlement_a).await;
    assert_eq!(balance.status, "pending");
    assert_eq!(balance.paid_total, dec!(0.00));

    let employee = employee_balance(&pool, profile.profile_id).await;
    assert_eq!(employee.accrued_total, dec!(1000.00));
    assert_eq!(employee.paid_total, dec!(600.00));
    assert_eq!(employee.allocated_total, dec!(0.00));
    assert_eq!(employee.payable_balance, dec!(1000.00));
    assert_eq!(employee.advance_credit, dec!(600.00));
    assert_eq!(employee.net_balance, dec!(400.00));

    let mut tx = pool.begin().await.expect("begin advance allocation tx");
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 400.00)",
    )
    .bind(Uuid::now_v7())
    .bind(advance.profile_line_id)
    .bind(charge_line_a)
    .execute(&mut *tx)
    .await
    .expect("allocate advance to settlement A");
    tx.commit().await.expect("commit advance allocation");

    let balance = settlement_balance(&pool, settlement_a).await;
    assert_eq!(
        balance,
        SettlementBalance {
            settlement_id: settlement_a,
            payroll_profile_id: profile.profile_id,
            net_total: dec!(1000.00),
            paid_total: dec!(400.00),
            outstanding_total: dec!(600.00),
            is_voided: false,
            status: "partial".to_string(),
        }
    );
    let employee = employee_balance(&pool, profile.profile_id).await;
    assert_eq!(employee.allocated_total, dec!(400.00));
    assert_eq!(employee.payable_balance, dec!(600.00));
    assert_eq!(employee.advance_credit, dec!(200.00));
    assert_eq!(employee.net_balance, dec!(400.00));

    // Void the accrual by posting a reversal; active allocations to it are
    // ignored and the advance returns to available advance_credit.
    let mut tx = pool.begin().await.expect("begin void accrual tx");
    reverse_entry(&mut tx, actor, accrual_entry)
        .await
        .expect("post payroll accrual reversal");
    tx.commit().await.expect("commit payroll accrual reversal");

    let balance = settlement_balance(&pool, settlement_a).await;
    assert_eq!(
        balance,
        SettlementBalance {
            settlement_id: settlement_a,
            payroll_profile_id: profile.profile_id,
            net_total: dec!(1000.00),
            paid_total: dec!(0.00),
            outstanding_total: dec!(0.00),
            is_voided: true,
            status: "voided".to_string(),
        }
    );
    let employee = employee_balance(&pool, profile.profile_id).await;
    assert_eq!(employee.accrued_total, dec!(0.00));
    assert_eq!(employee.paid_total, dec!(600.00));
    assert_eq!(employee.allocated_total, dec!(0.00));
    assert_eq!(employee.payable_balance, dec!(0.00));
    assert_eq!(employee.advance_credit, dec!(600.00));
    assert_eq!(employee.net_balance, dec!(-600.00));

    let mut tx = pool.begin().await.expect("begin settlement B accrual tx");
    let (_accrual_b, charge_line_b) = post_payroll_accrual(
        &mut tx,
        actor,
        settlement_b,
        profile.ledger_account_id,
        dec!(500.00),
    )
    .await
    .expect("post settlement B accrual");
    tx.commit().await.expect("commit settlement B accrual");

    let mut tx = pool.begin().await.expect("begin reallocation tx");
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 300.00)",
    )
    .bind(Uuid::now_v7())
    .bind(advance.profile_line_id)
    .bind(charge_line_b)
    .execute(&mut *tx)
    .await
    .expect("re-allocate advance to settlement B");
    tx.commit().await.expect("commit reallocation");

    let balance = settlement_balance(&pool, settlement_b).await;
    assert_eq!(balance.paid_total, dec!(300.00));
    assert_eq!(balance.outstanding_total, dec!(200.00));
    assert_eq!(balance.status, "partial");
    let employee = employee_balance(&pool, profile.profile_id).await;
    assert_eq!(employee.accrued_total, dec!(500.00));
    assert_eq!(employee.paid_total, dec!(600.00));
    assert_eq!(employee.allocated_total, dec!(300.00));
    assert_eq!(employee.payable_balance, dec!(200.00));
    assert_eq!(employee.advance_credit, dec!(300.00));
    assert_eq!(employee.net_balance, dec!(-100.00));

    let mut tx = pool.begin().await.expect("begin second advance tx");
    let second_advance = post_employee_payment(&mut tx, actor, profile, wallet, None, dec!(200.00))
        .await
        .expect("post second advance payment");
    tx.commit().await.expect("commit second advance payment");

    let mut tx = pool.begin().await.expect("begin final allocation tx");
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 200.00)",
    )
    .bind(Uuid::now_v7())
    .bind(second_advance.profile_line_id)
    .bind(charge_line_b)
    .execute(&mut *tx)
    .await
    .expect("allocate second advance to settlement B");
    tx.commit().await.expect("commit final allocation");

    let balance = settlement_balance(&pool, settlement_b).await;
    assert_eq!(balance.paid_total, dec!(500.00));
    assert_eq!(balance.outstanding_total, dec!(0.00));
    assert_eq!(balance.status, "paid");
    let employee = employee_balance(&pool, profile.profile_id).await;
    assert_eq!(employee.allocated_total, dec!(500.00));
    assert_eq!(employee.payable_balance, dec!(0.00));
    assert_eq!(employee.advance_credit, dec!(300.00));
    assert_eq!(employee.net_balance, dec!(-300.00));

    let thread_entry = advance.entry_id;
    let entry_exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM journal_entries WHERE id = $1)")
            .bind(thread_entry)
            .fetch_one(&pool)
            .await
            .expect("confirm advance entry exists");
    assert!(entry_exists);
}

#[sqlx::test]
async fn employee_payment_shape_and_validation_guards(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let profile = seed_payroll_profile(&pool, "worker-a", "monthly", dec!(50000.00)).await;
    let other_profile = seed_payroll_profile(&pool, "worker-b", "monthly", dec!(40000.00)).await;
    let wallet = seed_wallet(&pool).await;
    let settlement_date = NaiveDate::from_ymd_opt(2026, 2, 15).unwrap();

    let settlement_a = seed_settlement(
        &pool,
        actor,
        profile.profile_id,
        settlement_date,
        dec!(1000.00),
    )
    .await;
    let settlement_b = seed_settlement(
        &pool,
        actor,
        other_profile.profile_id,
        settlement_date,
        dec!(500.00),
    )
    .await;

    let mut tx = pool.begin().await.expect("begin accrual tx");
    let (accrual_entry, _charge_line) = post_payroll_accrual(
        &mut tx,
        actor,
        settlement_a,
        profile.ledger_account_id,
        dec!(1000.00),
    )
    .await
    .expect("post payroll accrual");
    tx.commit().await.expect("commit payroll accrual");

    // Shape guards: single-row CHECK constraints report 23514 directly.
    struct InvalidShape {
        direction: &'static str,
        customer_id: Option<Uuid>,
        supplier_id: Option<Uuid>,
        payroll_profile_id: Option<Uuid>,
        payroll_settlement_id: Option<Uuid>,
    }
    let invalid_shapes = [
        InvalidShape {
            direction: "inflow",
            customer_id: None,
            supplier_id: None,
            payroll_profile_id: Some(profile.profile_id),
            payroll_settlement_id: None,
        },
        InvalidShape {
            direction: "outflow",
            customer_id: Some(Uuid::now_v7()),
            supplier_id: None,
            payroll_profile_id: None,
            payroll_settlement_id: None,
        },
        InvalidShape {
            direction: "outflow",
            customer_id: None,
            supplier_id: Some(Uuid::now_v7()),
            payroll_profile_id: None,
            payroll_settlement_id: None,
        },
        InvalidShape {
            direction: "outflow",
            customer_id: None,
            supplier_id: None,
            payroll_profile_id: None,
            payroll_settlement_id: None,
        },
    ];
    for shape in invalid_shapes {
        let err = sqlx::query(
            "INSERT INTO payments
                (id, kind, direction, total, journal_entry_id, customer_id, supplier_id,
                 payroll_profile_id, payroll_settlement_id, created_by)
             VALUES ($1, 'employee_payment', $2, 10.00, $3, $4, $5, $6, $7, $8)",
        )
        .bind(Uuid::now_v7())
        .bind(shape.direction)
        .bind(accrual_entry)
        .bind(shape.customer_id)
        .bind(shape.supplier_id)
        .bind(shape.payroll_profile_id)
        .bind(shape.payroll_settlement_id)
        .bind(actor)
        .execute(&pool)
        .await
        .expect_err("invalid employee_payment shape must be rejected");
        assert_eq!(
            db_error_code(&err).as_deref(),
            Some("23514"),
            "expected check violation, got: {err}"
        );
    }

    // An employee_payment cannot attach to a non-payment journal entry.
    let err = sqlx::query(
        "INSERT INTO payments
            (id, kind, direction, total, journal_entry_id, payroll_profile_id, created_by)
         VALUES ($1, 'employee_payment', 'outflow', 10.00, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(accrual_entry)
    .bind(profile.profile_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("employee_payment on payroll accrual entry must be rejected");
    assert!(
        err.to_string()
            .contains("requires journal entry type payment"),
        "unexpected entry type error: {err}"
    );

    // Payment document link must match the journal entry payroll_settlement_id.
    let mut tx = pool.begin().await.expect("begin mismatch settlement tx");
    let payment_entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, payroll_settlement_id, created_by)
         VALUES ($1, 'payment', $2, $3)",
    )
    .bind(payment_entry)
    .bind(settlement_a)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert temp payment header");
    let err = sqlx::query(
        "INSERT INTO payments
            (id, kind, direction, total, journal_entry_id, payroll_profile_id,
             payroll_settlement_id, created_by)
         VALUES ($1, 'employee_payment', 'outflow', 10.00, $2, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(payment_entry)
    .bind(profile.profile_id)
    .bind(settlement_b)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect_err("payment settlement link must match the journal entry");
    tx.rollback().await.expect("rollback mismatch settlement");
    assert!(
        err.to_string().contains("document links must match"),
        "unexpected document link error: {err}"
    );

    // Settlement must belong to the payment's payroll_profile_id.
    let mut tx = pool.begin().await.expect("begin ownership mismatch tx");
    let payment_entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, payroll_settlement_id, created_by)
         VALUES ($1, 'payment', $2, $3)",
    )
    .bind(payment_entry)
    .bind(settlement_a)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert temp payment header");
    let err = sqlx::query(
        "INSERT INTO payments
            (id, kind, direction, total, journal_entry_id, payroll_profile_id,
             payroll_settlement_id, created_by)
         VALUES ($1, 'employee_payment', 'outflow', 10.00, $2, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(payment_entry)
    .bind(other_profile.profile_id)
    .bind(settlement_a)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect_err("settlement profile mismatch must be rejected");
    tx.rollback().await.expect("rollback ownership mismatch");
    assert!(
        err.to_string()
            .contains("does not match payroll settlement"),
        "unexpected ownership error: {err}"
    );

    // Journal entry must carry an employee_ap payment line on the profile account.
    let mut tx = pool.begin().await.expect("begin missing line tx");
    let payment_entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, payroll_settlement_id, created_by)
         VALUES ($1, 'payment', $2, $3)",
    )
    .bind(payment_entry)
    .bind(settlement_a)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert temp payment header");
    let err = sqlx::query(
        "INSERT INTO payments
            (id, kind, direction, total, journal_entry_id, payroll_profile_id,
             payroll_settlement_id, created_by)
         VALUES ($1, 'employee_payment', 'outflow', 10.00, $2, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(payment_entry)
    .bind(profile.profile_id)
    .bind(settlement_a)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect_err("missing employee_ap payment line must be rejected");
    tx.rollback().await.expect("rollback missing line");
    assert!(
        err.to_string().contains("must have a payment line"),
        "unexpected missing line error: {err}"
    );

    // A valid linked employee_payment commits and records the settlement payment.
    let mut tx = pool.begin().await.expect("begin valid linked payment tx");
    let linked = post_employee_payment(
        &mut tx,
        actor,
        profile,
        wallet,
        Some(settlement_a),
        dec!(250.00),
    )
    .await
    .expect("post valid linked employee payment");
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 250.00)",
    )
    .bind(Uuid::now_v7())
    .bind(linked.profile_line_id)
    .bind(_charge_line)
    .execute(&mut *tx)
    .await
    .expect("allocate linked payment to settlement");
    tx.commit().await.expect("commit valid linked payment");

    let balance = settlement_balance(&pool, settlement_a).await;
    assert_eq!(balance.paid_total, dec!(250.00));
    assert_eq!(balance.outstanding_total, dec!(750.00));
    assert_eq!(balance.status, "partial");
    let _ = linked.entry_id;
}

#[sqlx::test]
async fn payroll_entries_reject_non_employee_account_and_unexpected_lines(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let profile = seed_payroll_profile(&pool, "worker-a", "monthly", dec!(50000.00)).await;
    let settlement_date = NaiveDate::from_ymd_opt(2026, 2, 15).unwrap();
    let settlement = seed_settlement(
        &pool,
        actor,
        profile.profile_id,
        settlement_date,
        dec!(1000.00),
    )
    .await;

    for (kind, normal_side, charge_is_debit) in [
        ("supplier_ap", "credit", false),
        ("expense_payable", "credit", false),
        ("customer_ar", "debit", true),
    ] {
        let account_id = Uuid::now_v7();
        let code: Option<String> = if kind == "expense_payable" {
            Some(format!("test_payable_{account_id}"))
        } else {
            None
        };
        sqlx::query(
            "INSERT INTO ledger_accounts (id, code, kind, normal_side)
             VALUES ($1, $2, $3::text::ledger_account_kind, $4::text::posting_side)",
        )
        .bind(account_id)
        .bind(code)
        .bind(kind)
        .bind(normal_side)
        .execute(&pool)
        .await
        .expect("seed non-employee ledger account");

        let mut tx = pool.begin().await.expect("begin wrong-kind payroll tx");
        let entry_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, payroll_settlement_id, created_by)
             VALUES ($1, 'payroll', $2, $3)",
        )
        .bind(entry_id)
        .bind(settlement)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .expect("insert payroll header");
        let (expense_debit, expense_credit, charge_debit, charge_credit) = if charge_is_debit {
            (dec!(0.00), dec!(100.00), dec!(100.00), dec!(0.00))
        } else {
            (dec!(100.00), dec!(0.00), dec!(0.00), dec!(100.00))
        };
        sqlx::query(
            "INSERT INTO journal_lines
                (id, entry_id, line_no, account_id, line_kind, debit, credit)
             VALUES ($1, $2, 1, $3, 'expense_leg', $4, $5)",
        )
        .bind(Uuid::now_v7())
        .bind(entry_id)
        .bind(Uuid::parse_str(PAYROLL_EXPENSES_ID).unwrap())
        .bind(expense_debit)
        .bind(expense_credit)
        .execute(&mut *tx)
        .await
        .expect("insert payroll expense leg");

        let line_result = sqlx::query(
            "INSERT INTO journal_lines
                (id, entry_id, line_no, account_id, line_kind, debit, credit)
             VALUES ($1, $2, 2, $3, 'charge', $4, $5)",
        )
        .bind(Uuid::now_v7())
        .bind(entry_id)
        .bind(account_id)
        .bind(charge_debit)
        .bind(charge_credit)
        .execute(&mut *tx)
        .await;
        let err = match line_result {
            Err(err) => {
                tx.rollback().await.expect("rollback rejected charge line");
                err
            }
            Ok(_) => tx
                .commit()
                .await
                .expect_err("payroll charge line on non-employee account must be rejected"),
        };
        assert!(
            err.to_string().contains("employee_ap")
                || err.to_string().contains("payroll settlement profile"),
            "unexpected non-employee charge error for {kind}: {err}"
        );
    }

    let adjustment_account = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO ledger_accounts (id, code, kind, normal_side)
         VALUES ($1, $2, 'adjustment', 'credit')",
    )
    .bind(adjustment_account)
    .bind(format!("test_adjustment_{adjustment_account}"))
    .execute(&pool)
    .await
    .expect("seed adjustment account");

    let mut tx = pool
        .begin()
        .await
        .expect("begin unexpected payroll line tx");
    let entry_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, payroll_settlement_id, created_by)
         VALUES ($1, 'payroll', $2, $3)",
    )
    .bind(entry_id)
    .bind(settlement)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert payroll header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES ($1, $2, 1, $3, 'expense_leg', 100.00, 0.00)",
    )
    .bind(Uuid::now_v7())
    .bind(entry_id)
    .bind(Uuid::parse_str(PAYROLL_EXPENSES_ID).unwrap())
    .execute(&mut *tx)
    .await
    .expect("insert payroll expense leg");
    let line_result = sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES ($1, $2, 2, $3, 'adjustment_leg', 0.00, 100.00)",
    )
    .bind(Uuid::now_v7())
    .bind(entry_id)
    .bind(adjustment_account)
    .execute(&mut *tx)
    .await;
    let err = match line_result {
        Err(err) => {
            tx.rollback()
                .await
                .expect("rollback unexpected payroll line");
            err
        }
        Ok(_) => tx
            .commit()
            .await
            .expect_err("unexpected line kind on payroll entry must be rejected"),
    };
    assert!(
        err.to_string().contains("only permit") || err.to_string().contains("expense_leg"),
        "unexpected payroll line kind error: {err}"
    );
}

#[sqlx::test]
async fn linked_payment_entries_reject_non_employee_payment_lines(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let profile = seed_payroll_profile(&pool, "worker-a", "monthly", dec!(50000.00)).await;
    let wallet = seed_wallet(&pool).await;
    let settlement_date = NaiveDate::from_ymd_opt(2026, 2, 15).unwrap();
    let settlement = seed_settlement(
        &pool,
        actor,
        profile.profile_id,
        settlement_date,
        dec!(1000.00),
    )
    .await;

    for (kind, normal_side, payer_is_debit) in [
        ("supplier_ap", "credit", true),
        ("expense_payable", "credit", true),
        ("customer_ar", "debit", false),
    ] {
        let account_id = Uuid::now_v7();
        let code: Option<String> = if kind == "expense_payable" {
            Some(format!("test_linked_payable_{account_id}"))
        } else {
            None
        };
        sqlx::query(
            "INSERT INTO ledger_accounts (id, code, kind, normal_side)
             VALUES ($1, $2, $3::text::ledger_account_kind, $4::text::posting_side)",
        )
        .bind(account_id)
        .bind(code)
        .bind(kind)
        .bind(normal_side)
        .execute(&pool)
        .await
        .expect("seed non-employee ledger account");

        let mut tx = pool.begin().await.expect("begin wrong-kind payment tx");
        let entry_id = Uuid::now_v7();
        let cash_line_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO journal_entries (id, entry_type, payroll_settlement_id, created_by)
             VALUES ($1, 'payment', $2, $3)",
        )
        .bind(entry_id)
        .bind(settlement)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .expect("insert linked payment header");
        let (cash_debit, cash_credit) = if payer_is_debit {
            (dec!(0.00), dec!(100.00))
        } else {
            (dec!(100.00), dec!(0.00))
        };
        sqlx::query(
            "INSERT INTO journal_lines
                (id, entry_id, line_no, account_id, line_kind, debit, credit,
                 payment_method_id)
             VALUES ($1, $2, 1, $3, 'cash_leg', $4, $5, $6)",
        )
        .bind(cash_line_id)
        .bind(entry_id)
        .bind(wallet.ledger_account_id)
        .bind(cash_debit)
        .bind(cash_credit)
        .bind(wallet.payment_method_id)
        .execute(&mut *tx)
        .await
        .expect("insert linked payment cash leg");

        let line_result = sqlx::query(
            "INSERT INTO journal_lines
                (id, entry_id, line_no, account_id, line_kind, debit, credit,
                 counterpart_line_id)
             VALUES ($1, $2, 2, $3, 'payment', $4, $5, $6)",
        )
        .bind(Uuid::now_v7())
        .bind(entry_id)
        .bind(account_id)
        .bind(cash_credit)
        .bind(cash_debit)
        .bind(cash_line_id)
        .execute(&mut *tx)
        .await;
        let err = match line_result {
            Err(err) => {
                tx.rollback().await.expect("rollback rejected payment line");
                err
            }
            Ok(_) => tx
                .commit()
                .await
                .expect_err("payment line on non-employee account must be rejected"),
        };
        assert!(
            err.to_string().contains("employee_ap")
                || err.to_string().contains("payroll settlement profile"),
            "unexpected non-employee payment error for {kind}: {err}"
        );
    }

    let mut tx = pool.begin().await.expect("begin unexpected linked line tx");
    let entry_id = Uuid::now_v7();
    let cash_line_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, payroll_settlement_id, created_by)
         VALUES ($1, 'payment', $2, $3)",
    )
    .bind(entry_id)
    .bind(settlement)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert linked payment header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id)
         VALUES ($1, $2, 1, $3, 'cash_leg', 0.00, 100.00, $4)",
    )
    .bind(cash_line_id)
    .bind(entry_id)
    .bind(wallet.ledger_account_id)
    .bind(wallet.payment_method_id)
    .execute(&mut *tx)
    .await
    .expect("insert linked payment cash leg");
    let line_result = sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES ($1, $2, 2, $3, 'expense_leg', 100.00, 0.00)",
    )
    .bind(Uuid::now_v7())
    .bind(entry_id)
    .bind(Uuid::parse_str(PAYROLL_EXPENSES_ID).unwrap())
    .execute(&mut *tx)
    .await;
    let err = match line_result {
        Err(err) => {
            tx.rollback()
                .await
                .expect("rollback unexpected linked line");
            err
        }
        Ok(_) => tx
            .commit()
            .await
            .expect_err("unexpected line kind on linked payment entry must be rejected"),
    };
    assert!(
        err.to_string().contains("only permit") || err.to_string().contains("cash_leg"),
        "unexpected linked payment line kind error: {err}"
    );
}
