//! Payments data access backed by the unified double-entry ledger (ADR 0015).
//!
//! Each wallet owns a 1:1 `ledger_accounts` row (`kind = 'wallet'`,
//! `normal_side = 'debit'`). Balances come directly from `ledger_wallet_balances`
//! (`SUM(debit - credit)`), and manual movements post balanced two-line journal
//! entries against `manual_adjustments`.

use rust_decimal::Decimal;
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

use super::model::{PaymentMethod, Wallet, WalletMovement, WalletMovementKind, WalletWithBalance};
use crate::db::violated_constraint;
use crate::ledger::{
    self, JournalEntrySource, JournalEntryType, JournalLineKind, LedgerAccountKind,
    MANUAL_ADJUSTMENTS_ACCOUNT_ID, NewJournalEntry, NewJournalLine,
};

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("wallet not found")]
    WalletNotFound,

    #[error("the wallet is deactivated and cannot receive manual movements")]
    WalletInactive,

    #[error("payment method not found")]
    MethodNotFound,

    #[error("the name is already in use")]
    NameTaken,

    #[error("invalid operational payment data: {0}")]
    InvalidPaymentData(#[from] super::operational::ParsePaymentEnumError),

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

// --- Wallets ------------------------------------------------------------

pub async fn create_wallet(pool: &PgPool, name: &str) -> Result<Uuid, RepoError> {
    let mut tx = pool.begin().await?;
    let account_id = ledger::create_account(&mut tx, LedgerAccountKind::Wallet).await?;
    let id = Uuid::now_v7();

    sqlx::query!(
        "INSERT INTO wallets (id, ledger_account_id, name) VALUES ($1, $2, $3)",
        id,
        account_id,
        name
    )
    .execute(&mut *tx)
    .await
    .map_err(|err| {
        if violated_constraint(&err) == Some("wallets_name_lower_unique") {
            RepoError::NameTaken
        } else {
            RepoError::Database(err)
        }
    })?;

    tx.commit().await?;
    Ok(id)
}

pub struct WalletUpdate<'a> {
    pub name: Option<&'a str>,
    pub is_active: Option<bool>,
}

pub async fn update_wallet(
    pool: &PgPool,
    id: Uuid,
    update: WalletUpdate<'_>,
) -> Result<(), RepoError> {
    let result = sqlx::query!(
        r#"
        UPDATE wallets
        SET name      = COALESCE($2, name),
            is_active = COALESCE($3, is_active)
        WHERE id = $1
        "#,
        id,
        update.name,
        update.is_active,
    )
    .execute(pool)
    .await
    .map_err(|err| {
        if violated_constraint(&err) == Some("wallets_name_lower_unique") {
            RepoError::NameTaken
        } else {
            RepoError::Database(err)
        }
    })?;

    if result.rows_affected() == 0 {
        return Err(RepoError::WalletNotFound);
    }
    Ok(())
}

/// Wallets with their derived balance from `ledger_wallet_balances`, alphabetically.
pub async fn list_wallets(
    pool: &PgPool,
    include_inactive: bool,
) -> Result<Vec<WalletWithBalance>, RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT w.id,
               w.ledger_account_id,
               w.name,
               w.is_active,
               w.created_at,
               w.updated_at,
               COALESCE(b.balance, 0)::numeric(14, 2) AS "balance!: Decimal"
        FROM wallets w
        LEFT JOIN ledger_wallet_balances b ON b.wallet_id = w.id
        WHERE $1 OR w.is_active
        ORDER BY lower(w.name)
        "#,
        include_inactive
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| WalletWithBalance {
            wallet: Wallet {
                id: row.id,
                ledger_account_id: row.ledger_account_id,
                name: row.name,
                is_active: row.is_active,
                created_at: row.created_at,
                updated_at: row.updated_at,
            },
            balance: row.balance,
        })
        .collect())
}

pub async fn get_wallet(pool: &PgPool, id: Uuid) -> Result<WalletWithBalance, RepoError> {
    let row = sqlx::query!(
        r#"
        SELECT w.id,
               w.ledger_account_id,
               w.name,
               w.is_active,
               w.created_at,
               w.updated_at,
               COALESCE(b.balance, 0)::numeric(14, 2) AS "balance!: Decimal"
        FROM wallets w
        LEFT JOIN ledger_wallet_balances b ON b.wallet_id = w.id
        WHERE w.id = $1
        "#,
        id
    )
    .fetch_optional(pool)
    .await?
    .ok_or(RepoError::WalletNotFound)?;

    Ok(WalletWithBalance {
        wallet: Wallet {
            id: row.id,
            ledger_account_id: row.ledger_account_id,
            name: row.name,
            is_active: row.is_active,
            created_at: row.created_at,
            updated_at: row.updated_at,
        },
        balance: row.balance,
    })
}

