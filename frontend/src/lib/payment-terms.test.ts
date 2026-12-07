import assert from 'node:assert/strict';
import test from 'node:test';

import {
	MAX_PAYMENT_TERM_DAYS,
	parsePaymentTermDaysInput,
	resolvePaymentTermPatch
} from './payment-terms.ts';

test('parsePaymentTermDaysInput accepts blank as undefined and integers in 0..=3650', () => {
	assert.equal(parsePaymentTermDaysInput(''), undefined);
	assert.equal(parsePaymentTermDaysInput('   '), undefined);
	assert.equal(parsePaymentTermDaysInput('0'), 0);
	assert.equal(parsePaymentTermDaysInput(' 15 '), 15);
	assert.equal(parsePaymentTermDaysInput('30'), 30);
	assert.equal(parsePaymentTermDaysInput(String(MAX_PAYMENT_TERM_DAYS)), MAX_PAYMENT_TERM_DAYS);
});

test('parsePaymentTermDaysInput rejects negative, out-of-range, decimal, and non-digit inputs', () => {
	assert.equal(parsePaymentTermDaysInput('-1'), null);
	assert.equal(parsePaymentTermDaysInput(String(MAX_PAYMENT_TERM_DAYS + 1)), null);
	assert.equal(parsePaymentTermDaysInput('15.5'), null);
	assert.equal(parsePaymentTermDaysInput('+10'), null);
	assert.equal(parsePaymentTermDaysInput('30d'), null);
	assert.equal(parsePaymentTermDaysInput('1,000'), null);
});

test('resolvePaymentTermPatch preserves tri-state semantics including 0 days', () => {
	assert.equal(resolvePaymentTermPatch(30, null), 30);
	assert.equal(resolvePaymentTermPatch(0, 30), 0);
	assert.equal(resolvePaymentTermPatch(undefined, 30), null);
	assert.equal(resolvePaymentTermPatch(undefined, 0), null);
	assert.equal(resolvePaymentTermPatch(undefined, null), undefined);
	assert.equal(resolvePaymentTermPatch(undefined, undefined), undefined);
});
