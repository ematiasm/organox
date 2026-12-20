import assert from 'node:assert/strict';
import { test } from 'node:test';

import { formatDocNumber } from './i18n/core.ts';
import {
	OPERATIONAL_PAYMENT_KINDS,
	PAYMENT_DIRECTIONS,
	buildOperationalPaymentsQuery,
	buildTenderPayload,
	counterpartyFromPayment,
	customerStatementDocKind,
	linkedDocumentFromPayment,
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