pub async fn wallet_exists(
    executor: impl PgExecutor<'_>,
    wallet_id: Uuid,
) -> Result<bool, RepoError> {
    let found = sqlx::query!(r#"SELECT 1 AS found FROM wallets WHERE id = $1"#, wallet_id)
        .fetch_optional(executor)
        .await?;

    Ok(found.is_some())
}

// --- Payment methods ----------------------------------------------------

pub struct NewMethod<'a> {
    pub name: &'a str,
    pub wallet_id: Uuid,
}

pub async fn create_method(pool: &PgPool, new: NewMethod<'_>) -> Result<Uuid, RepoError> {
    let id = Uuid::now_v7();

    sqlx::query!(
        r#"
        INSERT INTO payment_methods (id, name, wallet_id)
        VALUES ($1, $2, $3)
        "#,
        id,
        new.name,
        new.wallet_id,
    )
    .execute(pool)
    .await
    .map_err(|err| match violated_constraint(&err) {
        Some("payment_methods_name_lower_unique") => RepoError::NameTaken,
        Some("payment_methods_wallet_id_fkey") => RepoError::WalletNotFound,
        _ => RepoError::Database(err),
    })?;

    Ok(id)
}

pub struct MethodUpdate<'a> {
    pub name: Option<&'a str>,
    pub wallet_id: Option<Uuid>,
    pub is_active: Option<bool>,
}

pub async fn update_method(
    pool: &PgPool,
    id: Uuid,
    update: MethodUpdate<'_>,
) -> Result<(), RepoError> {
    let result = sqlx::query!(
        r#"
        UPDATE payment_methods
        SET name      = COALESCE($2, name),
            wallet_id = COALESCE($3, wallet_id),
            is_active = COALESCE($4, is_active)
        WHERE id = $1
        "#,
        id,
        update.name,
        update.wallet_id,
        update.is_active,
    )
    .execute(pool)
    .await
    .map_err(|err| match violated_constraint(&err) {
        Some("payment_methods_name_lower_unique") => RepoError::NameTaken,
        Some("payment_methods_wallet_id_fkey") => RepoError::WalletNotFound,
        _ => RepoError::Database(err),
    })?;

    if result.rows_affected() == 0 {
        return Err(RepoError::MethodNotFound);
    }
    Ok(())
}

pub async fn list_methods(
    pool: &PgPool,
    include_inactive: bool,
) -> Result<Vec<PaymentMethod>, RepoError> {
    let rows = sqlx::query!(
        r#"
        SELECT pm.id,
               pm.name,
               pm.wallet_id,
               w.ledger_account_id AS "wallet_account_id!",
               w.name AS "wallet_name!",
               w.is_active AS "wallet_is_active!",
               pm.is_active,
               pm.created_at,
               pm.updated_at
        FROM payment_methods pm
        JOIN wallets w ON w.id = pm.wallet_id
        WHERE $1 OR (pm.is_active AND w.is_active)
        ORDER BY lower(pm.name)
        "#,
        include_inactive
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| PaymentMethod {
            id: row.id,
            name: row.name,
            wallet_id: row.wallet_id,
            wallet_account_id: row.wallet_account_id,
            wallet_name: row.wallet_name,
            wallet_is_active: row.wallet_is_active,
            is_active: row.is_active,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
        .collect())
}

pub async fn find_method<'e, E>(executor: E, id: Uuid) -> Result<Option<PaymentMethod>, RepoError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let row = sqlx::query!(
        r#"
        SELECT pm.id,
               pm.name,
               pm.wallet_id,
               w.ledger_account_id AS "wallet_account_id!",
               w.name AS "wallet_name!",
               w.is_active AS "wallet_is_active!",
               pm.is_active,
               pm.created_at,
               pm.updated_at
        FROM payment_methods pm
        JOIN wallets w ON w.id = pm.wallet_id
        WHERE pm.id = $1
        "#,
        id
    )
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|row| PaymentMethod {
        id: row.id,
        name: row.name,
        wallet_id: row.wallet_id,
        wallet_account_id: row.wallet_account_id,
        wallet_name: row.wallet_name,
        wallet_is_active: row.wallet_is_active,
        is_active: row.is_active,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }))
}

// --- Manual wallet movements (double-entry) -----------------------------

