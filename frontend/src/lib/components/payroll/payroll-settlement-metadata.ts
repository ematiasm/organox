/**
 * Build the minimal tri-state PATCH for the settlement detail metadata form.
 * Omitted draft fields keep the stored value, blank strings clear with explicit
 * `null`, and an unchanged form yields `null` instead of a no-op request.
 */

import type { UpdatePayrollSettlementRequest } from '../../api/client.ts';
import { MAX_PAYROLL_NOTE_LENGTH } from '../../payroll.ts';

export type PayrollSettlementMetadataInitial = {
	settlement_date: string;
	due_date?: string | null;
	note?: string | null;
};

export type PayrollSettlementMetadataDraft = {
	due_date?: string | null;
	note?: string | null;
};

export type PayrollSettlementMetadataError =
	| 'due_date_invalid'
	| 'due_before_settlement'
	| 'note_too_long';

export type PayrollSettlementMetadataResult =
	| { ok: true; patch: UpdatePayrollSettlementRequest | null }
	| { ok: false; error: PayrollSettlementMetadataError };

const ISO_DATE_RE = /^(\d{4})-(\d{2})-(\d{2})$/;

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

function normalizeOptionalText(raw: string | null | undefined): string | null {
	if (typeof raw !== 'string') return null;
	const trimmed = raw.trim();
	return trimmed === '' ? null : trimmed;
}

export function buildPayrollSettlementMetadataPatch(
	initial: PayrollSettlementMetadataInitial,
	draft: PayrollSettlementMetadataDraft
): PayrollSettlementMetadataResult {
	const patch: UpdatePayrollSettlementRequest = {};

	const initialDue = normalizeOptionalText(initial.due_date);
	const nextDue =
		draft.due_date === undefined ? initialDue : normalizeOptionalText(draft.due_date);
	if (nextDue !== null) {
		if (!isIsoCalendarDate(nextDue)) return { ok: false, error: 'due_date_invalid' };
		if (nextDue < initial.settlement_date) {
			return { ok: false, error: 'due_before_settlement' };
		}
	}
	if (nextDue !== initialDue) patch.due_date = nextDue;

	const initialNote = normalizeOptionalText(initial.note);
	const nextNote = draft.note === undefined ? initialNote : normalizeOptionalText(draft.note);
	if (nextNote !== null && nextNote.length > MAX_PAYROLL_NOTE_LENGTH) {
		return { ok: false, error: 'note_too_long' };
	}
	if (nextNote !== initialNote) patch.note = nextNote;

	return { ok: true, patch: Object.keys(patch).length === 0 ? null : patch };
}
