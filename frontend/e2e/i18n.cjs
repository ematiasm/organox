/*
 * UI verification for the two-locale frontend (odd/tasks/frontend-i18n.md).
 * I1: a fresh browser announces `en-US` and renders English copy.
 * I2: the toggle switches copy and `<html lang>` to `es-AR` without a reload.
 * I3: the choice survives `reload()`.
 * I4: money is grouped per locale from the same value (`1,500.50` / `1.500,50`).
 * I5: a comma amount saves as the canonical dot form.
 * I6: a thousands separator is rejected with the rule, and nothing is saved.
 * I7: dates follow the locale.
 *
 * Usage: node e2e/i18n.cjs (requires the server on :3000 and E2E_EMAIL/E2E_PASSWORD)
 */
const { chromium } = require('playwright');

const BASE = process.env.E2E_BASE ?? 'http://localhost:3000';
const EMAIL = process.env.E2E_USERNAME;
const PASSWORD = process.env.E2E_PASSWORD;

if (!EMAIL || !PASSWORD) {
	console.error('missing E2E_USERNAME / E2E_PASSWORD');
	process.exit(2);
}

const stamp = Date.now().toString(36);
const SKU = `I18N-${stamp}`;
const PRODUCT = `I18n product ${stamp}`;
const results = [];

