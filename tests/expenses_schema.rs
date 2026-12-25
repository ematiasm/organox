//! Schema and invariant tests for migrations 0005 and 0006
//! (`migrations/0005_expenses_enum.sql`, `migrations/0006_expenses.sql`).
//!
//! These tests exercise the raw database constraints, triggers, and views so
//! the expenses invariants hold even when application code is bypassed.

use crate::common::seed_actor;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use uuid::Uuid;

const EXPENSES_PAYABLE_ID: &str = "00000000-0000-4000-8000-000000000005";
const OPERATING_EXPENSES_ID: &str = "00000000-0000-4000-8000-000000000003";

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

async fn default_category(pool: &PgPool, name: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM expense_categories WHERE name = $1")
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("seeded expense category")
}

async fn seed_supplier(pool: &PgPool, name: &str) -> Uuid {
    let account_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO ledger_accounts (id, kind, normal_side)
         VALUES ($1, 'supplier_ap', 'credit')",
    )
    .bind(account_id)
    .execute(pool)
    .await
    .expect("seed supplier ledger account");

    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO suppliers (id, ledger_account_id, name)
         VALUES ($1, $2, $3)",
    )
    .bind(id)
    .bind(account_id)
    .bind(name)
    .execute(pool)
    .await
    .expect("seed supplier");
    id
}

async fn seed_customer(pool: &PgPool, name: &str) -> Uuid {
    let account_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO ledger_accounts (id, kind, normal_side)
         VALUES ($1, 'customer_ar', 'debit')",
    )
    .bind(account_id)
    .execute(pool)
    .await
    .expect("seed customer ledger account");

    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO customers (id, ledger_account_id, name)
         VALUES ($1, $2, $3)",
    )
    .bind(id)
    .bind(account_id)
    .bind(name)
    .execute(pool)
    .await
    .expect("seed customer");
    id
}

async fn seed_wallet(pool: &PgPool, wallet_name: &str, method_name: &str) -> (Uuid, Uuid) {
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
        .bind(wallet_name)
        .execute(pool)
        .await
        .expect("seed wallet");

    let method_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO payment_methods (id, name, wallet_id)
         VALUES ($1, $2, $3)",
    )
    .bind(method_id)
    .bind(method_name)
    .bind(wallet_id)
    .execute(pool)
    .await
    .expect("seed payment method");

    (wallet_id, method_id)
}

#[allow(clippy::too_many_arguments)]
async fn try_insert_expense(
    pool: &PgPool,
    actor: Uuid,
    category_id: Uuid,
    supplier_id: Option<Uuid>,
    payee_name: &str,
    document_type: &str,
    external_reference: Option<&str>,
    description: &str,
    note: Option<&str>,
    total: Decimal,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO expenses
            (id, category_id, supplier_id, payee_name, document_type,
             external_reference, description, note, expense_date, total, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, DATE '2026-01-15', $9, $10)",
    )
    .bind(id)
    .bind(category_id)
    .bind(supplier_id)
    .bind(payee_name)
    .bind(document_type)
    .bind(external_reference)
    .bind(description)
    .bind(note)
    .bind(total)
    .bind(actor)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_expense(
    pool: &PgPool,
    actor: Uuid,
    category_id: Uuid,
    supplier_id: Option<Uuid>,
    total: Decimal,
) -> (Uuid, i64) {
    let id = Uuid::now_v7();
    let doc_number: i64 = sqlx::query_scalar(
        "INSERT INTO expenses
            (id, category_id, supplier_id, payee_name, document_type,
             external_reference, description, note, expense_date, total, created_by)
         VALUES ($1, $2, $3, 'Acme Utility', 'invoice',
                 'INV-100', 'Monthly bill', 'Main office',
                 DATE '2026-01-15', $4, $5)
         RETURNING doc_number",
    )
    .bind(id)
    .bind(category_id)
    .bind(supplier_id)
    .bind(total)
    .bind(actor)
    .fetch_one(pool)
    .await
    .expect("seed expense");
    (id, doc_number)
}

/// Post the two-line accrual entry for an expense and return
/// `(entry_id, charge_line_id)`.
async fn post_accrual(
    pool: &PgPool,
    actor: Uuid,
    expense_id: Uuid,
    total: Decimal,
) -> (Uuid, Uuid) {
    let entry_id = Uuid::now_v7();
    let charge_line = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin accrual");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, expense_id, created_by)
         VALUES ($1, 'expense', $2, $3)",
    )
    .bind(entry_id)
    .bind(expense_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert expense accrual header");

    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $4, 'expense_leg', $5, 0.00),
           ($2, $3, 2, $6, 'charge',      0.00, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(charge_line)
    .bind(entry_id)
    .bind(Uuid::parse_str(OPERATING_EXPENSES_ID).unwrap())
    .bind(total)
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .execute(&mut *tx)
    .await
    .expect("insert expense accrual lines");

    tx.commit().await.expect("commit accrual");
    (entry_id, charge_line)
}

#[sqlx::test]
async fn expenses_payable_control_account_is_seeded_with_credit_normal_side(pool: PgPool) {
    let account: Option<(String, String, String)> = sqlx::query_as(
        "SELECT code, kind::text, normal_side::text
         FROM ledger_accounts
         WHERE id = '00000000-0000-4000-8000-000000000005'",
    )
    .fetch_optional(&pool)
    .await
    .expect("read expenses_payable control account");
    assert_eq!(
        account,
        Some((
            "expenses_payable".to_string(),
            "expense_payable".to_string(),
            "credit".to_string(),
        ))
    );

    let enum_present: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1
             FROM pg_enum e
             JOIN pg_type t ON t.oid = e.enumtypid
             WHERE t.typname = 'ledger_account_kind'
               AND e.enumlabel = 'expense_payable'
         )",
    )
    .fetch_one(&pool)
    .await
    .expect("inspect ledger_account_kind enum");
    assert!(
        enum_present,
        "ledger_account_kind must include expense_payable"
    );

    let err = sqlx::query(
        "INSERT INTO ledger_accounts (id, code, kind, normal_side)
         VALUES ($1, 'bad_expense_payable', 'expense_payable', 'debit')",
    )
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .expect_err("expense_payable with debit normal side must be rejected");
    assert_check_violation(&err, "ledger_accounts_normal_side_matches_kind");

    let err = sqlx::query(
        "INSERT INTO ledger_accounts (id, code, kind, normal_side)
         VALUES ($1, NULL, 'expense_payable', 'credit')",
    )
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .expect_err("system expense_payable account without code must be rejected");
    assert_check_violation(&err, "ledger_accounts_system_code_required");
}

