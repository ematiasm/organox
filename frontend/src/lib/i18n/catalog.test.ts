/**
 * Runtime guard for the two UI catalogs: every leaf key exists in both locales
 * and no message is blank. `svelte-check` enforces the same shape through
 * `satisfies`, and this test keeps `npm test` honest without the compiler.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { en } from './en.ts';
import { es } from './es.ts';

function flatten(node: Record<string, unknown>, prefix = ''): [string, string][] {
	const entries: [string, string][] = [];
	for (const [key, value] of Object.entries(node)) {
		const path = prefix ? `${prefix}.${key}` : key;
		if (typeof value === 'string') {
			entries.push([path, value]);
		} else if (value && typeof value === 'object') {
			entries.push(...flatten(value as Record<string, unknown>, path));
		} else {
			entries.push([path, '']);
		}
	}
	return entries;
}

test('English and Spanish catalogs share every key and no blank message', () => {
	const enEntries = flatten(en);
	const esEntries = flatten(es);
	assert.deepEqual(
		esEntries.map(([key]) => key).sort(),
		enEntries.map(([key]) => key).sort()
	);
	for (const [locale, entries] of [
		['en', enEntries],
		['es', esEntries]
	] as const) {
		for (const [key, value] of entries) {
			assert.ok(value.trim().length > 0, `${locale}.${key} must not be blank`);
		}
	}
});
