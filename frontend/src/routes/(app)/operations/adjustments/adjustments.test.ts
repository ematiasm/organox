/**
 * Unit tests for the pure Stock Adjustments workspace rules: reason/direction
 * locking, quantity and stock validation, live cost impact, and payload
 * building. The server remains the only validator and source of truth.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
	STOCK_ADJUSTMENT_REASONS,
	buildCreateAdjustmentRequest,
	lineCostCents,
	lockDirectionsForReason,
	parseStockAdjustmentReason,
	parseStockAdjustmentStatus,
	resolveDirection,
	totalCostCents,
	validateAdjustmentQuantity,
	validateDraft,
	type AdjustmentDraftLine,
	type AdjustmentProduct
} from './adjustments.ts';

function product(overrides: Partial<AdjustmentProduct> = {}): AdjustmentProduct {
	return {
		id: '00000000-0000-0000-0000-000000000001',
		name: 'Coffee',
		cost: '10.00',
		stock: '20',
		unit: { allows_fractional: false, code: 'unit' },
		...overrides
	};
}

function line(overrides: Partial<AdjustmentDraftLine> = {}): AdjustmentDraftLine {
	return {
		product: product(),
		direction: 'out',
		quantity: '2',
		note: '',
		...overrides
	};
}

test('parse helpers accept known stock adjustment values only', () => {
	assert.equal(parseStockAdjustmentReason('damage'), 'damage');
	assert.equal(parseStockAdjustmentReason('expiration'), 'expiration');
	assert.equal(parseStockAdjustmentReason('loss'), 'loss');
	assert.equal(parseStockAdjustmentReason('count_correction'), 'count_correction');
	assert.equal(parseStockAdjustmentReason(''), undefined);
	assert.equal(parseStockAdjustmentReason(null), undefined);
	assert.equal(parseStockAdjustmentReason('other'), undefined);
	assert.deepEqual(STOCK_ADJUSTMENT_REASONS, ['damage', 'expiration', 'loss', 'count_correction']);

	assert.equal(parseStockAdjustmentStatus('active'), 'active');
	assert.equal(parseStockAdjustmentStatus('reversed'), 'reversed');
	assert.equal(parseStockAdjustmentStatus('all'), undefined);
	assert.equal(parseStockAdjustmentStatus(null), undefined);
});

test('loss-type reasons force every line to out; count correction allows both', () => {
	for (const reason of ['damage', 'expiration', 'loss'] as const) {
		assert.equal(resolveDirection(reason, 'in'), 'out');
		assert.equal(resolveDirection(reason, 'out'), 'out');
		const locked = lockDirectionsForReason(reason, [
			line({ direction: 'in' }),
			line({ direction: 'out' })
		]);
		assert.deepEqual(
			locked.map((item) => item.direction),
			['out', 'out'],
			`${reason} must lock every line to out`
		);
	}

	assert.equal(resolveDirection('count_correction', 'in'), 'in');
	assert.equal(resolveDirection('count_correction', 'out'), 'out');
	const both = lockDirectionsForReason('count_correction', [
		line({ direction: 'in' }),
		line({ direction: 'out' })
	]);
	assert.deepEqual(
		both.map((item) => item.direction),
		['in', 'out']
	);
});

test('validateAdjustmentQuantity enforces positive, precision and whole-unit rules', () => {
	assert.deepEqual(validateAdjustmentQuantity('', false), { ok: false, error: 'required' });
	assert.deepEqual(validateAdjustmentQuantity('abc', false), { ok: false, error: 'decimal' });
	assert.deepEqual(validateAdjustmentQuantity('0', false), { ok: false, error: 'positive' });
	assert.deepEqual(validateAdjustmentQuantity('-1', true), { ok: false, error: 'positive' });
	assert.deepEqual(validateAdjustmentQuantity('1.5', false), { ok: false, error: 'whole' });
	assert.deepEqual(validateAdjustmentQuantity('1,5', true), { ok: true, value: '1.5' });
	assert.deepEqual(validateAdjustmentQuantity('2', false), { ok: true, value: '2' });
});

test('line and total cost impact mirror the server snapshot rounding', () => {
	const lines = [
		line({ quantity: '2', product: product({ cost: '10.00' }) }),
		line({ quantity: '1.5', product: product({ cost: '4.99', unit: { allows_fractional: true, code: 'kg' } }) })
	];
	assert.equal(lineCostCents(lines[0]!), 2000n);
	// 1.5 * 4.99 = 7.485 rounds half away from zero to 7.49.
	assert.equal(lineCostCents(lines[1]!), 749n);
	assert.equal(totalCostCents(lines), 2749n);
	assert.equal(lineCostCents(line({ product: product({ cost: null }) })), 0n);
	assert.equal(lineCostCents(line({ quantity: 'nope' })), null);
});

test('validateDraft reports header, duplicate, direction, stock and whole-unit errors', () => {
	// Valid count correction with one in and one out line.
	const valid = validateDraft({
		reason: 'count_correction',
		note: '  recount  ',
		items: [
			line({ direction: 'in', quantity: '3' }),
			line({
				product: product({
					id: '00000000-0000-0000-0000-000000000002',
					stock: '4'
				}),
				direction: 'out',
				quantity: '4'
			})
		]
	});
	assert.deepEqual(valid.lines, [null, null]);
	assert.equal(valid.note, undefined);
	assert.equal(valid.items, undefined);

	const invalid = validateDraft({
		reason: 'damage',
		note: '   ',
		items: [
			line({ direction: 'in', quantity: '1' }),
			line({ quantity: '1' }), // duplicate product
			line({
				product: product({
					id: '00000000-0000-0000-0000-000000000002',
					stock: '2'
				}),
				quantity: '3'
			}),
			line({
				product: product({
					id: '00000000-0000-0000-0000-000000000003',
					unit: { allows_fractional: false, code: 'unit' }
				}),
				quantity: '1.5'
			}),
			line({ product: null, quantity: '1' }),
			line({
				product: product({ id: '00000000-0000-0000-0000-000000000004' }),
				note: 'x'.repeat(501)
			})
		]
	});
	assert.equal(invalid.note, 'required');
	assert.equal(invalid.lines[0], 'direction_not_allowed');
	assert.equal(invalid.lines[1], 'duplicate_product');
	assert.equal(invalid.lines[2], 'exceeds_stock');
	assert.equal(invalid.lines[3], 'whole');
	assert.equal(invalid.lines[4], 'product_required');
	assert.equal(invalid.lines[5], 'note_too_long');

	const missingItems = validateDraft({ reason: 'loss', note: 'ok', items: [] });
	assert.equal(missingItems.items, 'required');
});

test('buildCreateAdjustmentRequest emits canonical payload and withholds invalid drafts', () => {
	const draft = {
		reason: 'count_correction' as const,
		note: '  Shelf recount  ',
		idempotencyKey: 'key-1',
		items: [
			line({
				direction: 'in',
				quantity: '2,5',
				note: '  found behind shelf  ',
				product: product({
					cost: '3.50',
					unit: { allows_fractional: true, code: 'kg' }
				})
			}),
			line({
				direction: 'out',
				quantity: '1',
				note: '   ',
				product: product({
					id: '00000000-0000-0000-0000-000000000002',
					name: 'Tea'
				})
			})
		]
	};

	const result = buildCreateAdjustmentRequest(draft);
	assert.equal(result.ok, true);
	if (result.ok) {
		assert.deepEqual(result.payload, {
			reason: 'count_correction',
			note: 'Shelf recount',
			idempotency_key: 'key-1',
			items: [
				{
					product_id: '00000000-0000-0000-0000-000000000001',
					direction: 'in',
					quantity: '2.5',
					note: 'found behind shelf'
				},
				{
					product_id: '00000000-0000-0000-0000-000000000002',
					direction: 'out',
					quantity: '1'
				}
			]
		});
	}

	const invalid = buildCreateAdjustmentRequest({
		reason: 'loss',
		note: 'Damaged',
		idempotencyKey: 'key-2',
		items: [line({ direction: 'in', quantity: '1' })]
	});
	assert.equal(invalid.ok, false);
	if (!invalid.ok) {
		assert.equal(invalid.errors.lines[0], 'direction_not_allowed');
	}
});
