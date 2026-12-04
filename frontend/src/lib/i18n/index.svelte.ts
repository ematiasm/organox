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
	formatMoney as formatMoneyCore,
	formatNumber as formatNumberCore,
	translate,
	translatePlural,
	type Locale,
	type MessageParams
} from './core.ts';
import { en, type Messages, type MessagesKey, type MessagesPluralKey } from './en.ts';
import { es } from './es.ts';

/** Storage key for the user's choice. Keep `src/app.html` in sync. */
export const LOCALE_STORAGE_KEY = 'organox-locale';

const catalogs: Record<Locale, Messages> = { en, es };

function isLocale(value: string | null): value is Locale {
	return value === 'en' || value === 'es';
}

/** The stored preference, or `'en'`. Never inferred from the browser. */
function storedLocale(): Locale {
	try {
		const stored = localStorage.getItem(LOCALE_STORAGE_KEY);
		return isLocale(stored) ? stored : 'en';
	} catch {
		return 'en';
	}
}

let locale = $state<Locale>(storedLocale());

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
	try {
		localStorage.setItem(LOCALE_STORAGE_KEY, next);
	} catch {
		// A blocked storage keeps the choice for this session only.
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
	return formatDateTimeCore(iso, locale);
}

export function formatNumber(value: number, options?: Intl.NumberFormatOptions): string {
	return formatNumberCore(value, locale, options);
}
