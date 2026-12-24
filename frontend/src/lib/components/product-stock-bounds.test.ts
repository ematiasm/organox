/**
 * Unit tests for the product stock-bounds rule the drawer validates before
 * saving (odd/tasks/purchase-orders.md, T7, S2).
 *
 * The API accepts a paired bound only: both empty (or both null to clear on
 * edit) or both values with `max_stock >= min_stock >= 0`. A service never
 * carries bounds.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { resolveStockBounds } from './product-stock-bounds.ts';

test('both empty omits the pair when the product has no stored bounds', () => {
	assert.deepEqual(resolveStockBounds({ kind: 'product', min: '', max: '' }), {
		ok: true,
		patch: {}
	});
	assert.deepEqual(
		resolveStockBounds(
			{ kind: 'product', min: '', max: '' },
			{ min_stock: null, max_stock: null }
		),
		{ ok: true, patch: {} }
	);
});

test('both empty clears stored bounds on edit with explicit nulls', () => {
	assert.deepEqual(
		resolveStockBounds(
			{ kind: 'product', min: '  ', max: '' },
			{ min_stock: '5.00', max_stock: '10.00' }
		),
		{ ok: true, patch: { min_stock: null, max_stock: null } }
	);
});

test('one bound alone is rejected as an unpaired pair', () => {
	for (const input of [
		{ kind: 'product' as const, min: '5', max: '' },
		{ kind: 'product' as const, min: '', max: '10' }
	]) {
		assert.deepEqual(resolveStockBounds(input), { ok: false, error: 'paired' });
	}
});

test('a malformed decimal is rejected', () => {
	for (const input of [
		{ kind: 'product' as const, min: '12,3456', max: '10' },
		{ kind: 'product' as const, min: '5', max: '1.2345' },
		{ kind: 'product' as const, min: 'abc', max: '10' }
	]) {
		assert.deepEqual(resolveStockBounds(input), { ok: false, error: 'decimal' });
	}
});

test('negative bounds are rejected', () => {
	assert.deepEqual(resolveStockBounds({ kind: 'product', min: '-1', max: '10' }), {
		ok: false,
		error: 'negative'
	});
	assert.deepEqual(resolveStockBounds({ kind: 'product', min: '1', max: '-10' }), {
		ok: false,
		error: 'negative'
	});
});

test('max stock below min stock is rejected, equal is allowed', () => {
	assert.deepEqual(resolveStockBounds({ kind: 'product', min: '10', max: '5' }), {
		ok: false,
		error: 'order'
	});
	assert.deepEqual(resolveStockBounds({ kind: 'product', min: '5', max: '5' }), {
		ok: true,
		patch: { min_stock: '5', max_stock: '5' }
	});
});

test('create sends both canonical decimals', () => {
	assert.deepEqual(resolveStockBounds({ kind: 'product', min: '2,5', max: '10' }), {
		ok: true,
		patch: { min_stock: '2.5', max_stock: '10' }
	});
});

test('edit sends both when either bound changes and omits an equivalent pair', () => {
	const stored = { min_stock: '5.000', max_stock: '10.00' };
	assert.deepEqual(
		resolveStockBounds({ kind: 'product', min: '5', max: '12' }, stored),
		{ ok: true, patch: { min_stock: '5', max_stock: '12' } }
	);
	assert.deepEqual(
		resolveStockBounds({ kind: 'product', min: '5', max: '10' }, stored),
		{ ok: true, patch: {} }
	);
});

test('an unchanged legacy one-sided stored pair is omitted on save', () => {
	assert.deepEqual(
		resolveStockBounds(
			{ kind: 'product', min: '5.000', max: '' },
			{ min_stock: '5.000', max_stock: null }
		),
		{ ok: true, patch: {} }
	);
	assert.deepEqual(
		resolveStockBounds(
			{ kind: 'product', min: '', max: '10' },
			{ min_stock: null, max_stock: '10.000' }
		),
		{ ok: true, patch: {} }
	);
});

test('changing a legacy one-sided bound still requires the pair', () => {
	assert.deepEqual(
		resolveStockBounds(
			{ kind: 'product', min: '6', max: '' },
			{ min_stock: '5.000', max_stock: null }
		),
		{ ok: false, error: 'paired' }
	);
});

test('a service never sends stock bounds', () => {
	assert.deepEqual(
		resolveStockBounds(
			{ kind: 'service', min: '5', max: '10' },
			{ min_stock: '5', max_stock: '10' }
		),
		{ ok: true, patch: {} }
	);
});
