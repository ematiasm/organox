/*
 * UI verification for the product drawer (issue #33).
 * D1: clicking a product row opens the drawer with that product's data and
 *     movements, and the URL carries `?id=`.
 * D2: closing (Escape or Back) hides the drawer.
 * D3: "New product" opens the empty form; a create lands on the new id.
 * D4: Edit saves a PATCH and the drawer reflects the change.
 * D5: Deactivate confirms in two steps and the row leaves the list.
 * D6: an inactive product's drawer offers no Deactivate action.
 * D7: include-inactive reveals the deactivated row in the list.
 * D8: Activate keeps the drawer open and restores Deactivate.
 * G1-G3: the shared sheet panel keeps its 0.5rem inset inside the viewport,
 *     its `rounded-lg` radius and the overlay's 2px backdrop blur.
 *
 * Usage: E2E_BASE=http://localhost:5173 node e2e/drawer.cjs
 * Requires a running dev server (or built app) and E2E_USERNAME/E2E_PASSWORD.
 * The probe seeds the product row it opens through the API, so an empty database
 * (or a solo run) is enough.
 */
const { chromium } = require('playwright');

const BASE = process.env.E2E_BASE ?? 'http://localhost:3000';
const EMAIL = process.env.E2E_USERNAME;
const PASSWORD = process.env.E2E_PASSWORD;

if (!EMAIL || !PASSWORD) {
	console.error('missing E2E_USERNAME / E2E_PASSWORD');
	process.exit(2);
}

const stamp = Date.now().toString().slice(-6);
// D1 opens the first row of the products table, so this probe seeds a row of its
// own instead of assuming another probe left one behind. The name and SKU stay
// clear of D3's product so its search assertions still see exactly one row.
const SEED_PRODUCT = `E2E drawer seed ${stamp}`;
const SEED_SKU = `E2E-seed-${stamp}`;
const SEED_PRICE = '42.50';

const results = [];
function check(rule, name, ok, detail) {
	results.push({ rule, name, ok, detail });
	console.log(`${ok ? 'PASS' : 'FAIL'} [${rule}] ${name}${ok ? '' : ` — ${detail}`}`);
}

/** Call the API with the browser's own session, as the sibling probes do. */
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

/** A setup call that must succeed; a silent failure here surfaces as a puzzle. */
function must(call, what) {
	if (call.status < 200 || call.status >= 300) {
		throw new Error(`setup failed: ${what} -> ${call.status} ${JSON.stringify(call.body)}`);
	}
	return call.body;
}

/**
 * The rows of the products table alone.
 *
 * The products screen renders a second table below it (the product groups
 * panel, which offers its own `Deactivate` buttons and `tbody tr` rows). A
 * search matched by name is answered by the products table, so counting every
 * row on the page would count an operator's groups too and make these two
 * checks depend on whether the groups probe ran first. The SKU column header
 * is what tells the products table apart, and it is present even when the table
 * has no rows.
 */
function productRows(page) {
	return page
		.locator('table')
		.filter({ has: page.getByRole('columnheader', { name: 'SKU', exact: true }) })
		.locator('tbody tr');
}

