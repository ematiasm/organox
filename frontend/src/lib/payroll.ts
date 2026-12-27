/**
 * Pure Payroll workspace helpers.
 *
 * Kept free of `.svelte.ts` imports so `node --test` verifies exact-cent
 * settlement previews, form validation and payload normalization, status
 * affordances, employee balances, and keyset query strings directly. The
 * server remains the only validator and source of truth.
 */

import type {
	CreatePayrollProfileRequest,
	CreatePayrollSettlementRequest,
	PayFrequency,
	PayrollProfileListParams,
	PayrollSettlementItemKind,
	PayrollSettlementListParams,
	PayrollSettlementStatus,
	PayrollTenderInput,
	RecordPayrollProfilePaymentRequest,
	RecordPayrollSettlementPaymentRequest,
	UpdatePayrollProfileRequest
} from './api/client.ts';
import { isOverdueDate } from './dates.ts';
import type { MessagesKey } from './i18n/en.ts';
import { payrollSettlementStatusLabel } from './i18n/enums.ts';
import { formatCents, normalizeDecimalInput, parseCents } from './money.ts';
import { buildTenderPayload } from './operational-payments.ts';

/** Maximum number of split tenders the API accepts on one payroll operation. */
export const MAX_PAYROLL_TENDERS = 20;

/** Longest payroll note, void reason, or profile note accepted by the API. */
export const MAX_PAYROLL_NOTE_LENGTH = 500;

/** Longest manual settlement item label accepted by the API. */
export const MAX_PAYROLL_ITEM_LABEL_LENGTH = 200;

/** Longest idempotency key accepted by the API. */
export const MAX_PAYROLL_IDEMPOTENCY_KEY_LENGTH = 100;

/** Pay frequencies in UI order. */
export const PAY_FREQUENCIES = [
	'monthly',
	'biweekly',
	'weekly',
	'daily'
] as const satisfies readonly PayFrequency[];

/** Payroll settlement lifecycle statuses in filter order. */
export const PAYROLL_SETTLEMENT_STATUSES = [
	'pending',
	'partial',
	'paid',
	'voided'
] as const satisfies readonly PayrollSettlementStatus[];

/** Manual settlement adjustment kinds in UI order. */
export const PAYROLL_SETTLEMENT_ITEM_KINDS = [
	'addition',
	'deduction'
] as const satisfies readonly PayrollSettlementItemKind[];

/** Validate a URL query parameter against the known payroll statuses. */
export function parsePayrollSettlementStatus(
	raw: string | null | undefined
): PayrollSettlementStatus | undefined {
	if (!raw) return undefined;
	return (PAYROLL_SETTLEMENT_STATUSES as readonly string[]).includes(raw)
		? (raw as PayrollSettlementStatus)
		: undefined;
}

/** Validate a URL query parameter against the known pay frequencies. */
export function parsePayFrequency(raw: string | null | undefined): PayFrequency | undefined {
	if (!raw) return undefined;
	return (PAY_FREQUENCIES as readonly string[]).includes(raw) ? (raw as PayFrequency) : undefined;
}

/** Validate a URL query parameter against the known adjustment kinds. */
export function parsePayrollSettlementItemKind(
	raw: string | null | undefined
): PayrollSettlementItemKind | undefined {
	if (!raw) return undefined;
	return (PAYROLL_SETTLEMENT_ITEM_KINDS as readonly string[]).includes(raw)
		? (raw as PayrollSettlementItemKind)
		: undefined;
}

/**
 * Keyset pagination: keep the cursor (`before_id`) that opened each page so
 * Previous can return to it without offset drift. The first page is `null`.
 */
export function pushPayrollCursor(
	stack: ReadonlyArray<string | null>,
	currentBeforeId: string | null
): Array<string | null> {
	return [...stack, currentBeforeId];
}

/** Pop the cursor of the previous page, or `null` when already on page one. */
export function popPayrollCursor(
	stack: ReadonlyArray<string | null>
): { stack: Array<string | null>; beforeId: string | null } | null {
	if (stack.length === 0) return null;
	return {
		stack: stack.slice(0, -1),
		beforeId: stack[stack.length - 1] ?? null
	};
}

function optionalTrimmed(value: string | null | undefined): string | undefined {
	if (typeof value !== 'string') return undefined;
	const trimmed = value.trim();
	return trimmed === '' ? undefined : trimmed;
}

