//! Read-only audit endpoints for the unified double-entry sub-ledger.

use axum::{Json, Router, extract::State, routing::get};
use serde::Serialize;
use utoipa::ToSchema;

use super::model::LedgerAccountKind;
use super::repository;
use crate::AppState;
use crate::auth::AuthUser;
use crate::error::AppError;
use crate::money::format_money;

pub fn router() -> Router<AppState> {
    Router::new().route("/trial-balance", get(get_trial_balance))
}

/// One account-kind aggregate row in the trial balance report.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TrialBalanceAccountRowResponse {
    pub kind: LedgerAccountKind,
    #[schema(value_type = String, example = "1500.00")]
    pub total_debit: String,
    #[schema(value_type = String, example = "1500.00")]
    pub total_credit: String,
}

/// Global double-entry trial balance proving `total_debit == total_credit`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TrialBalanceResponse {
    #[schema(value_type = String, example = "1500.00")]
    pub total_debit: String,
    #[schema(value_type = String, example = "1500.00")]
    pub total_credit: String,
    pub is_balanced: bool,
    pub accounts: Vec<TrialBalanceAccountRowResponse>,
}

#[utoipa::path(
    get,
    operation_id = "ledger_get_trial_balance",
    path = "/api/v1/ledger/trial-balance",
    tag = "ledger",
    summary = "Global double-entry trial balance",
    description = "Owner-only audit endpoint returning total debits and credits aggregated by ledger account kind and confirming the accounting book balances to zero.",
    responses(
        (status = 200, description = "Trial balance", body = TrialBalanceResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Owner role required", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
pub async fn get_trial_balance(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<TrialBalanceResponse>, AppError> {
    user.require_trial_balance_access()?;
    let report = repository::trial_balance(&state.pool)
        .await
        .map_err(|err| {
            tracing::error!(error = %err, "failed to compute trial balance");
            AppError::Internal("could not compute trial balance".to_string())
        })?;
    Ok(Json(TrialBalanceResponse {
        total_debit: format_money(report.total_debit),
        total_credit: format_money(report.total_credit),
        is_balanced: report.is_balanced,
        accounts: report
            .accounts
            .into_iter()
            .map(|row| TrialBalanceAccountRowResponse {
                kind: row.kind,
                total_debit: format_money(row.total_debit),
                total_credit: format_money(row.total_credit),
            })
            .collect(),
    }))
}
