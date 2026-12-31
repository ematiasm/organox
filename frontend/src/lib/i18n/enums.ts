import type { PayFrequency, PayrollSettlementItemKind, PayrollSettlementStatus } from '../api/client.ts';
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

/** Stock movement reasons, read from the product drawer and movements history. */
export const MOVEMENT_REASON_LABEL = {
	purchase: 'enums.movementReason.purchase',
	sale: 'enums.movementReason.sale',
	return: 'enums.movementReason.return',
	purchase_return: 'enums.movementReason.purchaseReturn',
	credit_note_reversal: 'enums.movementReason.creditNoteReversal',
	purchase_return_reversal: 'enums.movementReason.purchaseReturnReversal',
	adjustment: 'enums.movementReason.adjustment',
	loss: 'enums.movementReason.loss',
	adjustment_out: 'enums.movementReason.adjustmentOut',
	adjustment_reversal: 'enums.movementReason.adjustmentReversal',
	adjustment_out_reversal: 'enums.movementReason.adjustmentOutReversal',
	loss_reversal: 'enums.movementReason.lossReversal'
} as const satisfies Record<string, MessagesKey>;

/** Why a stock adjustment exists. */
export const STOCK_ADJUSTMENT_REASON_LABEL = {
	damage: 'enums.stockAdjustmentReason.damage',
	expiration: 'enums.stockAdjustmentReason.expiration',
	loss: 'enums.stockAdjustmentReason.loss',
	count_correction: 'enums.stockAdjustmentReason.countCorrection'
} as const satisfies Record<string, MessagesKey>;

/** Whether a stock adjustment item adds or removes stock. */
export const STOCK_ADJUSTMENT_DIRECTION_LABEL = {
	in: 'enums.stockAdjustmentDirection.in',
	out: 'enums.stockAdjustmentDirection.out'
} as const satisfies Record<string, MessagesKey>;

/** Stock adjustment document status filter/badge values. */
export const STOCK_ADJUSTMENT_STATUS_LABEL = {
	active: 'enums.stockAdjustmentStatus.active',
	reversed: 'enums.stockAdjustmentStatus.reversed'
} as const satisfies Record<string, MessagesKey>;

/** Ledger badges for the customer account statement entry kinds. */
export const CUSTOMER_ENTRY_LABEL = {
	sale_charge: 'enums.customerEntry.saleCharge',
	debit_note: 'enums.customerEntry.debitNote',
	price_credit: 'enums.customerEntry.priceCredit',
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

/** Cash movement kinds shown on wallet ledgers and payment details. */
export const WALLET_MOVEMENT_KIND_LABEL = {
	sale_payment: 'enums.walletMovementKind.salePayment',
	sale_refund: 'enums.walletMovementKind.saleRefund',
	account_payment: 'enums.walletMovementKind.accountPayment',
	account_payment_refund: 'enums.walletMovementKind.creditRefund',
	purchase_payment: 'enums.walletMovementKind.purchasePayment',
	purchase_refund: 'enums.walletMovementKind.purchaseRefund',
	supplier_account_payment: 'enums.walletMovementKind.supplierAccountPayment',
	supplier_account_refund: 'enums.walletMovementKind.supplierCreditRefund',
	payroll_payment: 'enums.walletMovementKind.payrollPayment',
	expense: 'enums.walletMovementKind.expense',
	adjustment_in: 'enums.walletMovementKind.adjustmentIn',
	adjustment_out: 'enums.walletMovementKind.adjustmentOut',
	reversal_in: 'enums.walletMovementKind.reversalIn',
	reversal_out: 'enums.walletMovementKind.reversalOut'
} as const satisfies Record<string, MessagesKey>;

/** Neutral labels shown to managers when payroll identity is redacted. */
export const OPERATIONAL_PAYMENT_KIND_REDACTED_LABEL = {
	employee_payment: 'enums.operationalPaymentKind.employeePaymentRedacted'
} as const satisfies Record<string, MessagesKey>;

export const WALLET_MOVEMENT_KIND_REDACTED_LABEL = {
	payroll_payment: 'enums.walletMovementKind.payrollPaymentRedacted'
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

/** Payroll pay frequencies shown in the Profiles tab. */
export const PAY_FREQUENCY_LABEL = {
	monthly: 'enums.payFrequency.monthly',
	biweekly: 'enums.payFrequency.biweekly',
	weekly: 'enums.payFrequency.weekly',
	daily: 'enums.payFrequency.daily'
} as const satisfies Record<PayFrequency, MessagesKey>;

/** Payroll settlement lifecycle statuses shown in the Settlements tab. */
export const PAYROLL_SETTLEMENT_STATUS_LABEL = {
	pending: 'enums.payrollSettlementStatus.pending',
	partial: 'enums.payrollSettlementStatus.partial',
	paid: 'enums.payrollSettlementStatus.paid',
	voided: 'enums.payrollSettlementStatus.voided'
} as const satisfies Record<PayrollSettlementStatus, MessagesKey>;

/** Manual adjustment kinds on a payroll settlement. */
export const PAYROLL_SETTLEMENT_ITEM_KIND_LABEL = {
	addition: 'enums.payrollSettlementItemKind.addition',
	deduction: 'enums.payrollSettlementItemKind.deduction'
} as const satisfies Record<PayrollSettlementItemKind, MessagesKey>;

/** Employee sub-ledger line kinds posted to `employee_ap`. */
export const PAYROLL_LEDGER_ENTRY_LABEL = {
	charge: 'enums.payrollLedgerEntry.accrual',
	payment: 'enums.payrollLedgerEntry.payment',
	reversal_leg: 'enums.payrollLedgerEntry.reversal'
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

/** The catalog key for a pay frequency. */
export function payFrequencyLabel(value: PayFrequency): MessagesKey {
	return PAY_FREQUENCY_LABEL[value];
}

/** The catalog key for a payroll settlement status. */
export function payrollSettlementStatusLabel(value: PayrollSettlementStatus): MessagesKey {
	return PAYROLL_SETTLEMENT_STATUS_LABEL[value];
}

/** The catalog key for a manual adjustment kind. */
export function payrollSettlementItemKindLabel(value: PayrollSettlementItemKind): MessagesKey {
	return PAYROLL_SETTLEMENT_ITEM_KIND_LABEL[value];
}

/** The catalog key for an employee ledger line kind, or `null` when absent. */
export function payrollLedgerEntryKindLabel(lineKind: string): MessagesKey | null {
	return labelKey(PAYROLL_LEDGER_ENTRY_LABEL, lineKind);
}

/** The catalog key for a wallet movement kind, or `null` when absent. */
export function walletMovementKindLabel(kind: string): MessagesKey | null {
	return labelKey(WALLET_MOVEMENT_KIND_LABEL, kind);
}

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
