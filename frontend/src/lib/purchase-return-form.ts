/**
 * Pure helpers for recording a purchase return from the Purchases workspace.
 *
 * A return is always a child of one purchase: it can only carry quantities of
 * lines that purchase holds. These helpers build the request lines from those
 * lines and preview how the estimated total splits between open-payable debt
 * cancelled first and the paid surplus left over. The server remains the
 * authoritative calculator; the preview only guides the operator on screen.
 */

import { maxCents, minCents, parseCents } from './money.ts';

export type PurchaseReturnPreviewLine = {
	unit_cost: string;
	quantity: number;
};

export type PurchaseReturnPreview = {
	totalCents: bigint;
	debtCents: bigint;
	surplusCents: bigint;
	walletCapCents: bigint;
};

/**
 * Estimated split of the return being typed: the open payable is cancelled
 * first and whatever exceeds it is surplus. Non-positive or non-finite
 * quantities contribute nothing, and a negative capacity reads as zero.
 */
export function purchaseReturnPreview(
	lines: ReadonlyArray<PurchaseReturnPreviewLine>,
	outstanding: string,
	walletCapacity: string
): PurchaseReturnPreview {
	let totalFloat = 0;
	for (const line of lines) {
		if (!Number.isFinite(line.quantity) || line.quantity <= 0) continue;
		const costCents = parseCents(line.unit_cost) ?? 0n;
		totalFloat += line.quantity * Number(costCents);
	}
	const totalCents = BigInt(Math.round(totalFloat));
	const outstandingCents = maxCents(parseCents(outstanding) ?? 0n, 0n);
	const debtCents = minCents(totalCents, outstandingCents);
	const surplusCents = maxCents(totalCents - debtCents, 0n);
	const walletCapCents = maxCents(parseCents(walletCapacity) ?? 0n, 0n);
	return { totalCents, debtCents, surplusCents, walletCapCents };
}

/**
 * Request lines for `createPurchaseReturn`: only positive quantities of lines
 * the purchase actually holds, serialized as plain decimal strings.
 */
export function purchaseReturnRequestLines(
	quantities: Readonly<Record<string, number>>,
	validProductIds: ReadonlyArray<string>
): Array<{ product_id: string; quantity: string }> {
	const valid = new Set(validProductIds);
	return Object.entries(quantities)
		.filter(([productId, quantity]) => valid.has(productId) && quantity > 0)
		.map(([productId, quantity]) => ({ product_id: productId, quantity: String(quantity) }));
}

/** Plain-HTTP-safe idempotency key generator (works on LAN/tailnet without HTTPS). */
export function newPurchaseReturnIdempotencyKey(): string {
	if (typeof crypto.randomUUID === 'function') return crypto.randomUUID();
	if (typeof crypto.getRandomValues === 'function') {
		const bytes = new Uint8Array(16);
		crypto.getRandomValues(bytes);
		return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
	}
	return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
}
