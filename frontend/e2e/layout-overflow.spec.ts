import { expect, test, type Page } from '@playwright/test';
import { cancelPurchaseDraft, openFreshPurchaseDraft } from './lib/purchases';

function requiredEnv(name: string): string {
	const value = process.env[name];
	if (!value) {
		throw new Error(`Missing required environment variable: ${name}`);
	}
	return value;
}

type ApiResult = { status: number; body: unknown };

async function api(
	page: Page,
	path: string,
	options: { method?: string; body?: unknown } = {}
): Promise<ApiResult> {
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

async function queueOverflow(page: Page) {
	return page.evaluate(() => {
		const list = document.querySelector('aside.queue .queue-list') as HTMLElement | null;
		if (!list) return null;
		const listRect = list.getBoundingClientRect();
		const buttons = Array.from(list.querySelectorAll('button')).map((button) => {
			const rect = button.getBoundingClientRect();
			return {
				text: (button.textContent ?? '').trim().slice(0, 48),
				scrollOverflow: button.scrollWidth - button.clientWidth,
				rightOverflow: Math.ceil(rect.right - listRect.right)
			};
		});
		const clientWidth = document.documentElement.clientWidth;
		const offenders = Array.from(document.querySelectorAll('*'))
			.map((element) => {
				const rect = element.getBoundingClientRect();
				return {
					tag: element.tagName.toLowerCase(),
					className: String((element as HTMLElement).className ?? '').slice(0, 120),
					right: Math.ceil(rect.right),
					text: (element.textContent ?? '').trim().slice(0, 40)
				};
			})
			.filter((entry) => entry.right > clientWidth + 1)
			.sort((a, b) => b.right - a.right)
			.slice(0, 4);
		return {
			listScrollOverflow: list.scrollWidth - list.clientWidth,
			documentScrollOverflow: document.documentElement.scrollWidth - clientWidth,
			offenders,
			buttons
		};
	});
}

async function expectQueueFits(page: Page, viewport: number) {
	const metrics = await queueOverflow(page);
	expect(metrics, `queue list missing at ${viewport}px`).not.toBeNull();
	expect(metrics!.listScrollOverflow, `queue list overflows at ${viewport}px`).toBeLessThanOrEqual(1);
	expect(
		metrics!.documentScrollOverflow,
		`document overflows at ${viewport}px: ${JSON.stringify(metrics!.offenders)}`
	).toBeLessThanOrEqual(1);
	expect(metrics!.buttons.length, `no cards found at ${viewport}px`).toBeGreaterThan(0);
	for (const button of metrics!.buttons) {
		expect(button.scrollOverflow, `card scrolls horizontally at ${viewport}px: ${button.text}`).toBeLessThanOrEqual(1);
		expect(button.rightOverflow, `card escapes the queue at ${viewport}px: ${button.text}`).toBeLessThanOrEqual(1);
	}
}

test('long free text stays inside purchase cards, the purchase sheet and the supplier ledger', async ({ page }) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');
	const stamp = Date.now().toString(36);

	// Legal maxima, unbroken so a missing wrap rule cannot hide behind spaces.
	const supplierName = `Overflow supplier ${stamp} ${'Largo'.repeat(40)}`.slice(0, 200);
	const productName = `Overflow product ${stamp} ${'Producto'.repeat(40)}`.slice(0, 200);
	const productSku = `OVF-${stamp}-${'X'.repeat(64)}`.slice(0, 64);
	const externalReference = 'R'.repeat(120);
	const draftReference = 'D'.repeat(120);
	const purchaseNote = 'N'.repeat(500);
	const ledgerNote = 'M'.repeat(500);
	const paymentReference = `TRF & <123> "quote" ${'R'.repeat(120)}`.slice(0, 120);

	await login(page, username, password);

	const supplier = await must(page, '/api/v1/suppliers', {
		method: 'POST',
		body: { name: supplierName }
	});
	const product = await must(page, '/api/v1/products', {
		method: 'POST',
		body: { kind: 'product', name: productName, sku: productSku, price: '40.00' }
	});
	const wallet = await must(page, '/api/v1/wallets', {
		method: 'POST',
		body: { name: `Overflow wallet ${stamp}` }
	});
	const method = await must(page, '/api/v1/payment-methods', {
		method: 'POST',
		body: { name: `Overflow method ${stamp}`, wallet_id: wallet.id }
	});

	// Completed purchase with a 120-char external reference, a 500-char note, a
	// 120-char tender reference and a 200-char product name/SKU.
	const completedDraft = await openFreshPurchaseDraft(page);
	await must(page, `/api/v1/purchases/${completedDraft.id}/supplier`, {
		method: 'PUT',
		body: { supplier_id: supplier.id }
	});
	await must(page, `/api/v1/purchases/${completedDraft.id}/items`, {
		method: 'POST',
		body: { product_id: product.id, quantity: '1', unit_cost: '40.00' }
	});
	await must(page, `/api/v1/purchases/${completedDraft.id}/external-reference`, {
		method: 'PUT',
		body: { external_reference: externalReference }
	});
	await must(page, `/api/v1/purchases/${completedDraft.id}/complete`, {
		method: 'POST',
		body: {
			payments: [{ payment_method_id: method.id, amount: '40.00', reference_number: paymentReference }],
			note: purchaseNote
		}
	});

	// A fresh draft so the queue shows both the draft card and the history card.
	const openDraft = await openFreshPurchaseDraft(page);
	await must(page, `/api/v1/purchases/${openDraft.id}/supplier`, {
		method: 'PUT',
		body: { supplier_id: supplier.id }
	});
	await must(page, `/api/v1/purchases/${openDraft.id}/external-reference`, {
		method: 'PUT',
		body: { external_reference: draftReference }
	});
	await must(page, `/api/v1/purchases/${openDraft.id}/items`, {
		method: 'POST',
		body: { product_id: product.id, quantity: '1', unit_cost: '10.00' }
	});

	// Supplier payment whose 120-char tender reference and 500-char note reach the ledger drawer.
	await must(page, `/api/v1/suppliers/${supplier.id}/payments`, {
		method: 'POST',
		body: {
			payment_method_id: method.id,
			amount: '15.00',
			reference_number: paymentReference,
			note: ledgerNote
		}
	});

	// Rule 1: the purchases queue never stretches past its column.
	await page.setViewportSize({ width: 1280, height: 900 });
	await page.goto('/operations/purchases');
	await expect(page.locator('aside.queue .queue-list')).toBeVisible();
	await expect(page.locator('aside.queue .queue-list').getByText(externalReference, { exact: false })).toBeVisible();
	// The draft workspace is visible with the long product name in its items table.
	await expect(page.getByRole('heading', { name: 'Open draft', level: 2 })).toBeVisible();
	await expect(page.locator('main').getByText(productName, { exact: false }).first()).toBeVisible();
	await expectQueueFits(page, 1280);

	await page.setViewportSize({ width: 479, height: 900 });
	await expectQueueFits(page, 479);

	// Rule 2: the purchase detail sheet keeps its content inside the 580px sheet.
	await page.setViewportSize({ width: 1280, height: 900 });
	const historyCard = page.locator('aside.queue .queue-list button', { hasText: externalReference }).first();
	await historyCard.click();
	const sheet = page.locator('[data-slot="sheet-content"]');
	await expect(sheet).toBeVisible();
	for (const content of [externalReference, purchaseNote, productName, productSku, paymentReference]) {
		await expect(sheet.getByText(content, { exact: false }).first(), `sheet content missing: ${content.slice(0, 24)}`).toBeVisible();
	}

	const sheetMetrics = await sheet.evaluate((el) => {
		const root = el as HTMLElement;
		const rootRect = root.getBoundingClientRect();
		const dds = Array.from(root.querySelectorAll('dl dd')).map((dd) => {
			const node = dd as HTMLElement;
			const rect = node.getBoundingClientRect();
			return {
				text: (node.textContent ?? '').trim().slice(0, 16),
				scrollOverflow: node.scrollWidth - node.clientWidth,
				rightOverflow: Math.ceil(rect.right - rootRect.right)
			};
		});
		const wrappers = Array.from(root.querySelectorAll('[data-slot="table-container"]')).map((wrapper) => {
			const node = wrapper as HTMLElement;
			return { scrollOverflow: node.scrollWidth - node.clientWidth };
		});
		return {
			rootScrollOverflow: root.scrollWidth - root.clientWidth,
			dds,
			wrappers
		};
	});
	expect(sheetMetrics.rootScrollOverflow, 'sheet content scrolls horizontally').toBeLessThanOrEqual(1);
	expect(sheetMetrics.dds.length, 'sheet meta rows missing').toBe(2);
	for (const dd of sheetMetrics.dds) {
		expect(dd.scrollOverflow, `sheet meta row scrolls horizontally: ${dd.text}`).toBeLessThanOrEqual(1);
		expect(dd.rightOverflow, `sheet meta row escapes the sheet: ${dd.text}`).toBeLessThanOrEqual(1);
	}
	expect(sheetMetrics.wrappers.length, 'sheet tables missing').toBe(2);
	for (const wrapper of sheetMetrics.wrappers) {
		expect(wrapper.scrollOverflow, 'sheet table scrolls horizontally').toBeLessThanOrEqual(1);
	}

	// Rule 3: a long tender reference wraps inside its supplier ledger card.
	await page.goto(`/suppliers?id=${supplier.id}`);
	const ledger = page.locator('[data-slot="balance-ledger"]');
	await expect(ledger).toBeVisible();
	await expect(ledger.getByText(paymentReference, { exact: false }).first()).toBeVisible();
	await expect(ledger.getByText(ledgerNote, { exact: false }).first()).toBeVisible();

	for (const viewport of [1280, 479]) {
		await page.setViewportSize({ width: viewport, height: 900 });
		const ledgerMetrics = await ledger.evaluate((el, texts) => {
			const root = el as HTMLElement;
			const lines = Array.from(root.querySelectorAll('div'))
				.filter(
					(node) =>
						node.children.length === 0 && texts.some((text) => (node.textContent ?? '').includes(text))
				)
				.map((node) => {
					const line = node as HTMLElement;
					const card = line.closest('button');
					const lineRect = line.getBoundingClientRect();
					const cardRect = card?.getBoundingClientRect();
					return {
						scrollOverflow: line.scrollWidth - line.clientWidth,
						rightOverflow: cardRect ? Math.ceil(lineRect.right - cardRect.right) : null,
						cardScrollOverflow: card ? card.scrollWidth - card.clientWidth : null
					};
				});
			return {
				rootScrollOverflow: root.scrollWidth - root.clientWidth,
				lines
			};
		}, [paymentReference, ledgerNote]);
		expect(ledgerMetrics.lines.length, `ledger reference/note missing at ${viewport}px`).toBeGreaterThanOrEqual(2);
		expect(ledgerMetrics.rootScrollOverflow, `ledger overflows at ${viewport}px`).toBeLessThanOrEqual(1);
		for (const line of ledgerMetrics.lines) {
			expect(line.scrollOverflow, `ledger line overflows at ${viewport}px`).toBeLessThanOrEqual(1);
			expect(line.rightOverflow, `ledger line escapes its card at ${viewport}px`).toBeLessThanOrEqual(1);
			expect(line.cardScrollOverflow, `ledger card overflows at ${viewport}px`).toBeLessThanOrEqual(1);
		}
	}
	await cancelPurchaseDraft(page, openDraft.id);
});

