/*
 * UI verification for wallets and payment methods (issue #36).
 *
 * P1: a wallet can be created from the settings screen and starts at 0.00.
 * P2: a payment method is created pointing at that wallet, and its row names it.
 * P3: the POS refuses to charge until a method is chosen, and shows where it lands.
 * P4: charging credits the wallet named by the method, for the sale total.
 * P5: a manual expense lowers the balance and the movement list shows it negative.
 * P6: with no active method the POS says so and Charge stays disabled.
 *
 * Usage: E2E_BASE=http://localhost:5173 node e2e/payments.cjs
 * Requires a running app and E2E_USERNAME/E2E_PASSWORD for an owner or manager
 * account. The probe seeds its own product with stock through the API, so a
 * fresh database (or a solo run) is enough: it never leans on another probe's
 * leftovers for the till to have something to charge, and it cancels the cart it
 * leaves so the next probe starts from an empty one.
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
const WALLET = `Probe cash ${stamp}`;
const METHOD = `Probe card ${stamp}`;
// The POS only offers a tile for a product with stock, so this product and its
// stock adjustment are this probe's own setup, not another probe's leftovers.
const PRODUCT = `Probe goods ${stamp}`;
const SKU = `PAY-${stamp}`;
const PRICE = '19.90';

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
 * Money is never compared as a float: `Number('9.90') !== Number('19.90') - 10`
 * in IEEE-754, so every amount is read as integer cents first.
 */
function cents(value) {
	return Math.round(Number(value) * 100);
}

/** Read the wallet list exactly as the browser's session sees it. */
async function wallets(page) {
	const body = await page.evaluate(() =>
		fetch('/api/v1/wallets?include_inactive=true').then((response) => response.json())
	);
	return body.find((wallet) => wallet.name === WALLET) ?? null;
}

/** Read every payment method exactly as the browser's session sees it. */
async function methods(page) {
	const result = await page.evaluate(() =>
		fetch('/api/v1/payment-methods?include_inactive=true').then(async (response) => ({
			ok: response.ok,
			status: response.status,
			body: await response.json()
		}))
	);
	if (!result.ok || !Array.isArray(result.body)) {
		throw new Error(
			`could not read payment methods: ${result.status} ${JSON.stringify(result.body)}`
		);
	}
	return result.body;
}

async function login(page) {
	await page.goto(`${BASE}/login`, { waitUntil: 'networkidle' });
	const inputs = page.locator('input');
	await inputs.nth(0).fill(EMAIL);
	await inputs.nth(1).fill(PASSWORD);
	await page.locator('button[type=submit]').first().click();
	await page.waitForURL(/\/(products|operations)/, { timeout: 15000 });
}

/**
 * Narrow the shelf to this probe's own product and return its tile.
 *
 * The shelf is a paged catalog, so the seeded product is not guaranteed to be
 * on the page that rendered: searching for its stamped name is what makes the
 * tile below this probe's own instead of whichever product sorts first, and
 * keeps the check from depending on another probe's rows.
 */
async function seededTile(page) {
	await page.locator('.scan input').fill(PRODUCT);
	const tile = page.locator('button.tile', { hasText: PRODUCT }).first();
	await tile.waitFor({ state: 'visible', timeout: 15000 });
	return tile;
}

/** Pick an option from the shadcn Select whose trigger is `triggerId`. */
async function selectOption(page, triggerId, name) {
	await page.locator(`#${triggerId}`).click();
	await page.getByRole('option', { name: new RegExp(name) }).first().click();
}

/** Open the right-side wallet drawer from the wallet deck card. */
async function openWalletDrawer(page, walletName) {
	const drawer = page.locator('[data-slot="wallet-drawer"]');
	if (!(await drawer.isVisible())) {
		await page.locator('button[aria-pressed]', { hasText: walletName }).first().click();
	}
	await drawer.waitFor({ state: 'visible', timeout: 10000 });
	return drawer;
}

