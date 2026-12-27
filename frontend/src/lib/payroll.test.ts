/**
 * Unit tests for the pure Payroll workspace helpers. The server remains the
 * only validator and source of truth; these rules keep the browser previews,
 * badges, and form payloads aligned with the API contract.
 */

import assert from 'node:assert/strict';
import { test } from 'node:test';

import type { PayrollTenderInput } from './api/client.ts';
import {
	MAX_PAYROLL_TENDERS,
	PAY_FREQUENCIES,
	PAYROLL_SETTLEMENT_ITEM_KINDS,
	PAYROLL_SETTLEMENT_STATUSES,
	buildPayrollLedgerQuery,
	buildPayrollProfileListQuery,
	buildPayrollProfileUpdatePatch,
	buildPayrollSettlementListQuery,
	calculatePayrollSettlementTotals,
	canEditPayrollSettlementMetadata,
	canPayPayrollSettlement,
	canVoidPayrollSettlement,
	isPayrollSettlementOpen,
	isPayrollSettlementOverdue,
	parsePayFrequency,
	parsePayrollSettlementItemKind,
	parsePayrollSettlementStatus,
	payrollSettlementStatusLabelKey,
	payrollSettlementStatusTone,
	popPayrollCursor,
	pushPayrollCursor,
	summarizePayrollBalances,
	validatePayrollProfileForm,
	validatePayrollProfilePayment,
	validatePayrollSettlementForm,
	validatePayrollSettlementPayment,
	validatePayrollTenders
} from './payroll.ts';

function tender(
	payment_method_id: string,
	amount: string,
	extra: Partial<PayrollTenderInput> = {}
): PayrollTenderInput {
	return { payment_method_id, amount, ...extra };
}

function tooManyTenders(): PayrollTenderInput[] {
	return Array.from({ length: MAX_PAYROLL_TENDERS + 1 }, (_, index) =>
		tender(`pm-${index}`, '1.00')
	);
}

test('payroll statuses, frequencies, and item kinds parse only known wire values', () => {
	for (const status of PAYROLL_SETTLEMENT_STATUSES) {
		assert.equal(parsePayrollSettlementStatus(status), status);
	}
	for (const bad of [undefined, null, '', 'all', 'PENDING', 'unknown']) {
		assert.equal(parsePayrollSettlementStatus(bad), undefined);
	}
	for (const frequency of PAY_FREQUENCIES) {
		assert.equal(parsePayFrequency(frequency), frequency);
	}
	for (const bad of [undefined, null, '', 'yearly', 'Monthly']) {
		assert.equal(parsePayFrequency(bad), undefined);
	}
	for (const kind of PAYROLL_SETTLEMENT_ITEM_KINDS) {
		assert.equal(parsePayrollSettlementItemKind(kind), kind);
	}
	for (const bad of [undefined, null, '', 'bonus', 'Addition']) {
		assert.equal(parsePayrollSettlementItemKind(bad), undefined);
	}
});

test('payroll cursor stack navigates forward and back without offset drift', () => {
	assert.deepEqual(popPayrollCursor([]), null);
	const first = pushPayrollCursor([], null);
	assert.deepEqual(first, [null]);
	const second = pushPayrollCursor(first, 'cursor-page-2');
	assert.deepEqual(second, [null, 'cursor-page-2']);
	const backToPage2 = popPayrollCursor(second);
	assert.deepEqual(backToPage2, { stack: [null], beforeId: 'cursor-page-2' });
	const backToPage1 = popPayrollCursor(backToPage2!.stack);
	assert.deepEqual(backToPage1, { stack: [], beforeId: null });
	assert.deepEqual(popPayrollCursor(backToPage1!.stack), null);
	assert.deepEqual(first, [null]);
});

