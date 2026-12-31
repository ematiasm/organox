//! Customer account HTTP handlers.
//!
//! Authorization: the account routes require a session and nothing else, the
//! same rule the registry and the money ledger follow — collecting a debt and
//! reading statements or receivables are operational work a cashier or manager
//! does at the counter, not user administration.
//!
//! These routes live outside the customers module on purpose: each route is
//! served by whoever owns the rule it enforces, and the rules here belong to
//! the debt ledger rather than the customer registry.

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
use crate::auth::AuthUser;
use crate::customer_accounts::model::{
    AccountStatement, AccountStatementEntry, AgingBuckets, CustomerAccountEntryKind,
    CustomerUnpaidSalesSummary, ReceiptDetail, ReceiptLogItem, ReceivableCustomer,
    ReceivablesSummary, SaleOutstanding, StatementOrder, UnpaidSaleDebitNote, UnpaidSaleDetail,
    UnpaidSaleItem,
};
use crate::customer_accounts::service::{self, CollectedReceipt, ReceiptsError, RefundedCredit};
use crate::error::AppError;
use crate::extract::{AppJson, AppPath, AppQuery};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/customers/{id}/account", get(get_account_statement))
        .route("/customers/{id}/unpaid-sales", get(get_unpaid_sales))
        .route(
            "/customers/{id}/unpaid-sales/pdf",
            get(get_unpaid_sales_pdf),
        )
        .route(
            "/customers/{id}/receipts",
            get(list_receipts).post(collect_receipt),
        )
        .route("/customers/{id}/receipts/{receipt_id}", get(get_receipt))
        .route(
            "/customers/{id}/receipts/{receipt_id}/pdf",
            get(get_receipt_pdf),
        )
        .route("/customers/{id}/credit-refunds", post(refund_credit))
        .route("/accounts/receivables", get(list_receivables))
}

// --- DTOs ---------------------------------------------------------------

/// Which sale one slice of the collected money pays.
#[derive(Deserialize, ToSchema)]
pub struct ReceiptAllocationRequest {
    pub sale_id: Uuid,
    #[schema(value_type = String, example = "150.00")]
    pub amount: Decimal,
}

/// A collection: money that arrived, and the sales it pays.
///
/// The allocations are the operator's decision and are applied first; any
/// remainder is then allocated automatically oldest-first across the
/// customer's open sales, and only the surplus left after that pass becomes
/// the customer's usable credit.
#[derive(Deserialize, ToSchema)]
pub struct CollectReceiptRequest {
    /// Optional retry key. A repeated collection with the same key returns
    /// the first receipt with `200` instead of collecting twice.
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
    pub payment_method_id: Uuid,
    #[schema(value_type = String, example = "150.00")]
    pub amount: Decimal,
    #[serde(default)]
    pub allocations: Vec<ReceiptAllocationRequest>,
    /// Optional external payment reference (check, transfer, or card voucher).
    #[schema(max_length = 120)]
    pub reference_number: Option<String>,
    pub note: Option<String>,
    /// Whether pending unpaid-sale price updates are applied atomically with
    /// this receipt. Defaults to `true`; an owner may waive them with `false`.
    pub apply_price_updates: Option<bool>,
    /// Optional concurrency guard: the exact sum of the debit notes emitted by
    /// this receipt. A mismatch rolls the whole collection back.
    #[schema(value_type = Option<String>, example = "40.00")]
    pub expected_price_adjustment_total: Option<String>,
}

/// One allocated sale with what it still owes after the receipt.
#[derive(Serialize, ToSchema)]
pub struct ReceiptAllocationResponse {
    pub sale_id: Uuid,
    /// The sale's outstanding amount after this receipt's allocation.
    #[schema(value_type = String, example = "40.00")]
    pub outstanding: String,
}

#[derive(Serialize, ToSchema)]
pub struct ReceiptResponse {
    /// The ledger entry that recorded the collection.
    pub receipt_id: Uuid,
    /// The `account_payment` movement that carried the money into the wallet.
    pub wallet_movement_id: Uuid,
    /// Unified operational payment header id (`payments.id`), or `null` for
    /// legacy baseline replays recorded without a `payments` header.
    pub operational_payment_id: Option<Uuid>,
    /// Sequential human-readable payment document number (`payments.doc_number`),
    /// or `null` for legacy baseline replays.
    pub doc_number: Option<i64>,
    /// Optional external payment reference recorded on the tender.
    pub reference_number: Option<String>,
    /// The customer's balance after the collection. Positive: they still
    /// owe. Negative: they hold money in their favour.
    #[schema(value_type = String, example = "40.00")]
    pub balance: String,
    /// Money collected that no allocation consumed yet, and no refund has
    /// returned: what the next sale on account may consume.
    #[schema(value_type = String, example = "90.00")]
    pub available_credit: String,
    pub allocations: Vec<ReceiptAllocationResponse>,
    /// Debit notes emitted atomically by this receipt.
    pub emitted_debit_notes: Vec<EmittedDebitNoteResponse>,
}

/// One debit note emitted atomically by a receipt.
#[derive(Serialize, ToSchema)]
pub struct EmittedDebitNoteResponse {
    pub id: Uuid,
    pub doc_number: i64,
    pub sale_id: Uuid,
    pub sale_doc_number: Option<i64>,
    #[schema(value_type = String, example = "40.00")]
    pub total: String,
}

