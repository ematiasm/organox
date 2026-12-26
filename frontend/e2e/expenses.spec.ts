import { randomUUID } from 'node:crypto';
import { expect, test, type Locator, type Page } from '@playwright/test';

function requiredEnv(name: string): string {
	const value = process.env[name];
	if (!value) {
		throw new Error(`Missing required environment variable: ${name}`);
	}
	return value;
}

function formatExpenseNumber(docNumber: number): string {
	return `EXP-${String(docNumber).padStart(6, '0')}`;
}

type CreatedExpensePayload = {
	id: string;
	doc_number: number;
	status: string;
	total: string;
	expense_date: string;
};

function watchErrors(page: Page): { pageErrors: string[]; consoleErrors: string[] } {
	const pageErrors: string[] = [];
	const consoleErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));
	page.on('console', (msg) => {
		if (msg.type() === 'error') consoleErrors.push(`console.error: ${msg.text()}`);
	});
	return { pageErrors, consoleErrors };
}

async function login(page: Page, username: string, password: string): Promise<void> {
	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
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
	expect(response.status(), `POST ${path}`).toBe(expectedStatus);
	return (await response.json()) as T;
}

function waitForCategoryPatch(page: Page) {
	return page.waitForResponse(
		(res) =>
			res.url().includes('/api/v1/expense-categories/') &&
			res.request().method() === 'PATCH'
	);
}

async function waitForExpenseCreate(
	page: Page,
	trigger: () => Promise<void>
): Promise<CreatedExpensePayload> {
	const responsePromise = page.waitForResponse(
		(res) => res.url().endsWith('/api/v1/expenses') && res.request().method() === 'POST'
	);
	await trigger();
	const response = await responsePromise;
	expect(response.status()).toBe(201);
	return (await response.json()) as CreatedExpensePayload;
}

type WalletSeed = {
	walletId: string;
	walletName: string;
	methodId: string;
	methodName: string;
};

async function seedWalletAndMethod(
	page: Page,
	stamp: string,
	opening = '100.00'
): Promise<WalletSeed> {
	const walletName = `E2E wallet ${stamp}`;
	const methodName = `E2E method ${stamp}`;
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

async function chooseOption(page: Page, trigger: Locator, optionName: string): Promise<void> {
	await expect(trigger).toBeVisible();
	await trigger.click();
	await page.getByRole('option', { name: optionName, exact: true }).click();
}

test('owner manages expense categories: create, rename, deactivate, and reactivate (S2, S7)', async ({
	page
}) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');
	const stamp = randomUUID().slice(0, 8);
	const errors = watchErrors(page);

	await login(page, username, password);
	await page.goto('/operations/expenses');
	await expect(page.getByRole('heading', { name: 'Expenses', level: 1 })).toBeVisible();
	await expect(page.getByRole('tab', { name: 'Expenses', exact: true })).toBeVisible();
	await expect(page.getByRole('tab', { name: 'Categories', exact: true })).toBeVisible();
	await expect(page.getByRole('tab', { name: 'Summary', exact: true })).toBeVisible();

	await page.getByRole('tab', { name: 'Categories', exact: true }).click();
	await expect(page).toHaveURL(/\/operations\/expenses\?tab=categories$/);
	const categoryName = `E2E category ${stamp}`;
	const renamedCategoryName = `E2E category renamed ${stamp}`;
	await page.locator('#expense-category-new-name').fill(categoryName);
	const createCategoryRes = page.waitForResponse(
		(res) =>
			res.url().endsWith('/api/v1/expense-categories') &&
			res.request().method() === 'POST'
	);
	await page.getByRole('button', { name: 'Create category', exact: true }).click();
	expect((await createCategoryRes).status()).toBe(201);

	const createdRow = page.locator('tbody tr').filter({ hasText: categoryName }).first();
	await expect(createdRow).toBeVisible();
	await createdRow.getByRole('button', { name: 'Rename', exact: true }).click();
	const editNameInput = page.locator('tbody input[aria-label="Category name"]');
	await expect(editNameInput).toBeVisible();
	await editNameInput.fill(renamedCategoryName);
	const renameRes = waitForCategoryPatch(page);
	await page.getByRole('button', { name: 'Save name', exact: true }).click();
	expect((await renameRes).status()).toBe(200);

	const renamedRow = page
		.locator('tbody tr')
		.filter({ hasText: renamedCategoryName })
		.first();
	await expect(renamedRow).toBeVisible();
	const deactivateRes = waitForCategoryPatch(page);
	await renamedRow.getByRole('button', { name: 'Deactivate', exact: true }).click();
	expect((await deactivateRes).status()).toBe(200);
	await expect(
		page.locator('tbody tr').filter({ hasText: renamedCategoryName })
	).toHaveCount(0);

	await page.getByLabel('Show inactive').check();
	const inactiveRow = page
		.locator('tbody tr')
		.filter({ hasText: renamedCategoryName })
		.first();
	await expect(inactiveRow).toBeVisible();
	await expect(inactiveRow).toContainText('Inactive');
	const reactivateRes = waitForCategoryPatch(page);
	await inactiveRow.getByRole('button', { name: 'Activate', exact: true }).click();
	expect((await reactivateRes).status()).toBe(200);
	await expect(inactiveRow).toContainText('Active');

	expect(errors.pageErrors).toEqual([]);
	expect(errors.consoleErrors).toEqual([]);
});