test('query builders omit blanks and encode every filter', () => {
	assert.equal(buildPayrollSettlementListQuery({}), '');
	assert.equal(
		buildPayrollSettlementListQuery({
			q: '   ',
			payroll_profile_id: '',
			date_from: ' ',
			date_to: '',
			before_id: '\t'
		}),
		''
	);
	assert.equal(
		buildPayrollSettlementListQuery({
			q: '  ana & pay  ',
			payroll_profile_id: ' profile-1 ',
			status: 'partial',
			overdue_only: false,
			date_from: '2026-01-01',
			date_to: '2026-01-31',
			limit: 25,
			before_id: 'cursor/1'
		}),
		'?q=ana+%26+pay&payroll_profile_id=profile-1&status=partial&overdue_only=false&date_from=2026-01-01&date_to=2026-01-31&limit=25&before_id=cursor%2F1'
	);
	assert.equal(buildPayrollSettlementListQuery({ overdue_only: true }), '?overdue_only=true');
	assert.equal(buildPayrollSettlementListQuery({ limit: 0 }), '');
	assert.equal(buildPayrollSettlementListQuery({ limit: -3 }), '');

	assert.equal(buildPayrollProfileListQuery(), '');
	assert.equal(buildPayrollProfileListQuery({ q: '  ', include_inactive: false }), '');
	assert.equal(
		buildPayrollProfileListQuery({ q: '  Ana  ', include_inactive: true }),
		'?q=Ana&include_inactive=true'
	);
	assert.equal(buildPayrollLedgerQuery(), '');
	assert.equal(buildPayrollLedgerQuery({ limit: 0, before_id: ' ' }), '');
	assert.equal(
		buildPayrollLedgerQuery({ limit: 50, before_id: ' line-1 ' }),
		'?limit=50&before_id=line-1'
	);
});

test('calculatePayrollSettlementTotals sums base and adjustments in exact cents', () => {
	assert.deepEqual(
		calculatePayrollSettlementTotals('0.10', [
			{ kind: 'addition', amount: '0.20' },
			{ kind: 'addition', amount: '249.70' },
			{ kind: 'deduction', amount: '100.05' }
		]),
		{ base: '0.10', additionsTotal: '249.90', deductionsTotal: '100.05', netTotal: '149.95' }
	);
	assert.deepEqual(
		calculatePayrollSettlementTotals('12345678901234.56', [
			{ kind: 'addition', amount: '0.01' },
			{ kind: 'deduction', amount: '0.02' }
		]),
		{
			base: '12345678901234.56',
			additionsTotal: '0.01',
			deductionsTotal: '0.02',
			netTotal: '12345678901234.55'
		}
	);
	assert.deepEqual(
		calculatePayrollSettlementTotals('10,00', [{ kind: 'deduction', amount: '25.00' }]),
		{ base: '10.00', additionsTotal: '0.00', deductionsTotal: '25.00', netTotal: '-15.00' }
	);
	assert.deepEqual(calculatePayrollSettlementTotals('0', []), {
		base: '0.00',
		additionsTotal: '0.00',
		deductionsTotal: '0.00',
		netTotal: '0.00'
	});
	for (const [baseAmount, items] of [
		['', []],
		['abc', []],
		['100.00', [{ kind: 'addition', amount: '1.234' }]],
		['100.00', [{ kind: 'deduction', amount: '  ' }]]
	] as const) {
		assert.equal(
			calculatePayrollSettlementTotals(
				baseAmount,
				items as ReadonlyArray<{ kind: 'addition' | 'deduction'; amount: string }>
			),
			null
		);
	}
});

