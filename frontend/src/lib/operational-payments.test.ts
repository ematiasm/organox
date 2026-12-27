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
	docKind,
	isPayrollPaymentRedacted,
	isPayrollWalletMovementRedacted,
	isReversibleOperationalPaymentKind,
	linkedDocumentFromPayment,
	normalizeReversalReason,
	operationalPaymentKindLabelKey,
	optionalTrimmed,
	parseOperationalPaymentKind,
	parsePaymentDirection,
	payrollPaymentHref,
	payrollSettlementHref,
	resolvePaymentDocument,
	resolveWalletMovementDocument,
	resolveWalletMovementPayrollSource,
	sourceDocKind,
	supplierStatementDocKind,
	walletMovementKindLabelKey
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

test('linkedDocumentFromPayment resolves payroll settlement documents with the PAY prefix', () => {
	const payrollDoc = linkedDocumentFromPayment({ payroll_settlement_doc_number: 12 });
	assert.deepEqual(payrollDoc, { kind: 'payroll_settlement', docNumber: 12 });
	assert.equal(formatDocNumber(payrollDoc.kind, payrollDoc.docNumber, 'en'), 'PAY-000012');
	assert.equal(formatDocNumber(payrollDoc.kind, payrollDoc.docNumber, 'es'), 'PAY-000012');

	for (const value of [
		null,
		undefined,
		0,
		-3,
		Number.NaN,
		Number.POSITIVE_INFINITY,
		'12' as unknown as number
	]) {
		assert.equal(linkedDocumentFromPayment({ payroll_settlement_doc_number: value }), null);
	}

	// Existing document precedence is preserved when a payroll number is also present.
	assert.deepEqual(
		linkedDocumentFromPayment({ sale_doc_number: 12, payroll_settlement_doc_number: 5 }),
		{ kind: 'sale', docNumber: 12 }
	);
	assert.deepEqual(
		linkedDocumentFromPayment({ expense_doc_number: 7, payroll_settlement_doc_number: 5 }),
		{ kind: 'expense', docNumber: 7 }
	);
});

test('resolvePaymentDocument and docKind resolve employee payments for owners and hide them for managers', () => {
	const linked = {
		kind: 'employee_payment' as const,
		employee_name: 'Ana Núñez',
		payroll_profile_id: 'profile-1',
		payroll_settlement_id: 'settlement-1',
		payroll_settlement_doc_number: 4
	};
	assert.deepEqual(resolvePaymentDocument(linked, 'owner'), {
		kind: 'payroll_settlement',
		docNumber: 4
	});
	assert.equal(docKind(linked, 'owner'), 'payroll_settlement');
	assert.equal(
		formatDocNumber(docKind(linked, 'owner')!, 4, 'en'),
		'PAY-000004'
	);

	// Owner advance: employee identity is visible, but there is no settlement document yet.
	const advance = {
		kind: 'employee_payment' as const,
		employee_name: 'Ana Núñez',
		payroll_profile_id: 'profile-1',
		payroll_settlement_id: null,
		payroll_settlement_doc_number: null
	};
	assert.equal(resolvePaymentDocument(advance, 'owner'), null);
	assert.equal(docKind(advance, 'owner'), null);

	// Manager redaction refuses payroll documents even if a stray doc number is present.
	assert.equal(resolvePaymentDocument(linked, 'manager'), null);
	assert.equal(docKind(linked, 'manager'), null);
	assert.equal(resolvePaymentDocument({ kind: 'employee_payment' }, 'manager'), null);

	// Existing payment kinds keep resolving through their original document fields.
	assert.deepEqual(
		resolvePaymentDocument({ kind: 'sale_payment', sale_doc_number: 9 }, 'manager'),
		{ kind: 'sale', docNumber: 9 }
	);
	assert.deepEqual(
		resolvePaymentDocument({ kind: 'expense_payment', expense_doc_number: 3 }, 'manager'),
		{ kind: 'expense', docNumber: 3 }
	);
});