/// A credit refund: money handed back to a customer who holds usable credit.
#[derive(Deserialize, ToSchema)]
pub struct RefundCreditRequest {
    pub payment_method_id: Uuid,
    #[schema(value_type = String, example = "50.00")]
    pub amount: Decimal,
    /// Why the money is being handed back. Required and non-blank.
    pub note: String,
    /// Optional external payment reference (check, transfer, or card voucher).
    #[schema(max_length = 120)]
    pub reference_number: Option<String>,
    /// Optional retry key. A repeated refund with the same key returns the
    /// first refund with `200` instead of handing the money back twice.
    #[schema(max_length = 100)]
    pub idempotency_key: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct CreditRefundResponse {
    /// The ledger entry that recorded the refund.
    pub refund_id: Uuid,
    /// The `account_payment_refund` movement that carried the money out of the
    /// wallet.
    pub wallet_movement_id: Uuid,
    /// Unified operational payment header id (`payments.id`), or `null` for
    /// legacy baseline replays recorded without a `payments` header.
    pub operational_payment_id: Option<Uuid>,
    /// Sequential human-readable payment document number (`payments.doc_number`),
    /// or `null` for legacy baseline replays.
    pub doc_number: Option<i64>,
    /// Optional external payment reference recorded on the tender.
    pub reference_number: Option<String>,
    /// The customer's balance after the refund. Never positive after a refund.
    #[schema(value_type = String, example = "-20.00")]
    pub balance: String,
    /// Usable credit remaining after the refund.
    #[schema(value_type = String, example = "20.00")]
    pub available_credit: String,
}

#[derive(Deserialize, utoipa::IntoParams)]
// `offset` is gone from these logs: a client still sending it — or any other
// parameter the route does not declare — is rejected loudly instead of
// silently reading the first page.
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct ListAccountLogQuery {
    /// Maximum number of entries to return (default 50, clamped to 1..=200).
    pub limit: Option<i64>,
    /// The last entry the caller saw; omit for the first page.
    pub before_id: Option<Uuid>,
}

/// Window over a portfolio report (`/accounts/receivables`).
///
/// The totals and aging describe the whole matching report, search included;
/// only the `items` array is windowed (default 50, clamped to 1..=200).
#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListReportQuery {
    /// Maximum number of customers to return (default 50, clamped to 1..=200).
    pub limit: Option<i64>,
    /// Customers to skip from the first (default 0).
    pub offset: Option<i64>,
    /// Matches the customer name or their tax id, case-insensitively.
    pub search: Option<String>,
}

/// Window over the ledger entries of an account statement.
///
/// Entries are paginated by default (default 100, clamped to 1..=500);
/// `entries_total` still reports the whole ledger. `order` chooses the end the
/// window starts from, so a screen opens on the newest entry in one request.
#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListStatementQuery {
    /// Maximum number of entries to return (default 100, clamped to 1..=500).
    pub limit: Option<i64>,
    /// Entries to skip from the start of the chosen order (default 0).
    pub offset: Option<i64>,
    /// `oldest_first` (default) or `newest_first`.
    pub order: Option<StatementOrder>,
}

/// One ledger line in a customer's account statement, with the balance right
/// after it.
#[derive(Serialize, ToSchema)]
pub struct AccountStatementEntryResponse {
    pub id: Uuid,
    pub journal_entry_id: Uuid,
    pub seq: i64,
    pub kind: CustomerAccountEntryKind,
    /// Signed effect on the balance: positive grows debt, negative shrinks it.
    #[schema(value_type = String, example = "150.00")]
    pub amount: String,
    /// Customer's running balance immediately after this entry.
    #[schema(value_type = String, example = "150.00")]
    pub running_balance: String,
    pub sale_id: Option<Uuid>,
    /// Sequential document number of the originating sale, when applicable.
    pub sale_doc_number: Option<i64>,
    pub credit_note_id: Option<Uuid>,
    /// Debit note whose ledger entry produced this line, when applicable.
    pub debit_note_id: Option<Uuid>,
    /// Sequential human-readable document number of the debit note.
    pub debit_note_doc_number: Option<i64>,
    /// Sequential document number of the originating sale (`sale_charge`,
    /// `debit_note`, `price_credit`), credit note (`credit_note`,
    /// `return_refund`), operational payment (`receipt`, `credit_refund`),
    /// or reversed document (`reversal`); `null` for legacy baseline entries.
    pub doc_number: Option<i64>,
    /// Unified operational payment header id (`payments.id`) for cash-paired
    /// lines (`receipt`, `return_refund`, `credit_refund`) or reversals of
    /// cash-paired lines, when recorded.
    pub operational_payment_id: Option<Uuid>,
    /// Optional external payment reference recorded on the paired tender.
    pub reference_number: Option<String>,
    pub wallet_movement_id: Option<Uuid>,
    pub note: Option<String>,
    /// Whether this entry's journal entry has been reversed by a contra-entry.
    pub is_reversed: bool,
    /// Journal entry id offset by this contra-entry reversal, or `null` for
    /// original posting lines.
    pub reverses_entry_id: Option<Uuid>,
    /// Journal entry id of the contra-entry reversal, when this entry was
    /// reversed by one.
    pub reversal_entry_id: Option<Uuid>,
    /// Timestamp when the contra-entry reversal was posted.
    pub reversed_at: Option<DateTime<Utc>>,
    /// Reason recorded on the contra-entry reversal.
    pub reversal_reason: Option<String>,
    /// Public operator attribution for the user who recorded the entry.
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
}

/// One sale that still owes money on the customer's account.
#[derive(Serialize, ToSchema)]
pub struct OutstandingSaleResponse {
    pub sale_id: Uuid,
    /// Sequential human-readable document number of the sale.
    pub doc_number: Option<i64>,
    pub completed_at: DateTime<Utc>,
    /// Optional payment due date (`YYYY-MM-DD`).
    pub due_date: Option<NaiveDate>,
    #[schema(value_type = String, example = "200.00")]
    pub charged: String,
    #[schema(value_type = String, example = "20.00")]
    pub cancelled: String,
    #[schema(value_type = String, example = "80.00")]
    pub allocated: String,
    #[schema(value_type = String, example = "100.00")]
    pub outstanding: String,
}

/// One frozen product line item belonging to an unpaid sale.
#[derive(Serialize, ToSchema)]
pub struct UnpaidSaleItemResponse {
    pub id: Uuid,
    pub product_id: Uuid,
    pub product_name: String,
    pub product_sku: Option<String>,
    pub unit_code: String,
    #[schema(value_type = String, example = "2.5")]
    pub quantity: String,
    #[schema(value_type = String, example = "100.00")]
    pub unit_price: String,
    #[schema(value_type = String, example = "250.00")]
    pub subtotal: String,
}

/// One active price-update debit note applied to an unpaid sale.
#[derive(Serialize, ToSchema)]
pub struct UnpaidSaleDebitNoteResponse {
    pub id: Uuid,
    pub doc_number: i64,
    pub created_at: DateTime<Utc>,
    #[schema(value_type = String, example = "1.000000")]
    pub unpaid_ratio: String,
    #[schema(value_type = String, example = "40.00")]
    pub total: String,
    pub items: Vec<ReceiptPriceAdjustmentItemResponse>,
}

