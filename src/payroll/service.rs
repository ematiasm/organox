//! Payroll use cases: profile CRUD and the employee ledger read.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use super::model::{
    PayFrequency, PayrollProfile, PayrollProfileLedger, PayrollProfilePaymentResult,
    PayrollSettlement, PayrollSettlementItemKind, PayrollSettlementPage, PayrollSettlementStatus,
};
use super::repository::{
    self, NewPayrollProfile, NewPayrollProfilePayment, NewPayrollSettlement,
    NewPayrollSettlementItem, NewPayrollSettlementPayment, NewPayrollTender, PayrollProfileUpdate,
    PayrollSettlementFilter, PayrollSettlementUpdate, RepoError,
};
use super::validation::{self, ValidationError};
use crate::expenses::validation as expense_validation;
use crate::money::checked_add_amount;
use crate::payments::operational::{
    PaymentTextError, normalize_reference_number, normalize_tender_note,
};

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

    #[error("the payroll profile is inactive")]
    ProfileInactive,

    #[error("the payment method is unknown or inactive")]
    PaymentMethodUnavailable,

    #[error("payroll settlement not found")]
    SettlementNotFound,

    #[error("the payroll settlement is voided and cannot be edited")]
    SettlementVoided,

    #[error("cannot pay a voided payroll settlement")]
    SettlementVoidedForPayment,

    #[error("payroll settlement is already fully paid")]
    SettlementAlreadyPaid,

    #[error("payroll settlement is already voided")]
    SettlementAlreadyVoided,

    #[error("this idempotency key was already used with a different payment payload")]
    PaymentIdempotencyConflict,

    #[error("this idempotency key was already used with a different void reason")]
    VoidIdempotencyConflict,

    #[error("this idempotency key was already used with a different settlement payload")]
    IdempotencyConflict,

    #[error("the payroll account is busy, retry")]
    AccountBusy,

    #[error(transparent)]
    InvalidPaymentText(#[from] PaymentTextError),

    #[error("internal payroll error: {0}")]
    Internal(#[from] RepoError),
}

fn map_repo_error(err: RepoError) -> PayrollError {
    match err {
        RepoError::NotFound => PayrollError::ProfileNotFound,
        RepoError::UserNotFound => PayrollError::UserNotFound,
        RepoError::ProfileAlreadyExists => PayrollError::ProfileAlreadyExists,
        RepoError::ProfileInactive => PayrollError::ProfileInactive,
        RepoError::PaymentMethodUnavailable => PayrollError::PaymentMethodUnavailable,
        RepoError::SettlementNotFound => PayrollError::SettlementNotFound,
        RepoError::IdempotencyConflict => PayrollError::IdempotencyConflict,
        RepoError::AccountBusy => PayrollError::AccountBusy,
        RepoError::InvalidPaymentText(text) => PayrollError::InvalidPaymentText(text),
        RepoError::DueDateBeforeSettlementDate => {
            PayrollError::Validation(ValidationError::DueDateBeforeSettlementDate)
        }
        RepoError::NetTotalNotPositive => {
            PayrollError::Validation(ValidationError::NetTotalNotPositive)
        }
        RepoError::TendersExceedRemaining => {
            PayrollError::Validation(ValidationError::TendersExceedRemaining)
        }
        RepoError::PaymentExceedsRemaining => {
            PayrollError::Validation(ValidationError::PaymentExceedsRemaining)
        }
        RepoError::NoAdvanceCredit => PayrollError::Validation(ValidationError::NoAdvanceCredit),
        RepoError::SettlementVoidedForPayment => PayrollError::SettlementVoidedForPayment,
        RepoError::SettlementAlreadyPaid => PayrollError::SettlementAlreadyPaid,
        RepoError::SettlementAlreadyVoided => PayrollError::SettlementAlreadyVoided,
        RepoError::PaymentIdempotencyConflict => PayrollError::PaymentIdempotencyConflict,
        RepoError::VoidIdempotencyConflict => PayrollError::VoidIdempotencyConflict,
        RepoError::SettlementAmountOutOfRange => {
            PayrollError::Validation(ValidationError::TotalsTooLarge)
        }
        RepoError::UnknownCursor => PayrollError::Validation(ValidationError::UnknownCursor),
        RepoError::UnknownSettlementCursor => {
            PayrollError::Validation(ValidationError::UnknownSettlementCursor)
        }
        RepoError::SettlementVoided => PayrollError::SettlementVoided,
        RepoError::InvalidData(_) | RepoError::Database(_) | RepoError::IdempotencyKeyTaken => {
            PayrollError::Internal(err)
        }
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

pub struct CreatePayrollSettlementItemInput {
    pub kind: PayrollSettlementItemKind,
    pub label: String,
    pub amount: Decimal,
}

pub struct PayrollTenderInput {
    pub payment_method_id: Uuid,
    pub amount: Decimal,
    pub reference_number: Option<String>,
    pub note: Option<String>,
}

fn prepare_tenders(
    tenders: Vec<PayrollTenderInput>,
    required: bool,
) -> Result<Vec<NewPayrollTender>, PayrollError> {
    if required && tenders.is_empty() {
        return Err(PayrollError::Validation(ValidationError::from(
            expense_validation::ValidationError::PaymentsRequired,
        )));
    }
    validation::validate_settlement_tender_count(tenders.len())?;
    let mut prepared = Vec::with_capacity(tenders.len());
    let mut total = Decimal::ZERO;
    for tender in tenders {
        expense_validation::validate_payment_amount(tender.amount)
            .map_err(ValidationError::from)?;
        total = checked_add_amount(total, tender.amount)
            .ok_or(expense_validation::ValidationError::PaymentAmountTooLarge)
            .map_err(ValidationError::from)?;
        if total > crate::money::MAX_AMOUNT {
            return Err(PayrollError::Validation(ValidationError::from(
                expense_validation::ValidationError::PaymentAmountTooLarge,
            )));
        }
        let reference_number = normalize_reference_number(tender.reference_number.as_deref())?;
        expense_validation::reject_disallowed_text("reference_number", reference_number.as_deref())
            .map_err(ValidationError::from)?;
        let note = normalize_tender_note(tender.note.as_deref())?;
        expense_validation::reject_disallowed_text("note", note.as_deref())
            .map_err(ValidationError::from)?;
        prepared.push(NewPayrollTender {
            payment_method_id: tender.payment_method_id,
            amount: tender.amount,
            reference_number,
            note,
        });
    }
    Ok(prepared)
}

fn hash_payload(payload: &serde_json::Value) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(payload.to_string().as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn tender_hash_values(tenders: &[NewPayrollTender]) -> Vec<serde_json::Value> {
    tenders
        .iter()
        .map(|tender| {
            serde_json::json!({
                "payment_method_id": tender.payment_method_id.to_string(),
                "amount": crate::money::format_money(tender.amount),
                "reference_number": tender.reference_number.as_deref(),
                "note": tender.note.as_deref(),
            })
        })
        .collect()
}

pub struct CreatePayrollSettlementInput {
    pub payroll_profile_id: Uuid,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub settlement_date: Option<NaiveDate>,
    pub due_date: Option<NaiveDate>,
    pub base_amount: Option<Decimal>,
    pub items: Vec<CreatePayrollSettlementItemInput>,
    pub note: Option<String>,
    pub apply_advances: bool,
    pub tenders: Vec<PayrollTenderInput>,
    pub idempotency_key: Option<String>,
}

pub async fn create_settlement(
    pool: &PgPool,
    actor_id: Uuid,
    input: CreatePayrollSettlementInput,
) -> Result<(PayrollSettlement, bool), PayrollError> {
    validation::validate_period(input.period_start, input.period_end)?;
    if let Some(base_amount) = input.base_amount {
        validation::validate_settlement_base_amount(base_amount)?;
    }

    let mut items = Vec::with_capacity(input.items.len());
    let mut additions_total = Decimal::ZERO;
    let mut deductions_total = Decimal::ZERO;
    for item in input.items {
        let label = validation::validate_item_label(&item.label)?;
        validation::validate_item_amount(item.amount)?;
        match item.kind {
            PayrollSettlementItemKind::Addition => {
                additions_total = checked_add_amount(additions_total, item.amount)
                    .ok_or(ValidationError::TotalsTooLarge)?;
            }
            PayrollSettlementItemKind::Deduction => {
                deductions_total = checked_add_amount(deductions_total, item.amount)
                    .ok_or(ValidationError::TotalsTooLarge)?;
            }
        }
        items.push(NewPayrollSettlementItem {
            kind: item.kind,
            label,
            amount: item.amount,
        });
    }

    let note = validation::validate_note(input.note.as_deref())?;
    let idempotency_key =
        expense_validation::validate_idempotency_key(input.idempotency_key.as_deref())
            .map_err(ValidationError::from)?;
    let tenders = prepare_tenders(input.tenders, false)?;

    let outcome = repository::create_settlement(
        pool,
        NewPayrollSettlement {
            payroll_profile_id: input.payroll_profile_id,
            period_start: input.period_start,
            period_end: input.period_end,
            settlement_date: input.settlement_date,
            due_date: input.due_date,
            base_amount: input.base_amount,
            items: &items,
            note: note.as_deref(),
            apply_advances: input.apply_advances,
            tenders: &tenders,
            idempotency_key: idempotency_key.as_deref(),
            created_by: actor_id,
        },
    )
    .await
    .map_err(map_repo_error)?;

    let settlement = repository::get_settlement(pool, outcome.settlement_id)
        .await
        .map_err(map_repo_error)?
        .ok_or(PayrollError::SettlementNotFound)?;
    Ok((settlement, outcome.created))
}

pub async fn get_settlement(pool: &PgPool, id: Uuid) -> Result<PayrollSettlement, PayrollError> {
    repository::get_settlement(pool, id)
        .await
        .map_err(map_repo_error)?
        .ok_or(PayrollError::SettlementNotFound)
}

pub struct ListPayrollSettlementsInput {
    pub q: Option<String>,
    pub payroll_profile_id: Option<Uuid>,
    pub status: Option<PayrollSettlementStatus>,
    pub date_from: Option<NaiveDate>,
    pub date_to: Option<NaiveDate>,
    pub overdue_only: bool,
    pub limit: i64,
    pub before_id: Option<Uuid>,
}

pub async fn list_settlements(
    pool: &PgPool,
    input: ListPayrollSettlementsInput,
) -> Result<PayrollSettlementPage, PayrollError> {
    expense_validation::validate_date_range(input.date_from, input.date_to)
        .map_err(ValidationError::from)?;
    let q_patterns = input
        .q
        .as_deref()
        .and_then(crate::search::normalize)
        .map(|term| crate::search::patterns(&term));
    repository::list_settlements(
        pool,
        &PayrollSettlementFilter {
            q_patterns,
            payroll_profile_id: input.payroll_profile_id,
            status: input.status,
            date_from: input.date_from,
            date_to: input.date_to,
            overdue_only: input.overdue_only,
            limit: input.limit.clamp(1, 100),
            before_id: input.before_id,
        },
    )
    .await
    .map_err(map_repo_error)
}

pub struct UpdatePayrollSettlementInput {
    pub due_date: Option<Option<NaiveDate>>,
    pub note: Option<Option<String>>,
}

pub async fn update_settlement(
    pool: &PgPool,
    id: Uuid,
    input: UpdatePayrollSettlementInput,
) -> Result<PayrollSettlement, PayrollError> {
    if input.due_date.is_none() && input.note.is_none() {
        return Err(ValidationError::EmptySettlementPatch.into());
    }

    let note = match input.note {
        None => None,
        Some(raw) => Some(validation::validate_note(raw.as_deref())?),
    };

    repository::update_settlement(
        pool,
        id,
        PayrollSettlementUpdate {
            due_date: input.due_date,
            note: note.as_ref().map(|value| value.as_deref()),
        },
    )
    .await
    .map_err(map_repo_error)
}

pub struct RecordPayrollProfilePaymentInput {
    pub tenders: Vec<PayrollTenderInput>,
    pub apply_to_open_settlements: bool,
    pub note: Option<String>,
    pub idempotency_key: Option<String>,
}

pub async fn record_profile_payment(
    pool: &PgPool,
    actor_id: Uuid,
    profile_id: Uuid,
    input: RecordPayrollProfilePaymentInput,
) -> Result<(PayrollProfilePaymentResult, bool), PayrollError> {
    let tenders = prepare_tenders(input.tenders, true)?;
    let note = validation::validate_note(input.note.as_deref())?;
    let idempotency_key =
        expense_validation::validate_idempotency_key(input.idempotency_key.as_deref())
            .map_err(ValidationError::from)?;
    let idempotency_hash = idempotency_key.as_deref().map(|_| {
        hash_payload(&serde_json::json!({
            "payroll_profile_id": profile_id.to_string(),
            "apply_to_open_settlements": input.apply_to_open_settlements,
            "note": note,
            "tenders": tender_hash_values(&tenders),
        }))
    });

    let outcome = repository::record_profile_payment(
        pool,
        NewPayrollProfilePayment {
            payroll_profile_id: profile_id,
            tenders: &tenders,
            apply_to_open_settlements: input.apply_to_open_settlements,
            note: note.as_deref(),
            idempotency_key: idempotency_key.as_deref(),
            idempotency_hash: idempotency_hash.as_deref(),
            created_by: actor_id,
        },
    )
    .await
    .map_err(map_repo_error)?;

    let result = repository::get_profile_payment_result(pool, profile_id, outcome.journal_entry_id)
        .await
        .map_err(map_repo_error)?;
    Ok((result, !outcome.replayed))
}

pub struct RecordPayrollSettlementPaymentInput {
    pub apply_advances: bool,
    pub tenders: Vec<PayrollTenderInput>,
    pub note: Option<String>,
    pub idempotency_key: Option<String>,
}

pub async fn record_settlement_payment(
    pool: &PgPool,
    actor_id: Uuid,
    settlement_id: Uuid,
    input: RecordPayrollSettlementPaymentInput,
) -> Result<(PayrollSettlement, bool), PayrollError> {
    let note = validation::validate_note(input.note.as_deref())?;
    let idempotency_key =
        expense_validation::validate_idempotency_key(input.idempotency_key.as_deref())
            .map_err(ValidationError::from)?;
    let tenders = prepare_tenders(input.tenders, false)?;
    if tenders.is_empty() && !input.apply_advances {
        return Err(ValidationError::EmptySettlementPayment.into());
    }
    if tenders.is_empty() && idempotency_key.is_some() {
        return Err(ValidationError::IdempotencyKeyRequiresTender.into());
    }
    let idempotency_hash = idempotency_key.as_deref().map(|_| {
        hash_payload(&serde_json::json!({
            "settlement_id": settlement_id.to_string(),
            "apply_advances": input.apply_advances,
            "note": note,
            "tenders": tender_hash_values(&tenders),
        }))
    });

    let outcome = repository::record_settlement_payment(
        pool,
        NewPayrollSettlementPayment {
            settlement_id,
            apply_advances: input.apply_advances,
            tenders: &tenders,
            note: note.as_deref(),
            idempotency_key: idempotency_key.as_deref(),
            idempotency_hash: idempotency_hash.as_deref(),
            created_by: actor_id,
        },
    )
    .await
    .map_err(map_repo_error)?;

    let settlement = repository::get_settlement(pool, outcome.settlement_id)
        .await
        .map_err(map_repo_error)?
        .ok_or(PayrollError::SettlementNotFound)?;
    Ok((settlement, outcome.created_payment))
}

pub struct VoidPayrollSettlementInput {
    pub reason: String,
    pub idempotency_key: Option<String>,
}

pub async fn void_settlement(
    pool: &PgPool,
    actor_id: Uuid,
    settlement_id: Uuid,
    input: VoidPayrollSettlementInput,
) -> Result<PayrollSettlement, PayrollError> {
    let reason = validation::validate_void_reason(&input.reason)?;
    let idempotency_key =
        expense_validation::validate_idempotency_key(input.idempotency_key.as_deref())
            .map_err(ValidationError::from)?;

    let outcome = repository::void_settlement(
        pool,
        settlement_id,
        &reason,
        idempotency_key.as_deref(),
        actor_id,
    )
    .await
    .map_err(map_repo_error)?;

    repository::get_settlement(pool, outcome.settlement_id)
        .await
        .map_err(map_repo_error)?
        .ok_or(PayrollError::SettlementNotFound)
}
