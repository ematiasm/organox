import { expect, test, type Page } from '@playwright/test';

function requiredEnv(name: string): string {
	const value = process.env[name];
	if (!value) {
		throw new Error(`Missing required environment variable: ${name}`);
	}
	return value;
}

async function api(
	page: Page,
	path: string,
	options: { method?: string; body?: unknown } = {}
): Promise<{ status: number; body: any }> {
	const response = await page.request.fetch(path, {
		method: options.method ?? 'GET',
		data: options.body,
		failOnStatusCode: false
	});
	const text = await response.text();
	let body: unknown = null;
	try {
		body = text ? JSON.parse(text) : null;
	} catch {
		body = text;
	}
	return { status: response.status(), body };
}

async function must(
	page: Page,
	path: string,
	options: { method?: string; body?: unknown } = {}
): Promise<any> {
	const result = await api(page, path, options);
	if (result.status < 200 || result.status >= 300) {
		throw new Error(`${options.method ?? 'GET'} ${path} failed: ${result.status} ${JSON.stringify(result.body)}`);
	}
	return result.body;
}

async function login(page: Page, username: string, password: string): Promise<void> {
	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);
}

test('supplier payment rejects non-positive and non-decimal amounts before submitting', async ({ page }) => {
	await login(page, requiredEnv('E2E_USERNAME'), requiredEnv('E2E_PASSWORD'));
	const stamp = Date.now().toString(36);
	const methodName = `Validation method ${stamp}`;
	const supplier = await must(page, '/api/v1/suppliers', {
		method: 'POST',
		body: { name: `Validation supplier ${stamp}` }
	});
	const wallet = await must(page, '/api/v1/wallets', {
		method: 'POST',
		body: { name: `Validation wallet ${stamp}` }
	});
	await must(page, '/api/v1/payment-methods', {
		method: 'POST',
		body: { name: methodName, wallet_id: wallet.id }
	});

	await page.goto(`/suppliers?id=${supplier.id}`);
	await expect(page.locator('[data-slot="balance-ledger"]')).toBeVisible();
	await page.getByRole('button', { name: 'Pay supplier' }).click();
	const amountInput = page.locator('#supplier-payment-amount');
	await expect(amountInput).toBeVisible();
	await page.locator('#supplier-payment-method').click();
	await page.getByRole('option', { name: methodName }).first().click();

	const submit = page.getByRole('button', { name: 'Record payment', exact: true });
	const positiveError = page.getByText('The amount must be greater than zero.');
	const decimalError = page.getByText(/Enter digits only/);
	const exceeds = page.getByText(/Exceeds amount by/);

	await amountInput.fill('-5');
	await expect(positiveError).toBeVisible();
	await expect(exceeds).toHaveCount(0);
	await expect(submit).toBeDisabled();

	await amountInput.fill('0');
	await expect(positiveError).toBeVisible();
	await expect(exceeds).toHaveCount(0);
	await expect(submit).toBeDisabled();

	await amountInput.fill('abc');
	await expect(decimalError).toBeVisible();
	await expect(positiveError).toHaveCount(0);
	await expect(exceeds).toHaveCount(0);
	await expect(submit).toBeDisabled();

	await amountInput.fill('10.00');
	await expect(positiveError).toHaveCount(0);
	await expect(decimalError).toHaveCount(0);
	await expect(submit).toBeEnabled();
});
