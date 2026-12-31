/**
 * Unit tests for the pure i18n core: `node --test` over Node's type stripping,
 * which means no bundler, no DOM and no Svelte compiler. The reactive facade is
 * covered in the browser by the E2E suite instead.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
	type DocNumberKind,
	type HourFormat,
	LOCALE_TAG,
	formatDateTime,
	formatDocNumber,
	formatMoney,
	formatNumber,
	pluralCategory,
	translate,
	translatePlural
} from './core.ts';
import { en } from './en.ts';
import { es } from './es.ts';

const pluralCatalog = { item_one: 'item', item_other: 'items' };

/** `[value, locale, expected]` rows for the money display rule. */
const moneyRows: ReadonlyArray<readonly [string | bigint | null, 'en' | 'es', string]> = [
	// Grouped thousands in both locales, always two decimals (S5).
	['1500', 'en', '1,500.00'],
	['1500', 'es', '1.500,00'],
	['1500.5', 'en', '1,500.50'],
	['1500.5', 'es', '1.500,50'],
	// A comma decimal is accepted on the display path too.
	['1500,50', 'en', '1,500.50'],
	['0.00', 'en', '0.00'],
	// Sign in front, never parentheses.
	['-35.00', 'en', '-35.00'],
	['-35.00', 'es', '-35,00'],
	// `-0n === 0n`, so the sign must come from the string, not from the BigInt.
	['-0.50', 'es', '-0,50'],
	[-50n, 'en', '-0.50'],
	[0n, 'es', '0,00'],
	// Exactness above 2^53: every digit survives because the whole part is BigInt.
	['123456789012345.67', 'en', '123,456,789,012,345.67'],
	['123456789012345.67', 'es', '123.456.789.012.345,67'],
	// Display never invents an amount it cannot parse.
	['n/a', 'en', 'n/a'],
	[null, 'es', '—'],
	['', 'en', '—']
];

test('formatMoney follows the locale grouping, decimals and sign', () => {
	for (const [value, locale, expected] of moneyRows) {
		assert.equal(formatMoney(value, locale), expected, `formatMoney(${String(value)}, ${locale})`);
	}
});

test('LOCALE_TAG maps to the regional tags the UI announces', () => {
	assert.equal(LOCALE_TAG.en, 'en-US');
	assert.equal(LOCALE_TAG.es, 'es-AR');
});

test('translate resolves a dotted path in either catalog', () => {
	assert.equal(translate(en, 'common.save'), 'Save changes');
	assert.equal(translate(es, 'common.save'), 'Guardar cambios');
});

test('translate interpolates its parameters and keeps unknown slots', () => {
	assert.equal(translate({ greet: 'Hello {name}' }, 'greet', { name: 'Ana' }), 'Hello Ana');
	assert.equal(
		translate({ count: '{count} of {total}' }, 'count', { count: 2, total: 5 }),
		'2 of 5'
	);
	assert.equal(translate({ greet: 'Hello {name}' }, 'greet'), 'Hello {name}');
});

test('translate fails loudly on a key the catalog does not have', () => {
	assert.throws(() => translate(en, 'common.missing' as never), /Missing i18n message/);
});

test('pluralCategory uses the platform plural rules', () => {
	assert.equal(pluralCategory('en', 0), 'other');
	assert.equal(pluralCategory('en', 1), 'one');
	assert.equal(pluralCategory('en', 1.5), 'other');
	assert.equal(pluralCategory('es', 1), 'one');
	assert.equal(pluralCategory('es', 2), 'other');
});

test('translatePlural selects the variant and injects the count', () => {
	assert.equal(translatePlural(pluralCatalog, 'en', 'item', 1), 'item');
	assert.equal(translatePlural(pluralCatalog, 'en', 'item', 2), 'items');
	const counted = { row_one: '{count} row', row_other: '{count} rows' };
	assert.equal(translatePlural(counted, 'es', 'row', 3), '3 rows');
	const withParam = { row_one: '{count} row {unit}', row_other: '{count} rows {unit}' };
	assert.equal(translatePlural(withParam, 'en', 'row', 3, { unit: 'left' }), '3 rows left');
});

