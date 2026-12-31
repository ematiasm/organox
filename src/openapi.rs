//! OpenAPI 3.1 specification generated from code.
//!
//! # Why it exists
//!
//! The frontend consumes TypeScript types **generated** from this spec, not
//! handwritten. If the backend changes a field, `schema.d.ts` changes and
//! `svelte-check` fails. Without this, the contract lives in the head of the
//! person who wrote the handler.
//!
//! # The rule the spec must respect
//!
//! Decimals are **strings** in both directions:
//!
//! - **Output**: `price`, `cost`, `markup_percent`, `last_purchase_unit_cost`,
//!   `stock`, `min_stock`, `max_stock`, `quantity`, `unit_cost` are `String` in DTOs. An
//!   `f64` in JSON loses monetary precision.
//! - **Input**: the server *also* accepts numbers (`rust_decimal` deserializes
//!   them), but the spec documents **only strings** because that is the
//!   contract the frontend must use. Accepting numbers is parsing tolerance,
//!   not part of the contract.
//!   See `tests/catalog.rs::decimal_inputs_accept_both_string_and_number`.
//!
//! # Errors
//!
//! All error responses use `application/problem+json` (RFC 7807) with the
//! [`Problem`] schema. `429` adds the `Retry-After` header.

use utoipa::OpenApi;

