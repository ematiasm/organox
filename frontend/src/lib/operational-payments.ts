import type {
	AccountEntryKind,
	OperationalPaymentKind,
	PaymentDirection,
	SupplierAccountEntryKind
} from './api/client.ts';
import type { DocNumberKind } from './i18n/core.ts';

/** Max length accepted by the backend for optional tender reference numbers. */
export const PAYMENT_REFERENCE_MAX_LENGTH = 120;

/** Max length accepted by the backend for optional tender notes. */
export const PAYMENT_TENDER_NOTE_MAX_LENGTH = 500;

/** All operational payment kinds in UI filter order. */
export const OPERATIONAL_PAYMENT_KINDS = [
	'sale_payment',
	'purchase_payment',
	'customer_receipt',
	'supplier_payment',
	'credit_note_refund',
	'purchase_return_refund',
	'customer_credit_refund',
	'supplier_credit_refund',
	'expense_payment',
	'employee_payment'
] as const satisfies readonly OperationalPaymentKind[];

/** Cash directions in UI filter order. */
export const PAYMENT_DIRECTIONS = [
	'inflow',
	'outflow'
] as const satisfies readonly PaymentDirection[];

/** Trim optional free text and drop empty/whitespace-only strings. */
export function optionalTrimmed(value: string | null | undefined): string | undefined {
	if (typeof value !== 'string') return undefined;
	const trimmed = value.trim();
	return trimmed.length > 0 ? trimmed : undefined;
}

/**
 * Build a wire tender payload for sale or purchase completion, omitting
 * optional `reference_number` and `note` when blank.
 */
export function buildTenderPayload(input: {
	payment_method_id: string;
	amount: string;
	reference_number?: string | null;
	note?: string | null;
}): {
	payment_method_id: string;
	amount: string;
	reference_number?: string;
	note?: string;
} {
	const reference = optionalTrimmed(input.reference_number);
	const note = optionalTrimmed(input.note);
	return {
		payment_method_id: input.payment_method_id,
		amount: input.amount,
		...(reference !== undefined ? { reference_number: reference } : {}),
		...(note !== undefined ? { note } : {})
	};
}

/** Operational payment kinds that may be reversed by contra-entry. */
export const REVERSIBLE_OPERATIONAL_PAYMENT_KINDS = [
	'customer_receipt',
	'customer_credit_refund',
	'supplier_payment',
	'supplier_credit_refund',
	'expense_payment'
] as const satisfies readonly OperationalPaymentKind[];

/** Whether an operational payment kind may be reversed by contra-entry. */
export function isReversibleOperationalPaymentKind(kind: OperationalPaymentKind): boolean {
	return (REVERSIBLE_OPERATIONAL_PAYMENT_KINDS as readonly string[]).includes(kind);
}

/** A payment can be reversed only while active and only for standalone account kinds. */
export function canReverseOperationalPayment(payment: {
	kind: OperationalPaymentKind;
	is_reversed: boolean;
}): boolean {
	return !payment.is_reversed && isReversibleOperationalPaymentKind(payment.kind);
}

/** Backend bound for a reversal reason (trimmed, 1..=500 characters). */
export const REVERSAL_REASON_MAX_LENGTH = 500;

/** Trim a reversal reason; return null when blank or longer than the API allows. */
export function normalizeReversalReason(raw: string | null | undefined): string | null {
	if (typeof raw !== 'string') return null;
	const trimmed = raw.trim();
	if (trimmed.length === 0 || trimmed.length > REVERSAL_REASON_MAX_LENGTH) return null;
	return trimmed;
}

/** Validate a URL query parameter against the known operational payment kinds. */
export function parseOperationalPaymentKind(
	raw: string | null | undefined
): OperationalPaymentKind | undefined {
	if (!raw) return undefined;
	return (OPERATIONAL_PAYMENT_KINDS as readonly string[]).includes(raw)
		? (raw as OperationalPaymentKind)
		: undefined;
}

/** Validate a URL query parameter against the known cash directions. */
export function parsePaymentDirection(
	raw: string | null | undefined
): PaymentDirection | undefined {
	if (raw === 'inflow' || raw === 'outflow') return raw;
	return undefined;
}

