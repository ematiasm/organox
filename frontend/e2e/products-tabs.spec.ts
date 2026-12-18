import { expect, test, type Locator } from '@playwright/test';

function requiredEnv(name: string): string {
	const value = process.env[name];
	if (!value) {
		throw new Error(`Missing required environment variable: ${name}`);
	}
	return value;
}

/** The rendered background: what the user reads as "the color of the button". */
async function background(locator: Locator): Promise<string> {
	return locator.evaluate((el) => getComputedStyle(el).backgroundColor);
}

test('switches between the products, groups and categories panels under /products', async ({
	page
}) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');

	const pageErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));

	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);

	// The page posts three panels behind one tab list.
	await page.goto('/products');
	const productsTab = page.getByRole('tab', { name: 'Products' });
	const groupsTab = page.getByRole('tab', { name: 'Groups' });
	const categoriesTab = page.getByRole('tab', { name: 'Categories' });
	await expect(productsTab).toBeVisible();
	await expect(groupsTab).toBeVisible();
	await expect(categoriesTab).toBeVisible();

	// The catalog is the default panel and the only one carrying the filters.
	await expect(page.locator('#filter-category')).toBeVisible();

	// Creating a product belongs to the panel itself, not to the page header.
		const productsPanel = page.getByRole('tabpanel', { name: 'Products' });
	const newProduct = productsPanel.getByRole('button', { name: 'New product' });
	await expect(newProduct).toBeVisible();
	await newProduct.click();
	await expect(page).toHaveURL(/new=1/);
	await page.goto('/products');

	// Groups: the panel replaces the catalog, and the URL names the tab.
	await groupsTab.click();
	await expect(page).toHaveURL(/\/products\?.*tab=groups/);
	await expect(page.getByRole('heading', { name: 'Product groups', level: 2 })).toBeVisible();
	await expect(page.locator('#filter-category')).toBeHidden();
	const newGroup = page
		.getByRole('tabpanel', { name: 'Groups' })
		.getByRole('button', { name: 'New group' });
	await expect(newGroup).toBeVisible();

	// Categories: same contract, its own panel.
	await categoriesTab.click();
	await expect(page).toHaveURL(/\/products\?.*tab=categories/);
	await expect(page.getByRole('heading', { name: 'Categories', level: 2 })).toBeVisible();
	await expect(page.locator('#filter-category')).toBeHidden();
	const newCategory = page
		.getByRole('tabpanel', { name: 'Categories' })
		.getByRole('button', { name: 'New category' });
	await expect(newCategory).toBeVisible();

	// The URL is the source of truth, so a reload stays on the chosen panel.
	await page.reload();
	await expect(page.getByRole('heading', { name: 'Categories', level: 2 })).toBeVisible();

	// Back returns to the previous tab instead of leaving the page.
	await page.goBack();
	await expect(page).toHaveURL(/tab=groups/);
	await expect(page.getByRole('heading', { name: 'Product groups', level: 2 })).toBeVisible();

	// A shared link opens the panel it names.
	await page.goto('/products?tab=groups');
	await expect(page.getByRole('heading', { name: 'Product groups', level: 2 })).toBeVisible();

	// An unknown tab falls back to the catalog, never to a blank panel.
	await page.goto('/products?tab=nope');
	await expect(page.locator('#filter-category')).toBeVisible();

	// Catalog filters survive a trip to another panel and back.
	await page.goto('/products?search=zzz');
	await expect(page.locator('input[type="search"]')).toHaveValue('zzz');
	await groupsTab.click();
	await expect(page).toHaveURL(/tab=groups/);
	await productsTab.click();
	await expect(page.locator('input[type="search"]')).toHaveValue('zzz');

	expect(pageErrors).toEqual([]);
});

