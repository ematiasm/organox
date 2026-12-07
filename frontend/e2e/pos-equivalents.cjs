/*
 * UI verification for POS equivalent lookup (odd/tasks/product-groups.md, T6,
 * S24/S28).
 *
 * PE1: searching a group name surfaces the group with every equivalent, each
 *      with its own price and stock.
 * PE2: searching a variant's SKU surfaces the same group and marks the variant
 *      the text hit, even when that one is out of stock.
 * PE3: an out-of-stock equivalent is visibly unavailable (disabled), and an
 *      in-stock alternative is one click to add at its own price.
 *
 * Usage: E2E_BASE=http://localhost:3000 E2E_USERNAME=owner@example.com \
 *   E2E_PASSWORD=... node e2e/pos-equivalents.cjs
 * Requires a running app. Every name is stamped so repeated runs against the
 * development database create independent groups and products.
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
const GROUP = `E2E oil filter ${stamp}`;
// The out-of-stock variant is the one the SKU search names.
const MATCHED = `E2E Bosch ${stamp}`;
const MATCHED_SKU = `0986B${stamp}`;
const ALTERNATIVE = `E2E Wega ${stamp}`;
const ALTERNATIVE_SKU = `WO-${stamp}`;
const ALTERNATIVE_PRICE = '15.50';
const OTHER = `E2E Mann ${stamp}`;
const OTHER_SKU = `W719-${stamp}`;

const results = [];
function check(rule, name, ok, detail) {
	results.push({ rule, name, ok, detail });
	console.log(`${ok ? 'PASS' : 'FAIL'} [${rule}] ${name}${ok ? '' : ` — ${detail}`}`);
}

/** Fail one check without abandoning the ones that follow it. */
async function attempt(rule, name, action) {
	try {
		const result = await action();
		check(rule, name, result.ok === true, result.detail ?? '');
		return result.ok === true;
	} catch (error) {
		check(rule, name, false, String(error).split('\n')[0]);
		return false;
	}
}

/** Call the API with the browser's own session, as the other probes do. */
async function api(page, path, { method = 'GET', body } = {}) {
	return page.evaluate(
		async ({ path, method, body }) => {
			const response = await fetch(path, {
				method,
				credentials: 'same-origin',
				headers: body === undefined ? undefined : { 'content-type': 'application/json' },
				body: body === undefined ? undefined : JSON.stringify(body)
			});
			const text = await response.text();
			let payload = null;
			try {
				payload = text ? JSON.parse(text) : null;
			} catch {
				payload = text;
			}
			return { status: response.status, body: payload };
		},
		{ path, method, body }
	);
}

async function login(page) {
	await page.goto(`${BASE}/login`, { waitUntil: 'networkidle' });
	const inputs = page.locator('input');
	await inputs.nth(0).fill(EMAIL);
	await inputs.nth(1).fill(PASSWORD);
	await page.locator('button[type=submit]').first().click();
	await page.waitForURL(/\/(products|operations)/, { timeout: 15000 });
}

