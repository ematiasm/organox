/**
 * Pure helpers for purchase draft cost-drift badges and the post-purchase
 * batch pricing review drawer.
 *
 * All money math runs on integer cents (`bigint`) so rounding steps and
 * percentages never drift through IEEE-754 floats. The server remains the
 * authoritative validator when applying updates.
 */

import type {
	BulkPricingItemRequest,
	CostChangeDirection,
	PurchaseCostChange
} from './api/client.ts';
import {
	formatCents,
	formatPercent,
	markupFromPrice,
	normalizeDecimalInput,
	parseCents
} from './money.ts';

export interface DraftCostDrift {
	direction: CostChangeDirection;
	/** Canonical two-decimal percentage string (e.g. `"20.00"`, `"-15.00"`), or `null` when catalog cost is unset or zero. */
	percent: string | null;
}

export interface CostReviewRow {
	change: PurchaseCostChange;
	selected: boolean;
	/** Editable sale price text (initialized from `suggested_price` or `current_price`). */
	priceInput: string;
	/** Unrounded baseline price used by quick rounding buttons so stepping down (e.g. 100 -> 50) works. */
	roundingBasePrice: string;
	/** When true, only `cost` is updated while `price` stays at `change.current_price`. */
	keepCurrentPrice: boolean;
}

/** Quick rounding-up steps offered in the batch pricing drawer (currency units). */
export const QUICK_ROUND_STEPS = [10, 50, 100, 500] as const;

/**
 * Compare a draft line's `unitCost` against the product's current catalog cost.
 * Zero-cost lines and identical costs return `null` (no badge shown).
 */
export function draftCostDrift(
	catalogCost: string | null | undefined,
	unitCost: string
): DraftCostDrift | null {
	const newCents = parseCents(unitCost);
	if (newCents === null || newCents <= 0n) return null;

	if (catalogCost === null || catalogCost === undefined) {
		return { direction: 'initial', percent: null };
	}

	const oldCents = parseCents(catalogCost);
	if (oldCents === null || oldCents === newCents) return null;

	const direction: CostChangeDirection = newCents > oldCents ? 'increase' : 'decrease';
	if (oldCents <= 0n) {
		return { direction, percent: null };
	}

	const diff = newCents - oldCents;
	// Round half-away-from-zero to hundredths of a percent (`diff * 10000 / oldCents`).
	const scaled = diff * 10000n;
	const absScaled = scaled < 0n ? -scaled : scaled;
	const quotient = (absScaled + oldCents / 2n) / oldCents;
	const hundredths = Number(scaled < 0n ? -quotient : quotient);
	return { direction, percent: formatPercent(hundredths) };
}

/**
 * Round a non-negative price string up to the nearest multiple of `stepUnits`
 * whole currency units (e.g. `roundUpToStep("1483.20", 50)` -> `"1500.00"`).
 * Exact multiples remain unchanged. Returns `null` for invalid or negative inputs.
 */
export function roundUpToStep(rawPrice: string, stepUnits: number): string | null {
	if (!Number.isInteger(stepUnits) || stepUnits <= 0) return null;
	const cents = parseCents(rawPrice);
	if (cents === null || cents < 0n) return null;
	if (cents === 0n) return '0.00';

	const stepCents = BigInt(stepUnits) * 100n;
	const remainder = cents % stepCents;
	const rounded = remainder === 0n ? cents : cents + (stepCents - remainder);
	return formatCents(rounded);
}

/**
 * Build initial editable rows for the post-purchase batch review drawer.
 * Increases and initial costs are pre-checked; decreases start unchecked so
 * the operator opts in explicitly.
 */
export function buildCostReviewRows(changes: PurchaseCostChange[]): CostReviewRow[] {
	return changes.map((change) => {
		const initialPrice = change.suggested_price ?? change.current_price ?? '';
		return {
			change,
			selected: change.direction !== 'decrease',
			priceInput: initialPrice,
			roundingBasePrice: initialPrice,
			keepCurrentPrice: false
		};
	});
}

