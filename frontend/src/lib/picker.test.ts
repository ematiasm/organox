/**
 * Unit tests for the picker logic shared by the party and product searchers.
 *
 * The rules pinned here are the ones a rendered component cannot promise on its
 * own: an answer that no longer matches the term on screen is never shown, the
 * highlight walks the rows and wraps, and a row carries the document or SKU the
 * operator recognises, never a half-empty line.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
	currentRows,
	moveHighlight,
	partyPickerRows,
	productPickerRows,
	PICKER_DEBOUNCE_MS,
	PICKER_LIMIT
} from './picker.ts';

test('currentRows shows the answer that matches the term on screen', () => {
	const rows = partyPickerRows([{ id: 'c1', name: 'Ana', tax_id: '30-1' }]);
	const answer = { term: 'an', rows };

	assert.deepEqual(currentRows('an', answer), rows);
	// The box may hold untrimmed text; the term is compared trimmed.
	assert.deepEqual(currentRows('  an  ', answer), rows);
});

test('currentRows hides an answer for a superseded term', () => {
	const rows = partyPickerRows([{ id: 'c1', name: 'Ana', tax_id: null }]);

	assert.deepEqual(currentRows('ana', { term: 'an', rows }), []);
	assert.deepEqual(currentRows('ana', null), []);
});

test('currentRows shows the first page an empty box asked for', () => {
	const rows = partyPickerRows([{ id: 'c1', name: 'Ana', tax_id: null }]);

	assert.deepEqual(currentRows('', { term: '', rows }), rows);
	// A term still waiting for its own answer shows nothing stale in between.
	assert.deepEqual(currentRows('an', { term: '', rows }), []);
});

test('partyPickerRows carries the name and the document as its detail', () => {
	assert.deepEqual(
		partyPickerRows([
			{ id: 'c1', name: 'Ana Pérez', tax_id: '30-123' },
			{ id: 'c2', name: 'Sin Documento', tax_id: null }
		]),
		[
			{ id: 'c1', label: 'Ana Pérez', detail: '30-123', stock: null },
			{ id: 'c2', label: 'Sin Documento', detail: null, stock: null }
		]
	);
});

test('productPickerRows carries the SKU as its detail and the raw stock', () => {
	assert.deepEqual(
		productPickerRows([
			{ id: 'p1', name: 'Yerba 1kg', sku: 'YER-1', stock: '12.000' },
			{ id: 'p2', name: 'Flete', sku: null, stock: null }
		]),
		[
			{ id: 'p1', label: 'Yerba 1kg', detail: 'YER-1', stock: '12.000' },
			{ id: 'p2', label: 'Flete', detail: null, stock: null }
		]
	);
});

test('moveHighlight starts at the first or the last row and wraps', () => {
	assert.equal(moveHighlight(-1, 1, 3), 0);
	assert.equal(moveHighlight(-1, -1, 3), 2);
	assert.equal(moveHighlight(0, 1, 3), 1);
	assert.equal(moveHighlight(2, 1, 3), 0);
	assert.equal(moveHighlight(0, -1, 3), 2);
});

test('moveHighlight has nowhere to go in an empty list', () => {
	assert.equal(moveHighlight(-1, 1, 0), -1);
	assert.equal(moveHighlight(0, -1, 0), -1);
});

test('both pickers search at the pace the catalog box always used', () => {
	assert.equal(PICKER_DEBOUNCE_MS, 250);
	assert.equal(PICKER_LIMIT, 20);
});
