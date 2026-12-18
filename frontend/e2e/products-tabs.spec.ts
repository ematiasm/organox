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
