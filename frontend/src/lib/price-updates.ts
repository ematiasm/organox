/**
 * Pure exact-cent helpers for the unpaid sale price-update UI:
 *
 * - effective open-sale balances after pending price updates,
 * - oldest-first allocation over those effective balances,
 * - touched-sale detection and the `expected_price_adjustment_total` guard
 *   matching the backend `emit_receipt_price_updates` pass,
 * - the live customer receipt preview (original balance, applied breakdown,
 *   payment allocations and remaining balance).
 *
 * The server remains the only validator and source of truth. Every helper
 * works in integer cents (BigInt) so a preview never disagrees to the cent.
 */

import { formatCents, minCents, parseCents } from './money.ts';

/** One pending price-update sale, in the shape the account preview exposes. */
export interface PriceUpdateSaleLike {
	sale_id: string;
	open_outstanding: string;
	delta_total: string;
}

/** One open sale row needed to keep FIFO order stable. */
export interface OpenSaleLike {
	sale_id: string;
	outstanding: string;
	completed_at: string;
}

export interface OpenSaleWithDocLike extends OpenSaleLike {
	doc_number?: number | null;
}

export interface PriceUpdatePreviewItemLike {
	product_name: string;
	sku?: string | null;
	unit_code?: string | null;
	net_quantity: string;
	previous_unit_price: string;
	new_unit_price: string;
	delta_amount: string;
}

/** A pending sale preview with its itemized breakdown. */
export interface PriceUpdatePreviewSaleLike extends PriceUpdateSaleLike {
	sale_doc_number?: number | null;
	unpaid_ratio: string;
	items: readonly PriceUpdatePreviewItemLike[];
}

export interface PriceUpdateAllocationLike {
	sale_id: string;
	amount: string;
}

export interface ReceiptPreviewAllocation {
	sale_id: string;
	sale_doc_number: number | null;
	paid: string;
	remaining: string;
}

export interface ReceiptPreviewPriceItem {
	sale_id: string;
	sale_doc_number: number | null;
	product_name: string;
	sku: string | null;
	unit_code: string;
	net_quantity: string;
	unpaid_ratio: string;
	previous_unit_price: string;
	new_unit_price: string;
	delta_amount: string;
}

export interface ReceiptPreviewData {
	originalBalance: string;
	adjustedBalance: string;
	totalDelta: string;
	priceUpdateItems: ReceiptPreviewPriceItem[];
	paymentAmount: string;
	remainingBalance: string;
	creditInFavor: string;
	allocations: ReceiptPreviewAllocation[];
	applyPriceUpdates: boolean;
}

/** UI context the drawer attaches to the pure preview data. */
export interface ReceiptPreviewTicket {
	data: ReceiptPreviewData;
	customerName: string;
	receiptDocNumber: string | null;
	debitNoteNumbers: string[];
	methodLabel: string | null;
	note: string | null;
	paid: boolean;
}

export interface TouchedPriceUpdatesResult {
	touchedSaleIds: Set<string>;
	/** Canonical two-decimal wire value for `expected_price_adjustment_total`. */
	expectedAdjustmentTotal: string;
}

function compareOpenSales(a: OpenSaleLike, b: OpenSaleLike): number {
	const byDate = a.completed_at.localeCompare(b.completed_at);
	if (byDate !== 0) return byDate;
	return a.sale_id.localeCompare(b.sale_id);
}

/**
 * Map every pending sale to its effective open balance:
 * `open_outstanding + (applyPriceUpdates ? delta_total : 0)`, clamped at zero.
 */
export function effectiveOpenSaleBalances(
	sales: readonly PriceUpdateSaleLike[],
	applyPriceUpdates: boolean
): Map<string, bigint> {
	const balances = new Map<string, bigint>();
	for (const sale of sales) {
		const base = parseCents(sale.open_outstanding) ?? 0n;
		const delta = applyPriceUpdates ? (parseCents(sale.delta_total) ?? 0n) : 0n;
		const value = base + delta;
		balances.set(sale.sale_id, value > 0n ? value : 0n);
	}
	return balances;
}

/**
 * Oldest-first prefill over effective open-sale balances, mirroring the
 * server FIFO pass after pending price updates are applied. Sales without a
 * pending price update keep their current open balance.
 */
