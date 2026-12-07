/**
 * Pure calendar-date and timezone helpers.
 *
 * Kept free of `.svelte.ts` imports so `node --test` verifies calendar date
 * formatting, business-day resolution, overdue checks, and timezone list
 * handling directly.
 */

import { LOCALE_TAG, type Locale, type LocaleTag } from './i18n/core.ts';

const ISO_DATE_RE = /^(\d{4})-(\d{2})-(\d{2})$/;

const FALLBACK_TIMEZONES: readonly string[] = [
	'UTC',
	'America/Argentina/Buenos_Aires',
	'America/Bogota',
	'America/Lima',
	'America/Mexico_City',
	'America/Montevideo',
	'America/New_York',
	'America/Santiago',
	'America/Sao_Paulo',
	'Europe/London',
	'Europe/Madrid'
];

const calendarDateFormats = new Map<string, Intl.DateTimeFormat>();
const isoDayFormats = new Map<string, Intl.DateTimeFormat>();

function calendarDateFormat(tag: LocaleTag, includeYear: boolean): Intl.DateTimeFormat {
	const key = `${tag}|${includeYear ? 'full' : 'short'}`;
	const cached = calendarDateFormats.get(key);
	if (cached) return cached;
	const created = new Intl.DateTimeFormat(tag, {
		month: 'short',
		day: 'numeric',
		...(includeYear ? { year: 'numeric' } : {}),
		timeZone: 'UTC'
	});
	calendarDateFormats.set(key, created);
	return created;
}

function isoDayFormat(timeZone: string): Intl.DateTimeFormat {
	const cached = isoDayFormats.get(timeZone);
	if (cached) return cached;
	const created = new Intl.DateTimeFormat('en-CA', {
		timeZone,
		year: 'numeric',
		month: '2-digit',
		day: '2-digit'
	});
	isoDayFormats.set(timeZone, created);
	return created;
}

/**
 * Format an ISO calendar date (`YYYY-MM-DD`) in UTC so negative local offsets
 * never shift the displayed day backward.
 */
export function formatIsoDate(
	isoDate: string,
	locale: Locale,
	options?: { includeYear?: boolean }
): string {
	const match = ISO_DATE_RE.exec(isoDate.trim());
	if (!match) return isoDate;
	const year = Number(match[1]);
	const month = Number(match[2]);
	const day = Number(match[3]);
	const utc = new Date(Date.UTC(year, month - 1, day));
	if (
		utc.getUTCFullYear() !== year ||
		utc.getUTCMonth() !== month - 1 ||
		utc.getUTCDate() !== day
	) {
		return isoDate;
	}
	return calendarDateFormat(LOCALE_TAG[locale], options?.includeYear ?? true).format(utc);
}

/**
 * Return the `YYYY-MM-DD` calendar date for `now` in the given IANA timezone.
 * Falls back to `UTC` if `timeZone` is invalid or unrecognized by the runtime.
 */
export function todayInTimezone(timeZone: string, now: Date = new Date()): string {
	const target = timeZone.trim() || 'UTC';
	try {
		return isoDayFormat(target).format(now);
	} catch {
		return isoDayFormat('UTC').format(now);
	}
}

/**
 * Whether an open document's ISO calendar `dueDate` (`YYYY-MM-DD`) is strictly
 * earlier than `todayIso` (`YYYY-MM-DD`).
 */
export function isOverdueDate(dueDate: string | null | undefined, todayIso: string): boolean {
	if (!dueDate) return false;
	const trimmedDue = dueDate.trim();
	const trimmedToday = todayIso.trim();
	if (!ISO_DATE_RE.test(trimmedDue) || !ISO_DATE_RE.test(trimmedToday)) return false;
	return trimmedDue < trimmedToday;
}

/**
 * Resolve the tri-state `due_date` override to send to `completePurchase` /
 * `completeSale` for the input currently on screen.
 *
 * - `undefined`: unchanged from the draft's stored value (omit field).
 * - `null`: cleared from a previously stored due date.
 * - `YYYY-MM-DD`: changed to a new due date.
 */
export function dueDateOverrideForComplete(
	input: string,
	saved: string | null | undefined
): string | null | undefined {
	const trimmedInput = input.trim();
	const normalizedInput = trimmedInput === '' ? null : trimmedInput;
	const trimmedSaved = saved?.trim() ?? '';
	const normalizedSaved = trimmedSaved === '' ? null : trimmedSaved;
	if (normalizedInput === normalizedSaved) return undefined;
	return normalizedInput;
}

/**
 * List available IANA timezone names from the platform, always including `UTC`
 * and `current` (if provided).
 */
export function listSupportedTimezones(current?: string): string[] {
	const set = new Set<string>();
	const intlWithValues = Intl as typeof Intl & {
		supportedValuesOf?: (key: string) => string[];
	};
	if (typeof intlWithValues.supportedValuesOf === 'function') {
		try {
			for (const tz of intlWithValues.supportedValuesOf('timeZone')) {
				set.add(tz);
			}
		} catch {
			// Fall back to curated zones below.
		}
	}
	for (const tz of FALLBACK_TIMEZONES) {
		set.add(tz);
	}
	const trimmedCurrent = current?.trim();
	if (trimmedCurrent) {
		set.add(trimmedCurrent);
	}
	return Array.from(set).sort((a, b) => a.localeCompare(b));
}

/**
 * Detect the browser's IANA timezone, falling back to `'UTC'` when unavailable
 * or not present in `supported`.
 */
export function detectBrowserTimezone(supported?: readonly string[]): string {
	try {
		const detected = Intl.DateTimeFormat().resolvedOptions().timeZone?.trim();
		if (!detected) return 'UTC';
		if (supported && !supported.includes(detected)) return 'UTC';
		return detected;
	} catch {
		return 'UTC';
	}
}
