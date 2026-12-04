import type { Locale } from './core.ts';

/**
 * The operator's language preference, kept out of the reactive facade so the
 * default, the parsing and the write can be tested without a browser.
 *
 * Any reader that has to run before this module loads duplicates these two
 * values; the feature document (S9) names that copy.
 */
export const LOCALE_STORAGE_KEY = 'organox-locale';

/** The slice of `Storage` this module needs, so a test can pass a stub. */
export type LocaleStorage = Pick<Storage, 'getItem' | 'setItem'>;

/** Anything that is not a known locale is the default, never an error. */
export function parseStoredLocale(value: string | null): Locale {
	return value === 'es' || value === 'en' ? value : 'en';
}

/** The stored preference, or `'en'` when storage is absent or refuses to read. */
export function readLocale(storage: LocaleStorage | null): Locale {
	if (!storage) return 'en';
	try {
		return parseStoredLocale(storage.getItem(LOCALE_STORAGE_KEY));
	} catch {
		return 'en';
	}
}

/** Persist the choice. A blocked storage keeps it for this session only. */
export function writeLocale(storage: LocaleStorage | null, locale: Locale): void {
	if (!storage) return;
	try {
		storage.setItem(LOCALE_STORAGE_KEY, locale);
	} catch {
		// Private mode or a full quota must not interrupt the session.
	}
}
