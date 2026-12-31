/**
 * API HTTP client. Centralizes rules shared by all screens:
 *  1. Relative paths work through Vite's proxy in development and Axum in
 *     production without a hardcoded host.
 *  2. `401` redirects expired sessions to login consistently.
 *  3. `429` exposes `Retry-After` to make errors actionable.
 *  4. `application/problem+json` errors (RFC 7807) become `ApiError` objects.
 */

import type { components } from './schema';

// ---------- Types derived from the OpenAPI spec ----------
//
// These aliases propagate backend changes from generated `schema.d.ts` to the UI.

export type Product = components['schemas']['ProductResponse'];
export type ProductSupplierCost = components['schemas']['ProductSupplierCostResponse'];
export type SupplierProductCost = components['schemas']['SupplierProductCostResponse'];
export type BulkPricingItemRequest = components['schemas']['BulkPricingItemRequest'];
export type BulkUpdatePricingResponse = components['schemas']['BulkUpdatePricingResponse'];
export type AppLocale = components['schemas']['AppLocale'];
export type AppTimeFormat = components['schemas']['AppTimeFormat'];
export type AppSettings = components['schemas']['SettingsResponse'];
export type UpdateSettingsRequest = components['schemas']['UpdateSettingsRequest'];
export type OrderSupplierFallback = components['schemas']['OrderSupplierFallback'];
export type BusinessProfile = components['schemas']['BusinessProfileResponse'];
export type UpdateBusinessProfileRequest = components['schemas']['UpdateBusinessProfileRequest'];
export type PdfFormat = components['schemas']['PdfFormat'];
export type PdfDisposition = components['schemas']['PdfDisposition'];
export type ProductList = components['schemas']['ProductListResponse'];
export type ProductKind = components['schemas']['ProductKind'];
export type ProductGroup = components['schemas']['ProductGroupResponse'];
export type ProductGroupList = components['schemas']['ProductGroupListResponse'];
export type ProductGroupDetail = components['schemas']['ProductGroupDetailResponse'];
export type ProductGroupSummary = components['schemas']['ProductGroupSummary'];
export type Category = components['schemas']['CategoryResponse'];
export type CategoryList = components['schemas']['CategoryListResponse'];
export type CategorySummary = components['schemas']['CategorySummary'];
export type CreateCategoryRequest = components['schemas']['CreateCategoryRequest'];
export type UpdateCategoryRequest = components['schemas']['UpdateCategoryRequest'];
export type ProductUnit = components['schemas']['ProductUnitResponse'];
export type ProductUnitSummary = components['schemas']['ProductUnitSummary'];
export type CreateProductUnitRequest = components['schemas']['CreateProductUnitRequest'];
export type UpdateProductUnitRequest = components['schemas']['UpdateProductUnitRequest'];
export type CatalogItem = components['schemas']['CatalogItemResponse'];
export type CatalogSearch = components['schemas']['CatalogSearchResponse'];
export type Customer = components['schemas']['CustomerResponse'];
export type CustomerList = components['schemas']['CustomerListResponse'];
export type CustomerId = components['schemas']['CustomerIdResponse'];
export type Supplier = components['schemas']['SupplierResponse'];
export type SupplierList = components['schemas']['SupplierListResponse'];
export type SupplierId = components['schemas']['SupplierIdResponse'];
export type Purchase = components['schemas']['PurchaseResponse'];
export type PurchaseItem = components['schemas']['PurchaseItemResponse'];
export type PurchaseList = components['schemas']['PurchaseListResponse'];
export type PurchaseStatus = components['schemas']['PurchaseStatus'];
export type PurchaseDraft = components['schemas']['PurchaseDraftResponse'];
export type CompletedPurchase = components['schemas']['CompletedPurchaseResponse'];
export type PurchaseCostChange = components['schemas']['PurchaseCostChangeResponse'];
export type CostChangeDirection = components['schemas']['CostChangeDirection'];
/** Group metadata for a purchase cost change, naming both `share_cost` and `share_price`. */
export type PurchaseCostChangeGroupSync = components['schemas']['PurchaseCostChangeGroupSync'];
export type PurchasePayment = components['schemas']['PurchasePaymentRequest'];
export type PurchaseOrder = components['schemas']['PurchaseOrderResponse'];
export type PurchaseOrderItem = components['schemas']['PurchaseOrderItemResponse'];
export type PurchaseOrderList = components['schemas']['PurchaseOrderListResponse'];
export type PurchaseOrderStatus = components['schemas']['PurchaseOrderStatus'];
export type GenerationPreviewLine = components['schemas']['GenerationPreviewLineResponse'];
export type GenerationPreview = components['schemas']['GenerationPreviewResponse'];
export type SupplierResolutionReason = components['schemas']['SupplierResolutionReason'];
export type CreatePurchaseOrderLineRequest =
	components['schemas']['CreatePurchaseOrderLineRequest'];
export type CreatePurchaseOrdersResponse = components['schemas']['CreatePurchaseOrdersResponse'];
export type AddPurchaseOrderItemRequest = components['schemas']['AddPurchaseOrderItemRequest'];
export type UpdatePurchaseOrderItemRequest =
	components['schemas']['UpdatePurchaseOrderItemRequest'];
export type PurchaseReturnsSummary = components['schemas']['PurchaseReturnsSummaryResponse'];
export type PurchaseReturn = components['schemas']['PurchaseReturnResponse'];
export type ReturnablePurchaseLine = components['schemas']['ReturnablePurchaseLineResponse'];
export type PurchaseReturnItem = components['schemas']['PurchaseReturnItemResponse'];
export type PurchaseReturnRefund = components['schemas']['PurchaseReturnRefundResponse'];
export type CreatePurchaseReturnRequest = components['schemas']['CreatePurchaseReturnRequest'];
export type ReversePurchaseReturnRequest = components['schemas']['ReversePurchaseReturnRequest'];
export type SurplusMode = components['schemas']['SurplusMode'];
export type CreditNoteSurplusMode = components['schemas']['CreditNoteSurplusMode'];
export type CustomerAccount = components['schemas']['CustomerAccountResponse'];
/// Which end of an account statement a page starts from.
export type StatementOrder = components['schemas']['StatementOrder'];
export type AccountStatementEntry = components['schemas']['AccountStatementEntryResponse'];
export type AccountEntryKind = components['schemas']['CustomerAccountEntryKind'];
export type OutstandingSale = components['schemas']['OutstandingSaleResponse'];
export type CustomerUnpaidSales = components['schemas']['CustomerUnpaidSalesResponse'];
export type UnpaidSaleDetail = components['schemas']['UnpaidSaleDetailResponse'];
export type UnpaidSaleItem = components['schemas']['UnpaidSaleItemResponse'];
export type UnpaidSaleDebitNote = components['schemas']['UnpaidSaleDebitNoteResponse'];
export type CollectReceiptRequest = components['schemas']['CollectReceiptRequest'];
export type ReceiptAllocationRequest = components['schemas']['ReceiptAllocationRequest'];
export type Receipt = components['schemas']['ReceiptResponse'];
export type ReceiptLog = components['schemas']['ReceiptLogResponse'];
export type EmittedDebitNote = components['schemas']['EmittedDebitNoteResponse'];
export type DebitNote = components['schemas']['DebitNoteResponse'];
export type DebitNoteItem = components['schemas']['DebitNoteItemResponse'];
export type DebitNoteTriggerSource = components['schemas']['DebitNoteTriggerSource'];
export type EmitCustomerDebitNotesRequest =
	components['schemas']['EmitCustomerDebitNotesRequest'];
export type EmitCustomerDebitNotesResponse =
	components['schemas']['EmitCustomerDebitNotesResponse'];
export type ReverseDebitNoteRequest = components['schemas']['ReverseDebitNoteRequest'];
export type CustomerPriceUpdatePreview =
	components['schemas']['CustomerPriceUpdatePreviewResponse'];
export type BatchPriceUpdatePreview =
	components['schemas']['BatchPriceUpdatePreviewResponse'];
export type BatchCustomerPriceUpdatePreview =
	components['schemas']['BatchCustomerPriceUpdatePreviewResponse'];
