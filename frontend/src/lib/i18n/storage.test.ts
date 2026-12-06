/**
 * Unit tests for the locale preference: the default, the parse, and both
 * failure paths of a storage that refuses to read or write.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
	LOCALE_STORAGE_KEY,
	parseStoredLocale,
	readLocale,
	readStoredLocale,
	writeLocale
} from './storage.ts';
import type { LocaleStorage } from './storage.ts';

function stub(
	initial: Record<string, string> = {},
	options: { getThrows?: boolean; setThrows?: boolean } = {}
): LocaleStorage & { values: Map<string, string> } {
	const values = new Map(Object.entries(initial));
	return {
		values,
		getItem(key: string): string | null {
			if (options.getThrows) throw new Error('storage blocked');
			return values.get(key) ?? null;
		},
		setItem(key: string, value: string): void {
			if (options.setThrows) throw new Error('storage blocked');
			values.set(key, value);
		}
	};
}

test('the default is en and never comes from the browser', () => {
	assert.equal(parseStoredLocale(null), 'en');
	assert.equal(parseStoredLocale(''), 'en');
	assert.equal(parseStoredLocale('fr'), 'en');
	assert.equal(parseStoredLocale('en'), 'en');
	assert.equal(parseStoredLocale('es'), 'es');
});

test('readStoredLocale returns null when absent and the locale when explicitly saved', () => {
	assert.equal(readStoredLocale(null), null);
	assert.equal(readStoredLocale(stub()), null);
	assert.equal(readStoredLocale(stub({ [LOCALE_STORAGE_KEY]: 'fr' })), null);
	assert.equal(readStoredLocale(stub({ [LOCALE_STORAGE_KEY]: 'en' })), 'en');
	assert.equal(readStoredLocale(stub({ [LOCALE_STORAGE_KEY]: 'es' })), 'es');
	assert.equal(readStoredLocale(stub({}, { getThrows: true })), null);
});

test('readLocale reads the stored choice and falls back to en', () => {
	assert.equal(readLocale(null), 'en');
	assert.equal(readLocale(stub()), 'en');
	assert.equal(readLocale(stub({ [LOCALE_STORAGE_KEY]: 'es' })), 'es');
	assert.equal(readLocale(stub({}, { getThrows: true })), 'en');
});

test('writeLocale persists the choice and survives a blocked storage', () => {
	const storage = stub();
	writeLocale(storage, 'es');
	assert.equal(storage.values.get(LOCALE_STORAGE_KEY), 'es');
	assert.doesNotThrow(() => writeLocale(stub({}, { setThrows: true }), 'en'));
	assert.doesNotThrow(() => writeLocale(null, 'en'));
});
