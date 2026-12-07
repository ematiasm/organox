/*
 * UI verification for the searchers a purchase draft mounts
 * (odd/tasks/shared-searchers.md, T4, S1/S5).
 *
 * S1: the supplier and the product of a purchase draft are searchers, not plain
 *     lists: typing narrows the options, picking one changes the draft, and a
 *     term nothing matches is answered with the no-results message instead of an
 *     empty panel.
 * S5: both searchers ask the server — the supplier registry by name, the
 *     group-aware catalog by name or SKU — so a supplier and a product created
 *     after the screen loaded (therefore outside the loader's prefetch) are
 *     found and pickable, and the picked product is the id the draft line is
 *     written with.
 *
 * Usage: node e2e/purchase-searchers.cjs (requires the server on :3000 and
 * E2E_EMAIL/E2E_PASSWORD)
 */
const { chromium } = require('playwright');
const { assertAlignedRow, assertNoHorizontalOverflow } = require('./lib/layout.cjs');

const BASE = process.env.E2E_BASE ?? 'http://localhost:3000';
const EMAIL = process.env.E2E_USERNAME;
const PASSWORD = process.env.E2E_PASSWORD;

if (!EMAIL || !PASSWORD) {
	console.error('missing E2E_USERNAME / E2E_PASSWORD');
	process.exit(2);
}

const stamp = Date.now().toString(36);
// Two suppliers share the stamp: the shared token narrows to both, the longer
// one narrows to a single record.
const SUPPLIER_ALPHA = `Searchers ${stamp} supplier Alpha`;
const SUPPLIER_ALPHA_DOC = `SA-${stamp}`;
const SUPPLIER_BETA = `Searchers ${stamp} supplier Beta`;
const PRODUCT = `Searchers product Oil ${stamp}`;
const SKU = `SPO-${stamp}`;
const OTHER_PRODUCT = `Searchers product Filter ${stamp}`;
const OTHER_SKU = `SPF-${stamp}`;
const QUANTITY = '2';
const UNIT_COST = '15.00';
/** A term neither the registry nor the catalog carries. */
const NO_MATCH = `zz no such ${stamp} record`;

/** The party panel and the product box, as the components render them. */
const SUPPLIER_PANEL = '[role=dialog][aria-label="Choose a supplier"]';
const SUPPLIER_OPTIONS = `${SUPPLIER_PANEL} [role=option]`;
const PRODUCT_OPTIONS = '[role=listbox][aria-label="Search products"] [role=option]';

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

