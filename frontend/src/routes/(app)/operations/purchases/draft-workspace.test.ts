/**
 * Unit tests for resolving the purchases workspace draft. An explicit
 * `?draft=` link must never silently open the manual draft when the linked
 * purchase is missing, invalid, or no longer a draft; only the plain
 * workspace opens the manual draft.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { resolveWorkspaceDraft } from './draft-workspace.ts';

type FakeDraft = { id: string; status: string };

function deps(overrides: {
	getPurchase?: (id: string) => Promise<FakeDraft>;
	openManualDraft?: () => Promise<FakeDraft>;
	isNotFound?: (error: unknown) => boolean;
	isInvalidRequest?: (error: unknown) => boolean;
} = {}) {
	const calls = { get: [] as string[], openManual: 0 };
	return {
		calls,
		deps: {
			getPurchase: async (id: string) => {
				calls.get.push(id);
				return overrides.getPurchase ? overrides.getPurchase(id) : { id, status: 'draft' };
			},
			openManualDraft: async () => {
				calls.openManual += 1;
				return overrides.openManualDraft ? overrides.openManualDraft() : { id: 'manual', status: 'draft' };
			},
			isNotFound: overrides.isNotFound,
			isInvalidRequest: overrides.isInvalidRequest
		}
	};
}

test('plain workspace opens the manual draft', async () => {
	const { calls, deps: d } = deps();
	const result = await resolveWorkspaceDraft(null, d);
	assert.deepEqual(result, { draft: { id: 'manual', status: 'draft' }, unavailable: null });
	assert.deepEqual(calls, { get: [], openManual: 1 });

	const blank = deps();
	assert.deepEqual(await resolveWorkspaceDraft('   ', blank.deps), {
		draft: { id: 'manual', status: 'draft' },
		unavailable: null
	});
});

test('requested linked draft opens that purchase without touching the manual draft', async () => {
	const { calls, deps: d } = deps({
		getPurchase: async (id) => ({ id, status: 'draft' })
	});
	const result = await resolveWorkspaceDraft(' linked-1 ', d);
	assert.deepEqual(result, { draft: { id: 'linked-1', status: 'draft' }, unavailable: null });
	assert.deepEqual(calls, { get: ['linked-1'], openManual: 0 });
});

test('a linked purchase that is not a draft reports unavailable instead of substituting', async () => {
	const { calls, deps: d } = deps({
		getPurchase: async (id) => ({ id, status: 'completed' })
	});
	const result = await resolveWorkspaceDraft('linked-1', d);
	assert.deepEqual(result, {
		draft: null,
		unavailable: { requestedId: 'linked-1', reason: 'not_draft' }
	});
	assert.equal(calls.openManual, 0);
});

test('missing or invalid linked purchases report unavailable without opening the manual draft', async () => {
	const notFound = deps({
		getPurchase: async () => {
			throw new Error('not found');
		},
		isNotFound: (error) => error instanceof Error && error.message === 'not found'
	});
	assert.deepEqual(await resolveWorkspaceDraft('missing-1', notFound.deps), {
		draft: null,
		unavailable: { requestedId: 'missing-1', reason: 'not_found' }
	});
	assert.equal(notFound.calls.openManual, 0);

	const invalid = deps({
		getPurchase: async () => {
			throw new Error('bad uuid');
		},
		isInvalidRequest: (error) => error instanceof Error && error.message === 'bad uuid'
	});
	assert.deepEqual(await resolveWorkspaceDraft('bad-id', invalid.deps), {
		draft: null,
		unavailable: { requestedId: 'bad-id', reason: 'invalid' }
	});
	assert.equal(invalid.calls.openManual, 0);
});

test('unexpected linked purchase failures are still thrown', async () => {
	const failure = deps({
		getPurchase: async () => {
			throw new Error('database down');
		},
		isNotFound: () => false,
		isInvalidRequest: () => false
	});
	await assert.rejects(resolveWorkspaceDraft('linked-1', failure.deps), /database down/);
	assert.equal(failure.calls.openManual, 0);
});