#[sqlx::test]
async fn expense_categories_are_seeded_and_case_insensitively_unique(pool: PgPool) {
    let names: Vec<String> =
        sqlx::query_scalar("SELECT name FROM expense_categories ORDER BY name")
            .fetch_all(&pool)
            .await
            .expect("list seeded expense categories");

    for expected in [
        "Utilities",
        "Rent",
        "Maintenance",
        "Taxes & Fees",
        "Freight & Shipping",
        "Supplies",
        "Miscellaneous",
    ] {
        assert!(
            names.contains(&expected.to_string()),
            "missing category {expected}"
        );
    }
    assert_eq!(
        names.len(),
        7,
        "default categories must be seeded exactly once"
    );

    let err = sqlx::query("INSERT INTO expense_categories (id, name) VALUES ($1, $2)")
        .bind(Uuid::now_v7())
        .bind("   ")
        .execute(&pool)
        .await
        .expect_err("blank category name must be rejected");
    assert_check_violation(&err, "expense_categories_name_not_blank");

    let err = sqlx::query("INSERT INTO expense_categories (id, name) VALUES ($1, $2)")
        .bind(Uuid::now_v7())
        .bind("  uTiLiTiEs  ")
        .execute(&pool)
        .await
        .expect_err("duplicate category differing by case and trim must be rejected");
    assert_unique_violation(&err, "expense_categories_name_lower_unique");

    let utilities_id = default_category(&pool, "Utilities").await;
    let err = sqlx::query("UPDATE expense_categories SET name = $2 WHERE id = $1")
        .bind(utilities_id)
        .bind(" rent ")
        .execute(&pool)
        .await
        .expect_err("renaming to an existing case-insensitive category must be rejected");
    assert_unique_violation(&err, "expense_categories_name_lower_unique");

    let deactivated: bool = sqlx::query_scalar(
        "UPDATE expense_categories SET is_active = false
         WHERE id = $1
         RETURNING is_active",
    )
    .bind(utilities_id)
    .fetch_one(&pool)
    .await
    .expect("deactivate category");
    assert!(!deactivated);
}

