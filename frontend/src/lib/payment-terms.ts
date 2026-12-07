/**
 * Pure payment-term parsing and tri-state PATCH resolution helpers.
 *
 * Kept free of `.svelte.ts` imports so `node --test` verifies parsing and
 * tri-state clearing behavior directly.
 */

export const MAX_PAYMENT_TERM_DAYS = 3650;

const INTEGER_RE = /^\d+$/;

/**
 * Parse a payment-term input string (in days).
 *
 * - Blank/whitespace -> `undefined` (no value provided).
 * - Whole number in `0..=MAX_PAYMENT_TERM_DAYS` -> parsed `number`.
 * - Any other input -> `null` (validation error).
 */
export function parsePaymentTermDaysInput(raw: string): number | undefined | null {
	const trimmed = raw.trim();
	if (trimmed === '') return undefined;
	if (!INTEGER_RE.test(trimmed)) return null;
	const parsed = Number.parseInt(trimmed, 10);
	if (!Number.isSafeInteger(parsed) || parsed < 0 || parsed > MAX_PAYMENT_TERM_DAYS) {
		return null;
	}
	return parsed;
}

/**
 * Resolve the tri-state `payment_term_days` value for a PATCH request:
 *
 * - A typed number (including `0`) sets that value.
 * - Blank input when the record currently has a value (including `0`) sends
 *   explicit `null` to clear it.
 * - Blank input when the record already has no value omits the field
 *   (`undefined`).
 */
export function resolvePaymentTermPatch(
	typed: number | undefined,
	current: number | null | undefined
): number | null | undefined {
	if (typed !== undefined) return typed;
	if (current !== null && current !== undefined) return null;
	return undefined;
}