export function allocateEffectiveOldestFirst(
	amountCents: bigint,
	openSales: readonly OpenSaleLike[],
	previewSales: readonly PriceUpdateSaleLike[],
	applyPriceUpdates: boolean
): Record<string, string> {
	const result: Record<string, string> = {};
	if (amountCents <= 0n) return result;

	const effective = effectiveOpenSaleBalances(previewSales, applyPriceUpdates);
	let remaining = amountCents;
	for (const sale of [...openSales].sort(compareOpenSales)) {
		if (remaining <= 0n) break;
		const due = effective.get(sale.sale_id) ?? (parseCents(sale.outstanding) ?? 0n);
		if (due <= 0n) continue;
		const take = minCents(remaining, due);
		if (take > 0n) {
			result[sale.sale_id] = formatCents(take);
			remaining -= take;
		}
	}
	return result;
}

/**
 * Mirror `emit_receipt_price_updates` touched-sale detection and sum the
 * deltas of the debit notes it would emit. A negative delta that extinguishes
 * the sale still emits when payment surplus remains for that sale.
 */
export function computeTouchedPriceUpdates(input: {
	amount: string;
	allocations: readonly PriceUpdateAllocationLike[];
	openSales: readonly OpenSaleLike[];
	previewSales: readonly { sale_id: string; delta_total: string }[];
}): TouchedPriceUpdatesResult {
	const amount = parseCents(input.amount) ?? 0n;
	const parsedAllocations = input.allocations.map((allocation) => ({
		sale_id: allocation.sale_id,
		cents: parseCents(allocation.amount) ?? 0n
	}));

	const touched = new Set<string>();
	for (const allocation of parsedAllocations) {
		if (allocation.cents > 0n) touched.add(allocation.sale_id);
	}

	const explicitTotal = parsedAllocations.reduce((sum, allocation) => sum + allocation.cents, 0n);
	let remaining = amount - explicitTotal;
	if (remaining < 0n) remaining = 0n;

	const deltaBySale = new Map<string, bigint>();
	for (const sale of input.previewSales) {
		deltaBySale.set(sale.sale_id, parseCents(sale.delta_total) ?? 0n);
	}

	for (const sale of [...input.openSales].sort(compareOpenSales)) {
		const delta = deltaBySale.get(sale.sale_id) ?? 0n;
		const saleOutstanding = parseCents(sale.outstanding) ?? 0n;
		const updatedOutstanding = saleOutstanding + delta;
		const named = parsedAllocations
			.filter((allocation) => allocation.sale_id === sale.sale_id)
			.reduce((sum, allocation) => sum + allocation.cents, 0n);
		const room = updatedOutstanding - named;
		const topUp = minCents(remaining, room > 0n ? room : 0n);
		remaining -= topUp;
		const extinguishingDecrease =
			delta < 0n && updatedOutstanding === 0n && saleOutstanding > 0n;
		if (named + topUp > 0n || (remaining > 0n && extinguishingDecrease)) {
			touched.add(sale.sale_id);
		}
	}

	let expected = 0n;
	for (const sale of input.previewSales) {
		if (touched.has(sale.sale_id)) {
			expected += parseCents(sale.delta_total) ?? 0n;
		}
	}
	return { touchedSaleIds: touched, expectedAdjustmentTotal: formatCents(expected) };
}

/**
 * Build the live customer receipt ticket data. Explicit allocations are
 * applied first and any remaining payment is spread oldest-first across the
 * effective open balances, exactly as the server does.
 */