/// RFC 7807 error body. Same shape for every status code.
#[derive(utoipa::ToSchema)]
#[allow(dead_code)]
pub struct Problem {
    /// URI identifying the problem type. Currently always `about:blank`.
    #[schema(example = "about:blank")]
    pub r#type: String,
    /// Human-readable, stable summary of the problem.
    #[schema(example = "Unauthorized")]
    pub title: String,
    /// HTTP status, repeated in the body for clients that do not read headers.
    #[schema(example = 401)]
    pub status: u16,
    /// Actionable explanation for the user.
    #[schema(example = "Invalid credentials or expired session.")]
    pub detail: String,
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "organox",
        version = env!("CARGO_PKG_VERSION"),
        description = "Business administration for a small or medium enterprise (stock and supplies). \
                       Single-tenant.\n\n\
                       **Authentication**: except `POST /api/v1/auth/login`, \
                       `GET /api/v1/setup/status`, and `POST /api/v1/setup`, every route \
                       requires the `session` cookie (HttpOnly, SameSite=Strict). \
                       Without it, routes return `401`.\n\n\
                       **Errors**: all error responses use \
                       `application/problem+json` (RFC 7807). A `429` also includes \
                       the `Retry-After` header in seconds.\n\n\
                       **Decimals**: always transmitted as **strings** (`\"1500.50\"`, \
                       `\"12.5\"`), never numbers, to avoid losing precision."
    ),
    paths(
        crate::auth::handlers::setup_status,
        crate::auth::handlers::setup,
        crate::auth::handlers::login,
        crate::auth::handlers::logout,
        crate::auth::handlers::me,
        crate::auth::handlers::list_users,
        crate::auth::handlers::create_user,
        crate::auth::handlers::update_user,
        crate::auth::handlers::change_password,
        crate::auth::handlers::reset_password,
        crate::settings::handlers::get_settings,
        crate::settings::handlers::update_settings,
        crate::business_profile::handlers::get_business_profile,
        crate::business_profile::handlers::update_business_profile,
        crate::business_profile::handlers::get_business_logo,
        crate::business_profile::handlers::upload_business_logo,
        crate::business_profile::handlers::delete_business_logo,
        crate::catalog::handlers::list_products,
        crate::catalog::handlers::search_products,
        crate::catalog::handlers::bulk_update_pricing,
        crate::catalog::handlers::create_product,
        crate::catalog::handlers::get_product,
        crate::catalog::handlers::update_product,
        crate::catalog::handlers::deactivate_product,
        crate::catalog::handlers::list_movements,
        crate::catalog::handlers::record_movement,
        crate::catalog::handlers::list_product_supplier_costs,
        crate::catalog::handlers::set_product_supplier_cost_preferred,
        crate::catalog::handlers::list_product_groups,
        crate::catalog::handlers::create_product_group,
        crate::catalog::handlers::get_product_group,
        crate::catalog::handlers::update_product_group,
        crate::catalog::handlers::deactivate_product_group,
        crate::catalog::handlers::list_categories,
        crate::catalog::handlers::create_category,
        crate::catalog::handlers::get_category,
        crate::catalog::handlers::update_category,
        crate::catalog::handlers::deactivate_category,
        crate::expenses::handlers::list_expense_categories,
        crate::expenses::handlers::create_expense_category,
        crate::expenses::handlers::update_expense_category,
        crate::expenses::handlers::create_expense,
        crate::expenses::handlers::list_expenses,
        crate::expenses::handlers::get_expense,
        crate::expenses::handlers::get_expense_pdf,
        crate::expenses::handlers::update_expense,
        crate::expenses::handlers::get_expenses_summary,
        crate::expenses::handlers::pay_expense,
        crate::expenses::handlers::void_expense,
        crate::catalog::handlers::list_product_units,
        crate::catalog::handlers::create_product_unit,
        crate::catalog::handlers::get_product_unit,
        crate::catalog::handlers::update_product_unit,
        crate::catalog::handlers::deactivate_product_unit,
        crate::customers::handlers::list_customers,
        crate::customers::handlers::create_customer,
        crate::customers::handlers::get_customer,
        crate::customers::handlers::update_customer,
        crate::customers::handlers::deactivate_customer,
        crate::customer_accounts::handlers::get_account_statement,
        crate::customer_accounts::handlers::get_unpaid_sales,
        crate::customer_accounts::handlers::get_unpaid_sales_pdf,
        crate::customer_accounts::handlers::list_receipts,
        crate::customer_accounts::handlers::get_receipt,
        crate::customer_accounts::handlers::get_receipt_pdf,
        crate::customer_accounts::handlers::collect_receipt,
        crate::customer_accounts::handlers::refund_credit,
        crate::customer_accounts::handlers::list_receivables,
        crate::debit_notes::handlers::get_customer_price_update_preview,
        crate::debit_notes::handlers::emit_customer_debit_notes,
        crate::debit_notes::handlers::get_debit_note,
        crate::debit_notes::handlers::get_debit_note_pdf,
        crate::debit_notes::handlers::reverse_debit_note,
        crate::debit_notes::handlers::get_batch_price_update_preview,
        crate::debit_notes::handlers::apply_batch_price_updates,
        crate::sales::handlers::open_draft,
        crate::sales::handlers::get_sale,
        crate::sales::handlers::get_sale_pdf,
        crate::purchases::handlers::get_purchase_pdf,
        crate::purchase_orders::handlers::get_purchase_order_pdf,
        crate::credit_notes::handlers::get_credit_note_pdf,
        crate::purchase_returns::handlers::get_purchase_return_pdf,
        crate::sales::handlers::add_item,
        crate::sales::handlers::set_quantity,
        crate::sales::handlers::remove_item,
        crate::sales::handlers::complete_sale,
        crate::sales::handlers::cancel_sale,
        crate::sales::handlers::set_sale_customer,
        crate::sales::handlers::set_sale_due_date,
        crate::sales::handlers::list_sales,
        crate::credit_notes::handlers::create_credit_note,
        crate::credit_notes::handlers::sale_credit_notes,
        crate::credit_notes::handlers::reverse_credit_note,
        crate::payments::handlers::list_payments,
        crate::payments::handlers::get_payment,
        crate::payments::handlers::get_payment_pdf,
        crate::payments::handlers::reverse_payment,
        crate::payments::handlers::list_wallets,
        crate::payments::handlers::create_wallet,
        crate::payments::handlers::get_wallet,
        crate::payments::handlers::update_wallet,
        crate::payments::handlers::list_wallet_movements,
        crate::payments::handlers::record_manual_movement,
        crate::payments::handlers::list_payment_methods,
        crate::payments::handlers::create_payment_method,
        crate::payments::handlers::update_payment_method,
        crate::payroll::handlers::list_profiles,
        crate::payroll::handlers::create_profile,
        crate::payroll::handlers::get_profile,
        crate::payroll::handlers::update_profile,
        crate::payroll::handlers::get_profile_ledger,
        crate::payroll::handlers::list_settlements,
        crate::payroll::handlers::create_settlement,
        crate::payroll::handlers::get_settlement,
        crate::payroll::handlers::get_settlement_pdf,
        crate::payroll::handlers::update_settlement,
        crate::payroll::handlers::record_profile_payment,
        crate::payroll::handlers::record_settlement_payment,
        crate::payroll::handlers::void_settlement,
        crate::suppliers::handlers::list_suppliers,
        crate::suppliers::handlers::create_supplier,
        crate::suppliers::handlers::get_supplier,
        crate::suppliers::handlers::update_supplier,
        crate::suppliers::handlers::deactivate_supplier,
        crate::suppliers::handlers::list_product_costs,
        crate::supplier_accounts::handlers::get_account_statement,
        crate::supplier_accounts::handlers::list_payments,
        crate::supplier_accounts::handlers::get_payment,
        crate::supplier_accounts::handlers::get_payment_pdf,
        crate::supplier_accounts::handlers::record_payment,
        crate::supplier_accounts::handlers::refund_credit,
        crate::supplier_accounts::handlers::list_payables,
        crate::purchases::handlers::open_draft,
        crate::purchases::handlers::list_purchases,
        crate::purchases::handlers::get_purchase,
        crate::purchases::handlers::set_purchase_supplier,
        crate::purchases::handlers::set_purchase_date,
        crate::purchases::handlers::set_purchase_due_date,
        crate::purchases::handlers::set_purchase_external_reference,
        crate::purchases::handlers::add_item,
        crate::purchases::handlers::set_item,
        crate::purchases::handlers::remove_item,
        crate::purchases::handlers::complete_purchase,
        crate::purchases::handlers::cancel_purchase,
        crate::purchase_returns::handlers::create_purchase_return,
        crate::purchase_returns::handlers::purchase_returns,
        crate::purchase_returns::handlers::reverse_purchase_return,
        crate::stock_adjustments::handlers::create_stock_adjustment,
        crate::stock_adjustments::handlers::list_stock_adjustments,
        crate::stock_adjustments::handlers::get_stock_adjustment,
        crate::stock_adjustments::handlers::reverse_stock_adjustment,
        crate::purchase_orders::handlers::generation_preview,
        crate::purchase_orders::handlers::create_purchase_orders,
        crate::purchase_orders::handlers::list_purchase_orders,
        crate::purchase_orders::handlers::get_purchase_order,
        crate::purchase_orders::handlers::update_purchase_order_note,
        crate::purchase_orders::handlers::add_purchase_order_item,
        crate::purchase_orders::handlers::update_purchase_order_item,
        crate::purchase_orders::handlers::remove_purchase_order_item,
        crate::purchase_orders::handlers::confirm_purchase_order,
        crate::purchase_orders::handlers::discard_purchase_order,
        crate::purchase_orders::handlers::cancel_purchase_order,
        crate::purchase_orders::handlers::convert_purchase_order,
        crate::ledger::handlers::get_trial_balance,
    ),
    components(schemas(
        Problem,
        crate::paging::StatementOrder,
        crate::auth::handlers::SetupStatusResponse,
        crate::auth::handlers::SetupRequest,
        crate::auth::handlers::LoginRequest,
        crate::auth::handlers::UserResponse,
        crate::auth::handlers::LoginResponse,
        crate::auth::handlers::CreateUserRequest,
        crate::auth::handlers::CreateUserResponse,
        crate::auth::handlers::UpdateUserRequest,
        crate::auth::handlers::ChangePasswordRequest,
        crate::auth::handlers::ResetPasswordRequest,
        crate::auth::model::ActorRef,
        crate::auth::model::Role,
        crate::settings::model::AppLocale,
        crate::settings::model::AppTimeFormat,
        crate::settings::model::OrderSupplierFallback,
        crate::settings::model::UnpaidSalePriceUpdateTiming,
        crate::settings::model::UnpaidSalePriceUpdateDirection,
        crate::settings::handlers::SettingsResponse,
        crate::settings::handlers::UpdateSettingsRequest,
        crate::business_profile::handlers::BusinessProfileResponse,
        crate::business_profile::handlers::UpdateBusinessProfileRequest,
        crate::business_profile::handlers::UploadBusinessLogoRequest,
        crate::catalog::handlers::ProductResponse,
        crate::catalog::handlers::ProductListResponse,
        crate::catalog::handlers::CatalogItemResponse,
        crate::catalog::handlers::CatalogSearchResponse,
        crate::catalog::handlers::IdResponse,
        crate::catalog::handlers::MovementResponse,
        crate::catalog::handlers::BulkPricingItemRequest,
        crate::catalog::handlers::BulkUpdatePricingRequest,
        crate::catalog::handlers::BulkUpdatePricingResponse,
        crate::catalog::handlers::ProductSupplierCostResponse,
        crate::catalog::handlers::SetProductSupplierCostPreferredRequest,
        crate::catalog::handlers::CreateProductRequest,
        crate::catalog::handlers::UpdateProductRequest,
        crate::catalog::handlers::RecordMovementRequest,
        crate::catalog::handlers::ProductGroupResponse,
        crate::catalog::handlers::ProductGroupListResponse,
        crate::catalog::handlers::ProductGroupDetailResponse,
        crate::catalog::handlers::CreateProductGroupRequest,
        crate::catalog::handlers::UpdateProductGroupRequest,
        crate::catalog::model::ProductGroupSummary,
        crate::catalog::handlers::CategoryResponse,
        crate::catalog::handlers::CategoryListResponse,
        crate::catalog::handlers::CreateCategoryRequest,
        crate::catalog::handlers::UpdateCategoryRequest,
        crate::catalog::model::CategorySummary,
        crate::catalog::handlers::ProductUnitResponse,
        crate::catalog::handlers::CreateProductUnitRequest,
        crate::catalog::handlers::UpdateProductUnitRequest,
        crate::expenses::handlers::ExpenseCategoryResponse,
        crate::expenses::handlers::ExpenseCategoryListResponse,
        crate::expenses::handlers::CreateExpenseCategoryRequest,
        crate::expenses::handlers::UpdateExpenseCategoryRequest,
        crate::expenses::model::ExpenseDocumentType,
        crate::expenses::model::ExpenseStatus,
        crate::expenses::handlers::ExpenseTenderRequest,
        crate::expenses::handlers::CreateExpenseRequest,
        crate::expenses::handlers::UpdateExpenseRequest,
        crate::expenses::handlers::PayExpenseRequest,
        crate::expenses::handlers::VoidExpenseRequest,
        crate::expenses::handlers::ExpensePaymentTenderResponse,
        crate::expenses::handlers::ExpensePaymentResponse,
        crate::expenses::handlers::ExpenseListItemResponse,
        crate::expenses::handlers::ExpenseListResponse,
        crate::expenses::handlers::ExpenseResponse,
        crate::expenses::handlers::OperatingExpensesSummaryResponse,
        crate::expenses::handlers::ExpenseCategorySummaryResponse,
        crate::expenses::handlers::MerchandisePurchasesSummaryResponse,
        crate::expenses::handlers::PayrollOutflowsSummaryResponse,
        crate::expenses::handlers::ConsolidatedOutflowsSummaryResponse,
        crate::expenses::handlers::ExpensesSummaryResponse,
        crate::catalog::model::ProductUnitSummary,
        crate::catalog::model::CatalogItemKind,
        crate::catalog::model::ProductKind,
        crate::catalog::model::MovementReason,
        crate::catalog::model::MovementSource,
        crate::customers::handlers::CustomerResponse,
        crate::customers::handlers::CustomerListResponse,
        crate::customers::handlers::CustomerIdResponse,
        crate::customers::handlers::CreateCustomerRequest,
        crate::customers::handlers::UpdateCustomerRequest,
        crate::customer_accounts::handlers::CollectReceiptRequest,
        crate::customer_accounts::handlers::ReceiptAllocationRequest,
        crate::customer_accounts::handlers::ReceiptResponse,
        crate::customer_accounts::handlers::ReceiptAllocationResponse,
        crate::customer_accounts::handlers::RefundCreditRequest,
        crate::customer_accounts::handlers::CreditRefundResponse,
        crate::customer_accounts::handlers::AccountStatementEntryResponse,
        crate::customer_accounts::handlers::OutstandingSaleResponse,
        crate::customer_accounts::handlers::UnpaidSaleItemResponse,
        crate::customer_accounts::handlers::UnpaidSaleDebitNoteResponse,
        crate::customer_accounts::handlers::UnpaidSaleDetailResponse,
        crate::customer_accounts::handlers::CustomerUnpaidSalesResponse,
        crate::customer_accounts::handlers::PendingPriceUpdateItemResponse,
        crate::customer_accounts::handlers::PendingPriceUpdateResponse,
        crate::customer_accounts::handlers::CustomerAccountResponse,
        crate::customer_accounts::handlers::EmittedDebitNoteResponse,
        crate::customer_accounts::handlers::ReceiptLogAllocationResponse,
        crate::customer_accounts::handlers::ReceiptPriceAdjustmentItemResponse,
        crate::customer_accounts::handlers::ReceiptPriceAdjustmentResponse,
        crate::customer_accounts::handlers::ReceiptLogResponse,
        crate::customer_accounts::handlers::AgingBucketsResponse,
        crate::customer_accounts::handlers::ReceivableCustomerResponse,
        crate::customer_accounts::handlers::ReceivablesResponse,
        crate::customer_accounts::model::CustomerAccountEntryKind,
        crate::debit_notes::model::DebitNoteTriggerSource,
        crate::debit_notes::handlers::EmitCustomerDebitNotesRequest,
        crate::debit_notes::handlers::ApplyBatchPriceUpdatesRequest,
        crate::debit_notes::handlers::ReverseDebitNoteRequest,
        crate::debit_notes::handlers::SalePriceUpdateItemResponse,
        crate::debit_notes::handlers::SalePriceUpdatePreviewResponse,
        crate::debit_notes::handlers::CustomerPriceUpdatePreviewResponse,
        crate::debit_notes::handlers::BatchCustomerPriceUpdatePreviewResponse,
        crate::debit_notes::handlers::BatchPriceUpdatePreviewResponse,
        crate::debit_notes::handlers::DebitNoteItemResponse,
        crate::debit_notes::handlers::DebitNoteResponse,
        crate::debit_notes::handlers::EmitCustomerDebitNotesResponse,
        crate::debit_notes::handlers::ApplyBatchPriceUpdatesResponse,
        crate::sales::handlers::SaleResponse,
        crate::sales::handlers::SaleListResponse,
        crate::sales::handlers::SaleItemResponse,
        crate::sales::handlers::SalePaymentResponse,
        crate::sales::handlers::DraftResponse,
        crate::sales::handlers::CompletedSaleResponse,
        crate::sales::handlers::CompleteSaleRequest,
        crate::sales::handlers::SalePaymentRequest,
        crate::sales::handlers::AddItemRequest,
        crate::sales::handlers::SetQuantityRequest,
        crate::sales::handlers::SetSaleCustomerRequest,
        crate::sales::handlers::SetSaleDueDateRequest,
        crate::sales::model::SaleStatus,
        crate::pdf::PdfFormat,
        crate::pdf::PdfDisposition,
        crate::payments::handlers::OperationalPaymentsPageResponse,
        crate::payments::handlers::OperationalPaymentListItemResponse,
        crate::payments::handlers::OperationalPaymentDetailResponse,
        crate::payments::handlers::OperationalPaymentTenderResponse,
        crate::payments::handlers::ReversePaymentRequest,
        crate::payments::operational::OperationalPaymentKind,
        crate::payments::operational::PaymentDirection,
        crate::payments::handlers::WalletResponse,
        crate::payments::handlers::PaymentMethodResponse,
        crate::payments::handlers::WalletMovementResponse,
        crate::payments::handlers::CreateWalletRequest,
        crate::payments::handlers::UpdateWalletRequest,
        crate::payments::handlers::CreatePaymentMethodRequest,
        crate::payments::handlers::UpdatePaymentMethodRequest,
        crate::payments::handlers::ManualMovementRequest,
        crate::payments::model::WalletMovementKind,
        crate::payroll::model::PayFrequency,
        crate::payroll::handlers::PayrollProfileSummaryResponse,
        crate::payroll::handlers::PayrollProfileListResponse,
        crate::payroll::handlers::PayrollProfileResponse,
        crate::payroll::handlers::CreatePayrollProfileRequest,
        crate::payroll::handlers::UpdatePayrollProfileRequest,
        crate::payroll::handlers::PayrollLedgerEntryResponse,
        crate::payroll::handlers::PayrollProfileLedgerResponse,
        crate::payroll::model::PayrollSettlementItemKind,
        crate::payroll::model::PayrollSettlementStatus,
        crate::payroll::handlers::CreatePayrollSettlementItemRequest,
        crate::payroll::handlers::PayrollSettlementTenderRequest,
        crate::payroll::handlers::CreatePayrollSettlementRequest,
        crate::payroll::handlers::PayrollSettlementItemResponse,
        crate::payroll::handlers::PayrollSettlementTenderResponse,
        crate::payroll::handlers::PayrollSettlementPaymentResponse,
        crate::payroll::handlers::PayrollSettlementAllocationResponse,
        crate::payroll::handlers::PayrollSettlementListItemResponse,
        crate::payroll::handlers::PayrollSettlementListResponse,
        crate::payroll::handlers::UpdatePayrollSettlementRequest,
        crate::payroll::handlers::PayrollSettlementResponse,
        crate::payroll::handlers::RecordPayrollProfilePaymentRequest,
        crate::payroll::handlers::PayrollProfilePaymentAllocationResponse,
        crate::payroll::handlers::PayrollProfilePaymentResponse,
        crate::payroll::handlers::RecordPayrollSettlementPaymentRequest,
        crate::payroll::handlers::VoidPayrollSettlementRequest,
        crate::ledger::model::JournalEntryType,
        crate::ledger::model::JournalLineKind,
        crate::credit_notes::model::CreditNoteSurplusMode,
        crate::credit_notes::handlers::CreateCreditNoteRequest,
        crate::credit_notes::handlers::ReverseCreditNoteRequest,
        crate::credit_notes::handlers::CreditNoteLineRequest,
        crate::credit_notes::handlers::CreditNoteResponse,
        crate::credit_notes::handlers::CreditNoteItemResponse,
        crate::credit_notes::handlers::CreditNoteRefundResponse,
        crate::credit_notes::handlers::CreditableLineResponse,
        crate::credit_notes::handlers::SaleCreditNotesResponse,
        crate::suppliers::handlers::SupplierResponse,
        crate::suppliers::handlers::SupplierListResponse,
        crate::suppliers::handlers::SupplierIdResponse,
        crate::suppliers::handlers::SupplierProductCostResponse,
        crate::suppliers::handlers::CreateSupplierRequest,
        crate::suppliers::handlers::UpdateSupplierRequest,
        crate::supplier_accounts::handlers::RecordSupplierPaymentRequest,
        crate::supplier_accounts::handlers::SupplierPaymentAllocationRequest,
        crate::supplier_accounts::handlers::SupplierPaymentResponse,
        crate::supplier_accounts::handlers::SupplierPaymentAllocationResponse,
        crate::supplier_accounts::handlers::RefundSupplierCreditRequest,
        crate::supplier_accounts::handlers::SupplierCreditRefundResponse,
        crate::supplier_accounts::handlers::SupplierAccountStatementEntryResponse,
        crate::supplier_accounts::handlers::OutstandingPurchaseResponse,
        crate::supplier_accounts::handlers::SupplierAccountResponse,
        crate::supplier_accounts::handlers::SupplierPaymentLogAllocationResponse,
        crate::supplier_accounts::handlers::SupplierPaymentLogResponse,
        crate::supplier_accounts::handlers::PayablesAgingBucketsResponse,
        crate::supplier_accounts::handlers::PayableSupplierResponse,
        crate::supplier_accounts::handlers::PayablesResponse,
        crate::supplier_accounts::model::SupplierAccountEntryKind,
        crate::purchases::handlers::PurchaseResponse,
        crate::purchases::handlers::PurchaseItemResponse,
        crate::purchases::handlers::PurchaseListResponse,
        crate::purchases::handlers::PurchaseDraftResponse,
        crate::purchases::handlers::CompletedPurchaseResponse,
        crate::purchases::handlers::PurchaseCostChangeResponse,
        crate::purchases::model::CostChangeDirection,
        crate::purchases::model::PurchaseCostChangeGroupSync,
        crate::purchases::handlers::SetPurchaseSupplierRequest,
        crate::purchases::handlers::SetPurchaseDateRequest,
        crate::purchases::handlers::SetPurchaseDueDateRequest,
        crate::purchases::handlers::SetPurchaseExternalReferenceRequest,
        crate::purchases::handlers::AddPurchaseItemRequest,
        crate::purchases::handlers::SetPurchaseItemRequest,
        crate::purchases::handlers::PurchasePaymentRequest,
        crate::purchases::handlers::CompletePurchaseRequest,
        crate::purchases::model::PurchaseStatus,
        crate::purchase_returns::handlers::CreatePurchaseReturnRequest,
        crate::purchase_returns::handlers::ReversePurchaseReturnRequest,
        crate::purchase_returns::handlers::PurchaseReturnLineRequest,
        crate::purchase_returns::handlers::PurchaseReturnItemResponse,
        crate::purchase_returns::handlers::PurchaseReturnRefundResponse,
        crate::purchase_returns::handlers::PurchaseReturnResponse,
        crate::purchase_returns::handlers::ReturnablePurchaseLineResponse,
        crate::purchase_returns::handlers::PurchaseReturnsSummaryResponse,
        crate::purchase_returns::model::SurplusMode,
        crate::stock_adjustments::model::StockAdjustmentReason,
        crate::stock_adjustments::model::StockAdjustmentDirection,
        crate::stock_adjustments::model::StockAdjustmentStatus,
        crate::stock_adjustments::handlers::StockAdjustmentItemRequest,
        crate::stock_adjustments::handlers::CreateStockAdjustmentRequest,
        crate::stock_adjustments::handlers::ReverseStockAdjustmentRequest,
        crate::stock_adjustments::handlers::StockAdjustmentItemResponse,
        crate::stock_adjustments::handlers::StockAdjustmentSummaryResponse,
        crate::stock_adjustments::handlers::StockAdjustmentResponse,
        crate::stock_adjustments::handlers::StockAdjustmentListResponse,
        crate::purchase_orders::model::PurchaseOrderStatus,
        crate::purchase_orders::model::SupplierResolutionReason,
        crate::purchase_orders::handlers::PurchaseOrderItemResponse,
        crate::purchase_orders::handlers::PurchaseOrderResponse,
        crate::purchase_orders::handlers::PurchaseOrderListResponse,
        crate::purchase_orders::handlers::CreatePurchaseOrderLineRequest,
        crate::purchase_orders::handlers::CreatePurchaseOrdersRequest,
        crate::purchase_orders::handlers::CreatePurchaseOrdersResponse,
        crate::purchase_orders::handlers::UpdatePurchaseOrderNoteRequest,
        crate::purchase_orders::handlers::AddPurchaseOrderItemRequest,
        crate::purchase_orders::handlers::UpdatePurchaseOrderItemRequest,
        crate::purchase_orders::handlers::GenerationPreviewLineResponse,
        crate::purchase_orders::handlers::GenerationPreviewResponse,
        crate::ledger::model::LedgerAccountKind,
        crate::ledger::handlers::TrialBalanceAccountRowResponse,
        crate::ledger::handlers::TrialBalanceResponse,
    )),
    tags(
        (name = "auth", description = "Sessions and users"),
        (name = "settings", description = "General store configuration (timezone, default locale, hour format and order supplier fallback)"),
        (name = "business_profile", description = "Store business profile: identity, contact and owner-only bank data"),
        (name = "catalog", description = "Products, services and stock ledger"),
        (name = "expenses", description = "Operating expenses, categories, payments and outflows summary"),
        (name = "customers", description = "Customers and their documents"),
        (name = "customer_accounts", description = "Customer accounts: debt and collections"),
        (name = "debit_notes", description = "Append-only price-update debit notes for unpaid sales"),
        (name = "sales", description = "Persisted cart and checkout"),
        (name = "payments", description = "Wallets, payment methods and the money ledger"),
        (name = "payroll", description = "Owner-only payroll profiles and employee ledger"),
        (name = "credit_notes", description = "Returns of a charged sale"),
        (name = "suppliers", description = "Suppliers and their documents"),
        (name = "supplier_accounts", description = "Supplier accounts: payables and payments"),
        (name = "purchases", description = "Persisted purchase drafts and cash supplier purchases"),
        (name = "purchase_orders", description = "Generated purchase-order drafts (Pedidos) and their supplier resolution"),
        (name = "purchase_returns", description = "Returns of a completed purchase to its supplier"),
        (name = "stock_adjustments", description = "Auditable losses, damages, expirations, and count corrections"),
        (name = "ledger", description = "Unified double-entry sub-ledger audit endpoints"),
    )
)]
pub struct ApiDoc;

