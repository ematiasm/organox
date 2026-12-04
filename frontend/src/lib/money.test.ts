/**
 * Unit tests for the money and percentage helpers. The parser now accepts a
 * comma decimal, so the cases that matter are the ones it must still reject:
 * a thousands separator, a third decimal in a money field, and anything that is
 * not a number. The canonical formatters are pinned because input values are
 * exchanged with the API and must not follow the locale.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
	formatCents,
	formatPercent,
	normalizeDecimalInput,
	parseCents,
	parsePercent
} from './money.ts';

test('parseCents accepts a dot or a comma decimal separator', () => {
	assert.equal(parseCents('12.50'), 1250n);
	assert.equal(parseCents('12,50'), 1250n);
	assert.equal(parseCents('12'), 1200n);
	assert.equal(parseCents('12.5'), 1250n);
	assert.equal(parseCents('12,5'), 1250n);
	assert.equal(parseCents('-12,50'), -1250n);
	assert.equal(parseCents('  12,50  '), 1250n);
	assert.equal(parseCents('0'), 0n);
	assert.equal(parseCents('0.00'), 0n);
	assert.equal(parseCents('-0.50'), -50n);
});

test('parseCents rejects thousands separators and anything but two decimals', () => {
	assert.equal(parseCents('1.500'), null, 'three decimals after a dot is not 1500');
	assert.equal(parseCents('1,500'), null);
	assert.equal(parseCents('1.500,50'), null);
	assert.equal(parseCents('1,500.50'), null);
	assert.equal(parseCents('12.505'), null);
	assert.equal(parseCents('1.2.3'), null);
	assert.equal(parseCents(''), null);
	assert.equal(parseCents('   '), null);
	assert.equal(parseCents('abc'), null);
	assert.equal(parseCents(',50'), null);
	assert.equal(parseCents('-'), null);
});

test('parsePercent reads a comma decimal and keeps hundredths', () => {
	assert.equal(parsePercent('35.5'), 3550);
	assert.equal(parsePercent('35,5'), 3550);
	assert.equal(parsePercent('35,50'), 3550);
	assert.equal(parsePercent('-2,25'), -225);
	assert.equal(parsePercent('0'), 0);
	assert.equal(parsePercent('1.500'), null);
	assert.equal(parsePercent(''), null);
});

test('normalizeDecimalInput returns the canonical wire form or nothing', () => {
	assert.equal(normalizeDecimalInput('12,50'), '12.50');
	assert.equal(normalizeDecimalInput('12.50'), '12.50');
	assert.equal(normalizeDecimalInput(' 12,5 '), '12.5');
	assert.equal(normalizeDecimalInput('-0,5'), '-0.5');
	assert.equal(normalizeDecimalInput('12'), '12');
	assert.equal(normalizeDecimalInput('1.500'), null);
	assert.equal(normalizeDecimalInput('1,500.50'), null);
	assert.equal(normalizeDecimalInput('12,505'), null);
	assert.equal(normalizeDecimalInput(''), null);
});

test('normalizeDecimalInput allows three decimals where quantities need them', () => {
	assert.equal(normalizeDecimalInput('1,500', 3), '1.500');
	assert.equal(normalizeDecimalInput('0,125', 3), '0.125');
	assert.equal(normalizeDecimalInput('1,2345', 3), null);
	assert.equal(normalizeDecimalInput('1,500,50', 3), null);
});

test('the canonical wire formatters stay locale-independent', () => {
	// Spec S6: input values are data, so they never gain grouping or a comma.
	assert.equal(formatCents(1250n), '12.50');
	assert.equal(formatCents(150050n), '1500.50');
	assert.equal(formatCents(-50n), '-0.50');
	assert.equal(formatCents(0n), '0.00');
	assert.equal(formatPercent(3550), '35.50');
	assert.equal(formatPercent(-225), '-2.25');
	assert.equal(formatPercent(0), '0.00');
});