/// One unpaid sale with its amounts, frozen product line items, and active
/// debit notes.
#[derive(Serialize, ToSchema)]
pub struct UnpaidSaleDetailResponse {
    pub sale_id: Uuid,
    /// Sequential human-readable document number of the sale.
    pub doc_number: Option<i64>,
    pub completed_at: DateTime<Utc>,
    /// Optional payment due date (`YYYY-MM-DD`).
    pub due_date: Option<NaiveDate>,
    #[schema(value_type = String, example = "250.00")]
    pub charged: String,
    #[schema(value_type = String, example = "25.00")]
    pub cancelled: String,
    #[schema(value_type = String, example = "50.00")]
    pub allocated: String,
    #[schema(value_type = String, example = "175.00")]
    pub outstanding: String,
    pub items: Vec<UnpaidSaleItemResponse>,
    pub debit_notes: Vec<UnpaidSaleDebitNoteResponse>,
}

/// Summary of every unpaid sale for one customer, including product line items.
#[derive(Serialize, ToSchema)]
pub struct CustomerUnpaidSalesResponse {
    pub customer_id: Uuid,
    pub customer_name: String,
    pub customer_tax_id: Option<String>,
    /// Sum of what every unpaid sale still owes.
    #[schema(value_type = String, example = "325.00")]
    pub outstanding_total: String,
    /// Unpaid sales ordered oldest first.
    pub sales: Vec<UnpaidSaleDetailResponse>,
}

/// One product line in a pending unpaid-sale price-update preview.
#[derive(Serialize, ToSchema)]
pub struct PendingPriceUpdateItemResponse {
    pub sale_item_id: Uuid,
    pub product_id: Uuid,
    pub product_name: String,
    pub sku: Option<String>,
    pub unit_code: String,
    #[schema(value_type = String, example = "2")]
    pub net_quantity: String,
    #[schema(value_type = String, example = "100.00")]
    pub previous_unit_price: String,
    #[schema(value_type = String, example = "120.00")]
    pub new_unit_price: String,
    #[schema(value_type = String, example = "40.00")]
    pub delta_amount: String,
}

/// Live price-update preview for one open sale.
#[derive(Serialize, ToSchema)]
pub struct PendingPriceUpdateResponse {
    pub sale_id: Uuid,
    pub sale_doc_number: Option<i64>,
    #[schema(value_type = String, example = "200.00")]
    pub open_outstanding: String,
    #[schema(value_type = String, example = "1.000000")]
    pub unpaid_ratio: String,
    #[schema(value_type = String, example = "200.00")]
    pub baseline_basket_total: String,
    #[schema(value_type = String, example = "240.00")]
    pub new_basket_total: String,
    #[schema(value_type = String, example = "40.00")]
    pub delta_total: String,
    #[schema(value_type = String, example = "240.00")]
    pub updated_outstanding: String,
    pub items: Vec<PendingPriceUpdateItemResponse>,
}

/// Complete account statement for one customer: entries in the requested
/// order with a running balance, current position, and every sale with debt.
#[derive(Serialize, ToSchema)]
pub struct CustomerAccountResponse {
    pub customer_id: Uuid,
    /// Current signed balance. Positive: the customer owes. Negative: credit.
    #[schema(value_type = String, example = "100.00")]
    pub balance: String,
    /// Collected money not yet allocated to a sale or refunded.
    #[schema(value_type = String, example = "0.00")]
    pub available_credit: String,
    /// Sum of what every open sale still owes.
    #[schema(value_type = String, example = "100.00")]
    pub outstanding_total: String,
    /// Ledger entries in the requested order (`oldest_first` by default,
    /// `newest_first` for recent activity first), each carrying the running
    /// balance after it (default 100 per page, clamped to 1..=500).
    /// `entries_total` is the whole ledger either way.
    pub entries: Vec<AccountStatementEntryResponse>,
    /// Ledger entries in the whole statement, not just this page.
    pub entries_total: i64,
    /// Sales with `outstanding > 0`, oldest first.
    pub outstanding_sales: Vec<OutstandingSaleResponse>,
    /// Sum of live pending price-update deltas (`"0.00"` when disabled or none).
    #[schema(value_type = String, example = "40.00")]
    pub pending_price_update_total: String,
    /// Live per-sale pending price-update previews.
    pub pending_price_updates: Vec<PendingPriceUpdateResponse>,
}

/// One allocation inside the receipt write log.
#[derive(Serialize, ToSchema)]
pub struct ReceiptLogAllocationResponse {
    pub sale_id: Uuid,
    /// Sequential human-readable document number of the allocated sale.
    pub sale_doc_number: Option<i64>,
    /// Debit note whose charge line was allocated, when applicable.
    pub debit_note_id: Option<Uuid>,
    /// Sequential human-readable document number of that debit note.
    pub debit_note_doc_number: Option<i64>,
    #[schema(value_type = String, example = "50.00")]
    pub amount: String,
    pub created_at: DateTime<Utc>,
}

/// One frozen price-update line shown on a receipt's allocated debit note.
#[derive(Serialize, ToSchema)]
pub struct ReceiptPriceAdjustmentItemResponse {
    pub product_name: String,
    pub sku: Option<String>,
    pub unit_code: String,
    #[schema(value_type = String, example = "2")]
    pub net_quantity: String,
    #[schema(value_type = String, example = "100.00")]
    pub previous_unit_price: String,
    #[schema(value_type = String, example = "120.00")]
    pub new_unit_price: String,
    #[schema(value_type = String, example = "40.00")]
    pub delta_amount: String,
}

/// One debit note allocated by a receipt, with its frozen line breakdown.
#[derive(Serialize, ToSchema)]
pub struct ReceiptPriceAdjustmentResponse {
    pub id: Uuid,
    pub doc_number: i64,
    pub sale_id: Uuid,
    pub sale_doc_number: Option<i64>,
    #[schema(value_type = String, example = "1.000000")]
    pub unpaid_ratio: String,
    #[schema(value_type = String, example = "40.00")]
    pub total: String,
    pub items: Vec<ReceiptPriceAdjustmentItemResponse>,
}