/** Build the canonical `/operations/payments` query string for filters and paging. */
export function buildOperationalPaymentsQuery(params: {
	kind?: string;
	direction?: string;
	walletId?: string;
	q?: string;
	page?: number;
}): string {
	const search = new URLSearchParams();
	const kind = parseOperationalPaymentKind(params.kind);
	const direction = parsePaymentDirection(params.direction);
	const walletId = optionalTrimmed(params.walletId);
	const q = optionalTrimmed(params.q);
	const page =
		typeof params.page === 'number' && Number.isFinite(params.page) && params.page > 1
			? Math.trunc(params.page)
			: 1;

	if (kind) search.set('kind', kind);
	if (direction) search.set('direction', direction);
	if (walletId) search.set('wallet_id', walletId);
	if (q) search.set('q', q);
	if (page > 1) search.set('page', String(page));

	const qs = search.toString();
	return qs ? `?${qs}` : '';
}

/** Extract the single linked operational document (if any) from a payment summary or detail. */
export function linkedDocumentFromPayment(payment: {
	sale_doc_number?: number | null;
	purchase_doc_number?: number | null;
	credit_note_doc_number?: number | null;
	purchase_return_doc_number?: number | null;
	expense_doc_number?: number | null;
}): { kind: DocNumberKind; docNumber: number } | null {
	if (typeof payment.sale_doc_number === 'number' && payment.sale_doc_number > 0) {
		return { kind: 'sale', docNumber: payment.sale_doc_number };
	}
	if (typeof payment.purchase_doc_number === 'number' && payment.purchase_doc_number > 0) {
		return { kind: 'purchase', docNumber: payment.purchase_doc_number };
	}
	if (typeof payment.credit_note_doc_number === 'number' && payment.credit_note_doc_number > 0) {
		return { kind: 'credit_note', docNumber: payment.credit_note_doc_number };
	}
	if (
		typeof payment.purchase_return_doc_number === 'number' &&
		payment.purchase_return_doc_number > 0
	) {
		return { kind: 'purchase_return', docNumber: payment.purchase_return_doc_number };
	}
	if (typeof payment.expense_doc_number === 'number' && payment.expense_doc_number > 0) {
		return { kind: 'expense', docNumber: payment.expense_doc_number };
	}
	return null;
}

/** Extract the counterparty label (if any) from a payment summary or detail. */
export function counterpartyFromPayment(payment: {
	customer_name?: string | null;
	supplier_name?: string | null;
}): { role: 'customer' | 'supplier'; name: string } | null {
	const customer = optionalTrimmed(payment.customer_name);
	if (customer) return { role: 'customer', name: customer };
	const supplier = optionalTrimmed(payment.supplier_name);
	if (supplier) return { role: 'supplier', name: supplier };
	return null;
}

/** Map a customer account statement entry kind to its document-number prefix kind. */
export function customerStatementDocKind(
	kind: AccountEntryKind,
	entry?: { credit_note_id?: string | null; sale_id?: string | null }
): DocNumberKind {
	switch (kind) {
		case 'sale_charge':
			return 'sale';
		case 'credit_note':
		case 'return_refund':
			return 'credit_note';
		case 'receipt':
		case 'credit_refund':
			return 'payment';
		case 'reversal':
			if (entry?.credit_note_id) return 'credit_note';
			if (entry?.sale_id) return 'sale';
			return 'payment';
	}
}

/** Map a supplier account statement entry kind to its document-number prefix kind. */
export function supplierStatementDocKind(
	kind: SupplierAccountEntryKind,
	entry?: { purchase_return_id?: string | null; purchase_id?: string | null }
): DocNumberKind {
	switch (kind) {
		case 'purchase_charge':
			return 'purchase';
		case 'purchase_return':
		case 'return_refund':
			return 'purchase_return';
		case 'payment':
		case 'credit_refund':
			return 'payment';
		case 'reversal':
			if (entry?.purchase_return_id) return 'purchase_return';
			if (entry?.purchase_id) return 'purchase';
			return 'payment';
	}
}
