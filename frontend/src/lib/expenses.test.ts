/**
 * Unit tests for the pure Expenses workspace helpers. The server remains the
 * only source of truth; these rules keep the browser previews and affordances
 * aligned with the API contract.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import type { ExpenseCategory, ExpenseListItem, ExpenseStatus } from './api/client.ts';
import {
	MAX_EXPENSE_TENDERS,
	activeExpensePaymentsCount,
	activeMethodsForWallet,
	buildExpenseListQuery,
	buildExpenseUpdatePatch,
	canEditExpenseMetadata,
	canPayExpense,
	canVoidExpense,
	isExpenseOverdue,
	isInvertedDateRange,
	parseExpenseStatus,
	popExpenseCursor,
	pushExpenseCursor,
	summarizeVisibleExpenses,
	validateExpenseTenders,
	visibleExpenseCategories,
	voidExpenseBlockerReason,
	walletMovementExpenseSource
} from './expenses.ts';

function expenseItem(overrides: Partial<ExpenseListItem> = {}): ExpenseListItem {
	return {
		id: 'expense-1',
		doc_number: 1,
		category_id: 'category-1',
		category_name: 'Utilities',
		supplier_id: null,
		supplier_name: null,
		payee_name: 'Power Co',
		document_type: 'invoice',
		external_reference: null,
		description: 'Electricity',
		note: null,
		expense_date: '2026-01-10',
		due_date: null,
		total: '100.00',
		paid_total: '0.00',
		outstanding_total: '100.00',
		is_voided: false,
		status: 'pending',
		is_overdue: false,
		operator: null,
		created_at: '2026-01-10T12:00:00Z',
		updated_at: '2026-01-10T12:00:00Z',
		...overrides
	};
}

test('parseExpenseStatus accepts known statuses and drops invalid values', () => {
	assert.equal(parseExpenseStatus('pending'), 'pending');
	assert.equal(parseExpenseStatus('partial'), 'partial');
	assert.equal(parseExpenseStatus('paid'), 'paid');
	assert.equal(parseExpenseStatus('voided'), 'voided');
	assert.equal(parseExpenseStatus(''), undefined);
	assert.equal(parseExpenseStatus(null), undefined);
	assert.equal(parseExpenseStatus(undefined), undefined);
	assert.equal(parseExpenseStatus('all'), undefined);
	assert.equal(parseExpenseStatus('PENDING'), undefined);
	assert.equal(parseExpenseStatus('unknown'), undefined);
});

test('expense cursor stack navigates forward and back without offset drift', () => {
	assert.deepEqual(popExpenseCursor([]), null);

	// Page 1 has no cursor; Next stores null so Previous can return to page 1.
	const afterFirstNext = pushExpenseCursor([], null);
	assert.deepEqual(afterFirstNext, [null]);

	const afterSecondNext = pushExpenseCursor(afterFirstNext, 'cursor-page-2');
	assert.deepEqual(afterSecondNext, [null, 'cursor-page-2']);

	const backToPage2 = popExpenseCursor(afterSecondNext);
	assert.deepEqual(backToPage2, { stack: [null], beforeId: 'cursor-page-2' });

	const backToPage1 = popExpenseCursor(backToPage2!.stack);
	assert.deepEqual(backToPage1, { stack: [], beforeId: null });
	assert.deepEqual(popExpenseCursor(backToPage1!.stack), null);
	assert.deepEqual(afterFirstNext, [null]);
});

test('visibleExpenseCategories hides inactive rows unless requested', () => {
	const categories: ExpenseCategory[] = [
		{
			id: 'cat-1',
			name: 'Utilities',
			is_active: true,
			created_at: '2026-01-01T00:00:00Z',
			updated_at: '2026-01-01T00:00:00Z'
		},
		{
			id: 'cat-2',
			name: 'Legacy fees',
			is_active: false,
			created_at: '2026-01-01T00:00:00Z',
			updated_at: '2026-01-01T00:00:00Z'
		}
	];

	assert.deepEqual(
		visibleExpenseCategories(categories, false).map((category) => category.id),
		['cat-1']
	);
	assert.deepEqual(
		visibleExpenseCategories(categories, true).map((category) => category.id),
		['cat-1', 'cat-2']
	);
	assert.deepEqual(visibleExpenseCategories([], true), []);
});

test('isExpenseOverdue uses the business-day boundary and open statuses only', () => {
	const today = '2026-02-15';

	assert.equal(isExpenseOverdue({ status: 'pending', due_date: '2026-02-14' }, today), true);
	assert.equal(isExpenseOverdue({ status: 'partial', due_date: '2026-02-14' }, today), true);
	assert.equal(isExpenseOverdue({ status: 'pending', due_date: today }, today), false);
	assert.equal(isExpenseOverdue({ status: 'partial', due_date: '2026-02-16' }, today), false);
	assert.equal(isExpenseOverdue({ status: 'paid', due_date: '2026-02-14' }, today), false);
	assert.equal(isExpenseOverdue({ status: 'voided', due_date: '2026-02-14' }, today), false);
	assert.equal(isExpenseOverdue({ status: 'pending', due_date: null }, today), false);
	assert.equal(isExpenseOverdue({ status: 'pending' }, today), false);
	assert.equal(isExpenseOverdue({ status: 'pending', due_date: 'not-a-date' }, today), false);
});

test('canPayExpense allows pending and partial expenses only', () => {
	assert.equal(canPayExpense('pending'), true);
	assert.equal(canPayExpense('partial'), true);
	assert.equal(canPayExpense('paid'), false);
	assert.equal(canPayExpense('voided'), false);
});

test('canEditExpenseMetadata allows every status except voided', () => {
	const statuses: readonly ExpenseStatus[] = ['pending', 'partial', 'paid', 'voided'];
	assert.deepEqual(
		statuses.map((status) => [status, canEditExpenseMetadata(status)]),
		[
			['pending', true],
			['partial', true],
			['paid', true],
			['voided', false]
		]
	);
});

test('canVoidExpense requires owner, non-voided status, and no active payments', () => {
	assert.equal(canVoidExpense({ status: 'pending' }, true), true);
	assert.equal(canVoidExpense({ status: 'paid' }, true), true);
	assert.equal(
		canVoidExpense({ status: 'pending', payments: [{ is_reversed: true }] }, true),
		true
	);
	assert.equal(
		canVoidExpense({ status: 'partial', payments: [{ is_reversed: false }] }, true),
		false
	);
	assert.equal(
		canVoidExpense(
			{ status: 'partial', payments: [{ is_reversed: true }, { is_reversed: false }] },
			true
		),
		false
	);
	assert.equal(canVoidExpense({ status: 'pending' }, false), false);
	assert.equal(canVoidExpense({ status: 'voided' }, true), false);
	assert.equal(canVoidExpense({ status: 'voided', payments: [] }, true), false);
});

test('activeExpensePaymentsCount counts only non-reversed payments', () => {
	assert.equal(activeExpensePaymentsCount({}), 0);
	assert.equal(activeExpensePaymentsCount({ payments: [] }), 0);
	assert.equal(activeExpensePaymentsCount({ payments: [{ is_reversed: true }] }), 0);
	assert.equal(
		activeExpensePaymentsCount({
			payments: [{ is_reversed: true }, { is_reversed: false }, { is_reversed: false }]
		}),
		2
	);
});

test('voidExpenseBlockerReason explains the first blocker and unblocks after reversals', () => {
	assert.equal(voidExpenseBlockerReason({ status: 'pending' }, true), null);
	assert.equal(voidExpenseBlockerReason({ status: 'pending' }, false), 'not_owner');
	assert.equal(voidExpenseBlockerReason({ status: 'voided' }, true), 'voided');

	const partiallyPaid = {
		status: 'partial' as const,
		payments: [{ is_reversed: false }, { is_reversed: true }]
	};
	assert.equal(voidExpenseBlockerReason(partiallyPaid, true), 'active_payments');
	assert.equal(canVoidExpense(partiallyPaid, true), false);

	// Reversing the last active payment clears the blocker and re-enables void.
	const fullyReversed = {
		status: 'partial' as const,
		payments: [{ is_reversed: true }, { is_reversed: true }]
	};
	assert.equal(voidExpenseBlockerReason(fullyReversed, true), null);
	assert.equal(canVoidExpense(fullyReversed, true), true);
});

test('summarizeVisibleExpenses aggregates exact cents and excludes voided rows', () => {
	const totals = summarizeVisibleExpenses(
		[
			expenseItem({
				id: 'e1',
				total: '100.10',
				paid_total: '40.05',
				outstanding_total: '60.05',
				status: 'partial',
				due_date: '2026-02-14'
			}),
			expenseItem({
				id: 'e2',
				total: '200.20',
				paid_total: '0.00',
				outstanding_total: '200.20',
				status: 'pending',
				due_date: '2026-02-15'
			}),
			expenseItem({
				id: 'e3',
				total: '300.30',
				paid_total: '300.30',
				outstanding_total: '0.00',
				status: 'paid',
				due_date: '2026-02-01'
			}),
			expenseItem({
				id: 'e4',
				total: '999.99',
				paid_total: '0.00',
				outstanding_total: '999.99',
				status: 'voided',
				is_voided: true,
				due_date: '2026-02-01'
			})
		],
		'2026-02-15'
	);

	assert.deepEqual(totals, {
		accrued: '600.60',
		paid: '340.35',
		pending: '260.25',
		overdueCount: 1,
		overdueTotal: '60.05'
	});
});

test('summarizeVisibleExpenses keeps large values exact and returns zeros for empty input', () => {
	const totals = summarizeVisibleExpenses(
		[
			expenseItem({
				total: '123456789012345.67',
				paid_total: '0.01',
				outstanding_total: '123456789012345.66',
				status: 'partial',
				due_date: '2026-01-01'
			})
		],
		'2026-02-15'
	);
	assert.deepEqual(totals, {
		accrued: '123456789012345.67',
		paid: '0.01',
		pending: '123456789012345.66',
		overdueCount: 1,
		overdueTotal: '123456789012345.66'
	});
	assert.deepEqual(summarizeVisibleExpenses([], '2026-02-15'), {
		accrued: '0.00',
		paid: '0.00',
		pending: '0.00',
		overdueCount: 0,
		overdueTotal: '0.00'
	});
});

test('buildExpenseListQuery omits blank values and encodes every filter', () => {
	assert.equal(buildExpenseListQuery({}), '');
	assert.equal(
		buildExpenseListQuery({
			q: '   ',
			category_id: '',
			supplier_id: ' ',
			date_from: '',
			date_to: '',
			before_id: '  '
		}),
		''
	);
	assert.equal(
		buildExpenseListQuery({
			q: '  power & water  ',
			category_id: ' cat-1 ',
			supplier_id: 'sup-1',
			status: 'partial',
			overdue: false,
			date_from: '2026-01-01',
			date_to: '2026-01-31',
			limit: 25,
			before_id: 'cursor/1'
		}),
		'?q=power+%26+water&category_id=cat-1&supplier_id=sup-1&status=partial&overdue=false&date_from=2026-01-01&date_to=2026-01-31&limit=25&before_id=cursor%2F1'
	);
	assert.equal(buildExpenseListQuery({ overdue: true }), '?overdue=true');
	assert.equal(buildExpenseListQuery({ limit: 0 }), '');
	assert.equal(buildExpenseListQuery({ limit: -3 }), '');
});

test('buildExpenseUpdatePatch returns only changed tri-state metadata fields', () => {
	const initial = {
		due_date: '2026-02-10',
		external_reference: 'INV-10',
		note: 'First note'
	};

	assert.equal(
		buildExpenseUpdatePatch(initial, {
			due_date: ' 2026-02-10 ',
			external_reference: ' INV-10 ',
			note: 'First note   '
		}),
		null
	);
	assert.equal(
		buildExpenseUpdatePatch(
			{ due_date: null, external_reference: null, note: null },
			{ due_date: '', external_reference: '   ', note: '' }
		),
		null
	);

	assert.deepEqual(
		buildExpenseUpdatePatch(initial, {
			due_date: '2026-02-20',
			external_reference: '   ',
			note: '  Updated note  '
		}),
		{
			due_date: '2026-02-20',
			external_reference: null,
			note: 'Updated note'
		}
	);
	assert.deepEqual(
		buildExpenseUpdatePatch(initial, { due_date: null }),
		{ due_date: null }
	);
	assert.deepEqual(
		buildExpenseUpdatePatch(
			{ due_date: '2026-02-10', external_reference: null, note: null },
			{ due_date: undefined, external_reference: ' REF-1 ', note: '' }
		),
		{ external_reference: 'REF-1' }
	);
});

test('validateExpenseTenders accepts clean split tenders and canonicalizes amounts', () => {
	const result = validateExpenseTenders(
		[
			{
				payment_method_id: 'pm-1',
				amount: '120,5',
				reference_number: '  TRX-1 ',
				note: '  terminal 2 '
			},
			{ payment_method_id: 'pm-2', amount: '79.50' }
		],
		20000n
	);
	assert.deepEqual(result, {
		ok: true,
		totalCents: 20000n,
		total: '200.00',
		tenders: [
			{
				payment_method_id: 'pm-1',
				amount: '120.50',
				reference_number: 'TRX-1',
				note: 'terminal 2'
			},
			{ payment_method_id: 'pm-2', amount: '79.50' }
		]
	});

	assert.deepEqual(validateExpenseTenders([], 0n), {
		ok: true,
		totalCents: 0n,
		total: '0.00',
		tenders: []
	});
	assert.deepEqual(validateExpenseTenders([], 0n, { required: true }), {
		ok: false,
		error: 'required'
	});
});

test('validateExpenseTenders rejects malformed rows, excess count and overpayment', () => {
	assert.deepEqual(
		validateExpenseTenders([{ payment_method_id: '  ', amount: '10.00' }], 2000n),
		{ ok: false, error: 'method_required', index: 0 }
	);
	assert.deepEqual(
		validateExpenseTenders(
			[
				{ payment_method_id: 'pm-1', amount: '10.00' },
				{ payment_method_id: 'pm-2', amount: '   ' }
			],
			2000n
		),
		{ ok: false, error: 'amount_required', index: 1 }
	);
	assert.deepEqual(
		validateExpenseTenders([{ payment_method_id: 'pm-1', amount: '1.234' }], 2000n),
		{ ok: false, error: 'amount_invalid', index: 0 }
	);
	assert.deepEqual(
		validateExpenseTenders([{ payment_method_id: 'pm-1', amount: 'abc' }], 2000n),
		{ ok: false, error: 'amount_invalid', index: 0 }
	);
	assert.deepEqual(
		validateExpenseTenders([{ payment_method_id: 'pm-1', amount: '0' }], 2000n),
		{ ok: false, error: 'amount_positive', index: 0 }
	);
	assert.deepEqual(
		validateExpenseTenders([{ payment_method_id: 'pm-1', amount: '-5.00' }], 2000n),
		{ ok: false, error: 'amount_positive', index: 0 }
	);
	assert.deepEqual(
		validateExpenseTenders(
			[
				{ payment_method_id: 'pm-1', amount: '10.01' },
				{ payment_method_id: 'pm-2', amount: '10.00' }
			],
			2000n
		),
		{ ok: false, error: 'exceeds_max' }
	);
	const tooMany = Array.from({ length: MAX_EXPENSE_TENDERS + 1 }, (_, index) => ({
		payment_method_id: `pm-${index}`,
		amount: '1.00'
	}));
	assert.deepEqual(validateExpenseTenders(tooMany, 100000n), {
		ok: false,
		error: 'too_many'
	});
});

test('isInvertedDateRange flags only a fully specified range whose start is after its end', () => {
	assert.equal(isInvertedDateRange('2026-01-01', '2026-01-31'), false);
	assert.equal(isInvertedDateRange('2026-12-31', '2026-01-01'), true);
	assert.equal(isInvertedDateRange('2026-02-01', '2026-02-01'), false);
	assert.equal(isInvertedDateRange('2026-02-02', '2026-02-01'), true);
	assert.equal(isInvertedDateRange(' 2026-02-02 ', ' 2026-02-01 '), true);
	assert.equal(isInvertedDateRange('\t\n', '2026-01-01'), false);
	assert.equal(isInvertedDateRange('', '2026-02-01'), false);
	assert.equal(isInvertedDateRange('2026-02-02', ''), false);
	assert.equal(isInvertedDateRange(null, '2026-02-01'), false);
	assert.equal(isInvertedDateRange(null, null), false);
	assert.equal(isInvertedDateRange(undefined, '2026-01-01'), false);
	assert.equal(isInvertedDateRange(undefined, undefined), false);
	assert.equal(isInvertedDateRange('2026-02-02', ' 2026-02-01 '), true);
});

test('activeMethodsForWallet keeps only active methods belonging to that wallet', () => {
	const methods = [
		{ id: 'm1', wallet_id: 'w1', is_active: true },
		{ id: 'm2', wallet_id: 'w1', is_active: false },
		{ id: 'm3', wallet_id: 'w2', is_active: true },
		{ id: 'm4', wallet_id: 'w1', is_active: true }
	];
	assert.deepEqual(
		activeMethodsForWallet(methods, 'w1').map((method) => method.id),
		['m1', 'm4']
	);
	assert.deepEqual(activeMethodsForWallet(methods, 'w2').map((method) => method.id), ['m3']);
	assert.deepEqual(activeMethodsForWallet(methods, 'w9'), []);
	assert.deepEqual(activeMethodsForWallet([], 'w1'), []);
});

test('activeMethodsForWallet preserves API order and passes through extra fields', () => {
	const methods = [
		{ id: 'm3', wallet_id: 'w1', is_active: true, name: 'Cash box' },
		{ id: 'm1', wallet_id: 'w1', is_active: false, name: 'Inactive box' },
		{ id: 'm2', wallet_id: 'w2', is_active: true, name: 'Other wallet box' },
		{ id: 'm0', wallet_id: 'w1', is_active: true, name: 'Second box' }
	];
	assert.deepEqual(activeMethodsForWallet(methods, 'w1'), [
		{ id: 'm3', wallet_id: 'w1', is_active: true, name: 'Cash box' },
		{ id: 'm0', wallet_id: 'w1', is_active: true, name: 'Second box' }
	]);
	assert.deepEqual(activeMethodsForWallet([], 'w1'), []);
	assert.deepEqual(
		activeMethodsForWallet([{ id: 'x', wallet_id: 'w1', is_active: false }], 'w1'),
		[]
	);
});

test('walletMovementExpenseSource resolves non-blank expense ids into expense sources', () => {
	assert.deepEqual(walletMovementExpenseSource({ expense_id: 'exp-1' }), {
		kind: 'expense',
		id: 'exp-1'
	});
	assert.deepEqual(walletMovementExpenseSource({ expense_id: 'exp-42' }), {
		kind: 'expense',
		id: 'exp-42'
	});
	assert.deepEqual(walletMovementExpenseSource({ expense_id: '  exp-2  ' }), {
		kind: 'expense',
		id: 'exp-2'
	});
	assert.deepEqual(walletMovementExpenseSource({ expense_id: ' exp-43 ' }), {
		kind: 'expense',
		id: 'exp-43'
	});
	assert.equal(walletMovementExpenseSource({ expense_id: null }), null);
	assert.equal(walletMovementExpenseSource({ expense_id: undefined }), null);
	assert.equal(walletMovementExpenseSource({ expense_id: '   ' }), null);
	assert.equal(walletMovementExpenseSource({ expense_id: '\t\n' }), null);
	assert.equal(walletMovementExpenseSource({}), null);
});

test('validateExpenseTenders accepts deferred partial payments and exact full split', () => {
	const partial = validateExpenseTenders(
		[{ payment_method_id: 'pm-1', amount: '40.00' }],
		10000n,
		{ required: true }
	);
	assert.deepEqual(partial, {
		ok: true,
		totalCents: 4000n,
		total: '40.00',
		tenders: [{ payment_method_id: 'pm-1', amount: '40.00' }]
	});

	const fullSplit = validateExpenseTenders(
		[
			{ payment_method_id: 'pm-1', amount: '60.00' },
			{ payment_method_id: 'pm-2', amount: '40.00' }
		],
		10000n,
		{ required: true }
	);
	assert.deepEqual(fullSplit, {
		ok: true,
		totalCents: 10000n,
		total: '100.00',
		tenders: [
			{ payment_method_id: 'pm-1', amount: '60.00' },
			{ payment_method_id: 'pm-2', amount: '40.00' }
		]
	});
});
