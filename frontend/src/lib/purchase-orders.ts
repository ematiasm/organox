/**
 * Pure purchase-order (Pedido) workspace rules
 * (odd/tasks/purchase-orders.md, T8, S1/S4/S5).
 *
 * Preview readiness, selection defaults and grouping totals are computed here
 * so `node --test` verifies them without Svelte. The server remains the only
 * validator and the source of truth for persisted totals.
 */

import type {
	CreatePurchaseOrderLineRequest,
	GenerationPreviewLine,
	PurchaseOrderStatus
} from './api/client.ts';
import { lineSubtotalCents, normalizeDecimalInput, parseCents, parseQuantityMillis } from './money.ts';

export const PURCHASE_ORDER_NOTE_MAX_LENGTH = 500;

export type PurchaseOrderStatusFilter = 'all' | PurchaseOrderStatus;

export type SerialQueue = {
	enqueue<T>(task: () => Promise<T> | T): Promise<T>;
};

/**
 * Run async tasks one at a time in submission order, continuing after a failed
 * task so one rejected mutation never blocks the rest of the queue.
 */
export function createSerialQueue(): SerialQueue {
	let tail: Promise<void> = Promise.resolve();
	return {
		enqueue<T>(task: () => Promise<T> | T): Promise<T> {
			const run = tail.then(() => task());
			tail = run.then(
				() => undefined,
				() => undefined
			);
			return run;
		}
	};
}

export type QuantityValidationError = 'required' | 'decimal' | 'positive' | 'whole';
export type UnitCostValidationError = 'required' | 'decimal' | 'positive';

export type QuantityValidation =
	| { ok: true; value: string }
	| { ok: false; error: QuantityValidationError };

export type UnitCostValidation =
	| { ok: true; value: string }
	| { ok: false; error: UnitCostValidationError };

export type PreviewLineIssue =
	| `quantity_${QuantityValidationError}`
	| `cost_${UnitCostValidationError}`
	| 'supplier_required'
	| 'supplier_inactive';

export type PreviewLineSelection = {
	excluded: boolean;
	quantity: string;
	supplierId: string;
	unitCost: string;
};

export type PreviewLineOutcome =
	| { status: 'excluded' }
	| { status: 'invalid'; error: PreviewLineIssue }
	| { status: 'ready'; line: CreatePurchaseOrderLineRequest };

export type PreviewOrderGroup = {
	supplierId: string;
	supplierName: string;
	lineCount: number;
	totalCents: bigint;
};

/** Keep orders visible under the workspace status filter. */
export function filterPurchaseOrders<T extends { status: PurchaseOrderStatus }>(
	orders: readonly T[],
	status: PurchaseOrderStatusFilter
): T[] {
	return status === 'all' ? [...orders] : orders.filter((order) => order.status === status);
}

/** Validate a positive quantity with up to three decimals and whole-unit units. */
export function validateQuantityInput(
	raw: string,
	allowsFractional: boolean
): QuantityValidation {
	if (raw.trim() === '') return { ok: false, error: 'required' };
	const value = normalizeDecimalInput(raw, 3);
	if (value === null) return { ok: false, error: 'decimal' };
	const millis = parseQuantityMillis(value);
	if (millis === null) return { ok: false, error: 'decimal' };
	if (millis <= 0n) return { ok: false, error: 'positive' };
	if (!allowsFractional && millis % 1000n !== 0n) return { ok: false, error: 'whole' };
	return { ok: true, value };
}

/** Validate a positive estimated unit cost with at most two decimals. */
export function validateUnitCostInput(raw: string): UnitCostValidation {
	if (raw.trim() === '') return { ok: false, error: 'required' };
	const value = normalizeDecimalInput(raw, 2);
	if (value === null) return { ok: false, error: 'decimal' };
	const cents = parseCents(value);
	if (cents === null) return { ok: false, error: 'decimal' };
	if (cents <= 0n) return { ok: false, error: 'positive' };
	return { ok: true, value };
}

/** Initial editable row state from the server's generation preview. */
export function defaultPreviewSelection(
	line: GenerationPreviewLine
): PreviewLineSelection {
	return {
		excluded: false,
		quantity: line.suggested_quantity,
		supplierId: line.supplier_id ?? '',
		unitCost: line.estimated_unit_cost ?? ''
	};
}

/**
 * Decide whether a preview row is excluded, still needs operator input, or is
 * ready to become a create-drafts line. Unresolved rows must be assigned an
 * active supplier and a positive estimated cost before creation.
 */
export function evaluatePreviewLine(
	line: GenerationPreviewLine,
	selection: PreviewLineSelection,
	activeSupplierIds: ReadonlySet<string>
): PreviewLineOutcome {
	if (selection.excluded) return { status: 'excluded' };

	const quantity = validateQuantityInput(selection.quantity, line.unit_allows_fractional);
	if (!quantity.ok) {
		return { status: 'invalid', error: `quantity_${quantity.error}` };
	}

	const supplierId = selection.supplierId.trim();
	if (supplierId === '') return { status: 'invalid', error: 'supplier_required' };
	if (!activeSupplierIds.has(supplierId)) {
		return { status: 'invalid', error: 'supplier_inactive' };
	}

	const cost = validateUnitCostInput(selection.unitCost);
	if (!cost.ok) return { status: 'invalid', error: `cost_${cost.error}` };

	return {
		status: 'ready',
		line: {
			product_id: line.product_id,
			supplier_id: supplierId,
			quantity: quantity.value,
			unit_cost: cost.value
		}
	};
}

/**
 * Group ready preview lines by supplier for the creation summary, summing the
 * same rounded line subtotals the server uses for the draft total.
 */
export function groupPreviewOrderLines(
	lines: readonly CreatePurchaseOrderLineRequest[],
	supplierNames: Readonly<Record<string, string>> = {}
): PreviewOrderGroup[] {
	const groups = new Map<string, { lineCount: number; totalCents: bigint }>();
	for (const line of lines) {
		const subtotal = lineSubtotalCents(line.quantity, line.unit_cost ?? '0') ?? 0n;
		const current = groups.get(line.supplier_id);
		if (current) {
			current.lineCount += 1;
			current.totalCents += subtotal;
		} else {
			groups.set(line.supplier_id, { lineCount: 1, totalCents: subtotal });
		}
	}

	return [...groups.entries()]
		.map(([supplierId, value]) => ({
			supplierId,
			supplierName: supplierNames[supplierId] ?? '',
			lineCount: value.lineCount,
			totalCents: value.totalCents
		}))
		.sort(
			(a, b) =>
				a.supplierName.localeCompare(b.supplierName) || a.supplierId.localeCompare(b.supplierId)
		);
}