test('formatDateTime uses the locale tag with short date and short time', () => {
	const iso = '2024-03-05T13:05:00.000Z';
	const options: Intl.DateTimeFormatOptions = { dateStyle: 'short', timeStyle: 'short' };
	assert.equal(
		formatDateTime(iso, 'en'),
		new Intl.DateTimeFormat('en-US', options).format(new Date(iso))
	);
	assert.equal(
		formatDateTime(iso, 'es'),
		new Intl.DateTimeFormat('es-AR', options).format(new Date(iso))
	);
	// The two locales order date fields differently, which is the whole point.
	assert.notEqual(formatDateTime(iso, 'en'), formatDateTime(iso, 'es'));
});

test('formatDateTime returns an unparseable value untouched', () => {
	assert.equal(formatDateTime('not-a-date', 'es'), 'not-a-date');
});

test('formatDateTime respects an explicit IANA timeZone', () => {
	const iso = '2026-12-07T01:30:00.000Z';
	const utcFormatted = formatDateTime(iso, 'en', 'UTC');
	const arFormatted = formatDateTime(iso, 'en', 'America/Argentina/Buenos_Aires');
	assert.notEqual(utcFormatted, arFormatted);
	assert.equal(
		arFormatted,
		new Intl.DateTimeFormat('en-US', {
			dateStyle: 'short',
			timeStyle: 'short',
			timeZone: 'America/Argentina/Buenos_Aires'
		}).format(new Date(iso))
	);
});

test('formatDateTime honours an explicit hour format over the locale default', () => {
	const iso = '2024-03-05T13:05:00.000Z';
	const reference = (locale: 'en' | 'es', hourCycle: 'h12' | 'h23') =>
		new Intl.DateTimeFormat(locale === 'en' ? 'en-US' : 'es-AR', {
			dateStyle: 'short',
			timeStyle: 'short',
			timeZone: 'UTC',
			hourCycle
		}).format(new Date(iso));

	// `auto` is the locale convention, which is what the setting defaults to.
	assert.equal(formatDateTime(iso, 'en', 'UTC', 'auto'), formatDateTime(iso, 'en', 'UTC'));
	assert.equal(formatDateTime(iso, 'es', 'UTC', 'auto'), formatDateTime(iso, 'es', 'UTC'));

	// Each explicit format matches the same `Intl` request, in either locale:
	// the setting overrides the convention instead of relying on it.
	for (const locale of ['en', 'es'] as const) {
		assert.equal(formatDateTime(iso, locale, 'UTC', 'h12'), reference(locale, 'h12'));
		assert.equal(formatDateTime(iso, locale, 'UTC', 'h23'), reference(locale, 'h23'));
	}

	// `h23` never prints a meridiem marker, whatever the locale.
	for (const locale of ['en', 'es'] as const) {
		assert.doesNotMatch(formatDateTime(iso, locale, 'UTC', 'h23'), /AM|PM|m\./);
	}

	// The two explicit formats are genuinely different clocks in either locale.
	assert.notEqual(
		formatDateTime(iso, 'es', 'UTC', 'h12'),
		formatDateTime(iso, 'es', 'UTC', 'h23')
	);
});

test('formatDateTime degrades an unknown hour format to the locale convention', () => {
	const iso = '2024-03-05T13:05:00.000Z';
	// A newer API can send a value this bundle does not know. `h24` is a valid
	// `Intl` cycle that this module does not offer, and `xyz` is not a cycle at
	// all: the first must not be applied behind the user's back and the second
	// must not make the formatter's retry path recurse.
	for (const raw of ['h24', 'xyz']) {
		const unknown = raw as unknown as HourFormat;
		for (const locale of ['en', 'es'] as const) {
			assert.equal(
				formatDateTime(iso, locale, 'UTC', unknown),
				formatDateTime(iso, locale, 'UTC'),
				`${raw} in ${locale} must render the locale convention`
			);
		}
	}
});

