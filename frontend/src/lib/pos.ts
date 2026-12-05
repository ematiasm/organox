/**
 * The point of sale's catalog logic, kept out of the Svelte component so
 * `node --test` can pin it (odd/tasks/product-groups.md, T6).
 *
 * The screen searches through the server's group-aware catalog search
 * (`GET /api/v1/products/search`): one hit carries the matched item and, when it
 * belongs to a group, every active equivalent with its own stock and price. This
 * module turns those hits into the rows the till renders and answers the one
 * question the scanner still has: which product does Enter add?
 */

import type { CatalogItem, Product } from './api/client.ts';

/**
 * One row of the POS product area.
 *
 * A standalone product (or service) row is one click to add, exactly as the
 * till always worked. A group row is not addable itself: each member is, so the
 * operator picks the alternative in stock and the cart sees a plain product,
 * the same one a direct hit would have added.
 */
export type PosRow =
	| { kind: 'product'; key: string; product: Product }
	| {
			kind: 'group';
			key: string;
			group: { id: string; name: string };
			/** The variant whose name, SKU, or barcode matched the search, when one did. */
			matchedProductId: string | null;
			members: Product[];
	  };

/**
 * Whether the till can sell this item.
 *
 * Only products track stock, so a service (`stock = null`) is always sellable
 * and a product is sellable while its calculated stock is positive. A negative
 * balance is out too: the server does not block the sale, so the screen must.
 */
export function inStock(product: Pick<Product, 'stock'>): boolean {
	if (product.stock === null || product.stock === undefined) return true;
	return Number(product.stock) > 0;
}

/** The rows of the initial, unsearched grid: the products the loader returned. */
export function productRows(products: readonly Product[]): PosRow[] {
	return products.map((product) => ({ kind: 'product', key: `product:${product.id}`, product }));
}

/**
 * The rows a group-aware search returned, in the server's order.
 *
 * A hit without its payload is skipped instead of rendered half-empty: the
 * response's contract says `kind` names the variant present, so a missing one
 * is a bug to survive, not a row to show.
 */
export function posRows(items: readonly CatalogItem[]): PosRow[] {
	const rows: PosRow[] = [];
	for (const item of items) {
		if (item.kind === 'group' && item.group) {
			rows.push({
				kind: 'group',
				key: `group:${item.group.id}`,
				group: { id: item.group.id, name: item.group.name },
				matchedProductId: item.matched_product_id ?? null,
				members: item.members
			});
		} else if (item.kind === 'product' && item.product) {
			const product = item.product;
			rows.push({ kind: 'product', key: `product:${product.id}`, product });
		}
	}
	return rows;
}

/**
 * The product a scanner's Enter adds.
 *
 * A scanned code names one barcode (or SKU): that member wins wherever it sits,
 * even when it is the out-of-stock one, because scanning it is an explicit
 * choice the search text only reflects. Exact barcode matches take precedence
 * over exact SKU matches; without either, the fallback offers the first item
 * still in stock, never an unavailable one.
 */
export function scanTarget(rows: readonly PosRow[], term: string): Product | null {
	const wanted = term.trim().toLowerCase();
	if (!wanted) return null;

	const products = rows.flatMap((row) => (row.kind === 'product' ? [row.product] : row.members));
	const exact =
		products.find((product) => (product.barcode ?? '').toLowerCase() === wanted) ??
		products.find((product) => (product.sku ?? '').toLowerCase() === wanted);
	if (exact) return exact;
	return products.find(inStock) ?? null;
}
