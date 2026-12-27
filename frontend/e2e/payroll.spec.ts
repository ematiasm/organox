import { randomUUID } from 'node:crypto';
import { expect, test, type Locator, type Page } from '@playwright/test';

function requiredEnv(name: string): string {
	const value = process.env[name];
	if (!value) {
		throw new Error(`Missing required environment variable: ${name}`);
	}
	return value;
}

function formatPayrollNumber(docNumber: number): string {
	return `PAY-${String(docNumber).padStart(6, '0')}`;
}

function addDays(isoDate: string, days: number): string {
	const date = new Date(`${isoDate}T00:00:00Z`);
	date.setUTCDate(date.getUTCDate() + days);
	return date.toISOString().slice(0, 10);
}

function formatMoneyText(value: string): string {
	const options = { minimumFractionDigits: 2, maximumFractionDigits: 2 };
	return new Intl.NumberFormat('en-US', options).format(Number(value));
}

function formatDateText(isoDate: string): string {
	const options = { month: 'short', day: 'numeric', year: 'numeric', timeZone: 'UTC' } as const;
	return new Intl.DateTimeFormat('en-US', options).format(new Date(`${isoDate}T00:00:00Z`));
}

function formatCount(value: number): string {
	return new Intl.NumberFormat('en-US').format(value);
}

function expectNoSensitiveText(text: string, forbidden: string[]): void {
	for (const value of forbidden) expect(text).not.toContain(value);
}

type WatchErrors = { pageErrors: string[]; consoleErrors: string[] };

function watchErrors(page: Page): WatchErrors {
	const pageErrors: string[] = [];
	const consoleErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));
	page.on('console', (msg) => {
		if (msg.type() === 'error') consoleErrors.push(`console.error: ${msg.text()}`);
	});
	return { pageErrors, consoleErrors };
}

async function login(page: Page, handle: string, secret: string): Promise<void> {
	await page.goto('/login');
	await page.locator('#username').fill(handle);
	await page.locator('#password').fill(secret);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);
}

async function postJson<T>(
	page: Page,
	path: string,
	data: unknown,
	expectedStatus = 201
): Promise<T> {
	const response = await page.request.post(path, { data });
	expect(response.status()).toBe(expectedStatus);
	return (await response.json()) as T;
}

type WalletSeed = { walletId: string; walletName: string; methodId: string; methodName: string };

async function seedWalletAndMethod(
	page: Page,
	stamp: string,
	opening = '500.00'
): Promise<WalletSeed> {
	const walletName = `E2E payroll wallet ${stamp}`;
	const methodName = `E2E payroll method ${stamp}`;
	const wallet = await postJson<{ id: string }>(
		page,
		'/api/v1/wallets',
		{ name: walletName },
		201
	);
	const method = await postJson<{ id: string }>(
		page,
		'/api/v1/payment-methods',
		{ name: methodName, wallet_id: wallet.id },
		201
	);
	await postJson<{ id: string }>(
		page,
		`/api/v1/wallets/${wallet.id}/movements`,
		{ kind: 'adjustment_in', amount: opening, note: `E2E opening ${stamp}` },
		201
	);
	return { walletId: wallet.id, walletName, methodId: method.id, methodName };
}

type SeededUser = { id: string; handle: string; secret: string; displayName: string };

async function createUser(
	page: Page,
	stamp: string,
	label: string
): Promise<SeededUser> {
	const handle = `e2e-${label.toLowerCase()}-${stamp}`;
	const displayName = `E2E ${label} ${stamp}`;
	const secret = `E2e${label}-${stamp}-Pass!`;
	const user = await postJson<{ id: string }>(
		page,
		'/api/v1/users',
		{ username: handle, display_name: displayName, password: secret, role: 'manager' },
		201
	);
	return { id: user.id, handle, secret, displayName };
}

async function chooseOption(page: Page, trigger: Locator, optionName: string): Promise<void> {
	await expect(trigger).toBeVisible();
	await trigger.click();
	await page.getByRole('option', { name: optionName, exact: true }).click();
}

type CreatedSettlementPayload = {
	id: string;
	doc_number: number;
	settlement_date: string;
	status: string;
	base_amount: string;
	additions_total: string;
	deductions_total: string;
	net_total: string;
	paid_total: string;
	outstanding_total: string;
	is_voided: boolean;
	payments: { id: string; doc_number: number; total: string; is_reversed: boolean }[];
	allocations: { id: string; amount: string; payment_doc_number?: number | null }[];
};

