/**
 * Exact integer-cent helpers for UI previews (amount to charge at the till,
 * remaining credit limit, oldest-first receipt and supplier payment allocation).
 * The server remains the only validator and source of truth; figures returned
 * by the API are rendered verbatim.
 */

const MONEY_PATTERN = /^(-)?(\d+)(?:\.(\d{1,2}))?$/;

/** Parse a decimal string with at most two fractional digits into integer cents. */
export function parseCents(raw: string): bigint | null {
	const trimmed = raw.trim();
	if (!trimmed) return null;
	const match = MONEY_PATTERN.exec(trimmed);
	if (!match) return null;
	const negative = match[1] === '-';
	const whole = BigInt(match[2] ?? '0');
	const frac = (match[3] ?? '').padEnd(2, '0');
	const cents = whole * 100n + BigInt(frac);
	return negative ? -cents : cents;
}

/** Format integer cents as a fixed two-decimal string (e.g. `1250n` -> `"12.50"`). */
export function formatCents(cents: bigint): string {
	const negative = cents < 0n;
	const abs = negative ? -cents : cents;
	const whole = abs / 100n;
	const frac = (abs % 100n).toString().padStart(2, '0');
	return `${negative ? '-' : ''}${whole}.${frac}`;
}

export function minCents(a: bigint, b: bigint): bigint {
	return a < b ? a : b;
}

export function maxCents(a: bigint, b: bigint): bigint {
	return a > b ? a : b;
}

const PERCENT_PATTERN = /^(-)?(\d+)(?:\.(\d{1,2}))?$/;

/** Parse a percentage with at most two decimals into hundredths (`"35.5"` -> 3550). */
export function parsePercent(raw: string): number | null {
	const trimmed = raw.trim();
	if (!trimmed) return null;
	const match = PERCENT_PATTERN.exec(trimmed);
	if (!match) return null;
	const negative = match[1] === '-';
	const whole = Number(match[2] ?? '0');
	const frac = Number((match[3] ?? '').padEnd(2, '0'));
	const hundredths = whole * 100 + frac;
	return negative ? -hundredths : hundredths;
}

/** Format hundredths of a percent as a two-decimal string (`3550` -> `"35.50"`). */
export function formatPercent(hundredths: number): string {
	const negative = hundredths < 0;
	const abs = Math.abs(Math.round(hundredths));
	const whole = Math.floor(abs / 100);
	const frac = (abs % 100).toString().padStart(2, '0');
	return `${negative ? '-' : ''}${whole}.${frac}`;
}

/**
 * Integer division rounded half away from zero, the rule the server applies to
 * money, so a live preview and the saved row agree to the cent.
 */
function divideRounded(numerator: bigint, denominator: bigint): bigint {
	const negative = numerator < 0n !== denominator < 0n;
	const n = numerator < 0n ? -numerator : numerator;
	const d = denominator < 0n ? -denominator : denominator;
	const rounded = (n * 2n + d) / (d * 2n);
	return negative ? -rounded : rounded;
}

/** `cost * (1 + markup/100)` in cents, rounded once. `markup` is in hundredths. */
export function priceFromMarkup(costCents: bigint, markupHundredths: number): bigint {
	return divideRounded(costCents * (10_000n + BigInt(markupHundredths)), 10_000n);
}

/** The markup a price implies, in hundredths of a percent. `costCents` must be positive. */
export function markupFromPrice(costCents: bigint, priceCents: bigint): number {
	return Number(divideRounded((priceCents - costCents) * 10_000n, costCents));
}

/** `newCost * basePrice / baseCost` in cents, rounded once: the ratio the server keeps. */
export function scalePrice(
	newCostCents: bigint,
	baseCostCents: bigint,
	basePriceCents: bigint
): bigint {
	return divideRounded(newCostCents * basePriceCents, baseCostCents);
}

function allocateByOldest<T extends { outstanding: string; completed_at: string }>(
	amountCents: bigint,
	items: ReadonlyArray<T>,
	getId: (item: T) => string
): Record<string, string> {
	const result: Record<string, string> = {};
	if (amountCents <= 0n) return result;

	const ordered = [...items].sort((a, b) => a.completed_at.localeCompare(b.completed_at));
	let remaining = amountCents;

	for (const item of ordered) {
		if (remaining <= 0n) break;
		const due = parseCents(item.outstanding);
		if (due === null || due <= 0n) continue;
		const take = minCents(remaining, due);
		if (take > 0n) {
			result[getId(item)] = formatCents(take);
			remaining -= take;
		}
	}

	return result;
}

/**
 * Convenience oldest-first prefill for the receipt form (S6). The server
 * validates the allocations the operator sends and then allocates any
 * remainder oldest-first itself; this only pre-populates the editable inputs
 * in the browser.
 */
export function allocateOldestFirst(
	amountCents: bigint,
	sales: ReadonlyArray<{ sale_id: string; outstanding: string; completed_at: string }>
): Record<string, string> {
	return allocateByOldest(amountCents, sales, (sale) => sale.sale_id);
}

/**
 * Convenience oldest-first prefill for the supplier payment form (S8). The
 * server validates the allocations the operator sends and then allocates any
 * remainder oldest-first itself; this only pre-populates editable browser
 * inputs.
 */
export function allocatePurchasesOldestFirst(
	amountCents: bigint,
	purchases: ReadonlyArray<{ purchase_id: string; outstanding: string; completed_at: string }>
): Record<string, string> {
	return allocateByOldest(amountCents, purchases, (purchase) => purchase.purchase_id);
}

/**
 * Maximum credit eligible for refund (`min(unappliedCredit, -balance)` when
 * both are positive, else `0n`). Mirrors the server invariant
 * `amount <= U && balance + amount <= 0`.
 */
export function maxRefundableCents(balance: string, unappliedCredit: string): bigint {
	const bal = parseCents(balance);
	const unapplied = parseCents(unappliedCredit);
	if (bal === null || unapplied === null || bal >= 0n || unapplied <= 0n) return 0n;
	return maxCents(0n, minCents(unapplied, -bal));
}
