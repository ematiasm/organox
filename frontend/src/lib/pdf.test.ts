import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { ApiError } from './api/client.ts';
import {
	buildPdfUrl,
	commercialPdfPath,
	customerDebitNotePdfPath,
	customerReceiptPdfPath,
	customerUnpaidSalesPdfPath,
	downloadPdf,
	expensePdfPath,
	fetchPdfBlob,
	isCommercialPdfAvailable,
	parseContentDispositionFilename,
	paymentPdfPath,
	payrollSettlementPdfPath,
	printPdf,
	salePdfPath,
	supplierPaymentPdfPath,
	type PdfAnchorElement,
	type PdfEnvironment,
	type PdfIframeElement,
	type PdfPrintWindow
} from './pdf.ts';

function makeMockResponse(init: {
	status?: number;
	headers?: Record<string, string>;
	body?: string | Uint8Array;
}): Response {
	const status = init.status ?? 200;
	const headers = new Headers(init.headers ?? {});
	const body = init.body ?? new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d]);
	const payload = typeof body === 'string' ? body : new Uint8Array(body);
	return new Response(payload, { status, headers });
}

describe('buildPdfUrl and salePdfPath', () => {
	it('builds relative URLs with only the provided query params', () => {
		assert.equal(buildPdfUrl('/api/v1/sales/abc/pdf'), '/api/v1/sales/abc/pdf');
		assert.equal(
			buildPdfUrl('/api/v1/sales/abc/pdf', {
				format: 'ticket80',
				disposition: 'attachment',
				lang: 'es'
			}),
			'/api/v1/sales/abc/pdf?format=ticket80&disposition=attachment&lang=es'
		);
		assert.equal(
			buildPdfUrl('/api/v1/sales/abc/pdf', { format: 'a4', lang: undefined }),
			'/api/v1/sales/abc/pdf?format=a4'
		);
	});

	it('encodes sale IDs safely in salePdfPath', () => {
		assert.equal(
			salePdfPath('01950000-0000-7000-8000-000000000001'),
			'/api/v1/sales/01950000-0000-7000-8000-000000000001/pdf'
		);
		assert.equal(salePdfPath('a/b?c'), '/api/v1/sales/a%2Fb%3Fc/pdf');
	});
});

describe('commercialPdfPath and isCommercialPdfAvailable', () => {
	it('builds encoded A4 PDF paths for every commercial document kind', () => {
		assert.equal(commercialPdfPath('purchase', 'p-1'), '/api/v1/purchases/p-1/pdf');
		assert.equal(
			commercialPdfPath('purchase_order', 'po-1'),
			'/api/v1/purchase-orders/po-1/pdf'
		);
		assert.equal(
			commercialPdfPath('credit_note', 'cn-1'),
			'/api/v1/credit-notes/cn-1/pdf'
		);
		assert.equal(
			commercialPdfPath('purchase_return', 'pr-1'),
			'/api/v1/purchase-returns/pr-1/pdf'
		);
		assert.equal(commercialPdfPath('purchase', 'a/b?c'), '/api/v1/purchases/a%2Fb%3Fc/pdf');
	});

	it('hides draft purchases and exposes completed purchases', () => {
		assert.equal(isCommercialPdfAvailable('purchase', 'draft'), false);
		assert.equal(isCommercialPdfAvailable('purchase', 'completed'), true);
		assert.equal(isCommercialPdfAvailable('purchase', null), false);
	});

	it('hides draft purchase orders and exposes confirmed, converted, and cancelled orders', () => {
		assert.equal(isCommercialPdfAvailable('purchase_order', 'draft'), false);
		assert.equal(isCommercialPdfAvailable('purchase_order', 'confirmed'), true);
		assert.equal(isCommercialPdfAvailable('purchase_order', 'converted'), true);
		assert.equal(isCommercialPdfAvailable('purchase_order', 'cancelled'), true);
		assert.equal(isCommercialPdfAvailable('purchase_order', undefined), false);
	});

	it('exposes active and reversed credit notes and purchase returns', () => {
		for (const kind of ['credit_note', 'purchase_return'] as const) {
			assert.equal(isCommercialPdfAvailable(kind), true);
			assert.equal(isCommercialPdfAvailable(kind, 'active'), true);
			assert.equal(isCommercialPdfAvailable(kind, 'reversed'), true);
		}
	});

	it('keeps the existing sales PDF path unchanged', () => {
		assert.equal(salePdfPath('sale-1'), '/api/v1/sales/sale-1/pdf');
	});
});

