/**
 * Pure Expenses workspace helpers.
 *
 * Kept free of `.svelte.ts` imports so `node --test` verifies overdue
 * boundaries, visibility rules, exact-cent summaries, query strings,
 * tri-state metadata patches and split-tender validation directly. The server
 * remains the only validator and source of truth.
 */

import type {
	ExpenseCategory,
	ExpenseListItem,
	ExpenseListParams,
	ExpenseStatus,
	ExpenseTenderInput,
	UpdateExpenseInput
} from './api/client.ts';
import { isOverdueDate } from './dates.ts';
import { formatCents, normalizeDecimalInput, parseCents } from './money.ts';
import { buildTenderPayload } from './operational-payments.ts';

/** Maximum number of split tenders the API accepts on one expense operation. */
export const MAX_EXPENSE_TENDERS = 20;

/** Expense lifecycle statuses in filter order. */
export const EXPENSE_STATUSES = [
	'pending',
	'partial',
	'paid',
	'voided'
] as const satisfies readonly ExpenseStatus[];

/** Validate a URL query parameter against the known expense statuses. */
export function parseExpenseStatus(raw: string | null | undefined): ExpenseStatus | undefined {
	if (!raw) return undefined;
	return (EXPENSE_STATUSES as readonly string[]).includes(raw)
		? (raw as ExpenseStatus)
		: undefined;
}

/**
 * Keyset pagination: keep the cursor (`before_id`) that opened each page so
 * Previous can return to it without offset drift. The first page is `null`.
 */
export function pushExpenseCursor(
	stack: ReadonlyArray<string | null>,
	currentBeforeId: string | null
): Array<string | null> {
	return [...stack, currentBeforeId];
}

/** Pop the cursor of the previous page, or `null` when already on page one. */
export function popExpenseCursor(
	stack: ReadonlyArray<string | null>
): { stack: Array<string | null>; beforeId: string | null } | null {
	if (stack.length === 0) return null;
	return {
		stack: stack.slice(0, -1),
		beforeId: stack[stack.length - 1] ?? null
	};
}

/** Owner category management view: inactive rows appear only when requested. */
export function visibleExpenseCategories(
	categories: ReadonlyArray<ExpenseCategory>,
	includeInactive: boolean
): ExpenseCategory[] {
	return categories.filter((category) => includeInactive || category.is_active);
}

/** Whether an open expense's due date is strictly before `todayIso`. */
export function isExpenseOverdue(
	expense: { status: ExpenseStatus; due_date?: string | null },
	todayIso: string
): boolean {
	if (expense.status !== 'pending' && expense.status !== 'partial') return false;
	return isOverdueDate(expense.due_date, todayIso);
}

/** Only pending and partial expenses can receive payments. */
export function canPayExpense(status: ExpenseStatus): boolean {
	return status === 'pending' || status === 'partial';
}

/** Mutable metadata can still be edited on every non-voided expense. */
export function canEditExpenseMetadata(status: ExpenseStatus): boolean {
	return status !== 'voided';
}

/** Only an owner can void an expense with no active (non-reversed) payments. */
export function canVoidExpense(
	expense: {
		status: ExpenseStatus;
		payments?: ReadonlyArray<{ is_reversed: boolean }>;
	},
	isOwner: boolean
): boolean {
	return voidExpenseBlockerReason(expense, isOwner) === null;
}

/** Why voiding is unavailable for the viewer and expense state. */
export type VoidExpenseBlocker = 'not_owner' | 'voided' | 'active_payments';

/** Count the payments on an expense that are still active (not reversed). */
export function activeExpensePaymentsCount(expense: {
	payments?: ReadonlyArray<{ is_reversed: boolean }>;
}): number {
	return (expense.payments ?? []).filter((payment) => !payment.is_reversed).length;
}

