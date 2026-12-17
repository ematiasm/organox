/**
 * Unit tests for the point of sale's pure catalog logic (odd/tasks/product-groups.md, T6).
 *
 * The POS searches through the server's group-aware catalog search, so the
 * screen only has to decide three things, and each one is pinned here instead
 * of in the Svelte component: how a search hit becomes a row (a standalone item,
 * or a group with its equivalents), which product a scanner's Enter adds, and
 * whether a variant can be sold at all. The fixtures are the shapes the API
 * returns, with stock as the decimal string the client parses.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import type { CatalogItem, Product } from './api/client.ts';
import {
	inStock,
	normalizeQuantity,
	posRows,
	productRows,
	quantityMayBeFractional,
	scanTarget,
	steppedQuantity
} from './pos.ts';

/** A product with only the fields these helpers read. */
function product(
	id: string,
	name: string,
	sku: string | null,
	price: string,
	stock: string | null,
	kind: 'product' | 'service' = 'product',
	barcode: string | null = null
): Product {
	return { id, name, sku, barcode, price, stock, kind } as unknown as Product;
}

function standalone(item: Product): CatalogItem {
	return { kind: 'product', product: item, members: [] } as unknown as CatalogItem;
}

function group(
	id: string,
	name: string,
	members: Product[],
	matchedProductId: string | null = null
): CatalogItem {
	return {
		kind: 'group',
		group: { id, name, share_cost: false, share_price: false, share_category: false },
		matched_product_id: matchedProductId,
		members
	} as unknown as CatalogItem;
}

const BOSCH = product(
	'p-bosch',
	'Bosch 0986B00018',
	'0986B00018',
	'18.00',
	'4',
	'product',
	'0040470241111'
);
const WEGA = product(
	'p-wega',
	'Wega WO-370',
	'WO-370',
	'15.50',
	'0',
	'product',
	'7798159123456'
);
const MANN = product(
	'p-mann',
	'Mann-Filter W 719/5',
	'W-719',
	'21.00',
	'7',
	'product',
	'4011558719500'
);

test('posRows maps a standalone hit to one product row', () => {
	const rows = posRows([standalone(BOSCH)]);
	assert.equal(rows.length, 1);
	const [row] = rows;
	assert.equal(row?.kind, 'product');
	assert.equal(row?.kind === 'product' ? row.product.id : null, BOSCH.id);
});

test('posRows maps a group hit to one row carrying the group and every equivalent', () => {
	const rows = posRows([group('g-1', 'Oil Filter VW/Audi', [BOSCH, WEGA, MANN], WEGA.id)]);
	assert.equal(rows.length, 1);
	const [row] = rows;
	assert.equal(row?.kind, 'group');
	if (row?.kind !== 'group') return;
	assert.equal(row.group.name, 'Oil Filter VW/Audi');
	assert.equal(row.matchedProductId, WEGA.id);
	assert.deepEqual(
		row.members.map((member) => member.id),
		[BOSCH.id, WEGA.id, MANN.id]
	);
});

test('posRows keeps the response order and skips a hit with no payload', () => {
	const rows = posRows([
		standalone(BOSCH),
		{ kind: 'group', members: [] } as unknown as CatalogItem,
		group('g-1', 'Oil Filter VW/Audi', [WEGA], null),
		{ kind: 'product', members: [] } as unknown as CatalogItem
	]);
	assert.deepEqual(
		rows.map((row) => row.kind),
		['product', 'group']
	);
});

test('productRows maps the loader products to product rows', () => {
	const rows = productRows([BOSCH, MANN]);
	assert.deepEqual(
		rows.map((row) => (row.kind === 'product' ? row.product.id : null)),
		[BOSCH.id, MANN.id]
	);
});

test('scanTarget picks the member whose SKU the scanner typed, ignoring case', () => {
	const rows = posRows([standalone(BOSCH), group('g-1', 'Oil Filter VW/Audi', [BOSCH, WEGA, MANN])]);
	const target = scanTarget(rows, ' wo-370 ');
	assert.equal(target?.id, WEGA.id);
});