export type SalePriceUpdatePreview = components['schemas']['SalePriceUpdatePreviewResponse'];
export type SalePriceUpdateItem = components['schemas']['SalePriceUpdateItemResponse'];
export type ApplyBatchPriceUpdatesRequest =
	components['schemas']['ApplyBatchPriceUpdatesRequest'];
export type ApplyBatchPriceUpdatesResponse =
	components['schemas']['ApplyBatchPriceUpdatesResponse'];
export type PendingPriceUpdate = components['schemas']['PendingPriceUpdateResponse'];
export type PendingPriceUpdateItem = components['schemas']['PendingPriceUpdateItemResponse'];
export type UnpaidSalePriceUpdateDirection =
	components['schemas']['UnpaidSalePriceUpdateDirection'];
export type UnpaidSalePriceUpdateTiming =
	components['schemas']['UnpaidSalePriceUpdateTiming'];
export type RefundCreditRequest = components['schemas']['RefundCreditRequest'];
export type CreditRefund = components['schemas']['CreditRefundResponse'];
export type Receivables = components['schemas']['ReceivablesResponse'];
export type ReceivableCustomer = components['schemas']['ReceivableCustomerResponse'];
export type AgingBuckets = components['schemas']['AgingBucketsResponse'];
export type SupplierAccount = components['schemas']['SupplierAccountResponse'];
export type SupplierAccountStatementEntry =
	components['schemas']['SupplierAccountStatementEntryResponse'];
export type SupplierAccountEntryKind = components['schemas']['SupplierAccountEntryKind'];
export type OutstandingPurchase = components['schemas']['OutstandingPurchaseResponse'];
export type RecordSupplierPaymentRequest = components['schemas']['RecordSupplierPaymentRequest'];
export type SupplierPaymentAllocationRequest =
	components['schemas']['SupplierPaymentAllocationRequest'];
export type SupplierPayment = components['schemas']['SupplierPaymentResponse'];
export type SupplierPaymentLog = components['schemas']['SupplierPaymentLogResponse'];
export type RefundSupplierCreditRequest = components['schemas']['RefundSupplierCreditRequest'];
export type SupplierCreditRefund = components['schemas']['SupplierCreditRefundResponse'];
export type Payables = components['schemas']['PayablesResponse'];
export type PayableSupplier = components['schemas']['PayableSupplierResponse'];
export type PayablesAgingBuckets = components['schemas']['PayablesAgingBucketsResponse'];
export type Movement = components['schemas']['MovementResponse'];
export type MovementSource = components['schemas']['MovementSource'];
export type MovementReason = components['schemas']['MovementReason'];
export type StockAdjustmentReason = components['schemas']['StockAdjustmentReason'];
export type StockAdjustmentDirection = components['schemas']['StockAdjustmentDirection'];
export type StockAdjustmentStatus = components['schemas']['StockAdjustmentStatus'];
export type StockAdjustmentSummary = components['schemas']['StockAdjustmentSummaryResponse'];
export type StockAdjustmentDetail = components['schemas']['StockAdjustmentResponse'];
export type StockAdjustmentItem = components['schemas']['StockAdjustmentItemResponse'];
export type StockAdjustmentList = components['schemas']['StockAdjustmentListResponse'];
export type CreateStockAdjustmentRequest =
	components['schemas']['CreateStockAdjustmentRequest'];
export type ReverseStockAdjustmentRequest =
	components['schemas']['ReverseStockAdjustmentRequest'];
export type Role = components['schemas']['Role'];
export type ActorRef = components['schemas']['ActorRef'];
export type SessionUser = components['schemas']['UserResponse'];
export type User = components['schemas']['UserResponse'];
export type Sale = components['schemas']['SaleResponse'];
export type SaleList = components['schemas']['SaleListResponse'];
export type SaleItem = components['schemas']['SaleItemResponse'];
export type SaleStatus = components['schemas']['SaleStatus'];
export type SaleCreditNotes = components['schemas']['SaleCreditNotesResponse'];
export type CreditNote = components['schemas']['CreditNoteResponse'];
export type CreditableLine = components['schemas']['CreditableLineResponse'];
export type CreditNoteItem = components['schemas']['CreditNoteItemResponse'];
export type CreditNoteRefund = components['schemas']['CreditNoteRefundResponse'];
export type CreateCreditNoteRequest = components['schemas']['CreateCreditNoteRequest'];
export type ReverseCreditNoteRequest = components['schemas']['ReverseCreditNoteRequest'];
export type CompletedSale = components['schemas']['CompletedSaleResponse'];
export type Draft = components['schemas']['DraftResponse'];
export type Problem = components['schemas']['Problem'];
export type IdResponse = components['schemas']['IdResponse'];
export type Wallet = components['schemas']['WalletResponse'];
export type PaymentMethod = components['schemas']['PaymentMethodResponse'];
export type WalletMovement = components['schemas']['WalletMovementResponse'];
export type WalletMovementKind = components['schemas']['WalletMovementKind'];
export type SalePayment = components['schemas']['SalePaymentRequest'];
export type OperationalPaymentKind = components['schemas']['OperationalPaymentKind'];
export type PaymentDirection = components['schemas']['PaymentDirection'];
export type OperationalPaymentListItem = components['schemas']['OperationalPaymentListItemResponse'];
export type OperationalPaymentDetail = components['schemas']['OperationalPaymentDetailResponse'];
export type OperationalPaymentTender = components['schemas']['OperationalPaymentTenderResponse'];
export type OperationalPaymentsPage = components['schemas']['OperationalPaymentsPageResponse'];
export type ReversePaymentRequest = components['schemas']['ReversePaymentRequest'];
export type ChangePasswordRequest = components['schemas']['ChangePasswordRequest'];
export type ResetPasswordRequest = components['schemas']['ResetPasswordRequest'];
export type SetupStatusResponse = components['schemas']['SetupStatusResponse'];
export type SetupRequest = components['schemas']['SetupRequest'];
export type LoginResponse = components['schemas']['LoginResponse'];
export type CreateUserRequest = components['schemas']['CreateUserRequest'];
export type CreateUserResponse = components['schemas']['CreateUserResponse'];
export type UpdateUserRequest = components['schemas']['UpdateUserRequest'];
export type ExpenseCategory = components['schemas']['ExpenseCategoryResponse'];
export type ExpenseCategoryList = components['schemas']['ExpenseCategoryListResponse'];
export type CreateExpenseCategoryRequest = components['schemas']['CreateExpenseCategoryRequest'];
export type UpdateExpenseCategoryRequest = components['schemas']['UpdateExpenseCategoryRequest'];
export type Expense = components['schemas']['ExpenseResponse'];
export type ExpenseListItem = components['schemas']['ExpenseListItemResponse'];
export type ExpenseList = components['schemas']['ExpenseListResponse'];
export type ExpenseStatus = components['schemas']['ExpenseStatus'];
export type ExpenseDocumentType = components['schemas']['ExpenseDocumentType'];
export type ExpensePayment = components['schemas']['ExpensePaymentResponse'];
export type ExpensePaymentTender = components['schemas']['ExpensePaymentTenderResponse'];
export type ExpenseTenderInput = components['schemas']['ExpenseTenderRequest'];
export type CreateExpenseInput = components['schemas']['CreateExpenseRequest'];
export type UpdateExpenseInput = components['schemas']['UpdateExpenseRequest'];
export type PayExpenseInput = components['schemas']['PayExpenseRequest'];
export type VoidExpenseInput = components['schemas']['VoidExpenseRequest'];
export type ExpensesSummary = components['schemas']['ExpensesSummaryResponse'];
export type OperatingExpensesSummary = components['schemas']['OperatingExpensesSummaryResponse'];
export type ExpenseCategorySummary = components['schemas']['ExpenseCategorySummaryResponse'];
export type MerchandisePurchasesSummary =
	components['schemas']['MerchandisePurchasesSummaryResponse'];