#[sqlx::test]
async fn expenses_constraints_sequence_and_optional_supplier_fk(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let category = default_category(&pool, "Utilities").await;
    let supplier = seed_supplier(&pool, "Power Co").await;

    let (_, first_doc) = seed_expense(&pool, actor, category, None, dec!(100.00)).await;
    let (_, second_doc) = seed_expense(&pool, actor, category, Some(supplier), dec!(50.00)).await;
    assert!(first_doc > 0);
    assert!(
        second_doc > first_doc,
        "doc_number sequence must be monotonic"
    );

    for bad_total in [dec!(0.00), dec!(-10.00)] {
        let err = try_insert_expense(
            &pool, actor, category, None, "Acme", "invoice", None, "Bill", None, bad_total,
        )
        .await
        .expect_err("non-positive total must be rejected");
        assert_check_violation(&err, "expenses_total_positive");
    }

    let err = try_insert_expense(
        &pool,
        actor,
        category,
        None,
        "Acme",
        "statement",
        None,
        "Bill",
        None,
        dec!(10.00),
    )
    .await
    .expect_err("unknown document_type must be rejected");
    assert_check_violation(&err, "expenses_document_type_valid");

    for (label, payee, description, external_reference, note, constraint) in [
        (
            "payee_name",
            "   ",
            "Bill",
            None,
            None,
            "expenses_payee_name_not_blank",
        ),
        (
            "description",
            "Acme",
            "   ",
            None,
            None,
            "expenses_description_not_blank",
        ),
        (
            "external_reference",
            "Acme",
            "Bill",
            Some("   "),
            None,
            "expenses_external_reference_not_blank",
        ),
        (
            "note",
            "Acme",
            "Bill",
            None,
            Some("  "),
            "expenses_note_not_blank",
        ),
    ] {
        let err = try_insert_expense(
            &pool,
            actor,
            category,
            None,
            payee,
            "invoice",
            external_reference,
            description,
            note,
            dec!(10.00),
        )
        .await
        .expect_err(&format!("blank {label} must be rejected"));
        assert_check_violation(&err, constraint);
    }

    let err = try_insert_expense(
        &pool,
        actor,
        category,
        Some(Uuid::now_v7()),
        "Acme",
        "invoice",
        None,
        "Bill",
        None,
        dec!(10.00),
    )
    .await
    .expect_err("unknown supplier_id must be rejected");
    assert_eq!(db_error_code(&err).as_deref(), Some("23503"));
    assert_eq!(
        db_error_constraint(&err).as_deref(),
        Some("expenses_supplier_id_fkey")
    );

    let err = sqlx::query(
        "INSERT INTO expenses
            (id, doc_number, category_id, payee_name, document_type,
             description, expense_date, total, created_by)
         VALUES ($1, 0, $2, 'Acme', 'invoice', 'Bill', DATE '2026-01-15', 10.00, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(category)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("non-positive doc_number must be rejected");
    assert_check_violation(&err, "expenses_doc_number_positive");

    sqlx::query(
        "INSERT INTO expenses
            (id, category_id, payee_name, document_type, description,
             expense_date, total, idempotency_key, created_by)
         VALUES ($1, $2, 'Acme', 'invoice', 'Bill', DATE '2026-01-15', 10.00, 'IDEM-1', $3)",
    )
    .bind(Uuid::now_v7())
    .bind(category)
    .bind(actor)
    .execute(&pool)
    .await
    .expect("insert expense with idempotency key");

    let err = sqlx::query(
        "INSERT INTO expenses
            (id, category_id, payee_name, document_type, description,
             expense_date, total, idempotency_key, created_by)
         VALUES ($1, $2, 'Acme', 'invoice', 'Bill', DATE '2026-01-15', 10.00, 'IDEM-1', $3)",
    )
    .bind(Uuid::now_v7())
    .bind(category)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("duplicate idempotency key must be rejected");
    assert_unique_violation(&err, "expenses_idempotency_key_unique");
}

#[sqlx::test]
async fn expenses_reject_delete_and_immutable_updates_but_allow_metadata(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let category = default_category(&pool, "Utilities").await;
    let other_category = default_category(&pool, "Rent").await;
    let supplier = seed_supplier(&pool, "Power Co").await;
    let other_supplier = seed_supplier(&pool, "Water Co").await;
    let (id, _) = seed_expense(&pool, actor, category, Some(supplier), dec!(100.00)).await;

    let before: DateTime<Utc> = sqlx::query_scalar("SELECT updated_at FROM expenses WHERE id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .expect("read updated_at");

    let err = sqlx::query("DELETE FROM expenses WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .expect_err("deleting an expense must be rejected");
    assert!(
        err.to_string().contains("immutable") || err.to_string().contains("cannot delete"),
        "unexpected delete error: {err}"
    );

    let immutable_updates: [(&str, &str, Option<Uuid>); 7] = [
        (
            "total",
            "UPDATE expenses SET total = 120.00 WHERE id = $1",
            None,
        ),
        (
            "category_id",
            "UPDATE expenses SET category_id = $2 WHERE id = $1",
            Some(other_category),
        ),
        (
            "expense_date",
            "UPDATE expenses SET expense_date = DATE '2026-01-20' WHERE id = $1",
            None,
        ),
        (
            "payee_name",
            "UPDATE expenses SET payee_name = 'Changed' WHERE id = $1",
            None,
        ),
        (
            "document_type",
            "UPDATE expenses SET document_type = 'receipt' WHERE id = $1",
            None,
        ),
        (
            "supplier_id",
            "UPDATE expenses SET supplier_id = $2 WHERE id = $1",
            Some(other_supplier),
        ),
        (
            "description",
            "UPDATE expenses SET description = 'Changed' WHERE id = $1",
            None,
        ),
    ];

    for (label, sql, extra) in immutable_updates {
        let mut query = sqlx::query(sql).bind(id);
        if let Some(value) = extra {
            query = query.bind(value);
        }
        let err = query.execute(&pool).await.expect_err(&format!(
            "updating immutable field {label} must be rejected"
        ));
        assert!(
            err.to_string().contains("immutable"),
            "unexpected error for {label}: {err}"
        );
    }

    let unchanged: (
        Decimal,
        Uuid,
        String,
        String,
        Option<Uuid>,
        String,
        String,
        i64,
    ) = sqlx::query_as(
        "SELECT total, category_id, payee_name, document_type, supplier_id,
                description, expense_date::text, doc_number
         FROM expenses
         WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .expect("read unchanged expense");
    assert_eq!(unchanged.0, dec!(100.00));
    assert_eq!(unchanged.1, category);
    assert_eq!(unchanged.2, "Acme Utility");
    assert_eq!(unchanged.3, "invoice");
    assert_eq!(unchanged.4, Some(supplier));
    assert_eq!(unchanged.5, "Monthly bill");
    assert_eq!(unchanged.6, "2026-01-15");

    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    let updated: (
        Option<NaiveDate>,
        Option<String>,
        Option<String>,
        DateTime<Utc>,
    ) = sqlx::query_as(
        "UPDATE expenses
         SET due_date = DATE '2026-02-01',
             external_reference = 'INV-900',
             note = 'updated note'
         WHERE id = $1
         RETURNING due_date, external_reference, note, updated_at",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .expect("metadata update must succeed");

    assert_eq!(
        updated.0,
        Some(NaiveDate::from_ymd_opt(2026, 2, 1).unwrap())
    );
    assert_eq!(updated.1.as_deref(), Some("INV-900"));
    assert_eq!(updated.2.as_deref(), Some("updated note"));
    assert!(updated.3 > before, "metadata update must bump updated_at");
}

#[sqlx::test]
async fn expense_accrual_entry_is_unique_and_view_starts_pending(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let category = default_category(&pool, "Utilities").await;
    let (expense_id, _) = seed_expense(&pool, actor, category, None, dec!(100.00)).await;

    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, expense_id, created_by)
         VALUES ($1, 'receipt', $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(expense_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("receipt entry with expense_id must be rejected");
    assert_check_violation(&err, "journal_entries_source_matches_type");

    let (entry_id, charge_line) = post_accrual(&pool, actor, expense_id, dec!(100.00)).await;

    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, expense_id, created_by)
         VALUES ($1, 'expense', $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(expense_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("second accrual entry for the same expense must be rejected");
    assert_unique_violation(&err, "journal_entries_one_per_expense");

    let balance: (
        Option<Uuid>,
        Option<Uuid>,
        Decimal,
        bool,
        Decimal,
        Decimal,
        String,
    ) = sqlx::query_as(
        "SELECT accrual_entry_id, charge_line_id, total, is_voided,
                paid_total, outstanding_total, status
         FROM ledger_expense_balances
         WHERE expense_id = $1",
    )
    .bind(expense_id)
    .fetch_one(&pool)
    .await
    .expect("read expense balance view");
    assert_eq!(
        balance,
        (
            Some(entry_id),
            Some(charge_line),
            dec!(100.00),
            false,
            dec!(0.00),
            dec!(100.00),
            "pending".to_string(),
        )
    );

    // expense_payable line rules: charge must post credit, payment must post
    // debit and carry a counterpart cash_leg line.
    let mut tx = pool.begin().await.expect("begin line validation tx");
    let bad_entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'payment', $2)",
    )
    .bind(bad_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert temp entry");

    let err = sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES ($1, $2, 1, $3, 'charge', 10.00, 0.00)",
    )
    .bind(Uuid::now_v7())
    .bind(bad_entry)
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .execute(&mut *tx)
    .await
    .expect_err("expense_payable charge on debit side must be rejected");
    assert!(
        err.to_string()
            .contains("expense_payable charge line must post to credit"),
        "unexpected error: {err}"
    );
    tx.rollback().await.expect("rollback");

    let mut tx = pool.begin().await.expect("begin counterpart validation tx");
    let bad_entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'payment', $2)",
    )
    .bind(bad_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert temp entry");

    let err = sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES ($1, $2, 1, $3, 'payment', 10.00, 0.00)",
    )
    .bind(Uuid::now_v7())
    .bind(bad_entry)
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .execute(&mut *tx)
    .await
    .expect_err("expense_payable payment without counterpart must be rejected");
    assert!(
        err.to_string().contains("requires counterpart_line_id"),
        "unexpected error: {err}"
    );
    tx.rollback().await.expect("rollback");

    let mut tx = pool.begin().await.expect("begin method validation tx");
    let bad_entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'payment', $2)",
    )
    .bind(bad_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert temp entry");

    let err = sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit, payment_method_id)
         VALUES ($1, $2, 1, $3, 'payment', 10.00, 0.00, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(bad_entry)
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .bind(Uuid::now_v7())
    .execute(&mut *tx)
    .await
    .expect_err("expense_payable line with payment_method_id must be rejected");
    assert!(
        err.to_string().contains("must not set payment_method_id"),
        "unexpected error: {err}"
    );
    tx.rollback().await.expect("rollback");
}

#[sqlx::test]
async fn expense_payment_lifecycle_and_overpayment_bounds(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let category = default_category(&pool, "Utilities").await;
    let (wallet_id, method_id) = seed_wallet(&pool, "Cashbox", "Cash").await;
    let wallet_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(&pool)
            .await
            .expect("wallet account id");

    let (expense_id, _) = seed_expense(&pool, actor, category, None, dec!(100.00)).await;

    // First-class expense entries require a payment method on wallet lines.
    let (other_expense, _) = seed_expense(&pool, actor, category, None, dec!(10.00)).await;
    let mut tx = pool.begin().await.expect("begin wallet method tx");
    let temp_entry = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, expense_id, created_by)
         VALUES ($1, 'expense', $2, $3)",
    )
    .bind(temp_entry)
    .bind(other_expense)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert temp expense entry");
    let err = sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES ($1, $2, 1, $3, 'cash_leg', 0.00, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(temp_entry)
    .bind(wallet_account_id)
    .execute(&mut *tx)
    .await
    .expect_err("wallet cash_leg for a first-class expense needs payment_method_id");
    assert!(
        err.to_string().contains("requires payment_method_id"),
        "unexpected error: {err}"
    );
    tx.rollback().await.expect("rollback");

    // Before accrual the expense still appears as pending in the view.
    let initial: (Decimal, Decimal, String) = sqlx::query_as(
        "SELECT paid_total, outstanding_total, status
         FROM ledger_expense_balances
         WHERE expense_id = $1",
    )
    .bind(expense_id)
    .fetch_one(&pool)
    .await
    .expect("read initial expense balance");
    assert_eq!(initial, (dec!(0.00), dec!(100.00), "pending".to_string()));

    // Accrual and upfront payment of 40.00 are separate entries posted in the
    // same transaction so every expense_payment is reversible on its own.
    let accrual_id = Uuid::now_v7();
    let charge_line = Uuid::now_v7();
    let upfront_payment_entry = Uuid::now_v7();
    let upfront_payment_line = Uuid::now_v7();
    let upfront_cash_line = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin upfront accrual");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, expense_id, created_by)
         VALUES ($1, 'expense', $2, $3)",
    )
    .bind(accrual_id)
    .bind(expense_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert accrual header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $4, 'expense_leg', 100.00, 0.00),
           ($2, $3, 2, $5, 'charge',      0.00, 100.00)",
    )
    .bind(Uuid::now_v7())
    .bind(charge_line)
    .bind(accrual_id)
    .bind(Uuid::parse_str(OPERATING_EXPENSES_ID).unwrap())
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .execute(&mut *tx)
    .await
    .expect("insert accrual lines");

    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, expense_id, created_by)
         VALUES ($1, 'payment', $2, $3)",
    )
    .bind(upfront_payment_entry)
    .bind(expense_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert upfront payment entry header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg', 0.00, 40.00, $6, NULL),
           ($2, $3, 2, $5, 'payment',  40.00, 0.00, NULL, $1)",
    )
    .bind(upfront_cash_line)
    .bind(upfront_payment_line)
    .bind(upfront_payment_entry)
    .bind(wallet_account_id)
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert upfront payment entry lines");

    let upfront_payment_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO payments
            (id, kind, direction, total, journal_entry_id, expense_id, created_by)
         VALUES ($1, 'expense_payment', 'outflow', 40.00, $2, $3, $4)",
    )
    .bind(upfront_payment_id)
    .bind(upfront_payment_entry)
    .bind(expense_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert upfront expense payment");
    sqlx::query(
        "INSERT INTO payment_tenders
            (id, payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id)
         VALUES ($1, $2, 1, $3, $4, 40.00, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(upfront_payment_id)
    .bind(method_id)
    .bind(wallet_id)
    .bind(upfront_cash_line)
    .execute(&mut *tx)
    .await
    .expect("insert upfront expense tender");
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 40.00)",
    )
    .bind(Uuid::now_v7())
    .bind(upfront_payment_line)
    .bind(charge_line)
    .execute(&mut *tx)
    .await
    .expect("insert upfront allocation");
    tx.commit()
        .await
        .expect("commit accrual with upfront payment");

    let partial: (Decimal, Decimal, String) = sqlx::query_as(
        "SELECT paid_total, outstanding_total, status
         FROM ledger_expense_balances
         WHERE expense_id = $1",
    )
    .bind(expense_id)
    .fetch_one(&pool)
    .await
    .expect("read partial expense balance");
    assert_eq!(partial, (dec!(40.00), dec!(60.00), "partial".to_string()));

    // Subsequent payment entry of 60.00 settles the remaining balance.
    let payment_entry = Uuid::now_v7();
    let payment_cash_line = Uuid::now_v7();
    let payment_line = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin subsequent payment");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, expense_id, created_by)
         VALUES ($1, 'payment', $2, $3)",
    )
    .bind(payment_entry)
    .bind(expense_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert payment entry header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg', 0.00, 60.00, $6, NULL),
           ($2, $3, 2, $5, 'payment',  60.00, 0.00, NULL, $1)",
    )
    .bind(payment_cash_line)
    .bind(payment_line)
    .bind(payment_entry)
    .bind(wallet_account_id)
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert payment entry lines");

    let payment_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO payments
            (id, kind, direction, total, journal_entry_id, expense_id, created_by)
         VALUES ($1, 'expense_payment', 'outflow', 60.00, $2, $3, $4)",
    )
    .bind(payment_id)
    .bind(payment_entry)
    .bind(expense_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert subsequent expense payment");
    sqlx::query(
        "INSERT INTO payment_tenders
            (id, payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id)
         VALUES ($1, $2, 1, $3, $4, 60.00, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(payment_id)
    .bind(method_id)
    .bind(wallet_id)
    .bind(payment_cash_line)
    .execute(&mut *tx)
    .await
    .expect("insert subsequent expense tender");
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 60.00)",
    )
    .bind(Uuid::now_v7())
    .bind(payment_line)
    .bind(charge_line)
    .execute(&mut *tx)
    .await
    .expect("insert subsequent allocation");
    tx.commit().await.expect("commit subsequent payment");

    let paid: (Decimal, Decimal, String) = sqlx::query_as(
        "SELECT paid_total, outstanding_total, status
         FROM ledger_expense_balances
         WHERE expense_id = $1",
    )
    .bind(expense_id)
    .fetch_one(&pool)
    .await
    .expect("read paid expense balance");
    assert_eq!(paid, (dec!(100.00), dec!(0.00), "paid".to_string()));

    // Over-allocating the charge line beyond the expense total fails at commit.
    let over_entry = Uuid::now_v7();
    let over_cash_line = Uuid::now_v7();
    let over_payment_line = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin overpayment tx");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, expense_id, created_by)
         VALUES ($1, 'payment', $2, $3)",
    )
    .bind(over_entry)
    .bind(expense_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert overpayment entry");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg', 0.00, 1.00, $6, NULL),
           ($2, $3, 2, $5, 'payment',  1.00, 0.00, NULL, $1)",
    )
    .bind(over_cash_line)
    .bind(over_payment_line)
    .bind(over_entry)
    .bind(wallet_account_id)
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert overpayment lines");
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 1.00)",
    )
    .bind(Uuid::now_v7())
    .bind(over_payment_line)
    .bind(charge_line)
    .execute(&mut *tx)
    .await
    .expect("insert overpayment allocation");

    let err = tx
        .commit()
        .await
        .expect_err("allocation beyond expense total must fail at commit");
    assert!(
        err.to_string().contains("exceed line amount"),
        "unexpected error: {err}"
    );
}