test('scanTarget prefers the exact SKU over the first row', () => {
	const rows = posRows([standalone(BOSCH), group('g-1', 'Oil Filter VW/Audi', [WEGA, MANN])]);
	const target = scanTarget(rows, 'W-719');
	assert.equal(target?.id, MANN.id);
});

test('scanTarget picks the exact barcode even when out of stock and preserves leading zeros', () => {
	const rows = posRows([standalone(BOSCH), group('g-1', 'Oil Filter VW/Audi', [WEGA, MANN])]);
	assert.equal(scanTarget(rows, ' 7798159123456 ')?.id, WEGA.id);
	assert.equal(scanTarget(rows, '0040470241111')?.id, BOSCH.id);
});

test('scanTarget prefers an exact barcode match over an exact SKU match', () => {
	const sharedCode = 'CODE-123';
	const bySku = product('p-sku', 'By SKU', sharedCode, '10.00', '5', 'product', null);
	const byBarcode = product('p-bar', 'By Barcode', null, '12.00', '5', 'product', sharedCode);
	const rows = posRows([standalone(bySku), standalone(byBarcode)]);
	assert.equal(scanTarget(rows, 'code-123')?.id, byBarcode.id);
});

test('scanTarget falls back to the first in-stock equivalent', () => {
	const rows = posRows([group('g-1', 'Oil Filter VW/Audi', [WEGA, MANN])]);
	// WEGA is first but out of stock: a fallback must never silently add nothing
	// sellable, so the next available alternative is chosen.
	const target = scanTarget(rows, 'Oil Filter');
	assert.equal(target?.id, MANN.id);
});

test('scanTarget finds nothing when every hit is out of stock or the term is blank', () => {
	const rows = posRows([group('g-1', 'Oil Filter VW/Audi', [WEGA])]);
	assert.equal(scanTarget(rows, 'Oil Filter'), null);
	assert.equal(scanTarget(posRows([standalone(BOSCH)]), '   '), null);
	assert.equal(scanTarget([], 'WO-370'), null);
});

test('scanTarget keeps adding a service: it tracks no stock, so it is never out', () => {
	const service = product('p-svc', 'Fitting labour', 'SVC-1', '9.00', null, 'service');
	const target = scanTarget(posRows([standalone(service)]), 'Fitting');
	assert.equal(target?.id, service.id);
});

test('inStock reads the stock decimal and treats a service as sellable', () => {
	assert.equal(inStock(product('a', 'A', 'A', '1.00', '0')), false);
	assert.equal(inStock(product('a', 'A', 'A', '1.00', '0.000')), false);
	assert.equal(inStock(product('a', 'A', 'A', '1.00', '-2')), false);
	assert.equal(inStock(product('a', 'A', 'A', '1.00', '3')), true);
	assert.equal(inStock(product('a', 'A', 'A', '1.00', '0.5')), true);
	assert.equal(inStock(product('a', 'A', 'A', '1.00', null, 'service')), true);
});

// --- Product units: whole quantities for non-fractional units (S1, S4, S6) ---
//
// The unit arrives on the product (catalog) and on the sale item (a draft
// reloaded from `GET /sales/{id}`), so the till can apply the rule to a line
// already in the cart without a second request. A fractional value for a
// whole unit is rejected — never silently rounded — so the operator sees why.

const FRACTIONAL = { allows_fractional: true };
const WHOLE = { allows_fractional: false };

test('quantityMayBeFractional reads the unit flag and lets unknown units through to the server', () => {
	assert.equal(quantityMayBeFractional(FRACTIONAL), true);
	assert.equal(quantityMayBeFractional(WHOLE), false);
	assert.equal(quantityMayBeFractional(null), true);
	assert.equal(quantityMayBeFractional(undefined), true);
	assert.equal(quantityMayBeFractional(true), true);
	assert.equal(quantityMayBeFractional(false), false);
});