test('validatePayrollProfileForm normalizes create fields and enforces all rules', () => {
	assert.deepEqual(
		validatePayrollProfileForm({
			user_id: ' user-1 ',
			pay_frequency: ' monthly ',
			base_salary: '1500,5'
		}),
		{
			ok: true,
			payload: {
				user_id: 'user-1',
				pay_frequency: 'monthly',
				base_salary: '1500.50'
			}
		}
	);
	assert.deepEqual(
		validatePayrollProfileForm({
			user_id: 'user-1',
			pay_frequency: 'biweekly',
			base_salary: '0',
			hire_date: ' 2026-02-28 ',
			note: '  Payroll note  '
		}),
		{
			ok: true,
			payload: {
				user_id: 'user-1',
				pay_frequency: 'biweekly',
				base_salary: '0.00',
				hire_date: '2026-02-28',
				note: 'Payroll note'
			}
		}
	);
	assert.deepEqual(
		validatePayrollProfileForm({
			user_id: 'user-1',
			pay_frequency: 'weekly',
			base_salary: '10.00',
			hire_date: '   ',
			note: '   '
		}),
		{ ok: true, payload: { user_id: 'user-1', pay_frequency: 'weekly', base_salary: '10.00' } }
	);

	const errorCases: ReadonlyArray<
		[Parameters<typeof validatePayrollProfileForm>[0], string]
	> = [
		[{ user_id: ' ', pay_frequency: 'monthly', base_salary: '1' }, 'user_required'],
		[{ user_id: 'u', pay_frequency: ' ', base_salary: '1' }, 'frequency_required'],
		[{ user_id: 'u', pay_frequency: 'yearly', base_salary: '1' }, 'frequency_invalid'],
		[{ user_id: 'u', pay_frequency: 'monthly', base_salary: ' ' }, 'base_salary_required'],
		[{ user_id: 'u', pay_frequency: 'monthly', base_salary: '1.234' }, 'base_salary_invalid'],
		[{ user_id: 'u', pay_frequency: 'monthly', base_salary: 'abc' }, 'base_salary_invalid'],
		[
			{ user_id: 'u', pay_frequency: 'monthly', base_salary: '1,000.00' },
			'base_salary_invalid'
		],
		[{ user_id: 'u', pay_frequency: 'monthly', base_salary: '-0.01' }, 'base_salary_negative'],
		[
			{ user_id: 'u', pay_frequency: 'monthly', base_salary: '1', hire_date: '2026-02-30' },
			'hire_date_invalid'
		],
		[
			{ user_id: 'u', pay_frequency: 'monthly', base_salary: '1', hire_date: 'not-a-date' },
			'hire_date_invalid'
		],
		[
			{ user_id: 'u', pay_frequency: 'monthly', base_salary: '1', note: 'x'.repeat(501) },
			'note_too_long'
		]
	];
	for (const [draft, error] of errorCases) {
		assert.deepEqual(validatePayrollProfileForm(draft), { ok: false, error });
	}
});

test('buildPayrollProfileUpdatePatch returns a minimal tri-state PATCH', () => {
	const initial = {
		pay_frequency: 'monthly' as const,
		base_salary: '1500.00',
		hire_date: '2026-01-10',
		note: 'First note',
		is_active: true
	};
	assert.deepEqual(
		buildPayrollProfileUpdatePatch(initial, {
			pay_frequency: ' monthly ',
			base_salary: '1500,0',
			hire_date: ' 2026-01-10 ',
			note: ' First note ',
			is_active: true
		}),
		{ ok: true, patch: null }
	);
	assert.deepEqual(
		buildPayrollProfileUpdatePatch(initial, {
			pay_frequency: 'weekly',
			base_salary: '1600,5',
			hire_date: '2026-02-01',
			note: '  Updated note  ',
			is_active: false
		}),
		{
			ok: true,
			patch: {
				pay_frequency: 'weekly',
				base_salary: '1600.50',
				hire_date: '2026-02-01',
				note: 'Updated note',
				is_active: false
			}
		}
	);
	assert.deepEqual(buildPayrollProfileUpdatePatch(initial, { hire_date: null, note: '   ' }), {
		ok: true,
		patch: { hire_date: null, note: null }
	});
	assert.deepEqual(
		buildPayrollProfileUpdatePatch(
			{ pay_frequency: 'daily', base_salary: '0.00', hire_date: null, note: null },
			{ base_salary: undefined, note: undefined, hire_date: undefined }
		),
		{ ok: true, patch: null }
	);
	for (const [draft, error] of [
		[{ pay_frequency: 'yearly' }, 'frequency_invalid'],
		[{ base_salary: '-1' }, 'base_salary_negative'],
		[{ hire_date: '2026-02-30' }, 'hire_date_invalid'],
		[{ note: 'x'.repeat(501) }, 'note_too_long']
	] as const) {
		assert.deepEqual(buildPayrollProfileUpdatePatch(initial, draft), {
			ok: false,
			error
		});
	}
});