describe('Phase 3 Treasury and Expenses PDF paths', () => {
	it('builds encoded operational payment paths', () => {
		assert.equal(
			paymentPdfPath('01950000-0000-7000-8000-000000000001'),
			'/api/v1/payments/01950000-0000-7000-8000-000000000001/pdf'
		);
		assert.equal(paymentPdfPath('a/b?c'), '/api/v1/payments/a%2Fb%3Fc/pdf');
	});

	it('builds encoded customer receipt paths', () => {
		assert.equal(
			customerReceiptPdfPath('cust-1', 'rec-1'),
			'/api/v1/customers/cust-1/receipts/rec-1/pdf'
		);
		assert.equal(
			customerReceiptPdfPath('a/b?c', 'r/1?x'),
			'/api/v1/customers/a%2Fb%3Fc/receipts/r%2F1%3Fx/pdf'
		);
	});

	it('builds encoded customer debit note paths with format and language options', () => {
		assert.equal(
			customerDebitNotePdfPath('cust-1', 'dn-1'),
			'/api/v1/customers/cust-1/debit-notes/dn-1/pdf'
		);
		assert.equal(
			customerDebitNotePdfPath('a/b?c', 'd/1?x'),
			'/api/v1/customers/a%2Fb%3Fc/debit-notes/d%2F1%3Fx/pdf'
		);
		assert.equal(
			buildPdfUrl(customerDebitNotePdfPath('cust-1', 'dn-1'), {
				format: 'ticket80',
				lang: 'es'
			}),
			'/api/v1/customers/cust-1/debit-notes/dn-1/pdf?format=ticket80&lang=es'
		);
		assert.equal(
			buildPdfUrl(customerDebitNotePdfPath('cust-1', 'dn-1'), { format: 'a4', lang: 'en' }),
			'/api/v1/customers/cust-1/debit-notes/dn-1/pdf?format=a4&lang=en'
		);
	});

	it('builds encoded customer unpaid sales summary paths with format and language options', () => {
		assert.equal(
			customerUnpaidSalesPdfPath('cust-1'),
			'/api/v1/customers/cust-1/unpaid-sales/pdf'
		);
		assert.equal(
			customerUnpaidSalesPdfPath('a/b?c'),
			'/api/v1/customers/a%2Fb%3Fc/unpaid-sales/pdf'
		);
		assert.equal(
			buildPdfUrl(customerUnpaidSalesPdfPath('cust-1'), {
				format: 'ticket80',
				disposition: 'attachment',
				lang: 'es'
			}),
			'/api/v1/customers/cust-1/unpaid-sales/pdf?format=ticket80&disposition=attachment&lang=es'
		);
	});

	it('builds encoded supplier payment paths', () => {
		assert.equal(
			supplierPaymentPdfPath('sup-1', 'pay-1'),
			'/api/v1/suppliers/sup-1/payments/pay-1/pdf'
		);
		assert.equal(
			supplierPaymentPdfPath('s/1?x', 'p/2?y'),
			'/api/v1/suppliers/s%2F1%3Fx/payments/p%2F2%3Fy/pdf'
		);
	});

	it('builds encoded expense paths', () => {
		assert.equal(expensePdfPath('exp-1'), '/api/v1/expenses/exp-1/pdf');
		assert.equal(expensePdfPath('e/x?y'), '/api/v1/expenses/e%2Fx%3Fy/pdf');
	});
});

describe('Phase 4 Payroll Settlements PDF paths', () => {
	it('builds encoded payroll settlement paths', () => {
		assert.equal(
			payrollSettlementPdfPath('01950000-0000-7000-8000-000000000001'),
			'/api/v1/payroll/settlements/01950000-0000-7000-8000-000000000001/pdf'
		);
		assert.equal(
			payrollSettlementPdfPath('a/b?c'),
			'/api/v1/payroll/settlements/a%2Fb%3Fc/pdf'
		);
	});
});

