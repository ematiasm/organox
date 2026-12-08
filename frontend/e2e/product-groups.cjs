/*
 * UI verification for product groups (odd/tasks/product-groups.md, T6, S23/S28;
 * odd/tasks/product-group-shared-category.md, T2, S7/S8).
 *
 * PG1: "New group" opens the dialog; the `share_cost` toggle reveals the
 *      unifying-cost input; the `share_category` toggle reveals the unifying
 *      category selector; the created group shows the shared policy.
 * SC1: editing a variant's cost in a shared-cost group with a sibling warns
 *      before saving. Declining leaves the sibling's cost and margin-linked
 *      price untouched; confirming rewrites both. Joining the group without a
 *      cost inherits the group's cost instead of overwriting it.
 * PG2: enabling `share_category` on that group from the groups panel with a
 *      unifying category files every member, inactive ones included, under it.
 * SC2: editing a variant's category in a shared-category group warns with the
 *      same cancel/confirm shape. Declining leaves both members where they
 *      were; confirming moves the whole group.
 *
 * Usage: E2E_BASE=http://localhost:3000 E2E_USERNAME=owner@example.com \
 *   E2E_PASSWORD=... node e2e/product-groups.cjs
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
const GROUP = `E2E group ${stamp}`;
const VARIANT_A = `E2E variant A ${stamp}`;
const VARIANT_B = `E2E variant B ${stamp}`;
const SKU_A = `EA-${stamp}`;
const SKU_B = `EB-${stamp}`;
const CATEGORY_ONE = `E2E category one ${stamp}`;
const CATEGORY_TWO = `E2E category two ${stamp}`;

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

/** The product as the API stores it, so a UI save is compared to the server. */
async function readProduct(page, id) {
	const response = await api(page, `/api/v1/products/${id}`);
	return response.status === 200 ? response.body : null;
}

/** `cost`/`price` travel as decimal strings; compare them as numbers. */
function money(value) {
	return value === null || value === undefined ? null : Number(value);
}