/** Give a product stock through the movements ledger, as a purchase would. */
async function stockUp(page, productId, quantity, unitCost) {
	return api(page, `/api/v1/products/${productId}/movements`, {
		method: 'POST',
		body: {
			reason: 'purchase',
			quantity,
			unit_cost: unitCost,
			note: `POS equivalents probe ${stamp}`
		}
	});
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
	let saleId = null;

	try {
		await login(page);

		// A previous interrupted run leaves an open draft for this dedicated e2e
		// user. Cancel it so the POS opens a fresh anonymous draft.
		const staleDraft = await api(page, '/api/v1/sales/draft', { method: 'POST' });
		if (staleDraft.body?.id) {
			await api(page, `/api/v1/sales/${staleDraft.body.id}/cancel`, { method: 'POST' });
		}

		// --- Setup: one group, three equivalents, two of them in stock -------
		const group = await api(page, '/api/v1/product-groups', {
			method: 'POST',
			body: {
				name: GROUP,
				description: 'Cross-reference equivalents, as an oil filter has them.',
				share_cost: false
			}
		});
		if (group.status !== 201) {
			throw new Error(`setup failed: group ${JSON.stringify(group)}`);
		}
		const groupId = group.body.id;

		const created = [];
		for (const [name, sku, price] of [
			[MATCHED, MATCHED_SKU, '18.00'],
			[ALTERNATIVE, ALTERNATIVE_SKU, ALTERNATIVE_PRICE],
			[OTHER, OTHER_SKU, '21.00']
		]) {
			const product = await api(page, '/api/v1/products', {
				method: 'POST',
				body: { kind: 'product', name, sku, price, group_id: groupId }
			});
			if (product.status !== 201) {
				throw new Error(`setup failed: ${name} ${JSON.stringify(product)}`);
			}
			created.push(product.body);
		}
		const [matched, alternative, other] = created;

		// The matched variant has no stock; the other two can be sold.
		const stockAlternative = await stockUp(page, alternative.id, '4', '10.00');
		const stockOther = await stockUp(page, other.id, '2', '12.00');
		if (stockAlternative.status !== 201 || stockOther.status !== 201) {
			throw new Error(
				`setup failed: stock ${JSON.stringify(stockAlternative)} ${JSON.stringify(stockOther)}`
			);
		}

		await page.goto(`${BASE}/operations/pos`, { waitUntil: 'networkidle' });
		const draft = await api(page, '/api/v1/sales/draft', { method: 'POST' });
		saleId = draft.body?.id ?? null;

		const scan = page.locator('.scan input');
		const groupRow = page.locator('.catalog-group');

		// --- PE1: a group name surfaces every equivalent ---------------------
		await attempt('PE1', 'searching the group name shows its equivalents', async () => {
			await scan.fill(GROUP);
			await groupRow.waitFor({ state: 'visible', timeout: 15000 });
			const names = await groupRow.locator('button.member .n').allInnerTexts();
			const prices = await groupRow.locator('button.member .p').allInnerTexts();
			return {
				ok:
					names.length === 3 &&
					[MATCHED, ALTERNATIVE, OTHER].every((name) => names.includes(name)) &&
					prices.includes(ALTERNATIVE_PRICE),
				detail: `names=${names.join('|')} prices=${prices.join('|')}`
			};
		});

		// --- PE2: a SKU surfaces the group and marks the variant it hit ------
		await attempt('PE2', 'searching an equivalent SKU marks that variant', async () => {
			await scan.fill(MATCHED_SKU);
			await page.waitForFunction(
				(name) => {
					const matched = document.querySelector('.catalog-group button.member.matched');
					return matched?.textContent?.includes(name) === true;
				},
				MATCHED,
				{ timeout: 15000 }
			);
			const matchedButtons = await groupRow.locator('button.member.matched').count();
			const members = await groupRow.locator('button.member').count();
			return {
				ok: matchedButtons === 1 && members === 3,
				detail: `matched=${matchedButtons} members=${members}`
			};
		});

		// --- PE3: out of stock is unavailable, in stock is one click --------
		await attempt('PE3', 'out-of-stock equivalents are unavailable, in-stock ones enabled', async () => {
			const matchedButton = groupRow.locator('button.member.matched').first();
			const otherButton = groupRow.locator('button.member', { hasText: OTHER }).first();
			const alternativeButton = groupRow
				.locator('button.member', { hasText: ALTERNATIVE })
				.first();
			const [matchedDisabled, otherDisabled, alternativeDisabled] = [
				await matchedButton.isDisabled(),
				await otherButton.isDisabled(),
				await alternativeButton.isDisabled()
			];
			const matchedBadge = await matchedButton.getByText('out of stock', { exact: true }).count();
			return {
				ok: matchedDisabled && !otherDisabled && !alternativeDisabled && matchedBadge > 0,
				detail: `matched=${matchedDisabled} other=${otherDisabled} alternative=${alternativeDisabled} badge=${matchedBadge}`
			};
		});

		await attempt('PE3', 'one click adds the in-stock alternative at its price', async () => {
			await groupRow
				.locator('button.member', { hasText: ALTERNATIVE })
				.first()
				.click();
			const line = page.locator('.lines .line').first();
			await line.waitFor({ state: 'visible', timeout: 15000 });
			const text = (await line.innerText()).replace(/\s+/g, ' ').trim();
			const total = (await page.locator('.trow.big').first().innerText())
				.replace(/\s+/g, ' ')
				.trim();
			return {
				ok:
					text.includes(ALTERNATIVE) &&
					text.includes(ALTERNATIVE_PRICE) &&
					total.includes(ALTERNATIVE_PRICE),
				detail: `line=${text} total=${total}`
			};
		});
		await page.screenshot({ path: '/tmp/e2e-pos-equivalents.png' });

		if (errors.length > 0) {
			console.log('\nbrowser errors:');
			for (const line of errors) console.log('  ' + line);
		} else {
			console.log('\nbrowser errors: none');
		}
	} finally {
		// Leave no open cart behind: the next run opens its own fresh draft.
		try {
			const open = await api(page, '/api/v1/sales/draft', { method: 'POST' });
			const id = open.body?.id ?? saleId;
			if (id) {
				await api(page, `/api/v1/sales/${id}/cancel`, { method: 'POST' });
			}
			check('cleanup', 'the probe cancels its draft', true, '');
		} catch (error) {
			check('cleanup', 'the probe cancels its draft', false, String(error).split('\n')[0]);
		}
		await browser.close();
	}

	const failed = results.filter((result) => !result.ok).length;
	console.log(`\n${results.length - failed}/${results.length} checks passed`);
	process.exit(failed > 0 || errors.length > 0 ? 1 : 0);
})().catch((error) => {
	console.error('ERROR', error);
	process.exit(3);
});
