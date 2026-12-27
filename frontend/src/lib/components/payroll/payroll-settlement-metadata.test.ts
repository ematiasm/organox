/**
 * Unit tests for the settlement detail metadata PATCH builder.
 * Due date and note are tri-state: omitted leaves the stored value, explicit
 * null clears it, and a value normalizes before reaching the API.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { MAX_PAYROLL_NOTE_LENGTH } from '../../payroll.ts';
import { buildPayrollSettlementMetadataPatch } from './payroll-settlement-metadata.ts';

const BASE_INITIAL = {
	settlement_date: '2026-03-01',
	due_date: '2026-03-15' as string | null,
	note: 'March payroll' as string | null
};

test('buildPayrollSettlementMetadataPatch returns null when nothing changed', () => {
	assert.deepEqual(
		buildPayrollSettlementMetadataPatch(BASE_INITIAL, {
			due_date: '2026-03-15',
			note: '  March payroll  '
		}),
		{ ok: true, patch: null }
	);
	assert.deepEqual(
		buildPayrollSettlementMetadataPatch(
			{ settlement_date: '2026-03-01', due_date: null, note: null },
			{ due_date: '', note: '   ' }
		),
		{ ok: true, patch: null }
	);
});

test('buildPayrollSettlementMetadataPatch builds a minimal clearable patch', () => {
	assert.deepEqual(
		buildPayrollSettlementMetadataPatch(BASE_INITIAL, {
			due_date: '2026-03-20',
			note: 'Updated note'
		}),
		{ ok: true, patch: { due_date: '2026-03-20', note: 'Updated note' } }
	);
	assert.deepEqual(
		buildPayrollSettlementMetadataPatch(BASE_INITIAL, {
			due_date: '',
			note: ''
		}),
		{ ok: true, patch: { due_date: null, note: null } }
	);
	assert.deepEqual(
		buildPayrollSettlementMetadataPatch(BASE_INITIAL, {
			due_date: '2026-03-15',
			note: null
		}),
		{ ok: true, patch: { note: null } }
	);
	assert.deepEqual(
		buildPayrollSettlementMetadataPatch(BASE_INITIAL, {
			due_date: undefined,
			note: undefined
		}),
		{ ok: true, patch: null }
	);
});

test('buildPayrollSettlementMetadataPatch rejects invalid dates and long notes', () => {
	assert.deepEqual(
		buildPayrollSettlementMetadataPatch(BASE_INITIAL, {
			due_date: '03/15/2026',
			note: 'March payroll'
		}),
		{ ok: false, error: 'due_date_invalid' }
	);
	assert.deepEqual(
		buildPayrollSettlementMetadataPatch(BASE_INITIAL, {
			due_date: '2026-04-31',
			note: 'March payroll'
		}),
		{ ok: false, error: 'due_date_invalid' }
	);
	assert.deepEqual(
		buildPayrollSettlementMetadataPatch(BASE_INITIAL, {
			due_date: '2026-13-01',
			note: 'March payroll'
		}),
		{ ok: false, error: 'due_date_invalid' }
	);
	assert.deepEqual(
		buildPayrollSettlementMetadataPatch(BASE_INITIAL, {
			due_date: '2026-02-28',
			note: 'March payroll'
		}),
		{ ok: false, error: 'due_before_settlement' }
	);
	assert.deepEqual(
		buildPayrollSettlementMetadataPatch(BASE_INITIAL, {
			due_date: '2026-03-15',
			note: 'x'.repeat(MAX_PAYROLL_NOTE_LENGTH + 1)
		}),
		{ ok: false, error: 'note_too_long' }
	);
});