/** Pick one option of a bits-ui select through its trigger id. */
async function selectOption(page, triggerId, optionText) {
	await page.locator(`#${triggerId}`).click();
	await page.getByRole('option', { name: optionText }).first().click();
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
		// The catalog posts three panels behind one tab list, and the groups one is the
		// only one that mounts the group dialog.
		await page.goto(`${BASE}/products?tab=groups`, { waitUntil: 'networkidle' });

		// --- PG1: create a shared-cost group from the catalog ----------------
		const dialog = page.locator('[data-slot="dialog-content"]');
		await attempt('PG1', 'the catalog offers a new group', async () => {
			await page.getByRole('button', { name: 'New group', exact: true }).click();
			await dialog.waitFor({ state: 'visible', timeout: 5000 });
			const title = await page.locator('[data-slot="dialog-title"]').first().textContent();
			return { ok: title === 'New group', detail: `title=${title}` };
		});
		await attempt('PG1', 'the share-cost toggle reveals the unifying cost', async () => {
			await dialog.getByLabel('Shared cost', { exact: true }).check();
			await page.locator('#group-cost').waitFor({ state: 'visible', timeout: 5000 });
			return { ok: true, detail: '' };
		});
		await attempt('PG1', 'the share-category toggle reveals the unifying category', async () => {
			await dialog.getByLabel('Shared category', { exact: true }).check();
			await page.locator('#group-category').waitFor({ state: 'visible', timeout: 5000 });
			// A policy nothing keeps in step is a 422 on the server, so this one is off
			// again before the group is created: PG2 enables it with its category.
			await dialog.getByLabel('Shared category', { exact: true }).uncheck();
			await page.locator('#group-category').waitFor({ state: 'hidden', timeout: 5000 });
			return { ok: true, detail: '' };
		});
		await attempt('PG1', 'the group is created with the shared policy', async () => {
			await page.fill('#group-name', GROUP);
			await dialog.locator('button[type=submit]').click();
			await dialog.waitFor({ state: 'hidden', timeout: 8000 });
			// The page reloads its load data after the write; the new row is the
			// proof that the panel read it back instead of trusting local state.
			const row = page.locator('tbody tr', { hasText: GROUP }).first();
			await row.waitFor({ state: 'visible', timeout: 15000 });
			const text = await row.innerText();
			return { ok: text.includes('Shared'), detail: text };
		});
		await page.screenshot({ path: '/tmp/e2e-product-groups-created.png' });

		// --- Setup: two variants join the group ------------------------------
		// Seeded through the API: the drawer's membership selector is covered by
		// the catalog probe, and this one is about the shared-cost rule.
		const listed = await api(
			page,
			`/api/v1/product-groups?search=${encodeURIComponent(GROUP)}`
		);
		const group = listed.body?.items?.find((item) => item.name === GROUP) ?? null;
		if (!group) throw new Error(`setup failed: the group is not listed: ${JSON.stringify(listed)}`);

		// Two categories: PG2 files the whole group under the first one, and SC2 moves
		// it to the second through the drawer's confirmed save.
		const categoryOne = await api(page, '/api/v1/categories', {
			method: 'POST',
			body: { name: CATEGORY_ONE }
		});
		const categoryTwo = await api(page, '/api/v1/categories', {
			method: 'POST',
			body: { name: CATEGORY_TWO }
		});
		if (categoryOne.status !== 201 || categoryTwo.status !== 201) {
			throw new Error(
				`setup failed: ${JSON.stringify(categoryOne)} ${JSON.stringify(categoryTwo)}`
			);
		}
		const categoryOneId = categoryOne.body.id;
		const categoryTwoId = categoryTwo.body.id;

		const variantA = await api(page, '/api/v1/products', {
			method: 'POST',
			body: {
				kind: 'product',
				name: VARIANT_A,
				sku: SKU_A,
				cost: '5.00',
				price: '10.00'
			}
		});
		const variantB = await api(page, '/api/v1/products', {
			method: 'POST',
			body: {
				kind: 'product',
				name: VARIANT_B,
				sku: SKU_B,
				cost: '8.00',
				// A 3x margin, so a propagated cost has a price to check.
				price: '24.00'
			}
		});
		if (variantA.status !== 201 || variantB.status !== 201) {
			throw new Error(
				`setup failed: ${JSON.stringify(variantA)} ${JSON.stringify(variantB)}`
			);
		}
		const idA = variantA.body.id;
		const idB = variantB.body.id;

		const joinA = await api(page, `/api/v1/products/${idA}`, {
			method: 'PATCH',
			body: { group_id: group.id }
		});
		const joinB = await api(page, `/api/v1/products/${idB}`, {
			method: 'PATCH',
			body: { group_id: group.id }
		});
		await attempt('SC1', 'a variant joins the group by inheriting its cost', async () => {
			const stored = await readProduct(page, idB);
			return {
				ok:
					joinA.status === 204 &&
					joinB.status === 204 &&
					money(stored?.cost) === 5 &&
					// The inherited cost keeps the variant's own margin: 8 -> 24 is 3x.
					money(stored?.price) === 15,
				detail: `join=${joinA.status}/${joinB.status} product=${JSON.stringify(stored)}`
			};
		});

		// --- SC1: the shared-cost confirmation warning ----------------------
		const sheet = page.locator('[data-slot="sheet-content"]');
		await page.goto(`${BASE}/products?id=${idA}`, { waitUntil: 'networkidle' });
		await attempt('SC1', 'the drawer offers the cost edit', async () => {
			await sheet.waitFor({ state: 'visible', timeout: 5000 });
			await sheet.getByRole('button', { name: 'Edit', exact: true }).click();
			await page.waitForSelector('#cost', { timeout: 5000 });
			return { ok: true, detail: '' };
		});

		const warning = sheet.locator('[role=alert]').filter({ hasText: 'belongs to the whole group' });
		const saveCost = async (value) => {
			await page.fill('#cost', value);
			await sheet.locator('button[type=submit]').click();
			await warning.waitFor({ state: 'visible', timeout: 8000 });
			const text = (await warning.innerText()).replace(/\s+/g, ' ').trim();
			return text;
		};

		await attempt('SC1', 'a shared-cost edit warns before it rewrites the sibling', async () => {
			const text = await saveCost('7.00');
			return {
				ok: text.includes('1 other variant') && !text.includes('{count}'),
				detail: text
			};
		});
		await page.screenshot({ path: '/tmp/e2e-product-groups-warning.png' });

		await attempt('SC1', 'declining leaves the sibling cost and price untouched', async () => {
			await warning.getByRole('button', { name: 'Cancel', exact: true }).click();
			await warning.waitFor({ state: 'hidden', timeout: 5000 });
			const [storedA, storedB] = [await readProduct(page, idA), await readProduct(page, idB)];
			return {
				ok:
					money(storedA?.cost) === 5 &&
					money(storedB?.cost) === 5 &&
					money(storedB?.price) === 15,
				detail: `A=${JSON.stringify(storedA)} B=${JSON.stringify(storedB)}`
			};
		});

		await attempt('SC1', 'confirming rewrites the sibling cost and its margin', async () => {
			const text = await saveCost('7.00');
			if (!text.includes('1 other variant')) {
				return { ok: false, detail: `warning=${text}` };
			}
			await warning.getByRole('button', { name: 'Update every variant', exact: true }).click();
			await page.waitForSelector('#cost', { state: 'hidden', timeout: 15000 });
			const [storedA, storedB] = [await readProduct(page, idA), await readProduct(page, idB)];
			return {
				ok:
					money(storedA?.cost) === 7 &&
					money(storedB?.cost) === 7 &&
					// B kept its 3x margin (15 / 5), so 7 becomes 21.
					money(storedB?.price) === 21,
				detail: `A=${JSON.stringify(storedA)} B=${JSON.stringify(storedB)}`
			};
		});
		await page.screenshot({ path: '/tmp/e2e-product-groups-synced.png' });

		// --- PG2: the group owns one category -------------------------------
		// The policy is enabled from the groups panel with the category that unifies
		// the members: without one, a group whose member categories differ is a 422.
		await page.goto(`${BASE}/products?tab=groups`, { waitUntil: 'networkidle' });
		await attempt('PG2', 'the groups panel offers the edit for the new group', async () => {
			const row = page.locator('tbody tr', { hasText: GROUP }).first();
			await row.waitFor({ state: 'visible', timeout: 15000 });
			await row.getByRole('button', { name: 'Edit', exact: true }).click();
			await dialog.waitFor({ state: 'visible', timeout: 5000 });
			return { ok: true, detail: '' };
		});
		await attempt(
			'PG2',
			'enabling the shared category files every member under the unifying one',
			async () => {
				await dialog.getByLabel('Shared category', { exact: true }).check();
				await page.locator('#group-category').waitFor({ state: 'visible', timeout: 5000 });
				await selectOption(page, 'group-category', CATEGORY_ONE);
				await dialog.locator('button[type=submit]').click();
				await dialog.waitFor({ state: 'hidden', timeout: 8000 });
				const [storedA, storedB, reloaded] = await Promise.all([
					readProduct(page, idA),
					readProduct(page, idB),
					api(page, '/api/v1/product-groups?include_inactive=true&limit=200')
				]);
				const updated = reloaded.body?.items?.find((item) => item.id === group.id) ?? null;
				return {
					ok:
						updated?.share_category === true &&
						storedA?.category_id === categoryOneId &&
						storedB?.category_id === categoryOneId,
					detail: `group=${JSON.stringify(updated)} A=${JSON.stringify(storedA)} B=${JSON.stringify(storedB)}`
				};
			}
		);
		await attempt('PG2', 'the groups panel states both policies of the group', async () => {
			const row = page.locator('tbody tr', { hasText: GROUP }).first();
			await row.waitFor({ state: 'visible', timeout: 15000 });
			const text = await row.innerText();
			// Two columns, two badges: cost and category are each shared.
			return { ok: (text.match(/Shared/g) ?? []).length === 2, detail: text };
		});
		await page.screenshot({ path: '/tmp/e2e-product-groups-category.png' });

		// --- SC2: the shared-category confirmation warning ------------------
		await page.goto(`${BASE}/products?id=${idA}`, { waitUntil: 'networkidle' });
		await attempt('SC2', 'the drawer states both policies of the group', async () => {
			await sheet.waitFor({ state: 'visible', timeout: 5000 });
			const badges = await sheet.getByText('Shared', { exact: true }).count();
			return { ok: badges === 2, detail: `badges=${badges}` };
		});
		await attempt('SC2', 'the drawer offers the category edit', async () => {
			await sheet.getByRole('button', { name: 'Edit', exact: true }).click();
			await page.waitForSelector('#category', { timeout: 5000 });
			return { ok: true, detail: '' };
		});

		const submitForWarning = async () => {
			await sheet.locator('button[type=submit]').click();
			await warning.waitFor({ state: 'visible', timeout: 8000 });
			return (await warning.innerText()).replace(/\s+/g, ' ').trim();
		};

		await attempt('SC2', 'a shared-category edit warns before it rewrites the sibling', async () => {
			await selectOption(page, 'category', CATEGORY_TWO);
			const text = await submitForWarning();
			return {
				ok: text.includes('1 other variant') && !text.includes('{count}'),
				detail: text
			};
		});
		await page.screenshot({ path: '/tmp/e2e-product-groups-category-warning.png' });

		await attempt('SC2', 'declining leaves both variants in the shared category', async () => {
			await warning.getByRole('button', { name: 'Cancel', exact: true }).click();
			await warning.waitFor({ state: 'hidden', timeout: 5000 });
			const [storedA, storedB] = [await readProduct(page, idA), await readProduct(page, idB)];
			return {
				ok:
					storedA?.category_id === categoryOneId && storedB?.category_id === categoryOneId,
				detail: `A=${JSON.stringify(storedA)} B=${JSON.stringify(storedB)}`
			};
		});

		await attempt('SC2', 'confirming moves the whole group to the new category', async () => {
			const text = await submitForWarning();
			if (!text.includes('1 other variant')) {
				return { ok: false, detail: `warning=${text}` };
			}
			await warning.getByRole('button', { name: 'Update every variant', exact: true }).click();
			await page.waitForSelector('#category', { state: 'hidden', timeout: 15000 });
			const [storedA, storedB] = [await readProduct(page, idA), await readProduct(page, idB)];
			return {
				ok:
					storedA?.category_id === categoryTwoId && storedB?.category_id === categoryTwoId,
				detail: `A=${JSON.stringify(storedA)} B=${JSON.stringify(storedB)}`
			};
		});
		await page.screenshot({ path: '/tmp/e2e-product-groups-category-synced.png' });

		if (errors.length > 0) {
			console.log('\nbrowser errors:');
			for (const line of errors) console.log('  ' + line);
		} else {
			console.log('\nbrowser errors: none');
		}
	} finally {
		await browser.close();
	}

	const failed = results.filter((result) => !result.ok).length;
	console.log(`\n${results.length - failed}/${results.length} checks passed`);
	process.exit(failed > 0 || errors.length > 0 ? 1 : 0);
})().catch((error) => {
	console.error('ERROR', error);
	process.exit(3);
});
