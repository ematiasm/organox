/*
 * UI verification for completing a purchase whose payment rows are not the
 * first one (issue #195).
 *
 * The payload is built from `paymentRows` after filtering out blank rows. When
 * the amount was read from a parallel array by the post-filter position, a
 * blank row before a filled one shifted the index: the request carried the
 * blank row's amount and the operator's cash was silently dropped.
 *
 * Q1: the purchases screen shows the open draft this run seeded.
 * Q2: "Split payment" adds a second row, leaving the first one blank.
 * Q3: completing with the blank row first succeeds, with no error on screen.
 * Q4: the wallet was debited by exactly the amount typed in the filled row. A
 *     supplier payment is money leaving the wallet, so the balance goes down.
 * Q5: the purchase is completed, not left as a draft.
 *
 * Usage: node e2e/purchase-payments.cjs (requires the server on :3000 and
 * E2E_EMAIL/E2E_PASSWORD)
 */
const { chromium } = require('playwright');
const { assertAlignedRow } = require('./lib/layout.cjs');

const BASE = process.env.E2E_BASE ?? 'http://localhost:3000';
const EMAIL = process.env.E2E_USERNAME;
const PASSWORD = process.env.E2E_PASSWORD;

if (!EMAIL || !PASSWORD) {
	console.error('missing E2E_USERNAME / E2E_PASSWORD');
	process.exit(2);
}

const stamp = Date.now().toString(36);
const SUPPLIER = `Pay rows supplier ${stamp}`;
const PRODUCT = `Pay rows product ${stamp}`;
const SKU = `PR-${stamp}`;
const WALLET = `Pay rows wallet ${stamp}`;
const METHOD = `Pay rows method ${stamp}`;
/** 2 x 25.00: one payment leg covers the whole purchase. */
const UNIT_COST = '25.00';
const QUANTITY = '2';
const PAYMENT = '50.00';
const results = [];

function check(rule, name, ok, detail) {
	results.push({ rule, name, ok, detail });
	console.log(`${ok ? 'PASS' : 'FAIL'} [${rule}] ${name}${ok ? '' : ` — ${detail}`}`);
}

/** A setup call that must succeed; a silent failure here surfaces as a puzzle. */
function must(call, what) {
	if (call.status < 200 || call.status >= 300) {
		throw new Error(`setup failed: ${what} -> ${call.status} ${JSON.stringify(call.body)}`);
	}
	return call.body;
}

async function api(page, path, options = {}) {
	return page.evaluate(
		async ([p, o]) => {
			const response = await fetch(p, {
				method: o.method ?? 'GET',
				headers: { 'content-type': 'application/json' },
				credentials: 'same-origin',
				body: o.body === undefined ? undefined : JSON.stringify(o.body)
			});
			const text = await response.text();
			let body = null;
			try {
				body = text ? JSON.parse(text) : null;
			} catch {
				body = text;
			}
			return { status: response.status, body };
		},
		[path, options]
	);
}

