/**
 * Pure i18n core: catalog lookup, plural selection and locale-aware formatting.
 *
 * Nothing here imports a `.svelte.ts` module, so `node --test` runs this file
 * without the Svelte compiler. The reactive facade lives in `index.svelte.ts`
 * and holds no logic of its own. See `odd/tasks/frontend-i18n.md`.
 */

import { formatCents } from '../money.ts';

/** Locale identifiers the UI offers. */
export type Locale = 'en' | 'es';

/**
 * BCP-47 tag used by `Intl` and by `<html lang>`. Whoever must apply the
 * document language before this module loads duplicates this map, and the
 * feature document (S9) says where that copy lives and why it cannot import it.
 */
export const LOCALE_TAG = {
	en: 'en-US',
	es: 'es-AR'
} as const satisfies Record<Locale, string>;

export type LocaleTag = (typeof LOCALE_TAG)[Locale];

/** Values a message may interpolate as `{name}`. */
export type MessageParams = Record<string, string | number>;

/**
 * Hour format for displayed timestamps, as stored in the store settings.
 *
 * `auto` keeps whatever the locale already does (`en-US` renders `5:30 PM`,
 * `es-AR` renders `p. m.`); `h12` and `h23` force one clock through `Intl`'s
 * `hourCycle`, which is the only way to override a locale convention without
 * hand-formatting the hour.
 */
export type HourFormat = 'auto' | 'h12' | 'h23';

/** A catalog node is either a leaf message or a nested group of them. */
export type Catalog = { readonly [key: string]: string | Catalog };

/** Dotted path to a leaf message, e.g. `'common.save'`. */
export type MessageKey<T> = {
	[K in keyof T & string]: T[K] extends string ? K : `${K}.${MessageKey<T[K]>}`;
}[keyof T & string];

type BaseOfPair<T, K extends string> = K extends `${infer Base}_one`
	? `${Base}_other` extends MessageKey<T>
		? Base
		: never
	: never;

/**
 * Dotted path to a plural pair, e.g. `'pos.unit'` for `pos.unit_one`. A pair
 * that has only one variant is not a plural key, so the mistake is a compile
 * error instead of a runtime throw.
 */
export type PluralKey<T> = BaseOfPair<T, MessageKey<T>>;

/** Plural categories this UI needs; both catalog locales use `one`/`other`. */
export type PluralCategory = 'one' | 'other';

const numberFormats = new Map<string, Intl.NumberFormat>();
const dateTimeFormats = new Map<string, Intl.DateTimeFormat>();
const pluralRules = new Map<Locale, Intl.PluralRules>();

function numberFormat(tag: LocaleTag, options?: Intl.NumberFormatOptions): Intl.NumberFormat {
	const cacheKey = `${tag}|${options ? JSON.stringify(options) : ''}`;
	const cached = numberFormats.get(cacheKey);
	if (cached) return cached;
	const created = new Intl.NumberFormat(tag, options);
	numberFormats.set(cacheKey, created);
	return created;
}

function dateTimeFormat(
	tag: LocaleTag,
	timeZone?: string,
	hourFormat: HourFormat = 'auto'
): Intl.DateTimeFormat {
	const tz = timeZone?.trim() || undefined;
	// Only the two explicit cycles reach `Intl`; `auto` and any value this bundle
	// does not know mean "whatever the locale does", so an unexpected value can
	// never throw here.
	const cycle = hourFormat === 'h12' || hourFormat === 'h23' ? hourFormat : undefined;
	const cacheKey = `${tag}|${tz ?? ''}|${cycle ?? ''}`;
	const cached = dateTimeFormats.get(cacheKey);
	if (cached) return cached;
	try {
		const created = new Intl.DateTimeFormat(tag, {
			dateStyle: 'short',
			timeStyle: 'short',
			...(cycle ? { hourCycle: cycle } : {}),
			...(tz ? { timeZone: tz } : {})
		});
		dateTimeFormats.set(cacheKey, created);
		return created;
	} catch (error) {
		// The timezone is the only recoverable input left, so dropping it converges
		// in one step; anything else is a bug here and must surface, not recurse.
		if (tz) return dateTimeFormat(tag, undefined, hourFormat);
		throw error;
	}
}

/** The locale's decimal separator, read from `Intl` instead of assumed. */
function decimalSeparator(tag: LocaleTag): string {
	const parts = numberFormat(tag, { useGrouping: false }).formatToParts(1.1);
	return parts.find((part) => part.type === 'decimal')?.value ?? '.';
}

function resolve(messages: Catalog, key: string): string {
	let node: string | Catalog = messages;
	for (const part of key.split('.')) {
		// A leaf with segments left over is the same mistake as a missing key: the
		// caller asked for a path that the catalog does not describe.
		if (typeof node === 'string') {
			throw new Error(`Missing i18n message: ${key}`);
		}
		const next: string | Catalog | undefined = node[part];
		if (next === undefined) {
			throw new Error(`Missing i18n message: ${key}`);
		}
		node = next;
	}
	if (typeof node !== 'string' || node === '') {
		throw new Error(`Missing i18n message: ${key}`);
	}
	return node;
}

function interpolate(template: string, params?: MessageParams): string {
	if (!params) return template;
	return template.replace(/\{(\w+)\}/g, (match, name: string) => {
		const value = params[name];
		return value === undefined ? match : String(value);
	});
}

