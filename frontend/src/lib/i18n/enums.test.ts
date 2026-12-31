import assert from 'node:assert/strict';
import { test } from 'node:test';

import { en, type MessagesKey } from './en.ts';
import { es } from './es.ts';
import { translate } from './core.ts';
import {
	CUSTOMER_ENTRY_LABEL,
	EXPENSE_DOCUMENT_TYPE_LABEL,
	EXPENSE_STATUS_LABEL,
	MOVEMENT_REASON_LABEL,
	OPERATIONAL_PAYMENT_KIND_LABEL,
	OPERATIONAL_PAYMENT_KIND_REDACTED_LABEL,
	PAY_FREQUENCY_LABEL,
	PAYROLL_LEDGER_ENTRY_LABEL,
	PAYROLL_SETTLEMENT_ITEM_KIND_LABEL,
	PAYROLL_SETTLEMENT_STATUS_LABEL,
	STOCK_ADJUSTMENT_DIRECTION_LABEL,
	STOCK_ADJUSTMENT_REASON_LABEL,
	STOCK_ADJUSTMENT_STATUS_LABEL,
	SUPPLIER_ENTRY_LABEL,
	WALLET_MOVEMENT_KIND_LABEL,
	WALLET_MOVEMENT_KIND_REDACTED_LABEL,
	labelKey,
	payFrequencyLabel,
	payrollLedgerEntryKindLabel,
	payrollSettlementItemKindLabel,
	payrollSettlementStatusLabel,
	walletMovementKindLabel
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

test('every movement reason and stock adjustment enum resolves in both locales', () => {
	const movementReasons = [
		'purchase',
		'sale',
		'return',
		'purchase_return',
		'credit_note_reversal',
		'purchase_return_reversal',
		'adjustment',
		'loss',
		'adjustment_out',
		'adjustment_reversal',
		'adjustment_out_reversal',
		'loss_reversal'
	] as const;
	for (const reason of movementReasons) {
		const key = labelKey(MOVEMENT_REASON_LABEL, reason);
		assert.ok(key, `expected a movement label for ${reason}`);
		assert.ok(translate(en, key).trim().length > 0, `${reason} missing in en`);
		assert.ok(translate(es, key).trim().length > 0, `${reason} missing in es`);
	}

	const maps = [
		[STOCK_ADJUSTMENT_REASON_LABEL, ['damage', 'expiration', 'loss', 'count_correction']],
		[STOCK_ADJUSTMENT_DIRECTION_LABEL, ['in', 'out']],
		[STOCK_ADJUSTMENT_STATUS_LABEL, ['active', 'reversed']]
	] as const;
	for (const [map, values] of maps) {
		for (const value of values) {
			const key = labelKey(map, value);
			assert.ok(key, `expected a stock adjustment label for ${value}`);
			assert.ok(translate(en, key).trim().length > 0, `${value} missing in en`);
			assert.ok(translate(es, key).trim().length > 0, `${value} missing in es`);
		}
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

test('payroll enums resolve labels in both locales through maps and helpers', () => {
	const rows: ReadonlyArray<readonly [Record<string, MessagesKey>, string, MessagesKey]> = [
		[PAY_FREQUENCY_LABEL, 'monthly', payFrequencyLabel('monthly')],
		[PAY_FREQUENCY_LABEL, 'biweekly', payFrequencyLabel('biweekly')],
		[PAY_FREQUENCY_LABEL, 'weekly', payFrequencyLabel('weekly')],
		[PAY_FREQUENCY_LABEL, 'daily', payFrequencyLabel('daily')],
		[PAYROLL_SETTLEMENT_STATUS_LABEL, 'pending', payrollSettlementStatusLabel('pending')],
		[PAYROLL_SETTLEMENT_STATUS_LABEL, 'partial', payrollSettlementStatusLabel('partial')],
		[PAYROLL_SETTLEMENT_STATUS_LABEL, 'paid', payrollSettlementStatusLabel('paid')],
		[PAYROLL_SETTLEMENT_STATUS_LABEL, 'voided', payrollSettlementStatusLabel('voided')],
		[
			PAYROLL_SETTLEMENT_ITEM_KIND_LABEL,
			'addition',
			payrollSettlementItemKindLabel('addition')
		],
		[
			PAYROLL_SETTLEMENT_ITEM_KIND_LABEL,
			'deduction',
			payrollSettlementItemKindLabel('deduction')
		]
	];
	for (const [map, value, key] of rows) {
		assert.equal(labelKey(map, value), key, `map and helper disagree for ${value}`);
		assert.ok(translate(en, key).trim().length > 0, `${value} missing in en`);
		assert.ok(translate(es, key).trim().length > 0, `${value} missing in es`);
	}

	for (const kind of ['charge', 'payment', 'reversal_leg'] as const) {
		const key = payrollLedgerEntryKindLabel(kind);
		assert.equal(key, labelKey(PAYROLL_LEDGER_ENTRY_LABEL, kind));
		assert.ok(key, `expected label key for ${kind}`);
		assert.ok(translate(en, key).trim().length > 0, `${kind} missing in en`);
		assert.ok(translate(es, key).trim().length > 0, `${kind} missing in es`);
	}
	assert.equal(payrollLedgerEntryKindLabel('unknown'), null);
});

test('employee payment payroll labels and redacted manager labels exist in both locales', () => {
	const employeeKey = labelKey(OPERATIONAL_PAYMENT_KIND_LABEL, 'employee_payment');
	assert.ok(employeeKey);
	assert.ok(translate(en, employeeKey).trim().length > 0);
	assert.ok(translate(es, employeeKey).trim().length > 0);

	const movementKey = walletMovementKindLabel('payroll_payment');
	assert.equal(movementKey, labelKey(WALLET_MOVEMENT_KIND_LABEL, 'payroll_payment'));
	assert.ok(movementKey);
	assert.ok(translate(en, movementKey).trim().length > 0);
	assert.ok(translate(es, movementKey).trim().length > 0);

	const redactedKeys = [
		labelKey(OPERATIONAL_PAYMENT_KIND_REDACTED_LABEL, 'employee_payment'),
		labelKey(WALLET_MOVEMENT_KIND_REDACTED_LABEL, 'payroll_payment')
	] as const;
	for (const key of redactedKeys) {
		assert.ok(key, 'expected redacted label key');
		assert.ok(translate(en, key).trim().length > 0);
		assert.ok(translate(es, key).trim().length > 0);
	}
});
