import { randomUUID } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { expect, test, type APIResponse, type Page } from '@playwright/test';

function requiredEnv(name: string): string {
	const value = process.env[name];
	if (!value) {
		throw new Error(`Missing required environment variable: ${name}`);
	}
	return value;
}

function formatPayrollNumber(docNumber: number): string {
	return `PAY-${String(docNumber).padStart(6, '0')}`;
}

type WatchErrors = { pageErrors: string[]; consoleErrors: string[] };

function watchErrors(page: Page): WatchErrors {
	const pageErrors: string[] = [];
	const consoleErrors: string[] = [];
	page.on('pageerror', (err) => pageErrors.push(`pageerror: ${err.message}`));
	page.on('console', (msg) => {
		if (msg.type() === 'error') consoleErrors.push(`console.error: ${msg.text()}`);
	});
	return { pageErrors, consoleErrors };
}

async function login(page: Page, username: string, password: string): Promise<void> {
	await page.goto('/login');
	await page.locator('#username').fill(username);
	await page.locator('#password').fill(password);
	await page.locator('button[type="submit"]').click();
	await expect(page).toHaveURL(/\/(products|operations)(\/|$)/);
}

async function postJson<T>(
	page: Page,
	path: string,
	data: unknown,
	expectedStatus = 201
): Promise<T> {
	const response = await page.request.post(path, { data });
	expect(response.status(), `POST ${path}`).toBe(expectedStatus);
	return (await response.json()) as T;
}

type WalletSeed = { walletId: string; methodId: string };

async function seedWalletAndMethod(
	page: Page,
	stamp: string,
	opening = '500.00'
): Promise<WalletSeed> {
	const wallet = await postJson<{ id: string }>(
		page,
		'/api/v1/wallets',
		{ name: `E2E pdf wallet ${stamp}` },
		201
	);
	const method = await postJson<{ id: string }>(
		page,
		'/api/v1/payment-methods',
		{ name: `E2E pdf method ${stamp}`, wallet_id: wallet.id },
		201
	);
	await postJson<{ id: string }>(
		page,
		`/api/v1/wallets/${wallet.id}/movements`,
		{ kind: 'adjustment_in', amount: opening, note: `E2E pdf opening ${stamp}` },
		201
	);
	return { walletId: wallet.id, methodId: method.id };
}

type SeededUser = { id: string; handle: string; secret: string; displayName: string };

async function createUser(page: Page, stamp: string, label: string): Promise<SeededUser> {
	const handle = `e2e-pdf-${label.toLowerCase()}-${stamp}`;
	const displayName = `E2E PDF ${label} ${stamp}`;
	const secret = `E2ePdf${label}-${stamp}-Pass!`;
	const user = await postJson<{ id: string }>(
		page,
		'/api/v1/users',
		{ username: handle, display_name: displayName, password: secret, role: 'manager' },
		201
	);
	return { id: user.id, handle, secret, displayName };
}

type CreatedSettlementPayload = { id: string; doc_number: number };

type PayrollSettlementFixture = {
	settlementId: string;
	docNumber: string;
	pdfPath: string;
	manager: SeededUser;
};