test('owner manages a deferred expense lifecycle: create, edit metadata, pay, reverse, and void (S3, S4, S7)', async ({
	page
}) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');
	const stamp = randomUUID().slice(0, 8);
	const errors = watchErrors(page);

	await login(page, username, password);

	const categoryName = `E2E lifecycle ${stamp}`;
	await postJson<{ id: string }>(
		page,
		'/api/v1/expense-categories',
		{ name: categoryName },
		201
	);
	const supplierName = `E2E supplier ${stamp}`;
	const supplier = await postJson<{ id: string }>(
		page,
		'/api/v1/suppliers',
		{ name: supplierName, tax_id: `20-${stamp}` },
		201
	);
	expect(supplier.id).toBeTruthy();
	const wallet = await seedWalletAndMethod(page, stamp, '500.00');

	await page.goto('/operations/expenses');
	await expect(page.getByRole('heading', { name: 'Expenses', level: 1 })).toBeVisible();
	await page.getByTestId('new-expense-btn').click();
	const createDialog = page
		.getByRole('dialog')
		.filter({ hasText: 'New expense' })
		.first();
	await expect(createDialog).toBeVisible();

	await chooseOption(page, createDialog.locator('#expense-create-category'), categoryName);
	const payeeName = `E2E payee ${stamp}`;
	await createDialog.locator('#expense-create-payee').fill(payeeName);

	await createDialog.locator('#expense-create-supplier').click();
	const picker = page.locator('[role="dialog"][aria-label="Choose a supplier"]');
	await expect(picker).toBeVisible();
	await picker.locator('input[type="search"]').fill(supplierName);
	const supplierOption = picker.getByRole('option').filter({ hasText: supplierName }).first();
	await expect(supplierOption).toBeVisible();
	await supplierOption.click();
	await expect(createDialog.locator('#expense-create-supplier')).toContainText(supplierName);

	await createDialog.locator('#expense-create-description').fill(`E2E expense ${stamp}`);
	await createDialog.locator('#expense-create-total').fill('150.00');
	await expect(
		createDialog.getByRole('button', { name: 'Pay later', exact: true })
	).toHaveAttribute('aria-pressed', 'true');

	const createdExpense = await waitForExpenseCreate(page, () =>
		createDialog.getByRole('button', { name: 'Create expense', exact: true }).click()
	);
	expect(createdExpense.status).toBe('pending');
	expect(createdExpense.total).toBe('150.00');
	const docNumber = formatExpenseNumber(createdExpense.doc_number);
	await expect(createDialog).toBeHidden();

	const expenseRow = page.locator('tbody tr').filter({ hasText: docNumber }).first();
	await expect(expenseRow).toBeVisible();
	await expect(expenseRow).toContainText('Pending');
	await expect(expenseRow).toContainText('150.00');
	await expect(expenseRow).toContainText(payeeName);
	await expect(expenseRow).toContainText(supplierName);

	await expenseRow.getByRole('button', { name: `Open expense: ${docNumber}` }).click();
	const drawer = page.locator('[data-slot="expense-detail-drawer"]');
	await expect(drawer).toBeVisible();
	await expect(drawer.getByTestId('expense-doc-number')).toHaveText(docNumber);

	// Edit mutable metadata and verify it persists after reload.
	await drawer.getByTestId('edit-expense-metadata').click();
	const metadataForm = drawer.getByTestId('expense-metadata-form');
	await expect(metadataForm).toBeVisible();
	const externalReference = `REF-${stamp}`;
	const note = `E2E note ${stamp}`;
	await metadataForm.locator('#expense-edit-external-reference').fill(externalReference);
	await metadataForm.locator('#expense-edit-note').fill(note);
	const metadataRes = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/expenses/${createdExpense.id}`) &&
			res.request().method() === 'PATCH'
	);
	await metadataForm.getByTestId('save-expense-metadata').click();
	expect((await metadataRes).status()).toBe(204);
	await expect(metadataForm).toBeHidden();
	await expect(drawer).toContainText(externalReference);
	await expect(drawer).toContainText(note);

	await page.reload();
	await expect(page.getByRole('heading', { name: 'Expenses', level: 1 })).toBeVisible();
	const reloadedRow = page.locator('tbody tr').filter({ hasText: docNumber }).first();
	await expect(reloadedRow).toBeVisible();
	await reloadedRow.getByRole('button', { name: `Open expense: ${docNumber}` }).click();
	await expect(drawer).toBeVisible();
	await expect(drawer.getByTestId('expense-doc-number')).toHaveText(docNumber);
	await expect(drawer).toContainText(externalReference);
	await expect(drawer).toContainText(note);

	// Partial payment: status becomes partially paid and void is blocked.
	await drawer.getByTestId('add-expense-payment').click();
	const payForm = drawer.getByTestId('expense-payment-form');
	await expect(payForm).toBeVisible();
	await payForm.locator('[data-slot="select-trigger"]').click();
	await page
		.getByRole('option', { name: `${wallet.methodName} (${wallet.walletName})`, exact: true })
		.click();
	await payForm.locator('input[id^="expense-pay-amount-"]').fill('50.00');
	const payRes = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/expenses/${createdExpense.id}/payments`) &&
			res.request().method() === 'POST'
	);
	await payForm.getByTestId('submit-expense-payment').click();
	const payResponse = await payRes;
	expect(payResponse.status()).toBe(201);
	const paid = (await payResponse.json()) as {
		status: string;
		paid_total: string;
		outstanding_total: string;
		payments: { id: string }[];
	};
	expect(paid.status).toBe('partial');
	expect(paid.paid_total).toBe('50.00');
	expect(paid.outstanding_total).toBe('100.00');
	const paymentId = paid.payments[0]?.id;
	expect(paymentId).toBeTruthy();
	await expect(drawer.getByTestId('expense-status')).toHaveText('Partially paid');
	await expect(drawer.getByTestId('expense-paid')).toHaveText('50.00');
	await expect(drawer.getByTestId('expense-outstanding')).toHaveText('100.00');

	const voidButton = drawer.getByTestId('void-expense-btn');
	await expect(voidButton).toBeVisible();
	await expect(voidButton).toBeDisabled();
	await expect(drawer).toContainText(
		'Void is unavailable while the expense has active payments.'
	);

	// Reverse the payment: balance reopens and void becomes available.
	await drawer.getByTestId('reverse-expense-payment').click();
	const reversalDialog = page.locator('[data-slot="reversal-dialog"]');
	await expect(reversalDialog).toBeVisible();
	await reversalDialog.locator('#reversal-reason').fill('E2E partial payment reversal');
	const reverseRes = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/payments/${paymentId}/reverse`) &&
			res.request().method() === 'POST'
	);
	await reversalDialog.getByRole('button', { name: 'Confirm reversal', exact: true }).click();
	expect((await reverseRes).status()).toBe(200);
	await expect(reversalDialog).toBeHidden();
	await expect(drawer.getByTestId('expense-status')).toHaveText('Pending');
	await expect(drawer.getByTestId('expense-paid')).toHaveText('0.00');
	await expect(drawer.getByTestId('expense-outstanding')).toHaveText('150.00');
	await expect(drawer.getByTestId('expense-payment-row')).toContainText('Reversed');

	// Void the expense as owner.
	await expect(voidButton).toBeEnabled();
	await voidButton.click();
	const voidDialog = page.locator('[data-slot="expense-void-dialog"]');
	await expect(voidDialog).toBeVisible();
	await voidDialog.locator('#expense-void-reason').fill('E2E duplicate expense');
	const voidRes = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/expenses/${createdExpense.id}/void`) &&
			res.request().method() === 'POST'
	);
	await voidDialog.getByTestId('confirm-void-expense').click();
	expect((await voidRes).status()).toBe(200);
	await expect(voidDialog).toBeHidden();
	await expect(drawer.getByTestId('expense-status')).toHaveText('Voided');
	await expect(drawer.getByTestId('expense-voided-indicator')).toBeVisible();
	await drawer.getByRole('button', { name: 'Done', exact: true }).click();
	await expect(drawer).toBeHidden();
	await expect(
		page.locator('tbody tr').filter({ hasText: docNumber }).first()
	).toContainText('Voided');

	expect(errors.pageErrors).toEqual([]);
	expect(errors.consoleErrors).toEqual([]);
});