export type ConsolidatedOutflowsSummary = components['schemas']['ConsolidatedOutflowsSummaryResponse'];
export type JournalEntryType = components['schemas']['JournalEntryType'];
export type JournalLineKind = components['schemas']['JournalLineKind'];
export type PayFrequency = components['schemas']['PayFrequency'];
export type PayrollProfile = components['schemas']['PayrollProfileResponse'];
export type PayrollProfileSummary = components['schemas']['PayrollProfileSummaryResponse'];
export type PayrollProfileList = components['schemas']['PayrollProfileListResponse'];
export type PayrollLedgerEntry = components['schemas']['PayrollLedgerEntryResponse'];
export type PayrollProfileLedger = components['schemas']['PayrollProfileLedgerResponse'];
export type PayrollProfilePaymentAllocation =
	components['schemas']['PayrollProfilePaymentAllocationResponse'];
export type PayrollProfilePayment = components['schemas']['PayrollProfilePaymentResponse'];
export type PayrollSettlementItemKind = components['schemas']['PayrollSettlementItemKind'];
export type PayrollSettlementItem = components['schemas']['PayrollSettlementItemResponse'];
export type PayrollSettlementStatus = components['schemas']['PayrollSettlementStatus'];
export type PayrollSettlementTender = components['schemas']['PayrollSettlementTenderResponse'];
export type PayrollTenderInput = components['schemas']['PayrollSettlementTenderRequest'];
export type PayrollSettlementPayment = components['schemas']['PayrollSettlementPaymentResponse'];
export type PayrollSettlementAllocation =
	components['schemas']['PayrollSettlementAllocationResponse'];
export type PayrollSettlement = components['schemas']['PayrollSettlementResponse'];
export type PayrollSettlementListItem =
	components['schemas']['PayrollSettlementListItemResponse'];
export type PayrollSettlementList = components['schemas']['PayrollSettlementListResponse'];
export type PayrollOutflowsSummary = components['schemas']['PayrollOutflowsSummaryResponse'];
export type CreatePayrollProfileRequest =
	components['schemas']['CreatePayrollProfileRequest'];
export type UpdatePayrollProfileRequest =
	components['schemas']['UpdatePayrollProfileRequest'];
export type CreatePayrollSettlementItemRequest =
	components['schemas']['CreatePayrollSettlementItemRequest'];
export type CreatePayrollSettlementRequest =
	components['schemas']['CreatePayrollSettlementRequest'];
export type UpdatePayrollSettlementRequest =
	components['schemas']['UpdatePayrollSettlementRequest'];
export type RecordPayrollProfilePaymentRequest =
	components['schemas']['RecordPayrollProfilePaymentRequest'];
export type RecordPayrollSettlementPaymentRequest =
	components['schemas']['RecordPayrollSettlementPaymentRequest'];
export type VoidPayrollSettlementRequest =
	components['schemas']['VoidPayrollSettlementRequest'];

/** Filters accepted by `GET /api/v1/expenses` (keyset cursor pagination). */
export type ExpenseListParams = {
	q?: string | null;
	category_id?: string | null;
	supplier_id?: string | null;
	status?: ExpenseStatus | null;
	overdue?: boolean | null;
	date_from?: string | null;
	date_to?: string | null;
	limit?: number | null;
	before_id?: string | null;
};

/** Filters accepted by `GET /api/v1/stock-adjustments`. */
export type StockAdjustmentListParams = {
	reason?: StockAdjustmentReason | null;
	status?: StockAdjustmentStatus | null;
	product_id?: string | null;
	from?: string | null;
	to?: string | null;
	q?: string | null;
	limit?: number | null;
	offset?: number | null;
};

/** Filters accepted by `GET /api/v1/payroll/profiles`. */
export type PayrollProfileListParams = {
	include_inactive?: boolean | null;
	q?: string | null;
};

/** Pagination accepted by `GET /api/v1/payroll/profiles/{id}/ledger`. */
export type PayrollLedgerParams = {
	limit?: number | null;
	before_id?: string | null;
};

/** Filters accepted by `GET /api/v1/payroll/settlements` (keyset cursor pagination). */
export type PayrollSettlementListParams = {
	payroll_profile_id?: string | null;
	status?: PayrollSettlementStatus | null;
	date_from?: string | null;
	date_to?: string | null;
	overdue_only?: boolean | null;
	q?: string | null;
	limit?: number | null;
	before_id?: string | null;
};

/** Normalized API error. */
export class ApiError extends Error {
	readonly status: number;
	/** Seconds until retry, only present on a `429`. */
	readonly retryAfter: number | null;
	readonly problem: Problem | null;

	constructor(status: number, retryAfter: number | null, problem: Problem | null) {
		super(problem?.detail ?? `Error ${status}`);
		this.name = 'ApiError';
		this.status = status;
		this.retryAfter = retryAfter;
		this.problem = problem;
	}

	get isUnauthorized() {
		return this.status === 401;
	}

	get isRateLimited() {
		return this.status === 429;
	}
}

type RequestOptions = {
	method?: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';
	body?: unknown;
	/** Multipart payload (logo upload). The browser sets the boundary content type; never set it by hand. */
	formData?: FormData;
	/** Query parameters; `undefined` values are omitted. */
	query?: Record<string, string | number | boolean | undefined | null>;
	/** Skip automatic redirect to /login (used by the layout guard). */
	skipAuthRedirect?: boolean;
};

function buildUrl(path: string, query?: RequestOptions['query']): string {
	const url = new URL(path, window.location.origin);
	if (query) {
		for (const [key, value] of Object.entries(query)) {
			if (value === undefined || value === null || value === '') continue;
			url.searchParams.set(key, String(value));
		}
	}
	return url.pathname + url.search;
}

export async function request<T>(path: string, options: RequestOptions = {}): Promise<T> {
	const { method = 'GET', body, formData, query, skipAuthRedirect = false } = options;

	const response = await fetch(buildUrl(path, query), {
		method,
		// Same origin sends the HttpOnly cookie. Keep `same-origin` explicit so
		// it is not casually changed to `include`.
		credentials: 'same-origin',
		headers:
			formData !== undefined || body === undefined
				? undefined
				: { 'content-type': 'application/json' },
		body: formData ?? (body === undefined ? undefined : JSON.stringify(body))
	});

	if (response.ok) {
		// 204 No Content: there is no body to parse.
		if (response.status === 204) return undefined as T;
		return (await response.json()) as T;
	}

	const retryAfterHeader = response.headers.get('retry-after');
	const retryAfter = retryAfterHeader ? Number(retryAfterHeader) : null;

	const problem = (await response.json().catch(() => null)) as Problem | null;

	if (response.status === 401 && !skipAuthRedirect) {
		// Expired or missing session: use one destination. `replace` keeps the
		// protected page out of history.
		window.location.replace('/login');
	}

	throw new ApiError(response.status, Number.isFinite(retryAfter) ? retryAfter : null, problem);
}

// ---------- Endpoints ----------

