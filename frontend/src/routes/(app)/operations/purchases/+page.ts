import {
	api,
	ApiError,
	type PaymentMethod,
	type Purchase,
	type PurchaseReturn,
	type PurchaseReturnsSummary,
	type PurchaseStatus,
	type Supplier
} from '$lib/api/client';
import { ledgerReturnsByPurchaseId, ledgerSummariesByPurchaseId } from '$lib/purchases-ledger';

const PAGE_SIZE = 25;

function parseStatus(raw: string | null): PurchaseStatus | undefined {
	if (raw === 'completed' || raw === 'draft') return raw;
	if (raw === 'all') return undefined;
	return 'completed';
}

export async function load({ url }: { url: URL }) {
	const rawStatus = url.searchParams.get('status');
	const statusFilter = parseStatus(rawStatus);
	const statusTab = rawStatus === 'all' ? 'all' : (statusFilter ?? 'completed');
	const supplierSearch = url.searchParams.get('supplier_search')?.trim() ?? '';
	const productSearch = url.searchParams.get('product_search')?.trim() ?? '';
	const page = Math.max(1, Number(url.searchParams.get('page') ?? '1') || 1);
	const selectedPurchaseId = url.searchParams.get('id') || null;
	const selectedReturnId = url.searchParams.get('return') || null;

	const [draftRef, history, suppliersList, methods] = await Promise.all([
		api.openPurchaseDraft(),
		api.listPurchases({
			status: statusFilter,
			supplierSearch: supplierSearch || undefined,
			productSearch: productSearch || undefined,
			limit: PAGE_SIZE,
			offset: (page - 1) * PAGE_SIZE
		}),
		api.listSuppliers({ includeInactive: false, limit: 200, offset: 0 }),
		api.listPaymentMethods(false)
	]);

	const draft = await api.getPurchase(draftRef.id);
	const total = history.total ?? 0;
	const historyItems = history.items ?? [];

	// A document deep link names one purchase outside the loaded history page.
	// A missing or unreachable purchase opens no drawer instead of failing the list.
	let selectedPurchase: Purchase | null = null;
	let selectedReturnResult: PromiseSettledResult<PurchaseReturnsSummary> | null = null;
	if (selectedPurchaseId) {
		const [purchaseResult, returnsResult] = await Promise.allSettled([
			api.getPurchase(selectedPurchaseId),
			api.purchaseReturns(selectedPurchaseId)
		]);
		if (purchaseResult.status === 'fulfilled') selectedPurchase = purchaseResult.value;
		if (returnsResult.status === 'fulfilled') selectedReturnResult = returnsResult;
	}

	// Issued returns nested under their purchase in the ledger, mirroring the
	// supplier drawer. Only completed purchases can have returns; a failed
	// lookup omits that purchase instead of breaking the page.
	const returnResults = await Promise.allSettled(
		historyItems
			.filter((purchase) => purchase.status === 'completed')
			.map((purchase) => api.purchaseReturns(purchase.id))
	);
	const allReturnResults = selectedReturnResult
		? [...returnResults, selectedReturnResult]
		: returnResults;
	const returnsByPurchaseId = ledgerReturnsByPurchaseId(allReturnResults);
	const summariesByPurchaseId = ledgerSummariesByPurchaseId(allReturnResults);

	let selectedSupplier: Supplier | null = null;
	if (draft.supplier_id) {
		selectedSupplier = suppliersList.items.find((s) => s.id === draft.supplier_id) ?? null;
		if (!selectedSupplier) {
			try {
				selectedSupplier = await api.getSupplier(draft.supplier_id);
			} catch (error) {
				if (!(error instanceof ApiError && error.status === 404)) throw error;
			}
		}
	}

	return {
		draft,
		selectedSupplier,
		selectedPurchase,
		selectedReturnId,
		statusTab,
		supplierSearch,
		productSearch,
		page,
		historyItems,
		returnsByPurchaseId,
		summariesByPurchaseId,
		limit: history.limit ?? PAGE_SIZE,
		offset: history.offset ?? 0,
		total,
		lastPage: Math.max(1, Math.ceil(total / (history.limit ?? PAGE_SIZE))),
		suppliers: suppliersList.items ?? [],
		methods: methods.filter((method) => method.is_active && method.wallet_is_active)
	} satisfies {
		draft: Purchase;
		selectedSupplier: Supplier | null;
		selectedPurchase: Purchase | null;
		selectedReturnId: string | null;
		statusTab: string;
		supplierSearch: string;
		productSearch: string;
		page: number;
		historyItems: Purchase[];
		returnsByPurchaseId: Record<string, PurchaseReturn[]>;
		summariesByPurchaseId: Record<string, PurchaseReturnsSummary>;
		limit: number;
		offset: number;
		total: number;
		lastPage: number;
		suppliers: Supplier[];
		methods: PaymentMethod[];
	};
}
