/**
 * Client-side helpers for fetching, downloading, and directly printing
 * server-generated PDF documents.
 *
 * Every PDF endpoint shares the same query contract (`format`, `disposition`,
 * `lang`) and session-cookie auth (`credentials: 'same-origin'`). Keeping the
 * fetch, error handling, Blob download, and hidden-iframe print lifecycle in
 * one module avoids duplicating browser cleanup and auth-redirect rules across
 * every document drawer.
 */

import {
	ApiError,
	type AppLocale,
	type PdfDisposition,
	type PdfFormat,
	type Problem
} from './api/client.ts';

export type PdfRequestOptions = {
	format?: PdfFormat;
	disposition?: PdfDisposition;
	lang?: AppLocale;
	/** Skip automatic redirect to /login on 401 (used in tests or special flows). */
	skipAuthRedirect?: boolean;
};

export type PdfDownloadOptions = Omit<PdfRequestOptions, 'disposition'> & {
	/** Fallback filename when the response omits `Content-Disposition`. */
	fallbackFilename?: string;
};

export type PdfPrintOptions = Omit<PdfRequestOptions, 'disposition'> & {
	/** Fallback cleanup timeout in ms if the browser never fires `afterprint`. */
	cleanupTimeoutMs?: number;
};

export type PdfBlobResult = {
	blob: Blob;
	filename: string | null;
};

export type PdfAnchorElement = {
	href: string;
	download: string;
	rel?: string;
	style: { display: string };
	click: () => void;
	remove: () => void;
};

export type PdfPrintWindow = {
	focus: () => void;
	print: () => void;
	addEventListener?: (type: string, listener: () => void, options?: { once?: boolean }) => void;
	removeEventListener?: (type: string, listener: () => void) => void;
};

export type PdfIframeElement = {
	src: string;
	title: string;
	style: {
		position: string;
		right: string;
		bottom: string;
		width: string;
		height: string;
		border: string;
		visibility: string;
	};
	onload: (() => void) | null;
	onerror: (() => void) | null;
	contentWindow: PdfPrintWindow | null;
	remove: () => void;
};

export type PdfEnvironment = {
	fetch: typeof globalThis.fetch;
	createObjectURL: (blob: Blob) => string;
	revokeObjectURL: (url: string) => void;
	createAnchor: () => PdfAnchorElement;
	appendElement: (element: PdfAnchorElement | PdfIframeElement) => void;
	createIframe: () => PdfIframeElement;
	redirectToLogin: () => void;
	addWindowListener: (type: string, listener: () => void) => void;
	removeWindowListener: (type: string, listener: () => void) => void;
	setTimer: (callback: () => void, ms: number) => ReturnType<typeof setTimeout>;
	clearTimer: (timer: ReturnType<typeof setTimeout>) => void;
};

const DEFAULT_PRINT_CLEANUP_MS = 60_000;
const DOWNLOAD_REVOKE_DELAY_MS = 1_000;

function defaultEnvironment(): PdfEnvironment {
	return {
		fetch: (...args) => globalThis.fetch(...args),
		createObjectURL: (blob) => URL.createObjectURL(blob),
		revokeObjectURL: (url) => URL.revokeObjectURL(url),
		createAnchor: () => document.createElement('a'),
		appendElement: (element) => {
			document.body.appendChild(element as unknown as Node);
		},
		createIframe: () => document.createElement('iframe') as unknown as PdfIframeElement,
		redirectToLogin: () => {
			if (typeof window !== 'undefined') {
				window.location.replace('/login');
			}
		},
		addWindowListener: (type, listener) => {
			if (typeof window !== 'undefined') {
				window.addEventListener(type, listener);
			}
		},
		removeWindowListener: (type, listener) => {
			if (typeof window !== 'undefined') {
				window.removeEventListener(type, listener);
			}
		},
		setTimer: (callback, ms) => setTimeout(callback, ms),
		clearTimer: (timer) => clearTimeout(timer)
	};
}

function resolveEnvironment(overrides?: Partial<PdfEnvironment>): PdfEnvironment {
	if (!overrides) return defaultEnvironment();
	return { ...defaultEnvironment(), ...overrides };
}

/** Commercial documents that expose an A4-only PDF endpoint. */
export type CommercialDocumentKind =
	| 'purchase'
	| 'purchase_order'
	| 'credit_note'
	| 'purchase_return';

const COMMERCIAL_PDF_BASE: Record<CommercialDocumentKind, string> = {
	purchase: '/api/v1/purchases',
	purchase_order: '/api/v1/purchase-orders',
	credit_note: '/api/v1/credit-notes',
	purchase_return: '/api/v1/purchase-returns'
};