#[sqlx::test]
async fn reversing_expense_payment_reopens_expense_balance(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let category = default_category(&pool, "Utilities").await;
    let (wallet_id, method_id) = seed_wallet(&pool, "Cashbox", "Cash").await;
    let wallet_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(&pool)
            .await
            .expect("wallet account id");

    let (expense_id, _) = seed_expense(&pool, actor, category, None, dec!(100.00)).await;
    let (_, charge_line) = post_accrual(&pool, actor, expense_id, dec!(100.00)).await;

    let payment_entry = Uuid::now_v7();
    let payment_cash_line = Uuid::now_v7();
    let payment_line = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin payment tx");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, expense_id, created_by)
         VALUES ($1, 'payment', $2, $3)",
    )
    .bind(payment_entry)
    .bind(expense_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert payment header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg', 0.00, 100.00, $6, NULL),
           ($2, $3, 2, $5, 'payment',  100.00, 0.00, NULL, $1)",
    )
    .bind(payment_cash_line)
    .bind(payment_line)
    .bind(payment_entry)
    .bind(wallet_account_id)
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert payment lines");
    let payment_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO payments
            (id, kind, direction, total, journal_entry_id, expense_id, created_by)
         VALUES ($1, 'expense_payment', 'outflow', 100.00, $2, $3, $4)",
    )
    .bind(payment_id)
    .bind(payment_entry)
    .bind(expense_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert expense payment");
    sqlx::query(
        "INSERT INTO payment_tenders
            (id, payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id)
         VALUES ($1, $2, 1, $3, $4, 100.00, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(payment_id)
    .bind(method_id)
    .bind(wallet_id)
    .bind(payment_cash_line)
    .execute(&mut *tx)
    .await
    .expect("insert expense tender");
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 100.00)",
    )
    .bind(Uuid::now_v7())
    .bind(payment_line)
    .bind(charge_line)
    .execute(&mut *tx)
    .await
    .expect("insert payment allocation");
    tx.commit().await.expect("commit payment");

    let paid_status: String =
        sqlx::query_scalar("SELECT status FROM ledger_expense_balances WHERE expense_id = $1")
            .bind(expense_id)
            .fetch_one(&pool)
            .await
            .expect("status after payment");
    assert_eq!(paid_status, "paid");

    // Reverse the payment entry with mirrored reversal lines.
    let reversal_entry = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin payment reversal");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by)
         VALUES ($1, 'reversal', $2, $3)",
    )
    .bind(reversal_entry)
    .bind(payment_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert payment reversal header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'reversal_leg', 100.00, 0.00, $6, $7),
           ($2, $3, 2, $5, 'reversal_leg', 0.00, 100.00, NULL, $8)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(reversal_entry)
    .bind(wallet_account_id)
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .bind(method_id)
    .bind(payment_cash_line)
    .bind(payment_line)
    .execute(&mut *tx)
    .await
    .expect("insert payment reversal lines");
    tx.commit().await.expect("commit payment reversal");

    let reopened: (bool, Decimal, Decimal, String) = sqlx::query_as(
        "SELECT is_voided, paid_total, outstanding_total, status
         FROM ledger_expense_balances
         WHERE expense_id = $1",
    )
    .bind(expense_id)
    .fetch_one(&pool)
    .await
    .expect("read reopened expense balance");
    assert_eq!(
        reopened,
        (false, dec!(0.00), dec!(100.00), "pending".to_string())
    );
}