describe('parseContentDispositionFilename', () => {
	it('parses quoted and unquoted filenames and sanitizes unsafe characters', () => {
		assert.equal(
			parseContentDispositionFilename('attachment; filename="V-42.pdf"'),
			'V-42.pdf'
		);
		assert.equal(parseContentDispositionFilename('inline; filename=S-7.pdf'), 'S-7.pdf');
		assert.equal(
			parseContentDispositionFilename('attachment; filename="../../evil.pdf"'),
			'evil.pdf'
		);
		assert.equal(parseContentDispositionFilename('inline'), null);
		assert.equal(parseContentDispositionFilename(null), null);
	});
});

describe('fetchPdfBlob', () => {
	it('sends same-origin credentials and returns blob and server filename', async () => {
		let seenUrl = '';
		let seenCredentials: RequestCredentials | undefined;
		const env: Partial<PdfEnvironment> = {
			fetch: async (input, init) => {
				seenUrl = String(input);
				seenCredentials = init?.credentials;
				return makeMockResponse({
					headers: {
						'content-type': 'application/pdf',
						'content-disposition': 'attachment; filename="S-42.pdf"'
					}
				});
			}
		};

		const result = await fetchPdfBlob(
			'/api/v1/sales/123/pdf',
			{ format: 'a4', disposition: 'attachment', lang: 'en' },
			env
		);
		assert.equal(seenUrl, '/api/v1/sales/123/pdf?format=a4&disposition=attachment&lang=en');
		assert.equal(seenCredentials, 'same-origin');
		assert.equal(result.filename, 'S-42.pdf');
		assert.equal(result.blob.size, 5);
	});

	it('throws ApiError with problem detail on 409 draft conflict', async () => {
		const env: Partial<PdfEnvironment> = {
			fetch: async () =>
				makeMockResponse({
					status: 409,
					headers: { 'content-type': 'application/problem+json' },
					body: JSON.stringify({
						type: 'about:blank',
						title: 'Conflict',
						status: 409,
						detail: 'Draft sales cannot be exported as PDF.'
					})
				})
		};

		await assert.rejects(
			() => fetchPdfBlob('/api/v1/sales/draft/pdf', {}, env),
			(err: unknown) => {
				assert.ok(err instanceof ApiError);
				assert.equal(err.status, 409);
				assert.equal(err.problem?.detail, 'Draft sales cannot be exported as PDF.');
				return true;
			}
		);
	});

	it('redirects to login on 401 unless skipAuthRedirect is set', async () => {
		let redirected = 0;
		const env: Partial<PdfEnvironment> = {
			fetch: async () => makeMockResponse({ status: 401 }),
			redirectToLogin: () => {
				redirected += 1;
			}
		};

		await assert.rejects(() => fetchPdfBlob('/api/v1/sales/123/pdf', {}, env), ApiError);
		assert.equal(redirected, 1);

		await assert.rejects(
			() => fetchPdfBlob('/api/v1/sales/123/pdf', { skipAuthRedirect: true }, env),
			ApiError
		);
		assert.equal(redirected, 1);
	});
});

