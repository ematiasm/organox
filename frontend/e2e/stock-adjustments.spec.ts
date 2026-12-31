import { randomUUID } from 'node:crypto';
import { expect, test, type Locator, type Page } from '@playwright/test';

function requiredEnv(name: string): string {
	const value = process.env[name];
	if (!value) {
		throw new Error(`Missing required environment variable: ${name}`);
	}
	return value;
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

async function login(page: Page, username: string, password: string): Promise<void> {
	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);
}

type StockAdjustmentDetailPayload = {
	id: string;
	doc_number: number;
	reason: 'damage' | 'expiration' | 'loss' | 'count_correction';
	note: string;
	is_reversed: boolean;
	total_cost: string;
	reversal_reason: string | null;
	reversed_at: string | null;
	items: {
		product_id: string;
		direction: 'in' | 'out';
		quantity: string;
		unit_cost: string | null;
		line_cost: string;
	}[];
};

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

async function productStock(page: Page, productId: string): Promise<string | null> {
	const response = await page.request.get(`/api/v1/products/${productId}`);
	if (!response.ok()) {
		throw new Error(`GET /api/v1/products/${productId} -> ${response.status()}`);
	}
	const product = (await response.json()) as { stock?: string | null };
	return product.stock ?? null;
}

function formatAdjustmentNumber(docNumber: number): string {
	return `ADJ-${docNumber}`;
}

async function chooseOption(page: Page, trigger: Locator, optionName: string): Promise<void> {
	await expect(trigger).toBeVisible();
	await trigger.click();
	await page.getByRole('option', { name: optionName, exact: true }).click();
}

function adjustmentRow(page: Page, docNumber: string): Locator {
	return page
		.locator('tbody tr')
		.filter({ has: page.locator(`button[aria-label="Open adjustment ${docNumber}"]`) });
}

async function waitForCreate(
	page: Page,
	trigger: () => Promise<void>
): Promise<StockAdjustmentDetailPayload> {
	const responsePromise = page.waitForResponse(
		(res) =>
			new URL(res.url()).pathname === '/api/v1/stock-adjustments' &&
			res.request().method() === 'POST'
	);
	await trigger();
	const response = await responsePromise;
	expect(response.status()).toBe(201);
	return (await response.json()) as StockAdjustmentDetailPayload;
}

async function selectProduct(
	page: Page,
	dialog: Locator,
	optionName: string
): Promise<void> {
	await chooseOption(page, dialog.locator('[id^="adjustment-product-"]').first(), optionName);
}

async function closeDetailDrawer(drawer: Locator): Promise<void> {
	await drawer.getByRole('button', { name: 'Close', exact: true }).click();
	await expect(drawer).toBeHidden();
}