/// One collection entry returned by `GET /customers/{id}/receipts`.
#[derive(Serialize, ToSchema)]
pub struct ReceiptLogResponse {
    pub receipt_id: Uuid,
    pub wallet_movement_id: Uuid,
    /// Unified operational payment header id (`payments.id`), or `null` for
    /// legacy baseline entries lacking a `payments` header.
    pub operational_payment_id: Option<Uuid>,
    /// Sequential human-readable payment document number (`payments.doc_number`),
    /// or `null` for legacy baseline entries.
    pub doc_number: Option<i64>,
    pub wallet_id: Uuid,
    pub payment_method_id: Option<Uuid>,
    /// Positive amount collected.
    #[schema(value_type = String, example = "150.00")]
    pub amount: String,
    /// Sum of allocations pointing at this receipt.
    #[schema(value_type = String, example = "100.00")]
    pub allocated_total: String,
    pub allocations: Vec<ReceiptLogAllocationResponse>,
    /// Optional external payment reference recorded on the tender.
    pub reference_number: Option<String>,
    pub note: Option<String>,
    /// Whether this receipt's journal entry has been reversed by a contra-entry.
    pub is_reversed: bool,
    /// Journal entry id of the contra-entry reversal, or `null` when active.
    pub reversal_entry_id: Option<Uuid>,
    /// Timestamp when the contra-entry reversal was posted, or `null` when active.
    pub reversed_at: Option<DateTime<Utc>>,
    /// Reason recorded on the contra-entry reversal, or `null` when active or omitted.
    pub reversal_reason: Option<String>,
    /// Public operator attribution for the user who recorded the entry.
    pub operator: Option<crate::auth::ActorRef>,
    pub created_at: DateTime<Utc>,
    /// Frozen price-adjustment breakdown of every debit note allocated by this
    /// receipt (detail endpoint; empty on list rows).
    pub price_adjustments: Vec<ReceiptPriceAdjustmentResponse>,
}

/// Open sale debt split into aging buckets from each sale's `completed_at`
/// date (`0-30`, `31-60`, `61-90`, `90+`). No due date in this delivery.
#[derive(Serialize, ToSchema)]
pub struct AgingBucketsResponse {
    #[schema(value_type = String, example = "100.00")]
    pub days_0_30: String,
    #[schema(value_type = String, example = "50.00")]
    pub days_31_60: String,
    #[schema(value_type = String, example = "0.00")]
    pub days_61_90: String,
    #[schema(value_type = String, example = "25.00")]
    pub days_90_plus: String,
}

/// One customer with an open account position (`balance != 0` or
/// `available_credit != 0`).
#[derive(Serialize, ToSchema)]
pub struct ReceivableCustomerResponse {
    pub customer_id: Uuid,
    pub customer_name: String,
    pub tax_id: Option<String>,
    pub is_active: bool,
    #[schema(value_type = String, example = "175.00")]
    pub balance: String,
    #[schema(value_type = String, example = "0.00")]
    pub available_credit: String,
    #[schema(value_type = String, example = "175.00")]
    pub outstanding_total: String,
    pub aging: AgingBucketsResponse,
}

/// Portfolio-wide receivables report across every customer with an open
/// account position.
#[derive(Serialize, ToSchema)]
pub struct ReceivablesResponse {
    #[schema(value_type = String, example = "175.00")]
    pub total_balance: String,
    #[schema(value_type = String, example = "0.00")]
    pub total_available_credit: String,
    #[schema(value_type = String, example = "175.00")]
    pub total_outstanding: String,
    pub aging: AgingBucketsResponse,
    /// Customers on this page.
    pub items: Vec<ReceivableCustomerResponse>,
    /// Customers matching the current search in the whole report, not just
    /// this page.
    pub items_total: i64,
}

// --- Handlers -----------------------------------------------------------

/// Collect money against a customer's account.
///
/// One request, one transaction: the money enters a wallet as a single
/// `account_payment` movement carrying the customer and the method, and the
/// customer's ledger records one receipt linked to it. The operator's
/// allocations are applied first, any remainder is allocated automatically
/// oldest-first across the open sales, and only the surplus after that
/// becomes the customer's usable credit. An optional idempotency key makes a
/// retry return the first receipt with `200` instead of collecting twice.
#[utoipa::path(
    post,
    operation_id = "customer_accounts_collect_receipt",
    path = "/api/v1/customers/{id}/receipts",
    tag = "customer_accounts",
    params(("id" = Uuid, Path, description = "Customer ID")),
    request_body = CollectReceiptRequest,
    responses(
        (status = 201, description = "Money collected: the wallet movement and the receipt are written together",
         body = ReceiptResponse),
        (status = 200, description = "Existing receipt returned for a repeated idempotency key; nothing was written",
         body = ReceiptResponse),
        (status = 400, description = "Malformed request body or oversized reference_number or note", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 403, description = "A non-owner attempted to waive pending price updates", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown customer, or an allocation names an unknown sale", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Busy customer account, a reused idempotency key, a disallowed waiver, or an expected price-adjustment total mismatch", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Unknown or inactive payment method, a non-positive, too precise or too large amount, or allocations beyond what the sales owe", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn collect_receipt(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<CollectReceiptRequest>,
) -> Result<(StatusCode, Json<ReceiptResponse>), AppError> {
    let allocations: Vec<(Uuid, Decimal)> = body
        .allocations
        .into_iter()
        .map(|allocation| (allocation.sale_id, allocation.amount))
        .collect();

    let expected_price_adjustment_total = match body
        .expected_price_adjustment_total
        .as_deref()
        .map(str::trim)
    {
        Some(raw) => Some(raw.parse::<Decimal>().map_err(|_| {
            AppError::Validation(
                "expected_price_adjustment_total must be a valid decimal".to_string(),
            )
        })?),
        None => None,
    };

    let collected = service::collect_with_options(
        &state.pool,
        id,
        service::CollectInput {
            payment_method_id: body.payment_method_id,
            amount: body.amount,
            allocations: &allocations,
            idempotency_key: body.idempotency_key.as_deref(),
            reference_number: body.reference_number.as_deref(),
            note: body.note.as_deref(),
            actor: user.id(),
        },
        service::CollectOptions {
            apply_price_updates: body.apply_price_updates,
            expected_price_adjustment_total,
            can_manage_settings: user.role().can_manage_settings(),
        },
    )
    .await?;

    // A replay did not collect anything, so answering 201 would make a client
    // count the same money twice; 200 says "this already happened".
    let status = if collected.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(to_response(collected))))
}