test('owner manages payroll profiles, advances, settlements, reversals, voids and ledger (S1-S4, S7)', async ({
	page
}) => {
	const ownerHandle = requiredEnv('E2E_USERNAME');
	const ownerSecret = requiredEnv('E2E_PASSWORD');
	const stamp = randomUUID().slice(0, 8);
	const errors = watchErrors(page);

	await login(page, ownerHandle, ownerSecret);
	const wallet = await seedWalletAndMethod(page, stamp, '1000.00');
	const staff = await createUser(page, stamp, 'Staff');

	await page.goto('/operations/payroll');
	await expect(page.getByRole('heading', { name: 'Payroll', level: 1 })).toBeVisible();
	await expect(page.getByRole('tab', { name: 'Settlements', exact: true })).toBeVisible();
	await expect(page.getByRole('tab', { name: 'Employees', exact: true })).toBeVisible();
	await page.getByRole('tab', { name: 'Employees', exact: true }).click();
	await expect(page).toHaveURL(/\/operations\/payroll\?tab=employees$/);

	// Create a payroll profile linked 1:1 to a user account.
	await page.getByTestId('new-payroll-profile-btn').click();
	const profileDialog = page
		.getByRole('dialog')
		.filter({ hasText: 'Create profile' })
		.first();
	await expect(profileDialog).toBeVisible();
	await chooseOption(
		page,
		profileDialog.locator('#payroll-profile-user'),
		`${staff.displayName} (@${staff.handle})`
	);
	await chooseOption(page, profileDialog.locator('#payroll-profile-frequency'), 'Biweekly');
	await profileDialog.locator('#payroll-profile-base-salary').fill('1250.00');
	await profileDialog.locator('#payroll-profile-hire-date').fill('2025-01-15');
	await profileDialog.locator('#payroll-profile-note').fill(`E2E profile note ${stamp}`);
	const createProfilePromise = page.waitForResponse(
		(res) =>
			res.url().endsWith('/api/v1/payroll/profiles') &&
			res.request().method() === 'POST'
	);
	await profileDialog.getByRole('button', { name: 'Create profile', exact: true }).click();
	const createProfileRes = await createProfilePromise;
	expect(createProfileRes.status()).toBe(201);
	const profile = (await createProfileRes.json()) as { id: string };
	await expect(profileDialog).toBeHidden();

	const profileRow = page
		.locator('tbody tr')
		.filter({ hasText: `@${staff.handle}` })
		.filter({ hasText: 'Open ledger' })
		.first();
	await expect(profileRow).toBeVisible();
	await expect(profileRow).toContainText(`@${staff.handle}`);
	await expect(profileRow).toContainText('Biweekly');
	await expect(profileRow).toContainText('1,250.00');
	await expect(profileRow).toContainText('Jan 15, 2025');
	await expect(profileRow).toContainText('Active');
	await expect(profileRow.locator('td').nth(6)).toHaveText('0.00');
	await expect(profileRow.locator('td').nth(7)).toHaveText('0.00');
	await expect(profileRow.locator('td').nth(8)).toContainText('0.00');
	await expect(profileRow.locator('td').nth(8)).toContainText('Settled');

	// Edit profile metadata and status (deactivate, then reactivate).
	await profileRow.getByRole('button', { name: 'Edit profile', exact: true }).click();
	const editDialog = page
		.getByRole('dialog')
		.filter({ hasText: 'Edit profile' })
		.first();
	await expect(editDialog).toBeVisible();
	await expect(editDialog.locator('#payroll-profile-base-salary')).toHaveValue('1250.00');
	await editDialog.locator('#payroll-profile-base-salary').fill('1300.00');
	await editDialog.locator('#payroll-profile-note').fill(`E2E profile updated ${stamp}`);
	await chooseOption(page, editDialog.locator('#payroll-profile-frequency'), 'Weekly');
	await editDialog.getByLabel('Profile active').uncheck();
	const patchProfilePromise = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/payroll/profiles/${profile.id}`) &&
			res.request().method() === 'PATCH'
	);
	await editDialog.getByRole('button', { name: 'Save changes', exact: true }).click();
	expect((await patchProfilePromise).status()).toBe(200);
	await expect(editDialog).toBeHidden();
	await expect(profileRow).toContainText('Inactive');
	await expect(profileRow).toContainText('Weekly');
	await expect(profileRow).toContainText('1,300.00');
	await expect(profileRow.locator('td').nth(6)).toHaveText('0.00');
	await expect(profileRow.locator('td').nth(7)).toHaveText('0.00');
	await expect(profileRow.locator('td').nth(8)).toContainText('Settled');

	await profileRow.getByRole('button', { name: 'Edit profile', exact: true }).click();
	await expect(editDialog).toBeVisible();
	await expect(editDialog.locator('#payroll-profile-base-salary')).toHaveValue('1300.00');
	await editDialog.getByLabel('Profile active').check();
	const reactivatePromise = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/payroll/profiles/${profile.id}`) &&
			res.request().method() === 'PATCH'
	);
	await editDialog.getByRole('button', { name: 'Save changes', exact: true }).click();
	expect((await reactivatePromise).status()).toBe(200);
	await expect(editDialog).toBeHidden();
	await expect(profileRow).toContainText('Active');

	// Record a salary advance (not applied to open settlements).
	await profileRow.getByRole('button', { name: 'Record advance', exact: true }).click();
	const advanceDialog = page
		.getByRole('dialog')
		.filter({ hasText: 'Record salary advance or payment on account' })
		.first();
	await expect(advanceDialog).toBeVisible();
	await expect(advanceDialog.locator('#payroll-advance-profile')).toContainText(
		staff.displayName
	);
	await chooseOption(
		page,
		advanceDialog.locator('button[id^="payroll-advance-tender-method-"]').first(),
		`${wallet.methodName} (${wallet.walletName})`
	);
	await advanceDialog
		.locator('input[id^="payroll-advance-tender-amount-"]')
		.first()
		.fill('200.00');
	await advanceDialog.locator('#payroll-advance-note').fill(`E2E advance note ${stamp}`);
	await expect(advanceDialog.getByLabel('Apply to open settlements')).not.toBeChecked();
	const advancePromise = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/payroll/profiles/${profile.id}/payments`) &&
			res.request().method() === 'POST'
	);
	await advanceDialog.getByRole('button', { name: 'Record advance', exact: true }).click();
	const advanceRes = await advancePromise;
	expect(advanceRes.status()).toBe(201);
	const advance = (await advanceRes.json()) as { advance_credit: string };
	expect(advance.advance_credit).toBe('200.00');
	await expect(advanceDialog).toContainText('Unallocated advance credit');
	await advanceDialog.getByRole('button', { name: 'Done', exact: true }).click();
	await expect(advanceDialog).toBeHidden();
	await expect(profileRow.locator('td').nth(7)).toHaveText('200.00');
	await expect(profileRow.locator('td').nth(8)).toContainText('-200.00');
	await expect(profileRow.locator('td').nth(8)).toContainText(
		'Employee holds advance credit'
	);

	// Employee ledger reflects the advance credit and payment entry.
	const firstLedgerPromise = page.waitForResponse(
		(res) =>
			res.url().includes(`/api/v1/payroll/profiles/${profile.id}/ledger`) &&
			res.request().method() === 'GET'
	);
	await profileRow.getByRole('button', { name: 'Open ledger', exact: true }).click();
	expect((await firstLedgerPromise).status()).toBe(200);
	const ledgerDrawer = page.locator('[data-slot="payroll-employee-ledger-drawer"]');
	await expect(ledgerDrawer).toBeVisible();
	await expect(ledgerDrawer.getByTestId('payroll-ledger-advance')).toContainText('200.00');
	await expect(ledgerDrawer.getByTestId('payroll-ledger-paid')).toContainText('200.00');
	await expect(ledgerDrawer.getByTestId('payroll-ledger-allocated')).toContainText('0.00');
	await expect(ledgerDrawer.getByTestId('payroll-ledger-net')).toContainText('-200.00');
	await expect(ledgerDrawer.getByTestId('payroll-ledger-entry-row')).toHaveCount(1);
	await expect(ledgerDrawer.getByTestId('payroll-ledger-entry-row').first()).toContainText(
		'Employee payment'
	);
	await ledgerDrawer.locator('footer').getByRole('button', { name: 'Close', exact: true }).click();
	await expect(ledgerDrawer).toBeHidden();

	// Create a settlement with base, manual adjustments, FIFO advance application, and an upfront tender.
	await page.getByTestId('new-payroll-settlement-btn').click();
	const createSettlementDialog = page
		.getByRole('dialog')
		.filter({ hasText: 'New payroll settlement' })
		.first();
	await expect(createSettlementDialog).toBeVisible();
	await chooseOption(
		page,
		createSettlementDialog.locator('#payroll-settlement-profile'),
		`${staff.displayName} · @${staff.handle}`
	);
	await createSettlementDialog.locator('#payroll-settlement-period-start').fill('2026-01-01');
	await createSettlementDialog.locator('#payroll-settlement-period-end').fill('2026-01-31');
	await createSettlementDialog.locator('#payroll-settlement-base').fill('1000.00');

	await createSettlementDialog.getByRole('button', { name: 'Add adjustment', exact: true }).click();
	await createSettlementDialog
		.locator('input[id^="payroll-adjustment-label-"]')
		.nth(0)
		.fill('Bonus');
	await createSettlementDialog
		.locator('input[id^="payroll-adjustment-amount-"]')
		.nth(0)
		.fill('100.00');

	await createSettlementDialog.getByRole('button', { name: 'Add adjustment', exact: true }).click();
	await chooseOption(
		page,
		createSettlementDialog.locator('button[id^="payroll-adjustment-kind-"]').nth(1),
		'Deduction'
	);
	await createSettlementDialog
		.locator('input[id^="payroll-adjustment-label-"]')
		.nth(1)
		.fill('Tax');
	await createSettlementDialog
		.locator('input[id^="payroll-adjustment-amount-"]')
		.nth(1)
		.fill('50.00');

	await expect(
		createSettlementDialog.getByLabel('Apply available advance credit')
	).toBeChecked();
	await createSettlementDialog.getByRole('button', { name: 'Add tender', exact: true }).click();
	await chooseOption(
		page,
		createSettlementDialog.locator('button[id^="payroll-settlement-tender-method-"]').first(),
		`${wallet.methodName} (${wallet.walletName})`
	);
	await createSettlementDialog
		.locator('input[id^="payroll-settlement-tender-amount-"]')
		.first()
		.fill('300.00');
	await createSettlementDialog.locator('#payroll-settlement-note').fill(`E2E settlement memo ${stamp}`);

	const createSettlementPromise = page.waitForResponse(
		(res) =>
			res.url().endsWith('/api/v1/payroll/settlements') &&
			res.request().method() === 'POST'
	);
	await createSettlementDialog
		.getByRole('button', { name: 'Create settlement', exact: true })
		.click();
	const createSettlementRes = await createSettlementPromise;
	expect(createSettlementRes.status()).toBe(201);
	const createdSettlement = (await createSettlementRes.json()) as CreatedSettlementPayload;
	expect(createdSettlement.net_total).toBe('1050.00');
	expect(createdSettlement.paid_total).toBe('500.00');
	expect(createdSettlement.outstanding_total).toBe('550.00');
	expect(createdSettlement.status).toBe('partial');
	expect(createdSettlement.allocations).toHaveLength(2);
	await expect(createSettlementDialog).toBeHidden();

	const settlementDoc = formatPayrollNumber(createdSettlement.doc_number);
	await page.getByRole('tab', { name: 'Settlements', exact: true }).click();
	await expect(page).toHaveURL(/\/operations\/payroll$/);
	const settlementRow = page.locator('tbody tr').filter({ hasText: settlementDoc }).first();
	await expect(settlementRow).toBeVisible();
	await expect(settlementRow).toContainText(staff.displayName);
	await expect(settlementRow.locator('td').nth(5)).toHaveText('1,050.00');
	await expect(settlementRow.locator('td').nth(6)).toHaveText('500.00');
	await expect(settlementRow.locator('td').nth(7)).toHaveText('550.00');
	await expect(settlementRow.locator('td').nth(8)).toContainText('Partially paid');

	// Open the settlement detail drawer and verify the breakdown and allocations.
	await settlementRow
		.getByRole('button', { name: `Open settlement: ${settlementDoc}` })
		.click();
	const detailDrawer = page.locator('[data-slot="payroll-settlement-detail-drawer"]');
	await expect(detailDrawer).toBeVisible();
	await expect(detailDrawer.getByTestId('payroll-settlement-doc-number')).toHaveText(
		settlementDoc
	);
	await expect(detailDrawer.getByTestId('payroll-settlement-status')).toHaveText(
		'Partially paid'
	);
	await expect(detailDrawer).toContainText('1,000.00');
	const itemRows = detailDrawer.getByTestId('payroll-settlement-item-row');
	await expect(itemRows).toHaveCount(2);
	await expect(itemRows.filter({ hasText: 'Bonus' })).toContainText('Addition');
	await expect(itemRows.filter({ hasText: 'Bonus' })).toContainText('100.00');
	await expect(itemRows.filter({ hasText: 'Tax' })).toContainText('Deduction');
	await expect(itemRows.filter({ hasText: 'Tax' })).toContainText('50.00');
	await expect(detailDrawer.getByTestId('payroll-settlement-net')).toHaveText('1,050.00');
	await expect(detailDrawer.getByTestId('payroll-settlement-paid')).toHaveText('500.00');
	await expect(detailDrawer.getByTestId('payroll-settlement-outstanding')).toHaveText(
		'550.00'
	);
	const allocationRows = detailDrawer.getByTestId('payroll-settlement-allocation-row');
	await expect(allocationRows).toHaveCount(2);
	await expect(allocationRows.filter({ hasText: '200.00' })).toContainText('Payment');
	await expect(allocationRows.filter({ hasText: '300.00' })).toContainText('Payment');

	// Edit settlement metadata (due date and note) via PATCH.
	const dueDate = addDays(createdSettlement.settlement_date, 10);
	const updatedNote = `E2E settlement memo updated ${stamp}`;
	await detailDrawer.getByTestId('edit-payroll-settlement-metadata').click();
	const metadataForm = detailDrawer.getByTestId('payroll-settlement-metadata-form');
	await expect(metadataForm).toBeVisible();
	await metadataForm.locator('#payroll-edit-due-date').fill(dueDate);
	await metadataForm.locator('#payroll-edit-note').fill(updatedNote);
	const metadataPromise = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/payroll/settlements/${createdSettlement.id}`) &&
			res.request().method() === 'PATCH'
	);
	await metadataForm.getByTestId('save-payroll-settlement-metadata').click();
	const metadataRes = await metadataPromise;
	expect(metadataRes.status()).toBe(200);
	const metadataBody = (await metadataRes.json()) as {
		due_date?: string | null;
		note?: string | null;
	};
	expect(metadataBody.due_date).toBe(dueDate);
	expect(metadataBody.note).toBe(updatedNote);
	await expect(metadataForm).toBeHidden();
	await expect(detailDrawer).toContainText(updatedNote);
	await expect(detailDrawer).toContainText(formatDateText(dueDate));

	// Record the remaining settlement payment and reach Paid.
	await detailDrawer.getByTestId('add-payroll-settlement-payment').click();
	const paymentForm = detailDrawer.getByTestId('payroll-settlement-payment-form');
	await expect(paymentForm).toBeVisible();
	await chooseOption(
		page,
		paymentForm.locator('button[id^="payroll-pay-method-"]').first(),
		`${wallet.methodName} (${wallet.walletName})`
	);
	await paymentForm.locator('input[id^="payroll-pay-amount-"]').first().fill('550.00');
	await paymentForm.locator('#payroll-pay-note').fill(`E2E settlement payout ${stamp}`);
	const settlementPayPromise = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/payroll/settlements/${createdSettlement.id}/payments`) &&
			res.request().method() === 'POST'
	);
	await paymentForm.getByTestId('submit-payroll-settlement-payment').click();
	const settlementPayRes = await settlementPayPromise;
	expect(settlementPayRes.status()).toBe(201);
	const paidSettlement = (await settlementPayRes.json()) as CreatedSettlementPayload;
	expect(paidSettlement.status).toBe('paid');
	expect(paidSettlement.paid_total).toBe('1050.00');
	expect(paidSettlement.outstanding_total).toBe('0.00');
	await expect(paymentForm).toBeHidden();
	await expect(detailDrawer.getByTestId('payroll-settlement-status')).toHaveText('Paid');
	await expect(detailDrawer.getByTestId('payroll-settlement-paid')).toHaveText('1,050.00');
	await expect(detailDrawer.getByTestId('payroll-settlement-outstanding')).toHaveText('0.00');

	// Reverse the 550 employee_payment and confirm the settlement reopens.
	const paymentRow = detailDrawer
		.getByTestId('payroll-settlement-payment-row')
		.filter({ hasText: '550.00' })
		.first();
	await expect(paymentRow).toBeVisible();
	await paymentRow.getByTestId('reverse-payroll-payment').click();
	const reversalDialog = page.locator('[data-slot="reversal-dialog"]');
	await expect(reversalDialog).toBeVisible();
	await reversalDialog.locator('#reversal-reason').fill('E2E reverse settlement payment');
	const reversePromise = page.waitForResponse(
		(res) =>
			/\/api\/v1\/payments\/[^/]+\/reverse$/.test(new URL(res.url()).pathname) &&
			res.request().method() === 'POST'
	);
	await reversalDialog.getByRole('button', { name: 'Confirm reversal', exact: true }).click();
	expect((await reversePromise).status()).toBe(200);
	await expect(reversalDialog).toBeHidden();
	await expect(detailDrawer.getByTestId('payroll-settlement-status')).toHaveText(
		'Partially paid'
	);
	await expect(detailDrawer.getByTestId('payroll-settlement-paid')).toHaveText('500.00');
	await expect(detailDrawer.getByTestId('payroll-settlement-outstanding')).toHaveText(
		'550.00'
	);
	await expect(paymentRow).toContainText('Reversed');

	// Void the settlement with allocated cash: the dialog warns cash returns to advance credit.
	await expect(detailDrawer.getByTestId('payroll-settlement-void-credit-hint')).toBeVisible();
	await detailDrawer.getByTestId('void-payroll-settlement-btn').click();
	const voidDialog = page.locator('[data-slot="payroll-settlement-void-dialog"]');
	await expect(voidDialog).toBeVisible();
	const voidHint = voidDialog.getByTestId('payroll-settlement-void-dialog-credit-hint');
	await expect(voidHint).toBeVisible();
	await expect(voidHint).toContainText(
		'Payments and advances already applied are not returned in cash: they become available employee advance credit.'
	);
	await voidDialog.locator('#payroll-void-reason').fill('E2E void settlement lifecycle');
	const voidPromise = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/payroll/settlements/${createdSettlement.id}/void`) &&
			res.request().method() === 'POST'
	);
	await voidDialog.getByTestId('confirm-void-payroll-settlement').click();
	expect((await voidPromise).status()).toBe(200);
	await expect(voidDialog).toBeHidden();
	await expect(detailDrawer.getByTestId('payroll-settlement-status')).toHaveText('Voided');
	await expect(detailDrawer.getByTestId('payroll-settlement-voided-indicator')).toBeVisible();
	await detailDrawer.locator('footer').getByRole('button', { name: 'Close', exact: true }).click();
	await expect(detailDrawer).toBeHidden();
	await expect(settlementRow).toContainText('Voided');

	// Previously allocated cash (300) plus the original advance (200) return as advance credit.
	await page.getByRole('tab', { name: 'Employees', exact: true }).click();
	await expect(page).toHaveURL(/\/operations\/payroll\?tab=employees$/);
	await expect(profileRow.locator('td').nth(7)).toHaveText('500.00');
	const secondLedgerPromise = page.waitForResponse(
		(res) =>
			res.url().includes(`/api/v1/payroll/profiles/${profile.id}/ledger`) &&
			res.request().method() === 'GET'
	);
	await profileRow.getByRole('button', { name: 'Open ledger', exact: true }).click();
	expect((await secondLedgerPromise).status()).toBe(200);
	await expect(ledgerDrawer).toBeVisible();
	await expect(ledgerDrawer.getByTestId('payroll-ledger-advance')).toContainText('500.00');
	await expect(ledgerDrawer.getByTestId('payroll-ledger-allocated')).toContainText('0.00');
	await expect(ledgerDrawer.getByTestId('payroll-ledger-paid')).toContainText('500.00');
	await expect(ledgerDrawer.getByTestId('payroll-ledger-net')).toContainText('-500.00');
	await expect(
		ledgerDrawer
			.getByTestId('payroll-ledger-settlement-link')
			.filter({ hasText: settlementDoc })
			.first()
	).toBeVisible();
	await ledgerDrawer.locator('footer').getByRole('button', { name: 'Close', exact: true }).click();
	await expect(ledgerDrawer).toBeHidden();

	expect(errors.pageErrors).toEqual([]);
	expect(errors.consoleErrors).toEqual([]);
});