test('opens the group drawer from the row and from the edit button on the groups panel', async ({
	page
}) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');

	const pageErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));

	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);

	// The groups panel follows the general design of the catalog: a side drawer
	// edits the row, like products, suppliers and customers; the centered dialog
	// is gone.
	await page.goto('/products?tab=groups');
	const name = `E2E group drawer ${Date.now()}`;
	const sheet = page.locator('[data-slot="sheet-content"]');
	await expect(page.locator('[data-slot="dialog-content"]')).toHaveCount(0);

	// Creating from the panel header lands on the same side drawer.
	await page.getByRole('button', { name: 'New group' }).click();
	await expect(sheet).toBeVisible();
	await sheet.locator('#group-name').fill(name);
	await sheet.locator('button[type=submit]').click();
	await expect(sheet).toBeHidden();
	await expect(page).not.toHaveURL(/new=1/);

	// A click on the row's own line opens that group in the drawer.
	const row = page.getByRole('row', { name: new RegExp(name) });
	await expect(row).toBeVisible();
	await row.getByRole('cell').nth(1).click();
	await expect(page).toHaveURL(/[?&]group=/);
	await expect(sheet).toBeVisible();
	await expect(sheet.locator('#group-name')).toHaveValue(name);

	// Back closes the drawer instead of leaving the panel.
	await page.goBack();
	await expect(sheet).toBeHidden();
	await expect(page).toHaveURL(/tab=groups/);
	await expect(page.getByRole('heading', { name: 'Product groups', level: 2 })).toBeVisible();

	// The actions column keeps opening the same surface.
	await row.getByRole('button', { name: 'Edit', exact: true }).click();
	await expect(sheet).toBeVisible();
	await expect(sheet.locator('#group-name')).toHaveValue(name);

	expect(pageErrors).toEqual([]);
});

test('opens the category drawer from the row and from the edit button on the categories panel', async ({
	page
}) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');

	const pageErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));

	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);

	// The categories panel follows the general design of the catalog: a side drawer
	// edits the row, like products, suppliers and customers; the centered dialog
	// is gone.
	await page.goto('/products?tab=categories');
	const name = `E2E category drawer ${Date.now()}`;
	const sheet = page.locator('[data-slot="sheet-content"]');
	await expect(page.locator('[data-slot="dialog-content"]')).toHaveCount(0);

	// Creating from the panel header lands on the same side drawer.
	await page.getByRole('button', { name: 'New category' }).click();
	await expect(sheet).toBeVisible();
	await sheet.locator('#category-name').fill(name);
	await sheet.locator('button[type=submit]').click();
	await expect(sheet).toBeHidden();
	await expect(page).not.toHaveURL(/new=1/);

	// A click on the row's own line opens that category in the drawer.
	const row = page.getByRole('row', { name: new RegExp(name) });
	await expect(row).toBeVisible();
	await row.getByRole('cell').nth(1).click();
	await expect(page).toHaveURL(/[?&]category_drawer=/);
	const categoryId = new URL(page.url()).searchParams.get('category_drawer') ?? '';
	expect(categoryId).not.toBe('');
	await expect(sheet).toBeVisible();
	await expect(sheet.locator('#category-name')).toHaveValue(name);

	// Back closes the drawer instead of leaving the panel.
	await page.goBack();
	await expect(sheet).toBeHidden();
	await expect(page).toHaveURL(/tab=categories/);
	await expect(page.getByRole('heading', { name: 'Categories', level: 2 })).toBeVisible();

	// `category_id` filters the catalog and `category_drawer` opens the drawer:
	// a filtered catalog URL must neither open the drawer nor seed a create form.
	await page.goto(`/products?category_id=${encodeURIComponent(categoryId)}`);
	await page.getByRole('tab', { name: 'Categories' }).click();
	await expect(sheet).toHaveCount(0);
	expect(new URL(page.url()).searchParams.get('category_id')).toBe(categoryId);
	expect(new URL(page.url()).searchParams.has('category_drawer')).toBe(false);
	await page.getByRole('button', { name: 'New category' }).click();
	await expect(sheet).toBeVisible();
	await expect(sheet.locator('#category-name')).toHaveValue('');
	await sheet.getByRole('button', { name: 'Cancel' }).click();
	await expect(sheet).toBeHidden();

	// The actions column keeps opening the same surface.
	await row.getByRole('button', { name: 'Edit', exact: true }).click();
	await expect(sheet).toBeVisible();
	await expect(sheet.locator('#category-name')).toHaveValue(name);

	expect(pageErrors).toEqual([]);
});