test('owner records a quick expense in a wallet, drills into it and reviews the summary (S5, S6)', async ({
	page
}) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');
	const stamp = randomUUID().slice(0, 8);
	const errors = watchErrors(page);

	await login(page, username, password);
	const wallet = await seedWalletAndMethod(page, stamp, '100.00');
	const baselineRes = await page.request.get('/api/v1/expenses/summary');
	expect(baselineRes.status()).toBe(200);
	const baseline = (await baselineRes.json()) as {
		consolidated: { operating_expenses_total: string };
	};
	const baselineOperating = Number(baseline.consolidated.operating_expenses_total);
	const summaryCategoryName = `E2E Summary ${stamp}`;
	const summaryCategory = await postJson<{ id: string; name: string }>(
		page,
		'/api/v1/expense-categories',
		{ name: summaryCategoryName },
		201
	);

	// Quick expense from the wallet drawer.
	await page.goto('/settings/payments');
	await expect(page.getByRole('heading', { name: 'Wallets', level: 1 })).toBeVisible();
	const walletCard = page
		.locator('button[aria-pressed]')
		.filter({ hasText: wallet.walletName })
		.first();
	await expect(walletCard).toBeVisible();
	await walletCard.click();
	const walletDrawer = page.locator('[data-slot="wallet-drawer"]');
	await expect(walletDrawer).toBeVisible();
	await expect(walletDrawer).toContainText('100.00');

	await walletDrawer.getByTestId('wallet-quick-expense-btn').click();
	const quickDialog = page.locator('[data-slot="wallet-quick-expense-dialog"]');
	await expect(quickDialog).toBeVisible();
	const categoryTrigger = quickDialog.locator('#quick-expense-category');
	await expect(categoryTrigger).toBeEnabled();
	await chooseOption(page, categoryTrigger, summaryCategoryName);

	const payeeName = `E2E quick payee ${stamp}`;
	await quickDialog.locator('#quick-expense-payee').fill(payeeName);
	await quickDialog.locator('#quick-expense-description').fill(`E2E quick expense ${stamp}`);
	await quickDialog.locator('#quick-expense-amount').fill('45.00');

	// Hold the post-create movements refresh so we can verify reopening the dialog
	// mid-refresh is never closed or corrupted by the prior submit continuation.
	let markMovementsRequested!: () => void;
	const movementsRequested = new Promise<void>((resolve) => {
		markMovementsRequested = resolve;
	});
	let releaseMovements!: () => void;
	const movementsPaused = new Promise<void>((resolve) => {
		releaseMovements = resolve;
	});
	const movementsUrlPattern = `**/api/v1/wallets/${wallet.walletId}/movements*`;
	await page.route(
		movementsUrlPattern,
		async (route) => {
			if (route.request().method() === 'GET') {
				markMovementsRequested();
				await movementsPaused;
			}
			await route.continue();
		},
		{ times: 1 }
	);

	const quickExpense = await waitForExpenseCreate(page, () =>
		quickDialog.getByTestId('submit-quick-expense').click()
	);
	expect(quickExpense.status).toBe('paid');
	expect(quickExpense.total).toBe('45.00');
	const docNumber = formatExpenseNumber(quickExpense.doc_number);
	await expect(quickDialog).toBeHidden();
	await movementsRequested;

	await walletDrawer.getByTestId('wallet-quick-expense-btn').click();
	await expect(quickDialog).toBeVisible();
	const reopenDraft = `E2E reopen draft ${stamp}`;
	await quickDialog.locator('#quick-expense-payee').fill(reopenDraft);
	const movementsFinished = page.waitForResponse(
		(res) =>
			res.url().includes(`/api/v1/wallets/${wallet.walletId}/movements`) &&
			res.request().method() === 'GET'
	);
	releaseMovements();
	expect((await movementsFinished).status()).toBe(200);

	await expect(walletDrawer).toContainText('55.00');
	await expect(quickDialog).toBeVisible();
	await expect(quickDialog.locator('#quick-expense-payee')).toHaveValue(reopenDraft);
	await expect(quickDialog.locator('[role="alert"]')).toHaveCount(0);
	await quickDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
	await expect(quickDialog).toBeHidden();

	const viewExpense = walletDrawer.getByRole('button', { name: 'View expense', exact: true });
	await expect(viewExpense).toBeVisible();
	await viewExpense.click();
	const detailDialog = page.locator('[data-slot="wallet-expense-detail-dialog"]');
	await expect(detailDialog).toBeVisible();
	const movementDetail = detailDialog.locator('[data-slot="movement-document-detail"]');
	await expect(movementDetail).toBeVisible();
	await expect(movementDetail).toContainText(docNumber);
	await expect(movementDetail).toContainText(payeeName);
	await expect(movementDetail).toContainText('45.00');
	await expect(movementDetail).toContainText('Paid');

	// Seed a voided expense in the same category and store business date so the summary proves exclusion.
	const voidedExpense = await postJson<{ id: string }>(
		page,
		'/api/v1/expenses',
		{
			category_id: summaryCategory.id,
			payee_name: `E2E voided payee ${stamp}`,
			description: `E2E voided expense ${stamp}`,
			document_type: 'invoice',
			expense_date: quickExpense.expense_date,
			total: '150.00',
			idempotency_key: randomUUID()
		},
		201
	);
	await postJson<{ status: string }>(
		page,
		`/api/v1/expenses/${voidedExpense.id}/void`,
		{ reason: 'E2E voided expense excluded from summary', idempotency_key: randomUUID() },
		200
	);

	// Consolidated outflows summary includes the 45.00 expense, excludes voided.
	await page.goto('/operations/expenses?tab=summary');
	await expect(
		page.getByRole('heading', { name: 'Consolidated outflows summary', level: 2 })
	).toBeVisible();
	const summaryTab = page.getByTestId('expense-summary-tab');
	await expect(summaryTab).toBeVisible();
	const expectedOperating = new Intl.NumberFormat('en-US', {
		minimumFractionDigits: 2,
		maximumFractionDigits: 2
	}).format(baselineOperating + 45);
	await expect(summaryTab.getByTestId('summary-operating-total')).toHaveText(expectedOperating);
	const summaryCategoryRow = summaryTab
		.getByTestId('summary-category-row')
		.filter({ hasText: summaryCategoryName })
		.first();
	await expect(summaryCategoryRow).toBeVisible();
	await expect(summaryCategoryRow.locator('td')).toHaveText([
		summaryCategoryName,
		'1',
		'45.00',
		'45.00',
		'0.00',
		'0.00'
	]);
	await expect(
		summaryTab.getByRole('heading', { name: 'Merchandise purchases', level: 3 })
	).toBeVisible();
	await expect(summaryTab.getByTestId('summary-purchases-net')).toBeVisible();
	await expect(summaryTab.locator('[role="alert"]')).toHaveCount(0);

	expect(errors.pageErrors).toEqual([]);
	expect(errors.consoleErrors).toEqual([]);
});

