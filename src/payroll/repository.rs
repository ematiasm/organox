//! Payroll data access backed by the unified double-entry sub-ledger.

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::model::{PayFrequency, PayrollLedgerEntry, PayrollProfile, PayrollProfileLedger};
use crate::ledger::{JournalEntryType, JournalLineKind, LedgerAccountKind};

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("payroll profile not found")]
    NotFound,

    #[error("user not found")]
    UserNotFound,

    #[error("a payroll profile already exists for this user")]
    ProfileAlreadyExists,

    #[error("the before_id cursor does not match any ledger entry")]
    UnknownCursor,

    #[error("invalid payroll row data: {0}")]
    InvalidData(String),

    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

#[derive(Debug, sqlx::FromRow)]
struct PayrollProfileRow {
    id: Uuid,
    user_id: Uuid,
    username: String,
    display_name: String,
    email: Option<String>,
    user_is_active: bool,
    pay_frequency: String,
    base_salary: Decimal,
    hire_date: Option<NaiveDate>,
    is_active: bool,
    note: Option<String>,
    accrued_total: Decimal,
    paid_total: Decimal,
    allocated_total: Decimal,
    payable_balance: Decimal,
    advance_credit: Decimal,
    net_balance: Decimal,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl PayrollProfileRow {
    fn into_profile(self) -> Result<PayrollProfile, RepoError> {
        let pay_frequency: PayFrequency =
            self.pay_frequency.parse().map_err(RepoError::InvalidData)?;
        Ok(PayrollProfile {
            id: self.id,
            user_id: self.user_id,
            username: self.username,
            display_name: self.display_name,
            email: self.email,
            user_is_active: self.user_is_active,
            pay_frequency,
            base_salary: self.base_salary,
            hire_date: self.hire_date,
            is_active: self.is_active,
            note: self.note,
            accrued_total: self.accrued_total,
            paid_total: self.paid_total,
            allocated_total: self.allocated_total,
            payable_balance: self.payable_balance,
            advance_credit: self.advance_credit,
            net_balance: self.net_balance,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

async fn fetch_profile_in(
    conn: &mut PgConnection,
    id: Uuid,
) -> Result<Option<PayrollProfile>, RepoError> {
    let row = sqlx::query_as::<_, PayrollProfileRow>(
        r#"
        SELECT pp.id,
               pp.user_id,
               u.username::text AS username,
               u.display_name,
               u.email::text AS email,
               u.is_active AS user_is_active,
               pp.pay_frequency,
               pp.base_salary,
               pp.hire_date,
               pp.is_active,
               pp.note,
               b.accrued_total,
               b.paid_total,
               b.allocated_total,
               b.payable_balance,
               b.advance_credit,
               b.net_balance,
               pp.created_at,
               pp.updated_at
        FROM payroll_profiles pp
        JOIN users u ON u.id = pp.user_id
        JOIN ledger_employee_balances b ON b.payroll_profile_id = pp.id
        WHERE pp.id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;
    row.map(PayrollProfileRow::into_profile).transpose()
}

/// List payroll profiles ordered active-first, then by normalized display
/// name and id.
pub async fn list_profiles(
    pool: &PgPool,
    include_inactive: bool,
    q_patterns: Option<&[String]>,
) -> Result<Vec<PayrollProfile>, RepoError> {
    let rows = sqlx::query_as::<_, PayrollProfileRow>(
        r#"
        SELECT pp.id,
               pp.user_id,
               u.username::text AS username,
               u.display_name,
               u.email::text AS email,
               u.is_active AS user_is_active,
               pp.pay_frequency,
               pp.base_salary,
               pp.hire_date,
               pp.is_active,
               pp.note,
               b.accrued_total,
               b.paid_total,
               b.allocated_total,
               b.payable_balance,
               b.advance_credit,
               b.net_balance,
               pp.created_at,
               pp.updated_at
        FROM payroll_profiles pp
        JOIN users u ON u.id = pp.user_id
        JOIN ledger_employee_balances b ON b.payroll_profile_id = pp.id
        WHERE ($1::bool OR pp.is_active)
          AND (
              $2::text[] IS NULL
              OR public.search_matches(
                  $2::text[],
                  concat_ws(' ', u.display_name, u.username::text, u.email::text)
              )
          )
        ORDER BY pp.is_active DESC, lower(u.display_name) ASC, pp.id ASC
        "#,
    )
    .bind(include_inactive)
    .bind(q_patterns)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(PayrollProfileRow::into_profile)
        .collect()
}

/// Read one payroll profile inside a repeatable-read read-only snapshot.
pub async fn get_profile(pool: &PgPool, id: Uuid) -> Result<Option<PayrollProfile>, RepoError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let profile = fetch_profile_in(&mut tx, id).await?;
    tx.commit().await?;
    Ok(profile)
}

pub struct NewPayrollProfile {
    pub user_id: Uuid,
    pub pay_frequency: PayFrequency,
    pub base_salary: Decimal,
    pub hire_date: Option<NaiveDate>,
    pub note: Option<String>,
}

fn map_profile_write_error(err: sqlx::Error) -> RepoError {
    if let sqlx::Error::Database(db) = &err {
        let code = db.code();
        let code = code.as_deref();
        let constraint = db.constraint();
        if code == Some("23505") && constraint == Some("payroll_profiles_user_id_key") {
            return RepoError::ProfileAlreadyExists;
        }
        if code == Some("23503") && constraint == Some("payroll_profiles_user_id_fkey") {
            return RepoError::UserNotFound;
        }
    }
    RepoError::Database(err)
}

/// Create a payroll profile and its 1:1 `employee_ap` ledger account atomically.
pub async fn create_profile(
    pool: &PgPool,
    input: NewPayrollProfile,
) -> Result<PayrollProfile, RepoError> {
    let mut tx = pool.begin().await?;

    let user_exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE id = $1)")
        .bind(input.user_id)
        .fetch_one(&mut *tx)
        .await?;
    if !user_exists {
        return Err(RepoError::UserNotFound);
    }

    let ledger_account_id =
        crate::ledger::create_account(&mut tx, LedgerAccountKind::EmployeeAp).await?;

    let id = Uuid::now_v7();
    sqlx::query(
        r#"
        INSERT INTO payroll_profiles
            (id, user_id, ledger_account_id, pay_frequency, base_salary, hire_date, note)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        "#,
    )
    .bind(id)
    .bind(input.user_id)
    .bind(ledger_account_id)
    .bind(input.pay_frequency.as_str())
    .bind(input.base_salary)
    .bind(input.hire_date)
    .bind(input.note.as_deref())
    .execute(&mut *tx)
    .await
    .map_err(map_profile_write_error)?;

    let profile = fetch_profile_in(&mut tx, id)
        .await?
        .ok_or(RepoError::NotFound)?;
    tx.commit().await?;
    Ok(profile)
}

pub struct PayrollProfileUpdate<'a> {
    pub pay_frequency: Option<PayFrequency>,
    pub base_salary: Option<Decimal>,
    pub hire_date: Option<Option<NaiveDate>>,
    pub is_active: Option<bool>,
    pub note: Option<Option<&'a str>>,
}

/// Update a payroll profile, honoring tri-state clears for `hire_date` and
/// `note`.
pub async fn update_profile(
    pool: &PgPool,
    id: Uuid,
    update: PayrollProfileUpdate<'_>,
) -> Result<PayrollProfile, RepoError> {
    let mut tx = pool.begin().await?;

    let (replace_hire_date, hire_date) = match update.hire_date {
        Some(value) => (true, value),
        None => (false, None),
    };
    let (replace_note, note) = match update.note {
        Some(value) => (true, value),
        None => (false, None),
    };

    let result = sqlx::query(
        r#"
        UPDATE payroll_profiles
        SET pay_frequency = COALESCE($2, pay_frequency),
            base_salary = COALESCE($3, base_salary),
            hire_date = CASE WHEN $4::bool THEN $5::date ELSE hire_date END,
            is_active = COALESCE($6, is_active),
            note = CASE WHEN $7::bool THEN $8::text ELSE note END
        WHERE id = $1
        "#,
    )
    .bind(id)
    .bind(update.pay_frequency.map(PayFrequency::as_str))
    .bind(update.base_salary)
    .bind(replace_hire_date)
    .bind(hire_date)
    .bind(update.is_active)
    .bind(replace_note)
    .bind(note)
    .execute(&mut *tx)
    .await
    .map_err(map_profile_write_error)?;

    if result.rows_affected() == 0 {
        return Err(RepoError::NotFound);
    }

    let profile = fetch_profile_in(&mut tx, id)
        .await?
        .ok_or(RepoError::NotFound)?;
    tx.commit().await?;
    Ok(profile)
}

#[derive(Debug, sqlx::FromRow)]
struct LedgerHeaderRow {
    profile_id: Uuid,
    ledger_account_id: Uuid,
    accrued_total: Decimal,
    paid_total: Decimal,
    allocated_total: Decimal,
    payable_balance: Decimal,
    advance_credit: Decimal,
    net_balance: Decimal,
}

#[derive(Debug, sqlx::FromRow)]
struct CursorRow {
    posted_at: DateTime<Utc>,
    entry_id: Uuid,
    line_no: i16,
}

#[derive(Debug, sqlx::FromRow)]
struct LedgerEntryRow {
    journal_line_id: Uuid,
    journal_entry_id: Uuid,
    created_at: DateTime<Utc>,
    entry_type: JournalEntryType,
    line_kind: JournalLineKind,
    debit: Decimal,
    credit: Decimal,
    note: Option<String>,
    payroll_settlement_id: Option<Uuid>,
    payroll_settlement_doc_number: Option<i64>,
    payment_id: Option<Uuid>,
    payment_doc_number: Option<i64>,
    is_reversed: bool,
    reverses_entry_id: Option<Uuid>,
}

/// Read the employee sub-ledger for one payroll profile inside a
/// repeatable-read read-only snapshot, newest first.
pub async fn get_profile_ledger(
    pool: &PgPool,
    profile_id: Uuid,
    limit: i64,
    before_id: Option<Uuid>,
) -> Result<PayrollProfileLedger, RepoError> {
    let limit = limit.clamp(1, 100);
    let fetch_limit = limit.saturating_add(1);

    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;

    let header = sqlx::query_as::<_, LedgerHeaderRow>(
        r#"
        SELECT pp.id AS profile_id,
               pp.ledger_account_id,
               b.accrued_total,
               b.paid_total,
               b.allocated_total,
               b.payable_balance,
               b.advance_credit,
               b.net_balance
        FROM payroll_profiles pp
        JOIN ledger_employee_balances b ON b.payroll_profile_id = pp.id
        WHERE pp.id = $1
        "#,
    )
    .bind(profile_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    let cursor = match before_id {
        None => None,
        Some(before_id) => {
            let cursor = sqlx::query_as::<_, CursorRow>(
                r#"
                SELECT je.posted_at, je.id AS entry_id, jl.line_no
                FROM journal_lines jl
                JOIN journal_entries je ON je.id = jl.entry_id
                WHERE jl.id = $1
                  AND jl.account_id = $2
                "#,
            )
            .bind(before_id)
            .bind(header.ledger_account_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(RepoError::UnknownCursor)?;
            Some(cursor)
        }
    };

    let rows = match cursor {
        None => {
            sqlx::query_as::<_, LedgerEntryRow>(
                r#"
                SELECT jl.id AS journal_line_id,
                       je.id AS journal_entry_id,
                       je.posted_at AS created_at,
                       je.entry_type,
                       jl.line_kind,
                       jl.debit,
                       jl.credit,
                       je.note,
                       COALESCE(je.payroll_settlement_id, rev_orig_je.payroll_settlement_id)
                           AS payroll_settlement_id,
                       ps.doc_number AS payroll_settlement_doc_number,
                       pay.id AS payment_id,
                       pay.doc_number AS payment_doc_number,
                       (rev.id IS NOT NULL) AS is_reversed,
                       je.reverses_entry_id
                FROM journal_lines jl
                JOIN journal_entries je ON je.id = jl.entry_id
                LEFT JOIN journal_entries rev ON rev.reverses_entry_id = je.id
                LEFT JOIN journal_entries rev_orig_je ON rev_orig_je.id = je.reverses_entry_id
                LEFT JOIN payroll_settlements ps
                  ON ps.id = COALESCE(je.payroll_settlement_id, rev_orig_je.payroll_settlement_id)
                LEFT JOIN payments pay
                  ON pay.journal_entry_id = COALESCE(je.reverses_entry_id, je.id)
                WHERE jl.account_id = $1
                ORDER BY je.posted_at DESC, je.id DESC, jl.line_no DESC
                LIMIT $2
                "#,
            )
            .bind(header.ledger_account_id)
            .bind(fetch_limit)
            .fetch_all(&mut *tx)
            .await?
        }
        Some(cursor) => {
            sqlx::query_as::<_, LedgerEntryRow>(
                r#"
                SELECT jl.id AS journal_line_id,
                       je.id AS journal_entry_id,
                       je.posted_at AS created_at,
                       je.entry_type,
                       jl.line_kind,
                       jl.debit,
                       jl.credit,
                       je.note,
                       COALESCE(je.payroll_settlement_id, rev_orig_je.payroll_settlement_id)
                           AS payroll_settlement_id,
                       ps.doc_number AS payroll_settlement_doc_number,
                       pay.id AS payment_id,
                       pay.doc_number AS payment_doc_number,
                       (rev.id IS NOT NULL) AS is_reversed,
                       je.reverses_entry_id
                FROM journal_lines jl
                JOIN journal_entries je ON je.id = jl.entry_id
                LEFT JOIN journal_entries rev ON rev.reverses_entry_id = je.id
                LEFT JOIN journal_entries rev_orig_je ON rev_orig_je.id = je.reverses_entry_id
                LEFT JOIN payroll_settlements ps
                  ON ps.id = COALESCE(je.payroll_settlement_id, rev_orig_je.payroll_settlement_id)
                LEFT JOIN payments pay
                  ON pay.journal_entry_id = COALESCE(je.reverses_entry_id, je.id)
                WHERE jl.account_id = $1
                  AND (je.posted_at, je.id, jl.line_no) < ($2, $3, $4)
                ORDER BY je.posted_at DESC, je.id DESC, jl.line_no DESC
                LIMIT $5
                "#,
            )
            .bind(header.ledger_account_id)
            .bind(cursor.posted_at)
            .bind(cursor.entry_id)
            .bind(cursor.line_no)
            .bind(fetch_limit)
            .fetch_all(&mut *tx)
            .await?
        }
    };

    let has_more = rows.len() as i64 > limit;
    let mut rows = rows;
    if has_more {
        rows.truncate(limit as usize);
    }
    let next_before_id = if has_more {
        rows.last().map(|row| row.journal_line_id)
    } else {
        None
    };

    tx.commit().await?;

    let entries = rows
        .into_iter()
        .map(|row| PayrollLedgerEntry {
            journal_line_id: row.journal_line_id,
            journal_entry_id: row.journal_entry_id,
            created_at: row.created_at,
            entry_type: row.entry_type,
            line_kind: row.line_kind,
            debit: row.debit,
            credit: row.credit,
            note: row.note,
            payroll_settlement_id: row.payroll_settlement_id,
            payroll_settlement_doc_number: row.payroll_settlement_doc_number,
            payment_id: row.payment_id,
            payment_doc_number: row.payment_doc_number,
            is_reversed: row.is_reversed,
            reverses_entry_id: row.reverses_entry_id,
        })
        .collect();

    Ok(PayrollProfileLedger {
        profile_id: header.profile_id,
        accrued_total: header.accrued_total,
        paid_total: header.paid_total,
        allocated_total: header.allocated_total,
        payable_balance: header.payable_balance,
        advance_credit: header.advance_credit,
        net_balance: header.net_balance,
        entries,
        next_before_id,
    })
}