/** Look a dotted key up in a catalog and interpolate its `{param}` slots. */
export function translate<T>(
	messages: T,
	key: MessageKey<T>,
	params?: MessageParams
): string {
	return interpolate(resolve(messages as Catalog, key), params);
}

/** The plural category a locale uses for `count`. */
export function pluralCategory(locale: Locale, count: number): PluralCategory {
	let rules = pluralRules.get(locale);
	if (!rules) {
		rules = new Intl.PluralRules(LOCALE_TAG[locale]);
		pluralRules.set(locale, rules);
	}
	return rules.select(count) === 'one' ? 'one' : 'other';
}

/**
 * Pick the `_one` or `_other` variant of a plural pair. A sentence with two
 * independent counts is two messages, never one template with two slots.
 */
export function translatePlural<T>(
	messages: T,
	locale: Locale,
	key: PluralKey<T>,
	count: number,
	params?: MessageParams
): string {
	const variant = `${key as string}_${pluralCategory(locale, count)}`;
	// `count` is last: it selects the variant, so a caller cannot override the
	// value the message prints by passing its own `count` in `params`.
	return interpolate(resolve(messages as Catalog, variant), { ...params, count });
}

/** `dateStyle: 'short'` plus `timeStyle: 'short'` in the locale's tag (and optional IANA timezone). */
export function formatDateTime(
	iso: string,
	locale: Locale,
	timeZone?: string,
	hourFormat: HourFormat = 'auto'
): string {
	const date = new Date(iso);
	if (Number.isNaN(date.getTime())) return iso;
	return dateTimeFormat(LOCALE_TAG[locale], timeZone, hourFormat).format(date);
}

/** A number in the locale's grouping and decimal separators. */
export function formatNumber(
	value: number,
	locale: Locale,
	options?: Intl.NumberFormatOptions
): string {
	return numberFormat(LOCALE_TAG[locale], options).format(value);
}

/**
 * A money amount for display: grouped thousands, exactly two decimals, a
 * leading minus and no currency symbol.
 *
 * The integer part is formatted from `BigInt`, so an amount above 2^53 keeps
 * every digit. This is the display path only; `formatCents` stays the canonical
 * wire form that inputs and the API exchange (`S6` of the feature document).
 * Anything that does not parse is returned verbatim, because the server owns
 * the value and a wrong grouping is better than a hidden amount.
 */
export function formatMoney(value: string | bigint | null | undefined, locale: Locale): string {
	if (value === null || value === undefined) return '—';
	const raw = (typeof value === 'bigint' ? formatCents(value) : value).trim();
	if (!raw) return '—';

	const match = /^(-)?(\d+)(?:[.,](\d+))?$/.exec(raw);
	if (!match) return raw;

	const negative = match[1] === '-';
	const whole = match[2] ?? '0';
	// Extra decimals are truncated, not rounded: the API never sends more than
	// two for money, and a display rule must not invent a different amount.
	const fraction = (match[3] ?? '').padEnd(2, '0').slice(0, 2);
	const tag = LOCALE_TAG[locale];
	const grouped = numberFormat(tag, { useGrouping: true }).format(BigInt(whole));

	return `${negative ? '-' : ''}${grouped}${decimalSeparator(tag)}${fraction}`;
}

/** Operational document types that carry a sequential display number. */
export type DocNumberKind =
	| 'sale'
	| 'purchase'
	| 'credit_note'
	| 'debit_note'
	| 'purchase_return'
	| 'stock_adjustment'
	| 'payment'
	| 'expense'
	| 'payroll_settlement';

/** Localized display prefix per operational document type. */
export const DOC_NUMBER_PREFIX = {
	en: {
		sale: 'S-',
		purchase: 'P-',
		credit_note: 'CN-',
		debit_note: 'DN-',
		purchase_return: 'PR-',
		stock_adjustment: 'ADJ-',
		payment: 'PAY-',
		expense: 'EXP-',
		payroll_settlement: 'PAY-'
	},
	es: {
		sale: 'V-',
		purchase: 'C-',
		credit_note: 'NC-',
		debit_note: 'ND-',
		purchase_return: 'DP-',
		stock_adjustment: 'AJ-',
		payment: 'PAG-',
		expense: 'EXP-',
		payroll_settlement: 'PAY-'
	}
} as const satisfies Record<Locale, Record<DocNumberKind, string>>;

/** Minimum zero-padded width per document kind; omitted kinds stay unpadded. */
const DOC_NUMBER_WIDTH: Partial<Record<DocNumberKind, number>> = {
	expense: 6,
	payroll_settlement: 6
};

/**
 * Format a sequential operational document number with its localized prefix
 * (e.g. `S-42` in `en`, `V-42` in `es`, `EXP-000001` for expenses). Returns
 * `null` when absent or not a positive safe integer so callers can omit or
 * fall back cleanly.
 */
export function formatDocNumber(
	kind: DocNumberKind,
	docNumber: number | null | undefined,
	locale: Locale
): string | null {
	if (docNumber == null || !Number.isSafeInteger(docNumber) || docNumber <= 0) {
		return null;
	}
	const width = DOC_NUMBER_WIDTH[kind] ?? 0;
	const digits = String(docNumber).padStart(width, '0');
	return `${DOC_NUMBER_PREFIX[locale][kind]}${digits}`;
}

