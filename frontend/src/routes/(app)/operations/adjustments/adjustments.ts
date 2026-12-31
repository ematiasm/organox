/**
 * Pure Stock Adjustments workspace rules: URL/filter parsing, reason-direction
 * locking, quantity and stock validation, live cost impact, and request
 * payload building. Kept free of Svelte and `$lib` aliases so `node --test`
 * runs it directly; the server remains the only validator.
 */

import type {
	CreateStockAdjustmentRequest,
	ProductUnitSummary,
	StockAdjustmentDirection,
	StockAdjustmentReason,
	StockAdjustmentStatus
} from '../../../../lib/api/client.ts';
import {
	formatCents,
	lineSubtotalCents,
	normalizeDecimalInput,
	parseQuantityMillis
} from '../../../../lib/money.ts';

export const STOCK_ADJUSTMENT_REASONS = [
	'damage',
	'expiration',
	'loss',
	'count_correction'
] as const satisfies readonly StockAdjustmentReason[];

export const STOCK_ADJUSTMENT_STATUSES = [
	'active',
	'reversed'
] as const satisfies readonly StockAdjustmentStatus[];

export const STOCK_ADJUSTMENT_NOTE_MAX_LENGTH = 500;

export type AdjustmentUnit = Pick<ProductUnitSummary, 'allows_fractional' | 'code'>;

export type AdjustmentProduct = {
	id: string;
	name: string;
	/** Snapshot candidate: the product's current catalog cost, or `null`. */
	cost?: string | null;
	/** Current derived stock; `null` only when not applicable. */
	stock?: string | null;
	unit: AdjustmentUnit;
};

export type AdjustmentDraftLine = {
	product: AdjustmentProduct | null;
	direction: StockAdjustmentDirection;
	quantity: string;
	note: string;
};

export type AdjustmentDraft = {
	reason: StockAdjustmentReason;
	note: string;
	idempotencyKey: string;
	items: AdjustmentDraftLine[];
};

export type AdjustmentQuantityError = 'required' | 'decimal' | 'positive' | 'whole';

export type AdjustmentQuantityValidation =
	| { ok: true; value: string }
	| { ok: false; error: AdjustmentQuantityError };

export type AdjustmentLineError =
	| 'product_required'
	| 'duplicate_product'
	| 'direction_not_allowed'
	| AdjustmentQuantityError
	| 'exceeds_stock'
	| 'note_too_long';

export type AdjustmentDraftErrors = {
	note?: 'required' | 'too_long';
	items?: 'required';
	lines: Array<AdjustmentLineError | null>;
};

export type CreateAdjustmentResult =
	| { ok: true; payload: CreateStockAdjustmentRequest }
	| { ok: false; errors: AdjustmentDraftErrors };

export function parseStockAdjustmentReason(
	raw: string | null | undefined
): StockAdjustmentReason | undefined {
	if (!raw) return undefined;
	return (STOCK_ADJUSTMENT_REASONS as readonly string[]).includes(raw)
		? (raw as StockAdjustmentReason)
		: undefined;
}

export function parseStockAdjustmentStatus(
	raw: string | null | undefined
): StockAdjustmentStatus | undefined {
	if (!raw) return undefined;
	return (STOCK_ADJUSTMENT_STATUSES as readonly string[]).includes(raw)
		? (raw as StockAdjustmentStatus)
		: undefined;
}

/** Loss-type reasons (`damage`, `expiration`, `loss`) only remove stock. */
export function reasonLocksDirectionOut(reason: StockAdjustmentReason): boolean {
	return reason !== 'count_correction';
}

/** Resolve the direction a line will actually carry for the chosen reason. */
export function resolveDirection(
	reason: StockAdjustmentReason,
	direction: StockAdjustmentDirection
): StockAdjustmentDirection {
	return reasonLocksDirectionOut(reason) ? 'out' : direction;
}

/** Rewrite existing lines when the header reason changes. */
export function lockDirectionsForReason<T extends { direction: StockAdjustmentDirection }>(
	reason: StockAdjustmentReason,
	lines: readonly T[]
): T[] {
	return lines.map((line) => {
		const direction = resolveDirection(reason, line.direction);
		return direction === line.direction ? line : { ...line, direction };
	});
}

