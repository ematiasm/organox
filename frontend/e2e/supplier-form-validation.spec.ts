import { expect, test, type Page } from '@playwright/test';

function requiredEnv(name: string): string {
	const value = process.env[name];
	if (!value) {
		throw new Error(`Missing required environment variable: ${name}`);
	}
	return value;
}

async function login(page: Page, username: string, password: string): Promise<void> {
	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);
}

test('supplier form keeps client validation errors beside their fields', async ({ page }) => {
	await login(page, requiredEnv('E2E_USERNAME'), requiredEnv('E2E_PASSWORD'));
	const stamp = Date.now().toString(36);
	await page.goto('/suppliers?new=1');
	await expect(page.locator('#supplier-credit-limit')).toBeVisible();
	await page.locator('#supplier-name').fill(`Validation supplier ${stamp}`);
	await page.locator('#supplier-credit-limit').fill('abc');
	await page.getByRole('button', { name: 'Create supplier' }).click();

	const decimalError = page.getByText(/Enter digits only/);
	await expect(decimalError).toBeVisible();
	const creditPlacement = await page.evaluate(() => {
		const input = document.querySelector('#supplier-credit-limit') as HTMLElement;
		const error = [...document.querySelectorAll('p')].find((node) =>
			/Enter digits only/.test(node.textContent ?? '')
		);
		const payment = document.querySelector('#supplier-payment-term-days') as HTMLElement;
		return {
			inFieldGroup: error ? error.parentElement === input.parentElement : false,
			ariaInvalid: input.getAttribute('aria-invalid'),
			paymentAriaInvalid: payment.getAttribute('aria-invalid')
		};
	});
	expect(creditPlacement.inFieldGroup, 'decimal error sits in the credit limit field group').toBe(true);
	expect(creditPlacement.ariaInvalid, 'credit limit input marked invalid').toBe('true');
	expect(creditPlacement.paymentAriaInvalid, 'payment term input stays valid').toBeNull();

	await page.locator('#supplier-credit-limit').fill('100');
	await page.locator('#supplier-payment-term-days').fill('abc');
	await page.getByRole('button', { name: 'Create supplier' }).click();

	const termError = page.getByText(/Enter a whole number of days/);
	await expect(termError).toBeVisible();
	const termPlacement = await page.evaluate(() => {
		const input = document.querySelector('#supplier-payment-term-days') as HTMLElement;
		const error = [...document.querySelectorAll('p')].find((node) =>
			/Enter a whole number of days/.test(node.textContent ?? '')
		);
		const credit = document.querySelector('#supplier-credit-limit') as HTMLElement;
		return {
			inFieldGroup: error ? error.parentElement === input.parentElement : false,
			ariaInvalid: input.getAttribute('aria-invalid'),
			creditAriaInvalid: credit.getAttribute('aria-invalid')
		};
	});
	expect(termPlacement.inFieldGroup, 'payment term error sits in its field group').toBe(true);
	expect(termPlacement.ariaInvalid, 'payment term input marked invalid').toBe('true');
	expect(termPlacement.creditAriaInvalid, 'credit limit input stays valid').toBeNull();
});
