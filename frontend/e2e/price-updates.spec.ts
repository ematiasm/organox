import { randomUUID } from 'node:crypto';
import { expect, test, type APIResponse, type Locator, type Page } from '@playwright/test';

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

type HttpMethod = 'GET' | 'POST' | 'PUT' | 'PATCH';

async function api<T>(
	page: Page,
	method: HttpMethod,
	path: string,
	options: { data?: unknown; status: number }
): Promise<T> {
	const response = await page.request.fetch(path, {
		method,
		...(options.data === undefined ? {} : { data: options.data })
	});
	expect(response.status(), `${method} ${path}`).toBe(options.status);
	if (options.status === 204) return undefined as T;
	return (await response.json()) as T;
}

function headerValue(response: APIResponse, name: string): string {
	const headers = response.headers();
	const key = Object.keys(headers).find((candidate) => candidate.toLowerCase() === name);
	return key ? (headers[key] ?? '') : '';
}

async function expectPdf(response: APIResponse, label: string): Promise<void> {
	expect(response.status(), label).toBe(200);
	expect(headerValue(response, 'content-type'), label).toBe('application/pdf');
	const bytes = await response.body();
	expect(bytes.length, `${label} bytes`).toBeGreaterThan(5);
	expect(bytes.subarray(0, 5).toString('latin1'), `${label} magic`).toBe('%PDF-');
}

async function expectNoHorizontalOverflow(locator: Locator, label: string): Promise<void> {
	const metrics = await locator.evaluate((element) => ({
		scrollWidth: element.scrollWidth,
		clientWidth: element.clientWidth
	}));
	expect(metrics.scrollWidth, `${label} scroll width`).toBeLessThanOrEqual(metrics.clientWidth);
}

async function expectInsideViewport(
	page: Page,
	locator: Locator,
	label: string
): Promise<void> {
	const box = await locator.boundingBox();
	if (!box) throw new Error(`${label} has no bounding box`);
	const viewport = page.viewportSize();
	if (!viewport) throw new Error('viewport size is missing');
	expect(box.x, `${label} left edge`).toBeGreaterThanOrEqual(0);
	expect(box.x + box.width, `${label} right edge`).toBeLessThanOrEqual(viewport.width);
}

async function expectNotClipped(locator: Locator, label: string): Promise<void> {
	const metrics = await locator.evaluate((element) => ({
		scrollWidth: element.scrollWidth,
		clientWidth: element.clientWidth
	}));
	expect(metrics.scrollWidth, `${label} clipped width`).toBeLessThanOrEqual(metrics.clientWidth);
}

type WalletSeed = {
	walletId: string;
	walletName: string;
	methodId: string;
	methodName: string;
};

async function seedWalletAndMethod(page: Page, stamp: string): Promise<WalletSeed> {
	const walletName = `E2E price wallet ${stamp}`;
	const methodName = `E2E price method ${stamp}`;
	const wallet = await api<{ id: string }>(page, 'POST', '/api/v1/wallets', {
		data: { name: walletName },
		status: 201
	});
	const method = await api<{ id: string }>(page, 'POST', '/api/v1/payment-methods', {
		data: { name: methodName, wallet_id: wallet.id },
		status: 201
	});
	await api<{ id: string }>(page, 'POST', `/api/v1/wallets/${wallet.id}/movements`, {
		data: {
			kind: 'adjustment_in',
			amount: '500.00',
			note: `E2E price opening ${stamp}`
		},
		status: 201
	});
	return { walletId: wallet.id, walletName, methodId: method.id, methodName };
}

type ProductSeed = { id: string; name: string; sku: string };

async function seedProduct(
	page: Page,
	stamp: string,
	label: string,
	price = '100.00'
): Promise<ProductSeed> {
	const name = `E2E price product ${label} ${stamp}`;
	const sku = `EP-${label.toUpperCase()}-${stamp}`;
	const product = await api<{ id: string }>(page, 'POST', '/api/v1/products', {
		data: { kind: 'product', name, sku, price },
		status: 201
	});
	await api<{ id: string }>(page, 'POST', '/api/v1/stock-adjustments', {
		data: {
			reason: 'count_correction',
			note: 'Seed stock for E2E',
			items: [{ product_id: product.id, direction: 'in', quantity: '10' }]
		},
		status: 201
	});
	return { id: product.id, name, sku };
}

