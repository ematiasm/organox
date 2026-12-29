/**
 * Pure exact-cent helpers for the global batch price-update dialog on
 * `/receivables`.
 *
 * Selection is a plain map keyed by sale id so a single value can drive both
 * customer-level and sale-level checkboxes. Every total runs through integer
 * cents (`bigint`), and the server remains the only validator and source of
 * truth when the batch is applied.
 */

import type { ApplyBatchPriceUpdatesRequest } from './api/client.ts';
import { formatCents, parseCents } from './money.ts';

export interface BatchPriceUpdateItemLike {
	product_id: string;
	product_name: string;
	sku?: string | null;
	unit_code: string;
	sale_item_id: string;
	net_quantity: string;
	previous_unit_price: string;
	new_unit_price: string;
	delta_amount: string;
}

export interface BatchPriceUpdateSaleLike {
	sale_id: string;
	sale_doc_number?: number | null;
	base_outstanding: string;
	updated_outstanding: string;
	delta_total: string;
	unpaid_ratio: string;
	due_date?: string | null;
	items: readonly BatchPriceUpdateItemLike[];
}

export interface BatchPriceUpdateCustomerLike {
	customer_id: string;
	customer_name: string;
	customer_tax_id?: string | null;
	open_outstanding_total: string;
	sales: readonly BatchPriceUpdateSaleLike[];
	total_delta: string;
}

export type BatchPriceUpdateSelection = Record<string, boolean>;

export interface BatchSelectionSummary {
	customerCount: number;
	saleCount: number;
	totalDeltaCents: bigint;
	/** Canonical two-decimal wire value for the selected delta. */
	totalDelta: string;
}

export interface BatchPriceUpdateIdempotency {
	key: string;
	signature: string;
}

export interface BatchPriceUpdatePayloadResult {
	payload: ApplyBatchPriceUpdatesRequest;
	idempotency: BatchPriceUpdateIdempotency;
}

/** Select every eligible sale across every customer in the preview. */
export function initialBatchSelection(
	customers: readonly BatchPriceUpdateCustomerLike[]
): BatchPriceUpdateSelection {
	const selection: BatchPriceUpdateSelection = {};
	for (const customer of customers) {
		for (const sale of customer.sales) {
			selection[sale.sale_id] = true;
		}
	}
	return selection;
}

/** Deselect every eligible sale while keeping the selection shape complete. */
export function clearBatchSelection(
	customers: readonly BatchPriceUpdateCustomerLike[]
): BatchPriceUpdateSelection {
	const selection: BatchPriceUpdateSelection = {};
	for (const customer of customers) {
		for (const sale of customer.sales) {
			selection[sale.sale_id] = false;
		}
	}
	return selection;
}

/** True when every eligible sale of the customer is selected. */
export function isBatchCustomerSelected(
	selection: Readonly<BatchPriceUpdateSelection>,
	customer: BatchPriceUpdateCustomerLike
): boolean {
	return (
		customer.sales.length > 0 &&
		customer.sales.every((sale) => selection[sale.sale_id] === true)
	);
}

/**
 * Toggle an entire customer: select all of its eligible sales unless every one
 * is already selected, in which case deselect all of them.
 */
export function toggleBatchCustomer(
	selection: Readonly<BatchPriceUpdateSelection>,
	customer: BatchPriceUpdateCustomerLike
): BatchPriceUpdateSelection {
	const next: BatchPriceUpdateSelection = { ...selection };
	const select = !isBatchCustomerSelected(selection, customer);
	for (const sale of customer.sales) {
		next[sale.sale_id] = select;
	}
	return next;
}

/** Toggle one sale, leaving every other selection untouched. */
export function toggleBatchSale(
	selection: Readonly<BatchPriceUpdateSelection>,
	saleId: string
): BatchPriceUpdateSelection {
	return { ...selection, [saleId]: selection[saleId] !== true };
}

