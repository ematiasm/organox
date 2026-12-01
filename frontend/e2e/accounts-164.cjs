/*
 * UI verification for GitHub issue #164: the POS zero-total rule and the
 * Purchases payment legs. Both rules had no automated assertion until now.
 *
 * Z1: a 0.00 sale says there is nothing to charge instead of demanding a
 *     payment method.
 * Z2: Charge is enabled with no method chosen, because nothing is collected.
 * Z3: the receipt reports a 0.00 total and routes no money anywhere.
 * P1: *Use credit* clears cash legs typed against the previous target.
 * P2: changing the supplier clears them too.
 * X:  no page errors.
 *
 * Usage:
 *   E2E_BASE=http://localhost:3000 E2E_EMAIL=owner@pyme.com \
 *     E2E_PASSWORD=... node e2e/accounts-164.cjs
 *
 * Requires a running app. Every name is stamped so repeated runs against the
 * development database stay independent. The POS shares one open draft across
 * sessions, so the probe cancels whatever draft is there before it starts.
 */
const { chromium } = require('playwright');
const { randomBytes } = require('node:crypto');

const BASE = process.env.E2E_BASE ?? 'http://localhost:3000';
const EMAIL = process.env.E2E_EMAIL;
const PASSWORD = process.env.E2E_PASSWORD;

if (!EMAIL || !PASSWORD) {
	console.error('missing E2E_EMAIL / E2E_PASSWORD');
	process.exit(2);
}

const stamp = Date.now().toString().slice(-6) + randomBytes(2).toString('hex');
const FREE = `Zero total probe ${stamp}`;
const FREE_SKU = `ZT-${stamp}`;
const GOODS = `Payment legs probe ${stamp}`;
const GOODS_SKU = `PL-${stamp}`;
const WALLET = `Payment legs wallet ${stamp}`;
const METHOD = `Payment legs method ${stamp}`;
const SUPPLIER = `Payment legs supplier ${stamp}`;
const OTHER = `Payment legs other ${stamp}`;

const results = [];
function check(rule, name, ok, detail) {
	results.push({ rule, name, ok, detail });
	console.log(`${ok ? 'PASS' : 'FAIL'} [${rule}] ${name}${ok ? '' : ` — ${detail}`}`);
}

/**
 * A fixture create that the rest of the probe depends on: it is checked here,
 * and a failure stops the run at its cause instead of surfacing later as an
 * unrelated selector timeout.
 */
function mustCreate(label, response) {
	check('F', `${label} created`, response.status === 201, `status=${response.status}`);
	if (response.status !== 201) throw new Error(`fixture failed: ${label} (${response.status})`);
	return response.body;
}

async function login(page) {
	await page.goto(`${BASE}/login`, { waitUntil: 'networkidle' });
	const inputs = page.locator('input');
	await inputs.nth(0).fill(EMAIL);
	await inputs.nth(1).fill(PASSWORD);
	await page.locator('button[type=submit]').first().click();
	await page.waitForURL(/\/(products|operations)/, { timeout: 15000 });
}

/** POST/PATCH as the browser's session, returning the parsed body. */
async function send(page, method, path, body) {
	return page.evaluate(
		async ({ method, path, body }) => {
			const response = await fetch(path, {
				method,
				headers: body ? { 'content-type': 'application/json' } : {},
				body: body ? JSON.stringify(body) : undefined
			});
			const text = await response.text();
			return { status: response.status, body: text ? JSON.parse(text) : null };
		},
		{ method, path, body }
	);
}

