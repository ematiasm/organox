/**
 * Unit tests for applying the server's preferred-supplier response to the
 * cached supplier-cost rows (odd/tasks/purchase-orders.md, T7, S3).
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import type { ProductSupplierCost, SupplierProductCost } from '../api/client.ts';
import {
	applyPreferredProductSupplierCost,
	applyPreferredSupplierProductCost
} from './supplier-preferred.ts';

function productRow(supplierId: string, isPreferred: boolean): ProductSupplierCost {
	return {
		current_cost: '10.00',
		current_cost_updated_at: '2026-01-01T00:00:00Z',
		is_preferred: isPreferred,
		last_purchase_id: '00000000-0000-0000-0000-000000000001',
		supplier_id: supplierId,
		supplier_is_active: true,
		supplier_name: `Supplier ${supplierId}`
	};
}

function supplierRow(productId: string, isPreferred: boolean): SupplierProductCost {
	return {
		current_cost: '10.00',
		current_cost_updated_at: '2026-01-01T00:00:00Z',
		is_preferred: isPreferred,
		last_purchase_id: '00000000-0000-0000-0000-000000000001',
		product_id: productId,
		product_is_active: true,
		product_name: `Product ${productId}`
	};
}

test('marking a supplier preferred clears the product other preferred rows', () => {
	const rows = [productRow('a', true), productRow('b', false), productRow('c', false)];
	const updated = productRow('b', true);
	const next = applyPreferredProductSupplierCost(rows, updated);
	assert.deepEqual(
		next.map((row) => [row.supplier_id, row.is_preferred]),
		[
			['a', false],
			['b', true],
			['c', false]
		]
	);
	assert.equal(rows[0]?.is_preferred, true, 'input rows are not mutated');
});

test('clearing a preferred supplier leaves the other rows untouched', () => {
	const rows = [productRow('a', false), productRow('b', true)];
	const next = applyPreferredProductSupplierCost(rows, productRow('b', false));
	assert.deepEqual(
		next.map((row) => [row.supplier_id, row.is_preferred]),
		[
			['a', false],
			['b', false]
		]
	);
});

test('supplier product costs update only the matching product row', () => {
	const rows = [supplierRow('p1', false), supplierRow('p2', true)];
	const next = applyPreferredSupplierProductCost(rows, 'p1', productRow('s', true));
	assert.deepEqual(
		next.map((row) => [row.product_id, row.is_preferred]),
		[
			['p1', true],
			['p2', true]
		]
	);
});
