//! HTTP handlers for append-only debit notes and unpaid-sale price updates.

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::AppState;
use crate::auth::ActorRef;
use crate::auth::AuthUser;
use crate::debit_notes::model::{DebitNoteDetail, DebitNoteTriggerSource};
use crate::debit_notes::pricing::{
    CustomerPriceUpdatePreview, SalePriceUpdateItem, SalePriceUpdatePreview,
};
use crate::debit_notes::service::{self, DebitNotesError, EmitCustomerInput};
use crate::error::AppError;
use crate::extract::{AppJson, AppPath, AppQuery};
use crate::settings::model::{UnpaidSalePriceUpdateDirection, UnpaidSalePriceUpdateTiming};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/customers/{id}/price-updates/preview",
            get(get_customer_price_update_preview),
        )
        .route(
            "/customers/{id}/debit-notes",
            post(emit_customer_debit_notes),
        )
        .route(
            "/customers/{id}/debit-notes/{debit_note_id}",
            get(get_debit_note),
        )
        .route(
            "/customers/{id}/debit-notes/{debit_note_id}/pdf",
            get(get_debit_note_pdf),
        )
        .route(
            "/customers/{id}/debit-notes/{debit_note_id}/reverse",
            post(reverse_debit_note),
        )
        .route(
            "/accounts/receivables/price-updates/preview",
            get(get_batch_price_update_preview),
        )
        .route(
            "/accounts/receivables/price-updates/apply",
            post(apply_batch_price_updates),
        )
}

// --- Requests -----------------------------------------------------------

