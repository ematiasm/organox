/**
 * Unit tests for purchase draft cost-drift detection, batch cost-review row
 * defaults, quick rounding-up steps, share_cost conflict detection, and bulk
 * pricing payload assembly (odd/tasks/purchase-cost-updates.md, T3, S6).
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import type { PurchaseCostChange } from './api/client.ts';
import {
	applyRoundingStepToRows,
	buildBulkPricingPayload,
	buildCostReviewRows,
	draftCostDrift,
	findShareCostGroupConflicts,
	findSharePriceGroupConflicts,
	priceMarkupPercent,
	resetRowsToSuggested,
	roundUpToStep,
	rowMarkupPercent,
	setKeepCurrentPrice,
	supplierLastCost
} from './purchase-cost-updates.ts';

function sampleChange(overrides: Partial<PurchaseCostChange> = {}): PurchaseCostChange {
	return {
		product_id: 'prod-1',
		product_name: 'Olive Oil 1L',
		product_sku: 'OLV-1',
		current_cost: '100.00',
		new_cost: '120.00',
		change_percent: '20.00',
		direction: 'increase',
		current_price: '150.00',
		suggested_price: '180.00',
		supplier_previous_cost: '100.00',
		group_sync: null,
		...overrides
	};
}

test('draftCostDrift ignores zero-cost lines and identical costs', () => {
	assert.equal(draftCostDrift('100.00', '0.00'), null);
	assert.equal(draftCostDrift('100.00', '100.00'), null);
	assert.equal(draftCostDrift(null, '0.00'), null);
});

test('draftCostDrift classifies initial, increase, and decrease with exact percent', () => {
	assert.deepEqual(draftCostDrift(null, '85.00'), {
		direction: 'initial',
		percent: null
	});
	assert.deepEqual(draftCostDrift('100.00', '120.00'), {
		direction: 'increase',
		percent: '20.00'
	});
	assert.deepEqual(draftCostDrift('100.00', '80.00'), {
		direction: 'decrease',
		percent: '-20.00'
	});
});

test('roundUpToStep rounds positive prices up to exact step multiples', () => {
	assert.equal(roundUpToStep('1483.20', 10), '1490.00');
	assert.equal(roundUpToStep('1483.20', 50), '1500.00');
	assert.equal(roundUpToStep('1483.20', 100), '1500.00');
	assert.equal(roundUpToStep('1483.20', 500), '1500.00');
	assert.equal(roundUpToStep('1500.00', 100), '1500.00');
	assert.equal(roundUpToStep('1500.01', 100), '1600.00');
	assert.equal(roundUpToStep('0.00', 10), '0.00');
	assert.equal(roundUpToStep('1483,20', 50), '1500.00');
	assert.equal(roundUpToStep('not-a-number', 50), null);
});

test('buildCostReviewRows pre-selects increases and initial costs and unchecks decreases', () => {
	const rows = buildCostReviewRows([
		sampleChange({ product_id: 'p-inc', direction: 'increase', suggested_price: '180.00' }),
		sampleChange({
			product_id: 'p-init',
			direction: 'initial',
			current_cost: null,
			change_percent: null,
			current_price: '250.00',
			suggested_price: '250.00'
		}),
		sampleChange({
			product_id: 'p-dec',
			direction: 'decrease',
			new_cost: '80.00',
			change_percent: '-20.00',
			suggested_price: '120.00'
		})
	]);

	const [first, second, third] = rows;
	assert.ok(first && second && third);
	assert.equal(first.selected, true);
	assert.equal(first.priceInput, '180.00');
	assert.equal(second.selected, true);
	assert.equal(second.priceInput, '250.00');
	assert.equal(third.selected, false);
	assert.equal(third.priceInput, '120.00');
});

test('findShareCostGroupConflicts flags only selected rows in the same group with differing costs', () => {
	const group = {
		group_id: 'g-1',
		group_name: 'Gummies',
		sibling_count: 2,
		share_cost: true,
		share_price: false
	};
	const rows = buildCostReviewRows([
		sampleChange({ product_id: 'p-1', new_cost: '120.00', group_sync: group }),
		sampleChange({ product_id: 'p-2', new_cost: '135.00', group_sync: group })
	]);
	assert.deepEqual([...findShareCostGroupConflicts(rows)], ['g-1']);

	const second = rows[1];
	assert.ok(second);

	// Unchecking one resolves the conflict.
	second.selected = false;
	assert.equal(findShareCostGroupConflicts(rows).size, 0);

	// Matching costs in the same group is not a conflict.
	second.selected = true;
	second.change = { ...second.change, new_cost: '120.00' };
	assert.equal(findShareCostGroupConflicts(rows).size, 0);
});

test('findShareCostGroupConflicts ignores groups that only share their price', () => {
	const group = {
		group_id: 'g-price',
		group_name: 'Shared price',
		sibling_count: 2,
		share_cost: false,
		share_price: true
	};
	const rows = buildCostReviewRows([
		sampleChange({ product_id: 'p-1', new_cost: '120.00', group_sync: group }),
		sampleChange({ product_id: 'p-2', new_cost: '135.00', group_sync: group })
	]);
	assert.equal(findShareCostGroupConflicts(rows).size, 0);
});

test('findSharePriceGroupConflicts flags differing effective sale prices in one shared-price group', () => {
	const group = {
		group_id: 'g-price',
		group_name: 'Shared price',
		sibling_count: 2,
		share_cost: false,
		share_price: true
	};
	const rows = buildCostReviewRows([
		sampleChange({
			product_id: 'p-1',
			new_cost: '120.00',
			current_price: '180.00',
			suggested_price: '190.00',
			group_sync: group
		}),
		sampleChange({
			product_id: 'p-2',
			new_cost: '135.00',
			current_price: '180.00',
			suggested_price: '195.00',
			group_sync: group
		})
	]);
	assert.deepEqual([...findSharePriceGroupConflicts(rows)], ['g-price']);

	const first = rows[0];
	const second = rows[1];
	assert.ok(first && second);

	// The same price typed differently is not a conflict.
	second.priceInput = '190';
	assert.equal(findSharePriceGroupConflicts(rows).size, 0);
	second.priceInput = '190,00';
	assert.equal(findSharePriceGroupConflicts(rows).size, 0);

	// Editing one row to a different price conflicts again; unchecking resolves it.
	second.priceInput = '190.50';
	assert.deepEqual([...findSharePriceGroupConflicts(rows)], ['g-price']);
	second.selected = false;
	assert.equal(findSharePriceGroupConflicts(rows).size, 0);

	// A blank input resolves from the new cost: mixing it with a different
	// explicit price conflicts, as do two blanks whose cost-only prices differ.
	second.selected = true;
	second.priceInput = '190.50';
	first.priceInput = '';
	assert.deepEqual([...findSharePriceGroupConflicts(rows)], ['g-price']);
	second.priceInput = '';
	assert.deepEqual([...findSharePriceGroupConflicts(rows)], ['g-price']);
	second.priceInput = '190.00';
	assert.equal(findSharePriceGroupConflicts(rows).size, 0);
	first.priceInput = '195.00';
	second.priceInput = '195,00';
	assert.equal(findSharePriceGroupConflicts(rows).size, 0);
});

test('findSharePriceGroupConflicts honours keepCurrentPrice and ignores non-price groups', () => {
	const priceGroup = {
		group_id: 'g-price',
		group_name: 'Shared price',
		sibling_count: 2,
		share_cost: false,
		share_price: true
	};
	const costGroup = {
		group_id: 'g-cost',
		group_name: 'Shared cost',
		sibling_count: 2,
		share_cost: true,
		share_price: false
	};
	const rows = buildCostReviewRows([
		sampleChange({
			product_id: 'p-1',
			current_price: '180.00',
			suggested_price: '190.00',
			group_sync: priceGroup
		}),
		sampleChange({
			product_id: 'p-2',
			current_price: '180.00',
			suggested_price: '195.00',
			group_sync: priceGroup
		}),
		sampleChange({
			product_id: 'p-3',
			current_price: '180.00',
			suggested_price: '190.00',
			group_sync: costGroup
		}),
		sampleChange({
			product_id: 'p-4',
			current_price: '180.00',
			suggested_price: '195.00',
			group_sync: costGroup
		})
	]);
	const first = rows[0];
	const second = rows[1];
	const third = rows[2];
	const fourth = rows[3];
	assert.ok(first && second && third && fourth);
	// Keeping the shared current price keeps the pair aligned.
	first.keepCurrentPrice = true;
	first.priceInput = '180.00';
	second.keepCurrentPrice = true;
	second.priceInput = '180.00';
	assert.equal(findSharePriceGroupConflicts(rows).size, 0);
	// The cost-only group never reports a price conflict.
	assert.equal(findSharePriceGroupConflicts(rows).has('g-cost'), false);
	// A blank price is omitted from the request and is not a differing price.
	third.priceInput = '';
	fourth.priceInput = '';
	assert.equal(findSharePriceGroupConflicts(rows).size, 0);
});

test('buildBulkPricingPayload supports suggested prices, manual edits, keepCurrentPrice, and group sync', () => {
	const rows = buildCostReviewRows([
		sampleChange({
			product_id: 'p-1',
			new_cost: '120.00',
			current_price: '150.00',
			suggested_price: '180.00',
			group_sync: {
				group_id: 'g-1',
				group_name: 'Oils',
				sibling_count: 1,
				share_cost: true,
				share_price: false
			}
		}),
		sampleChange({
			product_id: 'p-2',
			new_cost: '130.00',
			current_price: '150.00',
			suggested_price: '195.00'
		}),
		sampleChange({
			product_id: 'p-3',
			direction: 'decrease',
			new_cost: '90.00',
			suggested_price: '135.00'
		})
	]);

	const [first, second] = rows;
	assert.ok(first && second);
	first.priceInput = '190,00';
	second.keepCurrentPrice = true;

	const payload = buildBulkPricingPayload(rows);
	assert.equal(payload.ok, true);
	if (payload.ok) {
		assert.deepEqual(payload.items, [
			{
				product_id: 'p-1',
				cost: '120.00',
				price: '190.00',
				confirm_group_sync: true
			},
			{
				product_id: 'p-2',
				cost: '130.00',
				price: '150.00',
				confirm_group_sync: false
			}
		]);
	}
});

test('one selected row in a shared-price group sends its price with sync consent', () => {
	const rows = buildCostReviewRows([
		sampleChange({
			product_id: 'p-1',
			new_cost: '120.00',
			current_price: '150.00',
			suggested_price: '180.00',
			group_sync: {
				group_id: 'g-price',
				group_name: 'Shared price',
				sibling_count: 2,
				share_cost: false,
				share_price: true
			}
		})
	]);
	const payload = buildBulkPricingPayload(rows);
	assert.equal(payload.ok, true);
	if (payload.ok) {
		assert.deepEqual(payload.items, [
			{
				product_id: 'p-1',
				cost: '120.00',
				price: '180.00',
				confirm_group_sync: true
			}
		]);
	}
});

test('applyRoundingStepToRows rounds from base price so stepping down from 100 to 50 works', () => {
	// Example from operator screenshot: 950 * (711 / 655) = 1031.22 -> ↑100 = 1100.00 -> ↑50 = 1050.00 -> ↑10 = 1040.00
	let rows = buildCostReviewRows([
		sampleChange({
			product_id: 'yerba',
			current_cost: '655.00',
			new_cost: '711.00',
			current_price: '950.00',
			suggested_price: '1031.22'
		})
	]);

	rows = applyRoundingStepToRows(rows, 100);
	assert.equal(rows[0]?.priceInput, '1100.00');

	rows = applyRoundingStepToRows(rows, 50);
	assert.equal(rows[0]?.priceInput, '1050.00');

	rows = applyRoundingStepToRows(rows, 10);
	assert.equal(rows[0]?.priceInput, '1040.00');

	// Manual edit updates the rounding base for that row.
	const edited = rows[0];
	assert.ok(edited);
	rows = [{ ...edited, priceInput: '1234.00', roundingBasePrice: '1234.00' }];
	rows = applyRoundingStepToRows(rows, 100);
	assert.equal(rows[0]?.priceInput, '1300.00');
	rows = applyRoundingStepToRows(rows, 50);
	assert.equal(rows[0]?.priceInput, '1250.00');

	// Reset restores the original suggested price and base.
	rows = resetRowsToSuggested(rows);
	assert.equal(rows[0]?.priceInput, '1031.22');
	assert.equal(rows[0]?.roundingBasePrice, '1031.22');
});

test('supplierLastCost picks the selected supplier cost and ignores others', () => {
	const costs = [
		{ supplier_id: 'sup-a', current_cost: '1200.00' },
		{ supplier_id: 'sup-b', current_cost: '980.50' }
	];
	assert.equal(supplierLastCost(costs, 'sup-b'), '980.50');
	assert.equal(supplierLastCost(costs, 'sup-missing'), null);
	assert.equal(supplierLastCost(costs, null), null);
	assert.equal(supplierLastCost(costs, undefined), null);
	assert.equal(supplierLastCost([], 'sup-a'), null);
});

test('supplierLastCost normalizes decimals and rejects non-positive costs', () => {
	const costs = [
		{ supplier_id: 'sup-a', current_cost: '1200' },
		{ supplier_id: 'sup-b', current_cost: '0.00' },
		{ supplier_id: 'sup-c', current_cost: 'not-a-number' }
	];
	assert.equal(supplierLastCost(costs, 'sup-a'), '1200.00');
	assert.equal(supplierLastCost(costs, 'sup-b'), null);
	assert.equal(supplierLastCost(costs, 'sup-c'), null);
});
test('priceMarkupPercent computes markup over cost with exact two-decimal rounding', () => {
	assert.equal(priceMarkupPercent('500.00', '750.00'), '50.00');
	assert.equal(priceMarkupPercent('505.00', '800.00'), '58.42');
	assert.equal(priceMarkupPercent('500.00', '400.00'), '-20.00');
	assert.equal(priceMarkupPercent('505.00', '505.00'), '0.00');
	assert.equal(priceMarkupPercent('0.00', '750.00'), null);
	assert.equal(priceMarkupPercent(null, '750.00'), null);
	assert.equal(priceMarkupPercent('500.00', null), null);
	assert.equal(priceMarkupPercent('500.00', ''), null);
	assert.equal(priceMarkupPercent('500.00', 'not-a-price'), null);
});

test('rowMarkupPercent uses the current price when keeping it', () => {
	const [row] = buildCostReviewRows([
		sampleChange({
			current_cost: '500.00',
			new_cost: '505.00',
			current_price: '750.00',
			suggested_price: '800.00'
		})
	]);
	assert.ok(row);
	assert.equal(rowMarkupPercent(row), priceMarkupPercent('505.00', '800.00'));

	const kept = setKeepCurrentPrice([row], 'prod-1', true, null)[0];
	assert.ok(kept);
	assert.equal(kept.priceInput, '750.00');
	assert.equal(rowMarkupPercent(kept), priceMarkupPercent('505.00', '750.00'));
});

test('setKeepCurrentPrice restores the rounding base with the active step when unchecked', () => {
	const [row] = buildCostReviewRows([
		sampleChange({ current_price: '750.00', suggested_price: '1015.50' })
	]);
	assert.ok(row);
	const kept = setKeepCurrentPrice([row], 'prod-1', true, 100);
	assert.equal(kept[0]?.priceInput, '750.00');
	const restored = setKeepCurrentPrice(kept, 'prod-1', false, 100);
	assert.equal(restored[0]?.keepCurrentPrice, false);
	assert.equal(restored[0]?.priceInput, '1100.00');
});