/** Selected sale ids in preview order. */
export function selectedBatchSaleIds(
	customers: readonly BatchPriceUpdateCustomerLike[],
	selection: Readonly<BatchPriceUpdateSelection>
): string[] {
	const ids: string[] = [];
	for (const customer of customers) {
		for (const sale of customer.sales) {
			if (selection[sale.sale_id] === true) ids.push(sale.sale_id);
		}
	}
	return ids;
}

/** Selected customer ids (only customers with at least one selected sale), in preview order. */
export function selectedBatchCustomerIds(
	customers: readonly BatchPriceUpdateCustomerLike[],
	selection: Readonly<BatchPriceUpdateSelection>
): string[] {
	const ids: string[] = [];
	for (const customer of customers) {
		if (customer.sales.some((sale) => selection[sale.sale_id] === true)) {
			ids.push(customer.customer_id);
		}
	}
	return ids;
}

/** Counts for the selected subset plus the exact summed delta in cents and canonical form. */
export function summarizeBatchSelection(
	customers: readonly BatchPriceUpdateCustomerLike[],
	selection: Readonly<BatchPriceUpdateSelection>
): BatchSelectionSummary {
	let customerCount = 0;
	let saleCount = 0;
	let totalDeltaCents = 0n;

	for (const customer of customers) {
		let customerHasSelection = false;
		for (const sale of customer.sales) {
			if (selection[sale.sale_id] !== true) continue;
			customerHasSelection = true;
			saleCount += 1;
			totalDeltaCents += parseCents(sale.delta_total) ?? 0n;
		}
		if (customerHasSelection) customerCount += 1;
	}

	return {
		customerCount,
		saleCount,
		totalDeltaCents,
		totalDelta: formatCents(totalDeltaCents)
	};
}

/**
 * Stable signature of the current selection and trimmed note. The dialog keeps
 * the same idempotency key while this signature is unchanged so retries replay
 * safely, and generates a new one when the operator edits either input.
 */
export function batchPriceUpdateSignature(
	customers: readonly BatchPriceUpdateCustomerLike[],
	selection: Readonly<BatchPriceUpdateSelection>,
	note = ''
): string {
	const saleIds = [...selectedBatchSaleIds(customers, selection)].sort();
	return JSON.stringify([saleIds, note.trim()]);
}

/** Random idempotency key with a fallback for environments without `crypto.randomUUID`. */
export function newBatchPriceUpdateIdempotencyKey(): string {
	if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
		return crypto.randomUUID();
	}
	if (typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function') {
		const bytes = new Uint8Array(16);
		crypto.getRandomValues(bytes);
		return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
	}
	return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
}

/**
 * Assemble the `applyBatchPriceUpdates` payload and its idempotency state.
 * The key is retained when `idempotency` carries the same signature (a retry
 * after a failure), and regenerated when selection or note changes.
 */
export function buildBatchPriceUpdatePayload(input: {
	customers: readonly BatchPriceUpdateCustomerLike[];
	selection: Readonly<BatchPriceUpdateSelection>;
	note?: string;
	idempotency?: BatchPriceUpdateIdempotency | null;
	createKey?: () => string;
}): BatchPriceUpdatePayloadResult {
	const trimmedNote = (input.note ?? '').trim();
	const signature = batchPriceUpdateSignature(input.customers, input.selection, trimmedNote);
	const previous = input.idempotency ?? null;
	const key =
		previous !== null && previous.signature === signature
			? previous.key
			: (input.createKey ?? newBatchPriceUpdateIdempotencyKey)();
	const idempotency: BatchPriceUpdateIdempotency = { key, signature };
	const payload: ApplyBatchPriceUpdatesRequest = {
		customer_ids: selectedBatchCustomerIds(input.customers, input.selection),
		sale_ids: selectedBatchSaleIds(input.customers, input.selection),
		idempotency_key: key,
		...(trimmedNote !== '' ? { note: trimmedNote } : {})
	};
	return { payload, idempotency };
}