/** A setup call that must succeed; a silent failure here surfaces as a puzzle. */
function must(call, what) {
	if (call.status < 200 || call.status >= 300) {
		throw new Error(`setup failed: ${what} -> ${call.status} ${JSON.stringify(call.body)}`);
	}
	return call.body;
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

/**
 * Type into a searcher and wait for the request that term asked for.
 *
 * The panel only renders the answer that still answers the term on screen, so a
 * check that reads the list before the request lands would read the previous
 * one. The empty-term page the panel loads when it opens carries no `search`
 * parameter and is not mistaken for an answer.
 */
async function search(page, box, term, urlFragment) {
	const answered = page.waitForResponse(
		(response) => response.url().includes(urlFragment) && response.url().includes('search='),
		{ timeout: 15000 }
	);
	await box.fill(term);
	const response = await answered;
	if (response.status() >= 400) {
		throw new Error(`search "${term}" answered ${response.status()}`);
	}
}

/** Wait until `selector` matches exactly `count` rows, then read their text. */
async function rowsWhen(page, selector, count) {
	await page.waitForFunction(
		([selector, count]) => document.querySelectorAll(selector).length === count,
		[selector, count],
		{ timeout: 15000 }
	);
	return page.locator(selector).allTextContents();
}

async function main() {
	const browser = await chromium.launch();
	const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
	const page = await context.newPage();

	await page.goto(`${BASE}/login`);
	await page.locator('#username').fill(EMAIL);
	await page.locator('#password').fill(PASSWORD);
	await page.locator('button[type=submit]').click();
	await page.waitForURL(/\/(products|operations)/, { timeout: 15000 });

	// --- Setup: two suppliers the searcher must tell apart -----------------
	const alphaId = must(
		await api(page, '/api/v1/suppliers', {
			method: 'POST',
			body: { name: SUPPLIER_ALPHA, tax_id: SUPPLIER_ALPHA_DOC }
		}),
		'create supplier alpha'
	).id;
	must(
		await api(page, '/api/v1/suppliers', { method: 'POST', body: { name: SUPPLIER_BETA } }),
		'create supplier beta'
	);

	// Only this script's own leftovers are cancelled: the screen opens the current
	// draft, so a stale one from an earlier run would be the wrong draft, but an
	// operator's unrelated draft is not this script's to touch.
	const previousSuppliers = await api(page, '/api/v1/suppliers?include_inactive=true&limit=200');
	for (const supplier of previousSuppliers.body?.items ?? []) {
		if (!supplier.name.startsWith('Searchers ')) continue;
		const stale = await api(page, `/api/v1/purchases?status=draft&supplier_id=${supplier.id}`);
		for (const purchase of stale.body?.items ?? []) {
			await api(page, `/api/v1/purchases/${purchase.id}/cancel`, { method: 'POST' });
		}
	}

	await page.goto(`${BASE}/operations/purchases`, { waitUntil: 'networkidle' });
	const draftId = must(
		await api(page, '/api/v1/purchases/draft', { method: 'POST' }),
		'open purchase draft'
	).id;

	// --- Setup: two products created after the loader already ran ---------
	//
	// Nothing the loader prefetched can carry them, so finding one is the
	// server-side search answering, which is the whole point of S5.
	const productId = must(
		await api(page, '/api/v1/products', {
			method: 'POST',
			body: { kind: 'product', name: PRODUCT, sku: SKU, price: '30.00' }
		}),
		'create product'
	).id;
	const otherId = must(
		await api(page, '/api/v1/products', {
			method: 'POST',
			body: { kind: 'product', name: OTHER_PRODUCT, sku: OTHER_SKU, price: '20.00' }
		}),
		'create the distractor product'
	).id;
	// A purchase is how an empty shelf gets refilled, so stock is shown on a row
	// and never gates it. The ledger entry is only what makes each product real.
	for (const id of [productId, otherId]) {
		must(
			await api(page, `/api/v1/products/${id}/movements`, {
				method: 'POST',
				body: {
					reason: 'purchase',
					quantity: '5',
					unit_cost: '10.00',
					note: `Searchers probe stock ${stamp}`
				}
			}),
			'stock up a product'
		);
	}

	const supplierTrigger = page.locator('#draft-supplier');
	const supplierBox = page.getByRole('searchbox', { name: 'Search suppliers' });
	const productBox = page.locator('#add-product');
	const qtyBox = page.locator('#add-qty');
	const costBox = page.locator('#add-cost');
	const subtotalBox = page.locator('#add-subtotal');
	const addItemButton = page.getByRole('button', { name: 'Add item' });
	const addRowControls = [
		{ name: 'product', locator: productBox },
		{ name: 'qty', locator: qtyBox },
		{ name: 'cost', locator: costBox },
		{ name: 'subtotal', locator: subtotalBox },
		{ name: 'addButton', locator: addItemButton }
	];

	// --- Layout invariants: the add-item row stays aligned in idle state ---
	await attempt('L1', 'add-item row controls align horizontally with search hint visible', async () => {
		const row = await assertAlignedRow(addRowControls);
		if (!row.ok) return row;
		return assertNoHorizontalOverflow(page);
	});

	// --- S1: the supplier field searches instead of listing ---------------
	await attempt('S1', 'typing a supplier name narrows the options', async () => {
		await supplierTrigger.click();
		await search(page, supplierBox, `Searchers ${stamp}`, '/api/v1/suppliers');
		const rows = await rowsWhen(page, SUPPLIER_OPTIONS, 2);
		const alpha = rows.filter((row) => row.includes(SUPPLIER_ALPHA)).length;
		const beta = rows.filter((row) => row.includes(SUPPLIER_BETA)).length;
		return {
			ok: alpha === 1 && beta === 1,
			detail: `alpha=${alpha} beta=${beta} rows=${JSON.stringify(rows)}`
		};
	});

	await attempt('S1', 'picking a supplier attaches it to the draft', async () => {
		await search(page, supplierBox, `${stamp} supplier Alpha`, '/api/v1/suppliers');
		const rows = await rowsWhen(page, SUPPLIER_OPTIONS, 1);
		const only = (rows[0] ?? '').includes(SUPPLIER_ALPHA);
		await page.locator(SUPPLIER_OPTIONS).first().click();
		await page.waitForFunction(
			(expected) => document.querySelector('#draft-supplier')?.textContent?.trim() === expected,
			SUPPLIER_ALPHA,
			{ timeout: 15000 }
		);
		const draft = await api(page, `/api/v1/purchases/${draftId}`);
		return {
			ok: only && draft.body?.supplier_id === alphaId,
			detail: `narrowed=${only} rows=${JSON.stringify(rows)} supplier_id=${draft.body?.supplier_id}`
		};
	});

	await attempt('S1', 'a supplier term with no match says so', async () => {
		await supplierTrigger.click();
		await search(page, supplierBox, NO_MATCH, '/api/v1/suppliers');
		await page.getByText(/No supplier matches/).waitFor({ timeout: 15000 });
		const rows = await page.locator(SUPPLIER_OPTIONS).count();
		await page.keyboard.press('Escape');
		return { ok: rows === 0, detail: `options=${rows}` };
	});

	// --- S1: the add form still refuses to guess a product ----------------
	await attempt('S1', 'a submit with no product picked still asks for one', async () => {
		await page.locator('#add-cost').fill(UNIT_COST);
		await page.getByRole('button', { name: 'Add item' }).click();
		await page.getByText('Select a product first.').waitFor({ timeout: 10000 });
		return { ok: true };
	});

	// --- S5: the product field reaches the server-side catalog ------------
	await attempt('S5', 'typing part of a product name shows a hit whose SKU matches', async () => {
		await search(page, productBox, `Oil ${stamp}`, '/api/v1/products/search');
		const rows = await rowsWhen(page, PRODUCT_OPTIONS, 1);
		const only = rows[0] ?? '';
		const alignment = await assertAlignedRow(addRowControls);
		return {
			ok: only.includes(PRODUCT) && only.includes(SKU) && !only.includes(OTHER_SKU) && alignment.ok,
			detail: alignment.ok ? JSON.stringify(rows) : alignment.detail
		};
	});

	await attempt('S5', 'the picked product, a quantity and a unit cost add a draft line', async () => {
		await page.locator(PRODUCT_OPTIONS).first().click();
		// The picked product stays named next to its SKU until the draft clears it.
		await page.getByText(SKU, { exact: true }).first().waitFor({ timeout: 10000 });
		const alignment = await assertAlignedRow(addRowControls);
		await qtyBox.fill(QUANTITY);
		await costBox.fill(UNIT_COST);
		const liveSubtotal = await subtotalBox.inputValue();
		const added = page.waitForResponse(
			(response) =>
				response.url().includes(`/purchases/${draftId}/items`) &&
				response.request().method() === 'POST',
			{ timeout: 20000 }
		);
		await addItemButton.click();
		const response = await added;
		// The line the table renders is the same flush that clears the picker, so
		// waiting for the row is what makes the two reads below consistent.
		await page
			.getByRole('cell', { name: PRODUCT, exact: true })
			.first()
			.waitFor({ timeout: 10000 });
		const draft = await api(page, `/api/v1/purchases/${draftId}`);
		const line = (draft.body?.items ?? []).find((item) => item.product_id === productId);
		const quantity = Number(line?.quantity);
		const unitCost = Number(line?.unit_cost);
		// The table never shows a SKU, so one still on screen is the picker holding
		// the product the successful add must clear.
		const held = await page.getByText(SKU, { exact: true }).count();
		const resetSubtotal = await subtotalBox.inputValue();
		return {
			ok:
				alignment.ok &&
				liveSubtotal === '30.00' &&
				resetSubtotal === '' &&
				response.status() < 300 &&
				quantity === Number(QUANTITY) &&
				unitCost === Number(UNIT_COST) &&
				held === 0,
			detail: `alignment=${alignment.detail || 'ok'} liveSubtotal=${liveSubtotal} resetSubtotal=${resetSubtotal} status=${response.status()} line=${JSON.stringify(line)} held=${held}`
		};
	});

	// --- Bidirectional subtotal <-> unit cost + keyboard-only entry --------
	await attempt(
		'KB1',
		'arrow keys + Enter pick the second product, subtotal back-calculates unit cost, and Enter submits',
		async () => {
			await search(page, productBox, stamp, '/api/v1/products/search');
			const rows = await rowsWhen(page, PRODUCT_OPTIONS, 2);
			const firstSelectedBefore = await page
				.locator(PRODUCT_OPTIONS)
				.nth(0)
				.getAttribute('aria-selected');
			await productBox.press('ArrowDown');
			const firstSelectedAfter = await page
				.locator(PRODUCT_OPTIONS)
				.nth(0)
				.getAttribute('aria-selected');
			const secondSelectedAfter = await page
				.locator(PRODUCT_OPTIONS)
				.nth(1)
				.getAttribute('aria-selected');
			const secondText = rows[1] ?? '';
			const expectedSecondName = secondText.includes(OTHER_PRODUCT) ? OTHER_PRODUCT : PRODUCT;
			const expectedQty = expectedSecondName === PRODUCT ? Number(QUANTITY) + 3 : 3;

			await productBox.press('Enter');
			const optionsAfterEnter = await page.locator(PRODUCT_OPTIONS).count();
			const focusedAfterPick = await page.evaluate(() => document.activeElement?.id ?? '');

			// Enter quantity = 3, Tab past unit cost to subtotal, type 100.00 -> unit cost 33.33.
			await page.keyboard.type('3');
			await page.keyboard.press('Tab');
			await page.keyboard.press('Tab');
			await page.keyboard.type('100.00');
			const derivedUnitCost = await costBox.inputValue();

			const added = page.waitForResponse(
				(response) =>
					response.url().includes(`/purchases/${draftId}/items`) &&
					response.request().method() === 'POST',
				{ timeout: 20000 }
			);
			await page.keyboard.press('Enter');
			const response = await added;
			await page.waitForFunction(
				() => {
					const el = document.querySelector('#add-subtotal');
					return el && el.value === '' && document.activeElement?.id === 'add-product';
				},
				null,
				{ timeout: 10000 }
			);
			const focusedAfterSubmit = await page.evaluate(() => document.activeElement?.id ?? '');
			const draft = await api(page, `/api/v1/purchases/${draftId}`);
			const savedLine = (draft.body?.items ?? []).find(
				(item) => item.product_name === expectedSecondName
			);

			return {
				ok:
					firstSelectedBefore === 'true' &&
					firstSelectedAfter === 'false' &&
					secondSelectedAfter === 'true' &&
					optionsAfterEnter === 0 &&
					focusedAfterPick === 'add-qty' &&
					derivedUnitCost === '33.33' &&
					response.status() < 300 &&
					Number(savedLine?.quantity) === expectedQty &&
					Number(savedLine?.unit_cost) === 33.33 &&
					focusedAfterSubmit === 'add-product',
				detail: `before=${firstSelectedBefore} after=(${firstSelectedAfter},${secondSelectedAfter}) opts=${optionsAfterEnter} focusPick=${focusedAfterPick} cost=${derivedUnitCost} status=${response.status()} focusSubmit=${focusedAfterSubmit} expectedQty=${expectedQty} line=${JSON.stringify(savedLine)}`
			};
		}
	);

	await attempt('S5', 'a product term with no match says so', async () => {
		await search(page, productBox, NO_MATCH, '/api/v1/products/search');
		await page.getByText(/No product matches/).waitFor({ timeout: 15000 });
		const rows = await page.locator(PRODUCT_OPTIONS).count();
		return { ok: rows === 0, detail: `options=${rows}` };
	});

	// The review of this feature caught the opposite rule: the first version reused
	// the till's stock gate, so the product that fills an empty shelf could not be
	// bought. Stock is information on a purchase row, never a reason to refuse it.
	await attempt('S5', 'a product with no stock stays pickable in a purchase', async () => {
		const bare = must(
			await api(page, '/api/v1/products', {
				method: 'POST',
				body: {
					kind: 'product',
					name: `Searchers product Bare ${stamp}`,
					sku: `SPB-${stamp}`,
					price: '5.00'
				}
			}),
			'create a product with no stock movement'
		);
		await search(page, productBox, `Bare ${stamp}`, '/api/v1/products/search');
		const rows = await rowsWhen(page, PRODUCT_OPTIONS, 1);
		const option = page.locator(PRODUCT_OPTIONS).first();
		const enabled = await option.isEnabled();
		const saysOutOfStock = (rows[0] ?? '').includes('out of stock');
		await option.click();
		await page.getByText(`SPB-${stamp}`, { exact: true }).first().waitFor({ timeout: 10000 });
		await page.locator('#add-qty').fill('1');
		await page.locator('#add-cost').fill('5.00');
		await page.getByRole('button', { name: 'Add item' }).click();
		await page
			.getByRole('cell', { name: `Searchers product Bare ${stamp}`, exact: true })
			.first()
			.waitFor({ timeout: 10000 });
		const draft = await api(page, `/api/v1/purchases/${draftId}`);
		const line = (draft.body?.items ?? []).find((item) => item.product_id === bare.id);
		return {
			ok: enabled && saysOutOfStock && Boolean(line),
			detail: `enabled=${enabled} badge=${saysOutOfStock} line=${JSON.stringify(line)}`
		};
	});

	// The screen opens the current draft, so this run's draft is not left for the
	// operator to trip over.
	await api(page, `/api/v1/purchases/${draftId}/cancel`, { method: 'POST' });

	await browser.close();

	const failed = results.filter((result) => !result.ok);
	console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
	process.exit(failed.length === 0 ? 0 : 1);
}

main().catch((error) => {
	console.error(error);
	process.exit(1);
});
