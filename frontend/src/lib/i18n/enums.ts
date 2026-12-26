import type { MessagesKey } from './en.ts';

/**
 * Wire value to label key. The wire value is never translated: it is what the
 * API exchanges and what the database stores, so only the label a human reads
 * comes from the catalog. A domain registers its own map here the first time a
 * screen needs it, instead of repeating a ternary at every call site.
 */
export const ROLE_LABEL = {
	owner: 'enums.role.owner',
	manager: 'enums.role.manager'
} as const satisfies Record<string, MessagesKey>;

/** Product kind, read from the products list and the product drawer. */
export const PRODUCT_KIND_LABEL = {
	product: 'enums.productKind.product',
	service: 'enums.productKind.service'
} as const satisfies Record<string, MessagesKey>;

/** Stock movement reasons, read from the product drawer history. */
export const MOVEMENT_REASON_LABEL = {
	purchase: 'enums.movementReason.purchase',
	sale: 'enums.movementReason.sale',
	return: 'enums.movementReason.return',
	purchase_return: 'enums.movementReason.purchaseReturn',
	credit_note_reversal: 'enums.movementReason.creditNoteReversal',
	purchase_return_reversal: 'enums.movementReason.purchaseReturnReversal',
	adjustment: 'enums.movementReason.adjustment',
	loss: 'enums.movementReason.loss'
} as const satisfies Record<string, MessagesKey>;

/** Ledger badges for the customer account statement entry kinds. */
export const CUSTOMER_ENTRY_LABEL = {
	sale_charge: 'enums.customerEntry.saleCharge',
	receipt: 'enums.customerEntry.receipt',
	credit_note: 'enums.customerEntry.creditNote',
	return_refund: 'enums.customerEntry.returnRefund',
	credit_refund: 'enums.customerEntry.creditRefund',
	reversal: 'enums.customerEntry.reversal'
} as const satisfies Record<string, MessagesKey>;

/** Ledger badges for the supplier account statement entry kinds. */
export const SUPPLIER_ENTRY_LABEL = {
	purchase_charge: 'enums.supplierEntry.purchaseCharge',
	payment: 'enums.supplierEntry.payment',
	purchase_return: 'enums.supplierEntry.purchaseReturn',
	return_refund: 'enums.supplierEntry.returnRefund',
	credit_refund: 'enums.supplierEntry.creditRefund',
	reversal: 'enums.supplierEntry.reversal'
} as const satisfies Record<string, MessagesKey>;

/** Operational payment event kinds shown in `/operations/payments`. */
export const OPERATIONAL_PAYMENT_KIND_LABEL = {
	sale_payment: 'enums.operationalPaymentKind.salePayment',
	purchase_payment: 'enums.operationalPaymentKind.purchasePayment',
	customer_receipt: 'enums.operationalPaymentKind.customerReceipt',
	supplier_payment: 'enums.operationalPaymentKind.supplierPayment',
	credit_note_refund: 'enums.operationalPaymentKind.creditNoteRefund',
	purchase_return_refund: 'enums.operationalPaymentKind.purchaseReturnRefund',
	customer_credit_refund: 'enums.operationalPaymentKind.customerCreditRefund',
	supplier_credit_refund: 'enums.operationalPaymentKind.supplierCreditRefund',
	expense_payment: 'enums.operationalPaymentKind.expensePayment',
	employee_payment: 'enums.operationalPaymentKind.employeePayment'
} as const satisfies Record<string, MessagesKey>;

/** Cash direction badges shown in `/operations/payments`. */
export const PAYMENT_DIRECTION_LABEL = {
	inflow: 'enums.paymentDirection.inflow',
	outflow: 'enums.paymentDirection.outflow'
} as const satisfies Record<string, MessagesKey>;

/**
 * Active and inactive cover products, customers and suppliers with one pair:
 * all three are masculine nouns in Spanish, so no adjective inflects for gender.
 */
export const ACTIVE_LABEL = {
	true: 'enums.active',
	false: 'enums.inactive'
} as const satisfies Record<string, MessagesKey>;

/** Purchase-order lifecycle statuses shown in `/operations/orders`. */
export const PURCHASE_ORDER_STATUS_LABEL = {
	draft: 'enums.purchaseOrderStatus.draft',
	confirmed: 'enums.purchaseOrderStatus.confirmed',
	converted: 'enums.purchaseOrderStatus.converted',
	cancelled: 'enums.purchaseOrderStatus.cancelled'
} as const satisfies Record<string, MessagesKey>;

/** Why the generation preview resolved or skipped a supplier for a line. */
export const SUPPLIER_RESOLUTION_REASON_LABEL = {
	preferred: 'enums.supplierResolutionReason.preferred',
	only_active_supplier: 'enums.supplierResolutionReason.onlyActiveSupplier',
	last_supplier: 'enums.supplierResolutionReason.lastSupplier',
	lowest_cost: 'enums.supplierResolutionReason.lowestCost',
	manual: 'enums.supplierResolutionReason.manual',
	no_active_supplier: 'enums.supplierResolutionReason.noActiveSupplier',
	tie: 'enums.supplierResolutionReason.tie'
} as const satisfies Record<string, MessagesKey>;

/** Expense lifecycle statuses shown in the Expenses workspace. */
export const EXPENSE_STATUS_LABEL = {
	pending: 'enums.expenseStatus.pending',
	partial: 'enums.expenseStatus.partial',
	paid: 'enums.expenseStatus.paid',
	voided: 'enums.expenseStatus.voided'
} as const satisfies Record<string, MessagesKey>;

/** Supporting document kinds recorded for an expense. */
export const EXPENSE_DOCUMENT_TYPE_LABEL = {
	invoice: 'enums.expenseDocumentType.invoice',
	receipt: 'enums.expenseDocumentType.receipt',
	ticket: 'enums.expenseDocumentType.ticket',
	tax_bill: 'enums.expenseDocumentType.taxBill',
	other: 'enums.expenseDocumentType.other'
} as const satisfies Record<string, MessagesKey>;

/** The label key for a wire value, or `null` when the catalog has none. */
export function labelKey(map: Record<string, MessagesKey>, value: string): MessagesKey | null {
	return map[value] ?? null;
}

/**
 * The status label key for an `is_active` flag. `ACTIVE_LABEL` holds both
 * states, so the fallback never fires; it only keeps the result non-null.
 */
export function activeLabelKey(active: boolean): MessagesKey {
	return labelKey(ACTIVE_LABEL, String(active)) ?? 'enums.inactive';
}
