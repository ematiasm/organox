/**
 * Unit tests for the group-sync confirmation rule (odd/tasks/product-groups.md,
 * T6, S15/S23; odd/tasks/product-group-shared-category.md, T2, S5/S7).
 *
 * The catalog drawer must warn before it rewrites a sibling variant's cost or
 * category. The rule is four conditions per policy, so it lives in
 * `product-groups.ts` and the drawer only renders the answer: a value that
 * actually changes, in a group that shares that value, with at least one
 * sibling, and without consent already given.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { groupSyncConfirmation, type GroupSyncCheck } from './product-groups.ts';

/** A cost save that would rewrite the group: every condition satisfied. */
const CHECK: GroupSyncCheck = {
	shareCost: true,
	sharePrice: false,
	shareCategory: false,
	siblingCount: 2,
	storedCost: '12.50',
	nextCost: '14.00',
	storedPrice: '20.00',
	nextPrice: undefined,
	storedCategory: null,
	nextCategory: undefined,
	staysInGroup: true,
	confirmed: false
};

/** The same save stated as a category edit instead of a cost one. */
const CATEGORY_CHECK: GroupSyncCheck = {
	...CHECK,
	shareCost: false,
	shareCategory: true,
	nextCost: undefined,
	storedCategory: 'category-a',
	nextCategory: 'category-b'
};

/** A price save that would rewrite the group. */
const PRICE_CHECK: GroupSyncCheck = {
	...CHECK,
	shareCost: false,
	sharePrice: true,
	nextCost: undefined,
	storedPrice: '20.00',
	nextPrice: '25.00'
};

test('a changed cost in a shared-cost group asks once, naming the sibling count', () => {
	assert.deepEqual(groupSyncConfirmation(CHECK), { policies: ['cost'], siblings: 2 });
	assert.deepEqual(groupSyncConfirmation({ ...CHECK, siblingCount: 1 }), {
		policies: ['cost'],
		siblings: 1
	});
});

test('the same cost written differently is not a change', () => {
	assert.equal(groupSyncConfirmation({ ...CHECK, nextCost: '12.5' }), null);
	assert.equal(groupSyncConfirmation({ ...CHECK, nextCost: '12.500' }), null);
});

