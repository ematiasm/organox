/**
 * Exact integer-cent helpers for UI previews (amount to charge at the till,
 * remaining credit limit, oldest-first receipt and supplier payment allocation).
 * The server remains the only validator and source of truth.
 *
 * Two formats live here and they are not interchangeable. `formatCents` and
 * `formatPercent` produce the canonical wire form (`"1250.50"`, `"35.50"`) that
 * inputs and the API exchange, and they never change with the locale; the
 * localized display form is `formatMoney` in `i18n/core.ts`.
 *
 * Parsing accepts `.` or `,` as the single decimal separator, because an
 * operator on a Spanish keyboard types `12,50`. Thousands separators are never
 * accepted, so an amount is never ambiguous: money and percentages take two
 * decimals, and a three-decimal quantity field reads `1.500` as one and a half
 * units rather than as fifteen hundred.
 */

const MONEY_DECIMALS = 2;
const QUANTITY_DECIMALS = 3;

function decimalPattern(maxDecimals: number): RegExp {
	return new RegExp(`^(-)?(\\d+)(?:[.,](\\d{1,${maxDecimals}}))?$`);
}

const MONEY_PATTERN = decimalPattern(MONEY_DECIMALS);
const QUANTITY_PATTERN = decimalPattern(QUANTITY_DECIMALS);

/** Parse a decimal string with at most two fractional digits into integer cents. */
export function parseCents(raw: string): bigint | null {
	const match = MONEY_PATTERN.exec(raw.trim());
	if (!match) return null;
	const negative = match[1] === '-';
	const whole = BigInt(match[2] ?? '0');
	const frac = (match[3] ?? '').padEnd(2, '0');
	const cents = whole * 100n + BigInt(frac);
	return negative ? -cents : cents;
}

/** Parse a decimal string with at most three fractional digits into integer thousandths. */
export function parseQuantityMillis(raw: string): bigint | null {
	const match = QUANTITY_PATTERN.exec(raw.trim());
	if (!match) return null;
	const negative = match[1] === '-';
	const whole = BigInt(match[2] ?? '0');
	const frac = (match[3] ?? '').padEnd(3, '0');
	const millis = whole * 1000n + BigInt(frac);
	return negative ? -millis : millis;
}

/**
 * Canonicalize a decimal a human typed, or reject it: `"12,50"` -> `"12.50"`,
 * `"1.500"` -> `null` at two decimals. Digits are kept as typed; only the
 * separator is replaced, so the value the server receives is the value on
 * screen. Rejection carries the rule to the caller: no thousands separator and
 * at most `maxDecimals` decimals.
 */
export function normalizeDecimalInput(raw: string, maxDecimals = MONEY_DECIMALS): string | null {
	const trimmed = raw.trim();
	const match = decimalPattern(maxDecimals).exec(trimmed);
	if (!match) return null;
	const sign = match[1] ?? '';
	const separator = match[3] === undefined ? '' : `.${match[3]}`;
	return `${sign}${match[2]}${separator}`;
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

/** Parse a percentage with at most two decimals into hundredths (`"35.5"` -> 3550). */
export function parsePercent(raw: string): number | null {
	const match = MONEY_PATTERN.exec(raw.trim());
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

/**
 * Compute a line subtotal in cents (`ROUND(quantity * unit_cost, 2)` half away
 * from zero), matching the server's `line_subtotal`.
 */
export function lineSubtotalCents(quantityRaw: string, unitCostRaw: string): bigint | null {
	const qty = parseQuantityMillis(quantityRaw);
	const cost = parseCents(unitCostRaw);
	if (qty === null || cost === null || qty < 0n || cost < 0n) return null;
	return divideRounded(qty * cost, 1000n);
}

/**
 * Back-calculate a two-decimal unit cost in cents from a line subtotal and
 * positive quantity (`ROUND(subtotal / quantity, 2)` half away from zero).
 */
export function unitCostFromSubtotalCents(subtotalRaw: string, quantityRaw: string): bigint | null {
	const sub = parseCents(subtotalRaw);
	const qty = parseQuantityMillis(quantityRaw);
	if (sub === null || qty === null || sub < 0n || qty <= 0n) return null;
	return divideRounded(sub * 1000n, qty);
}

/**
 * Derive the updated on-account input from the purchase total and current
 * payment row amounts. Returns `null` while any non-empty row is incomplete or
 * invalid so typing does not cause the field to jump.
 */
export function autoOnAccountFromPayments(
	totalCents: bigint,
	paymentAmounts: readonly string[],
	currentOnAccount: string
): string | null {
	if (totalCents <= 0n) return null;
	let paidCents = 0n;
	for (const raw of paymentAmounts) {
		const trimmed = raw.trim();
		if (trimmed === '') continue;
		const parsed = parseCents(trimmed);
		if (parsed === null || parsed < 0n) return null;
		paidCents += parsed;
	}
	if (paidCents === 0n) {
		return currentOnAccount.trim() === '' ? '' : formatCents(totalCents);
	}
	const remainder = totalCents - paidCents;
	return remainder > 0n ? formatCents(remainder) : '';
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
