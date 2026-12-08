/*
 * UI verification for the receivables/payables search box (issue #164): the
 * term reaches the server through the URL, and a pending keystroke never pulls
 * the operator back to the report.
 *
 * S1: typing a term queries the server — the URL carries it and only the
 *     matching account is listed.
 * S2: an out-of-range term says so instead of listing stale rows.
 * S3: typing and immediately leaving the page stays on the page chosen: the
 *     debounced navigation is cancelled, not replayed later.
 * X:  no page errors.
 *
 * Usage:
 *   E2E_BASE=http://localhost:3000 E2E_USERNAME=owner@pyme.com \
 *     E2E_PASSWORD=... node e2e/report-search.cjs
 *
 * Requires a running app. Every name is stamped so repeated runs stay
 * independent, and the two seeded accounts carry a receipt so the report lists
 * them.
 */
const { chromium } = require('playwright');
const { randomBytes } = require('node:crypto');

const BASE = process.env.E2E_BASE ?? 'http://localhost:3000';
const EMAIL = process.env.E2E_USERNAME;
const PASSWORD = process.env.E2E_PASSWORD;

if (!EMAIL || !PASSWORD) {
	console.error('missing E2E_USERNAME / E2E_PASSWORD');
	process.exit(2);
}

const stamp = Date.now().toString().slice(-6) + randomBytes(2).toString('hex');
const KEEP = `Search keep ${stamp}`;
const DROP = `Search drop ${stamp}`;
const WALLET = `Search wallet ${stamp}`;
const METHOD = `Search method ${stamp}`;

const results = [];
function check(rule, name, ok, detail) {
	results.push({ rule, name, ok, detail });
	console.log(`${ok ? 'PASS' : 'FAIL'} [${rule}] ${name}${ok ? '' : ` — ${detail}`}`);
}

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
		// A receipt with no allocation leaves the customer with credit, which is
		// enough for the report to list them.
		for (const [name, amount] of [
			[KEEP, '10.00'],
			[DROP, '20.00']
		]) {
			const customer = mustCreate(
				`the customer ${name}`,
				await send(page, 'POST', '/api/v1/customers', { name })
			);
			mustCreate(
				`the advance for ${name}`,
				await send(page, 'POST', `/api/v1/customers/${customer.id}/receipts`, {
					payment_method_id: method.id,
					amount,
					allocations: [],
					note: 'advance'
				})
			);
		}

		// --- S1: the box queries the server ---------------------------------
		await page.goto(`${BASE}/receivables`, { waitUntil: 'networkidle' });
		const box = page.locator('input[type="search"]').first();
		await box.fill(KEEP);
		await page.waitForURL(/search=/, { timeout: 10000 });
		await page.waitForFunction(
			(name) => {
				const rows = Array.from(document.querySelectorAll('tbody tr'));
				return rows.length === 1 && rows[0].innerText.includes(name);
			},
			KEEP,
			{ timeout: 10000 }
		);
		check('S1', 'the term travels in the URL', page.url().includes('search='), page.url());
		check(
			'S1',
			'the table lists only the matching account',
			!(await page.locator('tbody').innerText()).includes(DROP),
			'the other account is still listed'
		);

		// --- S2: an empty match set says so ---------------------------------
		await box.fill(`nothing matches ${stamp}`);
		await page.waitForFunction(
			() => document.body.innerText.includes('No open accounts match'),
			{ timeout: 10000 }
		);
		check('S2', 'an empty match set is named', true);

		// --- S3: a pending keystroke dies with the navigation ---------------
		await page.goto(`${BASE}/payables`, { waitUntil: 'networkidle' });
		const payablesBox = page.locator('input[type="search"]').first();
		await payablesBox.fill(`pending ${stamp}`);
		// Leave before the debounce fires; the timer must not navigate later.
		await page.getByRole('link', { name: 'Products' }).first().click();
		await page.waitForURL(/\/products/, { timeout: 10000 });
		await page.waitForTimeout(1200);
		check('S3', 'leaving the page is not undone by the pending search', /\/products/.test(page.url()), page.url());

		check('X', 'no page errors', errors.length === 0, errors.join(' | '));
	} finally {
		await browser.close();
	}

	const failed = results.filter((result) => !result.ok);
	console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
	process.exit(failed.length === 0 ? 0 : 1);
})();