async function seedPayrollSettlementFixture(
	page: Page,
	stamp: string
): Promise<PayrollSettlementFixture> {
	const wallet = await seedWalletAndMethod(page, stamp);
	const employee = await createUser(page, stamp, 'Employee');
	const manager = await createUser(page, stamp, 'Manager');

	const profile = await postJson<{ id: string }>(
		page,
		'/api/v1/payroll/profiles',
		{
			user_id: employee.id,
			pay_frequency: 'monthly',
			base_salary: '500.00',
			note: `E2E pdf profile memo ${stamp}`
		},
		201
	);
	const settlement = await postJson<CreatedSettlementPayload>(
		page,
		'/api/v1/payroll/settlements',
		{
			payroll_profile_id: profile.id,
			period_start: '2026-04-01',
			period_end: '2026-04-30',
			base_amount: '500.00',
			items: [
				{ kind: 'addition', label: 'Bonus', amount: '50.00' },
				{ kind: 'deduction', label: 'Tax', amount: '25.00' }
			],
			apply_advances: false,
			tenders: [
				{
					payment_method_id: wallet.methodId,
					amount: '200.00',
					reference_number: `REF-${stamp}`,
					note: `E2E pdf tender memo ${stamp}`
				}
			],
			note: `E2E pdf settlement memo ${stamp}`
		},
		201
	);
	const docNumber = formatPayrollNumber(settlement.doc_number);
	return {
		settlementId: settlement.id,
		docNumber,
		pdfPath: `/api/v1/payroll/settlements/${settlement.id}/pdf`,
		manager
	};
}

function headerValue(response: APIResponse, name: string): string {
	const headers = response.headers();
	const key = Object.keys(headers).find((candidate) => candidate.toLowerCase() === name);
	return key ? headers[key] ?? '' : '';
}

function expectPdfMagic(bytes: Buffer, label: string): void {
	expect(bytes.subarray(0, 5).toString('latin1'), label).toBe('%PDF-');
}

function expectPdfContract(
	response: APIResponse,
	disposition: 'inline' | 'attachment',
	filename: string
): void {
	expect(headerValue(response, 'content-type')).toBe('application/pdf');
	expect(headerValue(response, 'content-disposition')).toBe(
		`${disposition}; filename="${filename}"`
	);
	expect(headerValue(response, 'x-content-type-options')).toBe('nosniff');
	expect(headerValue(response, 'cache-control')).toBe('private, no-store');
}

test('payroll settlement PDF honors the HTTP contract and localization', async ({ page }) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');
	const stamp = randomUUID().slice(0, 8);
	const errors = watchErrors(page);

	await login(page, username, password);
	const { docNumber, pdfPath } = await seedPayrollSettlementFixture(page, stamp);

	// Default inline response with the full contract headers and PDF magic bytes.
	const inlineResponse = await page.request.get(pdfPath);
	expect(inlineResponse.status()).toBe(200);
	expectPdfContract(inlineResponse, 'inline', `${docNumber}.pdf`);
	const inlineBytes = await inlineResponse.body();
	expectPdfMagic(inlineBytes, 'inline payroll PDF');

	// Attachment disposition.
	const attachmentResponse = await page.request.get(`${pdfPath}?disposition=attachment`);
	expect(attachmentResponse.status()).toBe(200);
	expectPdfContract(attachmentResponse, 'attachment', `${docNumber}.pdf`);
	expectPdfMagic(await attachmentResponse.body(), 'attachment payroll PDF');

	// Localized Spanish response downloads as a different valid PDF.
	const spanishResponse = await page.request.get(`${pdfPath}?lang=es&disposition=attachment`);
	expect(spanishResponse.status()).toBe(200);
	expectPdfContract(spanishResponse, 'attachment', `${docNumber}.pdf`);
	const spanishBytes = await spanishResponse.body();
	expectPdfMagic(spanishBytes, 'Spanish payroll PDF');
	expect(Buffer.compare(spanishBytes, inlineBytes)).not.toBe(0);

	// Payroll settlements are A4-only: ticket80 returns a problem document, no PDF bytes.
	const ticketResponse = await page.request.get(`${pdfPath}?format=ticket80`);
	expect(ticketResponse.status()).toBe(400);
	expect(headerValue(ticketResponse, 'content-type')).toContain('application/problem+json');
	const ticketBytes = await ticketResponse.body();
	expect(ticketBytes.subarray(0, 5).toString('latin1')).not.toBe('%PDF-');
	const ticketProblem = JSON.parse(ticketBytes.toString('utf8')) as {
		status?: number;
		detail?: string;
	};
	expect(ticketProblem.status).toBe(400);
	expect(ticketProblem.detail).toContain('ticket80');

	expect(errors.pageErrors).toEqual([]);
	expect(errors.consoleErrors).toEqual([]);
});

