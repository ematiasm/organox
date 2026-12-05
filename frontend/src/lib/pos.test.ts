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
import { inStock, posRows, productRows, scanTarget } from './pos.ts';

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
		group: { id, name, share_cost: false },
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
