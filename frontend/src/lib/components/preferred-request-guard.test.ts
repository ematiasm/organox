/**
 * Unit tests for the per-entity request guard around preferred-supplier
 * toggles. The guard keeps one toggle in flight per product or supplier while
 * advertising the pending row to a reopened drawer, and only lets the owning
 * request finish or clear that state.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { PreferredRequestGuard } from './preferred-request-guard.ts';

test('blocks overlapping preferred toggles on the same entity only', () => {
	const guard = new PreferredRequestGuard();
	const first = guard.begin('product-1', 'supplier-a');
	assert.ok(first);
	assert.equal(guard.pendingRowId('product-1'), 'supplier-a');
	assert.equal(guard.begin('product-1', 'supplier-b'), null);

	const other = guard.begin('product-2', 'supplier-a');
	assert.ok(other);
	assert.equal(guard.pendingRowId('product-2'), 'supplier-a');
	assert.equal(guard.isCurrent(first), true);
	assert.equal(guard.isCurrent(other), true);
});

test('a stale request cannot clear or finish a newer request', () => {
	const guard = new PreferredRequestGuard();
	const first = guard.begin('product-1', 'supplier-a');
	assert.ok(first);
	assert.equal(guard.finish(first), true);
	assert.equal(guard.pendingRowId('product-1'), null);
	assert.equal(guard.isCurrent(first), false);

	const second = guard.begin('product-1', 'supplier-b');
	assert.ok(second);
	assert.equal(guard.finish(first), false);
	assert.equal(guard.isCurrent(second), true);
	assert.equal(guard.pendingRowId('product-1'), 'supplier-b');
	assert.equal(guard.finish(second), true);
	assert.equal(guard.pendingRowId('product-1'), null);
});