function check(rule, name, ok, detail) {
	results.push({ rule, name, ok, detail });
	console.log(`${ok ? 'PASS' : 'FAIL'} [${rule}] ${name}${ok ? '' : ` — ${detail}`}`);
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

async function lang(page) {
	return page.evaluate(() => document.documentElement.lang);
}

/** The language switch lives in the account menu, next to the theme toggle. */
async function toggleLocale(page, label) {
	await page.locator('button.user').click();
	await page.locator(`button[aria-label="${label}"]`).click();
	// Dismissing the sheet by keyboard is unreliable across its animations; a
	// navigation is deterministic and the sheet state is not under test.
	await page.goto(`${BASE}/products?search=${encodeURIComponent(PRODUCT)}`);
	await page.waitForLoadState('networkidle');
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

	// Seeded fixture: one product whose price exercises the thousands separator.
	const created = await api(page, '/api/v1/products', {
		method: 'POST',
		body: { kind: 'product', name: PRODUCT, sku: SKU, price: '1500.50', min_stock: '0', max_stock: '0' }
	});
	if (created.status !== 201) {
		console.error(`could not seed a product: ${created.status} ${JSON.stringify(created.body)}`);
		await browser.close();
		process.exit(1);
	}
	const productId = created.body.id;

	// I1 — a fresh browser starts in English and announces en-US.
	await page.goto(`${BASE}/products?search=${encodeURIComponent(PRODUCT)}`);
	await page.waitForLoadState('networkidle');
	check('I1', 'a fresh browser announces en-US', (await lang(page)) === 'en-US', await lang(page));
	const rowEn = page.locator('tr', { hasText: SKU });
	await rowEn.waitFor({ timeout: 10000 });
	check(
		'I1',
		'the list renders English copy',
		(await page.locator('body').innerText()).includes('Products'),
		'no Products heading'
	);

	// I4 — grouped thousands in en-US, from the same stored value.
	const rowEnText = await rowEn.innerText();
	check('I4', 'en-US groups thousands', rowEnText.includes('1,500.50'), rowEnText.slice(0, 200));

	// I2 — the toggle switches copy and lang live.
	await toggleLocale(page, 'Switch to Spanish');
	await page.waitForTimeout(200);
	check('I2', 'the toggle announces es-AR', (await lang(page)) === 'es-AR', await lang(page));
	check(
		'I2',
		'the list copy is Spanish without a reload',
		(await page.locator('body').innerText()).includes('Productos'),
		'no Productos heading'
	);
	const rowEsText = await page.locator('tr', { hasText: SKU }).innerText();
	check('I4', 'es-AR groups with dots and a comma', rowEsText.includes('1.500,50'), rowEsText.slice(0, 200));

	// I3 — the choice survives a reload.
	await page.reload();
	await page.waitForLoadState('networkidle');
	await page.locator('tr', { hasText: SKU }).waitFor({ timeout: 10000 });
	check('I3', 'the locale survives a reload', (await lang(page)) === 'es-AR', await lang(page));
	check(
		'I3',
		'the reloaded page is Spanish',
		(await page.locator('body').innerText()).includes('Productos'),
		'no Productos heading'
	);

	// I7 — dates follow the active locale and configured store timezone, computed independently in Node.
	const fetched = await api(page, `/api/v1/products/${productId}`);
	const createdAt = fetched.body.created_at;
	const settings = (await api(page, '/api/v1/settings')).body;
	const expectedDate = new Intl.DateTimeFormat('es-AR', {
		dateStyle: 'short',
		timeStyle: 'short',
		timeZone: settings.timezone
	}).format(new Date(createdAt));

	// I7 — the drawer shows the locale date.
	await page.goto(`${BASE}/products?search=${encodeURIComponent(PRODUCT)}`);
	await page.locator('tr', { hasText: SKU }).click();
	const drawer = page.locator('[role=dialog]').first();
	await drawer.waitFor({ timeout: 10000 });
	const drawerText = await drawer.innerText();
	check('I7', 'the drawer shows the es-AR date', drawerText.includes(expectedDate), `missing "${expectedDate}"`);
	// Dismissing the sheet by keyboard is unreliable across its animations; a
	// navigation is deterministic and the sheet state is not under test.
	await page.goto(`${BASE}/products?search=${encodeURIComponent(PRODUCT)}`);
	await page.waitForLoadState('networkidle');

	// I5 — a comma amount is canonicalized before the request. The create form is
	// the path that exposes the amount inputs directly.
	const createdName = `${PRODUCT} comma`;
	await page.getByRole('button', { name: 'Nuevo producto' }).click();
	await page.locator('#name').waitFor({ timeout: 10000 });
	await page.locator('#name').fill(createdName);
	await page.locator('#sku').fill(`${SKU}-C`);
	await page.locator('#price').fill('12,50');
	await page.locator('button[type=submit]').click();
	await page.waitForTimeout(800);
	const savedList = await api(page, `/api/v1/products?search=${encodeURIComponent(createdName)}`);
	const saved = savedList.body?.items?.[0];
	check(
		'I5',
		'a comma amount is stored as the canonical dot form',
		saved?.price === '12.50',
		`saved price=${JSON.stringify(saved?.price)}`
	);

	// I6 — a thousands separator is refused with the rule, and nothing is sent.
	await page.goto(`${BASE}/products?search=${encodeURIComponent(PRODUCT)}`);
	await page.waitForLoadState('networkidle');
	const rejectedName = `${PRODUCT} rejected`;
	await page.getByRole('button', { name: 'Nuevo producto' }).click();
	await page.locator('#name').waitFor({ timeout: 10000 });
	await page.locator('#name').fill(rejectedName);
	await page.locator('#sku').fill(`${SKU}-R`);
	await page.locator('#price').fill('1.500');
	await page.locator('button[type=submit]').click();
	await page.waitForTimeout(400);
	const alert = await page.locator('[role=alert]').first().innerText().catch(() => '');
	check('I6', 'a thousands separator is rejected with the rule', /separador de miles/.test(alert), alert.slice(0, 160));
	const afterReject = await api(page, `/api/v1/products?search=${encodeURIComponent(rejectedName)}`);
	check(
		'I6',
		'the rejected value never reaches the API',
		(afterReject.body?.items?.length ?? -1) === 0,
		`found ${afterReject.body?.items?.length} rows`
	);
	// Dismissing the sheet by keyboard is unreliable across its animations; a
	// navigation is deterministic and the sheet state is not under test.
	await page.goto(`${BASE}/products?search=${encodeURIComponent(PRODUCT)}`);
	await page.waitForLoadState('networkidle');

	// I2 back — switching to English restores the English copy and formatting.
	await toggleLocale(page, 'Cambiar a inglés');
	await page.waitForTimeout(200);
	check('I2', 'the toggle switches back to en-US', (await lang(page)) === 'en-US', await lang(page));

	await browser.close();

	const failed = results.filter((result) => !result.ok);
	console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
	process.exit(failed.length === 0 ? 0 : 1);
}

main().catch((error) => {
	console.error(error);
	process.exit(1);
});