function positiveLimit(limit: number | null | undefined): number | undefined {
	return typeof limit === 'number' && Number.isSafeInteger(limit) && limit > 0 ? limit : undefined;
}

/** Build the canonical `/api/v1/payroll/settlements` query string. */
export function buildPayrollSettlementListQuery(params: PayrollSettlementListParams = {}): string {
	const search = new URLSearchParams();
	const q = optionalTrimmed(params.q);
	if (q) search.set('q', q);
	const profileId = optionalTrimmed(params.payroll_profile_id);
	if (profileId) search.set('payroll_profile_id', profileId);
	if (params.status) search.set('status', params.status);
	if (typeof params.overdue_only === 'boolean') {
		search.set('overdue_only', String(params.overdue_only));
	}
	const dateFrom = optionalTrimmed(params.date_from);
	if (dateFrom) search.set('date_from', dateFrom);
	const dateTo = optionalTrimmed(params.date_to);
	if (dateTo) search.set('date_to', dateTo);
	const limit = positiveLimit(params.limit);
	if (limit !== undefined) search.set('limit', String(limit));
	const beforeId = optionalTrimmed(params.before_id);
	if (beforeId) search.set('before_id', beforeId);

	const qs = search.toString();
	return qs ? `?${qs}` : '';
}

/** Build the canonical `/api/v1/payroll/profiles` query string. */
export function buildPayrollProfileListQuery(params: PayrollProfileListParams = {}): string {
	const search = new URLSearchParams();
	const q = optionalTrimmed(params.q);
	if (q) search.set('q', q);
	if (params.include_inactive === true) search.set('include_inactive', 'true');

	const qs = search.toString();
	return qs ? `?${qs}` : '';
}

/** Build the canonical `/api/v1/payroll/profiles/{id}/ledger` query string. */
export function buildPayrollLedgerQuery(
	params: { limit?: number | null; before_id?: string | null } = {}
): string {
	const search = new URLSearchParams();
	const limit = positiveLimit(params.limit);
	if (limit !== undefined) search.set('limit', String(limit));
	const beforeId = optionalTrimmed(params.before_id);
	if (beforeId) search.set('before_id', beforeId);

	const qs = search.toString();
	return qs ? `?${qs}` : '';
}

const ISO_DATE_RE = /^(\d{4})-(\d{2})-(\d{2})$/;