/// Hand collected credit back to a customer through a wallet movement.
///
/// One request, one transaction: an `account_payment_refund` outflow leaves
/// the method's wallet and a `credit_refund` entry moves the customer's
/// balance toward zero. Refused unless `amount <= available_credit` and
/// `balance + amount <= 0`. An optional idempotency key returns the first
/// refund with `200` instead of handing money back twice.
#[utoipa::path(
    post,
    operation_id = "customer_accounts_refund_credit",
    path = "/api/v1/customers/{id}/credit-refunds",
    tag = "customer_accounts",
    params(("id" = Uuid, Path, description = "Customer ID")),
    request_body = RefundCreditRequest,
    responses(
        (status = 201, description = "Credit refunded: the wallet movement and ledger entry are written together",
         body = CreditRefundResponse),
        (status = 200, description = "Existing credit refund returned for a repeated idempotency key; nothing was written",
         body = CreditRefundResponse),
        (status = 400, description = "Malformed request body or oversized reference_number or note", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown customer", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 409, description = "Busy customer account, or a reused idempotency key (different payload or another entry kind)", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 422, description = "Unknown or inactive payment method, blank note, invalid amount, or amount exceeding available credit", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn refund_credit(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(body): AppJson<RefundCreditRequest>,
) -> Result<(StatusCode, Json<CreditRefundResponse>), AppError> {
    let refunded = service::refund_credit(
        &state.pool,
        id,
        service::RefundCreditInput {
            payment_method_id: body.payment_method_id,
            amount: body.amount,
            note: &body.note,
            idempotency_key: body.idempotency_key.as_deref(),
            reference_number: body.reference_number.as_deref(),
            actor: user.id(),
        },
    )
    .await?;

    let status = if refunded.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(to_refund_response(refunded))))
}