test('validatePayrollTenders canonicalizes split tenders and enforces every rule', () => {
	assert.deepEqual(
		validatePayrollTenders(
			[
				tender(' pm-1 ', '120,5', { reference_number: '  TRX-1 ', note: '  terminal 2 ' }),
				tender('pm-2', '79.50')
			],
			20000n
		),
		{
			ok: true,
			totalCents: 20000n,
			total: '200.00',
			tenders: [
				{ payment_method_id: 'pm-1', amount: '120.50', reference_number: 'TRX-1', note: 'terminal 2' },
				{ payment_method_id: 'pm-2', amount: '79.50' }
			]
		}
	);
	assert.deepEqual(validatePayrollTenders([], 0n), {
		ok: true,
		totalCents: 0n,
		total: '0.00',
		tenders: []
	});
	assert.deepEqual(validatePayrollTenders([], 0n, { required: true }), {
		ok: false,
		error: 'required'
	});
	assert.deepEqual(validatePayrollTenders([tender('pm-1', '999999.99')], null), {
		ok: true,
		totalCents: 99999999n,
		total: '999999.99',
		tenders: [{ payment_method_id: 'pm-1', amount: '999999.99' }]
	});

	const cases: ReadonlyArray<
		[PayrollTenderInput[], bigint, { ok: false; error: string; index?: number }]
	> = [
		[[tender('  ', '10.00')], 2000n, { ok: false, error: 'method_required', index: 0 }],
		[
			[tender('pm-1', '10.00'), tender('pm-2', '   ')],
			2000n,
			{ ok: false, error: 'amount_required', index: 1 }
		],
		[[tender('pm-1', '1.234')], 2000n, { ok: false, error: 'amount_invalid', index: 0 }],
		[[tender('pm-1', 'abc')], 2000n, { ok: false, error: 'amount_invalid', index: 0 }],
		[[tender('pm-1', '0')], 2000n, { ok: false, error: 'amount_positive', index: 0 }],
		[[tender('pm-1', '-5.00')], 2000n, { ok: false, error: 'amount_positive', index: 0 }],
		[
			[tender('pm-1', '10.01'), tender('pm-2', '10.00')],
			2000n,
			{ ok: false, error: 'exceeds_max' }
		],
		[tooManyTenders(), 100000n, { ok: false, error: 'too_many' }]
	];
	for (const [tenders, max, expected] of cases) {
		assert.deepEqual(validatePayrollTenders(tenders, max), expected);
	}
});

test('validatePayrollSettlementForm builds a normalized create payload and preview', () => {
	const result = validatePayrollSettlementForm(
		{
			payroll_profile_id: ' profile-1 ',
			period_start: '2026-01-01',
			period_end: '2026-01-31',
			settlement_date: '2026-02-01',
			due_date: '2026-02-10',
			base_amount: '1500',
			items: [
				{ kind: 'addition', label: '  Bonus  ', amount: '300' },
				{ kind: 'deduction', label: ' Advance ', amount: '150,00' }
			],
			note: '  February payroll  ',
			apply_advances: true,
			tenders: [
				tender('pm-1', '1000', { reference_number: '  REF-1 ' }),
				tender('pm-2', '450.00')
			]
		},
		{ advance_credit: '200.00' }
	);
	assert.deepEqual(result, {
		ok: true,
		payload: {
			payroll_profile_id: 'profile-1',
			period_start: '2026-01-01',
			period_end: '2026-01-31',
			settlement_date: '2026-02-01',
			due_date: '2026-02-10',
			base_amount: '1500.00',
			items: [
				{ kind: 'addition', label: 'Bonus', amount: '300.00' },
				{ kind: 'deduction', label: 'Advance', amount: '150.00' }
			],
			note: 'February payroll',
			apply_advances: true,
			tenders: [
				{ payment_method_id: 'pm-1', amount: '1000.00', reference_number: 'REF-1' },
				{ payment_method_id: 'pm-2', amount: '450.00' }
			]
		},
		totals: {
			base: '1500.00',
			additionsTotal: '300.00',
			deductionsTotal: '150.00',
			netTotal: '1650.00'
		},
		advanceAppliedCents: 20000n,
		remainingAfterAdvancesCents: 145000n,
		remainingAfterAdvances: '1450.00',
		tenderTotalCents: 145000n,
		remainingAfterTendersCents: 0n,
		remainingAfterTenders: '0.00'
	});
});

