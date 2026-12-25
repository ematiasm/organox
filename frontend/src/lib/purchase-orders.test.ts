/**
 * Unit tests for the pure purchase-order workspace rules
 * (odd/tasks/purchase-orders.md, T8, S1/S4/S5).
 *
 * Preview validation and grouping stay in the browser before the request
 * leaves; the server remains the only source of truth for totals and
 * persisted rows.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import type {
	CreatePurchaseOrderLineRequest,
	GenerationPreviewLine,
	PurchaseOrderStatus
} from './api/client.ts';
import {
	createSerialQueue,
	defaultPreviewSelection,
	evaluatePreviewLine,
	filterPurchaseOrders,
	groupPreviewOrderLines,
	validateQuantityInput,
	validateUnitCostInput
} from './purchase-orders.ts';

function previewLine(
	overrides: Partial<GenerationPreviewLine> = {}
): GenerationPreviewLine {
	return {
		product_id: 'product-1',
		product_name: 'Product one',
		product_sku: 'SKU-1',
		unit_code: 'unit',
		unit_allows_fractional: false,
		current_stock: '1',
		min_stock: '2',
		max_stock: '10',
		pending_quantity: '0',
		suggested_quantity: '9',
		supplier_id: 'supplier-1',
		supplier_name: 'Supplier one',
		resolution_reason: 'preferred',
		estimated_unit_cost: '12.50',
		...overrides
	};
}

test('quantity validation enforces positive decimals and whole units', () => {
	assert.deepEqual(validateQuantityInput('2,5', true), { ok: true, value: '2.5' });
	assert.deepEqual(validateQuantityInput('2,5', false), { ok: false, error: 'whole' });
	assert.deepEqual(validateQuantityInput('3', false), { ok: true, value: '3' });
	assert.deepEqual(validateQuantityInput('', true), { ok: false, error: 'required' });
	assert.deepEqual(validateQuantityInput('0', true), { ok: false, error: 'positive' });
	assert.deepEqual(validateQuantityInput('-1', true), { ok: false, error: 'positive' });
	assert.deepEqual(validateQuantityInput('1.2345', true), { ok: false, error: 'decimal' });
	assert.deepEqual(validateQuantityInput('abc', true), { ok: false, error: 'decimal' });
});

test('unit cost validation requires a positive two-decimal value', () => {
	assert.deepEqual(validateUnitCostInput('12,5'), { ok: true, value: '12.5' });
	assert.deepEqual(validateUnitCostInput(''), { ok: false, error: 'required' });
	assert.deepEqual(validateUnitCostInput('0'), { ok: false, error: 'positive' });
	assert.deepEqual(validateUnitCostInput('-2'), { ok: false, error: 'positive' });
	assert.deepEqual(validateUnitCostInput('1.234'), { ok: false, error: 'decimal' });
	assert.deepEqual(validateUnitCostInput('12,50,1'), { ok: false, error: 'decimal' });
});

test('default preview selection prefills suggested quantity, supplier and cost', () => {
	assert.deepEqual(defaultPreviewSelection(previewLine()), {
		excluded: false,
		quantity: '9',
		supplierId: 'supplier-1',
		unitCost: '12.50'
	});
	assert.deepEqual(
		defaultPreviewSelection(
			previewLine({ supplier_id: null, supplier_name: null, estimated_unit_cost: null })
		),
		{ excluded: false, quantity: '9', supplierId: '', unitCost: '' }
	);
});

test('preview line evaluation requires an active supplier and positive cost unless excluded', () => {
	const active = new Set(['supplier-1', 'supplier-2']);
	const resolved = previewLine();

	assert.deepEqual(evaluatePreviewLine(resolved, defaultPreviewSelection(resolved), active), {
		status: 'ready',
		line: {
			product_id: 'product-1',
			supplier_id: 'supplier-1',
			quantity: '9',
			unit_cost: '12.50'
		}
	});

	assert.deepEqual(
		evaluatePreviewLine(
			resolved,
			{ ...defaultPreviewSelection(resolved), excluded: true },
			active
		),
		{ status: 'excluded' }
	);

	const unresolved = previewLine({
		supplier_id: null,
		supplier_name: null,
		resolution_reason: 'no_active_supplier',
		estimated_unit_cost: null
	});
	assert.deepEqual(
		evaluatePreviewLine(unresolved, defaultPreviewSelection(unresolved), active),
		{ status: 'invalid', error: 'supplier_required' }
	);
	assert.deepEqual(
		evaluatePreviewLine(
			unresolved,
			{ ...defaultPreviewSelection(unresolved), supplierId: 'supplier-2' },
			active
		),
		{ status: 'invalid', error: 'cost_required' }
	);
	assert.deepEqual(
		evaluatePreviewLine(
			unresolved,
			{
				...defaultPreviewSelection(unresolved),
				supplierId: 'supplier-2',
				unitCost: '7.25'
			},
			active
		),
		{
			status: 'ready',
			line: {
				product_id: 'product-1',
				supplier_id: 'supplier-2',
				quantity: '9',
				unit_cost: '7.25'
			}
		}
	);
	assert.deepEqual(
		evaluatePreviewLine(
			resolved,
			{ ...defaultPreviewSelection(resolved), supplierId: 'inactive-supplier' },
			active
		),
		{ status: 'invalid', error: 'supplier_inactive' }
	);
});

test('preview line evaluation rejects fractional quantities on whole units', () => {
	const line = previewLine({ unit_allows_fractional: false });
	const active = new Set(['supplier-1']);
	assert.deepEqual(
		evaluatePreviewLine(line, { ...defaultPreviewSelection(line), quantity: '1.5' }, active),
		{ status: 'invalid', error: 'quantity_whole' }
	);
	const fractionalLine = previewLine({ unit_allows_fractional: true, unit_code: 'kg' });
	assert.deepEqual(
		evaluatePreviewLine(
			fractionalLine,
			{ ...defaultPreviewSelection(fractionalLine), quantity: '1.5' },
			active
		),
		{
			status: 'ready',
			line: {
				product_id: 'product-1',
				supplier_id: 'supplier-1',
				quantity: '1.5',
				unit_cost: '12.50'
			}
		}
	);
});

test('preview grouping counts lines and sums rounded line subtotals by supplier', () => {
	const lines: CreatePurchaseOrderLineRequest[] = [
		{ product_id: 'p1', supplier_id: 's2', quantity: '1.5', unit_cost: '10.00' },
		{ product_id: 'p2', supplier_id: 's2', quantity: '0.333', unit_cost: '10.00' },
		{ product_id: 'p3', supplier_id: 's1', quantity: '2', unit_cost: '7.25' }
	];
	const groups = groupPreviewOrderLines(lines, { s1: 'Alpha', s2: 'Beta' });
	assert.deepEqual(groups, [
		{ supplierId: 's1', supplierName: 'Alpha', lineCount: 1, totalCents: 1450n },
		{ supplierId: 's2', supplierName: 'Beta', lineCount: 2, totalCents: 1833n }
	]);
});

test('serial queue runs mutations in order and keeps going after a failure', async () => {
	const queue = createSerialQueue();
	const events: string[] = [];
	let markStarted!: () => void;
	const started = new Promise<void>((resolve) => {
		markStarted = resolve;
	});
	let releaseFirst!: () => void;
	const gate = new Promise<void>((resolve) => {
		releaseFirst = resolve;
	});

	const first = queue.enqueue(async () => {
		events.push('first:start');
		markStarted();
		await gate;
		events.push('first:end');
		return 'one';
	});
	const second = queue.enqueue(async () => {
		events.push('second:start');
		throw new Error('boom');
	});
	const third = queue.enqueue(async () => {
		events.push('third:start');
		return 'three';
	});

	await started;
	assert.deepEqual(events, ['first:start'], 'later mutations wait for the active one');
	releaseFirst();
	assert.equal(await first, 'one');
	await assert.rejects(second, /boom/);
	assert.equal(await third, 'three');
	assert.deepEqual(events, ['first:start', 'first:end', 'second:start', 'third:start']);
});

test('purchase order filtering keeps all or matches one status', () => {
	const orders: Array<{ id: string; status: PurchaseOrderStatus }> = [
		{ id: '1', status: 'draft' },
		{ id: '2', status: 'confirmed' },
		{ id: '3', status: 'converted' },
		{ id: '4', status: 'cancelled' },
		{ id: '5', status: 'draft' }
	];
	assert.deepEqual(
		filterPurchaseOrders(orders, 'all').map((order) => order.id),
		['1', '2', '3', '4', '5']
	);
	assert.deepEqual(
		filterPurchaseOrders(orders, 'draft').map((order) => order.id),
		['1', '5']
	);
	assert.deepEqual(
		filterPurchaseOrders(orders, 'confirmed').map((order) => order.id),
		['2']
	);
	assert.deepEqual(
		filterPurchaseOrders(orders, 'converted').map((order) => order.id),
		['3']
	);
	assert.deepEqual(
		filterPurchaseOrders(orders, 'cancelled').map((order) => order.id),
		['4']
	);
});