test('isPayrollPaymentRedacted detects redacted shapes and manager viewers but not owner advances', () => {
	assert.equal(
		isPayrollPaymentRedacted(
			{ kind: 'employee_payment', employee_name: 'Ana Núñez' },
			'owner'
		),
		false
	);
	assert.equal(
		isPayrollPaymentRedacted(
			{
				kind: 'employee_payment',
				employee_name: null,
				payroll_profile_id: 'profile-1'
			},
			'owner'
		),
		false
	);
	assert.equal(
		isPayrollPaymentRedacted(
			{
				kind: 'employee_payment',
				employee_name: null,
				payroll_profile_id: null,
				payroll_settlement_id: null,
				payroll_settlement_doc_number: null
			},
			'owner'
		),
		true
	);
	assert.equal(
		isPayrollPaymentRedacted(
			{
				kind: 'employee_payment',
				employee_name: 'Ana Núñez',
				payroll_settlement_id: 'settlement-1',
				payroll_settlement_doc_number: 4
			},
			'manager'
		),
		true
	);
	assert.equal(
		isPayrollPaymentRedacted({ kind: 'expense_payment', employee_name: null }, 'manager'),
		false
	);
});

test('counterpartyFromPayment shows employees to owners and redacts them for managers', () => {
	assert.deepEqual(
		counterpartyFromPayment({ kind: 'employee_payment', employee_name: 'Ana Núñez' }, 'owner'),
		{ role: 'employee', name: 'Ana Núñez' }
	);
	assert.equal(
		counterpartyFromPayment({ kind: 'employee_payment', employee_name: 'Ana Núñez' }, 'manager'),
		null
	);
	assert.equal(
		counterpartyFromPayment({ kind: 'employee_payment', employee_name: null }, 'owner'),
		null
	);
	assert.deepEqual(counterpartyFromPayment({ customer_name: 'Alice' }, 'manager'), {
		role: 'customer',
		name: 'Alice'
	});
});

test('payroll payment hrefs deep-link to settlements for owners and never for managers', () => {
	assert.equal(payrollSettlementHref('settlement-1'), '/operations/payroll?settlement=settlement-1');
	assert.equal(payrollSettlementHref(' a/b '), '/operations/payroll?settlement=a%2Fb');
	assert.equal(payrollSettlementHref('  '), null);
	assert.equal(
		payrollPaymentHref(
			{ kind: 'employee_payment', payroll_settlement_id: 'settlement-1' },
			'owner'
		),
		'/operations/payroll?settlement=settlement-1'
	);
	assert.equal(
		payrollPaymentHref({ kind: 'employee_payment', payroll_settlement_id: null }, 'owner'),
		'/operations/payroll?tab=employees'
	);
	assert.equal(
		payrollPaymentHref(
			{ kind: 'employee_payment', payroll_settlement_id: 'settlement-1' },
			'manager'
		),
		null
	);
	assert.equal(
		payrollPaymentHref({ kind: 'expense_payment', payroll_settlement_id: null }, 'owner'),
		null
	);
});

test('operational payment and wallet kind label keys swap to redacted copy only for redacted payroll rows', () => {
	assert.equal(
		operationalPaymentKindLabelKey('employee_payment', false),
		'enums.operationalPaymentKind.employeePayment'
	);
	assert.equal(
		operationalPaymentKindLabelKey('employee_payment', true),
		'enums.operationalPaymentKind.employeePaymentRedacted'
	);
	assert.equal(
		operationalPaymentKindLabelKey('sale_payment', true),
		'enums.operationalPaymentKind.salePayment'
	);
	assert.equal(
		walletMovementKindLabelKey('payroll_payment', false),
		'enums.walletMovementKind.payrollPayment'
	);
	assert.equal(
		walletMovementKindLabelKey('payroll_payment', true),
		'enums.walletMovementKind.payrollPaymentRedacted'
	);
	assert.equal(
		walletMovementKindLabelKey('adjustment_in', true),
		'enums.walletMovementKind.adjustmentIn'
	);
});