/**
 * Apply a quick rounding-up step to all selected editable rows using each row's
 * unrounded `roundingBasePrice`, so switching from a larger step (e.g. 100) to
 * a smaller step (e.g. 50) always re-rounds from the base instead of getting
 * stuck at the higher multiple.
 */
export function applyRoundingStepToRows(
	rows: CostReviewRow[],
	stepUnits: number
): CostReviewRow[] {
	return rows.map((row) => {
		if (!row.selected || row.keepCurrentPrice) return row;
		const rounded = roundUpToStep(row.roundingBasePrice, stepUnits);
		return rounded === null ? row : { ...row, priceInput: rounded };
	});
}

/**
 * Restore all selected rows to their original suggested sale price and reset
 * their rounding baseline.
 */
export function resetRowsToSuggested(rows: CostReviewRow[]): CostReviewRow[] {
	return rows.map((row) => {
		if (!row.selected) return row;
		const suggested = row.change.suggested_price ?? row.change.current_price ?? '';
		return {
			...row,
			keepCurrentPrice: false,
			priceInput: suggested,
			roundingBasePrice: suggested
		};
	});
}

/**
 * Return the set of `group_id`s that have two or more selected rows proposing
 * different `new_cost` values inside the same `share_cost` group.
 */
export function findShareCostGroupConflicts(rows: CostReviewRow[]): Set<string> {
	const costByGroup = new Map<string, string>();
	const conflicts = new Set<string>();

	for (const row of rows) {
		if (!row.selected || !row.change.group_sync?.share_cost) continue;
		const gid = row.change.group_sync.group_id;
		const existing = costByGroup.get(gid);
		if (existing === undefined) {
			costByGroup.set(gid, row.change.new_cost);
		} else if (existing !== row.change.new_cost) {
			conflicts.add(gid);
		}
	}

	return conflicts;
}

function canonicalPrice(raw: string | null | undefined): string | null {
	const trimmed = raw?.trim() ?? '';
	if (trimmed === '') return null;
	const normalized = normalizeDecimalInput(trimmed, 2);
	const cents = normalized !== null ? parseCents(normalized) : null;
	return normalized === null || cents === null ? null : formatCents(cents);
}

/**
 * The effective sale price a row proposes, canonicalized to two decimals.
 * `keepCurrentPrice` pins the stored price; a blank input is a cost-only
 * request whose effective price resolves from the new cost via the row's
 * `suggested_price` (falling back to its current price), so two blank rows or
 * a blank mixed with a different explicit price still participate in conflict
 * detection. `null` means the row has no comparable price or is invalid, which
 * the payload builder reports on its own.
 */
function effectiveSalePrice(row: CostReviewRow): string | null {
	if (row.keepCurrentPrice) return canonicalPrice(row.change.current_price);
	const trimmed = row.priceInput.trim();
	if (trimmed !== '') return canonicalPrice(trimmed);
	return canonicalPrice(row.change.suggested_price ?? row.change.current_price);
}

/**
 * Return the set of `group_id`s that have two or more selected rows proposing
 * different effective sale prices inside the same `share_price` group. One
 * selected row is enough to send its price: the backend propagates it to every
 * member, so a single row never conflicts by itself.
 */
export function findSharePriceGroupConflicts(rows: CostReviewRow[]): Set<string> {
	const priceByGroup = new Map<string, string>();
	const conflicts = new Set<string>();

	for (const row of rows) {
		if (!row.selected || !row.change.group_sync?.share_price) continue;
		const price = effectiveSalePrice(row);
		if (price === null) continue;
		const gid = row.change.group_sync.group_id;
		const existing = priceByGroup.get(gid);
		if (existing === undefined) {
			priceByGroup.set(gid, price);
		} else if (existing !== price) {
			conflicts.add(gid);
		}
	}

	return conflicts;
}

