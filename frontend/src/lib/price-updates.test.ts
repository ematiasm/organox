import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
	allocateEffectiveOldestFirst,
	buildReceiptPreview,
	computeTouchedPriceUpdates,
	effectiveOpenSaleBalances,
	formatUnpaidPercent
} from './price-updates.ts';

const SALE_A = {
	sale_id: 'sale-a',
	sale_doc_number: 42,
	open_outstanding: '300.00',
	delta_total: '60.00',
	unpaid_ratio: '1.000000',
	items: [
		{
			product_name: 'Portland Cement 50 kg',
			sku: 'CEM-50',
			unit_code: 'bag',
			net_quantity: '2.000',
			previous_unit_price: '100.00',
			new_unit_price: '120.00',
			delta_amount: '40.00'
		},
		{
			product_name: 'Ceramic Adhesive 30 kg',
			sku: 'ADH-30',
			unit_code: 'bag',
			net_quantity: '5.000',
			previous_unit_price: '12.00',
			new_unit_price: '16.00',
			delta_amount: '20.00'
		}
	]
};

const SALE_B = {
	sale_id: 'sale-b',
	sale_doc_number: 48,
	open_outstanding: '240.00',
	delta_total: '15.00',
	unpaid_ratio: '0.500000',
	items: [
		{
			product_name: 'Ribbed Steel Bar 10 mm',
			sku: 'BAR-10',
			unit_code: 'unit',
			net_quantity: '2.000',
			previous_unit_price: '270.00',
			new_unit_price: '277.50',
			delta_amount: '15.00'
		}
	]
};

const OPEN_A = { sale_id: 'sale-a', doc_number: 42, outstanding: '300.00', completed_at: '2026-03-02T12:00:00Z' };
const OPEN_B = { sale_id: 'sale-b', doc_number: 48, outstanding: '240.00', completed_at: '2026-02-28T12:00:00Z' };

test('effectiveOpenSaleBalances adds pending deltas only when applying updates', () => {
	const applied = effectiveOpenSaleBalances([SALE_A, SALE_B], true);
	assert.equal(applied.get('sale-a'), 36000n);
	assert.equal(applied.get('sale-b'), 25500n);

	const base = effectiveOpenSaleBalances([SALE_A, SALE_B], false);
	assert.equal(base.get('sale-a'), 30000n);
	assert.equal(base.get('sale-b'), 24000n);
});

test('effectiveOpenSaleBalances supports decreases and never goes below zero', () => {
	const balances = effectiveOpenSaleBalances(
		[
			{ sale_id: 's1', open_outstanding: '100.00', delta_total: '-100.00' },
			{ sale_id: 's2', open_outstanding: '50.00', delta_total: '-80.00' },
			{ sale_id: 's3', open_outstanding: '50.00', delta_total: '12.34' }
		],
		true
	);
	assert.equal(balances.get('s1'), 0n);
	assert.equal(balances.get('s2'), 0n);
	assert.equal(balances.get('s3'), 6234n);
});

test('allocateEffectiveOldestFirst allocates over effective balances oldest first', () => {
	const open = [OPEN_A, OPEN_B];
	const allocation = allocateEffectiveOldestFirst(36000n, open, [SALE_A, SALE_B], true);
	assert.deepEqual(allocation, { 'sale-b': '255.00', 'sale-a': '105.00' });
});

test('allocateEffectiveOldestFirst uses original balances when updates are skipped', () => {
	const open = [OPEN_A, OPEN_B];
	const allocation = allocateEffectiveOldestFirst(36000n, open, [SALE_A, SALE_B], false);
	assert.deepEqual(allocation, { 'sale-b': '240.00', 'sale-a': '120.00' });
});

test('allocateEffectiveOldestFirst ignores zero balances and returns empty for zero payment', () => {
	const open = [
		OPEN_A,
		OPEN_B,
		{ ...OPEN_B, sale_id: 'sale-c', outstanding: '0.00', completed_at: '2026-01-01T00:00:00Z' }
	];
	const allocation = allocateEffectiveOldestFirst(10000n, open, [SALE_A, SALE_B], true);
	assert.deepEqual(allocation, { 'sale-b': '100.00' });
	assert.deepEqual(allocateEffectiveOldestFirst(0n, open, [SALE_A, SALE_B], true), {});
});

test('computeTouchedPriceUpdates includes only sales touched by explicit allocations', () => {
	const result = computeTouchedPriceUpdates({
		amount: '60.00',
		allocations: [{ sale_id: 'sale-b', amount: '60.00' }],
		openSales: [OPEN_B, OPEN_A],
		previewSales: [SALE_A, SALE_B]
	});
	assert.deepEqual([...result.touchedSaleIds], ['sale-b']);
	assert.equal(result.expectedAdjustmentTotal, '15.00');
});

test('computeTouchedPriceUpdates follows FIFO remainder across old sales oldest first', () => {
	const result = computeTouchedPriceUpdates({
		amount: '360.00',
		allocations: [],
		openSales: [OPEN_A, OPEN_B],
		previewSales: [SALE_A, SALE_B]
	});
	assert.deepEqual([...result.touchedSaleIds].sort(), ['sale-a', 'sale-b']);
	assert.equal(result.expectedAdjustmentTotal, '75.00');
});