test('normalizeQuantity accepts both decimal separators for a fractional unit', () => {
	assert.deepEqual(normalizeQuantity('1.5', FRACTIONAL), { ok: true, quantity: '1.5' });
	assert.deepEqual(normalizeQuantity('1,5', FRACTIONAL), { ok: true, quantity: '1.5' });
	assert.deepEqual(normalizeQuantity(' 2,25 ', FRACTIONAL), { ok: true, quantity: '2.25' });
	assert.deepEqual(normalizeQuantity('1.500', FRACTIONAL), { ok: true, quantity: '1.5' });
});

test('normalizeQuantity accepts whole values for a whole unit, trailing zeros included', () => {
	assert.deepEqual(normalizeQuantity('2', WHOLE), { ok: true, quantity: '2' });
	assert.deepEqual(normalizeQuantity('2.000', WHOLE), { ok: true, quantity: '2' });
	assert.deepEqual(normalizeQuantity('2,0', WHOLE), { ok: true, quantity: '2' });
});

test('normalizeQuantity rejects a fraction for a whole unit instead of rounding it', () => {
	assert.deepEqual(normalizeQuantity('1.5', WHOLE), { ok: false, reason: 'notWhole' });
	assert.deepEqual(normalizeQuantity('1,5', WHOLE), { ok: false, reason: 'notWhole' });
	assert.deepEqual(normalizeQuantity('0.5', WHOLE), { ok: false, reason: 'notWhole' });
});

test('normalizeQuantity treats 0 as the remove-the-line quantity the API defines', () => {
	assert.deepEqual(normalizeQuantity('0', WHOLE), { ok: true, quantity: '0' });
	assert.deepEqual(normalizeQuantity('0.000', WHOLE), { ok: true, quantity: '0' });
	assert.deepEqual(normalizeQuantity('0,0', FRACTIONAL), { ok: true, quantity: '0' });
});

test('normalizeQuantity rejects empty and negative input for every unit', () => {
	assert.deepEqual(normalizeQuantity('', FRACTIONAL), { ok: false, reason: 'empty' });
	assert.deepEqual(normalizeQuantity('   ', WHOLE), { ok: false, reason: 'empty' });
	assert.deepEqual(normalizeQuantity('-1', FRACTIONAL), { ok: false, reason: 'negative' });
	assert.deepEqual(normalizeQuantity('-0.5', WHOLE), { ok: false, reason: 'negative' });
	assert.deepEqual(normalizeQuantity('-1,5', FRACTIONAL), { ok: false, reason: 'negative' });
});

test('normalizeQuantity rejects malformed input, thousands separators and over-precision', () => {
	assert.deepEqual(normalizeQuantity('abc', FRACTIONAL), { ok: false, reason: 'invalid' });
	assert.deepEqual(normalizeQuantity('1.2.3', FRACTIONAL), { ok: false, reason: 'invalid' });
	assert.deepEqual(normalizeQuantity('1,000.5', FRACTIONAL), { ok: false, reason: 'invalid' });
	assert.deepEqual(normalizeQuantity('1.2345', FRACTIONAL), { ok: false, reason: 'invalid' });
});

test('steppedQuantity steps by whole amounts exact to the thousandth and never below zero', () => {
	assert.equal(steppedQuantity('1', 1), '2');
	assert.equal(steppedQuantity('1', -1), '0');
	assert.equal(steppedQuantity('0', -1), '0');
	assert.equal(steppedQuantity('1.5', 1), '2.5');
	assert.equal(steppedQuantity('1.500', -1), '0.5');
});

test('inStock allows selling without stock only when the store setting permits it', () => {
	const empty = product('a', 'A', 'A', '1.00', '0');
	const negative = product('a', 'A', 'A', '1.00', '-2');
	assert.equal(inStock(empty, true), true);
	assert.equal(inStock(negative, true), true);
	assert.equal(inStock(empty, false), false);
	assert.equal(inStock(negative, false), false);
	// The scanner fallback names the first sellable row: without stock it must
	// skip the empty member, with the setting it may name it.
	const rows = posRows([group('g-1', 'Oil Filter VW/Audi', [WEGA])]);
	assert.equal(scanTarget(rows, 'Oil Filter'), null);
	assert.equal(scanTarget(rows, 'Oil Filter', true)?.id, WEGA.id);
});