test('validatePayrollSettlementForm falls back to the profile base and honors apply_advances', () => {
	assert.deepEqual(
		validatePayrollSettlementForm(
			{ payroll_profile_id: 'profile-1', period_start: '2026-02-01', period_end: '2026-02-28' },
			{ profile_base_salary: '1200.00' }
		),
		{
			ok: true,
			payload: {
				payroll_profile_id: 'profile-1',
				period_start: '2026-02-01',
				period_end: '2026-02-28',
				apply_advances: true
			},
			totals: {
				base: '1200.00',
				additionsTotal: '0.00',
				deductionsTotal: '0.00',
				netTotal: '1200.00'
			},
			advanceAppliedCents: 0n,
			remainingAfterAdvancesCents: 120000n,
			remainingAfterAdvances: '1200.00',
			tenderTotalCents: 0n,
			remainingAfterTendersCents: 120000n,
			remainingAfterTenders: '1200.00'
		}
	);
	const withoutAdvances = validatePayrollSettlementForm(
		{
			payroll_profile_id: 'profile-1',
			period_start: '2026-02-01',
			period_end: '2026-02-28',
			base_amount: '1000.00',
			apply_advances: false,
			tenders: [tender('pm-1', '1000.00')]
		},
		{ advance_credit: '400.00' }
	);
	assert.equal(withoutAdvances.ok, true);
	if (withoutAdvances.ok) {
		assert.equal(withoutAdvances.advanceAppliedCents, 0n);
		assert.equal(withoutAdvances.remainingAfterAdvancesCents, 100000n);
		assert.equal(withoutAdvances.remainingAfterTendersCents, 0n);
		assert.equal(withoutAdvances.payload.apply_advances, false);
	}
});

