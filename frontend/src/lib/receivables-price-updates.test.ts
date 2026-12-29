import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
	batchPriceUpdateSignature,
	buildBatchPriceUpdatePayload,
	clearBatchSelection,
	initialBatchSelection,
	selectedBatchCustomerIds,
	selectedBatchSaleIds,
	summarizeBatchSelection,
	toggleBatchCustomer,
	toggleBatchSale,
	type BatchPriceUpdateCustomerLike
} from './receivables-price-updates.ts';

const CUSTOMER_A: BatchPriceUpdateCustomerLike = {
	customer_id: 'customer-a',
	customer_name: 'Alpha Builders',
	customer_tax_id: '30-11111111-1',
	open_outstanding_total: '500.00',
	total_delta: '25.00',
	sales: [
		{
			sale_id: 'sale-a1',
			sale_doc_number: 41,
			base_outstanding: '300.00',
			updated_outstanding: '310.10',
			delta_total: '10.10',
			unpaid_ratio: '1.000000',
			items: []
		},
		{
			sale_id: 'sale-a2',
			sale_doc_number: 43,
			base_outstanding: '200.00',
			updated_outstanding: '214.90',
			delta_total: '14.90',
			unpaid_ratio: '0.500000',
			items: []
		}
	]
};

const CUSTOMER_B: BatchPriceUpdateCustomerLike = {
	customer_id: 'customer-b',
	customer_name: 'Beta Works',
	customer_tax_id: null,
	open_outstanding_total: '100.00',
	total_delta: '20.20',
	sales: [
		{
			sale_id: 'sale-b1',
			sale_doc_number: 50,
			base_outstanding: '100.00',
			updated_outstanding: '120.20',
			delta_total: '20.20',
			unpaid_ratio: '1.000000',
			items: []
		}
	]
};

const CUSTOMERS: readonly BatchPriceUpdateCustomerLike[] = [CUSTOMER_A, CUSTOMER_B];

test('initialBatchSelection selects every eligible sale across all customers', () => {
	assert.deepEqual(initialBatchSelection(CUSTOMERS), {
		'sale-a1': true,
		'sale-a2': true,
		'sale-b1': true
	});
});

test('clearBatchSelection deselects every eligible sale', () => {
	const cleared = clearBatchSelection(CUSTOMERS);
	assert.deepEqual(cleared, {
		'sale-a1': false,
		'sale-a2': false,
		'sale-b1': false
	});
	assert.equal(summarizeBatchSelection(CUSTOMERS, cleared).saleCount, 0);
});

test('toggleBatchCustomer selects all of a customer when any sale is unselected', () => {
	const partial = { 'sale-a1': true, 'sale-a2': false, 'sale-b1': true };
	const next = toggleBatchCustomer(partial, CUSTOMER_A);
	assert.deepEqual(next, { 'sale-a1': true, 'sale-a2': true, 'sale-b1': true });
	assert.deepEqual(partial, { 'sale-a1': true, 'sale-a2': false, 'sale-b1': true });
});

test('toggleBatchCustomer deselects all of a customer when every sale is selected', () => {
	const all = initialBatchSelection(CUSTOMERS);
	const next = toggleBatchCustomer(all, CUSTOMER_A);
	assert.deepEqual(next, { 'sale-a1': false, 'sale-a2': false, 'sale-b1': true });
});

test('toggleBatchSale toggles one sale without touching the other selections', () => {
	const all = initialBatchSelection(CUSTOMERS);
	const off = toggleBatchSale(all, 'sale-a2');
	assert.deepEqual(off, { 'sale-a1': true, 'sale-a2': false, 'sale-b1': true });
	const backOn = toggleBatchSale(off, 'sale-a2');
	assert.deepEqual(backOn, all);
});

test('summarizeBatchSelection counts customers/sales and sums exact cents', () => {
	const selection = { 'sale-a1': true, 'sale-a2': false, 'sale-b1': true };
	const summary = summarizeBatchSelection(CUSTOMERS, selection);
	assert.equal(summary.customerCount, 2);
	assert.equal(summary.saleCount, 2);
	assert.equal(summary.totalDeltaCents, 3030n);
	assert.equal(summary.totalDelta, '30.30');
});

test('summarizeBatchSelection counts only customers with a selected sale and handles negative deltas', () => {
	const [saleA1, saleA2] = CUSTOMER_A.sales;
	assert.ok(saleA1);
	assert.ok(saleA2);
	const customers: readonly BatchPriceUpdateCustomerLike[] = [
		{
			...CUSTOMER_A,
			sales: [
				{ ...saleA1, sale_id: 's1', delta_total: '-5.25' },
				{ ...saleA2, sale_id: 's2', delta_total: '15.25' }
			]
		}
	];
	const summary = summarizeBatchSelection(customers, { s1: true, s2: false });
	assert.equal(summary.customerCount, 1);
	assert.equal(summary.saleCount, 1);
	assert.equal(summary.totalDeltaCents, -525n);
	assert.equal(summary.totalDelta, '-5.25');
});