pub struct NewManualWalletMovement<'a> {
    pub wallet_id: Uuid,
    pub kind: WalletMovementKind,
    pub amount: Decimal,
    pub note: Option<&'a str>,
    pub created_by: Uuid,
}

/// Post a manual wallet movement (`adjustment_in` or `adjustment_out`) as a
/// balanced two-line journal entry inside a transaction locking the wallet row
/// `FOR SHARE`. Returns the wallet `cash_leg` line id.
pub async fn insert_manual_movement(
    pool: &PgPool,
    new: NewManualWalletMovement<'_>,
) -> Result<Uuid, RepoError> {
    let mut tx = pool.begin().await?;

    let wallet = sqlx::query!(
        "SELECT ledger_account_id, is_active FROM wallets WHERE id = $1 FOR SHARE",
        new.wallet_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::WalletNotFound)?;

    if !wallet.is_active {
        return Err(RepoError::WalletInactive);
    }

    let (entry_type, cash_line, contra_line) = match new.kind {
        WalletMovementKind::AdjustmentIn => (
            JournalEntryType::WalletAdjustment,
            NewJournalLine::debit(
                wallet.ledger_account_id,
                JournalLineKind::CashLeg,
                new.amount,
            ),
            NewJournalLine::credit(
                MANUAL_ADJUSTMENTS_ACCOUNT_ID,
                JournalLineKind::AdjustmentLeg,
                new.amount,
            ),
        ),
        WalletMovementKind::AdjustmentOut => (
            JournalEntryType::WalletAdjustment,
            NewJournalLine::credit(
                wallet.ledger_account_id,
                JournalLineKind::CashLeg,
                new.amount,
            ),
            NewJournalLine::debit(
                MANUAL_ADJUSTMENTS_ACCOUNT_ID,
                JournalLineKind::AdjustmentLeg,
                new.amount,
            ),
        ),
        _ => unreachable!("service rejects non-manual wallet movement kinds before repository"),
    };

    let movement_id = cash_line.id;
    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type,
            source: JournalEntrySource::None,
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: new.note,
            created_by: new.created_by,
            lines: vec![cash_line, contra_line],
        },
    )
    .await?;

    tx.commit().await?;
    Ok(movement_id)
}

