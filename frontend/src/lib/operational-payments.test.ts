import assert from 'node:assert/strict';
import { test } from 'node:test';

import { formatDocNumber } from './i18n/core.ts';
import {
	OPERATIONAL_PAYMENT_KINDS,
	PAYMENT_DIRECTIONS,
	REVERSAL_REASON_MAX_LENGTH,
	buildOperationalPaymentsQuery,
	buildTenderPayload,
	counterpartyFromPayment,
	customerStatementDocKind,
	canReverseOperationalPayment,
	isReversibleOperationalPaymentKind,
	linkedDocumentFromPayment,
	normalizeReversalReason,
	optionalTrimmed,
	parseOperationalPaymentKind,
	parsePaymentDirection,
	supplierStatementDocKind
} from './operational-payments.ts';

test('optionalTrimmed trims text and drops blank values', () => {
	assert.equal(optionalTrimmed(undefined), undefined);
	assert.equal(optionalTrimmed(null), undefined);
	assert.equal(optionalTrimmed(''), undefined);
	assert.equal(optionalTrimmed('   \t\n '), undefined);
	assert.equal(optionalTrimmed('  TRX-123  '), 'TRX-123');
});

test('buildTenderPayload omits blank reference_number and note', () => {
	assert.deepEqual(
		buildTenderPayload({
			payment_method_id: 'pm-1',
			amount: '150.00',
			reference_number: '   ',
			note: ''
		}),
		{
			payment_method_id: 'pm-1',
			amount: '150.00'
		}
	);

	assert.deepEqual(
		buildTenderPayload({
			payment_method_id: 'pm-1',
			amount: '150.00',
			reference_number: '  BATCH-42 ',
			note: '  Visa terminal 2 '
		}),
		{
			payment_method_id: 'pm-1',
			amount: '150.00',
			reference_number: 'BATCH-42',
			note: 'Visa terminal 2'
		}
	);
});

test('parseOperationalPaymentKind and parsePaymentDirection accept valid values and ignore invalid ones', () => {
	for (const kind of OPERATIONAL_PAYMENT_KINDS) {
		assert.equal(parseOperationalPaymentKind(kind), kind);
	}
	assert.equal(parseOperationalPaymentKind('unknown_kind'), undefined);
	assert.equal(parseOperationalPaymentKind(''), undefined);
	assert.equal(parseOperationalPaymentKind(null), undefined);

	for (const dir of PAYMENT_DIRECTIONS) {
		assert.equal(parsePaymentDirection(dir), dir);
	}
	assert.equal(parsePaymentDirection('sideways'), undefined);
	assert.equal(parsePaymentDirection(undefined), undefined);
});

test('buildOperationalPaymentsQuery omits empty filters and page 1', () => {
	assert.equal(buildOperationalPaymentsQuery({}), '');
	assert.equal(
		buildOperationalPaymentsQuery({ kind: 'invalid', direction: 'nope', walletId: '  ', q: ' ', page: 1 }),
		''
	);
	assert.equal(
		buildOperationalPaymentsQuery({
			kind: 'sale_payment',
			direction: 'inflow',
			walletId: 'w-1',
			q: '  PAY-7 ',
			page: 3
		}),
		'?kind=sale_payment&direction=inflow&wallet_id=w-1&q=PAY-7&page=3'
	);
});

