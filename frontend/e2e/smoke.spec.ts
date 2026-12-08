import { expect, test } from '@playwright/test';

function requiredEnv(name: string): string {
	const value = process.env[name];
	if (!value) {
		throw new Error(`Missing required environment variable: ${name}`);
	}
	return value;
}

test('redirects unauthenticated root to /login and signs in as the seeded owner', async ({
	page
}) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');

	const pageErrors: string[] = [];
	const consoleErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));

	await page.goto('/');
	await expect(page).toHaveURL(/\/login$/);

	// Track console errors only after the expected unauthenticated 401 redirect.
	page.on('console', (msg) => {
		if (msg.type() === 'error') {
			consoleErrors.push(`console.error: ${msg.text()}`);
		}
	});

	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();

	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);

	const meResponse = await page.request.get('/api/v1/auth/me');
	expect(meResponse.status()).toBe(200);
	const me = (await meResponse.json()) as { username?: string };
	expect(me.username).toBe(username);

	expect(pageErrors).toEqual([]);
	expect(consoleErrors).toEqual([]);
});
