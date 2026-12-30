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

test('Spanish purchases labels format zero total, due separator and stock units', async ({ page }) => {
	await page.addInitScript(() => {
		window.localStorage.setItem('organox-locale', 'es');
	});
	await login(page, requiredEnv('E2E_USERNAME'), requiredEnv('E2E_PASSWORD'));
	const stamp = Date.now().toString(36);
	const productName = `Producto gramos ${stamp}`;
	const productSku = `G-${stamp}`;
	const unitCode = `g${stamp}`;
	const unit = await must(page, '/api/v1/product-units', {
		method: 'POST',
		body: { code: unitCode, name: `Gramo ${stamp}`, allows_fractional: true }
	});
	const supplier = await must(page, '/api/v1/suppliers', {
		method: 'POST',
		body: { name: `Proveedor etiquetas ${stamp}` }
	});
	const product = await must(page, '/api/v1/products', {
		method: 'POST',
		body: {
			kind: 'product',
			name: productName,
			sku: productSku,
			price: '5.00',
			unit_id: unit.id
		}
	});
	const wallet = await must(page, '/api/v1/wallets', {
		method: 'POST',
		body: { name: `Billetera etiquetas ${stamp}` }
	});
	const method = await must(page, '/api/v1/payment-methods', {
		method: 'POST',
		body: { name: `Método etiquetas ${stamp}`, wallet_id: wallet.id }
	});

	// A completed purchase leaves 12.5 g of stock and carries a due date.
	const completedDraft = await openFreshPurchaseDraft(page);
	await must(page, `/api/v1/purchases/${completedDraft.id}/supplier`, {
		method: 'PUT',
		body: { supplier_id: supplier.id }
	});
	await must(page, `/api/v1/purchases/${completedDraft.id}/items`, {
		method: 'POST',
		body: { product_id: product.id, quantity: '12.5', unit_cost: '1.00' }
	});
	await must(page, `/api/v1/purchases/${completedDraft.id}/complete`, {
		method: 'POST',
		body: {
			payments: [{ payment_method_id: method.id, amount: '12.50' }],
			due_date: '2030-06-15'
		}
	});

	// An empty draft with a due date shows the zero-total message and the draft card due label.
	const openDraft = await openFreshPurchaseDraft(page);
	await must(page, `/api/v1/purchases/${openDraft.id}/supplier`, {
		method: 'PUT',
		body: { supplier_id: supplier.id }
	});
	await must(page, `/api/v1/purchases/${openDraft.id}/due-date`, {
		method: 'PUT',
		body: { due_date: '2030-06-15' }
	});

	await page.goto('/operations/purchases');
	await expect(page.locator('aside.queue .queue-list')).toBeVisible();

	// Zero total renders with the locale formatter (comma decimals in es-AR).
	await expect(
		page
			.getByText('El total es 0,00: esta compra se completa sin registrar movimientos de billetera.')
			.first()
	).toBeVisible();

	// Every card with a due date keeps the space before the middle dot.
	const queueText = await page.locator('aside.queue .queue-list').innerText();
	expect(
		queueText.match(/\S · Vence 15 jun/g) ?? [],
		'draft and history due labels keep the space before the middle dot'
	).toHaveLength(2);
	expect(queueText).not.toMatch(/\S·/);

	// The detail sheet header uses the same separator.
	await page.locator('aside.queue .queue-list button', { hasText: 'Completada' }).first().click();
	const sheet = page.locator('[data-slot="sheet-content"]');
	await expect(sheet).toBeVisible();
	const sheetText = await sheet.innerText();
	expect(sheetText, 'sheet header due separator').toMatch(/\S · Vence 15 de jun de 2030/);
	expect(sheetText).not.toMatch(/\S·/);
	await page.keyboard.press('Escape');
	await expect(sheet).toBeHidden();

	// The product picker shows the product's own unit next to its stock.
	await page.locator('#add-product').fill(productName);
	const option = page.locator('[role="option"]', { hasText: productName }).first();
	await expect(option).toBeVisible();
	await expect(option).toContainText(`12,5 ${unitCode}`);
	await expect(option).not.toContainText('unidad');
	await cancelPurchaseDraft(page, openDraft.id);
});
