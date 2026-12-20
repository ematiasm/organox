import {
	api,
	type OperationalPaymentKind,
	type OperationalPaymentListItem,
	type PaymentDirection,
	type Wallet
} from '$lib/api/client';
import {
	optionalTrimmed,
	parseOperationalPaymentKind,
	parsePaymentDirection
} from '$lib/operational-payments';

const PAGE_SIZE = 50;

/**
 * Operational payments ledger loader: reads validated URL filters and fetches
 * the paginated operational payments feed alongside wallets for the filter
 * selector (including inactive wallets so historical movements remain filterable).
 */
export async function load({ url }: { url: URL }) {
	const kind = parseOperationalPaymentKind(url.searchParams.get('kind'));
	const direction = parsePaymentDirection(url.searchParams.get('direction'));
	const walletId = optionalTrimmed(url.searchParams.get('wallet_id')) ?? '';
	const q = url.searchParams.get('q') ?? '';
	const rawPage = Number(url.searchParams.get('page') ?? '1');
	const page = Number.isFinite(rawPage) && rawPage >= 1 ? Math.trunc(rawPage) : 1;

	const [list, wallets] = await Promise.all([
		api.listOperationalPayments({
			kind,
			direction,
			walletId: walletId || undefined,
			q: q.trim() || undefined,
			limit: PAGE_SIZE,
			offset: (page - 1) * PAGE_SIZE
		}),
		api.listWallets(true)
	]);

	const limit = list.limit ?? PAGE_SIZE;
	const total = list.total ?? 0;

	return {
		kind: kind ?? '',
		direction: direction ?? '',
		walletId,
		q,
		page,
		items: list.items ?? [],
		limit,
		offset: list.offset ?? 0,
		total,
		lastPage: Math.max(1, Math.ceil(total / limit)),
		wallets
	} satisfies {
		kind: OperationalPaymentKind | '';
		direction: PaymentDirection | '';
		walletId: string;
		q: string;
		page: number;
		items: OperationalPaymentListItem[];
		limit: number;
		offset: number;
		total: number;
		lastPage: number;
		wallets: Wallet[];
	};
}