test('computeTouchedPriceUpdates omits untouched pending sales', () => {
	const olderWithoutDelta = {
		sale_id: 'sale-old',
		doc_number: 10,
		outstanding: '50.00',
		completed_at: '2026-01-01T12:00:00Z'
	};
	const newerWithDelta = {
		sale_id: 'sale-new',
		doc_number: 11,
		outstanding: '100.00',
		completed_at: '2026-02-01T12:00:00Z'
	};
	const result = computeTouchedPriceUpdates({
		amount: '50.00',
		allocations: [],
		openSales: [olderWithoutDelta, newerWithDelta],
		previewSales: [
			{ sale_id: 'sale-new', delta_total: '20.00' }
		]
	});
	assert.equal(result.touchedSaleIds.has('sale-new'), false);
	assert.equal(result.expectedAdjustmentTotal, '0.00');
});

test('computeTouchedPriceUpdates detects an extinguishing decrease when surplus remains after FIFO', () => {
	const open = [
		{ sale_id: 'sale-decrease', outstanding: '100.00', completed_at: '2026-01-01T00:00:00Z' }
	];
	const result = computeTouchedPriceUpdates({
		amount: '10.00',
		allocations: [],
		openSales: open,
		previewSales: [{ sale_id: 'sale-decrease', delta_total: '-100.00' }]
	});
	assert.deepEqual([...result.touchedSaleIds], ['sale-decrease']);
	assert.equal(result.expectedAdjustmentTotal, '-100.00');
});

test('computeTouchedPriceUpdates does not treat a decrease as touched without payment remainder', () => {
	const open = [
		{ sale_id: 'sale-decrease', outstanding: '100.00', completed_at: '2026-01-01T00:00:00Z' }
	];
	const result = computeTouchedPriceUpdates({
		amount: '0.00',
		allocations: [],
		openSales: open,
		previewSales: [{ sale_id: 'sale-decrease', delta_total: '-100.00' }]
	});
	assert.equal(result.touchedSaleIds.size, 0);
	assert.equal(result.expectedAdjustmentTotal, '0.00');
});

test('buildReceiptPreview reports original balance, applied breakdown, payment and remainder', () => {
	const preview = buildReceiptPreview({
		openSales: [OPEN_A, OPEN_B],
		previewSales: [SALE_A, SALE_B],
		applyPriceUpdates: true,
		paymentCents: 61500n
	});

	assert.equal(preview.originalBalance, '540.00');
	assert.equal(preview.adjustedBalance, '615.00');
	assert.equal(preview.totalDelta, '75.00');
	assert.equal(preview.paymentAmount, '615.00');
	assert.equal(preview.remainingBalance, '0.00');
	assert.equal(preview.creditInFavor, '0.00');
	assert.equal(preview.priceUpdateItems.length, 3);
	assert.deepEqual(
		preview.priceUpdateItems.map((item) => [item.product_name, item.delta_amount]),
		[
			['Portland Cement 50 kg', '40.00'],
			['Ceramic Adhesive 30 kg', '20.00'],
			['Ribbed Steel Bar 10 mm', '15.00']
		]
	);
	assert.deepEqual(
		preview.allocations.map((allocation) => [allocation.sale_id, allocation.paid, allocation.remaining]),
		[
			['sale-b', '255.00', '0.00'],
			['sale-a', '360.00', '0.00']
		]
	);
});

test('buildReceiptPreview leaves balances untouched when price updates are skipped', () => {
	const preview = buildReceiptPreview({
		openSales: [OPEN_A, OPEN_B],
		previewSales: [SALE_A, SALE_B],
		applyPriceUpdates: false,
		paymentCents: 40000n
	});
	assert.equal(preview.originalBalance, '540.00');
	assert.equal(preview.adjustedBalance, '540.00');
	assert.equal(preview.totalDelta, '0.00');
	assert.equal(preview.priceUpdateItems.length, 0);
	assert.equal(preview.remainingBalance, '140.00');
	assert.deepEqual(
		preview.allocations.map((allocation) => [allocation.sale_id, allocation.paid, allocation.remaining]),
		[
			['sale-b', '240.00', '0.00'],
			['sale-a', '160.00', '140.00']
		]
	);
});

test('buildReceiptPreview honors explicit allocations and reports overpayment credit', () => {
	const preview = buildReceiptPreview({
		openSales: [OPEN_A, OPEN_B],
		previewSales: [SALE_A, SALE_B],
		applyPriceUpdates: true,
		paymentCents: 70000n,
		allocations: [{ sale_id: 'sale-a', amount: '100.00' }]
	});
	assert.equal(preview.remainingBalance, '0.00');
	assert.equal(preview.creditInFavor, '85.00');
	assert.deepEqual(
		preview.allocations.map((allocation) => [allocation.sale_id, allocation.paid]),
		[
			['sale-b', '255.00'],
			['sale-a', '360.00']
		]
	);
});

test('formatUnpaidPercent renders exact ratios with trimmed decimals', () => {
	assert.equal(formatUnpaidPercent('1.000000'), '100');
	assert.equal(formatUnpaidPercent('0.500000'), '50');
	assert.equal(formatUnpaidPercent('0.333333'), '33.33');
	assert.equal(formatUnpaidPercent('0.125000'), '12.5');
	assert.equal(formatUnpaidPercent('0'), '0');
	assert.equal(formatUnpaidPercent('not-a-number'), '0');
});