test('validatePayrollSettlementForm rejects invalid profiles, periods, dates, amounts, items, notes, and tenders', () => {
	const base = {
		payroll_profile_id: 'profile-1',
		period_start: '2026-01-01',
		period_end: '2026-01-31',
		base_amount: '1000.00'
	};
	const invalid: ReadonlyArray<
		[Record<string, unknown>, string, number?]
	> = [
		[{ ...base, payroll_profile_id: ' ' }, 'profile_required'],
		[{ ...base, period_start: ' ' }, 'period_start_required'],
		[{ ...base, period_end: '' }, 'period_end_required'],
		[{ ...base, period_start: '2026-02-30' }, 'period_date_invalid'],
		[{ ...base, period_end: '2025-12-31' }, 'period_reversed'],
		[{ ...base, settlement_date: 'bad' }, 'settlement_date_invalid'],
		[{ ...base, due_date: 'bad' }, 'due_date_invalid'],
		[{ ...base, settlement_date: '2026-02-10', due_date: '2026-02-09' }, 'due_before_settlement'],
		[{ ...base, base_amount: ' ' }, 'base_amount_required'],
		[{ ...base, base_amount: '1.234' }, 'base_amount_invalid'],
		[{ ...base, base_amount: '-1' }, 'base_amount_negative'],
		[{ ...base, items: [{ kind: 'addition', label: ' ', amount: '10.00' }] }, 'item_label_required', 0],
		[
			{ ...base, items: [{ kind: 'addition', label: 'x'.repeat(201), amount: '10.00' }] },
			'item_label_too_long',
			0
		],
		[{ ...base, items: [{ kind: 'deduction', label: 'Tax', amount: ' ' }] }, 'item_amount_required', 0],
		[
			{ ...base, items: [{ kind: 'deduction', label: 'Tax', amount: '1.234' }] },
			'item_amount_invalid',
			0
		],
		[
			{ ...base, items: [{ kind: 'deduction', label: 'Tax', amount: '0' }] },
			'item_amount_not_positive',
			0
		],
		[
			{
				...base,
				base_amount: '100.00',
				items: [{ kind: 'deduction', label: 'Tax', amount: '100.00' }]
			},
			'net_total_not_positive'
		],
		[{ ...base, note: 'x'.repeat(501) }, 'note_too_long'],
		[{ ...base, tenders: tooManyTenders() }, 'too_many_tenders'],
		[{ ...base, tenders: [tender(' ', '10.00')] }, 'tender_method_required', 0],
		[{ ...base, tenders: [tender('pm-1', ' ')] }, 'tender_amount_required', 0],
		[{ ...base, tenders: [tender('pm-1', '1.234')] }, 'tender_amount_invalid', 0],
		[{ ...base, tenders: [tender('pm-1', '0')] }, 'tender_amount_positive', 0],
		[{ ...base, idempotency_key: 'x'.repeat(101) }, 'idempotency_key_too_long']
	];
	for (const [draft, error, index] of invalid) {
		assert.deepEqual(
			validatePayrollSettlementForm(draft as never),
			index === undefined ? { ok: false, error } : { ok: false, error, index }
		);
	}
	assert.equal(
		validatePayrollSettlementForm({ ...base, period_end: '2026-01-01' }).ok,
		true,
		'a one-day period is valid'
	);
	assert.equal(
		validatePayrollSettlementForm({
			...base,
			settlement_date: '2026-02-10',
			due_date: '2026-02-10'
		}).ok,
		true,
		'due date equal to settlement date is valid'
	);
	assert.deepEqual(
		validatePayrollSettlementForm(
			{ ...base, tenders: [tender('pm-1', '801.00')] },
			{ advance_credit: '200.00' }
		),
		{ ok: false, error: 'tenders_exceed_remaining' }
	);
	assert.equal(
		validatePayrollSettlementForm(
			{ ...base, tenders: [tender('pm-1', '800.00')] },
			{ advance_credit: '200.00' }
		).ok,
		true,
		'tenders equal to the remaining balance are accepted'
	);
	assert.deepEqual(
		validatePayrollSettlementForm(base, { advance_credit: 'not-a-number' }),
		{ ok: false, error: 'advance_credit_invalid' }
	);
});

test('validatePayrollSettlementPayment applies advances and validates tenders up to the remainder', () => {
	assert.deepEqual(
		validatePayrollSettlementPayment(
			{ apply_advances: true },
			{ outstanding_total: '500.00', advance_credit: '300.00', status: 'pending' }
		),
		{
			ok: true,
			payload: { apply_advances: true },
			appliedAdvanceCents: 30000n,
			remainingAfterAdvancesCents: 20000n,
			remainingAfterAdvances: '200.00',
			tenderTotalCents: 0n,
			remainingAfterPaymentCents: 20000n,
			remainingAfterPayment: '200.00'
		}
	);
	assert.deepEqual(
		validatePayrollSettlementPayment(
			{
				apply_advances: true,
				tenders: [tender('pm-1', '120'), tender('pm-2', '80.00')],
				note: '  Final payment  ',
				idempotency_key: '  key-1  '
			},
			{ outstanding_total: '500.00', advance_credit: '300.00', status: 'partial' }
		),
		{
			ok: true,
			payload: {
				apply_advances: true,
				tenders: [
					{ payment_method_id: 'pm-1', amount: '120.00' },
					{ payment_method_id: 'pm-2', amount: '80.00' }
				],
				note: 'Final payment',
				idempotency_key: 'key-1'
			},
			appliedAdvanceCents: 30000n,
			remainingAfterAdvancesCents: 20000n,
			remainingAfterAdvances: '200.00',
			tenderTotalCents: 20000n,
			remainingAfterPaymentCents: 0n,
			remainingAfterPayment: '0.00'
		}
	);
	const tendersOnly = validatePayrollSettlementPayment(
		{ tenders: [tender('pm-1', '100.00')] },
		{ outstanding_total: '100.00', advance_credit: '50.00', status: 'pending' }
	);
	assert.equal(tendersOnly.ok, true);
	if (tendersOnly.ok) {
		assert.deepEqual(tendersOnly.payload, {
			apply_advances: false,
			tenders: [{ payment_method_id: 'pm-1', amount: '100.00' }]
		});
		assert.equal(tendersOnly.appliedAdvanceCents, 0n);
	}
});