test('linkedDocumentFromPayment resolves each linked operational document and formats localized numbers', () => {
	const saleDoc = linkedDocumentFromPayment({ sale_doc_number: 12 });
	assert.deepEqual(saleDoc, { kind: 'sale', docNumber: 12 });
	assert.equal(formatDocNumber(saleDoc.kind, saleDoc.docNumber, 'en'), 'S-12');
	assert.equal(formatDocNumber(saleDoc.kind, saleDoc.docNumber, 'es'), 'V-12');

	const purchaseDoc = linkedDocumentFromPayment({ purchase_doc_number: 5 });
	assert.deepEqual(purchaseDoc, { kind: 'purchase', docNumber: 5 });
	assert.equal(formatDocNumber(purchaseDoc.kind, purchaseDoc.docNumber, 'en'), 'P-5');
	assert.equal(formatDocNumber(purchaseDoc.kind, purchaseDoc.docNumber, 'es'), 'C-5');

	const cnDoc = linkedDocumentFromPayment({ credit_note_doc_number: 9 });
	assert.deepEqual(cnDoc, { kind: 'credit_note', docNumber: 9 });
	assert.equal(formatDocNumber(cnDoc.kind, cnDoc.docNumber, 'en'), 'CN-9');
	assert.equal(formatDocNumber(cnDoc.kind, cnDoc.docNumber, 'es'), 'NC-9');

	const prDoc = linkedDocumentFromPayment({ purchase_return_doc_number: 4 });
	assert.deepEqual(prDoc, { kind: 'purchase_return', docNumber: 4 });
	assert.equal(formatDocNumber(prDoc.kind, prDoc.docNumber, 'en'), 'PR-4');
	assert.equal(formatDocNumber(prDoc.kind, prDoc.docNumber, 'es'), 'DP-4');

	assert.equal(linkedDocumentFromPayment({}), null);
});

test('linkedDocumentFromPayment resolves expense documents with the EXP prefix', () => {
	const expenseDoc = linkedDocumentFromPayment({ expense_doc_number: 7 });
	assert.deepEqual(expenseDoc, { kind: 'expense', docNumber: 7 });
	assert.equal(formatDocNumber(expenseDoc.kind, expenseDoc.docNumber, 'en'), 'EXP-000007');
	assert.equal(formatDocNumber(expenseDoc.kind, expenseDoc.docNumber, 'es'), 'EXP-000007');
	assert.equal(linkedDocumentFromPayment({ expense_doc_number: 0 }), null);
	assert.equal(linkedDocumentFromPayment({ expense_doc_number: null }), null);
	assert.equal(linkedDocumentFromPayment({ expense_doc_number: -1 }), null);
	assert.deepEqual(
		linkedDocumentFromPayment({ sale_doc_number: 12, expense_doc_number: 7 }),
		{ kind: 'sale', docNumber: 12 }
	);
});

test('linkedDocumentFromPayment applies document precedence across the full chain', () => {
	assert.deepEqual(
		linkedDocumentFromPayment({
			sale_doc_number: 12,
			purchase_doc_number: 3,
			credit_note_doc_number: 4,
			purchase_return_doc_number: 5,
			expense_doc_number: 7
		}),
		{ kind: 'sale', docNumber: 12 }
	);
	assert.deepEqual(
		linkedDocumentFromPayment({ purchase_return_doc_number: 5, expense_doc_number: 7 }),
		{ kind: 'purchase_return', docNumber: 5 }
	);
	assert.deepEqual(
		linkedDocumentFromPayment({ credit_note_doc_number: 3, expense_doc_number: 7 }),
		{ kind: 'credit_note', docNumber: 3 }
	);
	assert.deepEqual(
		linkedDocumentFromPayment({
			sale_doc_number: 0,
			purchase_doc_number: 0,
			purchase_return_doc_number: 0,
			expense_doc_number: 7
		}),
		{ kind: 'expense', docNumber: 7 }
	);
});

test('expense document guards reject invalid numbers and format six-digit padding', () => {
	const invalidExpenseDocNumbers = [
		null,
		undefined,
		{} as unknown as number,
		-3,
		Number.NaN,
		'7' as unknown as number
	];
	for (const value of invalidExpenseDocNumbers) {
		assert.equal(linkedDocumentFromPayment({ expense_doc_number: value }), null);
	}

	assert.equal(formatDocNumber('expense', Number.POSITIVE_INFINITY, 'en'), null);
	for (const locale of ['en', 'es'] as const) {
		assert.equal(formatDocNumber('expense', 1, locale), 'EXP-000001');
		assert.equal(formatDocNumber('expense', 999999, locale), 'EXP-999999');
		assert.equal(formatDocNumber('expense', 1000000, locale), 'EXP-1000000');
	}
});

test('counterpartyFromPayment identifies customer, supplier, or walk-in null', () => {
	assert.deepEqual(counterpartyFromPayment({ customer_name: 'Alice' }), {
		role: 'customer',
		name: 'Alice'
	});
	assert.deepEqual(counterpartyFromPayment({ supplier_name: 'Acme Supply' }), {
		role: 'supplier',
		name: 'Acme Supply'
	});
	assert.equal(counterpartyFromPayment({ customer_name: '  ', supplier_name: null }), null);
});