test('records, traces, reverses, and filters stock adjustments across the ledger (S5, S6, S9)', async ({
	page
}) => {
	test.setTimeout(90_000);
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');
	const stamp = randomUUID().slice(0, 8);
	const errors = watchErrors(page);

	const productName = `Adjustment probe ${stamp}`;
	const sku = `ADJ-${stamp}`;
	const damageNote = `E2E damage ${stamp}`;
	const countNote = `E2E count correction ${stamp}`;
	const reversalReason = `E2E reversal ${stamp}`;

	await login(page, username, password);

	// A stockable product with cost 100.00, price 200.00, and initial stock 10.
	const product = await postJson<{ id: string }>(page, '/api/v1/products', {
		kind: 'product',
		name: productName,
		sku,
		cost: '100.00',
		price: '200.00'
	});
	const seed = await postJson<StockAdjustmentDetailPayload>(
		page,
		'/api/v1/stock-adjustments',
		{
			reason: 'count_correction',
			note: 'Seed stock for E2E',
			items: [{ product_id: product.id, direction: 'in', quantity: '10' }]
		}
	);
	expect(seed.items[0]?.direction).toBe('in');
	await expect.poll(() => productStock(page, product.id)).toBe('10');

	// Navigate from the sidebar to the stock adjustments workspace.
	const adjustmentsLink = page.locator('nav a[href="/operations/adjustments"]');
	await expect(adjustmentsLink).toBeVisible();
	await adjustmentsLink.click();
	await expect(page).toHaveURL(/\/operations\/adjustments$/);
	await expect(page.getByRole('heading', { name: 'Stock adjustments', level: 1 })).toBeVisible();

	// Damage: loss-type reason locks direction to Out and previews cost impact.
	await page.getByRole('button', { name: 'New adjustment', exact: true }).click();
	const createDialog = page
		.getByRole('dialog')
		.filter({ hasText: 'New stock adjustment' })
		.first();
	await expect(createDialog).toBeVisible();

	await chooseOption(page, createDialog.locator('#adjustment-reason'), 'Damage');
	await expect(createDialog.getByText('Removes stock', { exact: true })).toBeVisible();
	await expect(createDialog.getByText('Out', { exact: true })).toBeVisible();
	await expect(createDialog.locator('[id^="adjustment-direction-"]')).toHaveCount(0);

	await selectProduct(page, createDialog, `${productName} · ${sku}`);
	await expect(createDialog).toContainText('Current stock');
	await createDialog.locator('[id^="adjustment-quantity-"]').first().fill('3');
	await createDialog.locator('#adjustment-note').fill(damageNote);
	await expect(
		createDialog
			.getByText('Total cost impact', { exact: true })
			.locator('..')
			.getByText('300.00', { exact: true })
	).toBeVisible();

	const damage = await waitForCreate(page, () =>
		createDialog.getByRole('button', { name: 'Create adjustment', exact: true }).click()
	);
	expect(damage.reason).toBe('damage');
	expect(damage.items[0]?.direction).toBe('out');
	expect(damage.items[0]?.quantity).toBe('3');
	expect(damage.total_cost).toBe('300.00');
	const damageDocNumber = formatAdjustmentNumber(damage.doc_number);
	await expect(createDialog).toBeHidden();
	await expect(page).toHaveURL(
		new RegExp(`/operations/adjustments\\?id=${damage.id}$`)
	);
	await expect(adjustmentRow(page, damageDocNumber)).toBeVisible();
	await expect(adjustmentRow(page, damageDocNumber)).toContainText('Damage');
	await expect(adjustmentRow(page, damageDocNumber)).toContainText(damageNote);
	await expect(adjustmentRow(page, damageDocNumber)).toContainText('300.00');
	await expect.poll(() => productStock(page, product.id)).toBe('7');

	const drawer = page.locator('[data-slot="sheet-content"]');
	await expect(drawer).toBeVisible();
	await closeDetailDrawer(drawer);

	// Count correction: direction is selectable and an In line adds stock.
	await page.getByRole('button', { name: 'New adjustment', exact: true }).click();
	await expect(createDialog).toBeVisible();
	await chooseOption(page, createDialog.locator('#adjustment-reason'), 'Count correction');
	const directionTrigger = createDialog.locator('[id^="adjustment-direction-"]').first();
	await expect(directionTrigger).toBeVisible();
	await chooseOption(page, directionTrigger, 'In');
	await selectProduct(page, createDialog, `${productName} · ${sku}`);
	await createDialog.locator('[id^="adjustment-quantity-"]').first().fill('2');
	await createDialog.locator('#adjustment-note').fill(countNote);
	await expect(
		createDialog
			.getByText('Total cost impact', { exact: true })
			.locator('..')
			.getByText('200.00', { exact: true })
	).toBeVisible();

	const correction = await waitForCreate(page, () =>
		createDialog.getByRole('button', { name: 'Create adjustment', exact: true }).click()
	);
	expect(correction.reason).toBe('count_correction');
	expect(correction.items[0]?.direction).toBe('in');
	expect(correction.items[0]?.quantity).toBe('2');
	expect(correction.total_cost).toBe('200.00');
	const correctionDocNumber = formatAdjustmentNumber(correction.doc_number);
	await expect(createDialog).toBeHidden();
	await expect(adjustmentRow(page, correctionDocNumber)).toBeVisible();
	await expect.poll(() => productStock(page, product.id)).toBe('9');
	await expect(drawer).toBeVisible();
	await closeDetailDrawer(drawer);

	// Movements links the adjustment movement back to its document drawer.
	await page.goto('/operations/movements');
	await expect(page.getByRole('heading', { name: 'Movements', level: 1 })).toBeVisible();
	const documentLink = page.getByRole('button', {
		name: `Open stock adjustment ${damageDocNumber}`,
		exact: true
	});
	await expect(documentLink).toBeVisible();
	const movementRow = page.locator('tbody tr').filter({ has: documentLink });
	await expect(movementRow).toContainText(productName);
	await expect(movementRow).toContainText('-3');
	await expect(movementRow).toContainText('Loss');
	await documentLink.click();
	await expect(page).toHaveURL(
		new RegExp(`/operations/adjustments\\?id=${damage.id}$`)
	);
	await expect(drawer).toBeVisible();
	await expect(drawer).toContainText(damageDocNumber);
	await expect(drawer).toContainText('Damage');
	await expect(drawer).toContainText(productName);
	await expect(drawer).toContainText('300.00');

	// Reverse the damage adjustment with a required reason and restore stock.
	await drawer.getByRole('button', { name: 'Reverse adjustment', exact: true }).click();
	const reversalDialog = page.locator('[data-slot="reversal-dialog"]');
	await expect(reversalDialog).toBeVisible();
	const confirmReversal = reversalDialog.getByRole('button', {
		name: 'Confirm reversal',
		exact: true
	});
	await expect(confirmReversal).toBeDisabled();
	await reversalDialog.locator('#reversal-reason').fill(reversalReason);
	await expect(confirmReversal).toBeEnabled();
	const reverseResponsePromise = page.waitForResponse(
		(res) =>
			new URL(res.url()).pathname === `/api/v1/stock-adjustments/${damage.id}/reverse` &&
			res.request().method() === 'POST'
	);
	await confirmReversal.click();
	const reverseResponse = await reverseResponsePromise;
	expect(reverseResponse.status()).toBe(200);
	const reversed = (await reverseResponse.json()) as StockAdjustmentDetailPayload;
	expect(reversed.is_reversed).toBe(true);
	expect(reversed.reversal_reason).toBe(reversalReason);
	expect(reversed.reversed_at).not.toBeNull();
	await expect(reversalDialog).toBeHidden();

	await expect(drawer.getByText('Reversed', { exact: true })).toBeVisible();
	await expect(drawer.getByText('Reversal reason', { exact: true })).toBeVisible();
	await expect(drawer.getByText(reversalReason, { exact: true })).toBeVisible();
	await expect(drawer.getByText('Reversed by', { exact: true })).toBeVisible();
	await expect(drawer.getByText('Reversed at', { exact: true })).toBeVisible();
	await expect(
		drawer.getByRole('button', { name: 'Reverse adjustment', exact: true })
	).toHaveCount(0);
	await expect.poll(() => productStock(page, product.id)).toBe('12');
	await closeDetailDrawer(drawer);
	await expect(adjustmentRow(page, damageDocNumber)).toContainText('Reversed');

	// Reason and status filters narrow the list and clear cleanly.
	const reasonFilter = page.locator('#adjustments-reason-filter');
	const statusFilter = page.locator('#adjustments-status-filter');
	await chooseOption(page, reasonFilter, 'Damage');
	await expect(page).toHaveURL(/reason=damage/);
	await expect(adjustmentRow(page, damageDocNumber)).toBeVisible();
	await expect(adjustmentRow(page, correctionDocNumber)).toHaveCount(0);

	await chooseOption(page, statusFilter, 'Reversed');
	await expect(page).toHaveURL(/status=reversed/);
	await expect(adjustmentRow(page, damageDocNumber)).toBeVisible();
	await expect(adjustmentRow(page, correctionDocNumber)).toHaveCount(0);

	await chooseOption(page, reasonFilter, 'All reasons');
	await expect(page).not.toHaveURL(/reason=/);
	await expect(adjustmentRow(page, damageDocNumber)).toBeVisible();
	await expect(adjustmentRow(page, correctionDocNumber)).toHaveCount(0);

	await chooseOption(page, statusFilter, 'Active');
	await expect(page).toHaveURL(/status=active/);
	await expect(adjustmentRow(page, damageDocNumber)).toHaveCount(0);
	await expect(adjustmentRow(page, correctionDocNumber)).toBeVisible();

	await page.getByRole('button', { name: 'Clear filters', exact: true }).click();
	await expect(page).toHaveURL(/\/operations\/adjustments$/);
	await expect(adjustmentRow(page, damageDocNumber)).toBeVisible();
	await expect(adjustmentRow(page, correctionDocNumber)).toBeVisible();

	expect(errors.pageErrors).toEqual([]);
	expect(errors.consoleErrors).toEqual([]);
});