#[sqlx::test]
async fn voiding_accrual_is_blocked_while_active_payment_exists(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let category = default_category(&pool, "Utilities").await;
    let (wallet_id, method_id) = seed_wallet(&pool, "Cashbox", "Cash").await;
    let wallet_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(&pool)
            .await
            .expect("wallet account id");

    let (expense_id, _) = seed_expense(&pool, actor, category, None, dec!(100.00)).await;
    let (accrual_entry, charge_line) = post_accrual(&pool, actor, expense_id, dec!(100.00)).await;

    let payment_entry = Uuid::now_v7();
    let payment_cash_line = Uuid::now_v7();
    let payment_line = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin partial payment");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, expense_id, created_by)
         VALUES ($1, 'payment', $2, $3)",
    )
    .bind(payment_entry)
    .bind(expense_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert payment header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg', 0.00, 40.00, $6, NULL),
           ($2, $3, 2, $5, 'payment',  40.00, 0.00, NULL, $1)",
    )
    .bind(payment_cash_line)
    .bind(payment_line)
    .bind(payment_entry)
    .bind(wallet_account_id)
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert payment lines");
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 40.00)",
    )
    .bind(Uuid::now_v7())
    .bind(payment_line)
    .bind(charge_line)
    .execute(&mut *tx)
    .await
    .expect("insert payment allocation");
    tx.commit().await.expect("commit partial payment");

    let err = sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by)
         VALUES ($1, 'reversal', $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(accrual_entry)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("voiding an accrual with active payment allocations must be rejected");
    assert!(
        err.to_string().contains("active expense payment"),
        "unexpected error: {err}"
    );

    // Reverse the payment first.
    let payment_reversal = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin payment reversal");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by)
         VALUES ($1, 'reversal', $2, $3)",
    )
    .bind(payment_reversal)
    .bind(payment_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert payment reversal header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'reversal_leg', 40.00, 0.00, $6, $7),
           ($2, $3, 2, $5, 'reversal_leg', 0.00, 40.00, NULL, $8)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(payment_reversal)
    .bind(wallet_account_id)
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .bind(method_id)
    .bind(payment_cash_line)
    .bind(payment_line)
    .execute(&mut *tx)
    .await
    .expect("insert payment reversal lines");
    tx.commit().await.expect("commit payment reversal");

    // Now void the accrual entry.
    let accrual_reversal = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin accrual reversal");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, reverses_entry_id, created_by)
         VALUES ($1, 'reversal', $2, $3)",
    )
    .bind(accrual_reversal)
    .bind(accrual_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert accrual reversal header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'reversal_leg', 0.00, 100.00, NULL, NULL),
           ($2, $3, 2, $5, 'reversal_leg', 100.00, 0.00, NULL, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(accrual_reversal)
    .bind(Uuid::parse_str(OPERATING_EXPENSES_ID).unwrap())
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .execute(&mut *tx)
    .await
    .expect("insert accrual reversal lines");
    tx.commit().await.expect("commit accrual reversal");

    let voided: (bool, Decimal, String) = sqlx::query_as(
        "SELECT is_voided, outstanding_total, status
         FROM ledger_expense_balances
         WHERE expense_id = $1",
    )
    .bind(expense_id)
    .fetch_one(&pool)
    .await
    .expect("read voided expense balance");
    assert_eq!(voided, (true, dec!(0.00), "voided".to_string()));

    // Allocating a new payment to a voided expense is rejected.
    let new_entry = Uuid::now_v7();
    let new_cash_line = Uuid::now_v7();
    let new_payment_line = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin allocation to voided tx");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, expense_id, created_by)
         VALUES ($1, 'payment', $2, $3)",
    )
    .bind(new_entry)
    .bind(expense_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert new payment entry");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg', 0.00, 10.00, $6, NULL),
           ($2, $3, 2, $5, 'payment',  10.00, 0.00, NULL, $1)",
    )
    .bind(new_cash_line)
    .bind(new_payment_line)
    .bind(new_entry)
    .bind(wallet_account_id)
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert new payment lines");

    let err = sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(new_payment_line)
    .bind(charge_line)
    .execute(&mut *tx)
    .await
    .expect_err("allocating to a voided expense must be rejected");
    assert!(
        err.to_string().contains("reversed"),
        "unexpected error: {err}"
    );
    tx.rollback().await.expect("rollback");
}