async function login(page) {
	await page.goto(`${BASE}/login`, { waitUntil: 'networkidle' });
	const inputs = page.locator('input');
	await inputs.nth(0).fill(EMAIL);
	await inputs.nth(1).fill(PASSWORD);
	await page.locator('button[type=submit]').first().click();
	await page.waitForURL(/\/(products|operations)/, { timeout: 15000 });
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

		// --- Setup: the row D1 opens ------------------------------------------
		// D1 clicks the first row of the products table, so that table needs a row
		// on a fresh database and in a solo run. It compares the drawer title
		// against the row it clicked, so any row serves: this only makes sure one
		// exists, created through the API exactly as the sibling probes do.
		must(
			await api(page, '/api/v1/products', {
				method: 'POST',
				body: { kind: 'product', name: SEED_PRODUCT, sku: SEED_SKU, price: SEED_PRICE }
			}),
			'seed a product row'
		);
		await page.goto(`${BASE}/products`, { waitUntil: 'networkidle' });
		const seededRows = await productRows(page).count();
		check('D0', 'the products table holds a row to open', seededRows > 0, `rows=${seededRows}`);

		const sheet = page.locator('[data-slot="sheet-content"]');
		await sheet.waitFor({ state: 'hidden', timeout: 5000 });

		// --- D1: row click opens the drawer ---------------------------------
		const firstRowButton = productRows(page).locator('button').first();
		const firstRowName = await firstRowButton.textContent();
		await firstRowButton.click();
		try {
			await sheet.waitFor({ state: 'visible', timeout: 5000 });
			const title = await page.locator('[data-slot="sheet-title"]').first().textContent();
			check('D1', 'row click opens the drawer', title === firstRowName, `title=${title}`);
			check(
				'D1',
				'drawer shows the movements section',
				(await page.locator('text=Stock movements').count()) > 0,
				'no movements heading'
			);
			check(
				'D1',
				'URL carries ?id=',
				page.url().includes('id='),
				`url=${page.url()}`
			);
			// The sheet animates in (200ms, slide-from-right). Playwright calls an
			// element visible as soon as it has a box, so a screenshot taken right
			// after the assertions catches the panel mid-translate, off-frame. Wait
			// until its right edge is actually inside the viewport before capturing,
			// or the screenshot contradicts the passing checks.
			await page.waitForFunction(
				() => {
					const el = document.querySelector('[data-slot="sheet-content"]');
					if (!el) return false;
					const box = el.getBoundingClientRect();
					return box.right <= window.innerWidth + 1 && box.width > 0;
				},
				{ timeout: 5000 }
			);
		} catch (e) {
			check('D1', 'row click opens the drawer', false, String(e).split('\n')[0]);
		}
		await page.screenshot({ path: '/tmp/e2e-drawer-view.png' });

		// --- G1-G3: the sheet geometry every drawer shares --------------------
		// PR #172 changed the panel (inset 0.5rem, rounded-lg) and the overlay
		// (backdrop blur 2px) shared by the customer, supplier and product
		// drawers. No other check reads those values, so a class or preset change
		// used to need a human opening the drawer. Measure the rendered box and
		// the computed styles; print the numbers so the failure explains itself.
		try {
			await page.waitForTimeout(300); // let the 200ms slide-in settle
			const geometry = await page.evaluate(() => {
				const panel = document.querySelector('[data-slot="sheet-content"]');
				const overlay = document.querySelector('[data-slot="sheet-overlay"]');
				if (!panel || !overlay) return null;
				const rect = panel.getBoundingClientRect();
				const style = getComputedStyle(panel);
				const overlayStyle = getComputedStyle(overlay);
				// Resolve the design-system token, not a hardcoded number: this theme
				// sets `--radius: 0.625rem` (app.css), so `rounded-lg` is 10px here and
				// not Tailwind's 8px default. A preset that remapped the class or a
				// panel that lost it still shows up as a corner/token mismatch.
				const token = document.createElement('div');
				token.style.cssText =
					'position:absolute;visibility:hidden;width:0;height:0;border-top-left-radius:var(--radius-lg)';
				panel.appendChild(token);
				const radiusLg = getComputedStyle(token).borderTopLeftRadius;
				token.remove();
				return {
					inset: {
						top: rect.top,
						right: window.innerWidth - rect.right,
						bottom: window.innerHeight - rect.bottom
					},
					corners: {
						topLeft: style.borderTopLeftRadius,
						topRight: style.borderTopRightRadius,
						bottomRight: style.borderBottomRightRadius,
						bottomLeft: style.borderBottomLeftRadius
					},
					radiusLg,
					backdropFilter: overlayStyle.backdropFilter || 'none'
				};
			});
			if (!geometry) {
				check('G1', 'sheet panel geometry', false, 'no sheet-content / sheet-overlay in the DOM');
			} else {
				const { top, right, bottom } = geometry.inset;
				const atInset = (gap) => Math.abs(gap - 8) <= 0.5;
				check(
					'G1',
					'panel floats 8px inside the viewport',
					atInset(top) && atInset(right) && atInset(bottom),
					`top=${top.toFixed(1)} right=${right.toFixed(1)} bottom=${bottom.toFixed(1)} (want 8)`
				);
				const corners = Object.entries(geometry.corners);
				const wantRadius = parseFloat(geometry.radiusLg);
				const atRadius = (value) =>
					wantRadius > 0 && Math.abs(parseFloat(value) - wantRadius) <= 0.01;
				check(
					'G2',
					'panel keeps the rounded-lg radius',
					corners.every(([, value]) => atRadius(value)),
					`${corners.map(([corner, value]) => `${corner}=${value}`).join(' ')} (want --radius-lg=${geometry.radiusLg})`
				);
				const blur = geometry.backdropFilter.replace(/\s+/g, '');
				check(
					'G3',
					'overlay blurs the page behind it',
					blur === 'blur(2px)',
					`backdrop-filter=${geometry.backdropFilter} (want blur(2px))`
				);
			}
		} catch (e) {
			check('G1', 'sheet panel geometry', false, String(e).split('\n')[0]);
		}

		// --- D2: Escape closes ----------------------------------------------
		await page.keyboard.press('Escape');
		await page.waitForTimeout(300);
		check(
			'D2',
			'Escape closes the drawer',
			(await sheet.count()) === 0 || !(await sheet.first().isVisible()),
			'sheet still visible'
		);

		// --- D3: New product -> create lands on the new id --------------------
		let productId = '';
		let editedName = '';
		await page.goto(`${BASE}/products`, { waitUntil: 'networkidle' });
		await page.locator('button', { hasText: 'New product' }).first().click();
		try {
			await sheet.waitFor({ state: 'visible', timeout: 5000 });
			const title = await page.locator('[data-slot="sheet-title"]').first().textContent();
			check('D3', 'New product opens the empty form', title === 'New product', `title=${title}`);

			const name = `E2E drawer ${stamp}`;
			await page.fill('#name', name);
			await page.fill('#sku', `E2E-${stamp}`);
			await page.fill('#price', '42.50');
			await page.locator('button[type=submit]').first().click();

			await page.waitForURL((u) => u.searchParams.has('id'), { timeout: 8000 });
			productId = new URL(page.url()).searchParams.get('id') ?? '';
			await page.waitForTimeout(600);
			const title2 = await page.locator('[data-slot="sheet-title"]').first().textContent();
			check(
				'D3',
				'create lands on the new product drawer',
				title2 === name,
				`title=${title2}`
			);
			check(
				'D3',
				'?new was replaced by ?id',
				!page.url().includes('new=1'),
				`url=${page.url()}`
			);
		} catch (e) {
			check('D3', 'create flow', false, String(e).split('\n')[0]);
		}
		await page.screenshot({ path: '/tmp/e2e-drawer-create.png' });

		// --- D4: Edit saves and the drawer reflects it -------------------------
		try {
			// `hasText` is a case-insensitive substring match, so a product named
			// "Credit note …" matches 'Edit' inside "Credit", wins `.first()` and sits
			// under the overlay. Scope to the drawer and match the label exactly.
			await sheet.getByRole('button', { name: 'Edit', exact: true }).click();
			await page.waitForSelector('#name', { timeout: 5000 });
			const edited = `${await page.inputValue('#name')} v2`;
			await page.fill('#name', edited);
			await page.locator('button[type=submit]').first().click();
			await page.waitForTimeout(900);
			const title = await page.locator('[data-slot="sheet-title"]').first().textContent();
			check('D4', 'edit saves and the drawer reflects it', title === edited, `title=${title}`);
		} catch (e) {
			check('D4', 'edit flow', false, String(e).split('\n')[0]);
		}
		await page.screenshot({ path: '/tmp/e2e-drawer-edit.png' });

		// --- D5: two-step deactivate -------------------------------------------
		try {
			editedName = await page.locator('[data-slot="sheet-title"]').first().textContent();
			// The products list and the group panel both render a `Deactivate`
			// button, and the panel's come first in the DOM, behind the overlay. Scope
			// to the drawer, exactly as D4 and D8 do.
			await sheet.getByRole('button', { name: 'Deactivate', exact: true }).click();
			const confirm = sheet.getByRole('button', { name: 'Confirm deactivation', exact: true });
			await confirm.waitFor({ timeout: 5000 });
			await confirm.click();
			await page.waitForTimeout(900);
			check(
				'D5',
				'deactivation closes the drawer',
				(await sheet.count()) === 0 || !(await sheet.first().isVisible()),
				'sheet still visible'
			);
			await page.goto(`${BASE}/products?search=${encodeURIComponent(editedName)}`, {
				waitUntil: 'networkidle'
			});
			await page.waitForTimeout(400);
			// Count rows, not text: the empty state renders the search term inside
			// "No products match …", so a text check would always find the name.
			const rows = await productRows(page).count();
			check('D5', 'the deactivated row left the list', rows === 0, `rows=${rows}`);
		} catch (e) {
			check('D5', 'deactivate flow', false, String(e).split('\n')[0]);
		}

		// --- D6: an inactive product offers no Deactivate action ---------------
		try {
			await page.goto(`${BASE}/products?id=${productId}`, { waitUntil: 'networkidle' });
			await sheet.waitFor({ state: 'visible', timeout: 5000 });
			await page.waitForTimeout(400);
			const deactivateButtons = await sheet
				.getByRole('button', { name: 'Deactivate', exact: true })
				.count();
			const inactiveBadge = await sheet.getByText('Inactive', { exact: true }).count();
			check(
				'D6',
				'inactive drawer offers no Deactivate',
				deactivateButtons === 0 && inactiveBadge > 0,
				`deactivate=${deactivateButtons} inactiveBadge=${inactiveBadge}`
			);
		} catch (e) {
			check('D6', 'inactive drawer guard', false, String(e).split('\n')[0]);
		}

		// --- D7: include-inactive reveals the deactivated row ------------------
		try {
			await page.goto(
				`${BASE}/products?include_inactive=1&search=${encodeURIComponent(editedName)}`,
				{ waitUntil: 'networkidle' }
			);
			const rows = productRows(page);
			const inactiveBadge = rows.first().getByText('Inactive', { exact: true });
			const includeInactive = page.locator('#include-inactive');
			const rowCount = await rows.count();
			const badgeCount = await inactiveBadge.count();
			const checked = await includeInactive.isChecked();
			check(
				'D7',
				'include-inactive shows the deactivated row',
				rowCount === 1 && badgeCount === 1 && checked,
				`rows=${rowCount} inactiveBadge=${badgeCount} includeInactive=${checked}`
			);
		} catch (e) {
			check('D7', 'include-inactive list visibility', false, String(e).split('\n')[0]);
		}

		// --- D8: activate keeps the drawer open and restores Deactivate ---------
		try {
			await page.goto(`${BASE}/products?id=${productId}`, { waitUntil: 'networkidle' });
			await sheet.waitFor({ state: 'visible', timeout: 5000 });
			await sheet.getByRole('button', { name: 'Activate', exact: true }).click();
			await page.waitForTimeout(900);
			const activeBadge = await sheet.getByText('Active', { exact: true }).count();
			const deactivateButtons = await sheet
				.getByRole('button', { name: 'Deactivate', exact: true })
				.count();
			check(
				'D8',
				'activate updates the open drawer',
				activeBadge === 1 && deactivateButtons === 1,
				`activeBadge=${activeBadge} deactivate=${deactivateButtons}`
			);
		} catch (e) {
			check('D8', 'activate flow', false, String(e).split('\n')[0]);
		}

		if (errors.length > 0) {
			console.log('\nbrowser errors:');
			for (const e of errors) console.log('  ' + e);
		} else {
			console.log('\nbrowser errors: none');
		}
		const failed = results.filter((r) => !r.ok).length;
		console.log(`\n${results.length - failed}/${results.length} checks passed`);
		process.exit(failed > 0 || errors.length > 0 ? 1 : 0);
	} finally {
		await browser.close();
	}
})();