test('customer ledger reference and note wrap inside their card', async ({ page }) => {
	const stamp = Date.now().toString(36);
	const reference = `TRF & <123> "quote" ${'R'.repeat(120)}`.slice(0, 120);
	const note = 'N'.repeat(500);
	await login(page, requiredEnv('E2E_USERNAME'), requiredEnv('E2E_PASSWORD'));
	const customer = await must(page, '/api/v1/customers', {
		method: 'POST',
		body: { name: `Overflow customer ${stamp}` }
	});
	const wallet = await must(page, '/api/v1/wallets', {
		method: 'POST',
		body: { name: `Overflow customer wallet ${stamp}` }
	});
	const method = await must(page, '/api/v1/payment-methods', {
		method: 'POST',
		body: { name: `Overflow customer method ${stamp}`, wallet_id: wallet.id }
	});
	await must(page, `/api/v1/customers/${customer.id}/receipts`, {
		method: 'POST',
		body: { payment_method_id: method.id, amount: '15.00', reference_number: reference, note }
	});

	await page.goto(`/customers?id=${customer.id}`);
	const ledger = page.locator('[data-slot="balance-ledger"]');
	await expect(ledger).toBeVisible();
	await expect(ledger.getByText(reference, { exact: false }).first()).toBeVisible();
	await expect(ledger.getByText(note, { exact: false }).first()).toBeVisible();

	for (const viewport of [1280, 479]) {
		await page.setViewportSize({ width: viewport, height: 900 });
		const metrics = await ledger.evaluate((el, texts) => {
			const root = el as HTMLElement;
			const lines = Array.from(root.querySelectorAll('div'))
				.filter(
					(node) =>
						node.children.length === 0 && texts.some((text) => (node.textContent ?? '').includes(text))
				)
				.map((node) => {
					const line = node as HTMLElement;
					const card = line.closest('button');
					const lineRect = line.getBoundingClientRect();
					const cardRect = card?.getBoundingClientRect();
					return {
						scrollOverflow: line.scrollWidth - line.clientWidth,
						rightOverflow: cardRect ? Math.ceil(lineRect.right - cardRect.right) : null,
						cardScrollOverflow: card ? card.scrollWidth - card.clientWidth : null
					};
				});
			return { rootScrollOverflow: root.scrollWidth - root.clientWidth, lines };
		}, [reference, note]);
		expect(metrics.lines.length, `customer ledger reference/note missing at ${viewport}px`).toBeGreaterThanOrEqual(2);
		expect(metrics.rootScrollOverflow, `customer ledger overflows at ${viewport}px`).toBeLessThanOrEqual(1);
		for (const line of metrics.lines) {
			expect(line.scrollOverflow, `customer ledger line overflows at ${viewport}px`).toBeLessThanOrEqual(1);
			expect(line.rightOverflow, `customer ledger line escapes its card at ${viewport}px`).toBeLessThanOrEqual(1);
			expect(line.cardScrollOverflow, `customer ledger card overflows at ${viewport}px`).toBeLessThanOrEqual(1);
		}
	}
});