test('validatePayrollSettlementPayment rejects invalid settlement states and input', () => {
	const context = {
		outstanding_total: '100.00',
		advance_credit: '0.00',
		status: 'pending' as const
	};
	const cases: ReadonlyArray<
		[
			Parameters<typeof validatePayrollSettlementPayment>[0],
			Parameters<typeof validatePayrollSettlementPayment>[1],
			string,
			number?
		]
	> = [
		[{ apply_advances: true }, { ...context, status: 'voided', is_voided: true }, 'settlement_voided'],
		[{ apply_advances: true }, { ...context, status: 'voided' }, 'settlement_voided'],
		[{ apply_advances: true }, { ...context, is_voided: true }, 'settlement_voided'],
		[{ apply_advances: true }, { ...context, status: 'paid' }, 'settlement_paid'],
		[{ apply_advances: true }, { ...context, outstanding_total: '0.00' }, 'settlement_paid'],
		[{}, context, 'payment_required'],
		[{ apply_advances: true }, context, 'no_advance_credit'],
		[{ tenders: tooManyTenders() }, context, 'too_many_tenders'],
		[{ tenders: [tender(' ', '10.00')] }, context, 'tender_method_required', 0],
		[{ tenders: [tender('pm-1', ' ')] }, context, 'tender_amount_required', 0],
		[{ tenders: [tender('pm-1', '1.234')] }, context, 'tender_amount_invalid', 0],
		[{ tenders: [tender('pm-1', '0')] }, context, 'tender_amount_positive', 0],
		[{ tenders: [tender('pm-1', '100.01')] }, context, 'tenders_exceed_remaining'],
		[
			{ tenders: [tender('pm-1', '80.01')], apply_advances: true },
			{ ...context, advance_credit: '20.00' },
			'tenders_exceed_remaining'
		],
		[
			{ tenders: [tender('pm-1', '10.00')], note: 'x'.repeat(501) },
			context,
			'note_too_long'
		],
		[
			{ tenders: [tender('pm-1', '10.00')], idempotency_key: 'x'.repeat(101) },
			context,
			'idempotency_key_too_long'
		],
		[
			{ apply_advances: true, idempotency_key: 'key-1' },
			{ ...context, advance_credit: '10.00' },
			'idempotency_key_requires_tender'
		]
	];
	for (const [draft, ctx, error, index] of cases) {
		assert.deepEqual(
			validatePayrollSettlementPayment(draft, ctx),
			index === undefined ? { ok: false, error } : { ok: false, error, index }
		);
	}
});

test('validatePayrollProfilePayment requires tenders and normalizes the advance payload', () => {
	assert.deepEqual(
		validatePayrollProfilePayment({
			tenders: [tender('pm-1', '100,5', { note: '  cash  ' }), tender('pm-2', '50.00')],
			apply_to_open_settlements: true,
			note: '  Advance  ',
			idempotency_key: '  key-1  '
		}),
		{
			ok: true,
			payload: {
				tenders: [
					{ payment_method_id: 'pm-1', amount: '100.50', note: 'cash' },
					{ payment_method_id: 'pm-2', amount: '50.00' }
				],
				apply_to_open_settlements: true,
				note: 'Advance',
				idempotency_key: 'key-1'
			},
			totalCents: 15050n,
			total: '150.50'
		}
	);
	const cases: ReadonlyArray<
		[Parameters<typeof validatePayrollProfilePayment>[0], string, number?]
	> = [
		[{ tenders: [] }, 'tenders_required'],
		[{ tenders: tooManyTenders() }, 'too_many_tenders'],
		[{ tenders: [tender(' ', '1.00')] }, 'tender_method_required', 0],
		[{ tenders: [tender('pm-1', ' ')] }, 'tender_amount_required', 0],
		[{ tenders: [tender('pm-1', '1.234')] }, 'tender_amount_invalid', 0],
		[{ tenders: [tender('pm-1', '0')] }, 'tender_amount_positive', 0],
		[{ tenders: [tender('pm-1', '10.00')], note: 'x'.repeat(501) }, 'note_too_long'],
		[
			{ tenders: [tender('pm-1', '10.00')], idempotency_key: 'x'.repeat(101) },
			'idempotency_key_too_long'
		]
	];
	for (const [draft, error, index] of cases) {
		assert.deepEqual(
			validatePayrollProfilePayment(draft),
			index === undefined ? { ok: false, error } : { ok: false, error, index }
		);
	}
});

