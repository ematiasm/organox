/**
 * Pure helpers for the Purchases master-detail workspace.
 *
 * Kept free of `.svelte.ts` imports so `node --test` verifies date formatting,
 * URL query normalization, and product-match extraction directly.
 */

import { LOCALE_TAG, type Locale, type LocaleTag } from './i18n/core.ts';

const dateFormats = new Map<string, Intl.DateTimeFormat>();

function calendarDateFormat(tag: LocaleTag, includeYear: boolean): Intl.DateTimeFormat {
	const key = `${tag}|${includeYear ? 'full' : 'short'}`;
	const cached = dateFormats.get(key);
	if (cached) return cached;
	const created = new Intl.DateTimeFormat(tag, {
		month: 'short',
		day: 'numeric',
		...(includeYear ? { year: 'numeric' } : {}),
		timeZone: 'UTC'
	});
	dateFormats.set(key, created);
	return created;
}

/**
 * Format an ISO calendar date (`YYYY-MM-DD`) in UTC so negative local offsets
 * never shift the displayed day backward.
 */
export function formatIsoDate(
	isoDate: string,
	locale: Locale,
	options?: { includeYear?: boolean }
): string {
	const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(isoDate.trim());
	if (!match) return isoDate;
	const year = Number(match[1]);
	const month = Number(match[2]);
	const day = Number(match[3]);
	const utc = new Date(Date.UTC(year, month - 1, day));
	if (
		utc.getUTCFullYear() !== year ||
		utc.getUTCMonth() !== month - 1 ||
		utc.getUTCDate() !== day
	) {
		return isoDate;
	}
	return calendarDateFormat(LOCALE_TAG[locale], options?.includeYear ?? true).format(utc);
}

/** Build the canonical `/operations/purchases` URL for the active ledger filters. */
export function buildPurchasesUrl(params: {
	status?: string;
	supplierSearch?: string;
	productSearch?: string;
	page?: number;
}): string {
	const query = new URLSearchParams();
	if (params.status && params.status !== 'completed') {
		query.set('status', params.status);
	}
	const supplierSearch = params.supplierSearch?.trim() ?? '';
	if (supplierSearch) {
		query.set('supplier_search', supplierSearch);
	}
	const productSearch = params.productSearch?.trim() ?? '';
	if (productSearch) {
		query.set('product_search', productSearch);
	}
	if (params.page && params.page > 1) {
		query.set('page', String(params.page));
	}
	const qs = query.toString();
	return qs ? `/operations/purchases?${qs}` : '/operations/purchases';
}

/**
 * Return the product names on a purchase that match an active product/SKU query.
 * Used to render the secondary "Matches: …" line on filtered ledger cards.
 */
export function matchingProductNames(
	items: ReadonlyArray<{ product_name: string; product_sku?: string | null }>,
	productSearch: string
): string[] {
	const needle = productSearch.trim().toLowerCase();
	if (!needle) return [];
	const names: string[] = [];
	for (const item of items) {
		const nameMatch = item.product_name.toLowerCase().includes(needle);
		const skuMatch = (item.product_sku ?? '').toLowerCase().includes(needle);
		if (nameMatch || skuMatch) {
			names.push(item.product_name);
		}
	}
	return names;
}

/** Whether any non-default ledger filter is currently active. */
export function hasActiveLedgerFilters(params: {
	statusTab: string;
	supplierSearch: string;
	productSearch: string;
}): boolean {
	return (
		params.statusTab !== 'completed' ||
		params.supplierSearch.trim() !== '' ||
		params.productSearch.trim() !== ''
	);
}