test('account statement entry kinds map to the right localized document prefixes', () => {
	assert.equal(formatDocNumber(customerStatementDocKind('sale_charge'), 10, 'en'), 'S-10');
	assert.equal(formatDocNumber(customerStatementDocKind('credit_note'), 3, 'es'), 'NC-3');
	assert.equal(formatDocNumber(customerStatementDocKind('return_refund'), 3, 'en'), 'CN-3');
	assert.equal(formatDocNumber(customerStatementDocKind('receipt'), 21, 'en'), 'PAY-21');
	assert.equal(formatDocNumber(customerStatementDocKind('credit_refund'), 22, 'es'), 'PAG-22');

	assert.equal(formatDocNumber(supplierStatementDocKind('purchase_charge'), 8, 'es'), 'C-8');
	assert.equal(formatDocNumber(supplierStatementDocKind('purchase_return'), 2, 'en'), 'PR-2');
	assert.equal(formatDocNumber(supplierStatementDocKind('return_refund'), 2, 'es'), 'DP-2');
	assert.equal(formatDocNumber(supplierStatementDocKind('payment'), 30, 'en'), 'PAY-30');
	assert.equal(formatDocNumber(supplierStatementDocKind('credit_refund'), 31, 'es'), 'PAG-31');
});

test('only standalone account and expense payment kinds are reversible once active', () => {
	for (const kind of [
		'customer_receipt',
		'customer_credit_refund',
		'supplier_payment',
		'supplier_credit_refund',
		'expense_payment'
	] as const) {
		assert.equal(isReversibleOperationalPaymentKind(kind), true, kind);
		assert.equal(canReverseOperationalPayment({ kind, is_reversed: false }), true, kind);
		assert.equal(canReverseOperationalPayment({ kind, is_reversed: true }), false, kind);
	}
	for (const kind of [
		'sale_payment',
		'purchase_payment',
		'credit_note_refund',
		'purchase_return_refund',
		'employee_payment'
	] as const) {
		assert.equal(isReversibleOperationalPaymentKind(kind), false, kind);
		assert.equal(canReverseOperationalPayment({ kind, is_reversed: false }), false, kind);
	}
});

test('employee_payment is a known operational payment kind', () => {
	assert.equal(OPERATIONAL_PAYMENT_KINDS.includes('employee_payment'), true);
	assert.equal(parseOperationalPaymentKind('employee_payment'), 'employee_payment');
});

test('normalizeReversalReason trims and requires a non-blank reason within 500 characters', () => {
	assert.equal(normalizeReversalReason('  Issued by mistake  '), 'Issued by mistake');
	assert.equal(normalizeReversalReason(''), null);
	assert.equal(normalizeReversalReason('   \n\t '), null);
	assert.equal(normalizeReversalReason(undefined), null);
	assert.equal(normalizeReversalReason(null), null);
	const max = 'x'.repeat(REVERSAL_REASON_MAX_LENGTH);
	assert.equal(normalizeReversalReason(`  ${max}  `), max);
	assert.equal(normalizeReversalReason('x'.repeat(REVERSAL_REASON_MAX_LENGTH + 1)), null);
});

test('statement doc kind maps reversal entries to the reversed document prefix', () => {
	assert.equal(
		formatDocNumber(customerStatementDocKind('reversal', { credit_note_id: 'cn-1' }), 7, 'en'),
		'CN-7'
	);
	assert.equal(
		formatDocNumber(customerStatementDocKind('reversal', { sale_id: 'sale-1' }), 8, 'en'),
		'S-8'
	);
	assert.equal(formatDocNumber(customerStatementDocKind('reversal'), 9, 'en'), 'PAY-9');
	assert.equal(
		formatDocNumber(
			supplierStatementDocKind('reversal', { purchase_return_id: 'pr-1' }),
			4,
			'en'
		),
		'PR-4'
	);
	assert.equal(
		formatDocNumber(supplierStatementDocKind('reversal', { purchase_id: 'p-1' }), 5, 'en'),
		'P-5'
	);
	assert.equal(formatDocNumber(supplierStatementDocKind('reversal'), 6, 'es'), 'PAG-6');
});