/** Validate a positive quantity with up to three decimals and whole-unit units. */
export function validateAdjustmentQuantity(
	raw: string,
	allowsFractional: boolean
): AdjustmentQuantityValidation {
	if (raw.trim() === '') return { ok: false, error: 'required' };
	const value = normalizeDecimalInput(raw, 3);
	if (value === null) return { ok: false, error: 'decimal' };
	const millis = parseQuantityMillis(value);
	if (millis === null) return { ok: false, error: 'decimal' };
	if (millis <= 0n) return { ok: false, error: 'positive' };
	if (!allowsFractional && millis % 1000n !== 0n) return { ok: false, error: 'whole' };
	return { ok: true, value };
}

function exceedsAvailableStock(quantityRaw: string, stock: string | null | undefined): boolean {
	if (stock === null || stock === undefined || stock.trim() === '') return false;
	const quantity = parseQuantityMillis(quantityRaw);
	const available = parseQuantityMillis(stock);
	if (quantity === null || available === null) return false;
	return quantity > available;
}

/** Rounded line cost in cents using the product's current cost snapshot. */
export function lineCostCents(line: AdjustmentDraftLine): bigint | null {
	const cost = line.product?.cost ?? '0';
	return lineSubtotalCents(line.quantity.trim(), cost);
}

/** Sum of valid line costs in cents; invalid lines contribute zero. */
export function totalCostCents(lines: readonly AdjustmentDraftLine[]): bigint {
	let total = 0n;
	for (const line of lines) {
		const cents = lineCostCents(line);
		if (cents !== null) total += cents;
	}
	return total;
}

/** Format a line's preview cost in canonical wire cents. */
export function lineCostAmount(line: AdjustmentDraftLine): string {
	return formatCents(lineCostCents(line) ?? 0n);
}

/** Format the preview total in canonical wire cents. */
export function totalCostAmount(lines: readonly AdjustmentDraftLine[]): string {
	return formatCents(totalCostCents(lines));
}

/** Validate every header and line rule while collecting ordered errors. */
export function validateDraft(draft: {
	reason: StockAdjustmentReason;
	note: string;
	items: readonly AdjustmentDraftLine[];
}): AdjustmentDraftErrors {
	const errors: AdjustmentDraftErrors = { lines: [] };
	const note = draft.note.trim();
	if (note === '') errors.note = 'required';
	else if (note.length > STOCK_ADJUSTMENT_NOTE_MAX_LENGTH) errors.note = 'too_long';

	if (draft.items.length === 0) {
		errors.items = 'required';
		return errors;
	}

	const seen = new Set<string>();
	for (const item of draft.items) {
		const product = item.product;
		if (!product) {
			errors.lines.push('product_required');
			continue;
		}
		if (seen.has(product.id)) {
			errors.lines.push('duplicate_product');
			continue;
		}
		seen.add(product.id);

		if (resolveDirection(draft.reason, item.direction) !== item.direction) {
			errors.lines.push('direction_not_allowed');
			continue;
		}

		const quantity = validateAdjustmentQuantity(item.quantity, product.unit.allows_fractional);
		if (!quantity.ok) {
			errors.lines.push(quantity.error);
			continue;
		}

		if (item.direction === 'out' && exceedsAvailableStock(quantity.value, product.stock)) {
			errors.lines.push('exceeds_stock');
			continue;
		}

		if (item.note.trim().length > STOCK_ADJUSTMENT_NOTE_MAX_LENGTH) {
			errors.lines.push('note_too_long');
			continue;
		}

		errors.lines.push(null);
	}

	return errors;
}

export function draftHasErrors(errors: AdjustmentDraftErrors): boolean {
	return Boolean(
		errors.note ||
			errors.items ||
			errors.lines.some((error) => error !== null)
	);
}

/**
 * Build the canonical create payload, or report every validation error. The
 * optional line note is omitted when blank and the idempotency key is trimmed.
 */
export function buildCreateAdjustmentRequest(draft: AdjustmentDraft): CreateAdjustmentResult {
	const errors = validateDraft(draft);
	if (draftHasErrors(errors)) return { ok: false, errors };

	const items = draft.items.map((item, index) => {
		const product = item.product as AdjustmentProduct;
		const quantity = validateAdjustmentQuantity(
			item.quantity,
			product.unit.allows_fractional
		);
		const note = item.note.trim();
		return {
			product_id: product.id,
			direction: resolveDirection(draft.reason, item.direction),
			quantity: quantity.ok ? quantity.value : item.quantity.trim(),
			...(note ? { note } : {})
		};
	});

	const idempotencyKey = draft.idempotencyKey.trim();
	return {
		ok: true,
		payload: {
			reason: draft.reason,
			note: draft.note.trim(),
			items,
			...(idempotencyKey ? { idempotency_key: idempotencyKey } : {})
		}
	};
}