describe('downloadPdf', () => {
	it('fetches with attachment disposition, clicks temporary anchor, and revokes blob URL', async () => {
		let fetchedUrl = '';
		let clicked = 0;
		let removed = 0;
		let revokedUrl: string | null = null;
		let scheduledCallback: (() => void) | null = null;

		const anchor: PdfAnchorElement = {
			href: '',
			download: '',
			style: { display: '' },
			click: () => {
				clicked += 1;
			},
			remove: () => {
				removed += 1;
			}
		};

		const env: Partial<PdfEnvironment> = {
			fetch: async (input) => {
				fetchedUrl = String(input);
				return makeMockResponse({
					headers: { 'content-disposition': 'attachment; filename="V-10.pdf"' }
				});
			},
			createObjectURL: () => 'blob:mock-download',
			revokeObjectURL: (url) => {
				revokedUrl = url;
			},
			createAnchor: () => anchor,
			appendElement: () => {},
			setTimer: (cb) => {
				scheduledCallback = cb;
				return 1 as unknown as ReturnType<typeof setTimeout>;
			}
		};

		await downloadPdf(
			'/api/v1/sales/123/pdf',
			{ format: 'ticket80', lang: 'es', fallbackFilename: 'fallback' },
			env
		);

		assert.equal(fetchedUrl, '/api/v1/sales/123/pdf?format=ticket80&disposition=attachment&lang=es');
		assert.equal(anchor.href, 'blob:mock-download');
		assert.equal(anchor.download, 'V-10.pdf');
		assert.equal(clicked, 1);
		assert.equal(removed, 1);
		assert.equal(revokedUrl, null);
		assert.ok(scheduledCallback);
		(scheduledCallback as () => void)();
		assert.equal(revokedUrl, 'blob:mock-download');
	});

	it('falls back to sanitized fallbackFilename when Content-Disposition is absent', async () => {
		const anchor: PdfAnchorElement = {
			href: '',
			download: '',
			style: { display: '' },
			click: () => {},
			remove: () => {}
		};

		await downloadPdf(
			'/api/v1/sales/123/pdf',
			{ fallbackFilename: 'S-99' },
			{
				fetch: async () => makeMockResponse({}),
				createObjectURL: () => 'blob:fallback',
				revokeObjectURL: () => {},
				createAnchor: () => anchor,
				appendElement: () => {},
				setTimer: () => 1 as unknown as ReturnType<typeof setTimeout>
			}
		);

		assert.equal(anchor.download, 'S-99.pdf');
	});
});

describe('printPdf', () => {
	it('loads inline PDF in a hidden iframe, invokes print, and cleans up once on afterprint', async () => {
		let fetchedUrl = '';
		let focused = 0;
		let printed = 0;
		let removed = 0;
		let revokedCount = 0;
		let clearedTimer = 0;
		const windowListeners = new Map<string, () => void>();
		const frameListeners = new Map<string, () => void>();

		const frameWindow: PdfPrintWindow = {
			focus: () => {
				focused += 1;
			},
			print: () => {
				printed += 1;
			},
			addEventListener: (type, listener) => {
				frameListeners.set(type, listener);
			},
			removeEventListener: (type) => {
				frameListeners.delete(type);
			}
		};

		const iframe: PdfIframeElement = {
			src: '',
			title: '',
			style: {
				position: '',
				right: '',
				bottom: '',
				width: '',
				height: '',
				border: '',
				visibility: ''
			},
			onload: null,
			onerror: null,
			contentWindow: frameWindow,
			remove: () => {
				removed += 1;
			}
		};

		let fallbackTimerCb: (() => void) | null = null;
		const env: Partial<PdfEnvironment> = {
			fetch: async (input) => {
				fetchedUrl = String(input);
				return makeMockResponse({});
			},
			createObjectURL: () => 'blob:mock-print',
			revokeObjectURL: () => {
				revokedCount += 1;
			},
			createIframe: () => iframe,
			appendElement: () => {
				// Simulate browser firing iframe load once appended with blob URL.
				iframe.onload?.();
			},
			addWindowListener: (type, listener) => {
				windowListeners.set(type, listener);
			},
			removeWindowListener: (type) => {
				windowListeners.delete(type);
			},
			setTimer: (cb) => {
				fallbackTimerCb = cb;
				return 42 as unknown as ReturnType<typeof setTimeout>;
			},
			clearTimer: () => {
				clearedTimer += 1;
			}
		};

		await printPdf('/api/v1/sales/123/pdf', { format: 'ticket80', lang: 'en' }, env);

		assert.equal(fetchedUrl, '/api/v1/sales/123/pdf?format=ticket80&disposition=inline&lang=en');
		assert.equal(iframe.src, 'blob:mock-print');
		assert.equal(iframe.style.visibility, 'hidden');
		assert.equal(focused, 1);
		assert.equal(printed, 1);
		assert.equal(removed, 0);

		// Trigger afterprint and also fallback timer: cleanup must run exactly once.
		windowListeners.get('afterprint')?.();
		(fallbackTimerCb as (() => void) | null)?.();

		assert.equal(removed, 1);
		assert.equal(revokedCount, 1);
		assert.equal(clearedTimer, 1);
		assert.equal(windowListeners.size, 0);
	});
});