test('wallet movement helpers resolve payroll settlements for owners and redact them for managers', () => {
	const ownerPayroll = {
		kind: 'payroll_payment' as const,
		employee_name: 'Ana Núñez',
		payroll_profile_id: 'profile-1',
		payroll_settlement_id: 'settlement-1',
		payroll_settlement_doc_number: 12,
		payment_doc_number: 7
	};
	assert.equal(isPayrollWalletMovementRedacted(ownerPayroll, 'owner'), false);
	assert.deepEqual(resolveWalletMovementDocument(ownerPayroll, 'owner'), {
		kind: 'payroll_settlement',
		docNumber: 12
	});
	assert.deepEqual(resolveWalletMovementPayrollSource(ownerPayroll, 'owner'), {
		kind: 'payroll_settlement',
		id: 'settlement-1'
	});
	assert.equal(sourceDocKind({ kind: 'payroll_settlement' }), 'payroll_settlement');

	const ownerAdvance = {
		kind: 'payroll_payment' as const,
		employee_name: 'Ana Núñez',
		payroll_profile_id: 'profile-1',
		payroll_settlement_id: null,
		payroll_settlement_doc_number: null,
		payment_doc_number: 7
	};
	assert.equal(isPayrollWalletMovementRedacted(ownerAdvance, 'owner'), false);
	assert.deepEqual(resolveWalletMovementDocument(ownerAdvance, 'owner'), {
		kind: 'payment',
		docNumber: 7
	});
	assert.equal(resolveWalletMovementPayrollSource(ownerAdvance, 'owner'), null);

	// Manager rows are redacted even when payroll fields are present in the payload.
	assert.equal(isPayrollWalletMovementRedacted(ownerPayroll, 'manager'), true);
	assert.equal(resolveWalletMovementDocument(ownerPayroll, 'manager'), null);
	assert.equal(resolveWalletMovementPayrollSource(ownerPayroll, 'manager'), null);
	assert.equal(
		isPayrollWalletMovementRedacted(
			{
				kind: 'payroll_payment',
				employee_name: null,
				payroll_profile_id: null,
				payroll_settlement_id: null,
				payroll_settlement_doc_number: null
			},
			'owner'
		),
		true
	);

	// Existing wallet movement kinds keep the payment document badge.
	for (const kind of [
		'sale_payment',
		'account_payment',
		'purchase_payment',
		'supplier_account_payment',
		'expense',
		'reversal_in',
		'adjustment_in'
	] as const) {
		assert.equal(isPayrollWalletMovementRedacted({ kind }, 'manager'), false, kind);
		assert.deepEqual(
			resolveWalletMovementDocument({ kind, payment_doc_number: 8 }, 'manager'),
			{ kind: 'payment', docNumber: 8 },
			kind
		);
		assert.equal(resolveWalletMovementPayrollSource({ kind }, 'owner'), null, kind);
	}
	assert.equal(resolveWalletMovementDocument({ kind: 'adjustment_in' }, 'owner'), null);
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
		'purchase_return_refund'
	] as const) {
		assert.equal(isReversibleOperationalPaymentKind(kind), false, kind);
		assert.equal(canReverseOperationalPayment({ kind, is_reversed: false }, 'owner'), false, kind);
		assert.equal(canReverseOperationalPayment({ kind, is_reversed: false }, 'manager'), false, kind);
	}
});