#[derive(Deserialize, ToSchema)]
pub struct EmitCustomerDebitNotesRequest {
    /// Optional subset of the customer's eligible sales. Omit to update every
    /// sale with a pending price change.
    pub sale_ids: Option<Vec<Uuid>>,
    #[schema(max_length = 500)]
    pub note: Option<String>,
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct ApplyBatchPriceUpdatesRequest {
    /// Optional subset of customers to update.
    pub customer_ids: Option<Vec<Uuid>>,
    /// Optional subset of sales to update.
    pub sale_ids: Option<Vec<Uuid>>,
    #[schema(max_length = 500)]
    pub note: Option<String>,
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct ReverseDebitNoteRequest {
    /// Why this debit note is being reversed. Required, non-blank after
    /// trimming, at most 500 characters.
    #[schema(min_length = 1, max_length = 500)]
    pub reason: String,
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

// --- Responses ----------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct SalePriceUpdateItemResponse {
    pub sale_item_id: Uuid,
    pub product_id: Uuid,
    pub product_name: String,
    pub sku: Option<String>,
    pub unit_code: String,
    pub net_quantity: String,
    pub previous_unit_price: String,
    pub new_unit_price: String,
    pub delta_amount: String,
}

#[derive(Serialize, ToSchema)]
pub struct SalePriceUpdatePreviewResponse {
    pub sale_id: Uuid,
    pub sale_doc_number: Option<i64>,
    pub due_date: Option<NaiveDate>,
    pub base_outstanding: String,
    pub delta_total: String,
    pub updated_outstanding: String,
    pub unpaid_ratio: String,
    pub items: Vec<SalePriceUpdateItemResponse>,
}

#[derive(Serialize, ToSchema)]
pub struct CustomerPriceUpdatePreviewResponse {
    pub customer_id: Uuid,
    pub customer_name: String,
    pub customer_tax_id: Option<String>,
    pub enabled: bool,
    pub timing: UnpaidSalePriceUpdateTiming,
    pub direction: UnpaidSalePriceUpdateDirection,
    pub allow_waive: bool,
    pub open_outstanding_total: String,
    pub baseline_basket_total: String,
    pub new_basket_total: String,
    pub total_delta: String,
    pub sales: Vec<SalePriceUpdatePreviewResponse>,
}

#[derive(Serialize, ToSchema)]
pub struct BatchCustomerPriceUpdatePreviewResponse {
    pub customer_id: Uuid,
    pub customer_name: String,
    pub customer_tax_id: Option<String>,
    pub open_outstanding_total: String,
    pub total_delta: String,
    pub sales: Vec<SalePriceUpdatePreviewResponse>,
}

#[derive(Serialize, ToSchema)]
pub struct BatchPriceUpdatePreviewResponse {
    pub enabled: bool,
    pub timing: UnpaidSalePriceUpdateTiming,
    pub direction: UnpaidSalePriceUpdateDirection,
    pub allow_waive: bool,
    pub customer_count: usize,
    pub sale_count: usize,
    pub total_delta: String,
    pub customers: Vec<BatchCustomerPriceUpdatePreviewResponse>,
}

#[derive(Serialize, ToSchema)]
pub struct DebitNoteItemResponse {
    pub sale_item_id: Uuid,
    pub product_id: Uuid,
    pub product_name: String,
    pub sku: Option<String>,
    pub unit_code: String,
    pub net_quantity: String,
    pub previous_unit_price: String,
    pub new_unit_price: String,
    pub delta_amount: String,
}

#[derive(Serialize, ToSchema)]
pub struct DebitNoteResponse {
    pub id: Uuid,
    pub doc_number: i64,
    pub sale_id: Uuid,
    pub sale_doc_number: Option<i64>,
    pub customer_id: Uuid,
    pub customer_name: String,
    pub customer_tax_id: Option<String>,
    pub total: String,
    pub unpaid_ratio: String,
    pub baseline_basket_total: String,
    pub new_basket_total: String,
    pub trigger_source: DebitNoteTriggerSource,
    pub note: Option<String>,
    pub items: Vec<DebitNoteItemResponse>,
    pub is_reversed: bool,
    pub reversal_entry_id: Option<Uuid>,
    pub reversed_at: Option<DateTime<Utc>>,
    pub reversal_reason: Option<String>,
    pub created_at: DateTime<Utc>,
    pub operator: Option<ActorRef>,
}

#[derive(Serialize, ToSchema)]
pub struct EmitCustomerDebitNotesResponse {
    pub customer_id: Uuid,
    pub total_delta: String,
    pub debit_notes: Vec<DebitNoteResponse>,
}

#[derive(Serialize, ToSchema)]
pub struct ApplyBatchPriceUpdatesResponse {
    pub customer_count: usize,
    pub sale_count: usize,
    pub total_delta: String,
    pub debit_notes: Vec<DebitNoteResponse>,
}

// --- Handlers -----------------------------------------------------------

/// Live price-update preview for one customer's unpaid sales.
#[utoipa::path(
    get,
    operation_id = "debit_notes_get_customer_price_update_preview",
    path = "/api/v1/customers/{id}/price-updates/preview",
    tag = "debit_notes",
    params(("id" = Uuid, Path, description = "Customer ID")),
    responses(
        (status = 200, description = "Live price-update preview for this customer",
         body = CustomerPriceUpdatePreviewResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown customer", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_customer_price_update_preview(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<CustomerPriceUpdatePreviewResponse>, AppError> {
    let result = service::preview_customer(&state.pool, id).await?;
    Ok(Json(to_customer_preview_response(
        &result.settings,
        result.preview,
    )))
}

/// Emit manual price-update debit notes for one customer (owner-only).
#[utoipa::path(
    post,
    operation_id = "debit_notes_emit_customer_debit_notes",
    path = "/api/v1/customers/{id}/debit-notes",
    tag = "debit_notes",
    params(("id" = Uuid, Path, description = "Customer ID")),
    request_body = EmitCustomerDebitNotesRequest,
    responses(
        (status = 201, description = "Debit notes emitted", body = EmitCustomerDebitNotesResponse),
        (status = 200, description = "Existing debit notes returned for a repeated idempotency key",
         body = EmitCustomerDebitNotesResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can emit debit notes", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown customer", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Price updates disabled, no eligible sales, busy customer account, or idempotency conflict",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid note, idempotency key, or selected sale",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
    )
)]
async fn emit_customer_debit_notes(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<EmitCustomerDebitNotesRequest>,
) -> Result<(StatusCode, Json<EmitCustomerDebitNotesResponse>), AppError> {
    user.require_settings_management()?;
    let result = service::emit_customer(
        &state.pool,
        id,
        EmitCustomerInput {
            sale_ids: body.sale_ids.as_deref(),
            note: body.note.as_deref(),
            idempotency_key: body.idempotency_key.as_deref(),
            actor_id: user.id(),
        },
    )
    .await?;

    let status = if result.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((
        status,
        Json(EmitCustomerDebitNotesResponse {
            customer_id: id,
            total_delta: format_money(result.total_delta),
            debit_notes: result.debit_notes.into_iter().map(to_response).collect(),
        }),
    ))
}

/// One debit note with its lines and reversal state.
#[utoipa::path(
    get,
    operation_id = "debit_notes_get_debit_note",
    path = "/api/v1/customers/{id}/debit-notes/{debit_note_id}",
    tag = "debit_notes",
    params(
        ("id" = Uuid, Path, description = "Customer ID"),
        ("debit_note_id" = Uuid, Path, description = "Debit note ID"),
    ),
    responses(
        (status = 200, description = "Debit note detail", body = DebitNoteResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown customer or debit note", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_debit_note(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath((id, debit_note_id)): AppPath<(Uuid, Uuid)>,
) -> Result<Json<DebitNoteResponse>, AppError> {
    let detail = service::get_detail(&state.pool, id, debit_note_id).await?;
    Ok(Json(to_response(detail)))
}

/// Render a debit note as an A4 document or an 80mm thermal ticket.
#[utoipa::path(
    get,
    operation_id = "debit_notes_get_debit_note_pdf",
    path = "/api/v1/customers/{id}/debit-notes/{debit_note_id}/pdf",
    tag = "debit_notes",
    params(
        ("id" = Uuid, Path, description = "Customer ID"),
        ("debit_note_id" = Uuid, Path, description = "Debit note ID"),
        crate::pdf::PdfQuery,
    ),
    responses(
        (status = 200, description = "Debit note PDF", content_type = "application/pdf"),
        (status = 400, description = "Invalid query parameter", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown customer or debit note", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_debit_note_pdf(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath((id, debit_note_id)): AppPath<(Uuid, Uuid)>,
    AppQuery(query): AppQuery<crate::pdf::PdfQuery>,
) -> Result<axum::response::Response, AppError> {
    let detail = service::get_detail(&state.pool, id, debit_note_id).await?;
    let context = crate::pdf::resolve_pdf_context(&state.pool, query.lang).await?;
    let bytes = crate::pdf::debit_notes::render_debit_note_pdf(
        &detail,
        &context,
        query.format(),
        Utc::now(),
    )
    .await
    .map_err(|err| {
        tracing::error!(error = %err, debit_note_id = %debit_note_id, "failed to render debit note PDF");
        AppError::Internal("failed to render debit note PDF".to_string())
    })?;

    let filename = crate::pdf::format_doc_number(
        crate::pdf::DocNumberKind::DebitNote,
        detail.note.doc_number,
        context.locale,
    );
    Ok(crate::pdf::pdf_response(
        bytes,
        &filename,
        query.disposition(),
    ))
}

/// Reverse a debit note via an auditable contra-entry (owner-only).
#[utoipa::path(
    post,
    operation_id = "debit_notes_reverse_debit_note",
    path = "/api/v1/customers/{id}/debit-notes/{debit_note_id}/reverse",
    tag = "debit_notes",
    params(
        ("id" = Uuid, Path, description = "Customer ID"),
        ("debit_note_id" = Uuid, Path, description = "Debit note ID"),
    ),
    request_body = ReverseDebitNoteRequest,
    responses(
        (status = 200, description = "Debit note reversed (or idempotent replay)", body = DebitNoteResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can reverse debit notes", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown customer or debit note", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Already reversed, active credit notes block reversal, busy customer account, or idempotency conflict",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
        (status = 422, description = "Blank/oversized reason or invalid idempotency key",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
    )
)]
async fn reverse_debit_note(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath((id, debit_note_id)): AppPath<(Uuid, Uuid)>,
    AppJson(body): AppJson<ReverseDebitNoteRequest>,
) -> Result<Json<DebitNoteResponse>, AppError> {
    user.require_settings_management()?;
    let detail = service::reverse(
        &state.pool,
        id,
        debit_note_id,
        service::ReverseDebitNoteInput {
            reason: body.reason,
            idempotency_key: body.idempotency_key,
            actor_id: user.id(),
        },
    )
    .await?;
    Ok(Json(to_response(detail)))
}

/// Global batch preview of unpaid-sale price updates (owner-only).
#[utoipa::path(
    get,
    operation_id = "debit_notes_get_batch_price_update_preview",
    path = "/api/v1/accounts/receivables/price-updates/preview",
    tag = "debit_notes",
    responses(
        (status = 200, description = "Global batch preview across customers",
         body = BatchPriceUpdatePreviewResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can preview batch price updates",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
    )
)]
async fn get_batch_price_update_preview(
    State(state): State<AppState>,
    user: AuthUser,
) -> Result<Json<BatchPriceUpdatePreviewResponse>, AppError> {
    user.require_settings_management()?;
    let result = service::preview_batch(&state.pool).await?;
    let sale_count = result
        .customers
        .iter()
        .map(|customer| customer.sales.len())
        .sum::<usize>();
    let total_delta = result
        .customers
        .iter()
        .fold(Decimal::ZERO, |acc, customer| acc + customer.total_delta);

    Ok(Json(BatchPriceUpdatePreviewResponse {
        enabled: result.settings.unpaid_sale_price_update_enabled,
        timing: result.settings.unpaid_sale_price_update_timing,
        direction: result.settings.unpaid_sale_price_update_direction,
        allow_waive: result.settings.unpaid_sale_price_update_allow_waive,
        customer_count: result.customers.len(),
        sale_count,
        total_delta: format_money(total_delta),
        customers: result
            .customers
            .into_iter()
            .map(to_batch_customer_response)
            .collect(),
    }))
}

/// Apply manual price updates in a batch across customers (owner-only).
#[utoipa::path(
    post,
    operation_id = "debit_notes_apply_batch_price_updates",
    path = "/api/v1/accounts/receivables/price-updates/apply",
    tag = "debit_notes",
    request_body = ApplyBatchPriceUpdatesRequest,
    responses(
        (status = 201, description = "Batch debit notes emitted", body = ApplyBatchPriceUpdatesResponse),
        (status = 200, description = "Existing debit notes returned for a repeated idempotency key",
         body = ApplyBatchPriceUpdatesResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "Only owners can apply batch price updates",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
        (status = 409, description = "Price updates disabled, no eligible sales, busy customer account, or idempotency conflict",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid note, idempotency key, or selected customer/sale",
         body = crate::openapi::Problem, content_type = "application/problem+json"),
    )
)]
async fn apply_batch_price_updates(
    State(state): State<AppState>,
    user: AuthUser,
    AppJson(body): AppJson<ApplyBatchPriceUpdatesRequest>,
) -> Result<(StatusCode, Json<ApplyBatchPriceUpdatesResponse>), AppError> {
    user.require_settings_management()?;
    let result = service::apply_batch(
        &state.pool,
        service::ApplyBatchInput {
            customer_ids: body.customer_ids.as_deref(),
            sale_ids: body.sale_ids.as_deref(),
            note: body.note.as_deref(),
            idempotency_key: body.idempotency_key.as_deref(),
            actor_id: user.id(),
        },
    )
    .await?;

    let distinct_customers: std::collections::HashSet<Uuid> = result
        .debit_notes
        .iter()
        .map(|detail| detail.note.customer_id)
        .collect();
    let customer_count = distinct_customers.len();
    let sale_count = result.debit_notes.len();
    let status = if result.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };

    Ok((
        status,
        Json(ApplyBatchPriceUpdatesResponse {
            customer_count,
            sale_count,
            total_delta: format_money(result.total_delta),
            debit_notes: result.debit_notes.into_iter().map(to_response).collect(),
        }),
    ))
}

// --- Conversions --------------------------------------------------------

use crate::money::{format_money, format_quantity};

fn format_ratio(value: Decimal) -> String {
    format!("{:.6}", value.round_dp(6))
}

fn to_item_response(item: SalePriceUpdateItem) -> SalePriceUpdateItemResponse {
    SalePriceUpdateItemResponse {
        sale_item_id: item.sale_item_id,
        product_id: item.product_id,
        product_name: item.product_name,
        sku: item.sku,
        unit_code: item.unit_code,
        net_quantity: format_quantity(item.net_quantity),
        previous_unit_price: format_money(item.previous_unit_price),
        new_unit_price: format_money(item.new_unit_price),
        delta_amount: format_money(item.delta_amount),
    }
}

fn to_sale_preview_response(sale: SalePriceUpdatePreview) -> SalePriceUpdatePreviewResponse {
    let updated_outstanding = sale
        .open_outstanding
        .checked_add(sale.total_delta)
        .unwrap_or(sale.total_delta);
    SalePriceUpdatePreviewResponse {
        sale_id: sale.sale_id,
        sale_doc_number: sale.doc_number,
        due_date: sale.due_date,
        base_outstanding: format_money(sale.open_outstanding),
        delta_total: format_money(sale.total_delta),
        updated_outstanding: format_money(updated_outstanding),
        unpaid_ratio: format_ratio(sale.unpaid_ratio),
        items: sale.items.into_iter().map(to_item_response).collect(),
    }
}

fn to_customer_preview_response(
    settings: &crate::settings::model::AppSettings,
    preview: CustomerPriceUpdatePreview,
) -> CustomerPriceUpdatePreviewResponse {
    CustomerPriceUpdatePreviewResponse {
        customer_id: preview.customer_id,
        customer_name: preview.customer_name,
        customer_tax_id: preview.customer_tax_id,
        enabled: settings.unpaid_sale_price_update_enabled,
        timing: settings.unpaid_sale_price_update_timing,
        direction: settings.unpaid_sale_price_update_direction,
        allow_waive: settings.unpaid_sale_price_update_allow_waive,
        open_outstanding_total: format_money(preview.open_outstanding_total),
        baseline_basket_total: format_money(preview.baseline_basket_total),
        new_basket_total: format_money(preview.new_basket_total),
        total_delta: format_money(preview.total_delta),
        sales: preview
            .sales
            .into_iter()
            .map(to_sale_preview_response)
            .collect(),
    }
}

fn to_batch_customer_response(
    preview: CustomerPriceUpdatePreview,
) -> BatchCustomerPriceUpdatePreviewResponse {
    BatchCustomerPriceUpdatePreviewResponse {
        customer_id: preview.customer_id,
        customer_name: preview.customer_name,
        customer_tax_id: preview.customer_tax_id,
        open_outstanding_total: format_money(preview.open_outstanding_total),
        total_delta: format_money(preview.total_delta),
        sales: preview
            .sales
            .into_iter()
            .map(to_sale_preview_response)
            .collect(),
    }
}

fn to_response(detail: DebitNoteDetail) -> DebitNoteResponse {
    DebitNoteResponse {
        id: detail.note.id,
        doc_number: detail.note.doc_number,
        sale_id: detail.note.sale_id,
        sale_doc_number: detail.note.sale_doc_number,
        customer_id: detail.note.customer_id,
        customer_name: detail.note.customer_name,
        customer_tax_id: detail.note.customer_tax_id,
        total: format_money(detail.note.total),
        unpaid_ratio: format_ratio(detail.note.unpaid_ratio),
        baseline_basket_total: format_money(detail.note.baseline_basket_total),
        new_basket_total: format_money(detail.note.new_basket_total),
        trigger_source: detail.note.trigger_source,
        note: detail.note.note,
        items: detail
            .items
            .into_iter()
            .map(|item| DebitNoteItemResponse {
                sale_item_id: item.sale_item_id,
                product_id: item.product_id,
                product_name: item.product_name,
                sku: item.sku,
                unit_code: item.unit_code,
                net_quantity: format_quantity(item.net_quantity),
                previous_unit_price: format_money(item.previous_unit_price),
                new_unit_price: format_money(item.new_unit_price),
                delta_amount: format_money(item.delta_amount),
            })
            .collect(),
        is_reversed: detail.note.is_reversed,
        reversal_entry_id: detail.note.reversal_entry_id,
        reversed_at: detail.note.reversed_at,
        reversal_reason: detail.note.reversal_reason,
        created_at: detail.note.created_at,
        operator: detail.note.operator,
    }
}

// --- Errors -------------------------------------------------------------

impl From<DebitNotesError> for AppError {
    fn from(err: DebitNotesError) -> Self {
        match err {
            DebitNotesError::CustomerNotFound | DebitNotesError::DebitNoteNotFound => {
                AppError::NotFound
            }
            DebitNotesError::FeatureDisabled
            | DebitNotesError::NoEligibleUpdates
            | DebitNotesError::CustomerBusy
            | DebitNotesError::AlreadyReversed
            | DebitNotesError::ReversalBlocked
            | DebitNotesError::IdempotencyConflict => AppError::Conflict(err.to_string()),
            DebitNotesError::IdempotencyKeyMissing
            | DebitNotesError::IdempotencyKeyTooLong
            | DebitNotesError::NoteTooLong
            | DebitNotesError::Validation(_) => AppError::Validation(err.to_string()),
            DebitNotesError::Internal(msg) => AppError::Internal(msg),
        }
    }
}