type CustomerSeed = { id: string; name: string; taxId: string };

async function seedCustomer(page: Page, stamp: string, label: string): Promise<CustomerSeed> {
	const name = `E2E price customer ${label} ${stamp}`;
	const taxId = `EP-${label.toUpperCase()}-${stamp}`;
	const customer = await api<{ id: string }>(page, 'POST', '/api/v1/customers', {
		data: { name, tax_id: taxId },
		status: 201
	});
	return { id: customer.id, name, taxId };
}

async function seedOnAccountSale(
	page: Page,
	input: {
		customerId: string;
		productId: string;
		quantity: string;
		onAccount: string;
	}
): Promise<{ saleId: string; docNumber: number }> {
	const draft = await api<{ id: string }>(page, 'POST', '/api/v1/sales/draft', {
		status: 201
	});
	await api<void>(page, 'PUT', `/api/v1/sales/${draft.id}/customer`, {
		data: { customer_id: input.customerId },
		status: 204
	});
	await api<{ total: string }>(page, 'POST', `/api/v1/sales/${draft.id}/items`, {
		data: { product_id: input.productId, quantity: input.quantity },
		status: 200
	});
	const completed = await api<{ doc_number: number; total: string }>(
		page,
		'POST',
		`/api/v1/sales/${draft.id}/complete`,
		{
			data: { payments: [], on_account: input.onAccount },
			status: 200
		}
	);
	expect(completed.total).toBe(input.onAccount);
	return { saleId: draft.id, docNumber: completed.doc_number };
}

async function updateProductPrice(page: Page, productId: string, price: string): Promise<void> {
	await api<void>(page, 'PATCH', `/api/v1/products/${productId}`, {
		data: { price },
		status: 204
	});
}

type ReceiptResponse = {
	receipt_id: string;
	doc_number: number | null;
	balance: string;
	available_credit: string;
	allocations: { sale_id: string; outstanding: string }[];
	emitted_debit_notes: {
		id: string;
		doc_number: number;
		sale_id: string;
		total: string;
	}[];
};

type EmitDebitNotesResponse = {
	total_delta: string;
	debit_notes: {
		id: string;
		doc_number: number;
		total: string;
	}[];
};

type CreditNoteResponse = {
	doc_number: number;
	total: string;
	debt_cancelled: string;
	credit_granted: string;
	refunds: unknown[];
};

test.afterAll(async ({ browser }) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');
	const context = await browser.newContext({
		baseURL: process.env.E2E_BASE ?? 'http://localhost:3001'
	});
	const page = await context.newPage();
	try {
		await login(page, username, password);
		await api<void>(page, 'PATCH', '/api/v1/settings', {
			data: {
				unpaid_sale_price_update_enabled: false,
				unpaid_sale_price_update_timing: 'immediately',
				unpaid_sale_price_update_direction: 'up_only',
				unpaid_sale_price_update_allow_waive: true
			},
			status: 200
		});
	} finally {
		await context.close();
	}
});

