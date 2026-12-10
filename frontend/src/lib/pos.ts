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

import type { CatalogItem, Product, ProductUnitSummary } from './api/client.ts';
import { parseQuantityMillis } from './money.ts';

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
 * and a product is sellable while its calculated stock is positive. When the
 * store allows selling without stock (`Administration -> Sales and stock`),
 * any balance is sellable and the ledger may go negative; otherwise the
 * server rejects the completion, so the screen must block here too.
 */
export function inStock(product: Pick<Product, 'stock'>, allowOutOfStock = false): boolean {
	if (product.stock === null || product.stock === undefined) return true;
	return allowOutOfStock || Number(product.stock) > 0;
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
 * still in stock (or any item, when the store allows selling without stock),
 * never an unavailable one.
 */
export function scanTarget(rows: readonly PosRow[], term: string, allowOutOfStock = false): Product | null {
	const wanted = term.trim().toLowerCase();
	if (!wanted) return null;

	const products = rows.flatMap((row) => (row.kind === 'product' ? [row.product] : row.members));
	const exact =
		products.find((product) => (product.barcode ?? '').toLowerCase() === wanted) ??
		products.find((product) => (product.sku ?? '').toLowerCase() === wanted);
	if (exact) return exact;
	return products.find((product) => inStock(product, allowOutOfStock)) ?? null;
}

// --- Product units: fractional quantities only where the unit allows them ---
//
// The unit arrives on the catalog product and on `SaleItemResponse.unit`, so a
// draft reloaded from `GET /sales/{id}` carries the rule with its lines and the
// till never needs a second request per cart row (S4, S6). The server stays the
// validator; this module only keeps a fractional value from leaving the till
// for a product measured in whole units, and says why.

/** What a quantity question can be answered from: the unit summary the API sends. */
export type QuantityUnit = Pick<ProductUnitSummary, 'allows_fractional'> | boolean | null | undefined;

/**
 * Whether a row's quantity may be fractional.
 *
 * An unknown unit (no summary on the row) does not block the operator: the
 * server still validates and its `problem.detail` is shown, so guessing whole
 * here could only refuse a sale the server would have taken.
 */
export function quantityMayBeFractional(unit: QuantityUnit): boolean {
	if (typeof unit === 'boolean') return unit;
	return unit?.allows_fractional ?? true;
}

/** Why a requested quantity cannot be sent, in the till's own words. */
export type QuantityRejection = 'empty' | 'invalid' | 'negative' | 'notWhole';

/** The outcome of normalising a typed quantity: a canonical wire string, or the rule it broke. */
export type NormalizedQuantity =
	| { ok: true; quantity: string }
	| { ok: false; reason: QuantityRejection };

/** Format thousandths as the canonical dot decimal the API takes (`"1.500"` -> `"1.5"`). */
function formatMillis(millis: bigint): string {
	const negative = millis < 0n;
	const abs = negative ? -millis : millis;
	const whole = abs / 1000n;
	const frac = (abs % 1000n).toString().padStart(3, '0').replace(/0+$/, '');
	return `${negative ? '-' : ''}${whole}${frac ? `.${frac}` : ''}`;
}

/**
 * Normalise a quantity the operator typed, or reject it with the reason.
 *
 * Both `.` and `,` are accepted as the decimal separator (`1.5` and `1,5` are
 * the same quantity), at the API's three-decimal precision and with no
 * thousands separator, reusing the money module's quantity parser so the two
 * never disagree about what a keystroke means. A fractional value for a unit
 * that does not allow fractions is rejected, never silently rounded: rounding
 * `1.5` bottles to `2` would charge for goods nobody asked to sell. `0` is
 * accepted because the API defines it as removing the line. Trailing zeros do
 * not make a whole number fractional: `2.000` is `2`.
 */
export function normalizeQuantity(raw: string, unit: QuantityUnit): NormalizedQuantity {
	const trimmed = raw.trim();
	if (trimmed === '') return { ok: false, reason: 'empty' };
	const millis = parseQuantityMillis(trimmed);
	if (millis === null) return { ok: false, reason: 'invalid' };
	if (millis < 0n) return { ok: false, reason: 'negative' };
	if (millis % 1000n !== 0n && !quantityMayBeFractional(unit)) {
		return { ok: false, reason: 'notWhole' };
	}
	return { ok: true, quantity: formatMillis(millis) };
}

/**
 * The quantity a `+`/`−` press moves to: the current one plus a whole step,
 * exact to the thousandth (no float ever touches a quantity) and never below
 * zero, where the API reads `0` as removing the line. A whole-unit row steps
 * between whole numbers because it starts from one and adds one.
 */
export function steppedQuantity(current: string, delta: number): string {
	const millis = parseQuantityMillis(current.trim()) ?? 0n;
	const next = millis + BigInt(delta) * 1000n;
	return formatMillis(next < 0n ? 0n : next);
}
