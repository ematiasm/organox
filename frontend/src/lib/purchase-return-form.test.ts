import assert from 'node:assert/strict';
import test from 'node:test';

import {
	newPurchaseReturnIdempotencyKey,
	purchaseReturnPreview,
	purchaseReturnRequestLines
} from './purchase-return-form.ts';

test('purchaseReturnPreview splits the total into debt cancelled and surplus', () => {
	const preview = purchaseReturnPreview(
		[{ unit_cost: '220.00', quantity: 10 }],
		'2000.00',
		'5000.00'
	);
	assert.equal(preview.totalCents, 220000n);
	assert.equal(preview.debtCents, 200000n);
	assert.equal(preview.surplusCents, 20000n);
	assert.equal(preview.walletCapCents, 500000n);
});

test('purchaseReturnPreview ignores non-positive quantities and clamps the wallet capacity', () => {
	const preview = purchaseReturnPreview(
		[
			{ unit_cost: '10.00', quantity: 2.5 },
			{ unit_cost: '5.00', quantity: 0 },
			{ unit_cost: '5.00', quantity: -1 }
		],
		'100.00',
		'-5.00'
	);
	assert.equal(preview.totalCents, 2500n);
	assert.equal(preview.debtCents, 2500n);
	assert.equal(preview.surplusCents, 0n);
	assert.equal(preview.walletCapCents, 0n);
});

test('purchaseReturnPreview returns zeroes for an empty return', () => {
	const preview = purchaseReturnPreview([], '0.00', '0.00');
	assert.deepEqual(preview, {
		totalCents: 0n,
		debtCents: 0n,
		surplusCents: 0n,
		walletCapCents: 0n
	});
});

test('purchaseReturnRequestLines keeps only positive quantities of known lines', () => {
	assert.deepEqual(
		purchaseReturnRequestLines({ p1: 2, p2: 0, p3: 1.5, pUnknown: 3 }, ['p1', 'p2', 'p3']),
		[
			{ product_id: 'p1', quantity: '2' },
			{ product_id: 'p3', quantity: '1.5' }
		]
	);
});

test('newPurchaseReturnIdempotencyKey returns a non-empty key', () => {
	const key = newPurchaseReturnIdempotencyKey();
	assert.equal(typeof key, 'string');
	assert.notEqual(key.trim(), '');
});