test('formatNumber uses the locale separators and keeps the fraction cap', () => {
	assert.equal(formatNumber(1234.5, 'en'), '1,234.5');
	assert.equal(formatNumber(1234.5, 'es'), '1.234,5');
	assert.equal(
		formatNumber(1.25, 'es', { maximumFractionDigits: 3 }),
		'1,25',
		'quantities keep three decimals available'
	);
	assert.equal(formatNumber(2.5, 'es', { maximumFractionDigits: 3 }), '2,5');
});

test('resolve refuses a key with segments left after a leaf', () => {
	assert.throws(
		() => translate(en, 'common.save.extra' as never),
		/Missing i18n message: common\.save\.extra/
	);
});

test('a plural call cannot override the count it is deciding on', () => {
	const catalog = { item_one: '{count} item', item_other: '{count} items' };
	assert.equal(translatePlural(catalog, 'en', 'item', 2, { count: 1 }), '2 items');
});

// The plural key type must refuse a pair that is missing a variant, so the
// mistake surfaces in `svelte-check` instead of as a runtime throw.
// @ts-expect-error - `halfpair` has `_one` only, so it is not a PluralKey.
translatePlural({ halfpair_one: 'one only' }, 'en', 'halfpair', 1);

const docNumberRows: ReadonlyArray<readonly [DocNumberKind, number, 'en' | 'es', string]> = [
	['sale', 1, 'en', 'S-1'],
	['sale', 42, 'es', 'V-42'],
	['purchase', 1, 'en', 'P-1'],
	['purchase', 108, 'es', 'C-108'],
	['credit_note', 7, 'en', 'CN-7'],
	['credit_note', 7, 'es', 'NC-7'],
	['debit_note', 8, 'en', 'DN-8'],
	['debit_note', 8, 'es', 'ND-8'],
	['purchase_return', 3, 'en', 'PR-3'],
	['purchase_return', 3, 'es', 'DP-3'],
	['payment', 12, 'en', 'PAY-12'],
	['payment', 12, 'es', 'PAG-12'],
	['expense', 1, 'en', 'EXP-000001'],
	['expense', 42, 'es', 'EXP-000042'],
	['expense', 1234567, 'en', 'EXP-1234567'],
	['payroll_settlement', 1, 'en', 'PAY-000001'],
	['payroll_settlement', 42, 'es', 'PAY-000042'],
	['payroll_settlement', 1234567, 'en', 'PAY-1234567'],
	['stock_adjustment', 5, 'en', 'ADJ-5'],
	['stock_adjustment', 5, 'es', 'AJ-5'],
	['stock_adjustment', 1234567, 'en', 'ADJ-1234567'],
	// Unpadded plain integers, without locale thousand grouping.
	['sale', 10000, 'en', 'S-10000'],
	['sale', 10000, 'es', 'V-10000']
];

test('formatDocNumber applies the localized prefix for every operational document kind', () => {
	for (const [kind, num, locale, expected] of docNumberRows) {
		assert.equal(
			formatDocNumber(kind, num, locale),
			expected,
			`formatDocNumber(${kind}, ${num}, ${locale})`
		);
	}
});

test('formatDocNumber returns null for missing or non-positive/non-integer inputs', () => {
	const invalid: ReadonlyArray<number | null | undefined> = [
		null,
		undefined,
		0,
		-1,
		-42,
		1.5,
		Number.NaN,
		Number.POSITIVE_INFINITY,
		Number.NEGATIVE_INFINITY,
		Number.MAX_SAFE_INTEGER + 1
	];
	for (const value of invalid) {
		for (const locale of ['en', 'es'] as const) {
			assert.equal(
				formatDocNumber('sale', value, locale),
				null,
				`formatDocNumber(sale, ${String(value)}, ${locale}) must return null`
			);
			assert.equal(
				formatDocNumber('expense', value, locale),
				null,
				`formatDocNumber(expense, ${String(value)}, ${locale}) must return null`
			);
			assert.equal(
				formatDocNumber('payroll_settlement', value, locale),
				null,
				`formatDocNumber(payroll_settlement, ${String(value)}, ${locale}) must return null`
			);
			assert.equal(
				formatDocNumber('stock_adjustment', value, locale),
				null,
				`formatDocNumber(stock_adjustment, ${String(value)}, ${locale}) must return null`
			);
		}
	}
});