export const api = {
	setupStatus: () => request<SetupStatusResponse>('/api/v1/setup/status', { skipAuthRedirect: true }),

	setup: (body: SetupRequest) =>
		request<LoginResponse>('/api/v1/setup', {
			method: 'POST',
			body,
			skipAuthRedirect: true
		}),

	me: () => request<SessionUser>('/api/v1/auth/me', { skipAuthRedirect: true }),

	getSettings: () => request<AppSettings>('/api/v1/settings'),

	updateSettings: (body: UpdateSettingsRequest) =>
		request<AppSettings>('/api/v1/settings', {
			method: 'PATCH',
			body
		}),

	getBusinessProfile: () => request<BusinessProfile>('/api/v1/business-profile'),

	updateBusinessProfile: (body: UpdateBusinessProfileRequest) =>
		request<BusinessProfile>('/api/v1/business-profile', {
			method: 'PATCH',
			body
		}),

	uploadBusinessLogo: (file: Blob) => {
		const formData = new FormData();
		formData.append('logo', file);
		return request<void>('/api/v1/business-profile/logo', { method: 'PUT', formData });
	},

	deleteBusinessLogo: () =>
		request<void>('/api/v1/business-profile/logo', { method: 'DELETE' }),

	listUsers: () => request<User[]>('/api/v1/users'),

	createUser: (body: CreateUserRequest) =>
		request<CreateUserResponse>('/api/v1/users', {
			method: 'POST',
			body
		}),

	updateUser: (id: string, body: UpdateUserRequest) =>
		request<User>(`/api/v1/users/${encodeURIComponent(id)}`, {
			method: 'PATCH',
			body
		}),

	login: (username: string, password: string) =>
		request<LoginResponse>('/api/v1/auth/login', {
			method: 'POST',
			body: { username, password },
			skipAuthRedirect: true
		}),

	logout: () => request<void>('/api/v1/auth/logout', { method: 'POST', skipAuthRedirect: true }),

	/**
	 * A 401 means the current password was wrong, not that the session expired:
	 * `skipAuthRedirect` keeps a typo from sending the operator to /login.
	 */
	changePassword: (body: ChangePasswordRequest) =>
		request<void>('/api/v1/auth/password', {
			method: 'POST',
			body,
			skipAuthRedirect: true
		}),

	/** The owner resets any user; the target's sessions are revoked by the API. */
	resetUserPassword: (id: string, body: ResetPasswordRequest) =>
		request<void>(`/api/v1/users/${encodeURIComponent(id)}/password`, {
			method: 'PUT',
			body
		}),

	listProducts: (params: {
		search?: string;
		kind?: ProductKind;
		includeInactive?: boolean;
		groupId?: string;
		categoryId?: string;
		limit?: number;
		offset?: number;
	}) =>
		request<ProductList>('/api/v1/products', {
			query: {
				search: params.search,
				kind: params.kind,
				include_inactive: params.includeInactive,
				group_id: params.groupId,
				category_id: params.categoryId,
				limit: params.limit,
				offset: params.offset
			}
		}),

	getProduct: (id: string) => request<Product>(`/api/v1/products/${id}`),

	listMovements: (id: string) => request<Movement[]>(`/api/v1/products/${id}/movements`),

	listProductSupplierCosts: (id: string) =>
		request<ProductSupplierCost[]>(`/api/v1/products/${encodeURIComponent(id)}/supplier-costs`),

	setProductSupplierCostPreferred: (productId: string, supplierId: string, isPreferred: boolean) =>
		request<ProductSupplierCost>(
			`/api/v1/products/${encodeURIComponent(productId)}/supplier-costs/${encodeURIComponent(supplierId)}`,
			{ method: 'PATCH', body: { is_preferred: isPreferred } }
		),

	bulkUpdatePricing: (items: BulkPricingItemRequest[]) =>
		request<BulkUpdatePricingResponse>('/api/v1/products/bulk-pricing', {
			method: 'POST',
			body: { items }
		}),

	// --- Product mutations ---
	//
	// The server is the only validator: the wrappers send raw strings (decimals
	// stay strings per the API contract) and surface `problem.detail` on failure.
	// An empty input must arrive as `undefined`, never `''`: for `price`, the
	// paired `min_stock`/`max_stock` bounds and `sku` an omitted field means
	// "unchanged" on PATCH, and an empty string would either be a no-op (sku) or
	// a deserialization error. Stock bounds are tri-state on PATCH: omitted
	// leaves both unchanged, explicit `null` clears both, and both values set
	// them together.

	createProduct: (body: {
		kind: ProductKind;
		name: string;
		sku?: string;
		barcode?: string;
		description?: string;
		cost?: string;
		price?: string;
		markup_percent?: string;
		min_stock?: string | null;
		max_stock?: string | null;
		group_id?: string;
		category_id?: string;
		unit_id?: string;
	}) => request<IdResponse>('/api/v1/products', { method: 'POST', body }),

	// `price` and `markup_percent` state the sale price twice: sending both is a
	// 422, so a caller names one and lets the server resolve the other.
	//
	// `group_id` is tri-state and keeps the three meanings apart: `undefined`
	// leaves membership as stored, `null` removes the product from its group, a
	// uuid assigns it. `JSON.stringify` drops `undefined` and keeps `null`, so
	// the distinction survives to the wire; never coerce `null` into an omission.
	//
	// `confirm_group_sync` is the operator's consent to rewrite every sibling's
	// cost, sale price and/or category: it is sent only when that consent was
	// given, because omitted means `false` and an unconfirmed grouped edit is a 409.
	updateProduct: (
		id: string,
		body: {
			name?: string;
			sku?: string;
			barcode?: string | null;
			description?: string;
			cost?: string;
			price?: string;
			markup_percent?: string;
			min_stock?: string | null;
			max_stock?: string | null;
			is_active?: boolean;
			group_id?: string | null;
			category_id?: string | null;
			// Tri-state like `group_id`/`category_id` on the wire, but a product always
			// has a unit: the drawer omits an unchanged unit and never sends `null`
			// (the server answers 422 for it).
			unit_id?: string | null;
			confirm_group_sync?: boolean;
		}
	) => request<void>(`/api/v1/products/${id}`, { method: 'PATCH', body }),

	deactivateProduct: (id: string) =>
		request<void>(`/api/v1/products/${id}/deactivate`, { method: 'POST' }),

	// --- Product groups ---
	//
	// A group sits above the variants: one name, optional shared cost, sale price
	// and category policies, and one active flag. Membership is written through
	// `updateProduct`'s tri-state `group_id`, never through a group endpoint. The
	// server is the only validator; its `problem.detail` is the message (422 for
	// divergent costs, prices or categories, 409 for an unconfirmed shared edit).

	listProductGroups: (params: {
		search?: string;
		includeInactive?: boolean;
		limit?: number;
		offset?: number;
	}) =>
		request<ProductGroupList>('/api/v1/product-groups', {
			query: {
				search: params.search,
				include_inactive: params.includeInactive,
				limit: params.limit,
				offset: params.offset
			}
		}),

	createProductGroup: (body: {
		name: string;
		description?: string;
		share_cost?: boolean;
		share_price?: boolean;
		share_category?: boolean;
	}) => request<ProductGroup>('/api/v1/product-groups', { method: 'POST', body }),

	getProductGroup: (id: string) =>
		request<ProductGroupDetail>(`/api/v1/product-groups/${encodeURIComponent(id)}`),

	// `cost`, `price` and `category_id` only travel while the resulting
	// `share_cost`, `share_price` and `share_category` are true: a value with no
	// policy has no rule to keep the members in step, and the server answers 422
	// for that pair. The unifying category must also be active, which a cost or
	// a price has no way to be.
	updateProductGroup: (
		id: string,
		body: {
			name?: string;
			description?: string;
			share_cost?: boolean;
			share_price?: boolean;
			share_category?: boolean;
			is_active?: boolean;
			cost?: string;
			price?: string;
			category_id?: string;
		}
	) =>
		request<void>(`/api/v1/product-groups/${encodeURIComponent(id)}`, {
			method: 'PATCH',
			body
		}),

	deactivateProductGroup: (id: string) =>
		request<void>(`/api/v1/product-groups/${encodeURIComponent(id)}/deactivate`, {
			method: 'POST'
		}),

	// --- Categories ---

	listCategories: (params: {
		search?: string;
		includeInactive?: boolean;
		limit?: number;
		offset?: number;
	}) =>
		request<CategoryList>('/api/v1/categories', {
			query: {
				search: params.search,
				include_inactive: params.includeInactive,
				limit: params.limit,
				offset: params.offset
			}
		}),

	getCategory: (id: string) =>
		request<Category>(`/api/v1/categories/${encodeURIComponent(id)}`),

	createCategory: (body: CreateCategoryRequest) =>
		request<Category>('/api/v1/categories', { method: 'POST', body }),

	updateCategory: (id: string, body: UpdateCategoryRequest) =>
		request<void>(`/api/v1/categories/${encodeURIComponent(id)}`, {
			method: 'PATCH',
			body
		}),

	deactivateCategory: (id: string) =>
		request<void>(`/api/v1/categories/${encodeURIComponent(id)}/deactivate`, {
			method: 'POST'
		}),

	// --- Product units ---
	//
	// Units are data, not an enum: a handful of rows the whole collection
	// returns at once (no pagination, like wallets and payment methods), each
	// with how many products carry it. `code` and `allows_fractional` are fixed
	// at creation — sending either on PATCH is a 422 — so an update names only
	// `name` and `is_active`; deactivation and reactivation travel the same
	// PATCH, and the dedicated deactivate endpoint is the idempotent shortcut.
	// The server is the only validator; its `problem.detail` is the message
	// (422 blank/too long, 409 duplicate code/name or the `unit` fallback).

	listProductUnits: (params: { includeInactive?: boolean } = {}) =>
		request<ProductUnit[]>('/api/v1/product-units', {
			query: { include_inactive: params.includeInactive }
		}),

	getProductUnit: (id: string) =>
		request<ProductUnit>(`/api/v1/product-units/${encodeURIComponent(id)}`),

	createProductUnit: (body: CreateProductUnitRequest) =>
		request<ProductUnit>('/api/v1/product-units', { method: 'POST', body }),

	updateProductUnit: (id: string, body: UpdateProductUnitRequest) =>
		request<void>(`/api/v1/product-units/${encodeURIComponent(id)}`, {
			method: 'PATCH',
			body
		}),

	deactivateProductUnit: (id: string) =>
		request<void>(`/api/v1/product-units/${encodeURIComponent(id)}/deactivate`, {
			method: 'POST'
		}),

	/**
	 * Group-aware catalog search: a hit carries its group equivalents. It also
	 * takes the catalogue's own filters: `kind` narrows to products or services
	 * (a group is made of product variants, so `service` returns no group) and
	 * `includeInactive` offers deactivated items too.
	 */
	searchCatalog: (params: {
		search?: string;
		kind?: ProductKind;
		includeInactive?: boolean;
		limit?: number;
		offset?: number;
	}) =>
		request<CatalogSearch>('/api/v1/products/search', {
			query: {
				search: params.search,
				kind: params.kind,
				include_inactive: params.includeInactive,
				limit: params.limit,
				offset: params.offset
			}
		}),

	// --- Customers ---
	//
	// The registry a sale may point at. `tax_id`, `email` and `phone` are
	// optional free text: an empty input is `undefined`, never `''` — on POST an
	// omitted field means "absent", and on PATCH the server COALESCEs, so a null
	// means "unchanged" (an optional field can be replaced, not cleared). The
	// server is the only validator; its `problem.detail` is the error message.

	listCustomers: (params: {
		search?: string;
		includeInactive?: boolean;
		limit?: number;
		offset?: number;
	}) =>
		request<CustomerList>('/api/v1/customers', {
			query: {
				search: params.search,
				include_inactive: params.includeInactive,
				limit: params.limit,
				offset: params.offset
			}
		}),

	getCustomer: (id: string) => request<Customer>(`/api/v1/customers/${id}`),

	createCustomer: (body: {
		name: string;
		tax_id?: string;
		email?: string;
		phone?: string;
		credit_limit?: string | null;
		payment_term_days?: number | null;
	}) => request<CustomerId>('/api/v1/customers', { method: 'POST', body }),

	updateCustomer: (
		id: string,
		body: {
			name?: string;
			tax_id?: string;
			email?: string;
			phone?: string;
			credit_limit?: string | null;
			payment_term_days?: number | null;
			is_active?: boolean;
		}
	) => request<void>(`/api/v1/customers/${id}`, { method: 'PATCH', body }),

	deactivateCustomer: (id: string) =>
		request<void>(`/api/v1/customers/${id}/deactivate`, { method: 'POST' }),

	// --- Suppliers ---
	//
	// Registry mirrored from customers: `tax_id`, `email` and `phone` are
	// optional, blank inputs travel as `undefined`, `credit_limit` is tri-state
	// on PATCH (`undefined` = unchanged, `null` = unlimited), and the server is
	// the only validator.

	listSuppliers: (params: {
		search?: string;
		includeInactive?: boolean;
		limit?: number;
		offset?: number;
	}) =>
		request<SupplierList>('/api/v1/suppliers', {
			query: {
				search: params.search,
				include_inactive: params.includeInactive,
				limit: params.limit,
				offset: params.offset
			}
		}),

	getSupplier: (id: string) => request<Supplier>(`/api/v1/suppliers/${encodeURIComponent(id)}`),

	listSupplierProductCosts: (id: string) =>
		request<SupplierProductCost[]>(`/api/v1/suppliers/${encodeURIComponent(id)}/product-costs`),

	createSupplier: (body: {
		name: string;
		tax_id?: string;
		email?: string;
		phone?: string;
		credit_limit?: string | null;
		payment_term_days?: number | null;
	}) => request<SupplierId>('/api/v1/suppliers', { method: 'POST', body }),

	updateSupplier: (
		id: string,
		body: {
			name?: string;
			tax_id?: string;
			email?: string;
			phone?: string;
			credit_limit?: string | null;
			payment_term_days?: number | null;
			is_active?: boolean;
		}
	) => request<void>(`/api/v1/suppliers/${encodeURIComponent(id)}`, { method: 'PATCH', body }),

	deactivateSupplier: (id: string) =>
		request<void>(`/api/v1/suppliers/${encodeURIComponent(id)}/deactivate`, { method: 'POST' }),

	// --- Purchases ---
	//
	// Persisted draft-to-confirm purchases mirroring sales. Item mutations return
	// the recalculated full purchase; completion records stock inflows, optional
	// wallet outflows, and optional on-account payables atomically on the server.

	openPurchaseDraft: () => request<PurchaseDraft>('/api/v1/purchases/draft', { method: 'POST' }),

	listPurchases: (params: {
		status?: PurchaseStatus;
		supplierId?: string;
		supplierSearch?: string;
		productSearch?: string;
		limit?: number;
		offset?: number;
	}) =>
		request<PurchaseList>('/api/v1/purchases', {
			query: {
				status: params.status,
				supplier_id: params.supplierId,
				supplier_search: params.supplierSearch?.trim() || undefined,
				product_search: params.productSearch?.trim() || undefined,
				limit: params.limit,
				offset: params.offset
			}
		}),

	getPurchase: (id: string) => request<Purchase>(`/api/v1/purchases/${encodeURIComponent(id)}`),

	setPurchaseSupplier: (purchaseId: string, supplierId: string | null) =>
		request<void>(`/api/v1/purchases/${encodeURIComponent(purchaseId)}/supplier`, {
			method: 'PUT',
			body: { supplier_id: supplierId }
		}),

	setPurchaseDate: (purchaseId: string, purchaseDate: string) =>
		request<void>(`/api/v1/purchases/${encodeURIComponent(purchaseId)}/date`, {
			method: 'PUT',
			body: { purchase_date: purchaseDate }
		}),

	/** Set or clear the draft's reference to the supplier's own document. */
	setPurchaseExternalReference: (purchaseId: string, externalReference: string | null) =>
		request<void>(`/api/v1/purchases/${encodeURIComponent(purchaseId)}/external-reference`, {
			method: 'PUT',
			body: { external_reference: externalReference }
		}),

	/** Set or clear the draft's payment due date (`YYYY-MM-DD`, or `null` to clear). */
	setPurchaseDueDate: (purchaseId: string, dueDate: string | null) =>
		request<void>(`/api/v1/purchases/${encodeURIComponent(purchaseId)}/due-date`, {
			method: 'PUT',
			body: { due_date: dueDate }
		}),

	addPurchaseItem: (purchaseId: string, productId: string, quantity: string, unitCost: string) =>
		request<Purchase>(`/api/v1/purchases/${encodeURIComponent(purchaseId)}/items`, {
			method: 'POST',
			body: { product_id: productId, quantity, unit_cost: unitCost }
		}),

	setPurchaseItem: (purchaseId: string, productId: string, quantity: string, unitCost: string) =>
		request<Purchase>(
			`/api/v1/purchases/${encodeURIComponent(purchaseId)}/items/${encodeURIComponent(productId)}`,
			{
				method: 'PUT',
				body: { quantity, unit_cost: unitCost }
			}
		),

	removePurchaseItem: (purchaseId: string, productId: string) =>
		request<Purchase>(
			`/api/v1/purchases/${encodeURIComponent(purchaseId)}/items/${encodeURIComponent(productId)}`,
			{ method: 'DELETE' }
		),

	completePurchase: (
		purchaseId: string,
		payments: PurchasePayment[],
		note?: string,
		onAccount?: string,
		purchaseDate?: string,
		externalReference?: string,
		dueDate?: string | null,
		idempotencyKey?: string
	) => {
		const body: {
			payments: PurchasePayment[];
			idempotency_key?: string;
			note?: string;
			on_account?: string;
			purchase_date?: string;
			external_reference?: string;
			due_date?: string | null;
		} = { payments };
		if (idempotencyKey !== undefined) body.idempotency_key = idempotencyKey;
		if (note) body.note = note;
		if (onAccount !== undefined) body.on_account = onAccount;
		if (purchaseDate) body.purchase_date = purchaseDate;
		// Omitted keeps the draft's reference; a string (even empty) overrides it.
		if (externalReference !== undefined) body.external_reference = externalReference;
		// Tri-state: omitted keeps the draft's due date; null clears it; YYYY-MM-DD overrides it.
		if (dueDate !== undefined) body.due_date = dueDate;
		return request<CompletedPurchase>(
			`/api/v1/purchases/${encodeURIComponent(purchaseId)}/complete`,
			{
				method: 'POST',
				body
			}
		);
	},

	cancelPurchase: (purchaseId: string) =>
		request<void>(`/api/v1/purchases/${encodeURIComponent(purchaseId)}/cancel`, {
			method: 'POST'
		}),

	// --- Purchase orders (Pedidos) ---
	//
	// Pedidos are their own document, separate from purchases. Decimals travel
	// as strings; every item mutation returns the recalculated full order.

	getPurchaseOrderGenerationPreview: () =>
		request<GenerationPreview>('/api/v1/purchase-orders/generation-preview'),

	listPurchaseOrders: (params: { limit?: number; offset?: number } = {}) =>
		request<PurchaseOrderList>('/api/v1/purchase-orders', {
			query: { limit: params.limit, offset: params.offset }
		}),

	getPurchaseOrder: (id: string) =>
		request<PurchaseOrder>(`/api/v1/purchase-orders/${encodeURIComponent(id)}`),

	createPurchaseOrders: (lines: CreatePurchaseOrderLineRequest[]) =>
		request<CreatePurchaseOrdersResponse>('/api/v1/purchase-orders', {
			method: 'POST',
			body: { lines }
		}),

	updatePurchaseOrderNote: (id: string, note: string | null) =>
		request<PurchaseOrder>(`/api/v1/purchase-orders/${encodeURIComponent(id)}`, {
			method: 'PATCH',
			body: { note }
		}),

	addPurchaseOrderItem: (id: string, body: AddPurchaseOrderItemRequest) =>
		request<PurchaseOrder>(`/api/v1/purchase-orders/${encodeURIComponent(id)}/items`, {
			method: 'POST',
			body
		}),

	updatePurchaseOrderItem: (
		id: string,
		itemId: string,
		body: UpdatePurchaseOrderItemRequest
	) =>
		request<PurchaseOrder>(
			`/api/v1/purchase-orders/${encodeURIComponent(id)}/items/${encodeURIComponent(itemId)}`,
			{ method: 'PATCH', body }
		),

	removePurchaseOrderItem: (id: string, itemId: string) =>
		request<PurchaseOrder>(
			`/api/v1/purchase-orders/${encodeURIComponent(id)}/items/${encodeURIComponent(itemId)}`,
			{ method: 'DELETE' }
		),

	confirmPurchaseOrder: (id: string) =>
		request<PurchaseOrder>(`/api/v1/purchase-orders/${encodeURIComponent(id)}/confirm`, {
			method: 'POST'
		}),

	discardPurchaseOrder: (id: string) =>
		request<void>(`/api/v1/purchase-orders/${encodeURIComponent(id)}`, { method: 'DELETE' }),

	cancelPurchaseOrder: (id: string) =>
		request<PurchaseOrder>(`/api/v1/purchase-orders/${encodeURIComponent(id)}/cancel`, {
			method: 'POST'
		}),

	convertPurchaseOrder: (id: string) =>
		request<PurchaseOrder>(`/api/v1/purchase-orders/${encodeURIComponent(id)}/convert`, {
			method: 'POST'
		}),

	// --- Customer accounts ---
	//
	// Debt ledger, receipts, credit refunds, and receivables.
	// Amounts travel as decimal strings; the server owns every invariant.

	getCustomerAccount: (
		customerId: string,
		params?: { limit?: number; offset?: number; order?: StatementOrder }
	) =>
		request<CustomerAccount>(`/api/v1/customers/${encodeURIComponent(customerId)}/account`, {
			query: { limit: params?.limit, offset: params?.offset, order: params?.order }
		}),

	getCustomerUnpaidSales: (customerId: string) =>
		request<CustomerUnpaidSales>(
			`/api/v1/customers/${encodeURIComponent(customerId)}/unpaid-sales`
		),

	listCustomerReceipts: (customerId: string, limit?: number) =>
		request<ReceiptLog[]>(`/api/v1/customers/${encodeURIComponent(customerId)}/receipts`, {
			query: { limit }
		}),

	/// One collection by ledger entry id, however old it is.
	getCustomerReceipt: (customerId: string, receiptId: string) =>
		request<ReceiptLog>(
			`/api/v1/customers/${encodeURIComponent(customerId)}/receipts/${encodeURIComponent(receiptId)}`
		),

	collectCustomerReceipt: (customerId: string, body: CollectReceiptRequest) =>
		request<Receipt>(`/api/v1/customers/${encodeURIComponent(customerId)}/receipts`, {
			method: 'POST',
			body
		}),

	getCustomerPriceUpdatePreview: (customerId: string) =>
		request<CustomerPriceUpdatePreview>(
			`/api/v1/customers/${encodeURIComponent(customerId)}/price-updates/preview`
		),

	emitCustomerDebitNotes: (
		customerId: string,
		body: EmitCustomerDebitNotesRequest,
		idempotencyKey?: string
	) => {
		const payload: EmitCustomerDebitNotesRequest =
			idempotencyKey !== undefined ? { ...body, idempotency_key: idempotencyKey } : body;
		return request<EmitCustomerDebitNotesResponse>(
			`/api/v1/customers/${encodeURIComponent(customerId)}/debit-notes`,
			{ method: 'POST', body: payload }
		);
	},

	getCustomerDebitNote: (customerId: string, debitNoteId: string) =>
		request<DebitNote>(
			`/api/v1/customers/${encodeURIComponent(customerId)}/debit-notes/${encodeURIComponent(debitNoteId)}`
		),

	reverseCustomerDebitNote: (
		customerId: string,
		debitNoteId: string,
		body: ReverseDebitNoteRequest,
		idempotencyKey?: string
	) => {
		const payload: ReverseDebitNoteRequest =
			idempotencyKey !== undefined ? { ...body, idempotency_key: idempotencyKey } : body;
		return request<DebitNote>(
			`/api/v1/customers/${encodeURIComponent(customerId)}/debit-notes/${encodeURIComponent(debitNoteId)}/reverse`,
			{ method: 'POST', body: payload }
		);
	},

	getBatchPriceUpdatePreview: () =>
		request<BatchPriceUpdatePreview>('/api/v1/accounts/receivables/price-updates/preview'),

	applyBatchPriceUpdates: (
		body: ApplyBatchPriceUpdatesRequest,
		idempotencyKey?: string
	) => {
		const payload: ApplyBatchPriceUpdatesRequest =
			idempotencyKey !== undefined ? { ...body, idempotency_key: idempotencyKey } : body;
		return request<ApplyBatchPriceUpdatesResponse>(
			'/api/v1/accounts/receivables/price-updates/apply',
			{ method: 'POST', body: payload }
		);
	},

	refundCustomerCredit: (customerId: string, body: RefundCreditRequest) =>
		request<CreditRefund>(`/api/v1/customers/${encodeURIComponent(customerId)}/credit-refunds`, {
			method: 'POST',
			body
		}),

	getReceivables: (params?: { limit?: number; offset?: number; search?: string }) =>
		request<Receivables>('/api/v1/accounts/receivables', {
			query: { limit: params?.limit, offset: params?.offset, search: params?.search }
		}),

	// --- Supplier accounts ---
	//
	// Payables ledger, supplier payments, credit refunds, and aging report.
	// Amounts travel as decimal strings; the server owns every invariant.

	getSupplierAccount: (
		supplierId: string,
		params?: { limit?: number; offset?: number; order?: StatementOrder }
	) =>
		request<SupplierAccount>(`/api/v1/suppliers/${encodeURIComponent(supplierId)}/account`, {
			query: { limit: params?.limit, offset: params?.offset, order: params?.order }
		}),

	listSupplierPayments: (supplierId: string, limit?: number) =>
		request<SupplierPaymentLog[]>(`/api/v1/suppliers/${encodeURIComponent(supplierId)}/payments`, {
			query: { limit }
		}),

	/// One supplier payment by ledger entry id, however old it is.
	getSupplierPayment: (supplierId: string, paymentId: string) =>
		request<SupplierPaymentLog>(
			`/api/v1/suppliers/${encodeURIComponent(supplierId)}/payments/${encodeURIComponent(paymentId)}`
		),

	recordSupplierPayment: (supplierId: string, body: RecordSupplierPaymentRequest) =>
		request<SupplierPayment>(`/api/v1/suppliers/${encodeURIComponent(supplierId)}/payments`, {
			method: 'POST',
			body
		}),

	refundSupplierCredit: (supplierId: string, body: RefundSupplierCreditRequest) =>
		request<SupplierCreditRefund>(
			`/api/v1/suppliers/${encodeURIComponent(supplierId)}/credit-refunds`,
			{
				method: 'POST',
				body
			}
		),

	getPayables: (params?: { limit?: number; offset?: number; search?: string }) =>
		request<Payables>('/api/v1/accounts/payables', {
			query: { limit: params?.limit, offset: params?.offset, search: params?.search }
		}),

	// --- Wallets and payment methods ---
	//
	// Money stays a string all the way to the API and back. Inactive rows are
	// requested only by settings, which must be able to bring them back; the
	// POS never asks for them. The server validates amounts and totals.

	listWallets: (includeInactive = false) =>
		request<Wallet[]>('/api/v1/wallets', {
			query: { include_inactive: includeInactive || undefined }
		}),

	createWallet: (name: string) =>
		request<IdResponse>('/api/v1/wallets', { method: 'POST', body: { name } }),

	updateWallet: (
		id: string,
		body: { name?: string; is_active?: boolean }
	) => request<void>(`/api/v1/wallets/${id}`, { method: 'PATCH', body }),

	listWalletMovements: (id: string, limit = 50) =>
		request<WalletMovement[]>(`/api/v1/wallets/${id}/movements`, { query: { limit } }),

	recordWalletMovement: (
		id: string,
		body: { kind: WalletMovementKind; amount: string; note?: string }
	) =>
		request<IdResponse>(`/api/v1/wallets/${id}/movements`, {
			method: 'POST',
			body
		}),

	listPaymentMethods: (includeInactive = false) =>
		request<PaymentMethod[]>('/api/v1/payment-methods', {
			query: { include_inactive: includeInactive || undefined }
		}),

	createPaymentMethod: (body: { name: string; wallet_id: string }) =>
		request<IdResponse>('/api/v1/payment-methods', { method: 'POST', body }),

	updatePaymentMethod: (
		id: string,
		body: { name?: string; wallet_id?: string; is_active?: boolean }
	) => request<void>(`/api/v1/payment-methods/${id}`, { method: 'PATCH', body }),

	// --- Operational payments ---
	//
	// Unified read-only feed of operational cash/bank inflows and outflows
	// across sales, purchases, account settlements, and refunds.

	listOperationalPayments: (params?: {
		kind?: OperationalPaymentKind;
		direction?: PaymentDirection;
		walletId?: string;
		paymentMethodId?: string;
		customerId?: string;
		supplierId?: string;
		from?: string;
		to?: string;
		q?: string;
		limit?: number;
		offset?: number;
	}) =>
		request<OperationalPaymentsPage>('/api/v1/payments', {
			query: {
				kind: params?.kind,
				direction: params?.direction,
				wallet_id: params?.walletId,
				payment_method_id: params?.paymentMethodId,
				customer_id: params?.customerId,
				supplier_id: params?.supplierId,
				from: params?.from,
				to: params?.to,
				q: params?.q?.trim() || undefined,
				limit: params?.limit,
				offset: params?.offset
			}
		}),

	getOperationalPayment: (id: string) =>
		request<OperationalPaymentDetail>(`/api/v1/payments/${encodeURIComponent(id)}`),

	reversePayment: (id: string, body: ReversePaymentRequest) =>
		request<OperationalPaymentDetail>(`/api/v1/payments/${encodeURIComponent(id)}/reverse`, {
			method: 'POST',
			body
		}),

	// --- Expenses ---
	//
	// Expense categories are owner-managed; operational endpoints let owners
	// and managers record expenses and payments. Decimals travel as strings.
	// `updateExpense` keeps the tri-state metadata: `undefined` leaves a field
	// unchanged, `null` clears it, a trimmed string sets it.

	listExpenseCategories: (includeInactive = false) =>
		request<ExpenseCategoryList>('/api/v1/expense-categories', {
			query: { include_inactive: includeInactive || undefined }
		}),

	createExpenseCategory: (body: CreateExpenseCategoryRequest) =>
		request<ExpenseCategory>('/api/v1/expense-categories', { method: 'POST', body }),

	updateExpenseCategory: (id: string, body: UpdateExpenseCategoryRequest) =>
		request<ExpenseCategory>(`/api/v1/expense-categories/${encodeURIComponent(id)}`, {
			method: 'PATCH',
			body
		}),

	listExpenses: (params: ExpenseListParams = {}) =>
		request<ExpenseList>('/api/v1/expenses', {
			query: {
				q: params.q?.trim() || undefined,
				category_id: params.category_id?.trim() || undefined,
				supplier_id: params.supplier_id?.trim() || undefined,
				status: params.status ?? undefined,
				overdue: params.overdue ?? undefined,
				date_from: params.date_from?.trim() || undefined,
				date_to: params.date_to?.trim() || undefined,
				limit:
					typeof params.limit === 'number' &&
					Number.isSafeInteger(params.limit) &&
					params.limit > 0
						? params.limit
						: undefined,
				before_id: params.before_id?.trim() || undefined
			}
		}),

	createExpense: (body: CreateExpenseInput) =>
		request<Expense>('/api/v1/expenses', { method: 'POST', body }),

	getExpense: (id: string) =>
		request<Expense>(`/api/v1/expenses/${encodeURIComponent(id)}`),

	updateExpense: (id: string, body: UpdateExpenseInput) =>
		request<Expense>(`/api/v1/expenses/${encodeURIComponent(id)}`, {
			method: 'PATCH',
			body
		}),

	payExpense: (id: string, body: PayExpenseInput) =>
		request<Expense>(`/api/v1/expenses/${encodeURIComponent(id)}/payments`, {
			method: 'POST',
			body
		}),

	voidExpense: (id: string, body: VoidExpenseInput) =>
		request<Expense>(`/api/v1/expenses/${encodeURIComponent(id)}/void`, {
			method: 'POST',
			body
		}),

	getExpensesSummary: (params: { date_from?: string; date_to?: string } = {}) =>
		request<ExpensesSummary>('/api/v1/expenses/summary', {
			query: {
				date_from: params.date_from?.trim() || undefined,
				date_to: params.date_to?.trim() || undefined
			}
		}),

	// --- Payroll ---
	//
	// Owner-only employee profiles, settlements, advances, payments and voids.
	// Decimals travel as canonical two-decimal strings.

	listPayrollProfiles: (params: PayrollProfileListParams = {}) =>
		request<PayrollProfileList>('/api/v1/payroll/profiles', {
			query: {
				q: params.q?.trim() || undefined,
				include_inactive: params.include_inactive || undefined
			}
		}),

	createPayrollProfile: (body: CreatePayrollProfileRequest) =>
		request<PayrollProfile>('/api/v1/payroll/profiles', { method: 'POST', body }),

	getPayrollProfile: (id: string) =>
		request<PayrollProfile>(`/api/v1/payroll/profiles/${encodeURIComponent(id)}`),

	updatePayrollProfile: (id: string, body: UpdatePayrollProfileRequest) =>
		request<PayrollProfile>(`/api/v1/payroll/profiles/${encodeURIComponent(id)}`, {
			method: 'PATCH',
			body
		}),

	getPayrollProfileLedger: (id: string, params: PayrollLedgerParams = {}) =>
		request<PayrollProfileLedger>(`/api/v1/payroll/profiles/${encodeURIComponent(id)}/ledger`, {
			query: {
				limit:
					typeof params.limit === 'number' &&
					Number.isSafeInteger(params.limit) &&
					params.limit > 0
						? params.limit
						: undefined,
				before_id: params.before_id?.trim() || undefined
			}
		}),

	recordPayrollProfilePayment: (id: string, body: RecordPayrollProfilePaymentRequest) =>
		request<PayrollProfilePayment>(
			`/api/v1/payroll/profiles/${encodeURIComponent(id)}/payments`,
			{
				method: 'POST',
				body
			}
		),

	listPayrollSettlements: (params: PayrollSettlementListParams = {}) =>
		request<PayrollSettlementList>('/api/v1/payroll/settlements', {
			query: {
				q: params.q?.trim() || undefined,
				payroll_profile_id: params.payroll_profile_id?.trim() || undefined,
				status: params.status ?? undefined,
				overdue_only: params.overdue_only ?? undefined,
				date_from: params.date_from?.trim() || undefined,
				date_to: params.date_to?.trim() || undefined,
				limit:
					typeof params.limit === 'number' &&
					Number.isSafeInteger(params.limit) &&
					params.limit > 0
						? params.limit
						: undefined,
				before_id: params.before_id?.trim() || undefined
			}
		}),

	createPayrollSettlement: (body: CreatePayrollSettlementRequest) =>
		request<PayrollSettlement>('/api/v1/payroll/settlements', { method: 'POST', body }),

	getPayrollSettlement: (id: string) =>
		request<PayrollSettlement>(`/api/v1/payroll/settlements/${encodeURIComponent(id)}`),

	updatePayrollSettlement: (id: string, body: UpdatePayrollSettlementRequest) =>
		request<PayrollSettlement>(`/api/v1/payroll/settlements/${encodeURIComponent(id)}`, {
			method: 'PATCH',
			body
		}),

	recordPayrollSettlementPayment: (id: string, body: RecordPayrollSettlementPaymentRequest) =>
		request<PayrollSettlement>(
			`/api/v1/payroll/settlements/${encodeURIComponent(id)}/payments`,
			{
				method: 'POST',
				body
			}
		),

	voidPayrollSettlement: (id: string, body: VoidPayrollSettlementRequest) =>
		request<PayrollSettlement>(`/api/v1/payroll/settlements/${encodeURIComponent(id)}/void`, {
			method: 'POST',
			body
		}),

	// --- Sales ---
	//
	// Every mutation returns the complete recalculated sale. The client only
	// displays the server response; it does not add or validate totals.

	openDraft: () => request<Draft>('/api/v1/sales/draft', { method: 'POST' }),

	getSale: (id: string) => request<Sale>(`/api/v1/sales/${id}`),

	addItem: (saleId: string, productId: string, quantity: string) =>
		request<Sale>(`/api/v1/sales/${saleId}/items`, {
			method: 'POST',
			body: { product_id: productId, quantity }
		}),

	setItemQuantity: (saleId: string, productId: string, quantity: string) =>
		request<Sale>(`/api/v1/sales/${saleId}/items/${productId}`, {
			method: 'PUT',
			body: { quantity }
		}),

	removeItem: (saleId: string, productId: string) =>
		request<Sale>(`/api/v1/sales/${saleId}/items/${productId}`, {
			method: 'DELETE'
		}),

	completeSale: (
		saleId: string,
		payments: SalePayment[],
		onAccount?: string,
		dueDate?: string | null,
		idempotencyKey?: string
	) => {
		const body: {
			payments: SalePayment[];
			idempotency_key?: string;
			on_account?: string;
			due_date?: string | null;
		} = { payments };
		if (idempotencyKey !== undefined) body.idempotency_key = idempotencyKey;
		if (onAccount !== undefined) body.on_account = onAccount;
		// Tri-state: omitted keeps the draft's due date; null clears it; YYYY-MM-DD overrides it.
		if (dueDate !== undefined) body.due_date = dueDate;
		return request<CompletedSale>(`/api/v1/sales/${saleId}/complete`, {
			method: 'POST',
			body
		});
	},

	// The one sale mutation that answers 204 instead of the recalculated sale:
	// the screen re-reads the sale afterwards. `customer_id` is always present
	// in the body — an omitted field is a 422 by design, and `null` is the only
	// way to clear the customer.
	setSaleCustomer: (saleId: string, customerId: string | null) =>
		request<void>(`/api/v1/sales/${encodeURIComponent(saleId)}/customer`, {
			method: 'PUT',
			body: { customer_id: customerId }
		}),

	/** Set or clear the draft's payment due date (`YYYY-MM-DD`, or `null` to clear). */
	setSaleDueDate: (saleId: string, dueDate: string | null) =>
		request<void>(`/api/v1/sales/${encodeURIComponent(saleId)}/due-date`, {
			method: 'PUT',
			body: { due_date: dueDate }
		}),

	cancelSale: (saleId: string) =>
		request<void>(`/api/v1/sales/${saleId}/cancel`, { method: 'POST' }),

	// --- Credit notes ---
	//
	// A return sends a reason, quantities and an optional idempotency key: a
	// repeated create with the same key and sale returns the first note. The
	// note's prices, total and refunds come back from the server; the client
	// never calculates them.

	listSales: (params?: { limit?: number; offset?: number }) =>
		request<SaleList>('/api/v1/sales', {
			query: { limit: params?.limit, offset: params?.offset }
		}),

	saleCreditNotes: (saleId: string) =>
		request<SaleCreditNotes>(`/api/v1/sales/${encodeURIComponent(saleId)}/credit-notes`),

	createCreditNote: (saleId: string, body: CreateCreditNoteRequest) =>
		request<CreditNote>(`/api/v1/sales/${encodeURIComponent(saleId)}/credit-notes`, {
			method: 'POST',
			body
		}),

	reverseCreditNote: (id: string, body: ReverseCreditNoteRequest) =>
		request<CreditNote>(`/api/v1/credit-notes/${encodeURIComponent(id)}/reverse`, {
			method: 'POST',
			body
		}),

	// --- Purchase returns ---

	purchaseReturns: (purchaseId: string) =>
		request<PurchaseReturnsSummary>(`/api/v1/purchases/${encodeURIComponent(purchaseId)}/returns`),

	createPurchaseReturn: (purchaseId: string, body: CreatePurchaseReturnRequest) =>
		request<PurchaseReturn>(`/api/v1/purchases/${encodeURIComponent(purchaseId)}/returns`, {
			method: 'POST',
			body
		}),

	reversePurchaseReturn: (id: string, body: ReversePurchaseReturnRequest) =>
		request<PurchaseReturn>(`/api/v1/purchase-returns/${encodeURIComponent(id)}/reverse`, {
			method: 'POST',
			body
		}),

	// --- Stock adjustments ---
	//
	// Auditable, reversible stock documents. Loss-type reasons lock every line
	// to `out`; only `count_correction` accepts both directions. Quantities and
	// cost snapshots are formatted by the server; the client displays them.

	listStockAdjustments: (params: StockAdjustmentListParams = {}) =>
		request<StockAdjustmentList>('/api/v1/stock-adjustments', {
			query: {
				reason: params.reason ?? undefined,
				status: params.status ?? undefined,
				product_id: params.product_id?.trim() || undefined,
				from: params.from?.trim() || undefined,
				to: params.to?.trim() || undefined,
				q: params.q?.trim() || undefined,
				limit:
					typeof params.limit === 'number' &&
					Number.isSafeInteger(params.limit) &&
					params.limit > 0
						? params.limit
						: undefined,
				offset:
					typeof params.offset === 'number' &&
					Number.isSafeInteger(params.offset) &&
					params.offset >= 0
						? params.offset
						: undefined
			}
		}),

	getStockAdjustment: (id: string) =>
		request<StockAdjustmentDetail>(`/api/v1/stock-adjustments/${encodeURIComponent(id)}`),

	createStockAdjustment: (body: CreateStockAdjustmentRequest) =>
		request<StockAdjustmentDetail>('/api/v1/stock-adjustments', {
			method: 'POST',
			body
		}),

	reverseStockAdjustment: (id: string, body: ReverseStockAdjustmentRequest) =>
		request<StockAdjustmentDetail>(
			`/api/v1/stock-adjustments/${encodeURIComponent(id)}/reverse`,
			{ method: 'POST', body }
		)
};