test('managers receive 403 when requesting a payroll settlement PDF', async ({
	page,
	browser,
	baseURL
}) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');
	const stamp = randomUUID().slice(0, 8);
	const errors = watchErrors(page);

	await login(page, username, password);
	const { pdfPath, manager } = await seedPayrollSettlementFixture(page, stamp);

	const managerContext = await browser.newContext({
		baseURL,
		viewport: { width: 1440, height: 900 }
	});
	const managerPage = await managerContext.newPage();
	const managerErrors = watchErrors(managerPage);
	await login(managerPage, manager.handle, manager.secret);
	const forbiddenResponse = await managerPage.request.get(pdfPath);
	expect(forbiddenResponse.status()).toBe(403);
	expect(headerValue(forbiddenResponse, 'content-type')).toContain(
		'application/problem+json'
	);
	const forbiddenBytes = await forbiddenResponse.body();
	expect(forbiddenBytes.subarray(0, 5).toString('latin1')).not.toBe('%PDF-');
	expect(managerErrors.pageErrors).toEqual([]);
	expect(managerErrors.consoleErrors).toEqual([]);
	await managerContext.close();

	expect(errors.pageErrors).toEqual([]);
	expect(errors.consoleErrors).toEqual([]);
});

test('owner downloads the payroll settlement PDF from the settlement drawer', async ({
	page
}) => {
	const username = requiredEnv('E2E_USERNAME');
	const password = requiredEnv('E2E_PASSWORD');
	const stamp = randomUUID().slice(0, 8);
	const errors = watchErrors(page);

	await login(page, username, password);
	const { docNumber, pdfPath } = await seedPayrollSettlementFixture(page, stamp);

	await page.goto('/operations/payroll');
	await expect(page.getByRole('heading', { name: 'Payroll', level: 1 })).toBeVisible();
	const settlementRow = page
		.locator('tbody tr')
		.filter({ hasText: docNumber })
		.first();
	await expect(settlementRow).toBeVisible();
	await settlementRow
		.getByRole('button', { name: `Open settlement: ${docNumber}` })
		.click();

	const drawer = page.locator('[data-slot="payroll-settlement-detail-drawer"]');
	await expect(drawer).toBeVisible();
	await expect(drawer.getByTestId('payroll-settlement-doc-number')).toHaveText(docNumber);
	const printButton = drawer.getByRole('button', { name: 'Print', exact: true });
	const downloadButton = drawer.getByRole('button', { name: 'Download PDF', exact: true });
	await expect(printButton).toBeVisible();
	await expect(downloadButton).toBeVisible();
	await expect(drawer.getByRole('button', { name: 'Ticket 80 mm', exact: true })).toHaveCount(0);

	const downloadRequestPromise = page.waitForRequest(
		(request) => new URL(request.url()).pathname === pdfPath && request.method() === 'GET'
	);
	const downloadPromise = page.waitForEvent('download');
	await downloadButton.click();
	const downloadRequest = await downloadRequestPromise;
	const downloadUrl = new URL(downloadRequest.url());
	expect(downloadUrl.searchParams.get('format')).toBe('a4');
	expect(downloadUrl.searchParams.get('disposition')).toBe('attachment');
	expect(downloadUrl.searchParams.get('lang')).toBe('en');
	const download = await downloadPromise;
	expect(download.suggestedFilename()).toBe(`${docNumber}.pdf`);
	const downloadPath = await download.path();
	expect(downloadPath, 'Playwright downloadable file path').toBeTruthy();
	const downloadedBytes = await readFile(downloadPath as string);
	expectPdfMagic(downloadedBytes, 'drawer download payroll PDF');

	expect(errors.pageErrors).toEqual([]);
	expect(errors.consoleErrors).toEqual([]);
});
