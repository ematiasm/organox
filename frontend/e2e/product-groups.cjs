/*
 * UI verification for product groups (odd/tasks/product-groups.md, T6, S23/S28;
 * odd/tasks/product-group-shared-category.md, T2, S7/S8, S9, T5).
 *
 * PG1: "New group" opens the drawer; the two policy toggles are offered but the
 *      unifying cost and category stay hidden while creating, because a new
 *      group has no members to unify; the created group names both policies
 *      instead of showing two bare "Shared"/"Independent" badges.
 * SC1: editing a variant's cost in a shared-cost group with a sibling warns
 *      before saving. Declining leaves the sibling's cost and margin-linked
 *      price untouched; confirming rewrites both. Joining the group without a
 *      cost inherits the group's cost instead of overwriting it.
 * PG2: the edit drawer reveals both unifying fields; a group whose members sit
 *      in different categories answers 422 through the API until a unifying
 *      category arrives, and enabling `share_category` with one files every
 *      member under it, a deactivated one included.
 * SC2: editing a variant's category in a shared-category group warns with the
 *      same cancel/confirm shape and names the category the group moves to.
 *      Declining leaves both members where they were; confirming moves the
 *      whole group. A save that changes both values warns once, naming both,
 *      under a single consent.
 * SP1: the edit drawer adds a shared-price toggle and a unifying price input;
 *      enabling it on divergent members answers 422 until a price arrives, and
 *      the unifying price reaches every member, inactive ones included.
 * SP2: the product drawer names the shared-price badge; editing the price or
 *      its markup warns before rewriting the sibling, declining leaves both
 *      prices untouched, and confirming writes the shared price to both.
 *      Purchase review drawer conflict/notice helpers are pinned by the unit
 *      tests (`frontend/src/lib/purchase-cost-updates.test.ts`).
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
		// only one that mounts the group drawer.
		await page.goto(`${BASE}/products?tab=groups`, { waitUntil: 'networkidle' });

		// --- PG1: create a shared-cost group from the catalog ----------------
		const groupDrawer = page.locator('[data-slot="sheet-content"]');
		await attempt('PG1', 'the catalog offers a new group', async () => {
			await page.getByRole('button', { name: 'New group', exact: true }).click();
			await groupDrawer.waitFor({ state: 'visible', timeout: 5000 });
			const title = await page.locator('[data-slot="sheet-title"]').first().textContent();
			return { ok: title === 'New group', detail: `title=${title}` };
		});
		await attempt(
			'PG1',
			'a new group hides the unifying cost even with the policy on',
			async () => {
				await groupDrawer.getByLabel('Shared cost', { exact: true }).check();
				// A create has no members to unify, so the field is not offered and its value
				// is never sent: `createProductGroup` carries the policy alone.
				const inputs = await page.locator('#group-cost').count();
				return { ok: inputs === 0, detail: `inputs=${inputs}` };
			}
		);
		await attempt(
			'PG1',
			'a new group hides the unifying category even with the policy on',
			async () => {
				await groupDrawer.getByLabel('Shared category', { exact: true }).check();
				const selects = await page.locator('#group-category').count();
				// A category nothing keeps in step is a 422 on the server, so this policy is
				// off again before the group is created: PG2 enables it with its value.
				await groupDrawer.getByLabel('Shared category', { exact: true }).uncheck();
				return { ok: selects === 0, detail: `selects=${selects}` };
			}
		);
		await attempt(
			'PG1',
			'a new group hides the unifying price even with the policy on',
			async () => {
				await groupDrawer.getByLabel('Shared sale price', { exact: true }).check();
				const inputs = await page.locator('#group-price').count();
				// Create has no members to unify: keep the baseline group cost-only so the
				// price policy is enabled later with its unifying value.
				await groupDrawer.getByLabel('Shared sale price', { exact: true }).uncheck();
				return { ok: inputs === 0, detail: `inputs=${inputs}` };
			}
		);
		await attempt('PG1', 'the group is created with the shared cost policy', async () => {
			await page.fill('#group-name', GROUP);
			await groupDrawer.locator('button[type=submit]').click();
			await groupDrawer.waitFor({ state: 'hidden', timeout: 8000 });
			// The page reloads its load data after the write; the new row is the
			// proof that the panel read it back instead of trusting local state.
			const row = page.locator('tbody tr', { hasText: GROUP }).first();
			await row.waitFor({ state: 'visible', timeout: 15000 });
			const text = await row.innerText();
			return {
				ok:
					text.includes('Cost shared') &&
					text.includes('Price independent') &&
					text.includes('Category independent'),
				detail: text
			};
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

		// --- PG2 setup: a divergent group, and one deactivated member --------
		// The members are filed under different categories while the policy is still
		// off, which is the state the server refuses to unify on its own.
		const categorizeA = await api(page, `/api/v1/products/${idA}`, {
			method: 'PATCH',
			body: { category_id: categoryOneId }
		});
		const categorizeB = await api(page, `/api/v1/products/${idB}`, {
			method: 'PATCH',
			body: { category_id: categoryTwoId }
		});
		await attempt('PG2', 'the members start in different categories', async () => {
			const [storedA, storedB] = [await readProduct(page, idA), await readProduct(page, idB)];
			return {
				ok:
					categorizeA.status === 204 &&
					categorizeB.status === 204 &&
					storedA?.category_id === categoryOneId &&
					storedB?.category_id === categoryTwoId,
				detail: `A=${JSON.stringify(storedA)} B=${JSON.stringify(storedB)}`
			};
		});
		await attempt(
			'PG2',
			'a divergent group answers 422 until a unifying category arrives',
			async () => {
				const refused = await api(page, `/api/v1/product-groups/${group.id}`, {
					method: 'PATCH',
					body: { share_category: true }
				});
				const detail = refused.body?.detail ?? '';
				// Only the status and a fragment of the detail: the sentence belongs to the
				// backend, and a probe must not become its second copy.
				return {
					ok: refused.status === 422 && detail.includes('different categories'),
					detail: `status=${refused.status} detail=${detail}`
				};
			}
		);
		await attempt('PG2', 'one member is deactivated before the group is unified', async () => {
			const deactivated = await api(page, `/api/v1/products/${idB}/deactivate`, {
				method: 'POST'
			});
			const storedB = await readProduct(page, idB);
			return {
				ok: deactivated.status === 204 && storedB?.is_active === false,
				detail: `deactivate=${deactivated.status} B=${JSON.stringify(storedB)}`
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

		const warning = sheet.locator('[role=alert]').filter({ hasText: 'whole group' });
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

		await attempt(
			'SC1',
			'changing the group drops the confirmation opened for the previous one',
			async () => {
				const text = await saveCost('7.00');
				if (!text.includes('1 other variant')) {
					return { ok: false, detail: `warning=${text}` };
				}
				// The count belongs to the group the warning was opened on: leaving that
				// group must never let the operator confirm it against another one.
				await selectOption(page, 'group', 'No group (standalone)');
				await warning.waitFor({ state: 'hidden', timeout: 5000 });
				// Back to the stored membership, so the save below is the one this rule is
				// about; the edit stays open and nothing was written.
				await selectOption(page, 'group', GROUP);
				const storedA = await readProduct(page, idA);
				return {
					ok: storedA?.group_id === group.id && money(storedA?.cost) === 5,
					detail: `A=${JSON.stringify(storedA)}`
				};
			}
		);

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
			await groupDrawer.waitFor({ state: 'visible', timeout: 5000 });
			return { ok: true, detail: '' };
		});
		await attempt('PG2', 'the edit drawer reveals both unifying fields', async () => {
			// The reveal rules still apply on edit, where the group has members to unify.
			await page.locator('#group-cost').waitFor({ state: 'visible', timeout: 5000 });
			await groupDrawer.getByLabel('Shared category', { exact: true }).check();
			await page.locator('#group-category').waitFor({ state: 'visible', timeout: 5000 });
			return { ok: true, detail: '' };
		});
		await attempt(
			'PG2',
			'enabling the shared category files every member under the unifying one',
			async () => {
				await selectOption(page, 'group-category', CATEGORY_ONE);
				await groupDrawer.locator('button[type=submit]').click();
				await groupDrawer.waitFor({ state: 'hidden', timeout: 8000 });
				const [storedA, storedB, reloaded] = await Promise.all([
					readProduct(page, idA),
					readProduct(page, idB),
					api(
						page,
						`/api/v1/product-groups?search=${encodeURIComponent(GROUP)}&include_inactive=true&limit=200`
					)
				]);
				const updated = reloaded.body?.items?.find((item) => item.id === group.id) ?? null;
				return {
					// The deactivated member is the point: propagation has no `is_active` filter.
					ok:
						updated?.share_category === true &&
						storedA?.category_id === categoryOneId &&
						storedB?.category_id === categoryOneId &&
						storedB?.is_active === false,
					detail: `group=${JSON.stringify(updated)} A=${JSON.stringify(storedA)} B=${JSON.stringify(storedB)}`
				};
			}
		);
		await attempt('PG2', 'the groups panel names both policies of the group', async () => {
			const row = page.locator('tbody tr', { hasText: GROUP }).first();
			await row.waitFor({ state: 'visible', timeout: 15000 });
			const text = await row.innerText();
			// Two columns, two badges, and each badge names its own policy: the operator
			// never has to guess which "Shared" means what.
			return {
				ok: text.includes('Cost shared') && text.includes('Category shared'),
				detail: text
			};
		});
		await page.screenshot({ path: '/tmp/e2e-product-groups-category.png' });

		// --- SC2: the shared-category confirmation warning ------------------
		await page.goto(`${BASE}/products?id=${idA}`, { waitUntil: 'networkidle' });
		await attempt('SC2', 'the drawer names both policies of the group', async () => {
			await sheet.waitFor({ state: 'visible', timeout: 5000 });
			const cost = await sheet.getByText('Cost shared', { exact: true }).count();
			const category = await sheet.getByText('Category shared', { exact: true }).count();
			return { ok: cost === 1 && category === 1, detail: `cost=${cost} category=${category}` };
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
			// The warning names the category the group moves to, not only the count: the
			// operator is told where the whole group is going before consenting.
			return {
				ok:
					text.includes('1 other variant') &&
					text.includes(CATEGORY_TWO) &&
					!text.includes('{count}'),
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

		// --- BOTH: one save, one consent, both policies named -----------------
		// The server has one `confirm_group_sync` flag, so a save that changes the
		// cost and the category asks once and states both values it rewrites.
		await page.goto(`${BASE}/products?id=${idA}`, { waitUntil: 'networkidle' });
		await attempt(
			'BOTH',
			'one save that changes both values warns once, naming both',
			async () => {
				await sheet.waitFor({ state: 'visible', timeout: 5000 });
				await sheet.getByRole('button', { name: 'Edit', exact: true }).click();
				await page.waitForSelector('#cost', { timeout: 5000 });
				await page.fill('#cost', '9.00');
				await selectOption(page, 'category', CATEGORY_ONE);
				const text = await submitForWarning();
				const buttons = await warning
					.getByRole('button', { name: 'Update every variant', exact: true })
					.count();
				return {
					// One warning block, one confirm button, both rewritten values named: the
					// cost first because it is the one that also moves a sale price.
					ok:
						buttons === 1 &&
						text.includes('cost') &&
						text.includes('1 other variant') &&
						text.includes(CATEGORY_ONE),
					detail: `buttons=${buttons} warning=${text}`
				};
			}
		);
		await attempt('BOTH', 'declining leaves both values of both variants untouched', async () => {
			await warning.getByRole('button', { name: 'Cancel', exact: true }).click();
			await warning.waitFor({ state: 'hidden', timeout: 5000 });
			const [storedA, storedB] = [await readProduct(page, idA), await readProduct(page, idB)];
			return {
				ok:
					money(storedA?.cost) === 7 &&
					money(storedB?.cost) === 7 &&
					storedA?.category_id === categoryTwoId &&
					storedB?.category_id === categoryTwoId,
				detail: `A=${JSON.stringify(storedA)} B=${JSON.stringify(storedB)}`
			};
		});
		await page.screenshot({ path: '/tmp/e2e-product-groups-both-warning.png' });

		// --- SP1: the group owns one sale price -------------------------------
		// The members now carry different prices because each kept its own margin
		// through the earlier cost edits (A=14.00, B=21.00), and B is inactive:
		// the state the server refuses to unify without a price.
		await page.goto(`${BASE}/products?tab=groups`, { waitUntil: 'networkidle' });
		await attempt('SP1', 'the edit drawer reveals the unifying price with the policy on', async () => {
			const row = page.locator('tbody tr', { hasText: GROUP }).first();
			await row.waitFor({ state: 'visible', timeout: 15000 });
			await row.getByRole('button', { name: 'Edit', exact: true }).click();
			await groupDrawer.waitFor({ state: 'visible', timeout: 5000 });
			const hiddenBeforeToggle = await page.locator('#group-price').count();
			await groupDrawer.getByLabel('Shared sale price', { exact: true }).check();
			await page.locator('#group-price').waitFor({ state: 'visible', timeout: 5000 });
			return {
				ok: hiddenBeforeToggle === 0,
				detail: `hiddenBeforeToggle=${hiddenBeforeToggle}`
			};
		});
		await attempt('SP1', 'a divergent group answers 422 until a unifying price arrives', async () => {
			await groupDrawer.locator('button[type=submit]').click();
			const alert = groupDrawer.locator('[role=alert]');
			await alert.waitFor({ state: 'visible', timeout: 8000 });
			const text = (await alert.innerText()).replace(/\s+/g, ' ').trim();
			const stillOpen = await groupDrawer.isVisible();
			return {
				ok: stillOpen && text.includes('different prices'),
				detail: `drawerOpen=${stillOpen} alert=${text}`
			};
		});
		await attempt(
			'SP1',
			'the unifying price reaches every member, inactive ones included',
			async () => {
				await page.fill('#group-price', '19.50');
				await groupDrawer.locator('button[type=submit]').click();
				await groupDrawer.waitFor({ state: 'hidden', timeout: 8000 });
				const [storedA, storedB, reloaded] = await Promise.all([
					readProduct(page, idA),
					readProduct(page, idB),
					api(
						page,
						`/api/v1/product-groups?search=${encodeURIComponent(GROUP)}&include_inactive=true&limit=200`
					)
				]);
				const updated = reloaded.body?.items?.find((item) => item.id === group.id) ?? null;
				return {
					ok:
						updated?.share_price === true &&
						money(storedA?.price) === 19.5 &&
						money(storedB?.price) === 19.5 &&
						storedB?.is_active === false,
					detail: `group=${JSON.stringify(updated)} A=${JSON.stringify(storedA)} B=${JSON.stringify(storedB)}`
				};
			}
		);
		await attempt('SP1', 'the groups panel names the shared price policy', async () => {
			const row = page.locator('tbody tr', { hasText: GROUP }).first();
			await row.waitFor({ state: 'visible', timeout: 15000 });
			const text = await row.innerText();
			return {
				ok:
					text.includes('Cost shared') &&
					text.includes('Price shared') &&
					text.includes('Category shared'),
				detail: text
			};
		});
		await page.screenshot({ path: '/tmp/e2e-product-groups-price.png' });

		// --- SP2: price warning and confirmation in the product drawer --------
		await page.goto(`${BASE}/products?id=${idA}`, { waitUntil: 'networkidle' });
		await attempt('SP2', 'the drawer names the shared price badge', async () => {
			await sheet.waitFor({ state: 'visible', timeout: 5000 });
			const cost = await sheet.getByText('Cost shared', { exact: true }).count();
			const price = await sheet.getByText('Price shared', { exact: true }).count();
			const category = await sheet.getByText('Category shared', { exact: true }).count();
			return {
				ok: cost === 1 && price === 1 && category === 1,
				detail: `cost=${cost} price=${price} category=${category}`
			};
		});
		await attempt('SP2', 'the drawer offers the price edit', async () => {
			await sheet.getByRole('button', { name: 'Edit', exact: true }).click();
			await page.waitForSelector('#price', { timeout: 5000 });
			return { ok: true, detail: '' };
		});

		const savePrice = async (value) => {
			await page.fill('#price', value);
			await sheet.locator('button[type=submit]').click();
			await warning.waitFor({ state: 'visible', timeout: 8000 });
			return (await warning.innerText()).replace(/\s+/g, ' ').trim();
		};

		await attempt('SP2', 'a shared-price edit warns before it rewrites the sibling', async () => {
			const text = await savePrice('22.00');
			return {
				ok:
					text.includes('1 other variant') &&
					text.includes('sale price') &&
					text.includes('22.00') &&
					!text.includes('{count}'),
				detail: text
			};
		});
		await attempt('SP2', 'declining leaves both shared prices untouched', async () => {
			await warning.getByRole('button', { name: 'Cancel', exact: true }).click();
			await warning.waitFor({ state: 'hidden', timeout: 5000 });
			const [storedA, storedB] = [await readProduct(page, idA), await readProduct(page, idB)];
			return {
				ok: money(storedA?.price) === 19.5 && money(storedB?.price) === 19.5,
				detail: `A=${JSON.stringify(storedA)} B=${JSON.stringify(storedB)}`
			};
		});
		await attempt('SP2', 'a markup-derived price also triggers the shared-price warning', async () => {
			await page.fill('#markup', '100');
			await sheet.locator('button[type=submit]').click();
			await warning.waitFor({ state: 'visible', timeout: 8000 });
			const text = (await warning.innerText()).replace(/\s+/g, ' ').trim();
			await warning.getByRole('button', { name: 'Cancel', exact: true }).click();
			await warning.waitFor({ state: 'hidden', timeout: 5000 });
			return {
				ok: text.includes('1 other variant') && text.includes('14.00') && text.includes('sale price'),
				detail: text
			};
		});
		await attempt('SP2', 'confirming writes the shared price to every member', async () => {
			const text = await savePrice('22.00');
			if (!text.includes('22.00')) {
				return { ok: false, detail: `warning=${text}` };
			}
			await warning.getByRole('button', { name: 'Update every variant', exact: true }).click();
			await page.waitForSelector('#price', { state: 'hidden', timeout: 15000 });
			const [storedA, storedB] = [await readProduct(page, idA), await readProduct(page, idB)];
			return {
				ok: money(storedA?.price) === 22 && money(storedB?.price) === 22,
				detail: `A=${JSON.stringify(storedA)} B=${JSON.stringify(storedB)}`
			};
		});
		await page.screenshot({ path: '/tmp/e2e-product-groups-price-synced.png' });

	} finally {
		await browser.close();
	}

	// The divergent category (API) and price (drawer) probes ask for a 422 on
	// purpose, and the browser logs every refused request it made. Exactly two
	// such lines are expected: a third would be a refusal the page itself can
	// trip, so the count is pinned instead of ignored.
	const refusals = errors.filter((line) => line.includes('status of 422'));
	const unexpectedErrors = errors.filter((line) => !line.includes('status of 422'));
	check(
		'PROBE',
		'the only refused requests are the two divergent probes that ask for them',
		refusals.length === 2,
		`refusals=${refusals.length}`
	);

	if (unexpectedErrors.length > 0) {
		console.log('\nbrowser errors:');
		for (const line of unexpectedErrors) console.log('  ' + line);
	} else {
		console.log('\nbrowser errors: none (besides the two requested refusals)');
	}

	const failed = results.filter((result) => !result.ok).length;
	console.log(`\n${results.length - failed}/${results.length} checks passed`);
	process.exit(failed > 0 || unexpectedErrors.length > 0 ? 1 : 0);
})().catch((error) => {
	console.error('ERROR', error);
	process.exit(3);
});