/// Customer account statement.
///
/// Returns ledger entries with their running balance, the customer's current
/// balance and unapplied credit (`U`), and every sale that still owes money —
/// all read from one consistent snapshot. `order` picks the end the page
/// starts from (`oldest_first` by default, `newest_first` for the other
/// end). Entries are bounded with `limit` (default 100, clamped to 1..=500)
/// and `offset` (default 0), while `entries_total` always reports the whole
/// ledger.
#[utoipa::path(
    get,
    operation_id = "customer_accounts_get_account_statement",
    path = "/api/v1/customers/{id}/account",
    tag = "customer_accounts",
    params(
        ("id" = Uuid, Path, description = "Customer ID"),
        ListStatementQuery,
    ),
    responses(
        (status = 200, description = "Account statement", body = CustomerAccountResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown customer", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_account_statement(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<ListStatementQuery>,
) -> Result<Json<CustomerAccountResponse>, AppError> {
    let limit = query
        .limit
        .unwrap_or(crate::accounts::STATEMENT_DEFAULT_LIMIT)
        .clamp(1, crate::accounts::STATEMENT_MAX_LIMIT);
    let offset = query.offset.unwrap_or(0).max(0);

    let order = query.order.unwrap_or_default();
    let statement = service::account_statement(&state.pool, id, order, limit, offset).await?;
    Ok(Json(to_account_response(statement)))
}

/// Collection write log for one customer, newest first.
///
/// Accepts `limit` (default 50, clamped to 1..=200) and `before_id`, the id
/// of the last entry the caller saw, to page through the log by cursor.
#[utoipa::path(
    get,
    operation_id = "customer_accounts_list_receipts",
    path = "/api/v1/customers/{id}/receipts",
    tag = "customer_accounts",
    params(
        ("id" = Uuid, Path, description = "Customer ID"),
        ListAccountLogQuery,
    ),
    responses(
        (status = 200, description = "Receipts recorded for this customer", body = [ReceiptLogResponse]),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown customer", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_receipts(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<ListAccountLogQuery>,
) -> Result<Json<Vec<ReceiptLogResponse>>, AppError> {
    let limit = query
        .limit
        .unwrap_or(crate::accounts::LIST_DEFAULT_LIMIT)
        .clamp(1, crate::accounts::LIST_MAX_LIMIT);
    let receipts = service::list_receipts(&state.pool, id, limit, query.before_id).await?;
    Ok(Json(receipts.into_iter().map(to_receipt_log).collect()))
}

/// One collection by id, so a document older than the bounded log still opens
/// with its wallet, method, allocations and positive amount.
#[utoipa::path(
    get,
    operation_id = "customer_accounts_get_receipt",
    path = "/api/v1/customers/{id}/receipts/{receipt_id}",
    tag = "customer_accounts",
    params(
        ("id" = Uuid, Path, description = "Customer ID"),
        ("receipt_id" = Uuid, Path, description = "Ledger entry id of the receipt"),
    ),
    responses(
        (status = 200, description = "The collection with wallet, method and allocations", body = ReceiptLogResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown customer or receipt", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_receipt(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath((id, receipt_id)): AppPath<(Uuid, Uuid)>,
) -> Result<Json<ReceiptLogResponse>, AppError> {
    let Some(receipt) = service::get_receipt_detail(&state.pool, id, receipt_id).await? else {
        return Err(AppError::NotFound);
    };
    Ok(Json(to_receipt_detail_response(receipt)))
}

/// Render one customer receipt as an A4 document or an 80mm thermal ticket.
#[utoipa::path(
    get,
    operation_id = "customer_accounts_get_receipt_pdf",
    path = "/api/v1/customers/{id}/receipts/{receipt_id}/pdf",
    tag = "customer_accounts",
    params(
        ("id" = Uuid, Path, description = "Customer ID"),
        ("receipt_id" = Uuid, Path, description = "Ledger entry id of the receipt"),
        crate::pdf::PdfQuery,
    ),
    responses(
        (status = 200, description = "Customer receipt PDF", content_type = "application/pdf"),
        (status = 400, description = "Invalid query parameter", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown customer or receipt", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_receipt_pdf(
    State(state): State<AppState>,
    user: AuthUser,
    AppPath((id, receipt_id)): AppPath<(Uuid, Uuid)>,
    AppQuery(query): AppQuery<crate::pdf::PdfQuery>,
) -> Result<axum::response::Response, AppError> {
    let Some(detail) = service::get_receipt_detail(&state.pool, id, receipt_id).await? else {
        return Err(AppError::NotFound);
    };
    let receipt = &detail.receipt;
    let customer = crate::customers::service::get_customer(&state.pool, id).await?;
    let tenders = match receipt.operational_payment_id {
        Some(payment_id) => {
            crate::payments::service::get_operational_payment(
                &state.pool,
                payment_id,
                user.role().can_manage_payroll(),
            )
            .await?
            .tenders
        }
        None => Vec::new(),
    };

    let context = crate::pdf::resolve_pdf_context(&state.pool, query.lang).await?;
    let bytes = crate::pdf::treasury::render_customer_receipt_pdf(
        &detail,
        &customer,
        &tenders,
        &context,
        query.format(),
        Utc::now(),
    )
    .await
    .map_err(|err| {
        tracing::error!(error = %err, receipt_id = %receipt_id, "failed to render receipt PDF");
        AppError::Internal("failed to render receipt PDF".to_string())
    })?;

    let filename = receipt
        .doc_number
        .map(|number| {
            crate::pdf::format_doc_number(
                crate::pdf::DocNumberKind::Payment,
                number,
                context.locale,
            )
        })
        .unwrap_or_else(|| format!("receipt-{}", receipt.entry_id));
    Ok(crate::pdf::pdf_response(
        bytes,
        &filename,
        query.disposition(),
    ))
}

/// Customer's unpaid sales with each sale's frozen product line items and active debit notes.
#[utoipa::path(
    get,
    operation_id = "customer_accounts_get_unpaid_sales",
    path = "/api/v1/customers/{id}/unpaid-sales",
    tag = "customer_accounts",
    params(
        ("id" = Uuid, Path, description = "Customer ID"),
    ),
    responses(
        (status = 200, description = "Customer unpaid sales with product line items and active debit notes", body = CustomerUnpaidSalesResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown customer", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_unpaid_sales(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<CustomerUnpaidSalesResponse>, AppError> {
    let summary = service::get_unpaid_sales_summary(&state.pool, id).await?;
    Ok(Json(to_unpaid_sales_response(summary)))
}

/// Render a customer's unpaid sales summary with product detail as A4 or 80mm PDF.
#[utoipa::path(
    get,
    operation_id = "customer_accounts_get_unpaid_sales_pdf",
    path = "/api/v1/customers/{id}/unpaid-sales/pdf",
    tag = "customer_accounts",
    params(
        ("id" = Uuid, Path, description = "Customer ID"),
        crate::pdf::PdfQuery,
    ),
    responses(
        (status = 200, description = "Customer unpaid sales summary PDF", content_type = "application/pdf"),
        (status = 400, description = "Invalid query parameter", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
        (status = 404, description = "Unknown customer", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn get_unpaid_sales_pdf(
    State(state): State<AppState>,
    _user: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppQuery(query): AppQuery<crate::pdf::PdfQuery>,
) -> Result<axum::response::Response, AppError> {
    let summary = service::get_unpaid_sales_summary(&state.pool, id).await?;
    let context = crate::pdf::resolve_pdf_context(&state.pool, query.lang).await?;
    let bytes = crate::pdf::unpaid_sales::render_unpaid_sales_pdf(
        &summary,
        &context,
        query.format(),
        Utc::now(),
    )
    .await
    .map_err(|err| {
        tracing::error!(error = %err, customer_id = %id, "failed to render unpaid sales PDF");
        AppError::Internal("failed to render unpaid sales PDF".to_string())
    })?;

    let prefix = match context.locale {
        crate::settings::model::AppLocale::En => "unpaid-sales",
        crate::settings::model::AppLocale::Es => "ventas-impagas",
    };
    let filename = format!("{prefix}-{}", summary.customer_name);
    Ok(crate::pdf::pdf_response(
        bytes,
        &filename,
        query.disposition(),
    ))
}

/// Accounts receivable report across customers with an open position.
///
/// Lists customers whose `balance != 0` or `available_credit != 0`, ordered by
/// highest balance first, with open-sale aging buckets computed from each
/// sale's completion date (`0-30`, `31-60`, `61-90`, `90+`). `search` matches
/// the customer name or tax id server-side. `items` is bounded with `limit`
/// (default 50, clamped to 1..=200) and `offset` (default 0), while totals,
/// aging, and `items_total` always describe the whole matching report.
#[utoipa::path(
    get,
    operation_id = "customer_accounts_list_receivables",
    path = "/api/v1/accounts/receivables",
    tag = "customer_accounts",
    params(ListReportQuery),
    responses(
        (status = 200, description = "Open customer positions and aging buckets", body = ReceivablesResponse),
        (status = 401, description = "No session", body = crate::openapi::Problem,
         content_type = "application/problem+json"),
    )
)]
async fn list_receivables(
    State(state): State<AppState>,
    _user: AuthUser,
    AppQuery(query): AppQuery<ListReportQuery>,
) -> Result<Json<ReceivablesResponse>, AppError> {
    let limit = query
        .limit
        .unwrap_or(crate::accounts::LIST_DEFAULT_LIMIT)
        .clamp(1, crate::accounts::LIST_MAX_LIMIT);
    let offset = query.offset.unwrap_or(0).max(0);

    let summary = service::receivables(&state.pool, query.search.as_deref(), limit, offset).await?;
    Ok(Json(to_receivables_response(summary)))
}

// --- Conversions --------------------------------------------------------

use crate::money::format_money;

fn to_response(collected: CollectedReceipt) -> ReceiptResponse {
    ReceiptResponse {
        receipt_id: collected.entry_id,
        wallet_movement_id: collected.wallet_movement_id,
        operational_payment_id: collected.operational_payment_id,
        doc_number: collected.doc_number,
        reference_number: collected.reference_number,
        balance: format_money(collected.balance),
        available_credit: format_money(collected.available_credit),
        allocations: collected
            .allocations
            .into_iter()
            .map(|(sale_id, outstanding)| ReceiptAllocationResponse {
                sale_id,
                outstanding: format_money(outstanding),
            })
            .collect(),
        emitted_debit_notes: collected
            .emitted_debit_notes
            .into_iter()
            .map(|detail| EmittedDebitNoteResponse {
                id: detail.note.id,
                doc_number: detail.note.doc_number,
                sale_id: detail.note.sale_id,
                sale_doc_number: detail.note.sale_doc_number,
                total: format_money(detail.note.total),
            })
            .collect(),
    }
}

fn to_refund_response(refunded: RefundedCredit) -> CreditRefundResponse {
    CreditRefundResponse {
        refund_id: refunded.entry_id,
        wallet_movement_id: refunded.wallet_movement_id,
        operational_payment_id: refunded.operational_payment_id,
        doc_number: refunded.doc_number,
        reference_number: refunded.reference_number,
        balance: format_money(refunded.balance),
        available_credit: format_money(refunded.available_credit),
    }
}

fn to_statement_entry(item: AccountStatementEntry) -> AccountStatementEntryResponse {
    AccountStatementEntryResponse {
        id: item.entry.id,
        journal_entry_id: item.entry.journal_entry_id,
        seq: item.entry.seq,
        kind: item.entry.kind,
        amount: format_money(item.entry.amount),
        running_balance: format_money(item.running_balance),
        sale_id: item.entry.sale_id,
        sale_doc_number: item.entry.sale_doc_number,
        credit_note_id: item.entry.credit_note_id,
        debit_note_id: item.entry.debit_note_id,
        debit_note_doc_number: item.entry.debit_note_doc_number,
        doc_number: item.entry.doc_number,
        operational_payment_id: item.entry.operational_payment_id,
        reference_number: item.entry.reference_number,
        wallet_movement_id: item.entry.wallet_movement_id,
        note: item.entry.note,
        is_reversed: item.entry.is_reversed,
        reverses_entry_id: item.entry.reverses_entry_id,
        reversal_entry_id: item.entry.reversal_entry_id,
        reversed_at: item.entry.reversed_at,
        reversal_reason: item.entry.reversal_reason,
        operator: item.entry.operator,
        created_at: item.entry.created_at,
    }
}

fn to_outstanding_sale(sale: SaleOutstanding) -> OutstandingSaleResponse {
    OutstandingSaleResponse {
        sale_id: sale.sale_id,
        doc_number: sale.doc_number,
        completed_at: sale.completed_at,
        due_date: sale.due_date,
        charged: format_money(sale.charged),
        cancelled: format_money(sale.cancelled),
        allocated: format_money(sale.allocated),
        outstanding: format_money(sale.outstanding),
    }
}

fn format_ratio(value: Decimal) -> String {
    format!("{:.6}", value.round_dp(6))
}

fn to_pending_item_response(
    item: crate::debit_notes::pricing::SalePriceUpdateItem,
) -> PendingPriceUpdateItemResponse {
    PendingPriceUpdateItemResponse {
        sale_item_id: item.sale_item_id,
        product_id: item.product_id,
        product_name: item.product_name,
        sku: item.sku,
        unit_code: item.unit_code,
        net_quantity: crate::money::format_quantity(item.net_quantity),
        previous_unit_price: format_money(item.previous_unit_price),
        new_unit_price: format_money(item.new_unit_price),
        delta_amount: format_money(item.delta_amount),
    }
}

fn to_pending_price_update_response(
    sale: crate::debit_notes::pricing::SalePriceUpdatePreview,
) -> PendingPriceUpdateResponse {
    let updated_outstanding = sale
        .open_outstanding
        .checked_add(sale.total_delta)
        .unwrap_or(sale.total_delta);
    PendingPriceUpdateResponse {
        sale_id: sale.sale_id,
        sale_doc_number: sale.doc_number,
        open_outstanding: format_money(sale.open_outstanding),
        unpaid_ratio: format_ratio(sale.unpaid_ratio),
        baseline_basket_total: format_money(sale.baseline_basket_total),
        new_basket_total: format_money(sale.new_basket_total),
        delta_total: format_money(sale.total_delta),
        updated_outstanding: format_money(updated_outstanding),
        items: sale
            .items
            .into_iter()
            .map(to_pending_item_response)
            .collect(),
    }
}

fn to_unpaid_sale_item(item: UnpaidSaleItem) -> UnpaidSaleItemResponse {
    let subtotal = item.subtotal();
    UnpaidSaleItemResponse {
        id: item.id,
        product_id: item.product_id,
        product_name: item.product_name,
        product_sku: item.product_sku,
        unit_code: item.unit_code,
        quantity: crate::money::format_quantity(item.quantity),
        unit_price: format_money(item.unit_price),
        subtotal: format_money(subtotal),
    }
}

fn to_unpaid_sale_debit_note(note: UnpaidSaleDebitNote) -> UnpaidSaleDebitNoteResponse {
    UnpaidSaleDebitNoteResponse {
        id: note.id,
        doc_number: note.doc_number,
        created_at: note.created_at,
        unpaid_ratio: format_ratio(note.unpaid_ratio),
        total: format_money(note.total),
        items: note
            .items
            .into_iter()
            .map(|item| ReceiptPriceAdjustmentItemResponse {
                product_name: item.product_name,
                sku: item.sku,
                unit_code: item.unit_code,
                net_quantity: crate::money::format_quantity(item.net_quantity),
                previous_unit_price: format_money(item.previous_unit_price),
                new_unit_price: format_money(item.new_unit_price),
                delta_amount: format_money(item.delta_amount),
            })
            .collect(),
    }
}

fn to_unpaid_sale_detail(sale: UnpaidSaleDetail) -> UnpaidSaleDetailResponse {
    UnpaidSaleDetailResponse {
        sale_id: sale.sale_id,
        doc_number: sale.doc_number,
        completed_at: sale.completed_at,
        due_date: sale.due_date,
        charged: format_money(sale.charged),
        cancelled: format_money(sale.cancelled),
        allocated: format_money(sale.allocated),
        outstanding: format_money(sale.outstanding),
        items: sale.items.into_iter().map(to_unpaid_sale_item).collect(),
        debit_notes: sale
            .debit_notes
            .into_iter()
            .map(to_unpaid_sale_debit_note)
            .collect(),
    }
}

fn to_unpaid_sales_response(summary: CustomerUnpaidSalesSummary) -> CustomerUnpaidSalesResponse {
    CustomerUnpaidSalesResponse {
        customer_id: summary.customer_id,
        customer_name: summary.customer_name,
        customer_tax_id: summary.customer_tax_id,
        outstanding_total: format_money(summary.outstanding_total),
        sales: summary
            .sales
            .into_iter()
            .map(to_unpaid_sale_detail)
            .collect(),
    }
}

fn to_account_response(statement: AccountStatement) -> CustomerAccountResponse {
    CustomerAccountResponse {
        customer_id: statement.customer_id,
        balance: format_money(statement.position.balance),
        available_credit: format_money(statement.position.available_credit),
        outstanding_total: format_money(statement.position.outstanding_total),
        entries: statement
            .entries
            .into_iter()
            .map(to_statement_entry)
            .collect(),
        entries_total: statement.entries_total,
        outstanding_sales: statement
            .outstanding_sales
            .into_iter()
            .map(to_outstanding_sale)
            .collect(),
        pending_price_update_total: format_money(statement.pending_price_update_total),
        pending_price_updates: statement
            .pending_price_updates
            .into_iter()
            .map(to_pending_price_update_response)
            .collect(),
    }
}

fn to_receipt_log(item: ReceiptLogItem) -> ReceiptLogResponse {
    ReceiptLogResponse {
        receipt_id: item.entry_id,
        wallet_movement_id: item.wallet_movement_id,
        operational_payment_id: item.operational_payment_id,
        doc_number: item.doc_number,
        wallet_id: item.wallet_id,
        payment_method_id: item.payment_method_id,
        amount: format_money(item.amount),
        allocated_total: format_money(item.allocated_total),
        allocations: item
            .allocations
            .into_iter()
            .map(|alloc| ReceiptLogAllocationResponse {
                sale_id: alloc.sale_id,
                sale_doc_number: alloc.sale_doc_number,
                debit_note_id: None,
                debit_note_doc_number: None,
                amount: format_money(alloc.amount),
                created_at: alloc.created_at,
            })
            .collect(),
        reference_number: item.reference_number,
        note: item.note,
        is_reversed: item.is_reversed,
        reversal_entry_id: item.reversal_entry_id,
        reversed_at: item.reversed_at,
        reversal_reason: item.reversal_reason,
        operator: item.operator,
        created_at: item.created_at,
        price_adjustments: Vec::new(),
    }
}

fn to_receipt_detail_response(detail: ReceiptDetail) -> ReceiptLogResponse {
    let ReceiptDetail {
        receipt,
        allocations,
        price_adjustments,
    } = detail;
    ReceiptLogResponse {
        receipt_id: receipt.entry_id,
        wallet_movement_id: receipt.wallet_movement_id,
        operational_payment_id: receipt.operational_payment_id,
        doc_number: receipt.doc_number,
        wallet_id: receipt.wallet_id,
        payment_method_id: receipt.payment_method_id,
        amount: format_money(receipt.amount),
        allocated_total: format_money(receipt.allocated_total),
        allocations: allocations
            .into_iter()
            .map(|alloc| ReceiptLogAllocationResponse {
                sale_id: alloc.sale_id,
                sale_doc_number: alloc.sale_doc_number,
                debit_note_id: alloc.debit_note_id,
                debit_note_doc_number: alloc.debit_note_doc_number,
                amount: format_money(alloc.amount),
                created_at: alloc.created_at,
            })
            .collect(),
        reference_number: receipt.reference_number,
        note: receipt.note,
        is_reversed: receipt.is_reversed,
        reversal_entry_id: receipt.reversal_entry_id,
        reversed_at: receipt.reversed_at,
        reversal_reason: receipt.reversal_reason,
        operator: receipt.operator,
        created_at: receipt.created_at,
        price_adjustments: price_adjustments
            .into_iter()
            .map(|adjustment| ReceiptPriceAdjustmentResponse {
                id: adjustment.id,
                doc_number: adjustment.doc_number,
                sale_id: adjustment.sale_id,
                sale_doc_number: adjustment.sale_doc_number,
                unpaid_ratio: format_ratio(adjustment.unpaid_ratio),
                total: format_money(adjustment.total),
                items: adjustment
                    .items
                    .into_iter()
                    .map(|item| ReceiptPriceAdjustmentItemResponse {
                        product_name: item.product_name,
                        sku: item.sku,
                        unit_code: item.unit_code,
                        net_quantity: crate::money::format_quantity(item.net_quantity),
                        previous_unit_price: format_money(item.previous_unit_price),
                        new_unit_price: format_money(item.new_unit_price),
                        delta_amount: format_money(item.delta_amount),
                    })
                    .collect(),
            })
            .collect(),
    }
}

fn to_aging_response(aging: AgingBuckets) -> AgingBucketsResponse {
    AgingBucketsResponse {
        days_0_30: format_money(aging.days_0_30),
        days_31_60: format_money(aging.days_31_60),
        days_61_90: format_money(aging.days_61_90),
        days_90_plus: format_money(aging.days_90_plus),
    }
}

fn to_receivable_customer(item: ReceivableCustomer) -> ReceivableCustomerResponse {
    ReceivableCustomerResponse {
        customer_id: item.customer_id,
        customer_name: item.customer_name,
        tax_id: item.tax_id,
        is_active: item.is_active,
        balance: format_money(item.balance),
        available_credit: format_money(item.available_credit),
        outstanding_total: format_money(item.outstanding_total),
        aging: to_aging_response(item.aging),
    }
}

fn to_receivables_response(summary: ReceivablesSummary) -> ReceivablesResponse {
    ReceivablesResponse {
        total_balance: format_money(summary.total_balance),
        total_available_credit: format_money(summary.total_available_credit),
        total_outstanding: format_money(summary.total_outstanding),
        aging: to_aging_response(summary.aging),
        items: summary
            .items
            .into_iter()
            .map(to_receivable_customer)
            .collect(),
        items_total: summary.items_total,
    }
}

// --- Errors -------------------------------------------------------------

impl From<ReceiptsError> for AppError {
    fn from(err: ReceiptsError) -> Self {
        match err {
            ReceiptsError::CustomerNotFound | ReceiptsError::SaleNotFound => AppError::NotFound,
            // The busy answer mirrors sale completion's: the account is
            // serialized on purpose, and "retry" is the action.
            ReceiptsError::CustomerBusy
            | ReceiptsError::AlreadyRecorded
            | ReceiptsError::IdempotencyConflict => AppError::Conflict(err.to_string()),
            ReceiptsError::InvalidPaymentText(_) => AppError::BadRequest(err.to_string()),
            ReceiptsError::MethodUnavailable
            | ReceiptsError::AmountTooLarge { .. }
            | ReceiptsError::RefundNoteRequired
            | ReceiptsError::IdempotencyKeyMissing
            | ReceiptsError::IdempotencyKeyTooLong
            | ReceiptsError::Validation(_) => AppError::Validation(err.to_string()),
            ReceiptsError::Forbidden => AppError::Forbidden,
            ReceiptsError::WaiveNotAllowed | ReceiptsError::PriceAdjustmentMismatch { .. } => {
                AppError::Conflict(err.to_string())
            }
            ReceiptsError::Internal(repo) => AppError::Internal(repo.to_string()),
            ReceiptsError::InternalText(message) => AppError::Internal(message),
        }
    }
}