/** Return the first reason voiding is blocked, or `null` when allowed. */
export function voidExpenseBlockerReason(
	expense: {
		status: ExpenseStatus;
		payments?: ReadonlyArray<{ is_reversed: boolean }>;
	},
	isOwner: boolean
): VoidExpenseBlocker | null {
	if (!isOwner) return 'not_owner';
	if (expense.status === 'voided') return 'voided';
	if (activeExpensePaymentsCount(expense) > 0) return 'active_payments';
	return null;
}

export interface ExpenseTotals {
	accrued: string;
	paid: string;
	pending: string;
	overdueCount: number;
	overdueTotal: string;
}

/**
 * Aggregate the visible page's non-voided expenses in integer cents. The result
 * mirrors the summary tab's semantics (outstanding is pending, overdue uses the
 * business-day boundary supplied by the caller).
 */
export function summarizeVisibleExpenses(
	items: ReadonlyArray<ExpenseListItem>,
	todayIso: string
): ExpenseTotals {
	let accrued = 0n;
	let paid = 0n;
	let pending = 0n;
	let overdueTotal = 0n;
	let overdueCount = 0;

	for (const item of items) {
		if (item.status === 'voided' || item.is_voided) continue;
		accrued += parseCents(item.total) ?? 0n;
		paid += parseCents(item.paid_total) ?? 0n;
		const outstanding = parseCents(item.outstanding_total) ?? 0n;
		pending += outstanding;
		if (isExpenseOverdue(item, todayIso)) {
			overdueCount += 1;
			overdueTotal += outstanding;
		}
	}

	return {
		accrued: formatCents(accrued),
		paid: formatCents(paid),
		pending: formatCents(pending),
		overdueCount,
		overdueTotal: formatCents(overdueTotal)
	};
}

/**
 * Build the canonical `/api/v1/expenses` query string for the active filters.
 * Returns an empty string when no filter is set.
 */
export function buildExpenseListQuery(params: ExpenseListParams): string {
	const search = new URLSearchParams();
	const q = optionalTrimmed(params.q);
	if (q) search.set('q', q);
	const categoryId = optionalTrimmed(params.category_id);
	if (categoryId) search.set('category_id', categoryId);
	const supplierId = optionalTrimmed(params.supplier_id);
	if (supplierId) search.set('supplier_id', supplierId);
	if (params.status) search.set('status', params.status);
	if (typeof params.overdue === 'boolean') {
		search.set('overdue', String(params.overdue));
	}
	const dateFrom = optionalTrimmed(params.date_from);
	if (dateFrom) search.set('date_from', dateFrom);
	const dateTo = optionalTrimmed(params.date_to);
	if (dateTo) search.set('date_to', dateTo);
	if (
		typeof params.limit === 'number' &&
		Number.isSafeInteger(params.limit) &&
		params.limit > 0
	) {
		search.set('limit', String(params.limit));
	}
	const beforeId = optionalTrimmed(params.before_id);
	if (beforeId) search.set('before_id', beforeId);

	const qs = search.toString();
	return qs ? `?${qs}` : '';
}

export type ExpenseMetadataDraft = {
	due_date?: string | null;
	external_reference?: string | null;
	note?: string | null;
};

function normalizeOptionalText(value: string | null | undefined): string | null {
	if (typeof value !== 'string') return null;
	const trimmed = value.trim();
	return trimmed === '' ? null : trimmed;
}

/**
 * Produce the minimal tri-state PATCH for the mutable metadata fields.
 *
 * Each field resolves to `undefined` (omitted) when unchanged, `null` when
 * cleared, or the trimmed string when changed. Returns `null` when nothing
 * changed so the caller can skip the request.
 */
export function buildExpenseUpdatePatch(
	initial: ExpenseMetadataDraft,
	draft: ExpenseMetadataDraft
): UpdateExpenseInput | null {
	const patch: {
		due_date?: string | null;
		external_reference?: string | null;
		note?: string | null;
	} = {};

	for (const field of ['due_date', 'external_reference', 'note'] as const) {
		if (draft[field] === undefined) continue;
		const next = normalizeOptionalText(draft[field]);
		const current = normalizeOptionalText(initial[field]);
		if (next === current) continue;
		patch[field] = next;
	}

	return Object.keys(patch).length === 0 ? null : patch;
}