test('payroll settlement status helpers expose tones, labels, openness, and overdue boundaries', () => {
	assert.equal(payrollSettlementStatusTone('pending'), 'outline');
	assert.equal(payrollSettlementStatusTone('partial'), 'default');
	assert.equal(payrollSettlementStatusTone('paid'), 'secondary');
	assert.equal(payrollSettlementStatusTone('voided'), 'destructive');
	assert.equal(payrollSettlementStatusLabelKey('pending'), 'enums.payrollSettlementStatus.pending');
	assert.equal(payrollSettlementStatusLabelKey('partial'), 'enums.payrollSettlementStatus.partial');
	assert.equal(payrollSettlementStatusLabelKey('paid'), 'enums.payrollSettlementStatus.paid');
	assert.equal(payrollSettlementStatusLabelKey('voided'), 'enums.payrollSettlementStatus.voided');

	const today = '2026-02-15';
	assert.equal(isPayrollSettlementOverdue({ status: 'pending', due_date: '2026-02-14' }, today), true);
	assert.equal(isPayrollSettlementOverdue({ status: 'partial', due_date: '2026-02-14' }, today), true);
	assert.equal(isPayrollSettlementOverdue({ status: 'pending', due_date: today }, today), false);
	assert.equal(isPayrollSettlementOverdue({ status: 'pending', due_date: '2026-02-16' }, today), false);
	assert.equal(isPayrollSettlementOverdue({ status: 'paid', due_date: '2026-02-14' }, today), false);
	assert.equal(isPayrollSettlementOverdue({ status: 'voided', due_date: '2026-02-14' }, today), false);
	assert.equal(isPayrollSettlementOverdue({ status: 'pending', due_date: null }, today), false);
	assert.equal(isPayrollSettlementOverdue({ status: 'pending' }, today), false);
	assert.equal(isPayrollSettlementOverdue({ status: 'pending', due_date: 'bad' }, today), false);

	assert.deepEqual(
		PAYROLL_SETTLEMENT_STATUSES.map((status) => [
			status,
			isPayrollSettlementOpen(status),
			canPayPayrollSettlement(status),
			canEditPayrollSettlementMetadata(status),
			canVoidPayrollSettlement(status)
		]),
		[
			['pending', true, true, true, true],
			['partial', true, true, true, true],
			['paid', false, false, true, true],
			['voided', false, false, false, false]
		]
	);
});

test('summarizePayrollBalances classifies payable, advance, and settled employees in exact cents', () => {
	assert.deepEqual(
		summarizePayrollBalances({
			payable_balance: '1250.50',
			advance_credit: '0.00',
			net_balance: '1250.50'
		}),
		{ payableCents: 125050n, advanceCents: 0n, netCents: 125050n, direction: 'payable' }
	);
	assert.deepEqual(
		summarizePayrollBalances({
			payable_balance: '0.00',
			advance_credit: '75.25',
			net_balance: '-75.25'
		}),
		{ payableCents: 0n, advanceCents: 7525n, netCents: -7525n, direction: 'advance' }
	);
	assert.deepEqual(
		summarizePayrollBalances({
			payable_balance: '12345678901234.56',
			advance_credit: '12345678901234.56',
			net_balance: '0.00'
		}),
		{
			payableCents: 1234567890123456n,
			advanceCents: 1234567890123456n,
			netCents: 0n,
			direction: 'settled'
		}
	);
	assert.equal(
		summarizePayrollBalances({
			payable_balance: 'not-a-number',
			advance_credit: '0.00',
			net_balance: '0.00'
		}),
		null
	);
});
