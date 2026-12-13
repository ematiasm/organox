import { expect, test } from '@playwright/test';

function requiredEnv(name: string): string {
	const value = process.env[name];
	if (!value) {
		throw new Error(`Missing required environment variable: ${name}`);
	}
	return value;
}

test('manages general settings and users tabs under /system', async ({ page }) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');

	const pageErrors: string[] = [];
	const consoleErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));
	page.on('console', (msg) => {
		if (msg.type() === 'error') {
			consoleErrors.push(`console.error: ${msg.text()}`);
		}
	});

	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);

	// Sidebar exposes Payments under Administration and System under System.
	const nav = page.locator('nav').first();
	await expect(nav.locator('a[href="/settings/payments"]')).toBeVisible();
	const systemLink = nav.locator('a[href="/system"]');
	await expect(systemLink).toBeVisible();
	await systemLink.click();
	await expect(page).toHaveURL(/\/system$/);

	// General tab: pick timezone via searchable combobox, change default locale, save, reload.
	const tzTrigger = page.locator('#system-timezone');
	await expect(tzTrigger).toBeVisible();
	await tzTrigger.click();
	const dialog = page.locator('[role="dialog"]');
	await expect(dialog).toBeVisible();
	await dialog.locator('input[type="search"]').fill('Buenos_Aires');
	await dialog.getByRole('option', { name: 'America/Argentina/Buenos_Aires', exact: true }).click();
	await expect(tzTrigger).toContainText('America/Argentina/Buenos_Aires');

	await page.locator('#system-locale').selectOption('es');
	await page.locator('#system-time-format').selectOption('h23');
	const savePatch = page.waitForResponse(
		(res) => res.url().endsWith('/api/v1/settings') && res.request().method() === 'PATCH'
	);
	// Scope to the General tab's form: every System tab mounts its own submit
	// button in the DOM, so a bare submit locator is ambiguous.
	await page
		.locator('form')
		.filter({ has: page.locator('#system-timezone') })
		.locator('button[type="submit"]')
		.click();
	expect((await savePatch).status()).toBe(200);

	await page.reload();
	await expect(page.locator('#system-timezone')).toContainText('America/Argentina/Buenos_Aires');
	await expect(page.locator('#system-locale')).toHaveValue('es');
	await expect(page.locator('#system-time-format')).toHaveValue('h23');

	// Switch to Users tab and verify URL and seeded owner row.
	await page.getByRole('tab', { name: /Users|Usuarios/i }).click();
	await expect(page).toHaveURL(/\/system\?tab=users$/);
	await expect(page.getByRole('cell', { name: `@${username}`, exact: true })).toBeVisible();
	await expect(page.getByRole('button', { name: /New user|Usuario nuevo/i })).toBeVisible();

	// Restore defaults so sibling probes stay isolated.
	const resetRes = await page.request.patch('/api/v1/settings', {
		data: { timezone: 'UTC', locale: 'en', time_format: 'auto' }
	});
	expect(resetRes.status()).toBe(200);
	await page.evaluate(() => localStorage.removeItem('organox-locale'));

	expect(pageErrors).toEqual([]);
	expect(consoleErrors).toEqual([]);
});

test('uploads and removes the business logo from the Business tab', async ({ page }) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');

	const pageErrors: string[] = [];
	const consoleErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));
	page.on('console', (msg) => {
		if (msg.type() === 'error') {
			consoleErrors.push(`console.error: ${msg.text()}`);
		}
	});

	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);

	await page.goto('/system?tab=business');
	await expect(page.getByRole('heading', { name: /Business logo|Logo del negocio/i })).toBeVisible();

	// A 1×1 PNG goes through the real downscale + multipart upload path.
	const png = Buffer.from(
		'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8Xw8AAwMCAO+ip1sAAAAASUVORK5CYII=',
		'base64'
	);
	const upload = page.waitForResponse(
		(res) =>
			res.url().includes('/api/v1/business-profile/logo') && res.request().method() === 'PUT'
	);
	await page.locator('input[type="file"]').setInputFiles({
		name: 'logo.png',
		mimeType: 'image/png',
		buffer: png
	});
	expect((await upload).status()).toBe(204);

	// Preview in the tab and the same image in the shell rail head.
	await expect(page.getByRole('img', { name: /Business logo|Logo del negocio/i })).toBeVisible();
	await expect(page.locator('aside .logo-img')).toBeVisible();

	const removal = page.waitForResponse(
		(res) =>
			res.url().includes('/api/v1/business-profile/logo') && res.request().method() === 'DELETE'
	);
	await page.getByRole('button', { name: /Remove logo|Quitar logo/i }).click();
	expect((await removal).status()).toBe(204);

	// After removal the shell falls back to the organox logo mark again.
	await expect(page.locator('aside .logo-img')).toHaveCount(0);
	await expect(page.locator('aside .logo-mark')).toBeVisible();

	expect(pageErrors).toEqual([]);
	expect(consoleErrors).toEqual([]);
});
