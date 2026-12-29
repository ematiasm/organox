import type {
	AccountEntryKind,
	OperationalPaymentKind,
	PaymentDirection,
	Role,
	SupplierAccountEntryKind,
	WalletMovementKind
} from './api/client.ts';
import type { MessagesKey } from './i18n/en.ts';
import {
	OPERATIONAL_PAYMENT_KIND_LABEL,
	OPERATIONAL_PAYMENT_KIND_REDACTED_LABEL,
	WALLET_MOVEMENT_KIND_LABEL,
	WALLET_MOVEMENT_KIND_REDACTED_LABEL,
	labelKey
} from './i18n/enums.ts';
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
	'expense_payment',
	'employee_payment'
] as const satisfies readonly OperationalPaymentKind[];

/** Whether an operational payment kind may be reversed by contra-entry. */
export function isReversibleOperationalPaymentKind(kind: OperationalPaymentKind): boolean {
	return (REVERSIBLE_OPERATIONAL_PAYMENT_KINDS as readonly string[]).includes(kind);
}

/**
 * A payment can be reversed only while active and only for standalone account
 * kinds. `employee_payment` is owner-only; every other reversible kind keeps
 * its existing owner-and-manager eligibility.
 */
export function canReverseOperationalPayment(
	payment: {
		kind: OperationalPaymentKind;
		is_reversed: boolean;
	},
	role?: Role
): boolean {
	if (payment.is_reversed || !isReversibleOperationalPaymentKind(payment.kind)) return false;
	if (payment.kind === 'employee_payment') return role === 'owner';
	return true;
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

export type LinkedDocument = { kind: DocNumberKind; docNumber: number };

export type OperationalPaymentDocumentLike = {
	kind?: OperationalPaymentKind;
	sale_doc_number?: number | null;
	purchase_doc_number?: number | null;
	credit_note_doc_number?: number | null;
	purchase_return_doc_number?: number | null;
	expense_doc_number?: number | null;
	payroll_settlement_doc_number?: number | null;
	employee_name?: string | null;
	payroll_profile_id?: string | null;
	payroll_settlement_id?: string | null;
};

export type WalletMovementDocumentLike = {
	kind: WalletMovementKind;
	payment_doc_number?: number | null;
	payroll_settlement_doc_number?: number | null;
	payroll_profile_id?: string | null;
	payroll_settlement_id?: string | null;
	employee_name?: string | null;
};

export type PayrollSettlementSource = { kind: 'payroll_settlement'; id: string };

function positiveSafeDocNumber(value: number | null | undefined): value is number {
	return typeof value === 'number' && Number.isSafeInteger(value) && value > 0;
}

/** Extract the single linked operational document (if any) from a payment summary or detail. */
export function linkedDocumentFromPayment(payment: {
	sale_doc_number?: number | null;
	purchase_doc_number?: number | null;
	credit_note_doc_number?: number | null;
	purchase_return_doc_number?: number | null;
	expense_doc_number?: number | null;
	payroll_settlement_doc_number?: number | null;
}): LinkedDocument | null {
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
	if (positiveSafeDocNumber(payment.payroll_settlement_doc_number)) {
		return { kind: 'payroll_settlement', docNumber: payment.payroll_settlement_doc_number };
	}
	return null;
}

/**
 * Whether an `employee_payment` payload is redacted. Owners see employee
 * identity and payroll linkage; managers never do, even if a server bug leaks
 * a value. A non-redacted owner payload always carries at least one payroll
 * identity field.
 */
export function isPayrollPaymentRedacted(
	payment: {
		kind?: OperationalPaymentKind;
		employee_name?: string | null;
		payroll_profile_id?: string | null;
		payroll_settlement_id?: string | null;
		payroll_settlement_doc_number?: number | null;
	},
	role?: Role
): boolean {
	if (payment.kind !== 'employee_payment') return false;
	if (role !== 'owner') return true;
	const hasEmployee = optionalTrimmed(payment.employee_name) !== undefined;
	const hasProfile = optionalTrimmed(payment.payroll_profile_id) !== undefined;
	const hasSettlement = optionalTrimmed(payment.payroll_settlement_id) !== undefined;
	const hasDoc = positiveSafeDocNumber(payment.payroll_settlement_doc_number);
	return !hasEmployee && !hasProfile && !hasSettlement && !hasDoc;
}

/**
 * Resolve the single document badge for an operational payment, honoring
 * owner-only payroll visibility and S6 manager redaction.
 */
export function resolvePaymentDocument(
	payment: OperationalPaymentDocumentLike & { kind: OperationalPaymentKind },
	role?: Role
): LinkedDocument | null {
	if (payment.kind === 'employee_payment') {
		if (role !== 'owner' || isPayrollPaymentRedacted(payment, role)) return null;
		return linkedDocumentFromPayment(payment);
	}
	return linkedDocumentFromPayment(payment);
}

/** The DocNumberKind of the resolved payment document, or `null` when unlinked/redacted. */
export function docKind(
	payment: OperationalPaymentDocumentLike & { kind: OperationalPaymentKind },
	role?: Role
): DocNumberKind | null {
	return resolvePaymentDocument(payment, role)?.kind ?? null;
}

/** Map a document source kind to its `formatDocNumber` prefix kind. */
export function sourceDocKind(source: {
	kind: 'sale' | 'purchase' | 'credit_note' | 'purchase_return' | 'expense' | 'payroll_settlement';
}): DocNumberKind {
	return source.kind;
}

/** Deep link to a payroll settlement drawer. */
export function payrollSettlementHref(settlementId: string | null | undefined): string | null {
	const id = optionalTrimmed(settlementId);
	return id ? `/operations/payroll?settlement=${encodeURIComponent(id)}` : null;
}

/**
 * Deep link for an `employee_payment` row: the linked settlement when present,
 * otherwise the Employees tab. Managers get no link and no payroll fetch.
 */
export function payrollPaymentHref(
	payment: { kind?: OperationalPaymentKind; payroll_settlement_id?: string | null },
	role?: Role
): string | null {
	if (payment.kind !== 'employee_payment' || role !== 'owner') return null;
	return payrollSettlementHref(payment.payroll_settlement_id) ?? '/operations/payroll?tab=employees';
}

/** Label key for an operational payment kind, swapping to redacted copy for managers. */
export function operationalPaymentKindLabelKey(
	kind: OperationalPaymentKind,
	redacted = false
): MessagesKey {
	if (redacted) {
		const redactedKey = labelKey(OPERATIONAL_PAYMENT_KIND_REDACTED_LABEL, kind);
		if (redactedKey) return redactedKey;
	}
	return (
		labelKey(OPERATIONAL_PAYMENT_KIND_LABEL, kind) ?? 'enums.operationalPaymentKind.employeePayment'
	);
}

/** Label key for a wallet movement kind, swapping to redacted copy for managers. */
export function walletMovementKindLabelKey(
	kind: WalletMovementKind,
	redacted = false
): MessagesKey {
	if (redacted) {
		const redactedKey = labelKey(WALLET_MOVEMENT_KIND_REDACTED_LABEL, kind);
		if (redactedKey) return redactedKey;
	}
	return labelKey(WALLET_MOVEMENT_KIND_LABEL, kind) ?? 'enums.walletMovementKind.adjustmentOut';
}

/** Payroll linkage fields carried by a payroll payment or its reversal movement. */
type PayrollWalletMovementLinkage = {
	kind?: WalletMovementKind;
	employee_name?: string | null;
	payroll_profile_id?: string | null;
	payroll_settlement_id?: string | null;
	payroll_settlement_doc_number?: number | null;
};

function hasPayrollWalletLinkage(movement: PayrollWalletMovementLinkage): boolean {
	return (
		optionalTrimmed(movement.employee_name) !== undefined ||
		optionalTrimmed(movement.payroll_profile_id) !== undefined ||
		optionalTrimmed(movement.payroll_settlement_id) !== undefined ||
		positiveSafeDocNumber(movement.payroll_settlement_doc_number)
	);
}

/** Whether a wallet movement is a payroll payment or a reversal of one. */
export function isPayrollWalletMovement(movement: PayrollWalletMovementLinkage): boolean {
	if (movement.kind === 'payroll_payment') return true;
	if (movement.kind === 'reversal_in' || movement.kind === 'reversal_out') {
		return hasPayrollWalletLinkage(movement);
	}
	return false;
}

/** Whether a wallet payroll payment or payroll reversal movement is redacted from the viewer. */
export function isPayrollWalletMovementRedacted(
	movement: PayrollWalletMovementLinkage,
	role?: Role
): boolean {
	if (!isPayrollWalletMovement(movement)) return false;
	if (role !== 'owner') return true;
	return !hasPayrollWalletLinkage(movement);
}

/** Document badge for a wallet movement, preserving existing payment docs and hiding payroll for managers. */
export function resolveWalletMovementDocument(
	movement: WalletMovementDocumentLike,
	role?: Role
): LinkedDocument | null {
	if (isPayrollWalletMovement(movement)) {
		if (isPayrollWalletMovementRedacted(movement, role)) return null;
		if (positiveSafeDocNumber(movement.payroll_settlement_doc_number)) {
			return { kind: 'payroll_settlement', docNumber: movement.payroll_settlement_doc_number };
		}
	}
	if (positiveSafeDocNumber(movement.payment_doc_number)) {
		return { kind: 'payment', docNumber: movement.payment_doc_number };
	}
	return null;
}

/** Owner-only drill-down source for a payroll wallet movement; never returned for managers. */
export function resolveWalletMovementPayrollSource(
	movement: PayrollWalletMovementLinkage,
	role?: Role
): PayrollSettlementSource | null {
	if (!isPayrollWalletMovement(movement)) return null;
	if (role !== 'owner' || isPayrollWalletMovementRedacted(movement, role)) return null;
	const id = optionalTrimmed(movement.payroll_settlement_id);
	return id ? { kind: 'payroll_settlement', id } : null;
}

/** Extract the counterparty label (if any) from a payment summary or detail. */
export function counterpartyFromPayment(
	payment: {
		kind?: OperationalPaymentKind;
		customer_name?: string | null;
		supplier_name?: string | null;
		employee_name?: string | null;
	},
	role?: Role
): { role: 'customer' | 'supplier' | 'employee'; name: string } | null {
	if (payment.kind === 'employee_payment') {
		if (role !== 'owner') return null;
		const employee = optionalTrimmed(payment.employee_name);
		return employee ? { role: 'employee', name: employee } : null;
	}
	const customer = optionalTrimmed(payment.customer_name);
	if (customer) return { role: 'customer', name: customer };
	const supplier = optionalTrimmed(payment.supplier_name);
	if (supplier) return { role: 'supplier', name: supplier };
	return null;
}

/** Map a customer account statement entry kind to its document-number prefix kind. */
export function customerStatementDocKind(
	kind: AccountEntryKind,
	entry?: {
		credit_note_id?: string | null;
		debit_note_id?: string | null;
		sale_id?: string | null;
	}
): DocNumberKind {
	switch (kind) {
		case 'sale_charge':
			return 'sale';
		case 'debit_note':
		case 'price_credit':
			return 'debit_note';
		case 'credit_note':
		case 'return_refund':
			return 'credit_note';
		case 'receipt':
		case 'credit_refund':
			return 'payment';
		case 'reversal':
			if (entry?.credit_note_id) return 'credit_note';
			if (entry?.debit_note_id) return 'debit_note';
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