test('owner reviews payroll summary and shared payment surfaces with drill-down and reversal (S5-S7)', async ({
	page
}) => {
	const ownerHandle = requiredEnv('E2E_USERNAME');
	const ownerSecret = requiredEnv('E2E_PASSWORD');
	const stamp = randomUUID().slice(0, 8);
	const errors = watchErrors(page);

	await login(page, ownerHandle, ownerSecret);

	const baselineRes = await page.request.get('/api/v1/expenses/summary');
	expect(baselineRes.status()).toBe(200);
	const baseline = (await baselineRes.json()) as {
		payroll: {
			accrued_total: string;
			paid_total: string;
			pending_total: string;
			unallocated_advances_total: string;
		};
		consolidated: { payroll_total: string };
	};

	const wallet = await seedWalletAndMethod(page, stamp, '500.00');
	const staff = await createUser(page, stamp, 'Employee');
	const profile = await postJson<{ id: string }>(
		page,
		'/api/v1/payroll/profiles',
		{
			user_id: staff.id,
			pay_frequency: 'monthly',
			base_salary: '1000.00',
			note: `E2E payroll profile memo ${stamp}`
		},
		201
	);
	const advance = await postJson<{ advance_credit: string }>(
		page,
		`/api/v1/payroll/profiles/${profile.id}/payments`,
		{
			tenders: [
				{
					payment_method_id: wallet.methodId,
					amount: '100.00',
					reference_number: `ADV-${stamp}`,
					note: `E2E advance tender memo ${stamp}`
				}
			],
			apply_to_open_settlements: false,
			note: `E2E advance memo ${stamp}`
		},
		201
	);
	expect(advance.advance_credit).toBe('100.00');

	const settlement = await postJson<CreatedSettlementPayload>(
		page,
		'/api/v1/payroll/settlements',
		{
			payroll_profile_id: profile.id,
			period_start: '2026-02-01',
			period_end: '2026-02-28',
			base_amount: '500.00',
			items: [
				{ kind: 'addition', label: 'Bonus', amount: '50.00' },
				{ kind: 'deduction', label: 'Tax', amount: '25.00' }
			],
			apply_advances: true,
			tenders: [
				{
					payment_method_id: wallet.methodId,
					amount: '200.00',
					reference_number: `REF-${stamp}`,
					note: `E2E tender memo ${stamp}`
				}
			],
			note: `E2E settlement memo ${stamp}`
		},
		201
	);
	expect(settlement.status).toBe('partial');
	expect(settlement.paid_total).toBe('300.00');
	expect(settlement.outstanding_total).toBe('225.00');
	const settlementDoc = formatPayrollNumber(settlement.doc_number);

	const unallocated = await postJson<{ advance_credit: string }>(
		page,
		`/api/v1/payroll/profiles/${profile.id}/payments`,
		{
			tenders: [{ payment_method_id: wallet.methodId, amount: '75.00' }],
			apply_to_open_settlements: false,
			note: `E2E unallocated memo ${stamp}`
		},
		201
	);
	expect(unallocated.advance_credit).toBe('75.00');

	const afterRes = await page.request.get('/api/v1/expenses/summary');
	expect(afterRes.status()).toBe(200);
	const summary = (await afterRes.json()) as {
		payroll: {
			settlement_count: number;
			accrued_total: string;
			paid_total: string;
			pending_total: string;
			unallocated_advances_total: string;
		};
		consolidated: {
			payroll_total: string;
			total_outflows: string;
		};
	};
	expect(
		Number(summary.payroll.accrued_total) - Number(baseline.payroll.accrued_total)
	).toBeCloseTo(525, 2);
	expect(
		Number(summary.payroll.paid_total) - Number(baseline.payroll.paid_total)
	).toBeCloseTo(300, 2);
	expect(
		Number(summary.payroll.pending_total) - Number(baseline.payroll.pending_total)
	).toBeCloseTo(225, 2);
	expect(
		Number(summary.payroll.unallocated_advances_total) -
			Number(baseline.payroll.unallocated_advances_total)
	).toBeCloseTo(75, 2);
	expect(
		Number(summary.consolidated.payroll_total) -
			Number(baseline.consolidated.payroll_total)
	).toBeCloseTo(525, 2);

	await page.goto('/operations/expenses?tab=summary');
	await expect(
		page.getByRole('heading', { name: 'Consolidated outflows summary', level: 2 })
	).toBeVisible();
	const summaryTab = page.getByTestId('expense-summary-tab');
	await expect(summaryTab).toBeVisible();
	await expect(summaryTab.getByTestId('summary-payroll-settlement-count')).toHaveText(
		formatCount(summary.payroll.settlement_count)
	);
	await expect(summaryTab.getByTestId('summary-payroll-accrued')).toHaveText(
		formatMoneyText(summary.payroll.accrued_total)
	);
	await expect(summaryTab.getByTestId('summary-payroll-paid')).toHaveText(
		formatMoneyText(summary.payroll.paid_total)
	);
	await expect(summaryTab.getByTestId('summary-payroll-pending')).toHaveText(
		formatMoneyText(summary.payroll.pending_total)
	);
	await expect(summaryTab.getByTestId('summary-payroll-unallocated-advances')).toHaveText(
		formatMoneyText(summary.payroll.unallocated_advances_total)
	);
	await expect(summaryTab.getByTestId('summary-payroll-total')).toHaveText(
		formatMoneyText(summary.consolidated.payroll_total)
	);
	await expect(summaryTab.getByTestId('summary-total-outflows')).toHaveText(
		formatMoneyText(summary.consolidated.total_outflows)
	);
	await expect(summaryTab.getByTestId('summary-open-payroll')).toHaveAttribute(
		'href',
		'/operations/payroll'
	);

	// Operational payments list shows the employee, linked PAY document, and reversal action.
	await page.goto('/operations/payments');
	await expect(page.getByRole('heading', { name: 'Payments', level: 1 })).toBeVisible();
	const settledDocLink = page
		.getByTestId('payments-payroll-doc-link')
		.filter({ hasText: settlementDoc })
		.first();
	await expect(settledDocLink).toBeVisible();
	await expect(settledDocLink).toHaveAttribute(
		'href',
		`/operations/payroll?settlement=${settlement.id}`
	);
	const settlementPaymentRow = page
		.locator('tbody tr')
		.filter({ has: page.getByTestId('payments-payroll-doc-link').filter({ hasText: settlementDoc }) })
		.first();
	await expect(settlementPaymentRow).toContainText(staff.displayName);
	await expect(settlementPaymentRow).toContainText('Employee payment');
	await expect(settlementPaymentRow).toContainText('200.00');
	const advanceLink = page.getByTestId('payments-payroll-advance-link').first();
	await expect(advanceLink).toBeVisible();
	await expect(advanceLink).toHaveAttribute('href', '/operations/payroll?tab=employees');

	await settlementPaymentRow.click();
	const paymentDrawer = page.locator('[data-slot="operational-payment-drawer"]');
	await expect(paymentDrawer).toBeVisible();
	await expect(paymentDrawer).toContainText(staff.displayName);
	await expect(paymentDrawer).toContainText(`REF-${stamp}`);
	await expect(paymentDrawer).toContainText(`E2E tender memo ${stamp}`);
	const drawerDocLink = paymentDrawer.getByTestId('payment-payroll-doc-link');
	await expect(drawerDocLink).toContainText(settlementDoc);
	await expect(drawerDocLink).toHaveAttribute(
		'href',
		`/operations/payroll?settlement=${settlement.id}`
	);
	await paymentDrawer.getByRole('button', { name: 'Reverse', exact: true }).click();
	const reversalDialog = page.locator('[data-slot="reversal-dialog"]');
	await expect(reversalDialog).toBeVisible();
	await reversalDialog.locator('#reversal-reason').fill('E2E reverse from payments');
	const reversePromise = page.waitForResponse(
		(res) =>
			/\/api\/v1\/payments\/[^/]+\/reverse$/.test(new URL(res.url()).pathname) &&
			res.request().method() === 'POST'
	);
	await reversalDialog.getByRole('button', { name: 'Confirm reversal', exact: true }).click();
	expect((await reversePromise).status()).toBe(200);
	await expect(reversalDialog).toBeHidden();
	await expect(paymentDrawer).toContainText('Reversed');
	await expect(paymentDrawer.getByRole('button', { name: 'Reverse', exact: true })).toHaveCount(
		0
	);
	await paymentDrawer.getByRole('button', { name: 'Done', exact: true }).click();
	await expect(paymentDrawer).toBeHidden();

	// Wallet ledger shows the owner payroll reversal row with employee name and PAY document drill-down.
	await page.goto('/settings/payments');
	await expect(page.getByRole('heading', { name: 'Wallets', level: 1 })).toBeVisible();
	const walletCard = page
		.locator('button[aria-pressed]')
		.filter({ hasText: wallet.walletName })
		.first();
	await expect(walletCard).toBeVisible();
	await expect(walletCard).toContainText('325.00');
	await walletCard.click();
	const walletDrawer = page.locator('[data-slot="wallet-drawer"]');
	await expect(walletDrawer).toBeVisible();
	await expect(walletDrawer).toContainText('325.00');
	const reversalRow = walletDrawer
		.locator('tbody tr')
		.filter({ hasText: 'Reversal in' })
		.filter({ hasText: staff.displayName })
		.first();
	await expect(reversalRow).toBeVisible();
	const reversalDocButton = reversalRow.getByTestId('wallet-movement-payroll-doc');
	await expect(reversalDocButton).toHaveText(settlementDoc);
	await expect(reversalRow).toContainText('200.00');
	await reversalDocButton.click();
	const detailDialog = page.locator('[data-slot="wallet-expense-detail-dialog"]');
	await expect(detailDialog).toBeVisible();
	const movementDetail = detailDialog.locator('[data-slot="movement-document-detail"]');
	await expect(movementDetail).toBeVisible();
	await expect(movementDetail).toContainText(settlementDoc);
	await expect(movementDetail).toContainText(staff.displayName);
	await expect(movementDetail).toContainText(`E2E settlement memo ${stamp}`);
	await expect(movementDetail.getByTestId('movement-payroll-settlement-link')).toHaveAttribute(
		'href',
		`/operations/payroll?settlement=${settlement.id}`
	);

	expect(errors.pageErrors).toEqual([]);
	expect(errors.consoleErrors).toEqual([]);
});