test('owner configures price updates, collects partially, reads DN- PDFs and batch-updates receivables (S1-S7)', async ({
	page
}) => {
	test.setTimeout(90_000);
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');
	const stamp = randomUUID().slice(0, 8);
	const errors = watchErrors(page);

	await login(page, username, password);

	// --- 1. Owner settings persist across reload --------------------------
	await page.goto('/settings/sales');
	await expect(page.getByRole('heading', { name: 'Sales and stock', level: 1 })).toBeVisible();

	const settingsEnabled = page.getByRole('checkbox', {
		name: /Enable automatic price updates on unpaid customer sales/
	});
	await expect(settingsEnabled).not.toBeChecked();
	await settingsEnabled.check();

	const timingImmediately = page.getByRole('radio', { name: /^Immediately/ });
	const directionUpOnly = page.getByRole('radio', { name: /^Increases only/ });
	const allowWaive = page.getByRole('checkbox', {
		name: /^Allow the owner to omit price updates on a receipt/
	});
	await expect(timingImmediately).toBeEnabled();
	await timingImmediately.check();
	await directionUpOnly.check();
	await allowWaive.check();

	const savePriceSettings = page.getByRole('button', {
		name: 'Save price update settings',
		exact: true
	});
	await expect(savePriceSettings).toBeEnabled();
	const patchSettingsPromise = page.waitForResponse(
		(res) =>
			new URL(res.url()).pathname === '/api/v1/settings' &&
			res.request().method() === 'PATCH'
	);
	await savePriceSettings.click();
	expect((await patchSettingsPromise).status()).toBe(200);

	await page.reload();
	await expect(page.getByRole('heading', { name: 'Sales and stock', level: 1 })).toBeVisible();
	await expect(
		page.getByRole('checkbox', {
			name: /Enable automatic price updates on unpaid customer sales/
		})
	).toBeChecked();
	await expect(page.getByRole('radio', { name: /^Immediately/ })).toBeChecked();
	await expect(page.getByRole('radio', { name: /^Increases only/ })).toBeChecked();
	await expect(
		page.getByRole('checkbox', { name: /^Allow the owner to omit price updates on a receipt/ })
	).toBeChecked();

	// --- 2. Customer Drawer Artboard 03 and partial collection -------------
	const wallet = await seedWalletAndMethod(page, stamp);
	const product = await seedProduct(page, stamp, 'main', '100.00');
	const customer = await seedCustomer(page, stamp, 'main');
	const sale = await seedOnAccountSale(page, {
		customerId: customer.id,
		productId: product.id,
		quantity: '2',
		onAccount: '200.00'
	});
	await updateProductPrice(page, product.id, '120.00');

	const drawer = page.locator('[data-slot="sheet-content"]');
	await page.goto(`/customers?id=${customer.id}`);
	await expect(drawer).toBeVisible();

	const balanceSection = drawer.locator('section').first();
	const balanceCard = balanceSection.locator('div').first();
	await expect(balanceSection.getByText('Available credit', { exact: true })).toHaveCount(0);
	await expect(balanceCard.getByText('200.00', { exact: true })).toBeVisible();
	const pendingCallout = balanceCard.locator('[data-tone="warn"]');
	await expect(pendingCallout).toContainText('+40.00');
	await expect(pendingCallout).toContainText('240.00');

	await drawer.getByRole('button', { name: 'Collect payment', exact: true }).click();
	const collectionForm = drawer.locator('form').filter({ hasText: 'Review price updates' });
	await expect(collectionForm.getByRole('tab', { name: /Review price updates/ })).toHaveAttribute(
		'aria-selected',
		'true'
	);

	const ownerApplyCheckbox = collectionForm.getByRole('checkbox', {
		name: /Apply price updates on unpaid sales/
	});
	await expect(ownerApplyCheckbox).toBeChecked();
	const saleArticle = collectionForm.locator('article').filter({ hasText: product.name });
	await expect(saleArticle).toContainText('2 unit · 100.00 → 120.00');
	await expect(saleArticle).toContainText('+40.00');

	await ownerApplyCheckbox.uncheck();
	await expect(
		collectionForm.getByRole('button', { name: /Continue to payment \(200\.00\)/ })
	).toBeVisible();
	await expect(collectionForm).toContainText('Price updates skipped · balance stays 200.00');

	await ownerApplyCheckbox.check();
	await expect(
		collectionForm.getByRole('button', { name: /Continue to payment \(240\.00\)/ })
	).toBeVisible();
	await expect(collectionForm).toContainText('+40.00 across 1 open sale · new balance 240.00');

	await collectionForm
		.getByRole('button', { name: /Continue to payment \(240\.00\)/ })
		.click();
	await expect(
		collectionForm.getByRole('tab', { name: /Payment & receipt/ })
	).toHaveAttribute('aria-selected', 'true');

	const preview = page.locator('aside[aria-labelledby="receipt-preview-heading"]');
	await expect(preview).toBeVisible();
	await expect(preview.getByRole('heading', { name: 'Receipt preview' })).toBeVisible();
	await expect(preview).toContainText('Original sale balance');
	await expect(preview).toContainText('Adjusted balance');
	await expect(preview).toContainText('+40.00');
	await expect(preview).toContainText('Payment to record');
	await expect(preview).toContainText('Not selected yet');
	await expect(preview).not.toContainText('No payment collected');

	const format80 = preview.getByRole('button', { name: '80mm', exact: true });
	const formatA4 = preview.getByRole('button', { name: 'A4', exact: true });
	await expect(format80).toHaveAttribute('aria-pressed', 'true');
	await formatA4.click();
	await expect(preview.locator('[data-format]')).toHaveAttribute('data-format', 'a4');
	await expect(formatA4).toHaveAttribute('aria-pressed', 'true');
	await format80.click();
	await expect(preview.locator('[data-format]')).toHaveAttribute('data-format', '80mm');
	await expect(format80).toHaveAttribute('aria-pressed', 'true');

	await drawer.locator('#receipt-amount').fill('120.00');
	await drawer.locator('#receipt-method').click();
	await page
		.getByRole('option', { name: new RegExp(wallet.methodName) })
		.first()
		.click();

	const receiptPromise = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/customers/${customer.id}/receipts`) &&
			res.request().method() === 'POST'
	);
	await drawer.getByRole('button', { name: 'Confirm & issue receipt', exact: true }).click();
	const receiptRes = await receiptPromise;
	expect(receiptRes.status()).toBe(201);
	const receipt = (await receiptRes.json()) as ReceiptResponse;
	expect(receipt.balance).toBe('120.00');
	expect(receipt.emitted_debit_notes).toHaveLength(1);
	const emittedDebitNote = receipt.emitted_debit_notes[0];
	expect(emittedDebitNote?.total).toBe('40.00');
	if (!emittedDebitNote || receipt.doc_number === null) {
		throw new Error('receipt must include PAY doc number and one emitted debit note');
	}

	const receiptOutcome = drawer
		.getByRole('status')
		.filter({ hasText: 'Receipt recorded.' });
	await expect(receiptOutcome).toBeVisible();
	await expect(receiptOutcome).toContainText(`PAY-${receipt.doc_number}`);
	await expect(receiptOutcome).toContainText(`DN-${emittedDebitNote.doc_number}`);
	await expect(balanceCard.getByText('120.00', { exact: true })).toBeVisible();

	// Second price increase: 50% unpaid revaluation of 120.00 → +30.00 pending.
	await updateProductPrice(page, product.id, '150.00');
	await page.reload();
	await expect(drawer).toBeVisible();
	const balanceSectionAfter = drawer.locator('section').first();
	const balanceCardAfter = balanceSectionAfter.locator('div').first();
	await expect(balanceCardAfter.getByText('120.00', { exact: true })).toBeVisible();
	const pendingAfter = balanceCardAfter.locator('[data-tone="warn"]');
	await expect(pendingAfter).toContainText('+30.00');
	await expect(pendingAfter).toContainText('150.00');

	await drawer.getByRole('button', { name: 'Collect payment', exact: true }).click();
	const proportionalForm = drawer.locator('form').filter({ hasText: 'Review price updates' });
	const proportionalArticle = proportionalForm
		.locator('article')
		.filter({ hasText: product.name });
	await expect(proportionalArticle).toContainText('50% unpaid');
	await expect(proportionalArticle).toContainText('2 unit · 50% unpaid · 120.00 → 150.00');
	await expect(proportionalArticle).toContainText('+30.00');
	await expect(proportionalArticle).toContainText('150.00');
	await proportionalForm.getByRole('button', { name: 'Close', exact: true }).click();

	// --- 3. Debit Note dialog and PDF endpoints ----------------------------
	const debitNoteNumber = `DN-${emittedDebitNote.doc_number}`;
	const ledger = drawer.locator('[data-slot="balance-ledger"]');
	const debitNoteRow = ledger
		.getByRole('button')
		.filter({ hasText: debitNoteNumber })
		.first();
	await expect(debitNoteRow).toBeVisible();
	await debitNoteRow.click();

	const documentDialog = page.locator('[data-slot="account-document-dialog"]');
	await expect(documentDialog).toBeVisible();
	const debitNoteTitle = documentDialog.locator('[data-slot="dialog-title"]');
	await expect(debitNoteTitle).toContainText('Debit note');
	await expect(debitNoteTitle).toContainText(debitNoteNumber);
	await expect(documentDialog).toContainText('Debit note total');
	await expect(documentDialog.locator('thead')).toContainText('Previous price');
	await expect(documentDialog.locator('thead')).toContainText('New price');
	await expect(documentDialog.locator('thead')).toContainText('Adjustment');
	const documentItemRow = documentDialog
		.locator('tbody tr')
		.filter({ hasText: product.name });
	await expect(documentItemRow).toContainText('2');
	await expect(documentItemRow).toContainText('100.00');
	await expect(documentItemRow).toContainText('120.00');
	await expect(documentItemRow).toContainText('+40.00');
	await documentDialog
		.locator('[data-slot="dialog-footer"]')
		.getByRole('button', { name: 'Close', exact: true })
		.click();
	await expect(documentDialog).toBeHidden();

	const debitNotePdfA4 = await page.request.get(
		`/api/v1/customers/${customer.id}/debit-notes/${emittedDebitNote.id}/pdf?format=a4`
	);
	await expectPdf(debitNotePdfA4, 'debit note A4 PDF');
	const debitNotePdfTicket = await page.request.get(
		`/api/v1/customers/${customer.id}/debit-notes/${emittedDebitNote.id}/pdf?format=ticket80`
	);
	await expectPdf(debitNotePdfTicket, 'debit note ticket80 PDF');
	const receiptPdfA4 = await page.request.get(
		`/api/v1/customers/${customer.id}/receipts/${receipt.receipt_id}/pdf?format=a4`
	);
	await expectPdf(receiptPdfA4, 'receipt A4 PDF');

	// --- 4. Receivables batch manual update --------------------------------
	await page.goto('/receivables');
	await expect(page.getByRole('heading', { name: 'Receivables', level: 1 })).toBeVisible();
	const receivablesRow = page
		.locator('tbody tr')
		.filter({ hasText: customer.name })
		.first();
	await expect(receivablesRow).toContainText('120.00');

	await page.getByRole('button', { name: 'Update unpaid sale prices', exact: true }).click();
	const batchDialog = page.locator('[data-slot="receivables-price-update-dialog"]');
	await expect(batchDialog).toBeVisible();
	await expect(batchDialog.locator('[data-slot="dialog-title"]')).toContainText(
		'Batch price updates'
	);

	const batchCustomer = batchDialog.locator('article').filter({ hasText: customer.name });
	await expect(batchCustomer).toBeVisible();
	await expect(batchCustomer).toContainText(`S-${sale.docNumber}`);
	await expect(batchCustomer).toContainText('+30.00');

	const applyBatchPromise = page.waitForResponse(
		(res) =>
			res.url().endsWith('/api/v1/accounts/receivables/price-updates/apply') &&
			res.request().method() === 'POST'
	);
	await batchDialog.getByRole('button', { name: 'Apply price updates', exact: true }).click();
	const applyBatchRes = await applyBatchPromise;
	expect(applyBatchRes.status()).toBe(201);
	const batchResult = (await applyBatchRes.json()) as {
		sale_count: number;
		total_delta: string;
		debit_notes: { doc_number: number }[];
	};
	expect(batchResult.sale_count).toBe(1);
	expect(batchResult.total_delta).toBe('30.00');
	expect(batchResult.debit_notes).toHaveLength(1);
	const batchDebitNote = batchResult.debit_notes[0];
	if (!batchDebitNote) throw new Error('batch apply must emit one debit note');

	await expect(batchDialog).toContainText('Price updates applied.');
	await expect(batchDialog).toContainText('1 sale updated');
	await expect(batchDialog).toContainText('1 debit note issued');
	await expect(batchDialog).toContainText(`DN-${batchDebitNote.doc_number}`);
	await batchDialog
		.locator('[data-slot="dialog-footer"]')
		.getByRole('button', { name: 'Close', exact: true })
		.click();
	await expect(batchDialog).toBeHidden();

	await expect(receivablesRow).toContainText('150.00');

	await page.goto(`/customers?id=${customer.id}`);
	await expect(drawer).toBeVisible();
	const reopenedBalanceCard = drawer.locator('section').first().locator('div').first();
	await expect(reopenedBalanceCard.getByText('150.00', { exact: true })).toBeVisible();
	await expect(
		drawer.locator('[data-slot="balance-ledger"]').getByRole('button').filter({ hasText: 'DN-' })
	).toHaveCount(2);
	await expect(reopenedBalanceCard.locator('[data-tone="warn"]')).toHaveCount(0);
	const account = await api<{
		pending_price_update_total: string;
		pending_price_updates: unknown[];
	}>(page, 'GET', `/api/v1/customers/${customer.id}/account`, { status: 200 });
	expect(account.pending_price_update_total).toBe('0.00');
	expect(account.pending_price_updates).toEqual([]);

	expect(errors.pageErrors).toEqual([]);
	expect(errors.consoleErrors).toEqual([]);
});

test('mobile 390px customer drawer keeps both collection steps inside the viewport', async ({
	page
}) => {
	test.setTimeout(90_000);
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');
	const stamp = randomUUID().slice(0, 8);
	const errors = watchErrors(page);

	await login(page, username, password);
	await api<{ unpaid_sale_price_update_enabled: boolean }>(page, 'PATCH', '/api/v1/settings', {
		data: {
			unpaid_sale_price_update_enabled: true,
			unpaid_sale_price_update_timing: 'immediately',
			unpaid_sale_price_update_direction: 'up_only',
			unpaid_sale_price_update_allow_waive: true
		},
		status: 200
	});

	const wallet = await seedWalletAndMethod(page, stamp);
	const product = await seedProduct(page, stamp, 'mobile', '100.00');
	const customer = await seedCustomer(page, stamp, 'mobile');
	await seedOnAccountSale(page, {
		customerId: customer.id,
		productId: product.id,
		quantity: '2',
		onAccount: '200.00'
	});
	await updateProductPrice(page, product.id, '120.00');

	await page.setViewportSize({ width: 390, height: 844 });
	await page.goto(`/customers?id=${customer.id}`);
	const drawer = page.locator('[data-slot="sheet-content"]');
	await expect(drawer).toBeVisible();
	const drawerBody = drawer.locator('[data-slot="drawer-body"]');
	const previewBar = drawer.locator('[data-slot="receipt-preview-bar"]');
	await expectNoHorizontalOverflow(drawerBody, 'customer drawer body');

	await drawer.getByRole('button', { name: 'Collect payment', exact: true }).click();
	const collectionForm = drawer.locator('form').filter({ hasText: 'Review price updates' });
	await expect(collectionForm.getByRole('tab', { name: /Review price updates/ })).toHaveAttribute(
		'aria-selected',
		'true'
	);
	await expectNoHorizontalOverflow(drawerBody, 'collection step 1');
	await expect(previewBar).toBeVisible();

	const reviewTab = collectionForm.getByRole('tab', { name: /Review price updates/ });
	const paymentTab = collectionForm.getByRole('tab', { name: /Payment & receipt/ });
	const closeStep = collectionForm.getByRole('button', { name: 'Close', exact: true });
	for (const [label, locator] of [
		['review step chip', reviewTab],
		['payment step chip', paymentTab],
		['collection close button', closeStep]
	] as const) {
		await expectInsideViewport(page, locator, label);
		await expectNotClipped(locator, label);
	}

	await collectionForm
		.getByRole('button', { name: /Continue to payment \(240\.00\)/ })
		.click();
	await expect(collectionForm.getByRole('tab', { name: /Payment & receipt/ })).toHaveAttribute(
		'aria-selected',
		'true'
	);
	await expectNoHorizontalOverflow(drawerBody, 'collection step 2');

	const noteInput = drawer.locator('#receipt-note');
	await expect(noteInput).toBeVisible();
	await noteInput.scrollIntoViewIfNeeded();
	await expectInsideViewport(page, noteInput, 'note input');
	await expect(previewBar).toBeVisible();
	const noteBox = await noteInput.boundingBox();
	const barBox = await previewBar.boundingBox();
	if (!noteBox || !barBox) throw new Error('note input and preview bar need bounding boxes');
	const overlaps =
		noteBox.x < barBox.x + barBox.width &&
		barBox.x < noteBox.x + noteBox.width &&
		noteBox.y < barBox.y + barBox.height &&
		barBox.y < noteBox.y + noteBox.height;
	expect(overlaps, 'mobile receipt preview bar overlaps the note input').toBe(false);

	await drawer.locator('#receipt-method').click();
	await page
		.getByRole('option', { name: new RegExp(wallet.methodName) })
		.first()
		.click();

	expect(errors.pageErrors).toEqual([]);
	expect(errors.consoleErrors).toEqual([]);
});

test('owner waives price updates on a receipt and credits a revalued sale at the effective price (S4, S5, S7)', async ({
	page
}) => {
	test.setTimeout(90_000);
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');
	const stamp = randomUUID().slice(0, 8);
	const errors = watchErrors(page);

	await login(page, username, password);
	await api<{ unpaid_sale_price_update_enabled: boolean }>(page, 'PATCH', '/api/v1/settings', {
		data: {
			unpaid_sale_price_update_enabled: true,
			unpaid_sale_price_update_timing: 'immediately',
			unpaid_sale_price_update_direction: 'up_only',
			unpaid_sale_price_update_allow_waive: true
		},
		status: 200
	});

	const wallet = await seedWalletAndMethod(page, stamp);
	const drawer = page.locator('[data-slot="sheet-content"]');

	// --- Owner waives updates and collects the original 200.00 --------------
	const waiveProduct = await seedProduct(page, stamp, 'waive', '100.00');
	const waiveCustomer = await seedCustomer(page, stamp, 'waive');
	const waiveSale = await seedOnAccountSale(page, {
		customerId: waiveCustomer.id,
		productId: waiveProduct.id,
		quantity: '2',
		onAccount: '200.00'
	});
	await updateProductPrice(page, waiveProduct.id, '120.00');

	await page.goto(`/customers?id=${waiveCustomer.id}`);
	await expect(drawer).toBeVisible();
	const waiveBalanceCard = drawer.locator('section').first().locator('div').first();
	const waivePending = waiveBalanceCard.locator('[data-tone="warn"]');
	await expect(waivePending).toContainText('+40.00');
	await expect(waivePending).toContainText('240.00');

	await drawer.getByRole('button', { name: 'Collect payment', exact: true }).click();
	const waiveForm = drawer.locator('form').filter({ hasText: 'Review price updates' });
	const waiveCheckbox = waiveForm.getByRole('checkbox', {
		name: /Apply price updates on unpaid sales/
	});
	await expect(waiveCheckbox).toBeChecked();
	await waiveCheckbox.uncheck();
	await expect(
		waiveForm.getByRole('button', { name: /Continue to payment \(200\.00\)/ })
	).toBeVisible();
	await waiveForm.getByRole('button', { name: /Continue to payment \(200\.00\)/ }).click();
	await expect(drawer.locator('#receipt-amount')).toHaveValue('200.00');

	await drawer.locator('#receipt-method').click();
	await page
		.getByRole('option', { name: new RegExp(wallet.methodName) })
		.first()
		.click();

	const waiveReceiptPromise = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/customers/${waiveCustomer.id}/receipts`) &&
			res.request().method() === 'POST'
	);
	await drawer.getByRole('button', { name: 'Confirm & issue receipt', exact: true }).click();
	const waiveReceiptRes = await waiveReceiptPromise;
	expect(waiveReceiptRes.status()).toBe(201);
	const waivedReceipt = (await waiveReceiptRes.json()) as ReceiptResponse;
	expect(waivedReceipt.emitted_debit_notes).toEqual([]);
	expect(waivedReceipt.balance).toBe('0.00');
	expect(waivedReceipt.allocations).toEqual([
		{ sale_id: waiveSale.saleId, outstanding: '0.00' }
	]);
	const waiveOutcome = drawer
		.getByRole('status')
		.filter({ hasText: 'Receipt recorded.' });
	await expect(waiveOutcome).toBeVisible();
	if (waivedReceipt.doc_number === null) {
		throw new Error('waived receipt must include a PAY doc number');
	}
	await expect(waiveOutcome).toContainText(`PAY-${waivedReceipt.doc_number}`);
	await expect(waiveOutcome).not.toContainText('DN-');
	await expect(waiveBalanceCard.getByText('0.00', { exact: true })).toBeVisible();
	await expect(
		drawer.locator('[data-slot="balance-ledger"]').getByText(/^DN-\d+$/)
	).toHaveCount(0);

	// --- Manual DN via drawer, then full credit note at effective price -----
	const creditProduct = await seedProduct(page, stamp, 'credit', '100.00');
	const creditCustomer = await seedCustomer(page, stamp, 'credit');
	const creditSale = await seedOnAccountSale(page, {
		customerId: creditCustomer.id,
		productId: creditProduct.id,
		quantity: '2',
		onAccount: '200.00'
	});
	await updateProductPrice(page, creditProduct.id, '120.00');

	await page.goto(`/customers?id=${creditCustomer.id}`);
	await expect(drawer).toBeVisible();
	const creditBalanceCard = drawer.locator('section').first().locator('div').first();
	const creditPending = creditBalanceCard.locator('[data-tone="warn"]');
	await expect(creditPending).toContainText('+40.00');
	await expect(creditPending).toContainText('240.00');

	await drawer.getByRole('button', { name: /Update prices only/ }).click();
	const reviewForm = drawer.locator('[data-slot="price-update-review"]');
	await expect(reviewForm).toBeVisible();
	const reviewArticle = reviewForm.locator('article').filter({ hasText: creditProduct.name });
	await expect(reviewArticle).toContainText('+40.00');
	await expect(reviewArticle).toContainText('240.00');
	await expect(reviewForm.getByRole('checkbox').first()).toBeChecked();

	const emitPromise = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/customers/${creditCustomer.id}/debit-notes`) &&
			res.request().method() === 'POST'
	);
	await reviewForm.getByRole('button', { name: 'Apply price updates', exact: true }).click();
	const emitRes = await emitPromise;
	expect(emitRes.status()).toBe(201);
	const emitted = (await emitRes.json()) as EmitDebitNotesResponse;
	expect(emitted.total_delta).toBe('40.00');
	expect(emitted.debit_notes).toHaveLength(1);
	const manualDebitNote = emitted.debit_notes[0];
	if (!manualDebitNote) throw new Error('manual emit must return one debit note');
	expect(manualDebitNote.total).toBe('40.00');

	const appliedOutcome = drawer
		.getByRole('status')
		.filter({ hasText: 'Price updates applied.' });
	await expect(appliedOutcome).toBeVisible();
	await expect(appliedOutcome).toContainText(`DN-${manualDebitNote.doc_number}`);
	await expect(creditBalanceCard.getByText('240.00', { exact: true })).toBeVisible();
	await expect(creditBalanceCard.locator('[data-tone="warn"]')).toHaveCount(0);

	await page.goto(`/operations/sales/${creditSale.saleId}/credit-note`);
	await expect(page.getByRole('heading', { name: 'Credit note', level: 1 })).toBeVisible();
	const returnLine = page.locator(`#return-line-${creditProduct.id}`);
	await expect(returnLine).toBeVisible();
	await expect(returnLine).toContainText('120.00');
	await expect(returnLine).toContainText('2');
	await page.locator(`#return-qty-${creditProduct.id}`).fill('2');
	await expect(page.locator('#return-summary')).toContainText('240.00');

	const creditPromise = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/sales/${creditSale.saleId}/credit-notes`) &&
			res.request().method() === 'POST'
	);
	await page.getByRole('button', { name: 'Issue credit note', exact: true }).click();
	const creditRes = await creditPromise;
	expect(creditRes.status()).toBe(201);
	const creditNote = (await creditRes.json()) as CreditNoteResponse;
	expect(creditNote.total).toBe('240.00');
	expect(creditNote.debt_cancelled).toBe('240.00');
	expect(creditNote.credit_granted).toBe('0.00');
	expect(creditNote.refunds).toEqual([]);

	const issuedBanner = page.locator('.issued');
	await expect(issuedBanner).toContainText('Credit note issued.');
	await expect(issuedBanner).toContainText(`CN-${creditNote.doc_number}`);
	await expect(issuedBanner).toContainText('Total 240.00.');
	await expect(issuedBanner).toContainText('Debt cancelled: 240.00');

	await page.goto(`/customers?id=${creditCustomer.id}`);
	await expect(drawer).toBeVisible();
	const settledBalanceCard = drawer.locator('section').first().locator('div').first();
	await expect(settledBalanceCard.getByText('0.00', { exact: true })).toBeVisible();
	await expect(settledBalanceCard.getByText('Settled', { exact: true })).toBeVisible();
	await expect(
		drawer
			.locator('[data-slot="balance-ledger"]')
			.getByRole('button')
			.filter({ hasText: `CN-${creditNote.doc_number}` })
			.first()
	).toBeVisible();
	await expect(settledBalanceCard.locator('[data-tone="warn"]')).toHaveCount(0);

	expect(errors.pageErrors).toEqual([]);
	expect(errors.consoleErrors).toEqual([]);
});