test('opens the unit drawer from the row and from the edit button on the units panel', async ({
	page
}) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');

	const pageErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));

	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);

	// The units panel follows the general design of the catalog and the other
	// panels: a side drawer edits the row; the centered dialog is gone.
	await page.goto('/products?tab=units');
	const stamp = Date.now().toString(36).toUpperCase();
	const code = `U${stamp}`;
	const name = `E2E unit drawer ${stamp}`;
	const sheet = page.locator('[data-slot="sheet-content"]');
	await expect(page.locator('[data-slot="dialog-content"]')).toHaveCount(0);

	// Creating from the panel header lands on the same side drawer.
	await page.getByRole('button', { name: 'New unit' }).click();
	await expect(sheet).toBeVisible();
	await sheet.locator('#unit-code').fill(code);
	await sheet.locator('#unit-name').fill(name);
	await sheet.locator('button[type=submit]').click();
	await expect(sheet).toBeHidden();
	await expect(page).not.toHaveURL(/new=1/);

	// A click on the row's own line opens that unit in the drawer.
	const row = page.getByRole('row', { name: new RegExp(name) });
	await expect(row).toBeVisible();
	await row.getByRole('cell').nth(1).click();
	await expect(page).toHaveURL(/[?&]unit=/);
	await expect(sheet).toBeVisible();
	await expect(sheet.locator('#unit-name')).toHaveValue(name);

	// Back closes the drawer instead of leaving the panel.
	await page.goBack();
	await expect(sheet).toBeHidden();
	await expect(page).toHaveURL(/tab=units/);
	await expect(page.getByRole('heading', { name: 'Units of measure', level: 2 })).toBeVisible();

	// The actions column keeps opening the same surface.
	await row.getByRole('button', { name: 'Edit', exact: true }).click();
	await expect(sheet).toBeVisible();
	await expect(sheet.locator('#unit-name')).toHaveValue(name);

	expect(pageErrors).toEqual([]);
});

test('renders the units panel while the units list request is still pending', async ({ page }) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');

	const pageErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));

	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);

	// Hold the units list request so the test can observe what the page renders
	// while it is still in flight.
	let releaseUnits = () => {};
	const unitsGate = new Promise<void>((resolve) => {
		releaseUnits = resolve;
	});
	let unitsHeld = false;
	const unitsPattern = '**/api/v1/product-units**';
	await page.route(unitsPattern, async (route) => {
		if (!new URL(route.request().url()).pathname.endsWith('/product-units')) {
			await route.continue();
			return;
		}
		unitsHeld = true;
		await unitsGate;
		await route.continue().catch(() => {});
	});

	try {
		await page.goto('/products?tab=units');
		await expect.poll(() => unitsHeld).toBe(true);

		// The panel must render even though the units list has not answered yet.
		await expect(page.getByRole('heading', { name: 'Units of measure', level: 2 })).toBeVisible();
		await expect(page.getByRole('button', { name: 'New unit' })).toBeVisible();

		releaseUnits();
		await expect(page.getByRole('row', { name: /\bkg\b/ })).toBeVisible();
	} finally {
		releaseUnits();
		await page.unroute(unitsPattern);
	}

	expect(pageErrors).toEqual([]);
});

