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
import {
	resolveWorkspaceDraft,
	type LinkedDraftUnavailable
} from './draft-workspace.ts';

const PAGE_SIZE = 25;

function parseStatus(raw: string | null): PurchaseStatus | undefined {
	if (raw === 'completed' || raw === 'draft') return raw;
	if (raw === 'all') return undefined;
	return 'completed';
}

/**
 * Load the purchase draft the workspace edits. `?draft=<uuid>` opens a linked
 * conversion draft from a confirmed Pedido; otherwise the operator's manual
 * open draft is reused exactly as before. A requested linked draft that is
 * missing, invalid or no longer a draft returns an explicit unavailable state
 * instead of silently substituting the manual draft.
 */
async function loadWorkspaceDraft(url: URL) {
	return resolveWorkspaceDraft(url.searchParams.get('draft'), {
		getPurchase: (id) => api.getPurchase(id),
		openManualDraft: async () => {
			const draftRef = await api.openPurchaseDraft();
			return api.getPurchase(draftRef.id);
		},
		isInvalidRequest: (error) => error instanceof ApiError && error.status === 400,
		isNotFound: (error) => error instanceof ApiError && error.status === 404
	});
}

export async function load({ url }: { url: URL }) {
	const rawStatus = url.searchParams.get('status');
	const statusFilter = parseStatus(rawStatus);
	const statusTab = rawStatus === 'all' ? 'all' : (statusFilter ?? 'completed');
	const supplierSearch = url.searchParams.get('supplier_search')?.trim() ?? '';
	const productSearch = url.searchParams.get('product_search')?.trim() ?? '';
	const page = Math.max(1, Number(url.searchParams.get('page') ?? '1') || 1);

	const [workspaceDraft, history, suppliersList, methods] = await Promise.all([
		loadWorkspaceDraft(url),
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
	const total = history.total ?? 0;
	const historyItems = history.items ?? [];

	// Issued returns nested under their purchase in the ledger, mirroring the
	// supplier drawer. Only completed purchases can have returns; a failed
	// lookup omits that purchase instead of breaking the page.
	const returnResults = await Promise.allSettled(
		historyItems
			.filter((purchase) => purchase.status === 'completed')
			.map((purchase) => api.purchaseReturns(purchase.id))
	);
	const returnsByPurchaseId = ledgerReturnsByPurchaseId(returnResults);
	const summariesByPurchaseId = ledgerSummariesByPurchaseId(returnResults);

	const draft = workspaceDraft.draft;
	let selectedSupplier: Supplier | null = null;
	if (draft?.supplier_id) {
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
		linkedDraftUnavailable: workspaceDraft.unavailable,
		selectedSupplier,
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
		draft: Purchase | null;
		linkedDraftUnavailable: LinkedDraftUnavailable | null;
		selectedSupplier: Supplier | null;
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
