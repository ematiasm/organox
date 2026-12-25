import { expect, test } from '@playwright/test';

function requiredEnv(name: string): string {
	const value = process.env[name];
	if (!value) {
		throw new Error(`Missing required environment variable: ${name}`);
	}
	return value;
}

test('generates, confirms and converts a Pedido into a linked purchase', async ({ page }) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');
	const stamp = Date.now().toString(36);
	const supplierName = `E2E order supplier ${stamp}`;
	const supplierTaxId = `20-${stamp}`;
	const productName = `E2E order product ${stamp}`;
	const productSku = `PO-${stamp}`;
	const note = `E2E order note ${stamp}`;

	const pageErrors: string[] = [];
	const consoleErrors: string[] = [];
	let expectingGuardConflict = false;
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));

	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);

	// Track errors only after the intentional unauthenticated redirect.
	page.on('console', (msg) => {
		if (msg.type() !== 'error') return;
		const text = msg.text();
		// The guarded cancel intentionally answers 409; the browser logs that
		// rejected request as a console error before the UI shows the alert.
		if (expectingGuardConflict && text.includes('409')) return;
		consoleErrors.push(`console.error: ${text}`);
	});

	// Seed an active supplier and product at stock 0 within paired bounds so it
	// is eligible for order generation.
	const supplierRes = await page.request.post('/api/v1/suppliers', {
		data: { name: supplierName, tax_id: supplierTaxId }
	});
	expect(supplierRes.status()).toBe(201);
	const supplier = (await supplierRes.json()) as { id: string };

	const productRes = await page.request.post('/api/v1/products', {
		data: {
			kind: 'product',
			name: productName,
			sku: productSku,
			price: '50.00',
			cost: '10.00',
			min_stock: '5',
			max_stock: '10'
		}
	});
	expect(productRes.status()).toBe(201);
	const product = (await productRes.json()) as { id: string };
	const storedProductRes = await page.request.get(`/api/v1/products/${product.id}`);
	expect(storedProductRes.status()).toBe(200);
	const storedProduct = (await storedProductRes.json()) as {
		min_stock?: string;
		max_stock?: string;
		stock?: string;
	};
	expect(storedProduct.min_stock).toBe('5');
	expect(storedProduct.max_stock).toBe('10');
	expect(Number(storedProduct.stock)).toBe(0);

	// Settings -> Orders: the owner saves a fallback mode and it survives reload.
	await page.goto('/settings/orders');
	await expect(page.getByRole('heading', { name: 'Orders', level: 1 })).toBeVisible();
	const manualRadio = page.getByRole('radio', { name: /Manual selection/ });
	await expect(manualRadio).toBeVisible();
	await manualRadio.check();
	const settingsSave = page.waitForResponse(
		(res) => res.url().endsWith('/api/v1/settings') && res.request().method() === 'PATCH'
	);
	await page.getByRole('button', { name: 'Save', exact: true }).click();
	const settingsSaveRes = await settingsSave;
	expect(settingsSaveRes.status()).toBe(200);
	expect(((await settingsSaveRes.json()) as { order_supplier_fallback?: string }).order_supplier_fallback).toBe(
		'manual'
	);
	await page.reload();
	await expect(page.getByRole('radio', { name: /Manual selection/ })).toBeChecked();
	const settingsRes = await page.request.get('/api/v1/settings');
	expect(settingsRes.status()).toBe(200);
	expect(((await settingsRes.json()) as { order_supplier_fallback?: string }).order_supplier_fallback).toBe(
		'manual'
	);

	// Generate orders preview: unresolved line blocks creation until a supplier
	// is assigned, then creates one draft for that supplier.
	await page.goto('/operations/orders');
	await expect(page.getByRole('heading', { name: 'Purchase orders', level: 1 })).toBeVisible();
	await page.getByRole('button', { name: 'Generate orders', exact: true }).click();
	const previewDialog = page.locator('[data-slot="purchase-order-preview-dialog"]');
	await expect(previewDialog).toBeVisible();

	const supplierSelect = previewDialog.getByLabel(`Supplier ${productName}`);
	const quantityInput = previewDialog.getByLabel(`Quantity ${productName}`);
	const unitCostInput = previewDialog.getByLabel(`Unit cost ${productName}`);
	await expect(supplierSelect).toBeVisible();
	await expect(quantityInput).toHaveValue('10');
	await expect(unitCostInput).toHaveValue('10.00');

	const createDrafts = previewDialog.getByRole('button', { name: 'Create drafts', exact: true });
	await expect(createDrafts).toBeDisabled();
	await expect(
		previewDialog.getByText('Choose an active supplier or exclude the line.')
	).toBeVisible();

	await supplierSelect.selectOption(supplier.id);
	await quantityInput.fill('4');
	await expect(createDrafts).toBeEnabled();
	const createRes = page.waitForResponse(
		(res) => res.url().endsWith('/api/v1/purchase-orders') && res.request().method() === 'POST'
	);
	await createDrafts.click();
	const createdResponse = await createRes;
	expect(createdResponse.status()).toBe(201);
	const createdBody = (await createdResponse.json()) as {
		orders: {
			id: string;
			status: string;
			doc_number: number | null;
			supplier_id: string;
			supplier_name?: string;
			supplier_tax_id?: string;
			total: string;
			items: { product_id: string; product_name: string; quantity: string; unit_cost: string }[];
		}[];
	};
	expect(createdBody.orders).toHaveLength(1);
	const draftOrder = createdBody.orders[0];
	expect(draftOrder.status).toBe('draft');
	expect(draftOrder.doc_number).toBeNull();
	expect(draftOrder.supplier_id).toBe(supplier.id);
	expect(draftOrder.supplier_name).toBe(supplierName);
	expect(draftOrder.supplier_tax_id).toBe(supplierTaxId);
	expect(draftOrder.total).toBe('40.00');
	expect(draftOrder.items).toHaveLength(1);
	expect(draftOrder.items[0].product_id).toBe(product.id);
	expect(draftOrder.items[0].product_name).toBe(productName);
	expect(draftOrder.items[0].quantity).toBe('4');
	expect(draftOrder.items[0].unit_cost).toBe('10.00');
	await expect(previewDialog).toBeHidden();
	await expect(page.getByText('Created 1 draft order.')).toBeVisible();

	const draftOrderId = draftOrder.id;
	await expect(page.getByRole('heading', { name: 'Draft order', level: 2 })).toBeVisible();

	// Edit draft note and quantity, both persisted while the order is draft.
	await page.locator('#order-note').fill(note);
	const saveNoteRes = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/purchase-orders/${draftOrderId}`) &&
			res.request().method() === 'PATCH'
	);
	await page.getByRole('button', { name: 'Save note', exact: true }).click();
	const savedNote = await saveNoteRes;
	expect(savedNote.status()).toBe(200);
	expect(((await savedNote.json()) as { note?: string }).note).toBe(note);

	const itemRow = page.locator('table tbody tr').filter({ hasText: productName }).first();
	await itemRow.getByRole('button', { name: 'Edit', exact: true }).click();
	await itemRow.getByLabel(`Quantity ${productName}`).fill('3');
	const saveItemRes = page.waitForResponse(
		(res) =>
			res.url().includes(`/api/v1/purchase-orders/${draftOrderId}/items/`) &&
			res.request().method() === 'PATCH'
	);
	await itemRow.getByRole('button', { name: 'Save', exact: true }).click();
	const savedItem = await saveItemRes;
	expect(savedItem.status()).toBe(200);
	expect(((await savedItem.json()) as { total: string }).total).toBe('30.00');
	await expect(page.getByText('Total: 30.00')).toBeVisible();

	// Confirm the draft: own doc number, frozen lines and note preserved.
	const confirmRes = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/purchase-orders/${draftOrderId}/confirm`) &&
			res.request().method() === 'POST'
	);
	await page.getByRole('button', { name: 'Confirm', exact: true }).click();
	const actionDialog = page.locator('[data-slot="purchase-order-action-dialog"]');
	await expect(actionDialog).toBeVisible();
	await actionDialog.getByRole('button', { name: 'Confirm order', exact: true }).click();
	const confirmedResponse = await confirmRes;
	expect(confirmedResponse.status()).toBe(200);
	const confirmed = (await confirmedResponse.json()) as {
		status: string;
		doc_number?: number | null;
		note?: string | null;
		total: string;
	};
	expect(confirmed.status).toBe('confirmed');
	expect(confirmed.doc_number).toBeGreaterThan(0);
	expect(confirmed.note).toBe(note);
	expect(confirmed.total).toBe('30.00');
	const docNumber = confirmed.doc_number as number;
	await expect(actionDialog).toBeHidden();
	await expect(page.getByText('Order confirmed.')).toBeVisible();
	await expect(page.getByRole('heading', { name: `#${docNumber}`, level: 2 })).toBeVisible();
	await expect(page.getByText(note, { exact: true })).toBeVisible();
	await expect(page.locator('#order-note')).toHaveCount(0);

	// Convert to Compra: opens the linked draft workspace with prefilled data.
	const convertRes = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/purchase-orders/${draftOrderId}/convert`) &&
			res.request().method() === 'POST'
	);
	await page.getByRole('button', { name: 'Convert to purchase', exact: true }).click();
	await expect(actionDialog).toBeVisible();
	await actionDialog.getByRole('button', { name: 'Convert to purchase', exact: true }).click();
	const convertedResponse = await convertRes;
	expect(convertedResponse.status()).toBe(201);
	const converted = (await convertedResponse.json()) as {
		status: string;
		purchase_id?: string | null;
	};
	expect(converted.status).toBe('confirmed');
	expect(converted.purchase_id).toBeTruthy();
	const purchaseId = converted.purchase_id as string;
	await page.waitForURL(
		(url) =>
			url.pathname === '/operations/purchases' && url.searchParams.get('draft') === purchaseId
	);

	await expect(page.locator('#draft-supplier')).toContainText(supplierName);
	const purchaseItemRow = page.locator('table tbody tr').filter({ hasText: productName }).first();
	await expect(purchaseItemRow).toBeVisible();
	await expect(purchaseItemRow).toContainText('3');
	await expect(purchaseItemRow).toContainText('30.00');
	const linkedDraftRes = await page.request.get(`/api/v1/purchases/${purchaseId}`);
	expect(linkedDraftRes.status()).toBe(200);
	const linkedDraft = (await linkedDraftRes.json()) as {
		status: string;
		supplier_id: string;
		items: { product_id: string; quantity: string; unit_cost: string }[];
	};
	expect(linkedDraft.status).toBe('draft');
	expect(linkedDraft.supplier_id).toBe(supplier.id);
	expect(linkedDraft.items).toHaveLength(1);
	expect(linkedDraft.items[0].product_id).toBe(product.id);
	expect(linkedDraft.items[0].quantity).toBe('3');
	expect(linkedDraft.items[0].unit_cost).toBe('10.00');

	// Cancelling a confirmed order with a linked purchase is guarded.
	await page.goto('/operations/orders');
	await expect(page.getByRole('heading', { name: `#${docNumber}`, level: 2 })).toBeVisible();
	await page.getByRole('button', { name: 'Cancel order', exact: true }).click();
	await expect(actionDialog).toBeVisible();
	const blockedCancel = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/purchase-orders/${draftOrderId}/cancel`) &&
			res.request().method() === 'POST'
	);
	expectingGuardConflict = true;
	await actionDialog.getByRole('button', { name: 'Cancel order', exact: true }).click();
	expect((await blockedCancel).status()).toBe(409);
	await expect(actionDialog.getByRole('alert')).toContainText(/linked purchase/i);
	expectingGuardConflict = false;
	await actionDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
	await expect(actionDialog).toBeHidden();

	// Complete the linked purchase fully on account; the Pedido becomes converted.
	await page.goto(`/operations/purchases?draft=${purchaseId}`);
	await expect(page.locator('#draft-supplier')).toContainText(supplierName);
	await page.getByRole('button', { name: 'Full on account', exact: true }).click();
	await expect(page.locator('#purchase-on-account')).toHaveValue('30.00');
	const completeRes = page.waitForResponse(
		(res) =>
			res.url().endsWith(`/api/v1/purchases/${purchaseId}/complete`) &&
			res.request().method() === 'POST'
	);
	await page.getByRole('button', { name: /Complete purchase/ }).click();
	const completeResponse = await completeRes;
	expect(completeResponse.status()).toBe(200);
	const completedPurchase = (await completeResponse.json()) as {
		doc_number?: number | null;
		total: string;
	};
	expect(completedPurchase.doc_number).toBeGreaterThan(0);
	expect(completedPurchase.total).toBe('30.00');
	await expect(page.getByText(/Purchase completed/)).toBeVisible();
	// The URL still names the linked draft, which is now completed; the
	// workspace must show that explicitly instead of silently opening a manual draft.
	await expect(page.locator('[data-slot="linked-draft-unavailable"]')).toContainText(
		'Linked purchase draft unavailable'
	);
	await page.getByRole('button', { name: 'Open manual draft', exact: true }).click();
	await page.waitForURL(
		(url) => url.pathname === '/operations/purchases' && !url.searchParams.has('draft')
	);
	await expect(page.locator('#draft-supplier')).toBeVisible();

	await page.goto('/operations/orders');
	await expect(page.getByRole('heading', { name: `#${docNumber}`, level: 2 })).toBeVisible();
	const detailHeader = page
		.getByRole('heading', { name: `#${docNumber}`, level: 2 })
		.locator('..');
	await expect(detailHeader).toContainText('Converted');
	const convertedOrderRes = await page.request.get(`/api/v1/purchase-orders/${draftOrderId}`);
	expect(convertedOrderRes.status()).toBe(200);
	const convertedOrder = (await convertedOrderRes.json()) as {
		status: string;
		doc_number?: number | null;
		purchase_id?: string | null;
		converted_at?: string | null;
	};
	expect(convertedOrder.status).toBe('converted');
	expect(convertedOrder.doc_number).toBe(docNumber);
	expect(convertedOrder.purchase_id).toBe(purchaseId);
	expect(convertedOrder.converted_at).toBeTruthy();

	// The converted Pedido no longer counts as pending in the next preview.
	const previewAfter = await page.request.get('/api/v1/purchase-orders/generation-preview');
	expect(previewAfter.status()).toBe(200);
	const previewBody = (await previewAfter.json()) as {
		lines: { product_id: string; pending_quantity: string; suggested_quantity: string }[];
	};
	const remainingLine = previewBody.lines.find((line) => line.product_id === product.id);
	expect(remainingLine).toBeTruthy();
	expect(remainingLine?.pending_quantity).toBe('0');
	expect(remainingLine?.suggested_quantity).toBe('7');

	// Restore the default fallback setting for sibling specs sharing the DB.
	const restoreRes = await page.request.patch('/api/v1/settings', {
		data: { order_supplier_fallback: 'last_supplier' }
	});
	expect(restoreRes.status()).toBe(200);

	expect(pageErrors).toEqual([]);
	expect(consoleErrors).toEqual([]);
});