(async () => {
	const browser = await chromium.launch();
	const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
	const page = await ctx.newPage();
	const errors = [];
	page.on('pageerror', (e) => errors.push(String(e)));
	page.on('console', (m) => {
		if (m.type() === 'error') errors.push(m.text());
	});

	try {
		await login(page);

		// --- fixtures -------------------------------------------------------
		const free = mustCreate(
			'the free product',
			await send(page, 'POST', '/api/v1/products', {
				sku: FREE_SKU,
				name: FREE,
				kind: 'product',
				price: '0.00',
				min_stock: '0.00'
			})
		);
		mustCreate(
			'the free product stock',
			await send(page, 'POST', `/api/v1/products/${free.id}/movements`, {
				reason: 'purchase',
				quantity: '5',
				unit_cost: '1.00'
			})
		);

		const goods = mustCreate(
			'the goods product',
			await send(page, 'POST', '/api/v1/products', {
				sku: GOODS_SKU,
				name: GOODS,
				kind: 'product',
				price: '100.00',
				min_stock: '0.00'
			})
		);
		mustCreate(
			'the goods stock',
			await send(page, 'POST', `/api/v1/products/${goods.id}/movements`, {
				reason: 'purchase',
				quantity: '5',
				unit_cost: '60.00'
			})
		);

		const wallet = mustCreate(
			'the wallet',
			await send(page, 'POST', '/api/v1/wallets', { name: WALLET })
		);
		const method = mustCreate(
			'the payment method',
			await send(page, 'POST', '/api/v1/payment-methods', {
				name: METHOD,
				wallet_id: wallet.id
			})
		);
		const supplier = mustCreate(
			'the supplier',
			await send(page, 'POST', '/api/v1/suppliers', { name: SUPPLIER })
		);
		const other = mustCreate(
			'the second supplier',
			await send(page, 'POST', '/api/v1/suppliers', { name: OTHER })
		);
		// Advance credit so *Use credit* is offered, but less than the purchase
		// total so a cash leg survives the reset and stays observable.
		mustCreate(
			'the advance credit',
			await send(page, 'POST', `/api/v1/suppliers/${supplier.id}/payments`, {
				payment_method_id: method.id,
				amount: '40.00',
				allocations: [],
				note: 'advance'
			})
		);

		// --- Z: a 0.00 sale needs no method --------------------------------
		// The POS reuses the shop's open draft, which may carry lines from a
		// previous run; start from an empty cart so the 0.00 total is ours.
		const draftRef = await send(page, 'POST', '/api/v1/sales/draft');
		const current = await send(page, 'GET', `/api/v1/sales/${draftRef.body.id}`);
		if ((current.body?.item_count ?? 0) > 0) {
			const cancelled = await send(page, 'POST', `/api/v1/sales/${draftRef.body.id}/cancel`);
			check('Z1', 'the leftover draft was cancelled', cancelled.status === 204, `status=${cancelled.status}`);
		}
		await page.goto(`${BASE}/operations/pos`, { waitUntil: 'networkidle' });
		const emptyCart = await page.locator('.lines .line').count();
		check('Z1', 'the POS starts from an empty cart', emptyCart === 0, `lines=${emptyCart}`);
		const tile = page.locator('button.tile', { hasText: FREE }).first();
		check('Z1', 'the free product is offered on the POS', (await tile.count()) > 0, 'tile missing');
		await tile.click();
		await page.waitForFunction(() => document.querySelectorAll('.lines .line').length > 0, {
			timeout: 10000
		});

		const hint = await page.locator('.pm-hint').innerText();
		check('Z1', 'a zero-total sale says there is nothing to charge', hint.includes('No amount to charge'), hint);

		const charge = page.getByRole('button', { name: /^Charge$/ });
		check('Z2', 'Charge is enabled without a payment method', await charge.isEnabled(), 'disabled');
		await charge.click();
		await page.locator('.done').waitFor({ state: 'visible', timeout: 15000 });
		const done = await page.locator('.done').innerText();
		check('Z3', 'the receipt reports a 0.00 total', done.includes('Total 0.00'), done);
		check('Z3', 'no money was routed to a wallet', !done.includes('Paid'), done);

		// --- P: stale cash legs are cleared --------------------------------
		await page.goto(`${BASE}/operations/purchases`, { waitUntil: 'networkidle' });
		await page.selectOption('#draft-supplier', supplier.id);
		await page.selectOption('#add-product', goods.id);
		await page.fill('#add-qty', '1');
		await page.fill('#add-cost', '60.00');
		await page.getByRole('button', { name: 'Add item' }).click();

		// The cash legs only exist once a supplier and a positive total are both
		// set, so their appearing is the readiness signal.
		const amountField = () => page.locator('input[aria-label="Payment amount"]').first();
		await amountField().waitFor({ state: 'visible', timeout: 15000 });
		await amountField().fill('5.00');
		await page.getByRole('button', { name: 'Use credit' }).click();
		await page.waitForFunction(() => document.body.innerText.includes('Cash covered'), {
			timeout: 10000
		});
		const afterCredit = await amountField().inputValue();
		check('P1', 'Use credit clears the cash legs typed before it', afterCredit === '', afterCredit);

		await amountField().fill('10.00');
		await page.selectOption('#draft-supplier', other.id);
		// The reset happens after the draft round-trip; the empty field is the
		// observable proof, so wait for it and then read it.
		await page
			.waitForFunction(
				() => {
					const field = document.querySelector('input[aria-label="Payment amount"]');
					return field !== null && field.value === '';
				},
				{ timeout: 15000 }
			)
			.catch(() => {});
		const afterSupplier = await amountField().inputValue();
		check('P2', 'changing the supplier clears the cash legs too', afterSupplier === '', afterSupplier);

		check('X', 'no page errors', errors.length === 0, errors.join(' | '));
	} finally {
		await browser.close();
	}

	const failed = results.filter((result) => !result.ok);
	console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
	process.exit(failed.length === 0 ? 0 : 1);
})();
