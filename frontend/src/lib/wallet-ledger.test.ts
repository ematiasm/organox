import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
	DISTRIBUTION_TONES,
	MOVEMENT_LIMIT,
	buildWalletLedger,
	computeWalletDistribution
} from './wallet-ledger.ts';

test('buildWalletLedger computes the running balance newest-first on a mixed ledger', () => {
	const ledger = buildWalletLedger('12280.00', [
		{ id: 'm1', signed_amount: '2500.00' },
		{ id: 'm2', signed_amount: '-1320.00' },
		{ id: 'm3', signed_amount: '4800.00' },
		{ id: 'm4', signed_amount: '500.00' },
		{ id: 'm5', signed_amount: '-2650.00' }
	]);

	assert.equal(ledger.truncated, false);
	assert.deepEqual(
		ledger.rows.map((row) => row.movement.id),
		['m1', 'm2', 'm3', 'm4', 'm5']
	);
	assert.deepEqual(
		ledger.rows.map((row) => row.runningBalance),
		['12280.00', '9780.00', '11100.00', '6300.00', '5800.00']
	);
});

test('buildWalletLedger keeps a negative wallet balance and negative movements exact', () => {
	const ledger = buildWalletLedger('-150.75', [
		{ id: 'm1', signed_amount: '-200.00' },
		{ id: 'm2', signed_amount: '49.25' }
	]);

	assert.deepEqual(
		ledger.rows.map((row) => row.runningBalance),
		['-150.75', '49.25']
	);
});

test('buildWalletLedger returns no rows for an empty ledger', () => {
	const ledger = buildWalletLedger('0.00', []);
	assert.deepEqual(ledger.rows, []);
	assert.equal(ledger.truncated, false);
});

test('buildWalletLedger discloses truncation when a full page comes back', () => {
	const fullPage = Array.from({ length: MOVEMENT_LIMIT }, (_, index) => ({
		id: `m${index}`,
		signed_amount: '1.00'
	}));
	assert.equal(buildWalletLedger('50.00', fullPage).truncated, true);
	assert.equal(buildWalletLedger('50.00', fullPage.slice(1)).truncated, false);
	assert.equal(MOVEMENT_LIMIT, 50);
});

test('buildWalletLedger caps rows at the limit and flags the page as truncated', () => {
	const movements = Array.from({ length: MOVEMENT_LIMIT + 3 }, (_, index) => ({
		id: `m${index}`,
		signed_amount: '1.00'
	}));
	const ledger = buildWalletLedger('100.00', movements, MOVEMENT_LIMIT);

	assert.equal(ledger.rows.length, MOVEMENT_LIMIT);
	assert.equal(ledger.truncated, true);
	assert.equal(ledger.rows[0]?.runningBalance, '100.00');
	assert.equal(ledger.rows[MOVEMENT_LIMIT - 1]?.runningBalance, '51.00');
});

test('computeWalletDistribution rounds shares to whole percentages summing to 100', () => {
	const distribution = computeWalletDistribution([
		{ id: 'cash', name: 'Cash', balance: '12280.00' },
		{ id: 'mp', name: 'Mercado Pago', balance: '84500.50' },
		{ id: 'bank', name: 'Bank', balance: '312400.00' }
	]);

	assert.equal(distribution.total, '409180.50');
	assert.deepEqual(
		distribution.slices.map((slice) => [slice.id, slice.roundedPercent, slice.tone]),
		[
			['cash', 3, 'bg-primary'],
			['mp', 21, 'bg-brand'],
			['bank', 76, 'bg-warn']
		]
	);
	assert.equal(
		distribution.slices.reduce((sum, slice) => sum + slice.roundedPercent, 0),
		100
	);

	const thirds = computeWalletDistribution([
		{ id: 'a', name: 'A', balance: '100.00' },
		{ id: 'b', name: 'B', balance: '100.00' },
		{ id: 'c', name: 'C', balance: '100.00' }
	]);
	assert.equal(
		thirds.slices.reduce((sum, slice) => sum + slice.roundedPercent, 0),
		100
	);
});

test('computeWalletDistribution cycles token tones after the third wallet', () => {
	const distribution = computeWalletDistribution(
		['a', 'b', 'c', 'd', 'e'].map((id, index) => ({
			id,
			name: id,
			balance: `${index + 1}.00`
		}))
	);
	assert.deepEqual(
		distribution.slices.map((slice) => slice.tone),
		[
			DISTRIBUTION_TONES[0],
			DISTRIBUTION_TONES[1],
			DISTRIBUTION_TONES[2],
			DISTRIBUTION_TONES[3],
			DISTRIBUTION_TONES[0]
		]
	);
});

test('computeWalletDistribution returns no slices when the active total is zero', () => {
	const empty = computeWalletDistribution([]);
	assert.equal(empty.total, '0.00');
	assert.equal(empty.positiveTotal, '0.00');
	assert.deepEqual(empty.slices, []);

	const zero = computeWalletDistribution([
		{ id: 'a', name: 'A', balance: '0.00' },
		{ id: 'b', name: 'B', balance: '0.00' }
	]);
	assert.equal(zero.total, '0.00');
	assert.equal(zero.positiveTotal, '0.00');
	assert.deepEqual(zero.slices, []);
});

test('computeWalletDistribution reports the net total and the positive denominator', () => {
	const distribution = computeWalletDistribution([
		{ id: 'bank', name: 'Bank', balance: '200.00' },
		{ id: 'cash', name: 'Cash', balance: '100.00' },
		{ id: 'overdraft', name: 'Overdraft', balance: '-50.00' }
	]);

	assert.equal(distribution.total, '250.00');
	assert.equal(distribution.positiveTotal, '300.00');
	assert.deepEqual(
		distribution.slices.map((slice) => [slice.id, slice.roundedPercent]),
		[
			['bank', 67],
			['cash', 33]
		]
	);
});