test('selectedBatchSaleIds and selectedBatchCustomerIds follow the preview order', () => {
	const selection = { 'sale-a1': false, 'sale-a2': true, 'sale-b1': true };
	assert.deepEqual(selectedBatchSaleIds(CUSTOMERS, selection), ['sale-a2', 'sale-b1']);
	assert.deepEqual(selectedBatchCustomerIds(CUSTOMERS, selection), ['customer-a', 'customer-b']);
	assert.deepEqual(selectedBatchCustomerIds(CUSTOMERS, { 'sale-a1': false }), []);
});

test('buildBatchPriceUpdatePayload trims the note and omits it when blank', () => {
	const selection = initialBatchSelection(CUSTOMERS);
	const withNote = buildBatchPriceUpdatePayload({
		customers: CUSTOMERS,
		selection,
		note: '  February increase  ',
		idempotency: null,
		createKey: () => 'key-1'
	});
	assert.deepEqual(withNote.payload, {
		customer_ids: ['customer-a', 'customer-b'],
		sale_ids: ['sale-a1', 'sale-a2', 'sale-b1'],
		idempotency_key: 'key-1',
		note: 'February increase'
	});

	const blankNote = buildBatchPriceUpdatePayload({
		customers: CUSTOMERS,
		selection,
		note: '   ',
		idempotency: null,
		createKey: () => 'key-2'
	});
	assert.deepEqual(blankNote.payload, {
		customer_ids: ['customer-a', 'customer-b'],
		sale_ids: ['sale-a1', 'sale-a2', 'sale-b1'],
		idempotency_key: 'key-2'
	});
});

test('buildBatchPriceUpdatePayload only sends selected customers and sales', () => {
	const { payload } = buildBatchPriceUpdatePayload({
		customers: CUSTOMERS,
		selection: { 'sale-a1': true, 'sale-a2': false, 'sale-b1': false },
		note: '',
		idempotency: null,
		createKey: () => 'key-partial'
	});
	assert.deepEqual(payload.customer_ids, ['customer-a']);
	assert.deepEqual(payload.sale_ids, ['sale-a1']);
});

test('batch idempotency key is retained across retries when selection and note are unchanged', () => {
	let counter = 0;
	const createKey = () => `key-${++counter}`;
	const first = buildBatchPriceUpdatePayload({
		customers: CUSTOMERS,
		selection: { 'sale-a1': true, 'sale-a2': false, 'sale-b1': true },
		note: 'Retry me',
		idempotency: null,
		createKey
	});
	const retry = buildBatchPriceUpdatePayload({
		customers: CUSTOMERS,
		selection: { 'sale-a1': true, 'sale-a2': false, 'sale-b1': true },
		note: '  Retry me  ',
		idempotency: first.idempotency,
		createKey
	});
	assert.equal(first.idempotency.key, 'key-1');
	assert.equal(retry.idempotency.key, 'key-1');
	assert.equal(retry.payload.idempotency_key, 'key-1');
	assert.equal(counter, 1);
});

test('batch idempotency key is regenerated when the selection or note changes', () => {
	let counter = 0;
	const createKey = () => `key-${++counter}`;
	const base = buildBatchPriceUpdatePayload({
		customers: CUSTOMERS,
		selection: { 'sale-a1': true, 'sale-a2': false, 'sale-b1': true },
		note: 'First',
		idempotency: null,
		createKey
	});

	const changedSelection = buildBatchPriceUpdatePayload({
		customers: CUSTOMERS,
		selection: { 'sale-a1': true, 'sale-a2': true, 'sale-b1': true },
		note: 'First',
		idempotency: base.idempotency,
		createKey
	});
	assert.equal(changedSelection.idempotency.key, 'key-2');

	const changedNote = buildBatchPriceUpdatePayload({
		customers: CUSTOMERS,
		selection: { 'sale-a1': true, 'sale-a2': false, 'sale-b1': true },
		note: 'Second',
		idempotency: changedSelection.idempotency,
		createKey
	});
	assert.equal(changedNote.idempotency.key, 'key-3');
});

test('batchPriceUpdateSignature depends on selected sales and trimmed note', () => {
	const selection = { 'sale-a1': true, 'sale-b1': true };
	assert.equal(
		batchPriceUpdateSignature(CUSTOMERS, selection, '  same  '),
		batchPriceUpdateSignature(CUSTOMERS, selection, 'same')
	);
	assert.notEqual(
		batchPriceUpdateSignature(CUSTOMERS, selection, 'same'),
		batchPriceUpdateSignature(CUSTOMERS, selection, 'other')
	);
	assert.notEqual(
		batchPriceUpdateSignature(CUSTOMERS, selection, 'same'),
		batchPriceUpdateSignature(CUSTOMERS, { 'sale-a1': true }, 'same')
	);
});