#[sqlx::test]
async fn expense_payment_shape_and_journal_link_guards(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let category = default_category(&pool, "Utilities").await;
    let (wallet_id, method_id) = seed_wallet(&pool, "Cashbox", "Cash").await;
    let wallet_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(&pool)
            .await
            .expect("wallet account id");
    let supplier = seed_supplier(&pool, "Power Co").await;
    let customer = seed_customer(&pool, "Alice").await;
    let (expense_id, _) = seed_expense(&pool, actor, category, None, dec!(100.00)).await;
    let (accrual_entry, charge_line) = post_accrual(&pool, actor, expense_id, dec!(100.00)).await;

    // A valid expense_payment posts against an entry_type = 'payment' entry
    // carrying the matching expense_id.
    let payment_entry = Uuid::now_v7();
    let payment_cash_line = Uuid::now_v7();
    let payment_line = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin valid expense payment");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, expense_id, created_by)
         VALUES ($1, 'payment', $2, $3)",
    )
    .bind(payment_entry)
    .bind(expense_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert valid payment header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg', 0.00, 10.00, $6, NULL),
           ($2, $3, 2, $5, 'payment',  10.00, 0.00, NULL, $1)",
    )
    .bind(payment_cash_line)
    .bind(payment_line)
    .bind(payment_entry)
    .bind(wallet_account_id)
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert valid payment lines");
    let payment_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO payments
            (id, kind, direction, total, journal_entry_id, expense_id, created_by)
         VALUES ($1, 'expense_payment', 'outflow', 10.00, $2, $3, $4)",
    )
    .bind(payment_id)
    .bind(payment_entry)
    .bind(expense_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert valid expense_payment");
    sqlx::query(
        "INSERT INTO payment_tenders
            (id, payment_id, line_no, payment_method_id, wallet_id, amount, journal_line_id)
         VALUES ($1, $2, 1, $3, $4, 10.00, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(payment_id)
    .bind(method_id)
    .bind(wallet_id)
    .bind(payment_cash_line)
    .execute(&mut *tx)
    .await
    .expect("insert valid expense tender");
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 10.00)",
    )
    .bind(Uuid::now_v7())
    .bind(payment_line)
    .bind(charge_line)
    .execute(&mut *tx)
    .await
    .expect("insert valid expense allocation");
    tx.commit().await.expect("commit valid expense payment");

    let invalid_shapes = [
        (
            "inflow",
            None,
            None,
            Some(expense_id),
            "expense_payment must be outflow",
        ),
        (
            "outflow",
            Some(customer),
            None,
            Some(expense_id),
            "expense_payment must not carry customer_id",
        ),
        (
            "outflow",
            None,
            Some(supplier),
            Some(expense_id),
            "expense_payment must not carry supplier_id",
        ),
        (
            "outflow",
            None,
            None,
            None,
            "expense_payment requires expense_id",
        ),
    ];

    for (direction, customer_id, supplier_id, expense_id_value, label) in invalid_shapes {
        let err = sqlx::query(
            "INSERT INTO payments
                (id, kind, direction, total, journal_entry_id,
                 customer_id, supplier_id, expense_id, created_by)
             VALUES ($1, 'expense_payment', $2, 10.00, $3, $4, $5, $6, $7)",
        )
        .bind(Uuid::now_v7())
        .bind(direction)
        .bind(accrual_entry)
        .bind(customer_id)
        .bind(supplier_id)
        .bind(expense_id_value)
        .bind(actor)
        .execute(&pool)
        .await
        .expect_err(label);
        assert_check_violation(&err, "payments_shape_matches_kind");
    }

    // expense_payment must not attach to an expense accrual entry.
    let err = sqlx::query(
        "INSERT INTO payments
            (id, kind, direction, total, journal_entry_id, expense_id, created_by)
         VALUES ($1, 'expense_payment', 'outflow', 10.00, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(accrual_entry)
    .bind(expense_id)
    .bind(actor)
    .execute(&pool)
    .await
    .expect_err("expense_payment must be rejected on an expense accrual entry");
    assert!(
        err.to_string()
            .contains("requires journal entry type payment"),
        "unexpected error: {err}"
    );

    let (other_expense, _) = seed_expense(&pool, actor, category, None, dec!(25.00)).await;
    let mismatch_entry = Uuid::now_v7();
    let mut tx = pool
        .begin()
        .await
        .expect("begin mismatch expense payment tx");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, expense_id, created_by)
         VALUES ($1, 'payment', $2, $3)",
    )
    .bind(mismatch_entry)
    .bind(expense_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert mismatch payment header");
    let err = sqlx::query(
        "INSERT INTO payments
            (id, kind, direction, total, journal_entry_id, expense_id, created_by)
         VALUES ($1, 'expense_payment', 'outflow', 10.00, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(mismatch_entry)
    .bind(other_expense)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect_err("payment expense_id must match the journal entry expense_id");
    assert!(
        err.to_string().contains("document links must match"),
        "unexpected error: {err}"
    );
    tx.rollback().await.expect("rollback");
}

#[sqlx::test]
async fn expense_payable_allocations_must_match_the_same_expense(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let category = default_category(&pool, "Utilities").await;
    let (wallet_id, method_id) = seed_wallet(&pool, "Cashbox", "Cash").await;
    let wallet_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(&pool)
            .await
            .expect("wallet account id");

    let (expense_a, _) = seed_expense(&pool, actor, category, None, dec!(100.00)).await;
    let (expense_b, _) = seed_expense(&pool, actor, category, None, dec!(100.00)).await;
    let (_, charge_a) = post_accrual(&pool, actor, expense_a, dec!(100.00)).await;
    let (_, charge_b) = post_accrual(&pool, actor, expense_b, dec!(100.00)).await;

    // Payment entry linked to expense A.
    let payment_a_entry = Uuid::now_v7();
    let payment_a_cash_line = Uuid::now_v7();
    let payment_a_line = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin expense A payment");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, expense_id, created_by)
         VALUES ($1, 'payment', $2, $3)",
    )
    .bind(payment_a_entry)
    .bind(expense_a)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert expense A payment header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg', 0.00, 40.00, $6, NULL),
           ($2, $3, 2, $5, 'payment',  40.00, 0.00, NULL, $1)",
    )
    .bind(payment_a_cash_line)
    .bind(payment_a_line)
    .bind(payment_a_entry)
    .bind(wallet_account_id)
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert expense A payment lines");
    tx.commit().await.expect("commit expense A payment");

    let err = sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 40.00)",
    )
    .bind(Uuid::now_v7())
    .bind(payment_a_line)
    .bind(charge_b)
    .execute(&pool)
    .await
    .expect_err("allocating expense A's payment to expense B must be rejected");
    assert!(
        err.to_string().contains("same expense"),
        "unexpected error: {err}"
    );

    // Payment entry with expense_id IS NULL.
    let unlinked_entry = Uuid::now_v7();
    let unlinked_cash_line = Uuid::now_v7();
    let unlinked_payment_line = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin unlinked payment");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'payment', $2)",
    )
    .bind(unlinked_entry)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert unlinked payment header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit,
             payment_method_id, counterpart_line_id)
         VALUES
           ($1, $3, 1, $4, 'cash_leg', 0.00, 40.00, $6, NULL),
           ($2, $3, 2, $5, 'payment',  40.00, 0.00, NULL, $1)",
    )
    .bind(unlinked_cash_line)
    .bind(unlinked_payment_line)
    .bind(unlinked_entry)
    .bind(wallet_account_id)
    .bind(Uuid::parse_str(EXPENSES_PAYABLE_ID).unwrap())
    .bind(method_id)
    .execute(&mut *tx)
    .await
    .expect("insert unlinked payment lines");
    tx.commit().await.expect("commit unlinked payment");

    let err = sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 40.00)",
    )
    .bind(Uuid::now_v7())
    .bind(unlinked_payment_line)
    .bind(charge_b)
    .execute(&pool)
    .await
    .expect_err("allocating an unlinked payment to an expense charge must be rejected");
    assert!(
        err.to_string().contains("same expense"),
        "unexpected error: {err}"
    );

    let a_balance: (Decimal, String) = sqlx::query_as(
        "SELECT paid_total, status FROM ledger_expense_balances WHERE expense_id = $1",
    )
    .bind(expense_a)
    .fetch_one(&pool)
    .await
    .expect("read expense A balance");
    assert_eq!(a_balance, (dec!(0.00), "pending".to_string()));
    let b_balance: (Decimal, String) = sqlx::query_as(
        "SELECT paid_total, status FROM ledger_expense_balances WHERE expense_id = $1",
    )
    .bind(expense_b)
    .fetch_one(&pool)
    .await
    .expect("read expense B balance");
    assert_eq!(b_balance, (dec!(0.00), "pending".to_string()));

    // A payment for the same expense still allocates cleanly.
    sqlx::query(
        "INSERT INTO ledger_allocations (id, source_line_id, target_line_id, amount)
         VALUES ($1, $2, $3, 40.00)",
    )
    .bind(Uuid::now_v7())
    .bind(payment_a_line)
    .bind(charge_a)
    .execute(&pool)
    .await
    .expect("allocating expense A's payment to expense A must succeed");

    let a_balance: (Decimal, Decimal, String) = sqlx::query_as(
        "SELECT paid_total, outstanding_total, status
         FROM ledger_expense_balances
         WHERE expense_id = $1",
    )
    .bind(expense_a)
    .fetch_one(&pool)
    .await
    .expect("read allocated expense A balance");
    assert_eq!(a_balance, (dec!(40.00), dec!(60.00), "partial".to_string()));
    let b_balance: (Decimal, String) = sqlx::query_as(
        "SELECT paid_total, status FROM ledger_expense_balances WHERE expense_id = $1",
    )
    .bind(expense_b)
    .fetch_one(&pool)
    .await
    .expect("read expense B balance after allocation");
    assert_eq!(b_balance, (dec!(0.00), "pending".to_string()));
}

