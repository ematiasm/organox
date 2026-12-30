import type { Page } from '@playwright/test';

export type OpenDraft = { id: string; reused: boolean };

/**
 * Open a fresh empty purchase draft.
 *
 * The API keeps at most one open draft per operator, so a suite sharing one
 * database reuses an earlier spec's draft unless it is cancelled first.
 */
export async function openFreshPurchaseDraft(page: Page): Promise<OpenDraft> {
	let response = await page.request.post('/api/v1/purchases/draft');
	if (response.status() === 200) {
		const existing = (await response.json()) as OpenDraft;
		await cancelPurchaseDraft(page, existing.id);
		response = await page.request.post('/api/v1/purchases/draft');
	}
	if (response.status() !== 201) {
		throw new Error(
			`POST /api/v1/purchases/draft failed: ${response.status()} ${await response.text()}`
		);
	}
	return (await response.json()) as OpenDraft;
}

/** Cancel a draft this spec opened so the next spec starts clean. */
export async function cancelPurchaseDraft(page: Page, id: string): Promise<void> {
	const response = await page.request.post(`/api/v1/purchases/${id}/cancel`);
	if (!response.ok() && response.status() !== 404) {
		throw new Error(
			`POST /api/v1/purchases/${id}/cancel failed: ${response.status()} ${await response.text()}`
		);
	}
}