(async () => {
	const browser = await chromium.launch();
	const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
	const page = await ctx.newPage();
	const errors = [];
	// Console errors are page bugs, except the one 409 resource error caused by the
	// simulated PATCH failure in P6. The exemption is armed right before that
	// request and awaited until the browser logs it, so it cannot swallow or miss
	// an unrelated 409 depending on event timing.
	let exemptSimulated409 = false;
	let resolveSimulated409 = null;
	page.on('pageerror', (e) => errors.push(String(e)));
	page.on('console', (m) => {
		if (m.type() !== 'error') return;
		if (exemptSimulated409 && m.text().includes('409')) {
			exemptSimulated409 = false;
			const resolve = resolveSimulated409;
			resolveSimulated409 = null;
			if (resolve) resolve();
			return;
		}
		errors.push(m.text());
	});

	/** Arm the one-shot 409 exemption and resolve once the browser logs it. */
	function armSimulated409Exemption() {
		exemptSimulated409 = true;
		return new Promise((resolve) => {
			resolveSimulated409 = resolve;
		});
	}

	try {
		await login(page);

		// --- Setup: the product the till charges for --------------------------
		// Created here through the API, with the stock adjustment that makes its
		// tile clickable, so P3/P4/P6 do not depend on another probe having run
		// first or on the development database holding a product in stock.
		const product = must(
			await api(page, '/api/v1/products', {
				method: 'POST',
				body: { kind: 'product', name: PRODUCT, sku: SKU, price: PRICE }
			}),
			'create the product'
		);
		must(
			await api(page, '/api/v1/stock-adjustments', {
				method: 'POST',
				body: {
					reason: 'count_correction',
					note: 'Seed stock for E2E',
					items: [{ product_id: product.id, direction: 'in', quantity: '10' }]
				}
			}),
			'stock the product'
		);
		await page.goto(`${BASE}/operations/pos`, { waitUntil: 'networkidle' });
		// A product with no stock renders a disabled tile, which the two flows
		// below skip over; the shelf therefore has to offer one that is clickable.
		// The seeded product is the one this probe stocked, so it is the tile that
		// answers the question instead of whatever the first page holds.
		const tile = await seededTile(page);
		const clickable = await tile.isEnabled();
		check(
			'P0',
			'a product in stock is offered as a clickable tile',
			clickable,
			`enabled=${clickable}`
		);

		// --- P1: create the wallet ------------------------------------------
		await page.goto(`${BASE}/settings/payments`, { waitUntil: 'networkidle' });
		await page.locator('#new-wallet').fill(WALLET);
		await page.getByRole('button', { name: 'Create wallet' }).click();
		await page.waitForFunction(
			(name) => document.body.innerText.includes(name),
			WALLET,
			{ timeout: 10000 }
		);

		const created = await wallets(page);
		check('P1', 'wallet created from settings', created !== null, 'wallet missing');
		check('P1', 'a new wallet starts at 0.00', created?.balance === '0.00', `balance=${created?.balance}`);

		// --- P2: create the method inside the wallet drawer ------------------
		const drawer = await openWalletDrawer(page, WALLET);
		await drawer.getByRole('button', { name: 'Edit' }).click();
		await drawer.getByRole('button', { name: 'Add method' }).click();
		const newMethodDraft = drawer.locator('[data-new-method-draft]').last();
		// A blank draft is rejected with a visible message and creates nothing.
		const methodsBefore = (await methods(page)).length;
		await drawer.getByRole('button', { name: 'Save' }).click();
		const blankAlert = drawer.locator('form [role="alert"]').first();
		const blankAlertText = (await blankAlert.count()) > 0 ? await blankAlert.innerText() : '';
		check(
			'P2',
			'a blank method draft shows a validation error',
			blankAlertText.includes('Method name is required'),
			blankAlertText || 'no alert'
		);
		check(
			'P2',
			'the rejected blank draft creates no method',
			(await methods(page)).length === methodsBefore,
			'method count changed'
		);
		await newMethodDraft.getByPlaceholder('e.g. Card').fill(METHOD);
		await drawer.getByRole('button', { name: 'Save' }).click();
		await page.waitForFunction(
			(name) => document.body.innerText.includes(name),
			METHOD,
			{ timeout: 10000 }
		);

		const methodRow = drawer.locator('[data-method-id]', { hasText: METHOD }).first();
		const methodRowText = await methodRow.innerText();
		const drawerText = await drawer.innerText();
		check(
			'P2',
			'the method is listed in the drawer of the wallet it pays into',
			methodRowText.includes(METHOD) && drawerText.includes(WALLET),
			`${methodRowText} | wallet=${WALLET}`
		);

		// --- P3: the POS will not charge without a method --------------------
		await page.goto(`${BASE}/operations/pos`, { waitUntil: 'networkidle' });
		await (await seededTile(page)).click();
		await page.waitForFunction(
			() => document.querySelectorAll('.lines .line').length > 0,
			{ timeout: 10000 }
		);

		const charge = page.getByRole('button', { name: /^Charge$/ });
		check('P3', 'Charge is disabled before choosing a method', await charge.isDisabled(), 'enabled');

		await selectOption(page, 'payment-method', METHOD);
		check('P3', 'Charge is enabled after choosing a method', await charge.isEnabled(), 'still disabled');
		check(
			'P3',
			'the POS shows where the money lands',
			(await page.locator('.pm-hint').innerText()).includes(WALLET),
			'no destination'
		);

		const totalText = await page.locator('.trow.big').innerText();
		const total = (totalText.match(/-?\d+\.\d{2}/) ?? [''])[0];
		check('P3', 'the total is shown with 2 decimals', total !== '', `total=${totalText}`);

		// --- P4: charge, and the money lands in the wallet -------------------
		await charge.click();
		await page.locator('.done').waitFor({ state: 'visible', timeout: 15000 });
		const done = await page.locator('.done').innerText();
		check('P4', 'the receipt names the method', done.includes(METHOD), done);
		check('P4', 'the receipt names the wallet', done.includes(WALLET), done);

		const afterCharge = await wallets(page);
		check(
			'P4',
			'the wallet balance grew by the sale total',
			afterCharge !== null && cents(afterCharge.balance) === cents(total),
			`balance=${afterCharge?.balance} total=${total}`
		);

		// --- P5: an expense lowers the balance ------------------------------
		await page.goto(`${BASE}/settings/payments`, { waitUntil: 'networkidle' });
		const movementDrawer = await openWalletDrawer(page, WALLET);
		await movementDrawer.getByRole('button', { name: 'Record movement' }).click();
		await movementDrawer.locator(`#movement-amount-${created.id}`).fill('10.00');
		await movementDrawer
			.locator('form')
			.getByRole('button', { name: 'Record movement' })
			.click();
		await page.waitForFunction(
			() => document.body.innerText.includes('-10.00'),
			{ timeout: 10000 }
		);

		const afterExpense = await wallets(page);
		check(
			'P5',
			'the expense lowered the balance',
			afterExpense !== null && cents(afterExpense.balance) === cents(total) - cents('10.00'),
			`balance=${afterExpense?.balance} total=${total}`
		);

		// --- P6: no active method, no charge ---------------------------------
		const methodDrawer = await openWalletDrawer(page, WALLET);
		await methodDrawer.getByRole('button', { name: 'Edit' }).click();
		const methodRowNow = methodDrawer
			.locator(`[data-method-id][data-method-name="${METHOD}"]`)
			.first();
		await methodRowNow.getByRole('checkbox').uncheck();

		// A rejected method update reports its error next to that method row.
		const methodRoute = '**/api/v1/payment-methods/*';
		const simulated409 = armSimulated409Exemption();
		let simulatedPatchFulfilled = false;
		await page.route(methodRoute, (route) => {
			if (route.request().method() !== 'PATCH') return route.continue();
			simulatedPatchFulfilled = true;
			return route.fulfill({
				status: 409,
				contentType: 'application/problem+json',
				body: JSON.stringify({
					title: 'Conflict',
					status: 409,
					detail: 'Simulated method failure'
				})
			});
		});
		await methodDrawer.getByRole('button', { name: 'Save' }).click();
		const rowAlert = methodRowNow.locator('[role="alert"]');
		await rowAlert.waitFor({ state: 'visible', timeout: 10000 }).catch(() => {});
		const rowAlertText = (await rowAlert.count()) > 0 ? await rowAlert.innerText() : '';
		const consoleExempted = await Promise.race([
			simulated409.then(() => true),
			new Promise((resolve) => setTimeout(() => resolve(false), 5000))
		]);
		exemptSimulated409 = false;
		resolveSimulated409 = null;
		check(
			'P6',
			'the simulated PATCH is the one exempted 409 console error',
			simulatedPatchFulfilled && consoleExempted,
			`patch=${simulatedPatchFulfilled} console=${consoleExempted}`
		);
		check(
			'P6',
			'a failed method save shows the error next to that method row',
			rowAlertText.includes('Simulated method failure'),
			rowAlertText || 'no row alert'
		);
		await page.unroute(methodRoute);
		await methodDrawer.getByRole('button', { name: 'Save' }).click();
		await page.waitForFunction(
			(name) => {
				const drawer = document.querySelector('[data-slot="wallet-drawer"]');
				if (!drawer) return false;
				const row = Array.from(drawer.querySelectorAll('[data-method-id]')).find((item) =>
					item.innerText.includes(name)
				);
				return row ? row.innerText.includes('Inactive') : false;
			},
			METHOD,
			{ timeout: 10000 }
		);

		await page.goto(`${BASE}/operations/pos`, { waitUntil: 'networkidle' });
		await (await seededTile(page)).click();
		// A cart with a line is what needs a method; an empty cart has nothing to
		// charge and says so instead. Wait for the line, exactly as P3 does.
		await page.waitForFunction(
			() => document.querySelectorAll('.lines .line').length > 0,
			{ timeout: 10000 }
		);
		// The dev database may hold methods other probes created, so assert the
		// rule instead of the global empty state: the deactivated method is not
		// offered, and with nothing chosen the charge stays disabled. When no
		// method is active at all the picker says so instead of listing any.
		const noMethods = (await page.locator('.pm-empty').count()) > 0;
		if (noMethods) {
			const emptyMessage = await page.locator('.pm-empty').innerText();
			check(
				'P6',
				'the POS explains there is no active method',
				emptyMessage.includes('No active payment methods'),
				emptyMessage
			);
		} else {
			await page.locator('#payment-method').click();
			const offered = await page.locator('[role="option"]').allInnerTexts();
			await page.keyboard.press('Escape');
			check(
				'P6',
				'the deactivated method is not offered',
				!offered.some((label) => label.includes(METHOD)),
				offered.join(' | ')
			);
		}
		check(
			'P6',
			'Charge stays disabled until a method is chosen',
			await page.getByRole('button', { name: /^Charge$/ }).isDisabled(),
			'enabled'
		);

		// The till opens the shop's current cart, so the line this probe added is
		// cancelled with the API, exactly as the purchase probes cancel their
		// drafts: the next probe starts from an empty cart instead of this one.
		const cart = must(
			await api(page, '/api/v1/sales/draft', { method: 'POST' }),
			'read the POS draft'
		);
		await api(page, `/api/v1/sales/${cart.id}/cancel`, { method: 'POST' });

		check('X', 'no page errors', errors.length === 0, errors.join(' | '));
	} finally {
		await browser.close();
	}

	const failed = results.filter((result) => !result.ok);
	console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
	process.exit(failed.length === 0 ? 0 : 1);
})();