/// The wallet's ledger, newest first, paged strictly by `(je.seq, jl.line_no)`
/// keyset cursor resolved from `before_id` (a `journal_lines.id`).
pub async fn list_movements(
    pool: &PgPool,
    wallet_id: Uuid,
    limit: i64,
    before_id: Option<Uuid>,
    can_manage_payroll: bool,
) -> Result<Vec<WalletMovement>, RepoError> {
    let Some(account_id) = sqlx::query_scalar!(
        "SELECT ledger_account_id FROM wallets WHERE id = $1",
        wallet_id
    )
    .fetch_optional(pool)
    .await?
    else {
        return Ok(Vec::new());
    };

    let movements = match before_id {
        None => sqlx::query!(
            r#"
            SELECT jl.id,
                   je.id AS journal_entry_id,
                   je.seq,
                   je.entry_type AS "entry_type: JournalEntryType",
                   jl.debit,
                   jl.credit,
                   CASE
                       WHEN COALESCE(je.sale_id, rev_orig_je.sale_id) IS NOT NULL
                           THEN COALESCE(je.sale_id, rev_orig_je.sale_id)
                       WHEN COALESCE(je.credit_note_id, rev_orig_je.credit_note_id) IS NOT NULL
                           THEN cn.sale_id
                       ELSE NULL
                   END AS sale_id,
                   CASE
                       WHEN COALESCE(je.purchase_id, rev_orig_je.purchase_id) IS NOT NULL
                           THEN COALESCE(je.purchase_id, rev_orig_je.purchase_id)
                       WHEN COALESCE(je.purchase_return_id, rev_orig_je.purchase_return_id) IS NOT NULL
                           THEN pr.purchase_id
                       ELSE NULL
                   END AS purchase_id,
                   jl.payment_method_id,
                   COALESCE(p.id, p_rev.id) AS "payment_id?",
                   COALESCE(p.doc_number, p_rev.doc_number) AS "payment_doc_number?",
                   COALESCE(p.payroll_profile_id, p_rev.payroll_profile_id) AS "payroll_profile_id?",
                   COALESCE(p.payroll_settlement_id, p_rev.payroll_settlement_id) AS "payroll_settlement_id?",
                   ps.doc_number AS "payroll_settlement_doc_number?",
                   emp.display_name AS "employee_name?",
                   (
                       COALESCE(p.kind, p_rev.kind, '') = 'employee_payment'
                       OR COALESCE(p.payroll_profile_id, p_rev.payroll_profile_id) IS NOT NULL
                   ) AS "is_payroll_payment!",
                   COALESCE(je.expense_id, rev_orig_je.expense_id) AS "expense_id?",
                   pt.reference_number AS "reference_number?",

                   je.note,
                   je.created_by,
                   u.id AS "operator_id?",
                   u.display_name AS "operator_display_name?",
                   je.posted_at
            FROM journal_lines jl
            JOIN journal_entries je ON je.id = jl.entry_id
            LEFT JOIN journal_entries rev_orig_je ON rev_orig_je.id = je.reverses_entry_id
            LEFT JOIN payment_tenders pt ON pt.journal_line_id = jl.id
            LEFT JOIN payments p ON p.id = pt.payment_id
            LEFT JOIN payments p_rev ON p_rev.journal_entry_id = je.reverses_entry_id
            LEFT JOIN payroll_profiles pp ON pp.id = COALESCE(p.payroll_profile_id, p_rev.payroll_profile_id)
            LEFT JOIN users emp ON emp.id = pp.user_id
            LEFT JOIN payroll_settlements ps ON ps.id = COALESCE(p.payroll_settlement_id, p_rev.payroll_settlement_id)
            LEFT JOIN credit_notes cn ON cn.id = COALESCE(je.credit_note_id, rev_orig_je.credit_note_id)
            LEFT JOIN purchase_returns pr ON pr.id = COALESCE(je.purchase_return_id, rev_orig_je.purchase_return_id)
            LEFT JOIN users u ON u.id = je.created_by
            WHERE jl.account_id = $1
            ORDER BY je.seq DESC, jl.line_no DESC
            LIMIT $2
            "#,
            account_id,
            limit
        )
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|row| {
            let is_debit = row.debit > Decimal::ZERO;
            let amount = row.debit + row.credit;
            let redact_payroll = !can_manage_payroll && row.is_payroll_payment;
            WalletMovement {
                id: row.id,
                journal_entry_id: row.journal_entry_id,
                seq: row.seq,
                wallet_id,
                kind: WalletMovementKind::from_journal(
                    row.entry_type,
                    is_debit,
                    row.expense_id.is_some(),
                    row.is_payroll_payment,
                ),
                amount,
                sale_id: row.sale_id,
                purchase_id: row.purchase_id,
                payment_method_id: row.payment_method_id,
                payment_id: row.payment_id,
                payment_doc_number: row.payment_doc_number,
                payroll_profile_id: if redact_payroll {
                    None
                } else {
                    row.payroll_profile_id
                },
                payroll_settlement_id: if redact_payroll {
                    None
                } else {
                    row.payroll_settlement_id
                },
                payroll_settlement_doc_number: if redact_payroll {
                    None
                } else {
                    row.payroll_settlement_doc_number
                },
                employee_name: if redact_payroll {
                    None
                } else {
                    row.employee_name
                },
                expense_id: row.expense_id,
                reference_number: if redact_payroll {
                    None
                } else {
                    row.reference_number
                },
                note: if redact_payroll { None } else { row.note },
                created_by: Some(row.created_by),
                operator: crate::auth::ActorRef::from_optional(
                    row.operator_id,
                    row.operator_display_name,
                ),
                created_at: row.posted_at,
            }
        })
        .collect(),

        Some(before_id) => {
            let Some(cursor) = sqlx::query!(
                r#"
                SELECT je.seq, jl.line_no
                FROM journal_lines jl
                JOIN journal_entries je ON je.id = jl.entry_id
                WHERE jl.id = $1 AND jl.account_id = $2
                "#,
                before_id,
                account_id,
            )
            .fetch_optional(pool)
            .await?
            else {
                return Ok(Vec::new());
            };

            sqlx::query!(
                r#"
                SELECT jl.id,
                       je.id AS journal_entry_id,
                       je.seq,
                       je.entry_type AS "entry_type: JournalEntryType",
                       jl.debit,
                       jl.credit,
                       CASE
                           WHEN COALESCE(je.sale_id, rev_orig_je.sale_id) IS NOT NULL
                               THEN COALESCE(je.sale_id, rev_orig_je.sale_id)
                           WHEN COALESCE(je.credit_note_id, rev_orig_je.credit_note_id) IS NOT NULL
                               THEN cn.sale_id
                           ELSE NULL
                       END AS sale_id,
                       CASE
                           WHEN COALESCE(je.purchase_id, rev_orig_je.purchase_id) IS NOT NULL
                               THEN COALESCE(je.purchase_id, rev_orig_je.purchase_id)
                           WHEN COALESCE(je.purchase_return_id, rev_orig_je.purchase_return_id) IS NOT NULL
                               THEN pr.purchase_id
                           ELSE NULL
                       END AS purchase_id,
                       jl.payment_method_id,
                       COALESCE(p.id, p_rev.id) AS "payment_id?",
                       COALESCE(p.doc_number, p_rev.doc_number) AS "payment_doc_number?",
                       COALESCE(p.payroll_profile_id, p_rev.payroll_profile_id) AS "payroll_profile_id?",
                       COALESCE(p.payroll_settlement_id, p_rev.payroll_settlement_id) AS "payroll_settlement_id?",
                       ps.doc_number AS "payroll_settlement_doc_number?",
                       emp.display_name AS "employee_name?",
                       (
                           COALESCE(p.kind, p_rev.kind, '') = 'employee_payment'
                           OR COALESCE(p.payroll_profile_id, p_rev.payroll_profile_id) IS NOT NULL
                       ) AS "is_payroll_payment!",
                       COALESCE(je.expense_id, rev_orig_je.expense_id) AS "expense_id?",
                       pt.reference_number AS "reference_number?",

                       je.note,
                       je.created_by,
                       u.id AS "operator_id?",
                       u.display_name AS "operator_display_name?",
                       je.posted_at
                FROM journal_lines jl
                JOIN journal_entries je ON je.id = jl.entry_id
                LEFT JOIN journal_entries rev_orig_je ON rev_orig_je.id = je.reverses_entry_id
                LEFT JOIN payment_tenders pt ON pt.journal_line_id = jl.id
                LEFT JOIN payments p ON p.id = pt.payment_id
                LEFT JOIN payments p_rev ON p_rev.journal_entry_id = je.reverses_entry_id
                LEFT JOIN payroll_profiles pp ON pp.id = COALESCE(p.payroll_profile_id, p_rev.payroll_profile_id)
                LEFT JOIN users emp ON emp.id = pp.user_id
                LEFT JOIN payroll_settlements ps ON ps.id = COALESCE(p.payroll_settlement_id, p_rev.payroll_settlement_id)
                LEFT JOIN credit_notes cn ON cn.id = COALESCE(je.credit_note_id, rev_orig_je.credit_note_id)
                LEFT JOIN purchase_returns pr ON pr.id = COALESCE(je.purchase_return_id, rev_orig_je.purchase_return_id)
                LEFT JOIN users u ON u.id = je.created_by
                WHERE jl.account_id = $1
                  AND (je.seq, jl.line_no) < ($2, $3)
                ORDER BY je.seq DESC, jl.line_no DESC
                LIMIT $4
                "#,
                account_id,
                cursor.seq,
                cursor.line_no,
                limit
            )
            .fetch_all(pool)
            .await?
            .into_iter()
            .map(|row| {
                let is_debit = row.debit > Decimal::ZERO;
                let amount = row.debit + row.credit;
                let redact_payroll = !can_manage_payroll && row.is_payroll_payment;
                WalletMovement {
                    id: row.id,
                    journal_entry_id: row.journal_entry_id,
                    seq: row.seq,
                    wallet_id,
                    kind: WalletMovementKind::from_journal(
                        row.entry_type,
                        is_debit,
                        row.expense_id.is_some(),
                        row.is_payroll_payment,
                    ),
                    amount,
                    sale_id: row.sale_id,
                    purchase_id: row.purchase_id,
                    payment_method_id: row.payment_method_id,
                    payment_id: row.payment_id,
                    payment_doc_number: row.payment_doc_number,
                    payroll_profile_id: if redact_payroll {
                        None
                    } else {
                        row.payroll_profile_id
                    },
                    payroll_settlement_id: if redact_payroll {
                        None
                    } else {
                        row.payroll_settlement_id
                    },
                    payroll_settlement_doc_number: if redact_payroll {
                        None
                    } else {
                        row.payroll_settlement_doc_number
                    },
                    employee_name: if redact_payroll {
                        None
                    } else {
                        row.employee_name
                    },
                    expense_id: row.expense_id,
                    reference_number: if redact_payroll {
                        None
                    } else {
                        row.reference_number
                    },
                    note: if redact_payroll { None } else { row.note },
                    created_by: Some(row.created_by),
                    operator: crate::auth::ActorRef::from_optional(
                        row.operator_id,
                        row.operator_display_name,
                    ),
                    created_at: row.posted_at,
                }
            })
            .collect()
        }
    };

    Ok(movements)
}