/** Validate a strict `YYYY-MM-DD` calendar date. */
function isIsoCalendarDate(raw: string): boolean {
	const match = ISO_DATE_RE.exec(raw);
	if (!match) return false;
	const year = Number(match[1]);
	const month = Number(match[2]);
	const day = Number(match[3]);
	if (month < 1 || month > 12 || day < 1) return false;
	const leap = (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0;
	const monthDays = [31, leap ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
	const maxDay = monthDays[month - 1] ?? 0;
	return day <= maxDay;
}

function parseDecimalCents(raw: string): bigint | null {
	const normalized = normalizeDecimalInput(raw, 2);
	if (normalized === null) return null;
	return parseCents(normalized);
}

export interface PayrollSettlementTotals {
	base: string;
	additionsTotal: string;
	deductionsTotal: string;
	netTotal: string;
}

/**
 * Sum a settlement's base amount and manual adjustments in exact integer
 * cents. Returns `null` while any amount is blank or malformed so a live
 * preview never invents a figure.
 */
export function calculatePayrollSettlementTotals(
	baseAmount: string,
	items: ReadonlyArray<{ kind: PayrollSettlementItemKind; amount: string }>
): PayrollSettlementTotals | null {
	const baseCents = parseDecimalCents(baseAmount);
	if (baseCents === null) return null;

	let additionsCents = 0n;
	let deductionsCents = 0n;
	for (const item of items) {
		const amountCents = parseDecimalCents(item.amount);
		if (amountCents === null) return null;
		if (item.kind === 'addition') additionsCents += amountCents;
		else deductionsCents += amountCents;
	}

	return {
		base: formatCents(baseCents),
		additionsTotal: formatCents(additionsCents),
		deductionsTotal: formatCents(deductionsCents),
		netTotal: formatCents(baseCents + additionsCents - deductionsCents)
	};
}

export type PayrollProfileFormError =
	| 'user_required'
	| 'frequency_required'
	| 'frequency_invalid'
	| 'base_salary_required'
	| 'base_salary_invalid'
	| 'base_salary_negative'
	| 'hire_date_invalid'
	| 'note_too_long';

export type PayrollProfileDraft = {
	user_id?: string | null;
	pay_frequency?: string | null;
	base_salary: string;
	hire_date?: string | null;
	note?: string | null;
};

export type PayrollProfileFormResult =
	| { ok: true; payload: CreatePayrollProfileRequest }
	| { ok: false; error: PayrollProfileFormError };

function parseProfileBaseSalary(raw: string): bigint | PayrollProfileFormError {
	if (raw.trim() === '') return 'base_salary_required';
	const cents = parseDecimalCents(raw);
	if (cents === null) return 'base_salary_invalid';
	if (cents < 0n) return 'base_salary_negative';
	return cents;
}

function normalizeOptionalDate(raw: string | null | undefined): string | null {
	if (typeof raw !== 'string') return null;
	const trimmed = raw.trim();
	return trimmed === '' ? null : trimmed;
}

function normalizeOptionalNote(raw: string | null | undefined): string | null {
	if (typeof raw !== 'string') return null;
	const trimmed = raw.trim();
	return trimmed === '' ? null : trimmed;
}

/** Validate and normalize the create-profile form into its API payload. */
export function validatePayrollProfileForm(
	draft: PayrollProfileDraft
): PayrollProfileFormResult {
	const userId = optionalTrimmed(draft.user_id);
	if (!userId) return { ok: false, error: 'user_required' };

	const frequencyRaw = optionalTrimmed(draft.pay_frequency);
	if (!frequencyRaw) return { ok: false, error: 'frequency_required' };
	const frequency = parsePayFrequency(frequencyRaw);
	if (!frequency) return { ok: false, error: 'frequency_invalid' };

	const baseCents = parseProfileBaseSalary(draft.base_salary);
	if (typeof baseCents === 'string') return { ok: false, error: baseCents };

	const hireDate = normalizeOptionalDate(draft.hire_date);
	if (hireDate !== null && !isIsoCalendarDate(hireDate)) {
		return { ok: false, error: 'hire_date_invalid' };
	}

	const note = normalizeOptionalNote(draft.note);
	if (note !== null && note.length > MAX_PAYROLL_NOTE_LENGTH) {
		return { ok: false, error: 'note_too_long' };
	}

	return {
		ok: true,
		payload: {
			user_id: userId,
			pay_frequency: frequency,
			base_salary: formatCents(baseCents),
			...(hireDate !== null ? { hire_date: hireDate } : {}),
			...(note !== null ? { note } : {})
		}
	};
}

export type PayrollProfileEditable = {
	pay_frequency: PayFrequency;
	base_salary: string;
	hire_date?: string | null;
	note?: string | null;
	is_active?: boolean;
};

export type PayrollProfileUpdateDraft = {
	pay_frequency?: string | null;
	base_salary?: string | null;
	hire_date?: string | null;
	note?: string | null;
	is_active?: boolean | null;
};

export type PayrollProfileUpdateResult =
	| { ok: true; patch: UpdatePayrollProfileRequest | null }
	| { ok: false; error: PayrollProfileFormError };

/**
 * Produce the minimal PATCH for the profile edit dialog. Unchanged fields are
 * omitted; clearing `hire_date` or `note` sends explicit `null`.
 */
export function buildPayrollProfileUpdatePatch(
	initial: PayrollProfileEditable,
	draft: PayrollProfileUpdateDraft
): PayrollProfileUpdateResult {
	const patch: {
		pay_frequency?: PayFrequency;
		base_salary?: string;
		hire_date?: string | null;
		note?: string | null;
		is_active?: boolean;
	} = {};

	if (draft.pay_frequency !== undefined && draft.pay_frequency !== null) {
		const raw = draft.pay_frequency.trim();
		if (raw === '') return { ok: false, error: 'frequency_required' };
		const frequency = parsePayFrequency(raw);
		if (!frequency) return { ok: false, error: 'frequency_invalid' };
		if (frequency !== initial.pay_frequency) patch.pay_frequency = frequency;
	}

	if (draft.base_salary !== undefined && draft.base_salary !== null) {
		const baseCents = parseProfileBaseSalary(draft.base_salary);
		if (typeof baseCents === 'string') return { ok: false, error: baseCents };
		const initialCents = parseDecimalCents(initial.base_salary);
		if (initialCents === null || baseCents !== initialCents) {
			patch.base_salary = formatCents(baseCents);
		}
	}

	if (draft.hire_date !== undefined) {
		const current = normalizeOptionalDate(initial.hire_date);
		const next = normalizeOptionalDate(draft.hire_date);
		if (next !== null && !isIsoCalendarDate(next)) {
			return { ok: false, error: 'hire_date_invalid' };
		}
		if (next !== current) patch.hire_date = next;
	}

	if (draft.note !== undefined) {
		const current = normalizeOptionalNote(initial.note);
		const next = normalizeOptionalNote(draft.note);
		if (next !== null && next.length > MAX_PAYROLL_NOTE_LENGTH) {
			return { ok: false, error: 'note_too_long' };
		}
		if (next !== current) patch.note = next;
	}

	if (draft.is_active !== undefined && draft.is_active !== null) {
		if (initial.is_active === undefined || draft.is_active !== initial.is_active) {
			patch.is_active = draft.is_active;
		}
	}

	return { ok: true, patch: Object.keys(patch).length === 0 ? null : patch };
}

export type PayrollTenderError =
	| 'too_many'
	| 'required'
	| 'method_required'
	| 'amount_required'
	| 'amount_invalid'
	| 'amount_positive'
	| 'exceeds_max';

export type PayrollTenderValidation =
	| {
			ok: true;
			totalCents: bigint;
			total: string;
			tenders: PayrollTenderInput[];
	  }
	| { ok: false; error: PayrollTenderError; index?: number };

type PayrollTenderFormError =
	| 'too_many_tenders'
	| 'tender_method_required'
	| 'tender_amount_required'
	| 'tender_amount_invalid'
	| 'tender_amount_positive'
	| 'tenders_exceed_remaining';

function mapTenderError(error: PayrollTenderError): PayrollTenderFormError | null {
	if (error === 'required') return null;
	if (error === 'too_many') return 'too_many_tenders';
	if (error === 'method_required') return 'tender_method_required';
	if (error === 'amount_required') return 'tender_amount_required';
	if (error === 'amount_invalid') return 'tender_amount_invalid';
	if (error === 'amount_positive') return 'tender_amount_positive';
	return 'tenders_exceed_remaining';
}

/**
 * Validate split tenders for a payroll settlement, payment, or advance.
 * Amounts are normalized to canonical two-decimal strings and optional
 * references or notes are trimmed. When `maxAmountCents` is `null` there is no
 * upper cap on the tender total.
 */
export function validatePayrollTenders(
	tenders: ReadonlyArray<PayrollTenderInput>,
	maxAmountCents: bigint | null = null,
	options: { required?: boolean } = {}
): PayrollTenderValidation {
	if (tenders.length > MAX_PAYROLL_TENDERS) return { ok: false, error: 'too_many' };
	if (tenders.length === 0) {
		if (options.required) return { ok: false, error: 'required' };
		return { ok: true, totalCents: 0n, total: '0.00', tenders: [] };
	}

	let totalCents = 0n;
	const normalized: PayrollTenderInput[] = [];

	for (const [index, tender] of tenders.entries()) {
		const methodId = tender.payment_method_id.trim();
		if (methodId === '') {
			return { ok: false, error: 'method_required', index };
		}

		const rawAmount = tender.amount.trim();
		if (rawAmount === '') {
			return { ok: false, error: 'amount_required', index };
		}
		const cents = parseDecimalCents(rawAmount);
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

	if (maxAmountCents !== null && totalCents > maxAmountCents) {
		return { ok: false, error: 'exceeds_max' };
	}

	return { ok: true, totalCents, total: formatCents(totalCents), tenders: normalized };
}

export type PayrollSettlementItemDraft = {
	kind: PayrollSettlementItemKind;
	label: string;
	amount: string;
};

export type PayrollSettlementFormDraft = {
	payroll_profile_id?: string | null;
	period_start: string;
	period_end: string;
	settlement_date?: string | null;
	due_date?: string | null;
	base_amount?: string | null;
	items?: ReadonlyArray<PayrollSettlementItemDraft>;
	note?: string | null;
	apply_advances?: boolean;
	tenders?: ReadonlyArray<PayrollTenderInput>;
	idempotency_key?: string | null;
};

export type PayrollSettlementFormOptions = {
	profile_base_salary?: string | null;
	advance_credit?: string | null;
};

export type PayrollSettlementFormError =
	| 'profile_required'
	| 'period_start_required'
	| 'period_end_required'
	| 'period_date_invalid'
	| 'period_reversed'
	| 'settlement_date_invalid'
	| 'due_date_invalid'
	| 'due_before_settlement'
	| 'base_amount_required'
	| 'base_amount_invalid'
	| 'base_amount_negative'
	| 'item_label_required'
	| 'item_label_too_long'
	| 'item_amount_required'
	| 'item_amount_invalid'
	| 'item_amount_not_positive'
	| 'net_total_not_positive'
	| 'note_too_long'
	| 'advance_credit_invalid'
	| PayrollTenderFormError
	| 'idempotency_key_too_long';

export type PayrollSettlementFormResult =
	| {
			ok: true;
			payload: CreatePayrollSettlementRequest;
			totals: PayrollSettlementTotals;
			advanceAppliedCents: bigint;
			remainingAfterAdvancesCents: bigint;
			remainingAfterAdvances: string;
			tenderTotalCents: bigint;
			remainingAfterTendersCents: bigint;
			remainingAfterTenders: string;
	  }
	| { ok: false; error: PayrollSettlementFormError; index?: number };

/**
 * Validate the create-settlement form and build its API payload. A blank
 * `base_amount` inherits `profile_base_salary`; `apply_advances` previews the
 * advance credit against the net total before capping upfront tenders.
 */
export function validatePayrollSettlementForm(
	draft: PayrollSettlementFormDraft,
	options: PayrollSettlementFormOptions = {}
): PayrollSettlementFormResult {
	const profileId = optionalTrimmed(draft.payroll_profile_id);
	if (!profileId) return { ok: false, error: 'profile_required' };

	const periodStartRaw = draft.period_start.trim();
	if (periodStartRaw === '') return { ok: false, error: 'period_start_required' };
	if (!isIsoCalendarDate(periodStartRaw)) return { ok: false, error: 'period_date_invalid' };
	const periodEndRaw = draft.period_end.trim();
	if (periodEndRaw === '') return { ok: false, error: 'period_end_required' };
	if (!isIsoCalendarDate(periodEndRaw)) return { ok: false, error: 'period_date_invalid' };
	if (periodStartRaw > periodEndRaw) return { ok: false, error: 'period_reversed' };

	const settlementDate = optionalTrimmed(draft.settlement_date);
	if (settlementDate !== undefined && !isIsoCalendarDate(settlementDate)) {
		return { ok: false, error: 'settlement_date_invalid' };
	}
	const dueDate = optionalTrimmed(draft.due_date);
	if (dueDate !== undefined && !isIsoCalendarDate(dueDate)) {
		return { ok: false, error: 'due_date_invalid' };
	}
	if (
		settlementDate !== undefined &&
		dueDate !== undefined &&
		dueDate < settlementDate
	) {
		return { ok: false, error: 'due_before_settlement' };
	}

	const explicitBaseRaw = optionalTrimmed(draft.base_amount);
	const fallbackBaseRaw = optionalTrimmed(options.profile_base_salary);
	const baseRaw = explicitBaseRaw ?? fallbackBaseRaw;
	if (baseRaw === undefined) return { ok: false, error: 'base_amount_required' };
	const baseCents = parseDecimalCents(baseRaw);
	if (baseCents === null) return { ok: false, error: 'base_amount_invalid' };
	if (baseCents < 0n) return { ok: false, error: 'base_amount_negative' };

	const normalizedItems: {
		kind: PayrollSettlementItemKind;
		label: string;
		amount: string;
	}[] = [];
	let additionsCents = 0n;
	let deductionsCents = 0n;
	for (const [index, item] of (draft.items ?? []).entries()) {
		const label = item.label.trim();
		if (label === '') return { ok: false, error: 'item_label_required', index };
		if (label.length > MAX_PAYROLL_ITEM_LABEL_LENGTH) {
			return { ok: false, error: 'item_label_too_long', index };
		}
		const rawAmount = item.amount.trim();
		if (rawAmount === '') return { ok: false, error: 'item_amount_required', index };
		const amountCents = parseDecimalCents(rawAmount);
		if (amountCents === null) return { ok: false, error: 'item_amount_invalid', index };
		if (amountCents <= 0n) {
			return { ok: false, error: 'item_amount_not_positive', index };
		}
		if (item.kind === 'addition') additionsCents += amountCents;
		else deductionsCents += amountCents;
		normalizedItems.push({ kind: item.kind, label, amount: formatCents(amountCents) });
	}

	const netCents = baseCents + additionsCents - deductionsCents;
	if (netCents <= 0n) return { ok: false, error: 'net_total_not_positive' };

	const note = normalizeOptionalNote(draft.note);
	if (note !== null && note.length > MAX_PAYROLL_NOTE_LENGTH) {
		return { ok: false, error: 'note_too_long' };
	}

	let advanceCreditCents = 0n;
	const advanceCreditRaw = optionalTrimmed(options.advance_credit);
	if (advanceCreditRaw !== undefined) {
		const parsed = parseDecimalCents(advanceCreditRaw);
		if (parsed === null || parsed < 0n) {
			return { ok: false, error: 'advance_credit_invalid' };
		}
		advanceCreditCents = parsed;
	}

	const applyAdvances = draft.apply_advances ?? true;
	const advanceAppliedCents = applyAdvances
		? netCents < advanceCreditCents
			? netCents
			: advanceCreditCents
		: 0n;
	const remainingAfterAdvancesCents = netCents - advanceAppliedCents;

	const tenderValidation = validatePayrollTenders(
		draft.tenders ?? [],
		remainingAfterAdvancesCents
	);
	if (!tenderValidation.ok) {
		const mapped = mapTenderError(tenderValidation.error);
		if (mapped !== null) {
			return {
				ok: false,
				error: mapped,
				...(tenderValidation.index !== undefined ? { index: tenderValidation.index } : {})
			};
		}
		return { ok: false, error: 'tenders_exceed_remaining' };
	}

	const idempotencyKey = optionalTrimmed(draft.idempotency_key);
	if (
		idempotencyKey !== undefined &&
		idempotencyKey.length > MAX_PAYROLL_IDEMPOTENCY_KEY_LENGTH
	) {
		return { ok: false, error: 'idempotency_key_too_long' };
	}

	const payload: CreatePayrollSettlementRequest = {
		payroll_profile_id: profileId,
		period_start: periodStartRaw,
		period_end: periodEndRaw,
		...(settlementDate !== undefined ? { settlement_date: settlementDate } : {}),
		...(dueDate !== undefined ? { due_date: dueDate } : {}),
		...(explicitBaseRaw !== undefined ? { base_amount: formatCents(baseCents) } : {}),
		...(normalizedItems.length > 0 ? { items: normalizedItems } : {}),
		...(note !== null ? { note } : {}),
		apply_advances: applyAdvances,
		...(tenderValidation.tenders.length > 0 ? { tenders: tenderValidation.tenders } : {}),
		...(idempotencyKey !== undefined ? { idempotency_key: idempotencyKey } : {})
	};

	return {
		ok: true,
		payload,
		totals: {
			base: formatCents(baseCents),
			additionsTotal: formatCents(additionsCents),
			deductionsTotal: formatCents(deductionsCents),
			netTotal: formatCents(netCents)
		},
		advanceAppliedCents,
		remainingAfterAdvancesCents,
		remainingAfterAdvances: formatCents(remainingAfterAdvancesCents),
		tenderTotalCents: tenderValidation.totalCents,
		remainingAfterTendersCents: remainingAfterAdvancesCents - tenderValidation.totalCents,
		remainingAfterTenders: formatCents(
			remainingAfterAdvancesCents - tenderValidation.totalCents
		)
	};
}

export type PayrollSettlementPaymentDraft = {
	apply_advances?: boolean;
	tenders?: ReadonlyArray<PayrollTenderInput> | null;
	note?: string | null;
	idempotency_key?: string | null;
};

export type PayrollSettlementPaymentContext = {
	outstanding_total: string;
	advance_credit?: string | null;
	status: PayrollSettlementStatus;
	is_voided?: boolean;
};

export type PayrollSettlementPaymentError =
	| 'settlement_voided'
	| 'settlement_paid'
	| 'payment_required'
	| 'no_advance_credit'
	| PayrollTenderFormError
	| 'note_too_long'
	| 'idempotency_key_too_long'
	| 'idempotency_key_requires_tender';

export type PayrollSettlementPaymentResult =
	| {
			ok: true;
			payload: RecordPayrollSettlementPaymentRequest;
			appliedAdvanceCents: bigint;
			remainingAfterAdvancesCents: bigint;
			remainingAfterAdvances: string;
			tenderTotalCents: bigint;
			remainingAfterPaymentCents: bigint;
			remainingAfterPayment: string;
	  }
	| { ok: false; error: PayrollSettlementPaymentError; index?: number };

/** Validate the settlement payment form up to the outstanding balance. */
export function validatePayrollSettlementPayment(
	draft: PayrollSettlementPaymentDraft,
	context: PayrollSettlementPaymentContext
): PayrollSettlementPaymentResult {
	if (context.is_voided || context.status === 'voided') {
		return { ok: false, error: 'settlement_voided' };
	}
	const outstandingCents = parseDecimalCents(context.outstanding_total) ?? 0n;
	if (context.status === 'paid' || outstandingCents <= 0n) {
		return { ok: false, error: 'settlement_paid' };
	}

	const applyAdvances = draft.apply_advances ?? false;
	const tenders = draft.tenders ?? [];
	if (!applyAdvances && tenders.length === 0) {
		return { ok: false, error: 'payment_required' };
	}

	const advanceCreditParsed = parseDecimalCents(context.advance_credit ?? '0');
	const advanceCreditCents =
		advanceCreditParsed !== null && advanceCreditParsed > 0n ? advanceCreditParsed : 0n;
	if (applyAdvances && tenders.length === 0 && advanceCreditCents <= 0n) {
		return { ok: false, error: 'no_advance_credit' };
	}

	const note = normalizeOptionalNote(draft.note);
	if (note !== null && note.length > MAX_PAYROLL_NOTE_LENGTH) {
		return { ok: false, error: 'note_too_long' };
	}

	const idempotencyKey = optionalTrimmed(draft.idempotency_key);
	if (
		idempotencyKey !== undefined &&
		idempotencyKey.length > MAX_PAYROLL_IDEMPOTENCY_KEY_LENGTH
	) {
		return { ok: false, error: 'idempotency_key_too_long' };
	}
	if (idempotencyKey !== undefined && tenders.length === 0) {
		return { ok: false, error: 'idempotency_key_requires_tender' };
	}

	const appliedAdvanceCents = applyAdvances
		? outstandingCents < advanceCreditCents
			? outstandingCents
			: advanceCreditCents
		: 0n;
	const remainingAfterAdvancesCents = outstandingCents - appliedAdvanceCents;

	const tenderValidation = validatePayrollTenders(tenders, remainingAfterAdvancesCents);
	if (!tenderValidation.ok) {
		return {
			ok: false,
			error: mapTenderError(tenderValidation.error) ?? 'tenders_exceed_remaining',
			...(tenderValidation.index !== undefined ? { index: tenderValidation.index } : {})
		};
	}

	const hasTenders = tenderValidation.tenders.length > 0;
	const payload: RecordPayrollSettlementPaymentRequest = {
		apply_advances: applyAdvances,
		...(hasTenders ? { tenders: tenderValidation.tenders } : {}),
		...(hasTenders && note !== null ? { note } : {}),
		...(hasTenders && idempotencyKey !== undefined ? { idempotency_key: idempotencyKey } : {})
	};

	return {
		ok: true,
		payload,
		appliedAdvanceCents,
		remainingAfterAdvancesCents,
		remainingAfterAdvances: formatCents(remainingAfterAdvancesCents),
		tenderTotalCents: tenderValidation.totalCents,
		remainingAfterPaymentCents: remainingAfterAdvancesCents - tenderValidation.totalCents,
		remainingAfterPayment: formatCents(
			remainingAfterAdvancesCents - tenderValidation.totalCents
		)
	};
}

export type PayrollProfilePaymentDraft = {
	tenders?: ReadonlyArray<PayrollTenderInput> | null;
	apply_to_open_settlements?: boolean;
	note?: string | null;
	idempotency_key?: string | null;
};

export type PayrollProfilePaymentError =
	| 'tenders_required'
	| 'too_many_tenders'
	| 'tender_method_required'
	| 'tender_amount_required'
	| 'tender_amount_invalid'
	| 'tender_amount_positive'
	| 'note_too_long'
	| 'idempotency_key_too_long';

export type PayrollProfilePaymentResult =
	| {
			ok: true;
			payload: RecordPayrollProfilePaymentRequest;
			totalCents: bigint;
			total: string;
	  }
	| { ok: false; error: PayrollProfilePaymentError; index?: number };

function mapProfileTenderError(
	error: PayrollTenderError
): PayrollProfilePaymentError {
	switch (error) {
		case 'required':
			return 'tenders_required';
		case 'too_many':
			return 'too_many_tenders';
		case 'method_required':
			return 'tender_method_required';
		case 'amount_required':
			return 'tender_amount_required';
		case 'amount_invalid':
			return 'tender_amount_invalid';
		case 'amount_positive':
			return 'tender_amount_positive';
		case 'exceeds_max':
			return 'tender_amount_invalid';
	}
}

/** Validate the advance/on-account payment form (1..=20 split tenders). */
export function validatePayrollProfilePayment(
	draft: PayrollProfilePaymentDraft
): PayrollProfilePaymentResult {
	const tenderValidation = validatePayrollTenders(draft.tenders ?? [], null, {
		required: true
	});
	if (!tenderValidation.ok) {
		return {
			ok: false,
			error: mapProfileTenderError(tenderValidation.error),
			...(tenderValidation.index !== undefined ? { index: tenderValidation.index } : {})
		};
	}

	const note = normalizeOptionalNote(draft.note);
	if (note !== null && note.length > MAX_PAYROLL_NOTE_LENGTH) {
		return { ok: false, error: 'note_too_long' };
	}
	const idempotencyKey = optionalTrimmed(draft.idempotency_key);
	if (
		idempotencyKey !== undefined &&
		idempotencyKey.length > MAX_PAYROLL_IDEMPOTENCY_KEY_LENGTH
	) {
		return { ok: false, error: 'idempotency_key_too_long' };
	}

	return {
		ok: true,
		payload: {
			tenders: tenderValidation.tenders,
			apply_to_open_settlements: draft.apply_to_open_settlements ?? false,
			...(note !== null ? { note } : {}),
			...(idempotencyKey !== undefined ? { idempotency_key: idempotencyKey } : {})
		},
		totalCents: tenderValidation.totalCents,
		total: tenderValidation.total
	};
}

/** Badge tone names matching the shared `Badge` variants. */
export type PayrollSettlementTone = 'default' | 'secondary' | 'destructive' | 'outline';

/** Badge tone for a settlement lifecycle status. */
export function payrollSettlementStatusTone(
	status: PayrollSettlementStatus
): PayrollSettlementTone {
	if (status === 'paid') return 'secondary';
	if (status === 'voided') return 'destructive';
	if (status === 'partial') return 'default';
	return 'outline';
}

/** Catalog key for a settlement lifecycle status label. */
export function payrollSettlementStatusLabelKey(status: PayrollSettlementStatus): MessagesKey {
	return payrollSettlementStatusLabel(status);
}

/** Whether a settlement status is still open for payment. */
export function isPayrollSettlementOpen(status: PayrollSettlementStatus): boolean {
	return status === 'pending' || status === 'partial';
}

/** Only pending and partial settlements can receive payments. */
export function canPayPayrollSettlement(status: PayrollSettlementStatus): boolean {
	return isPayrollSettlementOpen(status);
}

/** Mutable metadata can still be edited on every non-voided settlement. */
export function canEditPayrollSettlementMetadata(status: PayrollSettlementStatus): boolean {
	return status !== 'voided';
}

/** Voiding is available until the settlement has already been voided. */
export function canVoidPayrollSettlement(status: PayrollSettlementStatus): boolean {
	return status !== 'voided';
}

/** Whether an open settlement's due date is strictly before `todayIso`. */
export function isPayrollSettlementOverdue(
	settlement: { status: PayrollSettlementStatus; due_date?: string | null },
	todayIso: string
): boolean {
	if (!isPayrollSettlementOpen(settlement.status)) return false;
	return isOverdueDate(settlement.due_date, todayIso);
}

export interface PayrollBalanceSummary {
	payableCents: bigint;
	advanceCents: bigint;
	netCents: bigint;
	direction: 'payable' | 'advance' | 'settled';
}

/**
 * Parse an employee's derived balance trio in exact cents and classify which
 * direction the net balance points: we owe the employee, the employee holds
 * advance credit, or the account is settled.
 */
export function summarizePayrollBalances(balances: {
	payable_balance: string;
	advance_credit: string;
	net_balance: string;
}): PayrollBalanceSummary | null {
	const payable = parseCents(balances.payable_balance);
	const advance = parseCents(balances.advance_credit);
	const net = parseCents(balances.net_balance);
	if (payable === null || advance === null || net === null) return null;
	const direction = net > 0n ? 'payable' : net < 0n ? 'advance' : 'settled';
	return {
		payableCents: payable,
		advanceCents: advance,
		netCents: net,
		direction
	};
}