/** Build the API path for a sale's PDF endpoint. */
export function salePdfPath(saleId: string): string {
	return `/api/v1/sales/${encodeURIComponent(saleId)}/pdf`;
}

/** Build the A4 PDF API path for a commercial document. */
export function commercialPdfPath(kind: CommercialDocumentKind, id: string): string {
	return `${COMMERCIAL_PDF_BASE[kind]}/${encodeURIComponent(id)}/pdf`;
}

/** Build the A4 PDF API path for an operational payment. */
export function paymentPdfPath(paymentId: string): string {
	return `/api/v1/payments/${encodeURIComponent(paymentId)}/pdf`;
}

/** Build the A4/ticket80 PDF API path for a customer receipt. */
export function customerReceiptPdfPath(customerId: string, receiptId: string): string {
	return `/api/v1/customers/${encodeURIComponent(customerId)}/receipts/${encodeURIComponent(receiptId)}/pdf`;
}

/** Build the A4/ticket80 PDF API path for a customer debit note. */
export function customerDebitNotePdfPath(customerId: string, debitNoteId: string): string {
	return `/api/v1/customers/${encodeURIComponent(customerId)}/debit-notes/${encodeURIComponent(debitNoteId)}/pdf`;
}

/** Build the A4/ticket80 PDF API path for a customer's unpaid sales summary. */
export function customerUnpaidSalesPdfPath(customerId: string): string {
	return `/api/v1/customers/${encodeURIComponent(customerId)}/unpaid-sales/pdf`;
}

/** Build the A4 PDF API path for a supplier payment. */
export function supplierPaymentPdfPath(supplierId: string, paymentId: string): string {
	return `/api/v1/suppliers/${encodeURIComponent(supplierId)}/payments/${encodeURIComponent(paymentId)}/pdf`;
}

/** Build the A4 PDF API path for an expense. */
export function expensePdfPath(expenseId: string): string {
	return `/api/v1/expenses/${encodeURIComponent(expenseId)}/pdf`;
}

/** Build the A4 PDF API path for a payroll settlement. */
export function payrollSettlementPdfPath(settlementId: string): string {
	return `/api/v1/payroll/settlements/${encodeURIComponent(settlementId)}/pdf`;
}

/**
 * Whether a commercial document exposes Print/Download PDF actions. Drafts are
 * excluded on purchases and purchase orders; credit notes and purchase returns
 * have no draft state and stay available after reversal.
 */
export function isCommercialPdfAvailable(
	kind: CommercialDocumentKind,
	status?: string | null
): boolean {
	switch (kind) {
		case 'purchase':
			return status === 'completed';
		case 'purchase_order':
			return status === 'confirmed' || status === 'converted' || status === 'cancelled';
		case 'credit_note':
		case 'purchase_return':
			return true;
	}
}

/**
 * Append standard PDF query parameters (`format`, `disposition`, `lang`) to a
 * relative API path without requiring `window.location`.
 */
export function buildPdfUrl(path: string, options: PdfRequestOptions = {}): string {
	const [basePath = '', existingQuery] = path.split('?', 2);
	const params = new URLSearchParams(existingQuery ?? '');
	if (options.format !== undefined) {
		params.set('format', options.format);
	}
	if (options.disposition !== undefined) {
		params.set('disposition', options.disposition);
	}
	if (options.lang !== undefined) {
		params.set('lang', options.lang);
	}
	const queryString = params.toString();
	return queryString ? `${basePath}?${queryString}` : basePath;
}

/**
 * Extract and sanitize the filename from a `Content-Disposition` header value.
 * Returns `null` when absent or empty after stripping unsafe path characters.
 */