test('ignores a stale units list response that lands after a newer one', async ({ page }) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');

	const pageErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));

	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);

	const stamp = Date.now().toString(36).toUpperCase();
	const code = `R${stamp}`;
	const name = `E2E unit race ${stamp}`;
	const sheet = page.locator('[data-slot="sheet-content"]');

	let releaseFirstList = () => {};
	const firstListGate = new Promise<void>((resolve) => {
		releaseFirstList = resolve;
	});
	let firstListHeld = false;
	let firstListSnapshotTaken = false;
	let staleListDelivered = false;
	let listRequestCount = 0;
	const unitsListPattern = '**/api/v1/product-units**';
	await page.route(unitsListPattern, async (route) => {
		const request = route.request();
		if (
			request.method() !== 'GET' ||
			!new URL(request.url()).pathname.endsWith('/product-units')
		) {
			await route.continue();
			return;
		}
		listRequestCount += 1;
		if (listRequestCount > 1) {
			await route.continue();
			return;
		}
		firstListHeld = true;
		// Snapshot the list BEFORE the new unit exists, then hold its delivery so
		// the browser receives it after the refresh triggered by the create.
		const response = await route.fetch();
		firstListSnapshotTaken = true;
		await firstListGate;
		await route.fulfill({ response }).catch(() => {});
		staleListDelivered = true;
	});

	try {
		await page.goto('/products?tab=units');
		await expect.poll(() => firstListHeld).toBe(true);
		await expect.poll(() => firstListSnapshotTaken).toBe(true);

		// The panel stays interactive while its first list request is pending.
		await page.getByRole('button', { name: 'New unit' }).click();
		await expect(sheet).toBeVisible();
		await sheet.locator('#unit-code').fill(code);
		await sheet.locator('#unit-name').fill(name);
		await sheet.locator('button[type=submit]').click();
		await expect(sheet).toBeHidden();

		// The refresh answers with the newly created row.
		const row = page.getByRole('row', { name: new RegExp(name) });
		await expect(row).toBeVisible();

		// The older response finally lands; it must not replace the newer list.
		releaseFirstList();
		await expect.poll(() => staleListDelivered).toBe(true);
		await page.waitForTimeout(250);
		await expect(row).toBeVisible();
		await expect(page.getByText('Could not load the units.')).toHaveCount(0);
	} finally {
		releaseFirstList();
		await page.unroute(unitsListPattern);
	}

	expect(pageErrors).toEqual([]);
});

test('opens a unit row without its detail endpoint and tolerates a failing detail on a cold link', async ({
	page
}) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');

	const pageErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));

	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);

	const unitsResponse = await page.request.get('/api/v1/product-units');
	expect(unitsResponse.ok()).toBe(true);
	const units = (await unitsResponse.json()) as { id: string; code: string }[];
	const kg = units.find((unit) => unit.code === 'kg');
	expect(kg).toBeTruthy();
	const unitId = kg?.id ?? '';
	const sheet = page.locator('[data-slot="sheet-content"]');
	const detailPattern = '**/api/v1/product-units/**';

	// A shared link to a unit whose detail endpoint fails still renders the
	// panel: the drawer stays closed instead of taking the route down with a 500.
	let detailFailed = false;
	await page.route(detailPattern, async (route) => {
		const request = route.request();
		const pathname = new URL(request.url()).pathname;
		if (request.method() === 'GET' && pathname.startsWith('/api/v1/product-units/')) {
			detailFailed = true;
			await route
				.fulfill({
					status: 500,
					contentType: 'application/json',
					body: JSON.stringify({ status: 500, title: 'Internal Server Error' })
				})
				.catch(() => {});
			return;
		}
		await route.continue();
	});

	try {
		await page.goto(`/products?tab=units&unit=${encodeURIComponent(unitId)}`);
		await expect(page.getByRole('heading', { name: 'Units of measure', level: 2 })).toBeVisible();
		await expect.poll(() => detailFailed).toBe(true);
		await page.waitForTimeout(150);
		await expect(page.getByRole('heading', { name: '500' })).toHaveCount(0);
		await expect(sheet).toBeHidden();
	} finally {
		await page.unroute(detailPattern);
	}

	// A row click passes the list object straight to the drawer; no detail
	// request is made, so a held detail endpoint cannot block it.
	let releaseDetail = () => {};
	const detailGate = new Promise<void>((resolve) => {
		releaseDetail = resolve;
	});
	let detailRequests = 0;
	await page.route(detailPattern, async (route) => {
		const request = route.request();
		const pathname = new URL(request.url()).pathname;
		if (request.method() === 'GET' && pathname.startsWith('/api/v1/product-units/')) {
			detailRequests += 1;
			await detailGate;
			await route.continue().catch(() => {});
			return;
		}
		await route.continue();
	});

	try {
		await page.goto('/products?tab=units');
		const row = page.getByRole('row', { name: /\bkg\b/ });
		await expect(row).toBeVisible();
		await row.getByRole('cell').nth(1).click();
		await expect(page).toHaveURL(/[?&]unit=/);
		await expect(sheet).toBeVisible();
		await expect(sheet.locator('#unit-name')).toHaveValue('kg');
		expect(detailRequests).toBe(0);
	} finally {
		releaseDetail();
		await page.unroute(detailPattern);
	}

	expect(pageErrors).toEqual([]);
});