export type BulkPayloadBuildResult =
	| { ok: true; items: BulkPricingItemRequest[] }
	| { ok: false; invalidProductId: string };

/**
 * Assemble the request payload for `POST /api/v1/products/bulk-pricing` from
 * the currently selected drawer rows.
 */
export function buildBulkPricingPayload(rows: CostReviewRow[]): BulkPayloadBuildResult {
	const items: BulkPricingItemRequest[] = [];

	for (const row of rows) {
		if (!row.selected) continue;

		let price: string | undefined;
		if (row.keepCurrentPrice) {
			price = row.change.current_price ?? undefined;
		} else {
			const trimmed = row.priceInput.trim();
			if (trimmed !== '') {
				const normalized = normalizeDecimalInput(trimmed, 2);
				const cents = normalized !== null ? parseCents(normalized) : null;
				if (normalized === null || cents === null || cents < 0n) {
					return { ok: false, invalidProductId: row.change.product_id };
				}
				price = formatCents(cents);
			}
		}

		items.push({
			product_id: row.change.product_id,
			cost: row.change.new_cost,
			...(price !== undefined ? { price } : {}),
			confirm_group_sync: Boolean(row.change.group_sync)
		});
	}

	return { ok: true, items };
}

/**
 * Markup percentage of a sale price over its unit cost:
 * `(price - cost) / cost * 100`, rounded half-away-from-zero to hundredths of a
 * percent (`"58.42"`, `"-20.00"`). Returns `null` when either value is missing
 * or invalid, or when `cost` is not positive.
 */
export function priceMarkupPercent(
	cost: string | null | undefined,
	price: string | null | undefined
): string | null {
	if (!cost || !price) return null;
	const costCents = parseCents(cost);
	const priceCents = parseCents(price);
	if (costCents === null || priceCents === null || costCents <= 0n) return null;
	return formatPercent(markupFromPrice(costCents, priceCents));
}

/**
 * Markup the review row ends up with at its new cost, using the sale price the
 * row will actually apply (the current price while `keepCurrentPrice` is on).
 */
export function rowMarkupPercent(row: CostReviewRow): string | null {
	const price = row.keepCurrentPrice ? row.change.current_price : row.priceInput;
	return priceMarkupPercent(row.change.new_cost, price);
}

/**
 * Toggle `keepCurrentPrice` for one row. Keeping it pins the input to the
 * current price so the visible price and the markup match what will be sent;
 * unchecking restores the row's rounding baseline (re-rounded when a quick
 * step is active).
 */
export function setKeepCurrentPrice(
	rows: CostReviewRow[],
	productId: string,
	keep: boolean,
	activeStepUnits: number | null
): CostReviewRow[] {
	return rows.map((row) => {
		if (row.change.product_id !== productId) return row;
		if (keep) {
			return {
				...row,
				keepCurrentPrice: true,
				priceInput: row.change.current_price ?? ''
			};
		}
		const restored =
			activeStepUnits !== null
				? (roundUpToStep(row.roundingBasePrice, activeStepUnits) ?? row.roundingBasePrice)
				: row.roundingBasePrice;
		return { ...row, keepCurrentPrice: false, priceInput: restored };
	});
}

/**
 * The last positive unit cost this supplier charged for the picked product,
 * formatted for the draft unit-cost input (`"1200.00"`). Returns `null` when
 * no supplier is selected or the supplier has no recorded cost for the product.
 */
export function supplierLastCost(
	costs: ReadonlyArray<{ supplier_id: string; current_cost: string }>,
	supplierId: string | null | undefined
): string | null {
	if (!supplierId) return null;
	const match = costs.find((cost) => cost.supplier_id === supplierId);
	if (!match) return null;
	const cents = parseCents(match.current_cost);
	if (cents === null || cents <= 0n) return null;
	return formatCents(cents);
}