test('employee_payment is reversible only for owners and preserves manager reversal on other kinds', () => {
	assert.equal(isReversibleOperationalPaymentKind('employee_payment'), true);
	assert.equal(
		canReverseOperationalPayment({ kind: 'employee_payment', is_reversed: false }, 'owner'),
		true
	);
	assert.equal(
		canReverseOperationalPayment({ kind: 'employee_payment', is_reversed: false }, 'manager'),
		false
	);
	assert.equal(
		canReverseOperationalPayment({ kind: 'employee_payment', is_reversed: false }),
		false
	);
	assert.equal(
		canReverseOperationalPayment({ kind: 'employee_payment', is_reversed: true }, 'owner'),
		false
	);

	for (const kind of [
		'customer_receipt',
		'customer_credit_refund',
		'supplier_payment',
		'supplier_credit_refund',
		'expense_payment'
	] as const) {
		assert.equal(
			canReverseOperationalPayment({ kind, is_reversed: false }, 'manager'),
			true,
			kind
		);
		assert.equal(
			canReverseOperationalPayment({ kind, is_reversed: false }, 'owner'),
			true,
			kind
		);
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

test('wallet movement helpers expose payroll settlement on owner payroll reversals', () => {
	const ownerReversalIn = {
		kind: 'reversal_in' as const,
		employee_name: 'Ana Núñez',
		payroll_profile_id: 'profile-1',
		payroll_settlement_id: 'settlement-1',
		payroll_settlement_doc_number: 12,
		payment_doc_number: 7
	};
	assert.equal(isPayrollWalletMovementRedacted(ownerReversalIn, 'owner'), false);
	assert.deepEqual(resolveWalletMovementDocument(ownerReversalIn, 'owner'), {
		kind: 'payroll_settlement',
		docNumber: 12
	});
	assert.deepEqual(resolveWalletMovementPayrollSource(ownerReversalIn, 'owner'), {
		kind: 'payroll_settlement',
		id: 'settlement-1'
	});
	assert.equal(formatDocNumber('payroll_settlement', 12, 'en'), 'PAY-000012');

	const managerReversalOut = {
		kind: 'reversal_out' as const,
		employee_name: 'Ana Núñez',
		payroll_profile_id: 'profile-1',
		payroll_settlement_id: 'settlement-1',
		payroll_settlement_doc_number: 12,
		payment_doc_number: 7
	};
	assert.equal(isPayrollWalletMovementRedacted(managerReversalOut, 'manager'), true);
	assert.equal(resolveWalletMovementDocument(managerReversalOut, 'manager'), null);
	assert.equal(resolveWalletMovementPayrollSource(managerReversalOut, 'manager'), null);

	const redactedManagerReversal = {
		kind: 'reversal_out' as const,
		employee_name: null,
		payroll_profile_id: null,
		payroll_settlement_id: null,
		payroll_settlement_doc_number: null,
		payment_doc_number: 7
	};
	assert.equal(isPayrollWalletMovementRedacted(redactedManagerReversal, 'manager'), false);
	assert.deepEqual(resolveWalletMovementDocument(redactedManagerReversal, 'manager'), {
		kind: 'payment',
		docNumber: 7
	});
	assert.equal(resolveWalletMovementPayrollSource(redactedManagerReversal, 'manager'), null);

	const plainReversalOut = { kind: 'reversal_out' as const, payment_doc_number: 9 };
	assert.equal(isPayrollWalletMovementRedacted(plainReversalOut, 'owner'), false);
	assert.deepEqual(resolveWalletMovementDocument(plainReversalOut, 'owner'), {
		kind: 'payment',
		docNumber: 9
	});
	assert.equal(resolveWalletMovementPayrollSource(plainReversalOut, 'owner'), null);
});

test('missing role defaults to manager redaction for payroll payments and movements', () => {
	const payment = {
		kind: 'employee_payment' as const,
		employee_name: 'Ana Núñez',
		payroll_profile_id: 'profile-1',
		payroll_settlement_id: 'settlement-1',
		payroll_settlement_doc_number: 4,
		is_reversed: false
	};
	assert.equal(isPayrollPaymentRedacted(payment), true);
	assert.equal(resolvePaymentDocument(payment), null);
	assert.equal(docKind(payment), null);
	assert.equal(counterpartyFromPayment(payment), null);
	assert.equal(payrollPaymentHref(payment), null);
	assert.equal(canReverseOperationalPayment(payment), false);

	const movement = {
		kind: 'payroll_payment' as const,
		employee_name: 'Ana Núñez',
		payroll_profile_id: 'profile-1',
		payroll_settlement_id: 'settlement-1',
		payroll_settlement_doc_number: 12,
		payment_doc_number: 7
	};
	assert.equal(isPayrollWalletMovementRedacted(movement), true);
	assert.equal(resolveWalletMovementDocument(movement), null);
	assert.equal(resolveWalletMovementPayrollSource(movement), null);

	const reversal = {
		kind: 'reversal_in' as const,
		employee_name: 'Ana Núñez',
		payroll_settlement_id: 'settlement-1',
		payroll_settlement_doc_number: 12
	};
	assert.equal(isPayrollWalletMovementRedacted(reversal), true);
	assert.equal(resolveWalletMovementDocument(reversal), null);
	assert.equal(resolveWalletMovementPayrollSource(reversal), null);

	assert.deepEqual(
		resolvePaymentDocument({ kind: 'sale_payment', sale_doc_number: 9 }),
		{ kind: 'sale', docNumber: 9 }
	);
	assert.equal(canReverseOperationalPayment({ kind: 'customer_receipt', is_reversed: false }), true);
	assert.deepEqual(
		resolveWalletMovementDocument({ kind: 'adjustment_in', payment_doc_number: 8 }),
		{ kind: 'payment', docNumber: 8 }
	);
});

test('owner payroll redaction accepts partial identity and rejects blank or malformed fields', () => {
	for (const partial of [
		{ employee_name: 'Ana Núñez' },
		{ payroll_profile_id: 'profile-1' },
		{ payroll_settlement_id: 'settlement-1' },
		{ payroll_settlement_doc_number: 3 }
	]) {
		assert.equal(isPayrollPaymentRedacted({ kind: 'employee_payment', ...partial }, 'owner'), false);
		assert.equal(
			isPayrollWalletMovementRedacted({ kind: 'payroll_payment', ...partial }, 'owner'),
			false
		);
		assert.equal(
			isPayrollWalletMovementRedacted({ kind: 'reversal_in', ...partial }, 'owner'),
			false
		);
	}

	const blanks = {
		employee_name: '   ',
		payroll_profile_id: '\t',
		payroll_settlement_id: '  ',
		payroll_settlement_doc_number: 0
	};
	assert.equal(isPayrollPaymentRedacted({ kind: 'employee_payment', ...blanks }, 'owner'), true);
	assert.equal(
		isPayrollWalletMovementRedacted({ kind: 'payroll_payment', ...blanks }, 'owner'),
		true
	);
	assert.equal(
		isPayrollWalletMovementRedacted({ kind: 'reversal_out', ...blanks }, 'owner'),
		false
	);

	for (const malformedDoc of [-1, 1.5, Number.NaN, Number.POSITIVE_INFINITY, '3' as unknown as number]) {
		assert.equal(
			isPayrollPaymentRedacted(
				{
					kind: 'employee_payment',
					employee_name: null,
					payroll_profile_id: '',
					payroll_settlement_id: ' ',
					payroll_settlement_doc_number: malformedDoc
				},
				'owner'
			),
			true
		);
		assert.equal(
			resolveWalletMovementDocument(
				{
					kind: 'reversal_in',
					employee_name: '  ',
					payroll_settlement_doc_number: malformedDoc,
					payment_doc_number: null
				},
				'owner'
			),
			null
		);
	}

	assert.equal(
		resolveWalletMovementDocument(
			{
				kind: 'reversal_in',
				employee_name: 'Ana Núñez',
				payroll_settlement_doc_number: 0
			},
			'owner'
		),
		null
	);
	assert.equal(
		resolveWalletMovementPayrollSource(
			{
				kind: 'reversal_in',
				employee_name: 'Ana Núñez',
				payroll_settlement_id: '  '
			},
			'owner'
		),
		null
	);
});