test('keeps the selected unit when a stale detail failure lands while navigation is pending', async ({
	page
}) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');

	const pageErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));

	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);

	const response = await page.request.get('/api/v1/product-units');
	expect(response.ok()).toBe(true);
	const units = (await response.json()) as { id: string; code: string; name: string }[];
	const a = units.find((unit) => unit.code === 'kg');
	const b = units.find((unit) => unit.code === 'g');
	expect(a && b).toBeTruthy();
	const unitA = a!;
	const unitB = b!;
	const sheet = page.locator('[data-slot="sheet-content"]');
	const detailPattern = '**/api/v1/product-units/**';
	const categoriesPattern = '**/api/v1/categories*';

	// A cold link resolves A through its detail endpoint.
	await page.goto(`/products?tab=units&unit=${encodeURIComponent(unitA.id)}`);
	await expect(sheet).toBeVisible();
	await expect(sheet.locator('#unit-name')).toHaveValue(unitA.name);

	let releaseStaleA = () => {};
	const staleAGate = new Promise<void>((resolve) => (releaseStaleA = resolve));
	let releaseCategories = () => {};
	const categoriesGate = new Promise<void>((resolve) => (releaseCategories = resolve));
	let categoriesHeld = false;
	let detailRequestsB = 0;
	await page.route(detailPattern, async (route) => {
		const request = route.request();
		const path = new URL(request.url()).pathname;
		if (request.method() === 'GET' && path === `/api/v1/product-units/${unitA.id}`) {
			await staleAGate;
			await route
				.fulfill({
					status: 500,
					contentType: 'application/json',
					body: JSON.stringify({ status: 500, title: 'Internal Server Error' })
				})
				.catch(() => {});
			return;
		}
		if (request.method() === 'GET' && path === `/api/v1/product-units/${unitB.id}`) {
			detailRequestsB += 1;
		}
		await route.continue();
	});
	await page.route(categoriesPattern, async (route) => {
		const request = route.request();
		if (request.method() === 'GET' && new URL(request.url()).pathname === '/api/v1/categories') {
			categoriesHeld = true;
			await categoriesGate;
			await route.continue().catch(() => {});
			return;
		}
		await route.continue();
	});

	try {
		const rowB = page.getByRole('row').filter({
			has: page.getByRole('button', { name: unitB.name, exact: true })
		});
		// The open sheet's overlay blocks pointer clicks; dispatch the row handler directly.
		await rowB.getByRole('cell').nth(1).dispatchEvent('click');
		await expect.poll(() => categoriesHeld).toBe(true);
		releaseStaleA();
		await page.waitForTimeout(200);
		await expect(sheet).toBeVisible();
		await expect(sheet.locator('#unit-name')).toHaveValue(unitA.name);
		releaseCategories();
		await expect(page).toHaveURL(new RegExp(`[?&]unit=${unitB.id}`));
		await expect(sheet).toBeVisible();
		await expect(sheet.locator('#unit-name')).toHaveValue(unitB.name);
		expect(detailRequestsB).toBe(0);
	} finally {
		releaseStaleA();
		releaseCategories();
		await page.unroute(detailPattern);
		await page.unroute(categoriesPattern);
	}

	expect(pageErrors).toEqual([]);
});

test('paints the products, groups and categories create buttons in one color', async ({ page }) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');

	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);

	await page.goto('/products');
	const newProduct = page.getByRole('button', { name: 'New product' });
	await expect(newProduct).toBeVisible();
	const productsColor = await background(newProduct);

	await page.getByRole('tab', { name: 'Groups' }).click();
	const newGroup = page.getByRole('button', { name: 'New group' });
	await expect(newGroup).toBeVisible();
	expect(await background(newGroup)).toBe(productsColor);

	await page.getByRole('tab', { name: 'Categories' }).click();
	const newCategory = page.getByRole('button', { name: 'New category' });
	await expect(newCategory).toBeVisible();
	expect(await background(newCategory)).toBe(productsColor);
});
