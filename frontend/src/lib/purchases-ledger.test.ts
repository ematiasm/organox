import assert from 'node:assert/strict';
import test from 'node:test';

import {
	buildPurchasesUrl,
	externalReferenceOverrideForComplete,
	formatIsoDate,
	hasActiveLedgerFilters,
	ledgerReturnsByPurchaseId,
	ledgerSummariesByPurchaseId,
	matchingProductNames,
	normalizeExternalReference
} from './purchases-ledger.ts';

test('formatIsoDate formats YYYY-MM-DD in UTC without timezone day-shift', () => {
	assert.equal(formatIsoDate('2026-05-12', 'en'), 'May 12, 2026');
	assert.equal(formatIsoDate('2026-05-12', 'en', { includeYear: false }), 'May 12');
	const esFull = formatIsoDate('2026-05-12', 'es');
	assert.match(esFull, /12/);
	assert.match(esFull, /2026/);
	assert.equal(formatIsoDate('not-a-date', 'en'), 'not-a-date');
});

test('buildPurchasesUrl omits default status, page 1, and blank searches', () => {
	assert.equal(
		buildPurchasesUrl({ status: 'completed', page: 1, supplierSearch: '   ', productSearch: '' }),
		'/operations/purchases'
	);
	assert.equal(
		buildPurchasesUrl({
			status: 'all',
			page: 2,
			supplierSearch: ' Norte ',
			productSearch: 'CAF-001'
		}),
		'/operations/purchases?status=all&supplier_search=Norte&product_search=CAF-001&page=2'
	);
	assert.equal(
		buildPurchasesUrl({ status: 'cancelled', page: 1 }),
		'/operations/purchases?status=cancelled'
	);
});

test('matchingProductNames matches product name or SKU case-insensitively', () => {
	const items = [
		{ product_name: 'Arabica Espresso Beans 1kg', product_sku: 'COF-ARB-1K' },
		{ product_name: 'Barista Oat Milk 1L', product_sku: 'MLK-OAT-1L' },
		{ product_name: 'Raw Cane Sugar 5kg', product_sku: null }
	];
	assert.deepEqual(matchingProductNames(items, ''), []);
	assert.deepEqual(matchingProductNames(items, '   '), []);
	assert.deepEqual(matchingProductNames(items, 'mlk-oat'), ['Barista Oat Milk 1L']);
	assert.deepEqual(matchingProductNames(items, 'espresso'), ['Arabica Espresso Beans 1kg']);
	assert.deepEqual(matchingProductNames(items, '1'), [
		'Arabica Espresso Beans 1kg',
		'Barista Oat Milk 1L'
	]);
});

test('normalizeExternalReference trims the reference and maps a blank input to null', () => {
	assert.equal(normalizeExternalReference('  Invoice A 001-000456  '), 'Invoice A 001-000456');
	assert.equal(normalizeExternalReference('Invoice A 001-000456'), 'Invoice A 001-000456');
	assert.equal(normalizeExternalReference(''), null);
	assert.equal(normalizeExternalReference('   '), null);
	assert.equal(normalizeExternalReference('\n\t'), null);
});

test('externalReferenceOverrideForComplete omits an unchanged reference and clears with an empty string', () => {
	// Unchanged input: omitted so the draft keeps the value it already stores.
	assert.equal(
		externalReferenceOverrideForComplete('Invoice A 001-000456', 'Invoice A 001-000456'),
		undefined
	);
	assert.equal(
		externalReferenceOverrideForComplete('  Invoice A 001-000456  ', 'Invoice A 001-000456'),
		undefined
	);
	assert.equal(externalReferenceOverrideForComplete('', null), undefined);
	assert.equal(externalReferenceOverrideForComplete('   ', undefined), undefined);
	// Changed input: the trimmed value travels with the completion.
	assert.equal(
		externalReferenceOverrideForComplete(' Invoice B 7 ', 'Invoice A 001-000456'),
		'Invoice B 7'
	);
	assert.equal(externalReferenceOverrideForComplete('Invoice B 7', null), 'Invoice B 7');
	assert.equal(externalReferenceOverrideForComplete('Invoice B 7', undefined), 'Invoice B 7');
	// Cleared input: an empty string overrides and clears a saved reference.
	assert.equal(externalReferenceOverrideForComplete('', 'Invoice A 001-000456'), '');
	assert.equal(externalReferenceOverrideForComplete('   ', 'Invoice A 001-000456'), '');
});

test('ledgerReturnsByPurchaseId keys fulfilled returns by purchase, newest first', () => {
	const older = {
		id: 'return-1',
		purchase_id: 'purchase-1',
		total: '100.00',
		created_at: '2026-12-10T10:00:00.000Z'
	};
	const newer = {
		id: 'return-2',
		purchase_id: 'purchase-1',
		total: '40.00',
		created_at: '2026-12-12T10:00:00.000Z'
	};
	const issued = [older, newer];
	const byPurchaseId = ledgerReturnsByPurchaseId([
		{ status: 'fulfilled', value: { purchase_id: 'purchase-1', returns: issued } },
		{ status: 'fulfilled', value: { purchase_id: 'purchase-2', returns: [] } },
		{ status: 'rejected', reason: new Error('unavailable') }
	]);
	assert.deepEqual(byPurchaseId, { 'purchase-1': [newer, older] });
	// The API array is copied, never sorted in place.
	assert.deepEqual(
		issued.map((entry) => entry.id),
		['return-1', 'return-2']
	);
});

test('ledgerSummariesByPurchaseId keys fulfilled summaries by purchase and omits rejected lookups', () => {
	const summary = { purchase_id: 'purchase-1', returned_total: '220.00' };
	assert.deepEqual(
		ledgerSummariesByPurchaseId([
			{ status: 'fulfilled', value: summary },
			{ status: 'rejected', reason: new Error('unavailable') }
		]),
		{ 'purchase-1': summary }
	);
});

test('hasActiveLedgerFilters detects non-default status or non-blank searches', () => {
	assert.equal(
		hasActiveLedgerFilters({ statusTab: 'completed', supplierSearch: '', productSearch: '  ' }),
		false
	);
	assert.equal(
		hasActiveLedgerFilters({ statusTab: 'all', supplierSearch: '', productSearch: '' }),
		true
	);
	assert.equal(
		hasActiveLedgerFilters({ statusTab: 'completed', supplierSearch: 'norte', productSearch: '' }),
		true
	);
	assert.equal(
		hasActiveLedgerFilters({ statusTab: 'completed', supplierSearch: '', productSearch: 'oat' }),
		true
	);
});