export type ExpenseTenderError =
	| 'too_many'
	| 'required'
	| 'method_required'
	| 'amount_required'
	| 'amount_invalid'
	| 'amount_positive'
	| 'exceeds_max';

export type ExpenseTenderValidation =
	| {
			ok: true;
			totalCents: bigint;
			total: string;
			tenders: ExpenseTenderInput[];
	  }
	| { ok: false; error: ExpenseTenderError; index?: number };

/**
 * Validate split tenders for an upfront or deferred expense payment. Amounts
 * are normalized to canonical two-decimal strings and optional references or
 * notes are trimmed. The sum must not exceed `maxAmountCents`; an empty list is
 * valid for upfront pay-later unless `required` is set.
 */
export function validateExpenseTenders(
	tenders: ReadonlyArray<ExpenseTenderInput>,
	maxAmountCents: bigint,
	options: { required?: boolean } = {}
): ExpenseTenderValidation {
	if (tenders.length > MAX_EXPENSE_TENDERS) return { ok: false, error: 'too_many' };
	if (tenders.length === 0) {
		if (options.required) return { ok: false, error: 'required' };
		return { ok: true, totalCents: 0n, total: '0.00', tenders: [] };
	}

	let totalCents = 0n;
	const normalized: ExpenseTenderInput[] = [];

	for (const [index, tender] of tenders.entries()) {
		const methodId = tender.payment_method_id.trim();
		if (methodId === '') {
			return { ok: false, error: 'method_required', index };
		}

		const rawAmount = tender.amount.trim();
		if (rawAmount === '') {
			return { ok: false, error: 'amount_required', index };
		}
		const decimal = normalizeDecimalInput(rawAmount, 2);
		const cents = decimal === null ? null : parseCents(decimal);
		if (cents === null) {
			return { ok: false, error: 'amount_invalid', index };
		}
		if (cents <= 0n) {
			return { ok: false, error: 'amount_positive', index };
		}

		totalCents += cents;
		normalized.push(
			buildTenderPayload({
				payment_method_id: methodId,
				amount: formatCents(cents),
				reference_number: tender.reference_number,
				note: tender.note
			})
		);
	}

	if (totalCents > maxAmountCents) {
		return { ok: false, error: 'exceeds_max' };
	}

	return {
		ok: true,
		totalCents,
		total: formatCents(totalCents),
		tenders: normalized
	};
}

function optionalTrimmed(value: string | null | undefined): string | undefined {
	if (typeof value !== 'string') return undefined;
	const trimmed = value.trim();
	return trimmed === '' ? undefined : trimmed;
}

/** Whether a fully specified date range starts after its end (`422` from the API). */
export function isInvertedDateRange(
	dateFrom: string | null | undefined,
	dateTo: string | null | undefined
): boolean {
	const from = optionalTrimmed(dateFrom);
	const to = optionalTrimmed(dateTo);
	if (!from || !to) return false;
	return from > to;
}

/** Active payment methods that belong to the given wallet, preserving API order. */
export function activeMethodsForWallet<
	T extends { id: string; wallet_id: string; is_active: boolean }
>(methods: ReadonlyArray<T>, walletId: string): T[] {
	return methods.filter((method) => method.wallet_id === walletId && method.is_active);
}

/** Drill-down source for a wallet movement that belongs to an `EXP-XXXXXX` expense. */
export function walletMovementExpenseSource(movement: {
	expense_id?: string | null;
}): { kind: 'expense'; id: string } | null {
	const id = optionalTrimmed(movement.expense_id);
	return id ? { kind: 'expense', id } : null;
}
