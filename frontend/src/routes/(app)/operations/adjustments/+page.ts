import {
	api,
	type Product,
	type StockAdjustmentDetail,
	type StockAdjustmentSummary
} from '$lib/api/client';
import { describeError } from '$lib/api/errors';
import { parseStockAdjustmentReason, parseStockAdjustmentStatus } from './adjustments.ts';

// SvelteKit treats every export of a +page.ts as routing metadata and rejects
// unknown names (`validate_page_exports`), so page sizes stay private.
const PAGE_SIZE = 25;
const PRODUCT_LIMIT = 200;

export async function load({ url }: { url: URL }) {
	const reason = parseStockAdjustmentReason(url.searchParams.get('reason')) ?? null;
	const status = parseStockAdjustmentStatus(url.searchParams.get('status')) ?? null;
	const q = url.searchParams.get('q')?.trim() ?? '';
	const rawPage = Number(url.searchParams.get('page') ?? '1');
	const page = Number.isFinite(rawPage) && rawPage >= 1 ? Math.trunc(rawPage) : 1;
	const id = url.searchParams.get('id')?.trim() ?? '';

	const [listResult, productsResult, detailResult] = await Promise.allSettled([
		api.listStockAdjustments({
			reason: reason ?? undefined,
			status: status ?? undefined,
			q: q || undefined,
			limit: PAGE_SIZE,
			offset: (page - 1) * PAGE_SIZE
		}),
		api.listProducts({
			kind: 'product',
			includeInactive: false,
			limit: PRODUCT_LIMIT,
			offset: 0
		}),
		id ? api.getStockAdjustment(id) : Promise.resolve(null)
	]);

	const list = listResult.status === 'fulfilled' ? listResult.value : null;
	const items: StockAdjustmentSummary[] = list?.items ?? [];
	const limit = list?.limit ?? PAGE_SIZE;
	const offset = list?.offset ?? 0;
	const total = list?.total ?? 0;

	const products: Product[] =
		productsResult.status === 'fulfilled'
			? (productsResult.value.items ?? []).filter(
					(product) => product.kind === 'product' && product.is_active
				)
			: [];

	const detail: StockAdjustmentDetail | null =
		detailResult.status === 'fulfilled' ? detailResult.value : null;

	return {
		q,
		reason,
		status,
		page,
		id,
		items,
		limit,
		offset,
		total,
		lastPage: Math.max(1, Math.ceil(total / limit)),
		listError: listResult.status === 'rejected' ? describeError(listResult.reason) : null,
		products,
		productsError:
			productsResult.status === 'rejected' ? describeError(productsResult.reason) : null,
		detail,
		detailError:
			detailResult.status === 'rejected' ? describeError(detailResult.reason) : null
	} satisfies {
		q: string;
		reason: ReturnType<typeof parseStockAdjustmentReason> | null;
		status: ReturnType<typeof parseStockAdjustmentStatus> | null;
		page: number;
		id: string;
		items: StockAdjustmentSummary[];
		limit: number;
		offset: number;
		total: number;
		lastPage: number;
		listError: string | null;
		products: Product[];
		productsError: string | null;
		detail: StockAdjustmentDetail | null;
		detailError: string | null;
	};
}
