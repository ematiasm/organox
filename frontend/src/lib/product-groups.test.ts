/**
 * Unit tests for the shared-cost confirmation rule (odd/tasks/product-groups.md,
 * T6, S15/S23).
 *
 * The catalog drawer must warn before it rewrites a sibling variant's cost. The
 * rule is four conditions, so it lives in `product-groups.ts` and the drawer
 * only renders the answer: a cost that actually changes, in a group that shares
 * one cost, with at least one sibling, and without consent already given.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { groupSyncConfirmation, type GroupSyncCheck } from './product-groups.ts';

/** A save that would rewrite the group: every condition satisfied. */
const CHECK: GroupSyncCheck = {
	shareCost: true,
	siblingCount: 2,
	storedCost: '12.50',
	nextCost: '14.00',
	staysInGroup: true,
	confirmed: false
};

test('a changed cost in a shared-cost group asks once, naming the sibling count', () => {
	assert.equal(groupSyncConfirmation(CHECK), 2);
	assert.equal(groupSyncConfirmation({ ...CHECK, siblingCount: 1 }), 1);
});

test('the same cost written differently is not a change', () => {
	assert.equal(groupSyncConfirmation({ ...CHECK, nextCost: '12.5' }), null);
	assert.equal(groupSyncConfirmation({ ...CHECK, nextCost: '12.500' }), null);
});

test('a first cost on a variant with none is a change', () => {
	assert.equal(groupSyncConfirmation({ ...CHECK, storedCost: null }), 2);
});

test('an edit that does not name a cost never asks', () => {
	assert.equal(groupSyncConfirmation({ ...CHECK, nextCost: undefined }), null);
});

test('a group that does not share the cost never asks', () => {
	assert.equal(groupSyncConfirmation({ ...CHECK, shareCost: false }), null);
});

test('a group with no sibling never asks', () => {
	assert.equal(groupSyncConfirmation({ ...CHECK, siblingCount: 0 }), null);
});

test('an unknown sibling count never asks: the server guard answers instead', () => {
	assert.equal(groupSyncConfirmation({ ...CHECK, siblingCount: null }), null);
});

test('a save that moves the product out of the group never asks', () => {
	assert.equal(groupSyncConfirmation({ ...CHECK, staysInGroup: false }), null);
});

test('consent already given never asks again', () => {
	assert.equal(groupSyncConfirmation({ ...CHECK, confirmed: true }), null);
});