/// The complete spec.
pub fn spec() -> utoipa::openapi::OpenApi {
    ApiDoc::openapi()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json() -> serde_json::Value {
        serde_json::to_value(spec()).expect("the spec must serialize")
    }

    /// The contract consumed by the frontend: output decimals are strings.
    #[test]
    fn decimal_outputs_are_documented_as_string() {
        let doc = json();
        let product = &doc["components"]["schemas"]["ProductResponse"]["properties"];

        for field in [
            "price",
            "cost",
            "markup_percent",
            "last_purchase_unit_cost",
            "stock",
            "min_stock",
            "max_stock",
        ] {
            let schema = serde_json::to_string(&product[field]).unwrap();
            assert!(
                schema.contains("\"string\""),
                "ProductResponse.{field} must be documented as string, was: {schema}"
            );
            assert!(
                !schema.contains("\"number\""),
                "ProductResponse.{field} must NOT be documented as number: {schema}"
            );
        }
    }

    #[test]
    fn decimal_inputs_are_documented_as_string_too() {
        let doc = json();
        let create = &doc["components"]["schemas"]["CreateProductRequest"]["properties"];

        for field in ["price", "cost", "markup_percent", "min_stock", "max_stock"] {
            let schema = serde_json::to_string(&create[field]).unwrap();
            assert!(
                schema.contains("\"string\""),
                "CreateProductRequest.{field} must be documented as string: {schema}"
            );
        }
    }

    #[test]
    fn every_documented_route_exists_under_api_v1() {
        let doc = json();
        let paths = doc["paths"].as_object().expect("paths");

        assert!(!paths.is_empty(), "the spec must not be empty");
        for path in paths.keys() {
            assert!(
                path.starts_with("/api/v1/"),
                "every documented route must live under /api/v1: {path}"
            );
        }

        // Every registered backend route.
        for expected in [
            "/api/v1/setup/status",
            "/api/v1/setup",
            "/api/v1/auth/login",
            "/api/v1/auth/logout",
            "/api/v1/auth/password",
            "/api/v1/auth/me",
            "/api/v1/users",
            "/api/v1/users/{id}/password",
            "/api/v1/products",
            "/api/v1/products/{id}",
            "/api/v1/products/{id}/deactivate",
            "/api/v1/products/{id}/movements",
            "/api/v1/customers",
            "/api/v1/customers/{id}",
            "/api/v1/customers/{id}/account",
            "/api/v1/customers/{id}/receipts",
            "/api/v1/customers/{id}/receipts/{receipt_id}/pdf",
            "/api/v1/customers/{id}/debit-notes/{debit_note_id}/pdf",
            "/api/v1/customers/{id}/credit-refunds",
            "/api/v1/accounts/receivables",
            "/api/v1/suppliers",
            "/api/v1/suppliers/{id}",
            "/api/v1/suppliers/{id}/deactivate",
            "/api/v1/suppliers/{id}/account",
            "/api/v1/suppliers/{id}/payments",
            "/api/v1/suppliers/{id}/payments/{payment_id}/pdf",
            "/api/v1/suppliers/{id}/credit-refunds",
            "/api/v1/accounts/payables",
            "/api/v1/purchase-orders/generation-preview",
            "/api/v1/purchase-orders",
            "/api/v1/purchase-orders/{id}",
            "/api/v1/purchase-orders/{id}/items",
            "/api/v1/purchase-orders/{id}/items/{item_id}",
            "/api/v1/purchase-orders/{id}/confirm",
            "/api/v1/purchase-orders/{id}/cancel",
            "/api/v1/purchase-orders/{id}/convert",
            "/api/v1/purchases/draft",
            "/api/v1/purchases",
            "/api/v1/purchases/{id}",
            "/api/v1/purchases/{id}/supplier",
            "/api/v1/purchases/{id}/date",
            "/api/v1/purchases/{id}/external-reference",
            "/api/v1/purchases/{id}/items",
            "/api/v1/purchases/{id}/items/{product_id}",
            "/api/v1/purchases/{id}/complete",
            "/api/v1/purchases/{id}/cancel",
            "/api/v1/purchases/{id}/returns",
            "/api/v1/purchase-returns/{id}/reverse",
            "/api/v1/stock-adjustments",
            "/api/v1/stock-adjustments/{id}",
            "/api/v1/stock-adjustments/{id}/reverse",
            "/api/v1/sales/{id}/pdf",
            "/api/v1/purchases/{id}/pdf",
            "/api/v1/purchase-orders/{id}/pdf",
            "/api/v1/credit-notes/{id}/pdf",
            "/api/v1/purchase-returns/{id}/pdf",
            "/api/v1/payments",
            "/api/v1/payments/{id}",
            "/api/v1/payments/{id}/pdf",
            "/api/v1/payments/{id}/reverse",
            "/api/v1/expenses",
            "/api/v1/expenses/summary",
            "/api/v1/expenses/{id}",
            "/api/v1/expenses/{id}/pdf",
            "/api/v1/expenses/{id}/payments",
            "/api/v1/expenses/{id}/void",
            "/api/v1/payroll/profiles",
            "/api/v1/payroll/profiles/{id}",
            "/api/v1/payroll/profiles/{id}/ledger",
            "/api/v1/payroll/profiles/{id}/payments",
            "/api/v1/payroll/settlements",
            "/api/v1/payroll/settlements/{id}",
            "/api/v1/payroll/settlements/{id}/pdf",
            "/api/v1/payroll/settlements/{id}/payments",
            "/api/v1/payroll/settlements/{id}/void",
        ] {
            assert!(
                paths.contains_key(expected),
                "missing documentation for {expected}"
            );
        }
    }

    /// General sweep: NO decimal field may be documented as an object or
    /// number. `UpdateProductRequest.price` slipped in as `object`, and this
    /// test caught it, not a manual reading.
    #[test]
    fn no_decimal_field_is_documented_as_object_or_number() {
        const DECIMAL_FIELDS: &[(&str, &[&str])] = &[
            (
                "ProductResponse",
                &[
                    "price",
                    "cost",
                    "markup_percent",
                    "last_purchase_unit_cost",
                    "stock",
                    "min_stock",
                    "max_stock",
                ],
            ),
            (
                "MovementResponse",
                &["quantity", "signed_quantity", "unit_cost"],
            ),
            (
                "CreateProductRequest",
                &["price", "cost", "markup_percent", "min_stock", "max_stock"],
            ),
            (
                "UpdateProductRequest",
                &["price", "cost", "markup_percent", "min_stock", "max_stock"],
            ),
            ("RecordMovementRequest", &["quantity", "unit_cost"]),
            (
                "CustomerResponse",
                &["balance", "available_credit", "credit_limit"],
            ),
            (
                "CustomerAccountResponse",
                &["balance", "available_credit", "outstanding_total"],
            ),
            (
                "AccountStatementEntryResponse",
                &["amount", "running_balance"],
            ),
            (
                "OutstandingSaleResponse",
                &["charged", "cancelled", "allocated", "outstanding"],
            ),
            ("ReceiptLogResponse", &["amount", "allocated_total"]),
            ("ReceiptLogAllocationResponse", &["amount"]),
            (
                "AgingBucketsResponse",
                &["days_0_30", "days_31_60", "days_61_90", "days_90_plus"],
            ),
            (
                "ReceivableCustomerResponse",
                &["balance", "available_credit", "outstanding_total"],
            ),
            (
                "ReceivablesResponse",
                &[
                    "total_balance",
                    "total_available_credit",
                    "total_outstanding",
                ],
            ),
            (
                "SupplierResponse",
                &["balance", "available_credit", "credit_limit"],
            ),
            ("CreateSupplierRequest", &["credit_limit"]),
            ("UpdateSupplierRequest", &["credit_limit"]),
            (
                "SupplierAccountResponse",
                &["balance", "available_credit", "outstanding_total"],
            ),
            (
                "SupplierAccountStatementEntryResponse",
                &["amount", "running_balance"],
            ),
            (
                "OutstandingPurchaseResponse",
                &["charged", "cancelled", "allocated", "outstanding"],
            ),
            ("RecordSupplierPaymentRequest", &["amount"]),
            ("SupplierPaymentAllocationRequest", &["amount"]),
            ("SupplierPaymentResponse", &["balance", "available_credit"]),
            ("SupplierPaymentAllocationResponse", &["outstanding"]),
            ("SupplierPaymentLogResponse", &["amount", "allocated_total"]),
            ("SupplierPaymentLogAllocationResponse", &["amount"]),
            ("RefundSupplierCreditRequest", &["amount"]),
            (
                "SupplierCreditRefundResponse",
                &["balance", "available_credit"],
            ),
            (
                "PayablesAgingBucketsResponse",
                &["days_0_30", "days_31_60", "days_61_90", "days_90_plus"],
            ),
            ("PurchaseReturnLineRequest", &["quantity"]),
            (
                "PurchaseReturnItemResponse",
                &["quantity", "unit_cost", "subtotal"],
            ),
            ("PurchaseReturnRefundResponse", &["amount"]),
            (
                "PurchaseReturnResponse",
                &["total", "debt_cancelled", "credit_granted"],
            ),
            (
                "ReturnablePurchaseLineResponse",
                &[
                    "quantity",
                    "unit_cost",
                    "returned_quantity",
                    "returnable_quantity",
                ],
            ),
            (
                "PurchaseReturnsSummaryResponse",
                &[
                    "purchase_total",
                    "returned_total",
                    "returnable_total",
                    "purchase_outstanding",
                    "wallet_refundable_capacity",
                ],
            ),
            (
                "PayableSupplierResponse",
                &["balance", "available_credit", "outstanding_total"],
            ),
            (
                "PayablesResponse",
                &[
                    "total_balance",
                    "total_available_credit",
                    "total_outstanding",
                ],
            ),
            ("PurchaseResponse", &["total"]),
            (
                "PurchaseItemResponse",
                &["quantity", "unit_cost", "subtotal"],
            ),
            ("PurchaseOrderResponse", &["total"]),
            (
                "PurchaseOrderItemResponse",
                &["quantity", "unit_cost", "subtotal"],
            ),
            ("AddPurchaseOrderItemRequest", &["quantity", "unit_cost"]),
            ("UpdatePurchaseOrderItemRequest", &["quantity", "unit_cost"]),
            ("CompletedPurchaseResponse", &["total", "credit_applied"]),
            ("CompletePurchaseRequest", &["on_account"]),
            ("AddPurchaseItemRequest", &["quantity", "unit_cost"]),
            ("SetPurchaseItemRequest", &["quantity", "unit_cost"]),
            ("PurchasePaymentRequest", &["amount"]),
            (
                "ExpenseListItemResponse",
                &["total", "paid_total", "outstanding_total"],
            ),
            (
                "ExpenseResponse",
                &["total", "paid_total", "outstanding_total"],
            ),
            ("OperationalPaymentListItemResponse", &["total"]),
            ("OperationalPaymentDetailResponse", &["total"]),
            ("OperationalPaymentTenderResponse", &["amount"]),
            ("WalletMovementResponse", &["amount", "signed_amount"]),
            (
                "PayrollProfileSummaryResponse",
                &[
                    "base_salary",
                    "accrued_total",
                    "paid_total",
                    "allocated_total",
                    "payable_balance",
                    "advance_credit",
                    "net_balance",
                ],
            ),
            (
                "PayrollProfileResponse",
                &[
                    "base_salary",
                    "accrued_total",
                    "paid_total",
                    "allocated_total",
                    "payable_balance",
                    "advance_credit",
                    "net_balance",
                ],
            ),
            ("CreatePayrollProfileRequest", &["base_salary"]),
            ("UpdatePayrollProfileRequest", &["base_salary"]),
            ("PayrollLedgerEntryResponse", &["debit", "credit"]),
            (
                "PayrollProfileLedgerResponse",
                &[
                    "accrued_total",
                    "paid_total",
                    "allocated_total",
                    "payable_balance",
                    "advance_credit",
                    "net_balance",
                ],
            ),
            ("CreatePayrollSettlementRequest", &["base_amount"]),
            ("CreatePayrollSettlementItemRequest", &["amount"]),
            ("PayrollSettlementTenderRequest", &["amount"]),
            ("PayrollSettlementItemResponse", &["amount"]),
            ("PayrollSettlementTenderResponse", &["amount"]),
            ("PayrollSettlementPaymentResponse", &["total"]),
            ("PayrollSettlementAllocationResponse", &["amount"]),
            ("StockAdjustmentItemRequest", &["quantity"]),
            (
                "StockAdjustmentItemResponse",
                &["quantity", "unit_cost", "line_cost"],
            ),
            ("StockAdjustmentSummaryResponse", &["total_cost"]),
            ("StockAdjustmentResponse", &["total_cost"]),
            (
                "PayrollSettlementResponse",
                &[
                    "base_amount",
                    "additions_total",
                    "deductions_total",
                    "net_total",
                    "paid_total",
                    "outstanding_total",
                ],
            ),
        ];

        let doc = json();
        let schemas = &doc["components"]["schemas"];

        for (schema_name, fields) in DECIMAL_FIELDS {
            for field in *fields {
                let raw = serde_json::to_string(&schemas[schema_name]["properties"][field])
                    .unwrap_or_else(|_| panic!("{schema_name}.{field} missing"));

                assert!(
                    !raw.contains("\"number\""),
                    "{schema_name}.{field} must not be number: {raw}"
                );
                assert!(
                    !raw.contains("\"object\""),
                    "{schema_name}.{field} must not be object: {raw}"
                );
                assert!(
                    raw.contains("\"string\""),
                    "{schema_name}.{field} must be string: {raw}"
                );
            }
        }
    }

    #[test]
    fn problem_schema_matches_rfc7807() {
        let doc = json();
        let problem = &doc["components"]["schemas"]["Problem"]["properties"];

        for field in ["type", "title", "status", "detail"] {
            assert!(
                !problem[field].is_null(),
                "Problem must declare field {field}"
            );
        }
    }
}