async function main() {
	const browser = await chromium.launch();
	const context = await browser.newContext();
	const page = await context.newPage();

	await page.goto(`${BASE}/login`);
	await page.locator('#username').fill(EMAIL);
	await page.locator('#password').fill(PASSWORD);
	await page.locator('button[type=submit]').click();
	await page.waitForURL(/\/(products|operations)/, { timeout: 15000 });

	const supplierId = must(
		await api(page, '/api/v1/suppliers', { method: 'POST', body: { name: SUPPLIER } }),
		'create supplier'
	).id;
	const productId = must(
		await api(page, '/api/v1/products', {
			method: 'POST',
			body: { kind: 'product', name: PRODUCT, sku: SKU, price: '40.00' }
		}),
		'create product'
	).id;
	const walletId = must(await api(page, '/api/v1/wallets', { method: 'POST', body: { name: WALLET } }), 'create wallet').id;
	const methodId = must(
		await api(page, '/api/v1/payment-methods', {
			method: 'POST',
			body: { name: METHOD, wallet_id: walletId }
		}),
		'create payment method'
	).id;

	// Only this script's own leftovers are cancelled: the screen opens the current
	// draft, so a stale one from an earlier run would be the wrong draft, but an
	// operator's unrelated draft is not this script's to touch.
	const previousSuppliers = await api(page, '/api/v1/suppliers?include_inactive=true&limit=200');
	for (const supplier of previousSuppliers.body?.items ?? []) {
		if (supplier.id === supplierId || !supplier.name.startsWith('Pay rows supplier ')) continue;
		const stale = await api(page, `/api/v1/purchases?status=draft&supplier_id=${supplier.id}`);
		for (const purchase of stale.body?.items ?? []) {
			await api(page, `/api/v1/purchases/${purchase.id}/cancel`, { method: 'POST' });
		}
	}

	const purchaseId = must(
		await api(page, '/api/v1/purchases/draft', { method: 'POST' }),
		'open purchase draft'
	).id;
	must(
		await api(page, `/api/v1/purchases/${purchaseId}/supplier`, {
			method: 'PUT',
			body: { supplier_id: supplierId }
		}),
		'attach supplier'
	);
	const seededDraft = must(
		await api(page, `/api/v1/purchases/${purchaseId}/items`, {
			method: 'POST',
			body: { product_id: productId, quantity: QUANTITY, unit_cost: UNIT_COST }
		}),
		'add item'
	);

	// `GET /wallets` answers a bare array, not the paginated envelope.
	const walletRow = async () => {
		const listed = await api(page, '/api/v1/wallets?include_inactive=true');
		return (listed.body ?? []).find((row) => row.id === walletId) ?? null;
	};
	const walletAfterSeed = (await walletRow())?.balance;
	const balanceBefore = walletAfterSeed;

	// Q1 — the screen opens the draft this run seeded.
	await page.goto(`${BASE}/operations/purchases`, { waitUntil: 'networkidle' });
	const pageText = await page.locator('main').innerText();
	check('Q1', 'the screen shows the seeded draft', pageText.includes(PRODUCT), pageText.slice(0, 240));

	// Q1b — payment row controls align horizontally.
	const onAccountBox = page.locator('#purchase-on-account');
	const firstMethod = page.getByLabel('Payment method').first();
	const firstAmount = page.getByLabel('Payment amount').first();
	const firstTotalButton = page.getByRole('button', { name: /^Fill exact total/ }).first();
	const payRowAlignment = await assertAlignedRow([
		{ name: 'method', locator: firstMethod },
		{ name: 'amount', locator: firstAmount },
		{ name: 'totalButton', locator: firstTotalButton }
	]);
	check('Q1b', 'payment row controls align horizontally', payRowAlignment.ok, payRowAlignment.detail);

	// Q1c — typing a payment updates on-account automatically, Full on account
	// keeps payment rows visible, and per-row Total fills the purchase total and
	// clears on-account.
	const toCents = (value) => {
		const text = String(value ?? '0').trim();
		const negative = text.startsWith('-');
		const [whole, frac = ''] = text.replace('-', '').split('.');
		const amount = Number(whole) * 100 + Number(frac.padEnd(2, '0').slice(0, 2));
		return negative ? -amount : amount;
	};
	const fmtCents = (c) => (c / 100).toFixed(2);
	const draftTotalCents = toCents(seededDraft.total);
	const expectedFull = fmtCents(draftTotalCents);
	const expectedAfterPartial = fmtCents(draftTotalCents - 2000);
	const expectedAfterReduced = fmtCents(draftTotalCents - 1500);

	await firstAmount.fill('20.00');
	const afterPartial = await onAccountBox.inputValue();
	await page.getByRole('button', { name: 'Full on account' }).click();
	const afterFullOnAccount = await onAccountBox.inputValue();
	await firstAmount.fill('15.00');
	const afterReducedFromFull = await onAccountBox.inputValue();
	await firstTotalButton.click();
	const amountAfterTotalBtn = await firstAmount.inputValue();
	const onAccountAfterTotalBtn = await onAccountBox.inputValue();
	check(
		'Q1c',
		'payment amounts auto-update on-account and per-row Total fills the full purchase total',
		afterPartial === expectedAfterPartial &&
			afterFullOnAccount === expectedFull &&
			afterReducedFromFull === expectedAfterReduced &&
			amountAfterTotalBtn === expectedFull &&
			onAccountAfterTotalBtn === '',
		`expected=(${expectedAfterPartial},${expectedFull},${expectedAfterReduced},${expectedFull},) got=(${afterPartial},${afterFullOnAccount},${afterReducedFromFull},${amountAfterTotalBtn},${onAccountAfterTotalBtn})`
	);

	// Reset row 1 to blank before Q2 so the blank-row-first regression check starts clean.
	await firstAmount.fill('');

	// Q2 — a second row, with the first one left blank.
	await page.getByRole('button', { name: 'Split payment' }).click();
	const amounts = page.getByLabel('Payment amount');
	await amounts.nth(1).waitFor({ timeout: 10000 });
	check('Q2', 'split payment adds a blank row before the filled one', (await amounts.count()) === 2, `rows=${await amounts.count()}`);

	await page.getByLabel('Payment method').nth(1).selectOption(methodId);
	await amounts.nth(1).fill(PAYMENT);

	// Q3 — the completion must carry the filled row, not the blank one.
	const completion = page.waitForResponse(
		(response) =>
			response.url().includes(`/purchases/${purchaseId}/complete`) &&
			response.request().method() === 'POST',
		{ timeout: 20000 }
	);
	await page.getByRole('button', { name: /^Complete purchase/ }).click();
	const completionResponse = await completion;
	const alertText = await page.locator('[role=alert]').first().innerText().catch(() => '');
	check(
		'Q3',
		'completing with a blank row first is accepted',
		completionResponse.status() === 200 && alertText === '',
		`status=${completionResponse.status()} alert=${alertText.slice(0, 160)}`
	);

	// Q4 — the money actually moved by the typed amount.
	const balanceAfter = (await walletRow())?.balance;
	const cents = (value) => {
		const text = String(value ?? '0').trim();
		const negative = text.startsWith('-');
		const [whole, frac = ''] = text.replace('-', '').split('.');
		const amount = Number(whole) * 100 + Number(frac.padEnd(2, '0').slice(0, 2));
		return negative ? -amount : amount;
	};
	check(
		'Q4',
		'the wallet was debited by exactly the typed amount',
		cents(balanceAfter) - cents(balanceBefore) === -cents(PAYMENT),
		`before=${balanceBefore} after=${balanceAfter}`
	);

	// Q5 — the purchase left the draft state.
	const completed = await api(page, `/api/v1/purchases/${purchaseId}`);
	check(
		'Q5',
		'the purchase is completed',
		completed.body?.status === 'completed',
		`status=${JSON.stringify(completed.body?.status)}`
	);

	await browser.close();

	const failed = results.filter((result) => !result.ok);
	console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
	process.exit(failed.length === 0 ? 0 : 1);
}

main().catch((error) => {
	console.error(error);
	process.exit(1);
});