#[sqlx::test]
async fn legacy_unlinked_expense_entry_without_payment_method_still_commits(pool: PgPool) {
    let actor = seed_actor(&pool, "actor").await;
    let (wallet_id, _) = seed_wallet(&pool, "Cashbox", "Cash").await;
    let wallet_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(&pool)
            .await
            .expect("wallet account id");

    let entry_id = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin legacy expense entry");
    sqlx::query(
        "INSERT INTO journal_entries (id, entry_type, created_by)
         VALUES ($1, 'expense', $2)",
    )
    .bind(entry_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert legacy expense header");
    sqlx::query(
        "INSERT INTO journal_lines
            (id, entry_id, line_no, account_id, line_kind, debit, credit)
         VALUES
           ($1, $3, 1, $4, 'cash_leg',     0.00, 25.00),
           ($2, $3, 2, $5, 'expense_leg', 25.00, 0.00)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(entry_id)
    .bind(wallet_account_id)
    .bind(Uuid::parse_str(OPERATING_EXPENSES_ID).unwrap())
    .execute(&mut *tx)
    .await
    .expect("insert legacy manual expense lines");
    tx.commit().await.expect("commit legacy manual expense");
    let entry_expense_id: Option<Uuid> =
        sqlx::query_scalar("SELECT expense_id FROM journal_entries WHERE id = $1")
            .bind(entry_id)
            .fetch_one(&pool)
            .await
            .expect("read legacy entry expense_id");
    assert_eq!(entry_expense_id, None);
}
