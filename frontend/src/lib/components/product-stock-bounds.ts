/**
 * Paired stock bounds for the product drawer (odd/tasks/purchase-orders.md,
 * T7, S2).
 *
 * Mirrors the API rule in the browser so the operator sees the pairing,
 * precision, sign and order rules before the request leaves. `min_stock` and
 * `max_stock` are omitted together, set together, or cleared together with
 * explicit `null`s on PATCH. Services track no stock and always omit both.
 */

import { normalizeDecimalInput, parseQuantityMillis } from '../money.ts';

export type StockBoundsError = 'paired' | 'decimal' | 'negative' | 'order';

export type StockBoundsPatch = {
	min_stock?: string | null;
	max_stock?: string | null;
};

export type StockBoundsResolution =
	| { ok: true; patch: StockBoundsPatch }
	| { ok: false; error: StockBoundsError };

export type StoredStockBounds = {
	min_stock?: string | null;
	max_stock?: string | null;
};

function boundInMillis(raw: string | null | undefined): bigint | null | undefined {
	if (raw == null || raw.trim() === '') return null;
	const normalized = normalizeDecimalInput(raw.trim(), 3);
	if (normalized === null) return undefined;
	return parseQuantityMillis(normalized) ?? undefined;
}

/**
 * Resolve the form's two bound inputs into the PATCH/POST fields.
 *
 * `stored` is the row being edited, or `undefined` on create: an unchanged
 * pair is omitted, an empty pair clears stored bounds with `null`s, and a
 * changed pair travels as both decimal strings.
 */
export function resolveStockBounds(
	input: { kind: 'product' | 'service'; min: string; max: string },
	stored?: StoredStockBounds
): StockBoundsResolution {
	if (input.kind === 'service') return { ok: true, patch: {} };

	const minRaw = input.min.trim();
	const maxRaw = input.max.trim();
	const hasMin = minRaw !== '';
	const hasMax = maxRaw !== '';

	if (!hasMin && !hasMax) {
		const hasStored =
			stored !== undefined && (stored.min_stock != null || stored.max_stock != null);
		return { ok: true, patch: hasStored ? { min_stock: null, max_stock: null } : {} };
	}
	if (hasMin !== hasMax) {
		// A legacy stored row may carry only one bound (before the API paired
		// them). Leaving that untouched must not block an unrelated product edit;
		// changing it still requires both values.
		if (stored) {
			const storedMin = boundInMillis(stored.min_stock);
			const storedMax = boundInMillis(stored.max_stock);
			const currentMin = hasMin ? boundInMillis(minRaw) : null;
			const currentMax = hasMax ? boundInMillis(maxRaw) : null;
			if (
				currentMin !== undefined &&
				currentMax !== undefined &&
				currentMin === storedMin &&
				currentMax === storedMax
			) {
				return { ok: true, patch: {} };
			}
		}
		return { ok: false, error: 'paired' };
	}

	const min = normalizeDecimalInput(minRaw, 3);
	const max = normalizeDecimalInput(maxRaw, 3);
	if (min === null || max === null) return { ok: false, error: 'decimal' };

	const minQty = parseQuantityMillis(min);
	const maxQty = parseQuantityMillis(max);
	if (minQty === null || maxQty === null) return { ok: false, error: 'decimal' };
	if (minQty < 0n || maxQty < 0n) return { ok: false, error: 'negative' };
	if (maxQty < minQty) return { ok: false, error: 'order' };

	if (stored) {
		const storedMin =
			stored.min_stock == null ? null : parseQuantityMillis(stored.min_stock);
		const storedMax =
			stored.max_stock == null ? null : parseQuantityMillis(stored.max_stock);
		if (storedMin === minQty && storedMax === maxQty) {
			return { ok: true, patch: {} };
		}
	}

	return { ok: true, patch: { min_stock: min, max_stock: max } };
}
