/**
 * Pure helpers for the Purchases master-detail workspace.
 *
 * Kept free of `.svelte.ts` imports so `node --test` verifies date formatting,
 * URL query normalization, and product-match extraction directly.
 */

export { formatIsoDate } from './dates.ts';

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

/**
 * Group the settled per-purchase return lookups by purchase id, newest first.
 * A rejected lookup or a purchase without returns is omitted, so one failed
 * request never breaks the ledger. The API array is copied, never sorted in
 * place.
 */
export function ledgerReturnsByPurchaseId<
	R extends { id: string; purchase_id: string; created_at: string }
>(
	results: ReadonlyArray<PromiseSettledResult<{ purchase_id: string; returns: R[] }>>
): Record<string, R[]> {
	const byPurchaseId: Record<string, R[]> = {};
	for (const result of results) {
		if (result.status !== 'fulfilled') continue;
		const { purchase_id, returns } = result.value;
		if (returns.length === 0) continue;
		byPurchaseId[purchase_id] = [...returns].sort((a, b) =>
			b.created_at.localeCompare(a.created_at)
		);
	}
	return byPurchaseId;
}

/**
 * Key the fulfilled per-purchase return summaries by purchase id. Rejected
 * lookups are omitted; the caller renders the affected purchase without its
 * returns instead of breaking the page.
 */
export function ledgerSummariesByPurchaseId<S extends { purchase_id: string }>(
	results: ReadonlyArray<PromiseSettledResult<S>>
): Record<string, S> {
	const byPurchaseId: Record<string, S> = {};
	for (const result of results) {
		if (result.status !== 'fulfilled') continue;
		byPurchaseId[result.value.purchase_id] = result.value;
	}
	return byPurchaseId;
}

/**
 * Normalize the supplier's document reference typed in the draft form: trimmed,
 * with a blank input mapping to `null` so it clears the stored reference. The
 * server re-normalizes (and bounds) whatever the UI sends.
 */
export function normalizeExternalReference(raw: string): string | null {
	const trimmed = raw.trim();
	return trimmed === '' ? null : trimmed;
}

/**
 * The `external_reference` to send to `completePurchase` for the input on screen.
 *
 * `undefined` omits the field, so the draft keeps the reference it already
 * stores; typing something different sends the trimmed value, and clearing a
 * saved reference sends an empty string (which the server reads as "clear").
 */
export function externalReferenceOverrideForComplete(
	input: string,
	saved: string | null | undefined
): string | undefined {
	const normalized = normalizeExternalReference(input);
	if (normalized === normalizeExternalReference(saved ?? '')) return undefined;
	return normalized ?? '';
}