test('manager has no payroll navigation or requests and shared surfaces stay redacted (S6)', async ({
	page,
	browser,
	baseURL
}) => {
	const ownerHandle = requiredEnv('E2E_USERNAME');
	const ownerSecret = requiredEnv('E2E_PASSWORD');
	const stamp = randomUUID().slice(0, 8);
	const ownerErrors = watchErrors(page);

	await login(page, ownerHandle, ownerSecret);
	const wallet = await seedWalletAndMethod(page, stamp, '800.00');
	const employee = await createUser(page, stamp, 'Employee');
	const manager = await createUser(page, stamp, 'Manager');

	const profile = await postJson<{ id: string }>(
		page,
		'/api/v1/payroll/profiles',
		{
			user_id: employee.id,
			pay_frequency: 'monthly',
			base_salary: '1000.00',
			note: `E2E profile memo ${stamp}`
		},
		201
	);
	const advanceNote = `E2E advance memo ${stamp}`;
	const advanceTenderNote = `E2E advance tender memo ${stamp}`;
	const advanceRef = `ADVREF-${stamp}`;
	const advance = await postJson<{ advance_credit: string }>(
		page,
		`/api/v1/payroll/profiles/${profile.id}/payments`,
		{
			tenders: [
				{
					payment_method_id: wallet.methodId,
					amount: '100.00',
					reference_number: advanceRef,
					note: advanceTenderNote
				}
			],
			apply_to_open_settlements: false,
			note: advanceNote
		},
		201
	);
	expect(advance.advance_credit).toBe('100.00');

	const settlementNote = `E2E settlement memo ${stamp}`;
	const settlementTenderNote = `E2E settlement tender memo ${stamp}`;
	const settlementRef = `SETREF-${stamp}`;
	const settlement = await postJson<CreatedSettlementPayload>(
		page,
		'/api/v1/payroll/settlements',
		{
			payroll_profile_id: profile.id,
			period_start: '2026-03-01',
			period_end: '2026-03-31',
			base_amount: '300.00',
			apply_advances: false,
			tenders: [
				{
					payment_method_id: wallet.methodId,
					amount: '150.00',
					reference_number: settlementRef,
					note: settlementTenderNote
				}
			],
			note: settlementNote
		},
		201
	);
	expect(settlement.status).toBe('partial');
	expect(settlement.paid_total).toBe('150.00');
	const settlementDoc = formatPayrollNumber(settlement.doc_number);
	const settlementPayment = settlement.payments[0];
	expect(settlementPayment).toBeTruthy();
	const reversalNote = `E2E reversal memo ${stamp}`;
	await postJson<{ is_reversed: boolean }>(
		page,
		`/api/v1/payments/${settlementPayment?.id}/reverse`,
		{ reason: reversalNote, idempotency_key: randomUUID() },
		200
	);

	const walletStateRes = await page.request.get(`/api/v1/wallets/${wallet.walletId}`);
	expect(walletStateRes.status()).toBe(200);
	const forbiddenText = [
		employee.displayName,
		settlementDoc,
		settlementNote,
		advanceNote,
		advanceTenderNote,
		settlementTenderNote,
		reversalNote,
		advanceRef,
		settlementRef
	];
	const walletState = (await walletStateRes.json()) as { balance: string };
	expect(walletState.balance).toBe('700.00');
	const walletBalanceText = formatMoneyText(walletState.balance);

	const managerContext = await browser.newContext({
		baseURL,
		viewport: { width: 1440, height: 900 }
	});
	const managerPage = await managerContext.newPage();
	const managerErrors = watchErrors(managerPage);
	const payrollRequests: string[] = [];
	managerPage.on('request', (request) => {
		if (request.url().includes('/api/v1/payroll/')) payrollRequests.push(request.url());
	});

	await login(managerPage, manager.handle, manager.secret);
	await expect(managerPage.locator('aside nav a[href="/operations/payroll"]')).toHaveCount(0);
	await expect(managerPage.locator('aside nav a[href="/operations/expenses"]')).toBeVisible();

	// Direct route access shows the owner-only gate and fires zero payroll requests.
	await managerPage.goto('/operations/payroll', { waitUntil: 'networkidle' });
	await expect(managerPage.getByRole('heading', { name: 'Payroll', level: 1 })).toBeVisible();
	await expect(managerPage.getByRole('alert')).toContainText(
		'Only the owner role can manage payroll.'
	);
	await expect(managerPage.getByRole('tab', { name: 'Settlements', exact: true })).toHaveCount(0);
	await expect(managerPage.getByTestId('new-payroll-settlement-btn')).toHaveCount(0);
	expect(payrollRequests).toEqual([]);

	// Shared operational payments surface keeps real cash rows redacted for managers.
	await managerPage.goto('/operations/payments', { waitUntil: 'networkidle' });
	await expect(managerPage.getByRole('heading', { name: 'Payments', level: 1 })).toBeVisible();
	const paymentsText = await managerPage.locator('body').innerText();
	expectNoSensitiveText(paymentsText, forbiddenText);
	expect(await managerPage.locator('a[href^="/operations/payroll"]').count()).toBe(0);
	expect(await managerPage.getByTestId('payments-payroll-doc-link').count()).toBe(0);
	expect(await managerPage.getByTestId('payments-payroll-advance-link').count()).toBe(0);
	const payrollRows = managerPage.locator('tbody tr').filter({ hasText: 'Payroll payment' });
	await expect(payrollRows.first()).toBeVisible();
	expect(await payrollRows.count()).toBeGreaterThanOrEqual(2);
	await expect(payrollRows.first()).toContainText('Employee (redacted)');
	expect(await payrollRows.first().locator('a').count()).toBe(0);

	const activePayrollRow = payrollRows.filter({ hasNotText: 'Reversed' }).first();
	await expect(activePayrollRow).toBeVisible();
	await activePayrollRow.click();
	const paymentDrawer = managerPage.locator('[data-slot="operational-payment-drawer"]');
	await expect(paymentDrawer).toBeVisible();
	await expect(paymentDrawer).toContainText('Employee (redacted)');
	await expect(paymentDrawer).toContainText('Payroll payment');
	const drawerText = await paymentDrawer.innerText();
	expectNoSensitiveText(drawerText, forbiddenText);
	expect(
		await paymentDrawer.getByRole('button', { name: 'Reverse', exact: true }).count()
	).toBe(0);
	expect(await paymentDrawer.getByTestId('payment-payroll-doc-link').count()).toBe(0);
	expect(await paymentDrawer.getByTestId('payment-payroll-advance-link').count()).toBe(0);
	expect(await paymentDrawer.locator('a[href^="/operations/payroll"]').count()).toBe(0);
	await paymentDrawer.getByRole('button', { name: 'Done', exact: true }).click();
	await expect(paymentDrawer).toBeHidden();

	// Wallet drawer keeps the real balance while redacting payroll movements.
	await managerPage.goto('/settings/payments', { waitUntil: 'networkidle' });
	await expect(managerPage.getByRole('heading', { name: 'Wallets', level: 1 })).toBeVisible();
	const walletCard = managerPage
		.locator('button[aria-pressed]')
		.filter({ hasText: wallet.walletName })
		.first();
	await expect(walletCard).toBeVisible();
	await expect(walletCard).toContainText(walletBalanceText);
	await walletCard.click();
	const walletDrawer = managerPage.locator('[data-slot="wallet-drawer"]');
	await expect(walletDrawer).toBeVisible();
	await expect(walletDrawer.getByText(`E2E opening ${stamp}`).first()).toBeVisible();
	await expect(walletDrawer).toContainText(walletBalanceText);
	await expect(walletDrawer.getByText('Payroll payment', { exact: true }).first()).toBeVisible();
	await expect(walletDrawer.getByText('Reversal in', { exact: true }).first()).toBeVisible();
	const walletDrawerText = await walletDrawer.innerText();
	expectNoSensitiveText(walletDrawerText, forbiddenText);
	expect(await walletDrawer.getByTestId('wallet-movement-payroll-doc').count()).toBe(0);
	expect(await walletDrawer.locator('a[href^="/operations/payroll"]').count()).toBe(0);
	expect(payrollRequests).toEqual([]);

	expect(ownerErrors.pageErrors).toEqual([]);
	expect(ownerErrors.consoleErrors).toEqual([]);
	expect(managerErrors.pageErrors).toEqual([]);
	expect(managerErrors.consoleErrors).toEqual([]);
	await managerContext.close();
});