test('manager records and pays expenses without owner-only categories, summary or void (S7)', async ({
	page,
	browser,
	baseURL
}) => {
	const ownerUsername = requiredEnv('E2E_USERNAME');
	const ownerPassword = requiredEnv('E2E_PASSWORD');
	const stamp = randomUUID().slice(0, 8);
	const ownerErrors = watchErrors(page);

	await login(page, ownerUsername, ownerPassword);
	const wallet = await seedWalletAndMethod(page, stamp, '100.00');
	const managerUsername = `e2e-manager-${stamp}`;
	const managerPassword = `E2eManager-${stamp}-Pass!`;
	await postJson<{ id: string }>(
		page,
		'/api/v1/users',
		{
			username: managerUsername,
			display_name: `E2E Manager ${stamp}`,
			password: managerPassword,
			role: 'manager'
		},
		201
	);

	const managerContext = await browser.newContext({
		baseURL,
		viewport: { width: 1440, height: 900 }
	});
	const managerPage = await managerContext.newPage();
	const managerErrors = watchErrors(managerPage);
	await login(managerPage, managerUsername, managerPassword);

	const expensesLink = managerPage.locator('aside nav a[href="/operations/expenses"]');
	await expect(expensesLink).toBeVisible();
	await expect(expensesLink).toContainText('Expenses');

	await managerPage.goto('/operations/expenses');
	await expect(managerPage.getByRole('heading', { name: 'Expenses', level: 1 })).toBeVisible();
	await expect(managerPage.getByRole('tab', { name: 'Expenses', exact: true })).toBeVisible();
	await expect(
		managerPage.getByRole('tab', { name: 'Categories', exact: true })
	).toHaveCount(0);
	await expect(managerPage.getByRole('tab', { name: 'Summary', exact: true })).toHaveCount(0);

	// Direct owner-only tab URLs fall back to the Expenses tab without an alert.
	await managerPage.goto('/operations/expenses?tab=categories');
	await expect(managerPage.getByTestId('new-expense-btn')).toBeVisible();
	await expect(
		managerPage.getByRole('tab', { name: 'Categories', exact: true })
	).toHaveCount(0);
	await expect(managerPage.getByRole('alert')).toHaveCount(0);

	await managerPage.goto('/operations/expenses?tab=summary');
	await expect(managerPage.getByTestId('new-expense-btn')).toBeVisible();
	await expect(managerPage.getByTestId('expense-summary-tab')).toHaveCount(0);
	await expect(managerPage.getByRole('tab', { name: 'Summary', exact: true })).toHaveCount(0);
	await expect(managerPage.getByRole('alert')).toHaveCount(0);

	// Manager creates a pending expense, sees no void action and pays it.
	await managerPage.goto('/operations/expenses');
	await managerPage.getByTestId('new-expense-btn').click();
	const createDialog = managerPage
		.getByRole('dialog')
		.filter({ hasText: 'New expense' })
		.first();
	await expect(createDialog).toBeVisible();
	await chooseOption(managerPage, createDialog.locator('#expense-create-category'), 'Utilities');
	await createDialog.locator('#expense-create-payee').fill(`E2E manager payee ${stamp}`);
	await createDialog.locator('#expense-create-description').fill(`E2E manager expense ${stamp}`);
	await createDialog.locator('#expense-create-total').fill('25.00');
	const created = await waitForExpenseCreate(managerPage, () =>
		createDialog.getByRole('button', { name: 'Create expense', exact: true }).click()
	);
	expect(created.status).toBe('pending');
	const docNumber = formatExpenseNumber(created.doc_number);
	await expect(createDialog).toBeHidden();

	const expenseRow = managerPage.locator('tbody tr').filter({ hasText: docNumber }).first();
	await expect(expenseRow).toBeVisible();
	await expect(expenseRow).toContainText('Pending');
	await expenseRow.getByRole('button', { name: `Open expense: ${docNumber}` }).click();
	const drawer = managerPage.locator('[data-slot="expense-detail-drawer"]');
	await expect(drawer).toBeVisible();
	await expect(drawer.getByTestId('expense-doc-number')).toHaveText(docNumber);
	await expect(drawer.getByTestId('void-expense-btn')).toHaveCount(0);

	await drawer.getByTestId('add-expense-payment').click();
	const payForm = drawer.getByTestId('expense-payment-form');
	await expect(payForm).toBeVisible();
	await payForm.locator('[data-slot="select-trigger"]').click();
	await managerPage
		.getByRole('option', { name: `${wallet.methodName} (${wallet.walletName})`, exact: true })
		.click();
	await payForm.locator('input[id^="expense-pay-amount-"]').fill('25.00');
	const payRes = managerPage.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/expenses/${created.id}/payments`) &&
			res.request().method() === 'POST'
	);
	await payForm.getByTestId('submit-expense-payment').click();
	expect((await payRes).status()).toBe(201);
	await expect(drawer.getByTestId('expense-status')).toHaveText('Paid');
	await expect(drawer.getByTestId('expense-paid')).toHaveText('25.00');
	await expect(drawer.getByTestId('expense-outstanding')).toHaveText('0.00');

	// Manager can still use Quick expense from an active wallet.
	await managerPage.goto('/settings/payments');
	await expect(
		managerPage.getByRole('heading', { name: 'Wallets', level: 1 })
	).toBeVisible();
	const walletCard = managerPage
		.locator('button[aria-pressed]')
		.filter({ hasText: wallet.walletName })
		.first();
	await expect(walletCard).toBeVisible();
	await walletCard.click();
	const walletDrawer = managerPage.locator('[data-slot="wallet-drawer"]');
	await expect(walletDrawer).toBeVisible();
	const quickExpense = walletDrawer.getByTestId('wallet-quick-expense-btn');
	await expect(quickExpense).toBeVisible();
	await expect(quickExpense).toContainText('Quick expense');

	expect(ownerErrors.pageErrors).toEqual([]);
	expect(ownerErrors.consoleErrors).toEqual([]);
	expect(managerErrors.pageErrors).toEqual([]);
	expect(managerErrors.consoleErrors).toEqual([]);
	await managerContext.close();
});