test('a first cost on a variant with none is a change', () => {
	assert.deepEqual(groupSyncConfirmation({ ...CHECK, storedCost: null }), {
		policies: ['cost'],
		siblings: 2
	});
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

test('a changed category in a shared-category group asks once, naming the sibling count', () => {
	assert.deepEqual(groupSyncConfirmation(CATEGORY_CHECK), { policies: ['category'], siblings: 2 });
	assert.deepEqual(groupSyncConfirmation({ ...CATEGORY_CHECK, siblingCount: 1 }), {
		policies: ['category'],
		siblings: 1
	});
});

test('the same category is not a change', () => {
	assert.equal(
		groupSyncConfirmation({ ...CATEGORY_CHECK, nextCategory: CATEGORY_CHECK.storedCategory }),
		null
	);
});

test('clearing the category of a variant with one is a change', () => {
	assert.deepEqual(groupSyncConfirmation({ ...CATEGORY_CHECK, nextCategory: null }), {
		policies: ['category'],
		siblings: 2
	});
});

test('a first category on a variant with none is a change', () => {
	assert.deepEqual(groupSyncConfirmation({ ...CATEGORY_CHECK, storedCategory: null }), {
		policies: ['category'],
		siblings: 2
	});
});

test('an edit that does not name a category never asks', () => {
	assert.equal(groupSyncConfirmation({ ...CATEGORY_CHECK, nextCategory: undefined }), null);
});

test('a group that does not share the category never asks', () => {
	assert.equal(groupSyncConfirmation({ ...CATEGORY_CHECK, shareCategory: false }), null);
});

test('a category edit with no sibling or an unknown count never asks', () => {
	assert.equal(groupSyncConfirmation({ ...CATEGORY_CHECK, siblingCount: 0 }), null);
	assert.equal(groupSyncConfirmation({ ...CATEGORY_CHECK, siblingCount: null }), null);
});

test('a save that moves the product out of the group never asks for its category', () => {
	assert.equal(groupSyncConfirmation({ ...CATEGORY_CHECK, staysInGroup: false }), null);
});

/** A save that names a new cost and a new category in a group that shares both. */
const BOTH_CHECK: GroupSyncCheck = {
	...CHECK,
	shareCategory: true,
	storedCategory: 'category-a',
	nextCategory: 'category-b'
};

test('one save that changes both values names both policies, cost first, under one consent', () => {
	// `{ ...CHECK, shareCategory: true }` carries `nextCategory: undefined`, so that
	// fixture never changed the category: the only policy it could report was the
	// cost, and the test passed whatever the priority was. BOTH_CHECK changes both.
	assert.deepEqual(groupSyncConfirmation(BOTH_CHECK), {
		policies: ['cost', 'category'],
		siblings: 2
	});
});

test('one consent covers both policies of the same save', () => {
	// The server has one `confirm_group_sync` flag, so a single consent authorizes
	// every propagation of that save and a second prompt would be a second consent.
	assert.equal(groupSyncConfirmation({ ...BOTH_CHECK, confirmed: true }), null);
});

test('a changed price in a shared-price group asks once, naming the sibling count', () => {
	assert.deepEqual(groupSyncConfirmation(PRICE_CHECK), { policies: ['price'], siblings: 2 });
	assert.deepEqual(groupSyncConfirmation({ ...PRICE_CHECK, siblingCount: 1 }), {
		policies: ['price'],
		siblings: 1
	});
});

test('the same price written differently is not a change', () => {
	assert.equal(groupSyncConfirmation({ ...PRICE_CHECK, nextPrice: '20' }), null);
	assert.equal(groupSyncConfirmation({ ...PRICE_CHECK, nextPrice: '20.000' }), null);
});

test('a first price on a variant with none is a change', () => {
	assert.deepEqual(groupSyncConfirmation({ ...PRICE_CHECK, storedPrice: null }), {
		policies: ['price'],
		siblings: 2
	});
});

test('an edit that does not name a price never asks', () => {
	assert.equal(groupSyncConfirmation({ ...PRICE_CHECK, nextPrice: undefined }), null);
});

test('a group that does not share the price never asks', () => {
	assert.equal(groupSyncConfirmation({ ...PRICE_CHECK, sharePrice: false }), null);
});

test('a price edit with no sibling or an unknown count never asks', () => {
	assert.equal(groupSyncConfirmation({ ...PRICE_CHECK, siblingCount: 0 }), null);
	assert.equal(groupSyncConfirmation({ ...PRICE_CHECK, siblingCount: null }), null);
});

test('a save that moves the product out of the group never asks for its price', () => {
	assert.equal(groupSyncConfirmation({ ...PRICE_CHECK, staysInGroup: false }), null);
});

test('one save that changes cost and price names both policies, cost before price', () => {
	const check: GroupSyncCheck = {
		...PRICE_CHECK,
		shareCost: true,
		nextCost: '14.00'
	};
	assert.deepEqual(groupSyncConfirmation(check), {
		policies: ['cost', 'price'],
		siblings: 2
	});
});

test('one save that changes price and category names both policies, price before category', () => {
	const check: GroupSyncCheck = {
		...PRICE_CHECK,
		shareCategory: true,
		storedCategory: 'category-a',
		nextCategory: 'category-b'
	};
	assert.deepEqual(groupSyncConfirmation(check), {
		policies: ['price', 'category'],
		siblings: 2
	});
});

test('one save that changes all three policies orders cost, price, then category', () => {
	const all: GroupSyncCheck = {
		...BOTH_CHECK,
		sharePrice: true,
		storedPrice: '20.00',
		nextPrice: '25.00'
	};
	assert.deepEqual(groupSyncConfirmation(all), {
		policies: ['cost', 'price', 'category'],
		siblings: 2
	});
	// One consent covers every changing policy of the same save.
	assert.equal(groupSyncConfirmation({ ...all, confirmed: true }), null);
});
