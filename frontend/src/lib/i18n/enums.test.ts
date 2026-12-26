import assert from 'node:assert/strict';
import { test } from 'node:test';

import { en } from './en.ts';
import { es } from './es.ts';
import { translate } from './core.ts';
import {
	CUSTOMER_ENTRY_LABEL,
	EXPENSE_DOCUMENT_TYPE_LABEL,
	EXPENSE_STATUS_LABEL,
	MOVEMENT_REASON_LABEL,
	SUPPLIER_ENTRY_LABEL,
	labelKey
} from './enums.ts';

test('reversal movement reasons and statement entry kinds resolve labels in both locales', () => {
	const keys = [
		labelKey(MOVEMENT_REASON_LABEL, 'credit_note_reversal'),
		labelKey(MOVEMENT_REASON_LABEL, 'purchase_return_reversal'),
		labelKey(CUSTOMER_ENTRY_LABEL, 'reversal'),
		labelKey(SUPPLIER_ENTRY_LABEL, 'reversal')
	] as const;
	for (const key of keys) {
		assert.ok(key, 'expected label key');
		assert.ok(translate(en, key).trim().length > 0, `${key} missing in en`);
		assert.ok(translate(es, key).trim().length > 0, `${key} missing in es`);
	}
});

test('expense status and document type maps resolve labels in both locales', () => {
	const maps = [
		[EXPENSE_STATUS_LABEL, ['pending', 'partial', 'paid', 'voided']],
		[
			EXPENSE_DOCUMENT_TYPE_LABEL,
			['invoice', 'receipt', 'ticket', 'tax_bill', 'other']
		]
	] as const;
	for (const [map, values] of maps) {
		for (const value of values) {
			const key = labelKey(map, value);
			assert.ok(key, `expected label key for ${value}`);
			assert.ok(translate(en, key).trim().length > 0, `${value} missing in en`);
			assert.ok(translate(es, key).trim().length > 0, `${value} missing in es`);
		}
	}
});