export function buildReceiptPreview(input: {
	openSales: readonly OpenSaleWithDocLike[];
	previewSales: readonly PriceUpdatePreviewSaleLike[];
	applyPriceUpdates: boolean;
	paymentCents: bigint;
	allocations?: readonly PriceUpdateAllocationLike[];
}): ReceiptPreviewData {
	const openSales = [...input.openSales].sort(compareOpenSales);
	const effective = effectiveOpenSaleBalances(input.previewSales, input.applyPriceUpdates);

	let originalCents = 0n;
	let adjustedCents = 0n;
	const due = new Map<string, bigint>();
	for (const sale of openSales) {
		const original = parseCents(sale.outstanding) ?? 0n;
		const current = effective.get(sale.sale_id) ?? original;
		originalCents += original;
		adjustedCents += current;
		due.set(sale.sale_id, current);
	}

	const paid = new Map<string, bigint>();
	const explicit = input.allocations ?? [];
	let explicitTotal = 0n;
	for (const allocation of explicit) {
		const cents = parseCents(allocation.amount) ?? 0n;
		if (cents <= 0n) continue;
		explicitTotal += cents;
		const currentDue = due.get(allocation.sale_id);
		if (currentDue === undefined) continue;
		const take = minCents(cents, currentDue);
		paid.set(allocation.sale_id, (paid.get(allocation.sale_id) ?? 0n) + take);
		due.set(allocation.sale_id, currentDue - take);
	}

	let remainingPayment = input.paymentCents > explicitTotal ? input.paymentCents - explicitTotal : 0n;
	for (const sale of openSales) {
		if (remainingPayment <= 0n) break;
		const currentDue = due.get(sale.sale_id) ?? 0n;
		if (currentDue <= 0n) continue;
		const take = minCents(remainingPayment, currentDue);
		paid.set(sale.sale_id, (paid.get(sale.sale_id) ?? 0n) + take);
		due.set(sale.sale_id, currentDue - take);
		remainingPayment -= take;
	}

	let remainingCents = 0n;
	const allocations: ReceiptPreviewAllocation[] = openSales.map((sale) => {
		const remaining = due.get(sale.sale_id) ?? 0n;
		remainingCents += remaining;
		return {
			sale_id: sale.sale_id,
			sale_doc_number: sale.doc_number ?? null,
			paid: formatCents(paid.get(sale.sale_id) ?? 0n),
			remaining: formatCents(remaining)
		};
	});

	const priceUpdateItems: ReceiptPreviewPriceItem[] = [];
	if (input.applyPriceUpdates) {
		for (const sale of input.previewSales) {
			for (const item of sale.items) {
				priceUpdateItems.push({
					sale_id: sale.sale_id,
					sale_doc_number: sale.sale_doc_number ?? null,
					product_name: item.product_name,
					sku: item.sku ?? null,
					unit_code: item.unit_code ?? '',
					net_quantity: item.net_quantity,
					unpaid_ratio: sale.unpaid_ratio,
					previous_unit_price: item.previous_unit_price,
					new_unit_price: item.new_unit_price,
					delta_amount: item.delta_amount
				});
			}
		}
	}

	return {
		originalBalance: formatCents(originalCents),
		adjustedBalance: formatCents(adjustedCents),
		totalDelta: formatCents(adjustedCents - originalCents),
		priceUpdateItems,
		paymentAmount: formatCents(input.paymentCents > 0n ? input.paymentCents : 0n),
		remainingBalance: formatCents(remainingCents),
		creditInFavor: formatCents(remainingPayment > 0n ? remainingPayment : 0n),
		allocations,
		applyPriceUpdates: input.applyPriceUpdates
	};
}

/**
 * Format a decimal ratio (`"0.500000"`) as a compact percentage (`"50"`),
 * trimming trailing fractional zeros so it reads like the design labels.
 */
export function formatUnpaidPercent(ratio: string): string {
	const match = /^(-)?(\d+)(?:[.,](\d+))?$/.exec(ratio.trim());
	if (!match) return '0';
	const whole = BigInt(match[2] ?? '0');
	const frac = (match[3] ?? '').padEnd(6, '0').slice(0, 6);
	let micros = whole * 1_000_000n + BigInt(frac);
	if (match[1] === '-') micros = -micros;
	const negative = micros < 0n;
	const abs = negative ? -micros : micros;
	const hundredths = (abs + 50n) / 100n;
	const wholePercent = hundredths / 100n;
	const fracPercent = hundredths % 100n;
	const sign = negative ? '-' : '';
	if (fracPercent === 0n) return `${sign}${wholePercent}`;
	if (fracPercent % 10n === 0n) return `${sign}${wholePercent}.${fracPercent / 10n}`;
	return `${sign}${wholePercent}.${fracPercent.toString().padStart(2, '0')}`;
}
