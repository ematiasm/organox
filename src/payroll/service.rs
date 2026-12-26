//! Payroll use cases: profile CRUD and the employee ledger read.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use super::model::{PayFrequency, PayrollProfile, PayrollProfileLedger};
use super::repository::{self, NewPayrollProfile, PayrollProfileUpdate, RepoError};
use super::validation::{self, ValidationError};

#[derive(Debug, thiserror::Error)]
pub enum PayrollError {
    #[error(transparent)]
    Validation(#[from] ValidationError),

    #[error("user not found")]
    UserNotFound,

    #[error("payroll profile not found")]
    ProfileNotFound,

    #[error("a payroll profile already exists for this user")]
    ProfileAlreadyExists,

    #[error("internal payroll error: {0}")]
    Internal(#[from] RepoError),
}

fn map_repo_error(err: RepoError) -> PayrollError {
    match err {
        RepoError::NotFound => PayrollError::ProfileNotFound,
        RepoError::UserNotFound => PayrollError::UserNotFound,
        RepoError::ProfileAlreadyExists => PayrollError::ProfileAlreadyExists,
        RepoError::UnknownCursor => PayrollError::Validation(ValidationError::UnknownCursor),
        RepoError::InvalidData(_) | RepoError::Database(_) => PayrollError::Internal(err),
    }
}

pub struct ListPayrollProfilesInput {
    pub include_inactive: bool,
    pub q: Option<String>,
}

pub async fn list_profiles(
    pool: &PgPool,
    input: ListPayrollProfilesInput,
) -> Result<Vec<PayrollProfile>, PayrollError> {
    let q_patterns = input
        .q
        .as_deref()
        .and_then(crate::search::normalize)
        .map(|term| crate::search::patterns(&term));
    repository::list_profiles(pool, input.include_inactive, q_patterns.as_deref())
        .await
        .map_err(map_repo_error)
}

pub struct CreatePayrollProfileInput {
    pub user_id: Uuid,
    pub pay_frequency: PayFrequency,
    pub base_salary: Decimal,
    pub hire_date: Option<NaiveDate>,
    pub note: Option<String>,
}

pub async fn create_profile(
    pool: &PgPool,
    input: CreatePayrollProfileInput,
) -> Result<PayrollProfile, PayrollError> {
    validation::validate_base_salary(input.base_salary)?;
    let note = validation::validate_note(input.note.as_deref())?;
    repository::create_profile(
        pool,
        NewPayrollProfile {
            user_id: input.user_id,
            pay_frequency: input.pay_frequency,
            base_salary: input.base_salary,
            hire_date: input.hire_date,
            note,
        },
    )
    .await
    .map_err(map_repo_error)
}

pub async fn get_profile(pool: &PgPool, id: Uuid) -> Result<PayrollProfile, PayrollError> {
    repository::get_profile(pool, id)
        .await
        .map_err(map_repo_error)?
        .ok_or(PayrollError::ProfileNotFound)
}

pub struct UpdatePayrollProfileInput {
    pub pay_frequency: Option<PayFrequency>,
    pub base_salary: Option<Decimal>,
    pub hire_date: Option<Option<NaiveDate>>,
    pub is_active: Option<bool>,
    pub note: Option<Option<String>>,
}

pub async fn update_profile(
    pool: &PgPool,
    id: Uuid,
    input: UpdatePayrollProfileInput,
) -> Result<PayrollProfile, PayrollError> {
    if input.pay_frequency.is_none()
        && input.base_salary.is_none()
        && input.hire_date.is_none()
        && input.is_active.is_none()
        && input.note.is_none()
    {
        return Err(ValidationError::EmptyPatch.into());
    }

    if let Some(base_salary) = input.base_salary {
        validation::validate_base_salary(base_salary)?;
    }

    let note = match input.note {
        None => None,
        Some(raw) => Some(validation::validate_note(raw.as_deref())?),
    };

    repository::update_profile(
        pool,
        id,
        PayrollProfileUpdate {
            pay_frequency: input.pay_frequency,
            base_salary: input.base_salary,
            hire_date: input.hire_date,
            is_active: input.is_active,
            note: note.as_ref().map(|value| value.as_deref()),
        },
    )
    .await
    .map_err(map_repo_error)
}

pub async fn get_profile_ledger(
    pool: &PgPool,
    profile_id: Uuid,
    limit: i64,
    before_id: Option<Uuid>,
) -> Result<PayrollProfileLedger, PayrollError> {
    repository::get_profile_ledger(pool, profile_id, limit, before_id)
        .await
        .map_err(map_repo_error)
}
