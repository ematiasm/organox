import { expect, test, type Page } from '@playwright/test';
import { cancelPurchaseDraft, openFreshPurchaseDraft } from './lib/purchases';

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

test('purchase item errors render inside the items card', async ({ page }) => {
	await login(page, requiredEnv('E2E_USERNAME'), requiredEnv('E2E_PASSWORD'));
	const stamp = Date.now().toString(36);
	const productName = `Item error product ${stamp}`;
	const supplier = await must(page, '/api/v1/suppliers', {
		method: 'POST',
		body: { name: `Item error supplier ${stamp}` }
	});
	const product = await must(page, '/api/v1/products', {
		method: 'POST',
		body: { kind: 'product', name: productName, sku: `IE-${stamp}`, price: '5.00' }
	});
	const draft = await openFreshPurchaseDraft(page);
	await must(page, `/api/v1/purchases/${draft.id}/supplier`, {
		method: 'PUT',
		body: { supplier_id: supplier.id }
	});

	await page.goto('/operations/purchases');
	const addForm = page.locator('form.add-row');
	await expect(addForm).toBeVisible();

	// Client validation: submit without picking a product.
	await page.locator('#add-qty').fill('1');
	await page.locator('#add-cost').fill('10.00');
	await addForm.locator('button[type="submit"]').click();
	const clientError = page.getByText('Select a product first.');
	await expect(clientError).toBeVisible();
	expect(
		await clientError.evaluate((el) => el.closest('section')?.getAttribute('aria-labelledby')),
		'client item error lives in the items card'
	).toBe('draft-items-heading');

	// Server validation: quantity zero.
	await page.locator('#add-product').fill(productName);
	const option = page.locator('[role="option"]', { hasText: productName }).first();
	await expect(option).toBeVisible();
	await option.click();
	await page.locator('#add-qty').fill('0');
	await page.locator('#add-cost').fill('10.00');
	await addForm.locator('button[type="submit"]').click();
	const serverError = page.getByText(/must be greater than zero/i);
	await expect(serverError).toBeVisible();
	expect(
		await serverError.evaluate((el) => el.closest('section')?.getAttribute('aria-labelledby')),
		'server item error lives in the items card'
	).toBe('draft-items-heading');
	await cancelPurchaseDraft(page, draft.id);
});
