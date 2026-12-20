/**
 * Reactive i18n facade. It holds the active locale and delegates every lookup
 * and every format to `core.ts`, so the logic stays testable under
 * `node --test` and this file stays a thin binding.
 *
 * Svelte 5 cannot export a reassignable `$state` binding, so the locale is
 * module-private and read through `currentLocale()`: reading it inside a
 * template, `$derived` or `$effect` subscribes to changes.
 */

import {
	LOCALE_TAG,
	formatDateTime as formatDateTimeCore,
	formatDocNumber as formatDocNumberCore,
	formatMoney as formatMoneyCore,
	formatNumber as formatNumberCore,
	translate,
	translatePlural,
	type DocNumberKind,
	type Locale,
	type MessageParams
} from './core.ts';
import { en, type Messages, type MessagesKey, type MessagesPluralKey } from './en.ts';
import { es } from './es.ts';
import { LOCALE_STORAGE_KEY, readLocale, readStoredLocale, writeLocale } from './storage.ts';
import { currentTimeFormat, currentTimezone } from '../settings.svelte.ts';

/** Storage key for the user's choice; see `storage.ts` for the reader and writer. */
export { LOCALE_STORAGE_KEY };
export type { DocNumberKind };

const catalogs: Record<Locale, Messages> = { en, es };

/** `localStorage` when the browser exposes one, otherwise `null`. */
function browserStorage(): Storage | null {
	try {
		return typeof localStorage === 'undefined' ? null : localStorage;
	} catch {
		return null;
	}
}

let locale = $state<Locale>(readLocale(browserStorage()));

/** The active locale; reactive when read inside a template or `$derived`. */
export function currentLocale(): Locale {
	return locale;
}

/** The BCP-47 tag for `<html lang>` and for `Intl`. */
export function currentLocaleTag(): string {
	return LOCALE_TAG[locale];
}

export function setLocale(next: Locale): void {
	locale = next;
	writeLocale(browserStorage(), next);
}

/**
 * Apply the store's default locale when this browser has no explicit personal
 * override in `localStorage`. Does not write to storage so future store default
 * changes continue to propagate automatically.
 */
export function applyDefaultLocale(defaultLocale: Locale): void {
	if (readStoredLocale(browserStorage()) === null) {
		locale = defaultLocale;
	}
}

export function toggleLocale(): void {
	setLocale(locale === 'en' ? 'es' : 'en');
}

/** A message from the active catalog. */
export function t(key: MessagesKey, params?: MessageParams): string {
	return translate(catalogs[locale], key, params);
}

/** A plural pair from the active catalog, e.g. `tp('products.unit', 2)`. */
export function tp(key: MessagesPluralKey, count: number, params?: MessageParams): string {
	return translatePlural(catalogs[locale], locale, key, count, params);
}

/** A money amount for display. Inputs keep using `formatCents`. */
export function formatMoney(value: string | bigint | null | undefined): string {
	return formatMoneyCore(value, locale);
}

export function formatDateTime(iso: string): string {
	return formatDateTimeCore(iso, locale, currentTimezone(), currentTimeFormat());
}

export function formatNumber(value: number, options?: Intl.NumberFormatOptions): string {
	return formatNumberCore(value, locale, options);
}

/** A sequential operational document number with the active locale's prefix. */
export function formatDocNumber(
	kind: DocNumberKind,
	docNumber: number | null | undefined
): string | null {
	return formatDocNumberCore(kind, docNumber, locale);
}