export function parseContentDispositionFilename(header: string | null): string | null {
	if (!header) return null;
	const quoted = /filename="([^"]+)"/i.exec(header);
	const bare = quoted ? quoted[1] : /filename=([^;\s]+)/i.exec(header)?.[1];
	if (!bare) return null;
	const cleaned = bare
		.trim()
		.replace(/[\\/\r\n"]/g, '')
		.replace(/^\.+/, '');
	return cleaned.length > 0 ? cleaned : null;
}

function normalizeDownloadFilename(raw: string | null | undefined): string {
	const cleaned = (raw ?? '')
		.trim()
		.replace(/[\\/\r\n"]/g, '')
		.replace(/^\.+/, '');
	if (!cleaned) return 'document.pdf';
	return cleaned.toLowerCase().endsWith('.pdf') ? cleaned : `${cleaned}.pdf`;
}

/**
 * Fetch a PDF document as a `Blob` with same-origin cookie credentials.
 * Translates RFC 7807 error responses into `ApiError` and redirects to `/login`
 * on `401` just like the JSON API client.
 */
export async function fetchPdfBlob(
	path: string,
	options: PdfRequestOptions = {},
	envOverrides?: Partial<PdfEnvironment>
): Promise<PdfBlobResult> {
	const env = resolveEnvironment(envOverrides);
	const response = await env.fetch(buildPdfUrl(path, options), {
		method: 'GET',
		credentials: 'same-origin'
	});

	if (response.ok) {
		const blob = await response.blob();
		const filename = parseContentDispositionFilename(response.headers.get('content-disposition'));
		return { blob, filename };
	}

	const retryAfterHeader = response.headers.get('retry-after');
	const retryAfter = retryAfterHeader ? Number(retryAfterHeader) : null;
	const problem = (await response.json().catch(() => null)) as Problem | null;

	if (response.status === 401 && !options.skipAuthRedirect) {
		env.redirectToLogin();
	}

	throw new ApiError(response.status, Number.isFinite(retryAfter) ? retryAfter : null, problem);
}

/**
 * Download a PDF via `fetch` (`disposition=attachment`) and a temporary anchor
 * element so HTTP errors (`401`, `404`, `409`) stay inspectable instead of
 * navigating the browser tab onto an error payload.
 */
export async function downloadPdf(
	path: string,
	options: PdfDownloadOptions = {},
	envOverrides?: Partial<PdfEnvironment>
): Promise<void> {
	const env = resolveEnvironment(envOverrides);
	const { blob, filename } = await fetchPdfBlob(
		path,
		{
			format: options.format,
			disposition: 'attachment',
			lang: options.lang,
			skipAuthRedirect: options.skipAuthRedirect
		},
		env
	);

	const objectUrl = env.createObjectURL(blob);
	const anchor = env.createAnchor();
	anchor.href = objectUrl;
	anchor.download = normalizeDownloadFilename(filename ?? options.fallbackFilename);
	anchor.rel = 'noopener';
	anchor.style.display = 'none';
	env.appendElement(anchor);
	try {
		anchor.click();
	} finally {
		anchor.remove();
		env.setTimer(() => env.revokeObjectURL(objectUrl), DOWNLOAD_REVOKE_DELAY_MS);
	}
}

/**
 * Fetch a PDF (`disposition=inline`), load it into a hidden `<iframe>`, and
 * invoke `contentWindow.print()`. Cleans up the iframe and revokes the Blob URL
 * on `afterprint` or after a safety timeout.
 */
export async function printPdf(
	path: string,
	options: PdfPrintOptions = {},
	envOverrides?: Partial<PdfEnvironment>
): Promise<void> {
	const env = resolveEnvironment(envOverrides);
	const { blob } = await fetchPdfBlob(
		path,
		{
			format: options.format,
			disposition: 'inline',
			lang: options.lang,
			skipAuthRedirect: options.skipAuthRedirect
		},
		env
	);

	const objectUrl = env.createObjectURL(blob);
	const iframe = env.createIframe();
	iframe.title = 'PDF print frame';
	iframe.style.position = 'fixed';
	iframe.style.right = '0';
	iframe.style.bottom = '0';
	iframe.style.width = '0';
	iframe.style.height = '0';
	iframe.style.border = '0';
	iframe.style.visibility = 'hidden';

	let cleaned = false;
	let fallbackTimer: ReturnType<typeof setTimeout> | null = null;
	let activePrintWindow: PdfPrintWindow | null = null;

	const cleanup = () => {
		if (cleaned) return;
		cleaned = true;
		if (fallbackTimer !== null) {
			env.clearTimer(fallbackTimer);
			fallbackTimer = null;
		}
		env.removeWindowListener('afterprint', cleanup);
		activePrintWindow?.removeEventListener?.('afterprint', cleanup);
		iframe.onload = null;
		iframe.onerror = null;
		iframe.remove();
		env.revokeObjectURL(objectUrl);
	};

	await new Promise<void>((resolve, reject) => {
		iframe.onload = () => {
			const frameWindow = iframe.contentWindow;
			if (!frameWindow) {
				cleanup();
				reject(new Error('PDF print frame has no contentWindow.'));
				return;
			}
			activePrintWindow = frameWindow;
			env.addWindowListener('afterprint', cleanup);
			frameWindow.addEventListener?.('afterprint', cleanup, { once: true });
			fallbackTimer = env.setTimer(cleanup, options.cleanupTimeoutMs ?? DEFAULT_PRINT_CLEANUP_MS);
			try {
				frameWindow.focus();
				frameWindow.print();
				resolve();
			} catch (err) {
				cleanup();
				reject(err instanceof Error ? err : new Error('Failed to open print dialog.'));
			}
		};

		iframe.onerror = () => {
			cleanup();
			reject(new Error('Failed to load PDF into print frame.'));
		};

		iframe.src = objectUrl;
		env.appendElement(iframe);
	});
}
