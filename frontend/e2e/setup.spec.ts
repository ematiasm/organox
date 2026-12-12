import { expect, test } from '@playwright/test';

function requiredEnv(name: string): string {
	const value = process.env[name];
	if (!value) {
		throw new Error(`Missing required environment variable: ${name}`);
	}
	return value;
}

test('completes initial /setup with timezone combobox and default locale', async ({ page }) => {
	const username = requiredEnv('E2E_USERNAME');
	const displayName = process.env.E2E_DISPLAY_NAME ?? 'Store Owner';
	const password = requiredEnv('E2E_PASSWORD');

	const pageErrors: string[] = [];
	const consoleErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));

	// Fresh database redirects unauthenticated visitors to /setup.
	await page.goto('/login');
	await expect(page).toHaveURL(/\/setup$/);

	page.on('console', (msg) => {
		if (msg.type() === 'error') {
			consoleErrors.push(`console.error: ${msg.text()}`);
		}
	});

	await page.locator('#setup-username').fill(username);
	await page.locator('#setup-display-name').fill(displayName);
	await page.locator('#setup-password').fill(password);
	await page.locator('#setup-confirm-password').fill(password);

	// Use the single searchable timezone combobox.
	const tzTrigger = page.locator('#setup-timezone');
	await tzTrigger.click();
	const dialog = page.locator('[role="dialog"]');
	await expect(dialog).toBeVisible();
	await dialog.locator('input[type="search"]').fill('Buenos_Aires');
	await dialog.getByRole('option', { name: 'America/Argentina/Buenos_Aires', exact: true }).click();
	await expect(dialog).toBeHidden();
	await expect(tzTrigger).toContainText('America/Argentina/Buenos_Aires');

	await page.locator('#setup-locale').selectOption('es');
	// Card 1 submit creates the owner account and advances to card 2.
	await page.locator('button[type="submit"]').click();

	// Card 2 is configuration only: the account already exists at this point.
	await expect(page.locator('#business-field-trade_name')).toBeVisible();
	const midStatusRes = await page.request.get('/api/v1/setup/status');
	expect(midStatusRes.status()).toBe(200);
	const midStatus = (await midStatusRes.json()) as { needs_setup?: boolean };
	expect(midStatus.needs_setup).toBe(false);

	await page.locator('#business-field-trade_name').fill('E2E Store');
	await page.locator('button[type="submit"]').click(); // Save and continue

	await expect(page).toHaveURL(/\/products$/);

	// Verify persisted settings and closed setup status via API.
	const settingsRes = await page.request.get('/api/v1/settings');
	expect(settingsRes.status()).toBe(200);
	const settings = (await settingsRes.json()) as { timezone?: string; locale?: string };
	expect(settings.timezone).toBe('America/Argentina/Buenos_Aires');
	expect(settings.locale).toBe('es');

	const statusRes = await page.request.get('/api/v1/setup/status');
	expect(statusRes.status()).toBe(200);
	const status = (await statusRes.json()) as { needs_setup?: boolean };
	expect(status.needs_setup).toBe(false);

	// The business field typed on card 2 persisted atomically with the owner.
	const profileRes = await page.request.get('/api/v1/business-profile');
	expect(profileRes.status()).toBe(200);
	const profile = (await profileRes.json()) as { trade_name?: string };
	expect(profile.trade_name).toBe('E2E Store');

	// Reset defaults so subsequent specs/probes sharing this ephemeral DB see UTC/en.
	const resetRes = await page.request.patch('/api/v1/settings', {
		data: { timezone: 'UTC', locale: 'en' }
	});
	expect(resetRes.status()).toBe(200);

	expect(pageErrors).toEqual([]);
	expect(consoleErrors).toEqual([]);
});
