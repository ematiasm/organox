<script lang="ts">
	import {
		api,
		ApiError,
		type AccountStatementEntry,
		type ActorRef,
		type CustomerAccount,
		type CustomerPriceUpdatePreview,
		type EmitCustomerDebitNotesResponse,
		type EmittedDebitNote,
		type OutstandingPurchase,
		type OutstandingSale,
		type PaymentMethod,
		type PendingPriceUpdate,
		type Role,
		type SalePriceUpdatePreview,
		type SupplierAccount,
		type SupplierAccountStatementEntry
	} from '$lib/api/client';
	import {
		allocateOldestFirst,
		allocatePurchasesOldestFirst,
		formatCents,
		maxRefundableCents,
		normalizeDecimalInput,
		parseCents
	} from '$lib/money';
	import { CUSTOMER_ENTRY_LABEL, SUPPLIER_ENTRY_LABEL, labelKey } from '$lib/i18n/enums.ts';
	import type { MessagesKey, MessagesPluralKey } from '$lib/i18n/en.ts';
	import {
		currentLocale,
		formatDateTime,
		formatDocNumber,
		formatMoney,
		t,
		tp,
		type DocNumberKind
	} from '$lib/i18n/index.svelte.ts';
	import { formatIsoDate, isOverdueDate, todayInTimezone } from '$lib/dates';
	import {
		PAYMENT_REFERENCE_MAX_LENGTH,
		customerStatementDocKind,
		optionalTrimmed,
		supplierStatementDocKind
	} from '$lib/operational-payments';
	import { currentSettings, currentTimezone } from '$lib/settings.svelte.ts';
	import {
		buildReceiptPreview,
		computeTouchedPriceUpdates,
		effectiveOpenSaleBalances,
		formatUnpaidPercent,
		type ReceiptPreviewTicket
	} from '$lib/price-updates';
	import {
		buildPdfUrl,
		customerDebitNotePdfPath,
		customerReceiptPdfPath
	} from '$lib/pdf';
	import { onDestroy, onMount } from 'svelte';
	import AccountDocumentDialog, {
		type AccountDocumentTarget
	} from '$lib/components/account-document-dialog.svelte';
	import CustomerPriceUpdateReview from '$lib/components/customer-price-update-review.svelte';
	import CustomerUnpaidSalesDialog from '$lib/components/customer-unpaid-sales-dialog.svelte';
	import ChevronRightIcon from '@lucide/svelte/icons/chevron-right';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Select from '$lib/components/ui/select';
	import { cn } from '$lib/utils';

	type Party = 'customer' | 'supplier';

	let {
		party,
		entityId,
		balance,
		availableCredit,
		customerName = null,
		onMutated,
		onCollectionPreviewChange
	}: {
		/** Which account side this panel renders; selects the typed party adapter. */
		party: Party;
		entityId: string;
		balance: string;
		availableCredit: string;
		customerName?: string | null;
		/** Refresh the parent party summary and list after recording an account mutation. */
		onMutated: () => Promise<void>;
		/** Publish the live receipt ticket preview while customer collection is open. */
		onCollectionPreviewChange?: (preview: ReceiptPreviewTicket | null) => void;
	} = $props();

	type ActiveForm = 'primary' | 'refund' | 'review' | null;

	type OutcomeDebitNote = {
		id: string;
		docNumber: number;
		saleId: string | null;
		saleDocNumber: number | null;
	};

	type ActionOutcome = {
		heading: MessagesKey;
		balance: string;
		available_credit: string;
		docNumber: number | null;
		receiptId?: string | null;
		debitNotes?: OutcomeDebitNote[];
		debitNoteTotal?: string | null;
	};

	/** Balance position returned by every recording endpoint. */
	type RecordedOutcome = {
		balance: string;
		available_credit: string;
		doc_number?: number | null;
		receipt_id?: string;
		emitted_debit_notes?: EmittedDebitNote[];
	};

	/** Open document (outstanding sale or purchase) in party-neutral shape. */
	type OpenDocument = {
		id: string;
		docNumber: number | null;
		outstanding: string;
		allocated: string;
		cancelled: string;
		completed_at: string;
		due_date: string | null;
	};

	const todayIso = $derived(todayInTimezone(currentTimezone()));

	/** Raw statement fields every ledger row is built from. */
	type EntrySource = {
		id: string;
		amount: string;
		running_balance: string;
		created_at: string;
		doc_number?: number | null;
		reference_number?: string | null;
		note?: string | null;
		operator?: ActorRef | null;
		is_reversed: boolean;
	};

	/** One ledger row in party-neutral shape, with its dialog target pre-built. */
	type PanelEntry = {
		id: string;
		amount: string;
		running_balance: string;
		created_at: string;
		note: string | null;
		referenceNumber: string | null;
		operator: ActorRef | null;
		/** Badge or heading label (`Sale`, `Receipt`, `Credit note`, …). */
		label: string;
		/** Document type and sequential number formatted reactively at render time. */
		docKind: DocNumberKind | null;
		docNumber: number | null;
		/** Document reference rendered as `data-ref` (charge doc or reversing doc id). */
		refId: string | null;
		isCharge: boolean;
		isReversed: boolean;
		saleDocNumber: number | null;
		dialogTarget: AccountDocumentTarget;
	};

	type LedgerItem = {
		entry: PanelEntry;
		openDoc: OpenDocument | null;
		/** Reversing documents (credit notes / purchase returns) nested under a charge. */
		nested: PanelEntry[];
	};

	type PanelAccount = {
		balance: string;
		available_credit: string;
		outstanding_total: string;
		entries_total: number;
		/** Entries on the loaded page (the whole ledger is `entries_total`). */
		pageEntries: number;
		outstanding: OpenDocument[];
		pending_price_update_total: string;
		pending_price_updates: PendingPriceUpdate[];
		items: LedgerItem[];
	};

	/** Primary money-movement request (customer receipt / supplier payment). */
	type PrimarySubmitBody = {
		payment_method_id: string;
		amount: string;
		allocations: { docId: string; amount: string }[];
		reference_number: string | undefined;
		note: string | undefined;
		idempotency_key: string;
		apply_price_updates?: boolean;
		expected_price_adjustment_total?: string;
	};

	/** Credit-refund request; both parties send the same wire fields. */
	type RefundSubmitBody = {
		payment_method_id: string;
		amount: string;
		reference_number: string | undefined;
		note: string;
		idempotency_key: string;
	};

	/** How one party's raw statement entries plug into the shared ledger builder. */
	type EntryAdapter<E extends EntrySource, D> = {
		label: (entry: E) => string;
		docKind: (entry: E) => DocNumberKind | null;
		/** Owning document id (`sale_id` / `purchase_id`) for charges and nested rows. */
		chargeDocId: (entry: E) => string | null;
		/** Reversing document id (`credit_note_id` / `purchase_return_id`). */
		nestedRefId: (entry: E) => string | null;
		/** Originating sale document number, when the entry belongs to a sale. */
		saleDocNumber: (entry: E) => number | null;
		isCharge: (entry: E) => boolean;
		isNested: (entry: E) => boolean;
		dialogTarget: (entityId: string, entry: E, rawOpenDoc: D | null) => AccountDocumentTarget;
	};

	/**
	 * Every verified difference between the customer and supplier panels, as
	 * typed fields: copy, DOM ids, wallet arrows, API calls, field names, and
	 * the oldest-first money helper. Nothing party-specific lives elsewhere.
	 */
	type PartyAdapter = {
		/** Operational document kind for charges (`sale` / `purchase`). */
		chargeDocKind: DocNumberKind;
		/** Catalog key for a charged document reference (`Sale` / `Purchase`). */
		chargeRef: MessagesKey;
		/** Catalog key for the cancelled amount on an open document (`Credited` / `Returned`). */
		cancelledLabel: MessagesKey;
		/** Catalog key for the badge of a nested reversing document. */
		nestedLabel: MessagesKey;
		/** Catalog plural pair for the open documents (`{count} open sale` / `… sales`). */
		openDocs: MessagesPluralKey;
		/** Catalog key for one open document's allocation input label. */
		allocationFor: MessagesKey;
		/** Catalog key for the balance hint when the account is in the party's favor. */
		negativeHint: MessagesKey;
		/** Catalog key for the balance hint when the party owes the business. */
		positiveHint: MessagesKey;
		loadErrorFallback: MessagesKey;
		primary: {
			action: MessagesKey;
			submit: MessagesKey;
			methodId: string;
			amountId: string;
			referenceId: string;
			noteId: string;
			notePlaceholder: MessagesKey;
			allocateHeading: MessagesKey;
			emptyOpenDocs: MessagesKey;
			successHeading: MessagesKey;
			errorFallback: MessagesKey;
			refreshFallback: MessagesKey;
			/** Wallet flow arrow on the primary method select. */
			walletArrow: string;
		};
		refund: {
			methodId: string;
			amountId: string;
			referenceId: string;
			noteId: string;
			notePlaceholder: MessagesKey;
			/** Wallet flow arrow on the refund method select. */
			walletArrow: string;
		};
		loadAccount: (id: string, limit: number, offset: number) => Promise<PanelAccount>;
		allocateOldest: (cents: bigint, openDocs: OpenDocument[]) => Record<string, string>;
		recordPrimary: (id: string, body: PrimarySubmitBody) => Promise<RecordedOutcome>;
		recordRefund: (id: string, body: RefundSubmitBody) => Promise<RecordedOutcome>;
	};

	const CUSTOMER_ENTRY: EntryAdapter<AccountStatementEntry, OutstandingSale> = {
		// The wire value picks the catalog key; the catalog owns the visible word.
		label: (entry) => {
			const key = labelKey(CUSTOMER_ENTRY_LABEL, entry.kind);
			return key ? t(key) : entry.kind;
		},
		docKind: (entry) => customerStatementDocKind(entry.kind, entry),
		chargeDocId: (entry) => entry.sale_id ?? null,
		nestedRefId: (entry) => entry.credit_note_id ?? entry.debit_note_id ?? null,
		saleDocNumber: (entry) => entry.sale_doc_number ?? null,
		isCharge: (entry) => entry.kind === 'sale_charge',
		isNested: (entry) =>
			entry.kind === 'credit_note' ||
			entry.kind === 'debit_note' ||
			entry.kind === 'price_credit',
		dialogTarget: (customerId, entry, openSale) => ({
			party: 'customer',
			customerId,
			entry,
			openSale
		})
	};

	const SUPPLIER_ENTRY: EntryAdapter<SupplierAccountStatementEntry, OutstandingPurchase> = {
		// The wire value picks the catalog key; the catalog owns the visible word.
		label: (entry) => {
			const key = labelKey(SUPPLIER_ENTRY_LABEL, entry.kind);
			return key ? t(key) : entry.kind;
		},
		docKind: (entry) => supplierStatementDocKind(entry.kind, entry),
		chargeDocId: (entry) => entry.purchase_id ?? null,
		nestedRefId: (entry) => entry.purchase_return_id ?? null,
		saleDocNumber: () => null,
		isCharge: (entry) => entry.kind === 'purchase_charge',
		isNested: (entry) => entry.kind === 'purchase_return',
		dialogTarget: (supplierId, entry, openPurchase) => ({
			party: 'supplier',
			supplierId,
			entry,
			openPurchase
		})
	};

	/**
	 * Build a unified balance ledger: each charge carries its live open document
	 * and nests any associated reversing documents right underneath it, while
	 * the remaining entries appear inline. Every party-specific name (kinds,
	 * ids, labels, dialog targets) arrives through the entry adapter.
	 */
	function buildLedgerItems<E extends EntrySource, D>(
		entityId: string,
		entries: E[],
		openByChargeId: Map<string, { doc: OpenDocument; raw: D }>,
		entryAdapter: EntryAdapter<E, D>
	): LedgerItem[] {
		const chargeIds = new Set<string>();
		const nestedByCharge = new Map<string, E[]>();
		for (const entry of entries) {
			const chargeDocId = entryAdapter.chargeDocId(entry);
			if (!chargeDocId) continue;
			if (entryAdapter.isCharge(entry)) chargeIds.add(chargeDocId);
			if (entryAdapter.isNested(entry)) {
				const list = nestedByCharge.get(chargeDocId) ?? [];
				list.push(entry);
				nestedByCharge.set(chargeDocId, list);
			}
		}

		function panelEntry(entry: E, rawOpenDoc: D | null): PanelEntry {
			return {
				id: entry.id,
				amount: entry.amount,
				running_balance: entry.running_balance,
				created_at: entry.created_at,
				note: entry.note ?? null,
				referenceNumber: entry.reference_number ?? null,
				operator: entry.operator ?? null,
				label: entryAdapter.label(entry),
				docKind: entryAdapter.docKind(entry),
				docNumber: entry.doc_number ?? null,
				refId: entryAdapter.isCharge(entry)
					? entryAdapter.chargeDocId(entry)
					: entryAdapter.isNested(entry)
						? entryAdapter.nestedRefId(entry)
						: null,
				isCharge: entryAdapter.isCharge(entry),
				isReversed: entry.is_reversed,
				saleDocNumber: entryAdapter.saleDocNumber(entry),
				dialogTarget: entryAdapter.dialogTarget(entityId, entry, rawOpenDoc)
			};
		}

		const items: LedgerItem[] = [];
		for (const entry of entries) {
			const chargeDocId = entryAdapter.chargeDocId(entry);
			// Nested beneath the matching charge entry instead of duplicated.
			if (chargeDocId && entryAdapter.isNested(entry) && chargeIds.has(chargeDocId)) continue;
			if (chargeDocId && entryAdapter.isCharge(entry)) {
				const open = openByChargeId.get(chargeDocId) ?? null;
				const openDoc = open?.doc ?? null;
				const rawOpenDoc = open?.raw ?? null;
				items.push({
					entry: panelEntry(entry, rawOpenDoc),
					openDoc,
					nested: [...(nestedByCharge.get(chargeDocId) ?? [])]
						.reverse()
						.map((nested) => panelEntry(nested, rawOpenDoc))
				});
				continue;
			}
			items.push({ entry: panelEntry(entry, null), openDoc: null, nested: [] });
		}
		// The API already lists entries newest first (the running balance stays
		// chronological); the nested reversing documents are attached here.
		return items;
	}

	/** Field normalisation for the customer statement: `outstanding_sales`,
	 * `sale_id`, `credit_note_id` become the party-neutral panel shapes. */
	function normalizeCustomerAccount(customerId: string, account: CustomerAccount): PanelAccount {
		const openBySale = new Map<string, { doc: OpenDocument; raw: OutstandingSale }>();
		const outstanding: OpenDocument[] = [];
		for (const sale of account.outstanding_sales) {
			const doc: OpenDocument = {
				id: sale.sale_id,
				docNumber: sale.doc_number ?? null,
				outstanding: sale.outstanding,
				allocated: sale.allocated,
				cancelled: sale.cancelled,
				completed_at: sale.completed_at,
				due_date: sale.due_date ?? null
			};
			openBySale.set(sale.sale_id, { doc, raw: sale });
			outstanding.push(doc);
		}
		return {
			balance: account.balance,
			available_credit: account.available_credit,
			outstanding_total: account.outstanding_total,
			entries_total: account.entries_total,
			pageEntries: account.entries.length,
			outstanding,
			pending_price_update_total: account.pending_price_update_total,
			pending_price_updates: account.pending_price_updates,
			items: buildLedgerItems(customerId, account.entries, openBySale, CUSTOMER_ENTRY)
		};
	}

	/** Field normalisation for the supplier statement: `outstanding_purchases`,
	 * `purchase_id`, `purchase_return_id` become the party-neutral panel shapes. */
	function normalizeSupplierAccount(supplierId: string, account: SupplierAccount): PanelAccount {
		const openByPurchase = new Map<string, { doc: OpenDocument; raw: OutstandingPurchase }>();
		const outstanding: OpenDocument[] = [];
		for (const purchase of account.outstanding_purchases) {
			const doc: OpenDocument = {
				id: purchase.purchase_id,
				docNumber: purchase.doc_number ?? null,
				outstanding: purchase.outstanding,
				allocated: purchase.allocated,
				cancelled: purchase.cancelled,
				completed_at: purchase.completed_at,
				due_date: purchase.due_date ?? null
			};
			openByPurchase.set(purchase.purchase_id, { doc, raw: purchase });
			outstanding.push(doc);
		}
		return {
			balance: account.balance,
			available_credit: account.available_credit,
			outstanding_total: account.outstanding_total,
			entries_total: account.entries_total,
			pageEntries: account.entries.length,
			outstanding,
			pending_price_update_total: '0.00',
			pending_price_updates: [],
			items: buildLedgerItems(supplierId, account.entries, openByPurchase, SUPPLIER_ENTRY)
		};
	}

	const CUSTOMER_ADAPTER: PartyAdapter = {
		chargeDocKind: 'sale',
		chargeRef: 'account.saleRef',
		cancelledLabel: 'account.credited',
		nestedLabel: 'account.creditNote',
		openDocs: 'account.customer.openDocs',
		allocationFor: 'account.customer.allocationFor',
		negativeHint: 'account.customer.negativeHint',
		positiveHint: 'account.customer.positiveHint',
		loadErrorFallback: 'account.customer.loadFailed',
		primary: {
			action: 'account.customer.action',
			submit: 'account.customer.submit',
			methodId: 'receipt-method',
			amountId: 'receipt-amount',
			referenceId: 'receipt-reference',
			noteId: 'receipt-note',
			notePlaceholder: 'account.customer.notePlaceholder',
			allocateHeading: 'account.customer.allocateHeading',
			emptyOpenDocs: 'account.customer.emptyOpenDocs',
			successHeading: 'account.customer.successHeading',
			errorFallback: 'account.customer.errorFallback',
			refreshFallback: 'account.customer.refreshFallback',
			walletArrow: '→'
		},
		refund: {
			methodId: 'customer-refund-method',
			amountId: 'customer-refund-amount',
			referenceId: 'customer-refund-reference',
			noteId: 'customer-refund-note',
			notePlaceholder: 'account.customer.refundNotePlaceholder',
			walletArrow: '←'
		},
		loadAccount: async (id, limit, offset) =>
			normalizeCustomerAccount(
				id,
				await api.getCustomerAccount(id, { limit, offset, order: 'newest_first' })
			),
		allocateOldest: (cents, openDocs) =>
			allocateOldestFirst(
				cents,
				openDocs.map((doc) => ({
					sale_id: doc.id,
					outstanding: doc.outstanding,
					completed_at: doc.completed_at
				}))
			),
		recordPrimary: (id, body) =>
			api.collectCustomerReceipt(id, {
				payment_method_id: body.payment_method_id,
				amount: body.amount,
				allocations: body.allocations.map((allocation) => ({
					sale_id: allocation.docId,
					amount: allocation.amount
				})),
				reference_number: body.reference_number,
				note: body.note,
				idempotency_key: body.idempotency_key,
				apply_price_updates: body.apply_price_updates,
				expected_price_adjustment_total: body.expected_price_adjustment_total
			}),
		recordRefund: (id, body) => api.refundCustomerCredit(id, body)
	};

	const SUPPLIER_ADAPTER: PartyAdapter = {
		chargeDocKind: 'purchase',
		chargeRef: 'account.purchaseRef',
		cancelledLabel: 'account.returned',
		nestedLabel: 'account.purchaseReturn',
		openDocs: 'account.supplier.openDocs',
		allocationFor: 'account.supplier.allocationFor',
		negativeHint: 'account.supplier.negativeHint',
		positiveHint: 'account.supplier.positiveHint',
		loadErrorFallback: 'account.supplier.loadFailed',
		primary: {
			action: 'account.supplier.action',
			submit: 'account.supplier.submit',
			methodId: 'supplier-payment-method',
			amountId: 'supplier-payment-amount',
			referenceId: 'supplier-payment-reference',
			noteId: 'supplier-payment-note',
			notePlaceholder: 'account.supplier.notePlaceholder',
			allocateHeading: 'account.supplier.allocateHeading',
			emptyOpenDocs: 'account.supplier.emptyOpenDocs',
			successHeading: 'account.supplier.successHeading',
			errorFallback: 'account.supplier.errorFallback',
			refreshFallback: 'account.supplier.refreshFallback',
			walletArrow: '←'
		},
		refund: {
			methodId: 'supplier-refund-method',
			amountId: 'supplier-refund-amount',
			referenceId: 'supplier-refund-reference',
			noteId: 'supplier-refund-note',
			notePlaceholder: 'account.supplier.refundNotePlaceholder',
			walletArrow: '→'
		},
		loadAccount: async (id, limit, offset) =>
			normalizeSupplierAccount(
				id,
				await api.getSupplierAccount(id, { limit, offset, order: 'newest_first' })
			),
		allocateOldest: (cents, openDocs) =>
			allocatePurchasesOldestFirst(
				cents,
				openDocs.map((doc) => ({
					purchase_id: doc.id,
					outstanding: doc.outstanding,
					completed_at: doc.completed_at
				}))
			),
		recordPrimary: (id, body) =>
			api.recordSupplierPayment(id, {
				payment_method_id: body.payment_method_id,
				amount: body.amount,
				allocations: body.allocations.map((allocation) => ({
					purchase_id: allocation.docId,
					amount: allocation.amount
				})),
				reference_number: body.reference_number,
				note: body.note,
				idempotency_key: body.idempotency_key
			}),
		recordRefund: (id, body) => api.refundSupplierCredit(id, body)
	};

	const adapter = $derived(party === 'customer' ? CUSTOMER_ADAPTER : SUPPLIER_ADAPTER);

	const STATEMENT_PAGE_SIZE = 100;

	let activeForm = $state<ActiveForm>(null);
	let selectedDoc = $state<AccountDocumentTarget | null>(null);
	let unpaidSalesDialogOpen = $state(false);
	let loading = $state(false);
	let loadError = $state<string | null>(null);
	let account = $state<PanelAccount | null>(null);
	let statementPage = $state(1);
	let methods = $state<PaymentMethod[]>([]);
	let submitting = $state(false);
	let lastOutcome = $state<ActionOutcome | null>(null);
	let callerRole = $state<Role | null>(null);
	let pricePreview = $state<CustomerPriceUpdatePreview | null>(null);
	let collectionStep = $state<1 | 2>(2);
	let applyPriceUpdates = $state(true);
	let amountEdited = $state(false);
	let emitKey = $state<string | null>(null);

	// --- Primary form state (customer receipt / supplier payment) ---
	let paymentMethodId = $state('');
	let amount = $state('');
	let referenceNumber = $state('');
	let note = $state('');
	let allocations = $state<Record<string, string>>({});
	let manualAllocations = $state(false);
	let primaryError = $state<string | null>(null);

	// --- Credit refund form state ---
	let refundPaymentMethodId = $state('');
	let refundAmount = $state('');
	let refundReferenceNumber = $state('');
	let refundNote = $state('');
	let refundError = $state<string | null>(null);

	// One idempotency key per intended receipt or payment and one per credit
	// refund, kept across failures for identical retries and cleared whenever
	// form inputs change or after a successful POST.
	let idempotencyKey: string | null = null;
	let refundIdempotencyKey: string | null = null;
	let loadedEntityId: string | null = null;
	let loadSeq = 0;

	$effect(() => {
		void [
			paymentMethodId,
			amount,
			referenceNumber,
			note,
			manualAllocations,
			...Object.entries(allocations)
		];
		idempotencyKey = null;
	});

	$effect(() => {
		void [refundPaymentMethodId, refundAmount, refundReferenceNumber, refundNote];
		refundIdempotencyKey = null;
	});

	const displayBalance = $derived(account?.balance ?? balance);
	const displayCredit = $derived(account?.available_credit ?? availableCredit);
	const selectedMethod = $derived(methods.find((m) => m.id === paymentMethodId) ?? null);
	const selectedRefundMethod = $derived(
		methods.find((m) => m.id === refundPaymentMethodId) ?? null
	);
	const amountCents = $derived(amount.trim() === '' ? null : parseCents(amount));
	const amountError = $derived.by(() => {
		if (amount.trim() === '') return null;
		if (amountCents === null) return t('validation.decimal', { decimals: 2 });
		if (amountCents <= 0n) return t('account.amountPositive');
		return null;
	});
	const refundAmountCents = $derived(refundAmount.trim() === '' ? null : parseCents(refundAmount));
	const refundableCents = $derived(
		account ? maxRefundableCents(account.balance, account.available_credit) : 0n
	);
	const isOwner = $derived(callerRole === 'owner');
	const pendingSales = $derived.by<SalePriceUpdatePreview[]>(() => {
		if (party !== 'customer') return [];
		if (pricePreview) return pricePreview.sales;
		return (account?.pending_price_updates ?? []).map((sale) => ({
			sale_id: sale.sale_id,
			sale_doc_number: sale.sale_doc_number ?? null,
			due_date: null,
			base_outstanding: sale.open_outstanding,
			delta_total: sale.delta_total,
			updated_outstanding: sale.updated_outstanding,
			unpaid_ratio: sale.unpaid_ratio,
			items: sale.items
		}));
	});
	const effectivePreviewSales = $derived(
		pendingSales.map((sale) => ({
			sale_id: sale.sale_id,
			open_outstanding: sale.base_outstanding,
			delta_total: sale.delta_total,
			sale_doc_number: sale.sale_doc_number ?? null,
			unpaid_ratio: sale.unpaid_ratio,
			items: sale.items
		}))
	);
	const priceUpdatesEnabled = $derived(
		party === 'customer' &&
			(pricePreview?.enabled ?? currentSettings().unpaid_sale_price_update_enabled)
	);
	const allowWaive = $derived(
		pricePreview?.allow_waive ?? currentSettings().unpaid_sale_price_update_allow_waive
	);
	const canWaive = $derived(party === 'customer' && isOwner && priceUpdatesEnabled && allowWaive);
	const hasPriceUpdateFlow = $derived(
		party === 'customer' && priceUpdatesEnabled && pendingSales.length > 0
	);
	const pendingPriceTotalCents = $derived(
		account ? (parseCents(account.pending_price_update_total) ?? 0n) : 0n
	);
	const availableCreditCents = $derived(parseCents(displayCredit) ?? 0n);
	const balanceCents = $derived(parseCents(displayBalance) ?? 0n);
	const effectiveOpenDocs = $derived.by<OpenDocument[]>(() => {
		const docs = account?.outstanding ?? [];
		if (
			party !== 'customer' ||
			!priceUpdatesEnabled ||
			!applyPriceUpdates ||
			pendingSales.length === 0
		) {
			return docs;
		}
		const balances = effectiveOpenSaleBalances(effectivePreviewSales, true);
		if (balances.size === 0) return docs;
		return docs.map((doc) => {
			const value = balances.get(doc.id);
			return value === undefined ? doc : { ...doc, outstanding: formatCents(value) };
		});
	});
	const effectiveTotalCents = $derived(
		effectiveOpenDocs.reduce((sum, doc) => sum + (parseCents(doc.outstanding) ?? 0n), 0n)
	);
	const accountBaseTotalCents = $derived(
		(account?.outstanding ?? []).reduce((sum, doc) => sum + (parseCents(doc.outstanding) ?? 0n), 0n)
	);
	const pendingDeltaTotalCents = $derived(
		pendingSales.reduce((sum, sale) => sum + (parseCents(sale.delta_total) ?? 0n), 0n)
	);
	const pendingUpdatedBalanceCents = $derived(balanceCents + pendingPriceTotalCents);
	const applyToggleSummary = $derived.by(() => {
		if (applyPriceUpdates) {
			return t('account.priceUpdate.applySummary', {
				delta: signedMoney(formatCents(pendingDeltaTotalCents)),
				sales: tp('account.customer.openDocs', pendingSales.length),
				balance: formatMoney(effectiveTotalCents)
			});
		}
		return t('account.priceUpdate.skippedSummary', {
			balance: formatMoney(effectiveTotalCents)
		});
	});
	const allocationSummary = $derived.by(() => {
		let total = 0n;
		let invalid = false;
		const openDocs = effectiveOpenDocs;
		const openById = new Map<string, bigint>();
		for (const doc of openDocs) {
			openById.set(doc.id, parseCents(doc.outstanding) ?? 0n);
		}
		let openAfterManual = 0n;
		for (const [docId, raw] of Object.entries(allocations)) {
			const trimmed = raw.trim();
			if (!trimmed) continue;
			const parsed = parseCents(trimmed);
			if (parsed === null || parsed < 0n) {
				invalid = true;
				continue;
			}
			total += parsed;
			const open = openById.get(docId);
			if (open !== undefined) {
				openById.set(docId, open > parsed ? open - parsed : 0n);
			}
		}
		for (const remaining of openById.values()) {
			openAfterManual += remaining;
		}
		const overflow =
			amountCents !== null && amountCents > 0n && !invalid && total > amountCents
				? total - amountCents
				: 0n;
		const remainder =
			amountCents !== null && amountCents > 0n && !invalid && amountCents > total
				? amountCents - total
				: 0n;
		const autoFifo = remainder < openAfterManual ? remainder : openAfterManual;
		const creditSurplus = remainder > openAfterManual ? remainder - openAfterManual : 0n;
		return { total, invalid, overflow, autoFifo, creditSurplus };
	});
	const collectionPreviewTicket = $derived.by<ReceiptPreviewTicket | null>(() => {
		if (party !== 'customer' || activeForm !== 'primary' || !account) return null;
		if (hasPriceUpdateFlow && collectionStep === 1 && !applyPriceUpdates) return null;
		const applyingUpdates = hasPriceUpdateFlow && applyPriceUpdates;
		const paymentCents = amountCents !== null && amountCents > 0n ? amountCents : 0n;
		const explicitAllocations = effectiveOpenDocs.flatMap((doc) => {
			const raw = (allocations[doc.id] ?? '').trim();
			if (!raw) return [];
			const cents = parseCents(raw);
			if (cents === null || cents <= 0n) return [];
			return [{ sale_id: doc.id, amount: raw }];
		});
		const data = buildReceiptPreview({
			openSales: (account?.outstanding ?? []).map((doc) => ({
				sale_id: doc.id,
				doc_number: doc.docNumber,
				outstanding: doc.outstanding,
				completed_at: doc.completed_at
			})),
			previewSales: effectivePreviewSales,
			applyPriceUpdates: applyingUpdates,
			paymentCents,
			allocations: explicitAllocations
		});
		return {
			data,
			customerName: customerName ?? t('common.customer'),
			receiptDocNumber: null,
			debitNoteNumbers: [],
			methodLabel: selectedMethod
				? `${selectedMethod.name} ${adapter.primary.walletArrow} ${selectedMethod.wallet_name}`
				: null,
			note: note.trim() || null,
			paid: false
		};
	});

	function customerBalanceLabel(value: string): string {
		const cents = parseCents(value) ?? 0n;
		if (cents < 0n) return t('account.balance.inFavor');
		if (cents === 0n) return t('account.balance.settled');
		return t('account.balance.owes');
	}

	function balanceHint(value: string): string {
		if (value.startsWith('-')) return t(adapter.negativeHint);
		if (value === '0.00' || value === '0') return t('account.settled');
		return t(adapter.positiveHint);
	}

	function isPartiallyPaid(doc: OpenDocument): boolean {
		const allocated = parseCents(doc.allocated) ?? 0n;
		return allocated > 0n;
	}

	function isNonZero(value: string): boolean {
		const cents = parseCents(value);
		return cents !== null && cents !== 0n;
	}

	/** The ledger's sign rule on screen: a movement keeps its sign, money is grouped. */
	function signedMoney(value: string): string {
		const formatted = formatMoney(value);
		return formatted.startsWith('-') || formatted.startsWith('+') ? formatted : `+${formatted}`;
	}

	function failure(error: unknown, fallback: MessagesKey): string {
		if (error instanceof ApiError) {
			return error.problem?.detail ?? t('account.serverRejected', { status: error.status });
		}
		return t(fallback);
	}

	/** Plain-HTTP-safe idempotency key (LAN/tailnet may lack `crypto.randomUUID`). */
	function newIdempotencyKey(): string {
		if (typeof crypto.randomUUID === 'function') return crypto.randomUUID();

		const bytes = new Uint8Array(16);
		if (typeof crypto.getRandomValues === 'function') {
			crypto.getRandomValues(bytes);
			return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
		}

		return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
	}

	function resetPrimaryForm() {
		amount = '';
		referenceNumber = '';
		note = '';
		allocations = {};
		manualAllocations = false;
		amountEdited = false;
		applyPriceUpdates = true;
		collectionStep = 2;
		emitKey = null;
		primaryError = null;
		idempotencyKey = null;
	}

	function resetRefundForm() {
		refundAmount = '';
		refundReferenceNumber = '';
		refundNote = '';
		refundError = null;
		refundIdempotencyKey = null;
	}

	function toggleForm(next: Exclude<ActiveForm, null>) {
		activeForm = activeForm === next ? null : next;
		if (activeForm === 'primary') {
			manualAllocations = false;
			primaryError = null;
			amountEdited = false;
			applyPriceUpdates = true;
			collectionStep = hasPriceUpdateFlow ? 1 : 2;
		}
	}

	function goToPaymentStep() {
		collectionStep = 2;
		manualAllocations = false;
		if (!amountEdited) {
			amount = effectiveTotalCents > 0n ? formatCents(effectiveTotalCents) : '';
		}
	}

	function backToReviewStep() {
		collectionStep = 1;
	}

	function fillUpdatedTotal() {
		amount = effectiveTotalCents > 0n ? formatCents(effectiveTotalCents) : '';
		amountEdited = false;
		manualAllocations = false;
	}

	onMount(() => {
		let cancelled = false;
		if (party === 'customer') {
			api
				.me()
				.then((user) => {
					if (!cancelled) callerRole = user.role;
				})
				.catch(() => {
					if (!cancelled) callerRole = null;
				});
		}
		return () => {
			cancelled = true;
		};
	});

	onDestroy(() => {
		onCollectionPreviewChange?.(null);
	});

	$effect(() => {
		onCollectionPreviewChange?.(collectionPreviewTicket);
	});

	const statementLastPage = $derived(
		account ? Math.max(1, Math.ceil(account.entries_total / STATEMENT_PAGE_SIZE)) : 1
	);
	const statementRange = $derived.by(() => {
		if (!account || account.entries_total === 0) return '';
		const from = (statementPage - 1) * STATEMENT_PAGE_SIZE + 1;
		const to = (statementPage - 1) * STATEMENT_PAGE_SIZE + account.pageEntries;
		return t('account.range', { from, to, total: account.entries_total });
	});

	async function loadAccount(id: string, requestedPage?: number) {
		const seq = ++loadSeq;
		loading = true;
		loadError = null;
		try {
			if (requestedPage !== undefined) {
				const targetPage = Math.max(1, requestedPage);
				const nextAccount = await adapter.loadAccount(
					id,
					STATEMENT_PAGE_SIZE,
					(targetPage - 1) * STATEMENT_PAGE_SIZE
				);
				if (seq !== loadSeq) return;
				account = nextAccount;
				statementPage = targetPage;
				return;
			}

			// The ledger opens on its newest entry in a single request: the server
			// pages from the end, so there is no second round-trip to reach it.
			const [nextAccount, nextMethods, nextPricePreview] = await Promise.all([
				adapter.loadAccount(id, STATEMENT_PAGE_SIZE, 0),
				api.listPaymentMethods(),
				party === 'customer'
					? api.getCustomerPriceUpdatePreview(id).catch(() => null)
					: Promise.resolve(null)
			]);
			if (seq !== loadSeq) return;

			account = nextAccount;
			statementPage = 1;
			// A method on a deactivated wallet is no longer a way to take money.
			methods = nextMethods.filter((m) => m.is_active && m.wallet_is_active);
			if (party === 'customer') pricePreview = nextPricePreview;
		} catch (error) {
			if (seq !== loadSeq) return;
			loadError = failure(error, adapter.loadErrorFallback);
		} finally {
			if (seq === loadSeq) loading = false;
		}
	}

	$effect(() => {
		const id = entityId;
		// Only reset active form, banner, and inputs when switching to a different
		// account — `onMutated()` refreshes the parent entity object with
		// the same id and must not close the operator's active form.
		if (id === loadedEntityId) return;
		loadedEntityId = id;
		activeForm = null;
		selectedDoc = null;
		unpaidSalesDialogOpen = false;
		account = null;
		pricePreview = null;
		statementPage = 1;
		lastOutcome = null;
		paymentMethodId = '';
		refundPaymentMethodId = '';
		resetPrimaryForm();
		resetRefundForm();
		void loadAccount(id);
	});

	$effect(() => {
		if (activeForm !== 'primary' || !hasPriceUpdateFlow) return;
		if (amountEdited) return;
		amount = effectiveTotalCents > 0n ? formatCents(effectiveTotalCents) : '';
	});

	$effect(() => {
		if (manualAllocations || activeForm !== 'primary' || !account) return;
		const cents = amountCents;
		allocations =
			cents !== null && cents > 0n ? adapter.allocateOldest(cents, effectiveOpenDocs) : {};
	});

	function prefillOldestFirst() {
		manualAllocations = false;
		if (!account || amountCents === null || amountCents <= 0n) {
			allocations = {};
			return;
		}
		allocations = adapter.allocateOldest(amountCents, effectiveOpenDocs);
	}

	function clearAllocations() {
		manualAllocations = true;
		allocations = {};
	}

	function fillMaxRefund() {
		if (refundableCents <= 0n) return;
		refundAmount = formatCents(refundableCents);
	}

	async function submitPrimary(event: SubmitEvent) {
		event.preventDefault();
		if (hasPriceUpdateFlow && collectionStep === 1) return;
		if (submitting || !selectedMethod || amountCents === null || amountCents <= 0n) return;

		primaryError = null;
		lastOutcome = null;

		// A comma is a decimal separator in `es` (S8): the amount and every manual
		// allocation are canonicalized before the request, and a value that breaks
		// the rule states it instead of reaching the server as a 422.
		const normalizedAmount = normalizeDecimalInput(amount, 2);
		if (normalizedAmount === null) {
			primaryError = t('validation.decimal', { decimals: 2 });
			return;
		}
		const openDocIds = new Set(effectiveOpenDocs.map((doc) => doc.id));
		const allocationList: { docId: string; amount: string }[] = [];
		for (const [docId, raw] of Object.entries(allocations)) {
			const trimmed = raw.trim();
			if (!openDocIds.has(docId) || !trimmed) continue;
			const normalized = normalizeDecimalInput(trimmed, 2);
			if (normalized === null) {
				primaryError = t('validation.decimal', { decimals: 2 });
				return;
			}
			const parsed = parseCents(normalized);
			if (parsed !== null && parsed === 0n) continue;
			allocationList.push({ docId, amount: normalized });
		}

		const applyingUpdates = party === 'customer' && hasPriceUpdateFlow && applyPriceUpdates;
		let applyPriceUpdatesPayload: boolean | undefined;
		let expectedPriceAdjustmentTotal: string | undefined;
		if (party === 'customer' && hasPriceUpdateFlow) {
			if (applyingUpdates) {
				const expected = computeTouchedPriceUpdates({
					amount: normalizedAmount,
					allocations: allocationList.map((allocation) => ({
						sale_id: allocation.docId,
						amount: allocation.amount
					})),
					openSales: (account?.outstanding ?? []).map((doc) => ({
						sale_id: doc.id,
						outstanding: doc.outstanding,
						completed_at: doc.completed_at
					})),
					previewSales: pendingSales.map((sale) => ({
						sale_id: sale.sale_id,
						delta_total: sale.delta_total
					}))
				});
				applyPriceUpdatesPayload = true;
				expectedPriceAdjustmentTotal = expected.expectedAdjustmentTotal;
			} else {
				applyPriceUpdatesPayload = false;
			}
		}

		submitting = true;
		let recorded: RecordedOutcome;
		try {
			idempotencyKey ??= newIdempotencyKey();
			recorded = await adapter.recordPrimary(entityId, {
				payment_method_id: selectedMethod.id,
				amount: normalizedAmount,
				allocations: allocationList,
				reference_number: optionalTrimmed(referenceNumber),
				note: note.trim() || undefined,
				idempotency_key: idempotencyKey,
				apply_price_updates: applyPriceUpdatesPayload,
				expected_price_adjustment_total: expectedPriceAdjustmentTotal
			});
		} catch (error) {
			// Keep the idempotency key so a retry replays this intended movement.
			primaryError = failure(error, adapter.primary.errorFallback);
			submitting = false;
			if (error instanceof ApiError && error.status === 409 && hasPriceUpdateFlow) {
				try {
					await Promise.all([loadAccount(entityId), onMutated()]);
				} catch {
					// Keep the drift message on screen even if the refresh fails.
				}
			}
			return;
		}

		// Clear the key and form before refreshing so a refresh failure cannot
		// invite a second POST for a movement that already landed.
		const outcomeDebitNotes = (recorded.emitted_debit_notes ?? []).map((note) => ({
			id: note.id,
			docNumber: note.doc_number,
			saleId: note.sale_id ?? null,
			saleDocNumber: note.sale_doc_number ?? null
		}));
		lastOutcome = {
			heading: adapter.primary.successHeading,
			balance: recorded.balance,
			available_credit: recorded.available_credit,
			docNumber: recorded.doc_number ?? null,
			receiptId: recorded.receipt_id ?? null,
			debitNotes: outcomeDebitNotes
		};
		if (hasPriceUpdateFlow) {
			activeForm = null;
			collectionStep = 2;
		}
		resetPrimaryForm();
		try {
			await Promise.all([loadAccount(entityId), onMutated()]);
		} catch (error) {
			loadError = failure(error, adapter.primary.refreshFallback);
		} finally {
			submitting = false;
		}
	}

	async function handleDebitNotesEmitted(result: EmitCustomerDebitNotesResponse) {
		const debitNotes = result.debit_notes.map((note) => ({
			id: note.id,
			docNumber: note.doc_number,
			saleId: note.sale_id ?? null,
			saleDocNumber: note.sale_doc_number ?? null
		}));
		activeForm = null;
		emitKey = null;
		try {
			await Promise.all([loadAccount(entityId), onMutated()]);
		} catch (error) {
			loadError = failure(error, adapter.primary.refreshFallback);
		}
		lastOutcome = {
			heading: 'account.priceUpdate.applied',
			balance: account?.balance ?? displayBalance,
			available_credit: account?.available_credit ?? displayCredit,
			docNumber: null,
			debitNotes,
			debitNoteTotal: result.total_delta
		};
	}

	async function emitDebitNotesOnly() {
		if (
			party !== 'customer' ||
			!isOwner ||
			submitting ||
			!hasPriceUpdateFlow ||
			!applyPriceUpdates
		) {
			return;
		}
		primaryError = null;
		lastOutcome = null;
		submitting = true;
		try {
			const key = emitKey ?? newIdempotencyKey();
			emitKey = key;
			const result = await api.emitCustomerDebitNotes(
				entityId,
				{
					sale_ids: pendingSales.map((sale) => sale.sale_id),
					note: note.trim() || undefined
				},
				key
			);
			emitKey = null;
			const debitNotes = result.debit_notes.map((noteResult) => ({
				id: noteResult.id,
				docNumber: noteResult.doc_number,
				saleId: noteResult.sale_id ?? null,
				saleDocNumber: noteResult.sale_doc_number ?? null
			}));
			activeForm = null;
			try {
				await Promise.all([loadAccount(entityId), onMutated()]);
			} catch (error) {
				loadError = failure(error, adapter.primary.refreshFallback);
			}
			lastOutcome = {
				heading: 'account.priceUpdate.applied',
				balance: account?.balance ?? displayBalance,
				available_credit: account?.available_credit ?? displayCredit,
				docNumber: null,
				debitNotes,
				debitNoteTotal: result.total_delta
			};
		} catch (error) {
			primaryError = failure(error, 'account.priceUpdate.applyFailed');
			if (error instanceof ApiError && error.status === 409) {
				try {
					await Promise.all([loadAccount(entityId), onMutated()]);
				} catch {
					// Keep the server message even when the refresh fails.
				}
			}
		} finally {
			submitting = false;
		}
	}

	async function submitCreditRefund(event: SubmitEvent) {
		event.preventDefault();
		if (submitting || !selectedRefundMethod || !refundAmount.trim() || !refundNote.trim()) return;

		refundError = null;
		lastOutcome = null;

		// The same decimal rule as the receipt amount: the wire value is canonical.
		const normalizedAmount = normalizeDecimalInput(refundAmount, 2);
		if (normalizedAmount === null) {
			refundError = t('validation.decimal', { decimals: 2 });
			return;
		}

		submitting = true;
		let recorded: RecordedOutcome;
		try {
			refundIdempotencyKey ??= newIdempotencyKey();
			recorded = await adapter.recordRefund(entityId, {
				payment_method_id: selectedRefundMethod.id,
				amount: normalizedAmount,
				reference_number: optionalTrimmed(refundReferenceNumber),
				note: refundNote.trim(),
				idempotency_key: refundIdempotencyKey
			});
		} catch (error) {
			// Keep the idempotency key so a retry replays this intended refund.
			refundError = failure(error, 'account.refundFailed');
			submitting = false;
			return;
		}

		// Clear the key and form before refreshing so a refresh failure cannot
		// invite a second POST for a refund that already landed.
		lastOutcome = {
			heading: 'account.refundRecorded',
			balance: recorded.balance,
			available_credit: recorded.available_credit,
			docNumber: recorded.doc_number ?? null
		};
		resetRefundForm();
		try {
			await Promise.all([loadAccount(entityId), onMutated()]);
		} catch (error) {
			refundError = failure(error, 'account.refundRefreshFailed');
		} finally {
			submitting = false;
		}
	}
</script>

<!-- Unified balance card (customer) / balance + credit cards (supplier) + actions -->
<section class="grid min-w-0 grid-cols-1 gap-3 border-b border-border px-4 pb-4">
	{#if party === 'customer'}
		<div class="grid min-w-0 grid-cols-1 gap-2.5 rounded-lg border border-border bg-card p-3">
			<div class="flex flex-wrap items-start justify-between gap-3">
				<div>
					<div class="text-xs text-muted-foreground">{t('common.balance')}</div>
					<div class="mt-0.5 text-2xl font-semibold tracking-tight tabular-nums">
						{formatMoney(displayBalance)}
					</div>
					<div class="mt-1 flex flex-wrap items-center gap-1.5 text-[11px] text-muted-foreground">
						<Badge
							variant={balanceCents < 0n ? 'outline' : balanceCents === 0n ? 'secondary' : 'destructive'}
							class="text-[11px]"
						>
							{customerBalanceLabel(displayBalance)}
						</Badge>
						{#if balanceCents < 0n}
							<span>{t('account.balance.inFavorNote')}</span>
						{/if}
					</div>
				</div>
				<Button
					type="button"
					size="sm"
					variant="outline"
					data-slot="unpaid-sales-trigger"
					disabled={loading || !account || account.outstanding.length === 0}
					onclick={() => (unpaidSalesDialogOpen = true)}
				>
					{account && account.outstanding.length > 0
						? t('account.unpaidSales.buttonWithCount', {
								count: account.outstanding.length
							})
						: t('account.unpaidSales.button')}
				</Button>
			</div>
			{#if pendingPriceTotalCents !== 0n}
				<div
					class="flex min-w-0 flex-wrap items-start gap-2 rounded-md border border-warn/45 bg-warn/12 px-2.5 py-2 text-xs leading-snug"
					data-tone="warn"
				>
					<span class="mt-1 size-2 shrink-0 rounded-full bg-warn" aria-hidden="true"></span>
					<p class="min-w-0 break-words">
						{t('account.balance.pendingPriceUpdate', {
							delta: signedMoney(formatCents(pendingPriceTotalCents)),
							total: formatMoney(pendingUpdatedBalanceCents)
						})}
					</p>
				</div>
			{/if}
		</div>
	{:else}
		<div class="grid min-w-0 grid-cols-2 gap-3">
			<div class="rounded-lg border border-border bg-muted/30 p-3">
				<div class="text-xs text-muted-foreground">{t('common.balance')}</div>
				<div class="mt-0.5 text-xl font-semibold tracking-tight tabular-nums">
					{formatMoney(displayBalance)}
				</div>
				<div class="text-[11px] text-muted-foreground">{balanceHint(displayBalance)}</div>
			</div>
			<div class="rounded-lg border border-border bg-muted/30 p-3">
				<div class="text-xs text-muted-foreground">{t('account.availableCredit')}</div>
				<div class="mt-0.5 text-xl font-semibold tracking-tight tabular-nums">
					{formatMoney(displayCredit)}
				</div>
				<div class="text-[11px] text-muted-foreground">{t('account.advanceCredit')}</div>
			</div>
		</div>
	{/if}

	<div class="flex flex-wrap items-center gap-2" data-slot="account-actions">
		<Button
			type="button"
			size="sm"
			variant="default"
			aria-pressed={activeForm === 'primary'}
			class={cn(activeForm === 'primary' && 'ring-2 ring-ring')}
			onclick={() => toggleForm('primary')}
		>
			{t(adapter.primary.action)}
		</Button>
		{#if party === 'customer' && availableCreditCents > 0n}
			<Button
				type="button"
				size="sm"
				variant={activeForm === 'refund' ? 'secondary' : 'outline'}
				aria-pressed={activeForm === 'refund'}
				class={cn(activeForm === 'refund' && 'border-primary')}
				onclick={() => toggleForm('refund')}
			>
				{t('account.refundCredit')}
			</Button>
		{:else if party === 'supplier'}
			<Button
				type="button"
				size="sm"
				variant={activeForm === 'refund' ? 'secondary' : 'outline'}
				aria-pressed={activeForm === 'refund'}
				class={cn(activeForm === 'refund' && 'border-primary')}
				onclick={() => toggleForm('refund')}
			>
				{t('account.refundCredit')}
			</Button>
		{/if}
		{#if party === 'customer' && isOwner && priceUpdatesEnabled && pendingSales.length > 0}
			<Button
				type="button"
				size="sm"
				variant="outline"
				aria-pressed={activeForm === 'review'}
				class={cn(activeForm === 'review' && 'border-primary ring-2 ring-ring')}
				onclick={() => toggleForm('review')}
			>
				{t('account.updatePricesOnly')}
				<Badge
					variant="outline"
					class="border-warn/45 bg-warn/15 px-1.5 text-[10px] uppercase tracking-wide"
				>
					{t('enums.role.owner')}
				</Badge>
			</Button>
		{/if}
	</div>

	{#if loadError}
		<p class="text-sm text-destructive" role="alert">{loadError}</p>
	{/if}

	{#if lastOutcome}
		{@const outcomePayDocNumber = formatDocNumber('payment', lastOutcome.docNumber)}
		<div
			class="rounded-md border border-primary/40 bg-primary/10 px-3 py-2 text-xs"
			role="status"
		>
			<div class="flex flex-wrap items-center gap-x-2 gap-y-1">
				<strong>{t(lastOutcome.heading)}</strong>
				{#if outcomePayDocNumber}
					{#if lastOutcome.receiptId && party === 'customer'}
						<a
							href={buildPdfUrl(customerReceiptPdfPath(entityId, lastOutcome.receiptId), {
								lang: currentLocale()
							})}
							target="_blank"
							rel="noopener"
							class="font-mono font-medium underline-offset-2 hover:underline"
						>
							{outcomePayDocNumber}
						</a>
					{:else}
						<span class="font-mono font-medium tabular-nums">{outcomePayDocNumber}</span>
					{/if}
				{/if}
				{#if lastOutcome.debitNotes?.length}
					{#each lastOutcome.debitNotes as noteOutcome (noteOutcome.id)}
						{@const dnLabel = formatDocNumber('debit_note', noteOutcome.docNumber)}
						{#if dnLabel}
							<a
								href={buildPdfUrl(customerDebitNotePdfPath(entityId, noteOutcome.id), {
									lang: currentLocale()
								})}
								target="_blank"
								rel="noopener"
								title={t('account.debitNote')}
								class="font-mono font-medium underline-offset-2 hover:underline"
							>
								{dnLabel}
							</a>
						{/if}
					{/each}
				{/if}
				{#if lastOutcome.balance}
					<span>
						{t('common.balance')}:
						<span class="font-medium tabular-nums">{formatMoney(lastOutcome.balance)}</span>
					</span>
				{/if}
				{#if lastOutcome.available_credit}
					<span>
						· {t('account.availableCredit')}:
						<span class="font-medium tabular-nums">
							{formatMoney(lastOutcome.available_credit)}
						</span>
					</span>
				{/if}
				{#if lastOutcome.debitNoteTotal}
					<span class="font-medium tabular-nums">
						· {signedMoney(lastOutcome.debitNoteTotal)}
					</span>
				{/if}
			</div>
		</div>
	{/if}

	{#if activeForm === 'primary'}
		<form
			class="grid min-w-0 grid-cols-1 gap-3 rounded-lg border border-border bg-muted/20 p-3.5"
			onsubmit={submitPrimary}
		>
			{#if hasPriceUpdateFlow}
				<div
					class="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-muted/35 p-1.5"
				>
					<div
						class="flex min-w-0 flex-1 flex-wrap items-center gap-1.5"
						role="tablist"
						aria-label={t('account.collection.stepsLabel')}
					>
						<button
							type="button"
							role="tab"
							aria-selected={collectionStep === 1}
							class={cn(
								'flex min-w-0 items-center gap-2 rounded-md border px-2 py-1 text-left transition-colors',
								collectionStep === 1
									? 'border-border bg-card text-foreground shadow-xs'
									: 'border-transparent text-muted-foreground hover:text-foreground'
							)}
							onclick={backToReviewStep}
						>
							<span
								class={cn(
									'grid size-5 shrink-0 place-items-center rounded-full text-[10px] font-semibold',
									collectionStep === 1
										? 'bg-primary text-primary-foreground'
										: 'bg-muted text-muted-foreground'
								)}
								>1</span
							>
							<span class="truncate text-xs font-medium">{t('account.collection.reviewStep')}</span>
						</button>
						<span class="h-px min-w-2 flex-1 bg-border" aria-hidden="true"></span>
						<button
							type="button"
							role="tab"
							aria-selected={collectionStep === 2}
							class={cn(
								'flex min-w-0 items-center gap-2 rounded-md border px-2 py-1 text-left transition-colors',
								collectionStep === 2
									? 'border-border bg-card text-foreground shadow-xs'
									: 'border-transparent text-muted-foreground hover:text-foreground'
							)}
							onclick={goToPaymentStep}
						>
							<span
								class={cn(
									'grid size-5 shrink-0 place-items-center rounded-full text-[10px] font-semibold',
									collectionStep === 2
										? 'bg-primary text-primary-foreground'
										: collectionStep === 1
											? 'bg-primary/20 text-primary'
											: 'bg-muted text-muted-foreground'
								)}
								>2</span
							>
							<span class="truncate text-xs font-medium">{t('account.collection.paymentStep')}</span>
						</button>
					</div>
					<Button
						type="button"
						variant="ghost"
						size="xs"
						class="shrink-0"
						disabled={submitting}
						onclick={() => (activeForm = null)}
					>
						{t('common.close')}
					</Button>
				</div>
			{:else}
				<div class="flex items-center justify-between gap-2">
					<h3 class="text-sm font-semibold">{t(adapter.primary.action)}</h3>
					<Button
						type="button"
						variant="ghost"
						size="xs"
						disabled={submitting}
						onclick={() => (activeForm = null)}
					>
						{t('common.close')}
					</Button>
				</div>
			{/if}

			{#if hasPriceUpdateFlow && collectionStep === 1}
				<div class="grid min-w-0 grid-cols-1 gap-3">
					{#if canWaive}
						<label
							class="grid min-w-0 cursor-pointer grid-cols-[auto_minmax(0,1fr)] items-start gap-2.5 rounded-md border border-primary/35 bg-primary/[0.07] p-2.5"
						>
							<input
								type="checkbox"
								class="mt-0.5 size-4 accent-primary"
								bind:checked={applyPriceUpdates}
								disabled={submitting}
							/>
							<span class="grid min-w-0 grid-cols-1 gap-0.5">
								<span
									class="flex min-w-0 flex-wrap items-center gap-1.5 text-sm font-semibold leading-tight"
								>
									{t('account.priceUpdate.applyToggle')}
									<Badge
										variant="outline"
										class="border-warn/45 bg-warn/15 text-[10px] uppercase tracking-wide"
									>
										{t('enums.role.owner')}
									</Badge>
								</span>
								<span class="break-words text-xs text-muted-foreground">
									{applyToggleSummary}
								</span>
							</span>
						</label>
					{:else}
						<div
							class="grid min-w-0 grid-cols-[auto_minmax(0,1fr)] items-start gap-2.5 rounded-md border border-border bg-muted/40 p-2.5"
						>
							<input type="checkbox" class="mt-0.5 size-4 accent-primary" checked disabled />
							<span class="grid min-w-0 grid-cols-1 gap-0.5">
								<span class="break-words text-sm font-semibold leading-tight">
									{t('account.priceUpdate.applyToggle')}
								</span>
								<span class="break-words text-xs text-muted-foreground">
									{applyToggleSummary}
								</span>
							</span>
						</div>
					{/if}

					<div class="grid min-w-0 grid-cols-1 gap-2.5">
						{#each pendingSales as sale (sale.sale_id)}
							{@const percent = formatUnpaidPercent(sale.unpaid_ratio)}
							{@const updatedDue = applyPriceUpdates
								? sale.updated_outstanding
								: sale.base_outstanding}
							<article class="min-w-0 overflow-hidden rounded-md border border-border bg-background/60">
								<div class="flex min-w-0 items-start justify-between gap-3 p-2.5">
									<div class="min-w-0">
										<div class="flex flex-wrap items-center gap-1.5">
											<span class="font-mono text-xs font-semibold tabular-nums">
												{formatDocNumber('sale', sale.sale_doc_number) ??
													sale.sale_id.slice(0, 8)}
											</span>
											<Badge variant="secondary" class="text-[10px]">
												{t('account.priceUpdate.unpaidBadge', { percent })}
											</Badge>
											{#if sale.due_date}
												<span class="text-[11px] text-muted-foreground tabular-nums">
													{t('account.dueOn', {
														date: formatIsoDate(sale.due_date, currentLocale())
													})}
												</span>
											{/if}
										</div>
									</div>
									<div class="shrink-0 text-right">
										<div class="text-sm font-semibold tabular-nums">
											{formatMoney(updatedDue)}
										</div>
										<div
											class={cn(
												'text-[11px] font-semibold tabular-nums',
												applyPriceUpdates ? 'text-primary' : 'text-muted-foreground'
											)}
										>
											{applyPriceUpdates
												? signedMoney(sale.delta_total)
												: t('account.priceUpdate.notApplied')}
										</div>
									</div>
								</div>
								<ul class="border-t border-dashed border-border px-2.5">
									{#each sale.items as item (item.sale_item_id)}
										{@const qty = `${Number(item.net_quantity)}${item.unit_code ? ` ${item.unit_code}` : ''}`}
										<li class="flex items-baseline justify-between gap-3 py-1.5 text-xs">
											<span class="grid min-w-0 grid-cols-1 gap-0.5">
												<span class="break-words font-medium">{item.product_name}</span>
												<span class="text-[11px] text-muted-foreground tabular-nums">
													{#if percent === '100'}
														{t('account.priceUpdate.lineMeta', {
															quantity: qty,
															previous: formatMoney(item.previous_unit_price),
															new: formatMoney(item.new_unit_price)
														})}
													{:else}
														{t('account.priceUpdate.lineMetaUnpaid', {
															quantity: qty,
															unpaidPercent: percent,
															previous: formatMoney(item.previous_unit_price),
															new: formatMoney(item.new_unit_price)
														})}
													{/if}
												</span>
											</span>
											<span
												class={cn(
													'shrink-0 text-[11px] font-semibold tabular-nums',
													applyPriceUpdates ? 'text-primary' : 'text-muted-foreground'
												)}
											>
												{applyPriceUpdates
													? signedMoney(item.delta_amount)
													: t('account.priceUpdate.notApplied')}
											</span>
										</li>
									{/each}
								</ul>
								<div
									class="flex flex-wrap items-center justify-between gap-2 border-t border-border bg-muted/30 px-2.5 py-1.5 text-[11px] text-muted-foreground tabular-nums"
								>
									<span>
										{percent}% · {t('account.priceUpdate.baseDue', {
											amount: formatMoney(sale.base_outstanding)
										})}
									</span>
									<span>
										{t('account.priceUpdate.updatedDue')}
										<strong class="font-semibold text-foreground">
											{formatMoney(updatedDue)}
										</strong>
									</span>
								</div>
							</article>
						{/each}
					</div>

					<div class="flex flex-wrap items-center gap-2">
						<Button
							type="button"
							size="sm"
							class="min-w-0 flex-1"
							disabled={submitting}
							onclick={goToPaymentStep}
						>
							{t('account.collection.continueToPayment', {
								amount: formatMoney(effectiveTotalCents)
							})}
						</Button>
						{#if isOwner}
							<Button
								type="button"
								variant="ghost"
								size="sm"
								class="h-auto max-w-full whitespace-normal"
								disabled={submitting || !applyPriceUpdates}
								onclick={emitDebitNotesOnly}
							>
								{t('account.collection.emitDebitNoteOnly')}
							</Button>
						{/if}
					</div>

					{#if primaryError}
						<p class="text-sm text-destructive" role="alert">{primaryError}</p>
					{/if}
				</div>
			{:else}
				<div class="grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2">
					<div class="grid min-w-0 grid-cols-1 gap-1.5">
						<Label for={adapter.primary.methodId}>
							{hasPriceUpdateFlow
								? t('account.collection.paymentMethodWallet')
								: t('account.paymentMethod')}
						</Label>
						{#if methods.length === 0}
							<p class="text-xs text-destructive">
								{t('account.noMethods')}
								<a href="/settings/payments" class="text-primary underline"
									>{t('account.noMethodsLink')}</a
								>
								{t('account.noMethodsAfter')}
							</p>
						{:else}
							<Select.Root type="single" bind:value={paymentMethodId}>
								<Select.Trigger id={adapter.primary.methodId} class="w-full" disabled={submitting}>
									{selectedMethod?.name ?? t('account.chooseMethod')}
								</Select.Trigger>
								<Select.Content>
									{#each methods as method (method.id)}
										<Select.Item value={method.id} label={method.name}>
											{method.name}
											<span class="text-xs text-muted-foreground">
												{adapter.primary.walletArrow} {method.wallet_name}
											</span>
										</Select.Item>
									{/each}
								</Select.Content>
							</Select.Root>
						{/if}
					</div>

					<div class="grid min-w-0 grid-cols-1 gap-1.5">
						<div class="flex items-center justify-between gap-2">
							<Label for={adapter.primary.amountId}>{t('account.amount')}</Label>
							{#if hasPriceUpdateFlow}
								<Button
									type="button"
									variant="ghost"
									size="xs"
									disabled={submitting}
									onclick={fillUpdatedTotal}
								>
									{t('account.priceUpdate.updatedDue')}
								</Button>
							{/if}
						</div>
						<Input
							id={adapter.primary.amountId}
							type="text"
							inputmode="decimal"
							placeholder="0.00"
							bind:value={amount}
							oninput={() => (amountEdited = true)}
							required
							disabled={submitting}
							class="tabular-nums"
						/>
						{#if amountError}
							<p class="text-xs text-destructive" role="alert">{amountError}</p>
						{/if}
					</div>
				</div>

				<div class="grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2">
					<div class="grid min-w-0 grid-cols-1 gap-1.5">
						<Label for={adapter.primary.referenceId}>{t('account.referenceNumber')}</Label>
						<Input
							id={adapter.primary.referenceId}
							type="text"
							placeholder={t('account.referencePlaceholder')}
							bind:value={referenceNumber}
							maxlength={PAYMENT_REFERENCE_MAX_LENGTH}
							class="w-full min-w-0"
							disabled={submitting}
						/>
					</div>

					<div class="grid min-w-0 grid-cols-1 gap-1.5">
						<Label for={adapter.primary.noteId}>{t('common.note')}</Label>
						<Input
							id={adapter.primary.noteId}
							type="text"
							placeholder={t(adapter.primary.notePlaceholder)}
							bind:value={note}
							maxlength={240}
							class="w-full min-w-0"
							disabled={submitting}
						/>
					</div>
				</div>

				{#if account && effectiveOpenDocs.length > 0}
					<div class="grid min-w-0 grid-cols-1 gap-2">
						<div class="flex items-center justify-between gap-2">
							<span class="text-xs font-medium text-muted-foreground">
								{hasPriceUpdateFlow
									? t('account.collection.autoFifo')
									: t(adapter.primary.allocateHeading)}
							</span>
							<div class="flex gap-1.5">
								<Button
									type="button"
									variant="outline"
									size="xs"
									disabled={submitting || amountCents === null || amountCents <= 0n}
									onclick={prefillOldestFirst}
								>
									{t('account.oldestFirst')}
								</Button>
								<Button
									type="button"
									variant="ghost"
									size="xs"
									disabled={submitting}
									onclick={clearAllocations}
								>
									{t('common.clear')}
								</Button>
							</div>
						</div>

						<div class="grid min-w-0 grid-cols-1 gap-2 rounded-md border border-border bg-background/40 p-2.5">
							{#each effectiveOpenDocs as doc (doc.id)}
								{@const openDocNumber = formatDocNumber(adapter.chargeDocKind, doc.docNumber)}
								<div class="flex items-center justify-between gap-3 text-xs">
									<div class="min-w-0">
										{#if openDocNumber || isOverdueDate(doc.due_date, todayIso)}
											<div class="flex flex-wrap items-center gap-1.5">
												{#if openDocNumber}
													<span class="font-mono font-medium text-foreground tabular-nums">
														{openDocNumber}
													</span>
												{/if}
												{#if isOverdueDate(doc.due_date, todayIso)}
													<Badge variant="destructive" class="text-[11px]">
														{t('common.overdue')}
													</Badge>
												{/if}
											</div>
										{/if}
										<div class="text-muted-foreground">
											{formatDateTime(doc.completed_at)} · {t('account.due')}
											<span class="tabular-nums font-medium">{formatMoney(doc.outstanding)}</span>
											{#if doc.due_date}
												· {t('account.dueOn', { date: formatIsoDate(doc.due_date, currentLocale()) })}
											{/if}
										</div>
									</div>
									<Input
										type="text"
										inputmode="decimal"
										placeholder="0.00"
										aria-label={t(adapter.allocationFor, {
											when: formatDateTime(doc.completed_at),
											amount: formatMoney(doc.outstanding)
										})}
										class="h-8 w-28 text-right text-xs tabular-nums"
										disabled={submitting}
										value={allocations[doc.id] ?? ''}
										oninput={(e) => {
											manualAllocations = true;
											allocations[doc.id] = (e.target as HTMLInputElement).value;
										}}
									/>
								</div>
							{/each}
						</div>

						<div
							class="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground tabular-nums"
						>
							<span>
								{t('account.allocated', { amount: formatMoney(allocationSummary.total) })}
								{#if allocationSummary.autoFifo > 0n}
									· {t('account.autoOldestFirst', {
										amount: formatMoney(allocationSummary.autoFifo)
									})}
								{/if}
							</span>
							{#if amountCents !== null && amountCents > 0n && !allocationSummary.invalid}
								{#if allocationSummary.overflow > 0n}
									<span class="text-destructive">
										{t('account.exceedsAmount', {
											amount: formatMoney(allocationSummary.overflow)
										})}
									</span>
								{:else if allocationSummary.creditSurplus > 0n}
									<span>
										{t('account.availableCreditLine', {
											amount: formatMoney(allocationSummary.creditSurplus)
										})}
									</span>
								{:else if allocationSummary.autoFifo > 0n}
									<span>{t('account.remainingAutoAllocated')}</span>
								{:else}
									<span>
										{t('account.availableCreditLine', { amount: formatMoney(0n) })}
									</span>
								{/if}
							{/if}
						</div>
					</div>
				{:else if account}
					<p class="text-xs text-muted-foreground">{t(adapter.primary.emptyOpenDocs)}</p>
				{/if}

				{#if primaryError}
					<p class="text-sm text-destructive" role="alert">{primaryError}</p>
				{/if}

				<div class="flex flex-wrap items-center gap-2">
					{#if hasPriceUpdateFlow}
						<Button
							type="button"
							variant="outline"
							size="sm"
							disabled={submitting}
							onclick={backToReviewStep}
						>
							{t('account.collection.back')}
						</Button>
					{/if}
					<div class="flex flex-1 justify-end">
						<Button
							type="submit"
							size="sm"
							disabled={submitting || !selectedMethod || amountCents === null || amountCents <= 0n}
						>
							{submitting
								? t('account.recording')
								: hasPriceUpdateFlow
									? t('account.collection.confirmReceipt')
									: t(adapter.primary.submit)}
						</Button>
					</div>
				</div>
			{/if}
		</form>
	{:else if activeForm === 'review'}
		<CustomerPriceUpdateReview
			customerId={entityId}
			sales={pendingSales}
			onEmitted={handleDebitNotesEmitted}
			onClose={() => (activeForm = null)}
		/>
	{:else if activeForm === 'refund'}
		<form
			class="grid min-w-0 grid-cols-1 gap-3 rounded-lg border border-border bg-muted/20 p-3.5"
			onsubmit={submitCreditRefund}
		>
			<div class="flex items-center justify-between gap-2">
				<h3 class="text-sm font-semibold">{t('account.refundCredit')}</h3>
				<Button
					type="button"
					variant="ghost"
					size="xs"
					disabled={submitting}
					onclick={() => (activeForm = null)}
				>
					{t('common.close')}
				</Button>
			</div>

			{#if account}
				<div
					class="flex items-center justify-between gap-2 rounded-md border border-border bg-background/40 px-3 py-2 text-xs"
				>
					<div>
						<span class="text-muted-foreground">{t('account.refundableCredit')}</span>
						<span class="ml-1 font-medium tabular-nums">{formatMoney(refundableCents)}</span>
					</div>
					{#if refundableCents > 0n}
						<Button
							type="button"
							variant="outline"
							size="xs"
							disabled={submitting}
							onclick={fillMaxRefund}
						>
							{t('account.useFullCredit')}
						</Button>
					{/if}
				</div>
				{#if refundableCents === 0n}
					<p class="text-xs text-muted-foreground">
						{t('account.noRefundableCredit')}
					</p>
				{/if}
			{/if}

			<div class="grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2">
				<div class="grid min-w-0 grid-cols-1 gap-1.5">
					<Label for={adapter.refund.methodId}>{t('account.paymentMethod')}</Label>
					{#if methods.length === 0}
						<p class="text-xs text-destructive">
							{t('account.noMethods')}
							<a href="/settings/payments" class="text-primary underline"
								>{t('account.noMethodsLink')}</a
							>
							{t('account.noMethodsAfter')}
						</p>
					{:else}
						<Select.Root type="single" bind:value={refundPaymentMethodId}>
							<Select.Trigger id={adapter.refund.methodId} class="w-full" disabled={submitting}>
								{selectedRefundMethod?.name ?? t('account.chooseMethod')}
							</Select.Trigger>
							<Select.Content>
								{#each methods as method (method.id)}
									<Select.Item value={method.id} label={method.name}>
										{method.name}
										<span class="text-xs text-muted-foreground">
											{adapter.refund.walletArrow} {method.wallet_name}
										</span>
									</Select.Item>
								{/each}
							</Select.Content>
						</Select.Root>
					{/if}
				</div>

				<div class="grid min-w-0 grid-cols-1 gap-1.5">
					<Label for={adapter.refund.amountId}>{t('account.amount')}</Label>
					<Input
						id={adapter.refund.amountId}
						type="text"
						inputmode="decimal"
						placeholder="0.00"
						bind:value={refundAmount}
						required
						disabled={submitting}
						class="tabular-nums"
					/>
					{#if account && refundAmountCents !== null && refundAmountCents > refundableCents}
						<p class="text-xs text-destructive tabular-nums">
							{t('account.exceedsRefundable', { amount: formatMoney(refundableCents) })}
						</p>
					{/if}
				</div>
			</div>

			<div class="grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2">
				<div class="grid min-w-0 grid-cols-1 gap-1.5">
					<Label for={adapter.refund.referenceId}>{t('account.referenceNumber')}</Label>
					<Input
						id={adapter.refund.referenceId}
						type="text"
						placeholder={t('account.referencePlaceholder')}
						bind:value={refundReferenceNumber}
						maxlength={PAYMENT_REFERENCE_MAX_LENGTH}
						class="w-full min-w-0"
						disabled={submitting}
					/>
				</div>

				<div class="grid min-w-0 grid-cols-1 gap-1.5">
					<Label for={adapter.refund.noteId}>{t('common.note')}</Label>
					<Input
						id={adapter.refund.noteId}
						type="text"
						placeholder={t(adapter.refund.notePlaceholder)}
						bind:value={refundNote}
						required
						maxlength={240}
						class="w-full min-w-0"
						disabled={submitting}
					/>
				</div>
			</div>

			{#if refundError}
				<p class="text-sm text-destructive" role="alert">{refundError}</p>
			{/if}

			<div class="flex justify-end">
				<Button
					type="submit"
					size="sm"
					disabled={submitting ||
						!selectedRefundMethod ||
						!refundAmount.trim() ||
						!refundNote.trim()}
				>
					{submitting ? t('account.recording') : t('account.recordRefund')}
				</Button>
			</div>
		</form>
	{/if}
</section>

<!-- Unified balance ledger: charges (+ nested reversing documents), movements, refunds -->
<section class="grid min-w-0 grid-cols-1 gap-3 px-4 pb-6" data-slot="balance-ledger">
	<div class="flex flex-wrap items-center justify-between gap-2">
		<h3 class="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
			{t('account.ledger')}
			{#if account}
				({account.entries_total})
			{/if}
		</h3>
		{#if account && account.outstanding.length > 0}
			<span class="text-xs text-muted-foreground tabular-nums">
				{tp(adapter.openDocs, account.outstanding.length)} ·
				<strong class="font-medium text-foreground">{formatMoney(account.outstanding_total)}</strong>
				{t('account.dueSuffix')}
			</span>
		{/if}
	</div>

	{#if loading && !account}
		<p class="py-4 text-center text-sm text-muted-foreground">{t('account.loading')}</p>
	{:else if account && account.items.length === 0}
		<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
			{t('account.empty')}
		</div>
	{:else if account}
		<div class="grid min-w-0 grid-cols-1 gap-2">
			{#each account.items as item (item.entry.id)}
				{@const entryDocNumber = item.entry.docKind
					? formatDocNumber(item.entry.docKind, item.entry.docNumber)
					: null}
				<div class="overflow-hidden rounded-lg border border-border bg-muted/20">
					<button
						type="button"
						class="flex w-full cursor-pointer items-start justify-between gap-3 px-3.5 py-2.5 text-left transition-colors hover:bg-muted/50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
						data-ref={item.entry.refId}
						onclick={() => {
							selectedDoc = item.entry.dialogTarget;
						}}
					>
						<div class="min-w-0 grid grid-cols-1 gap-1">
							{#if item.entry.isCharge && item.entry.refId}
								<div class="flex flex-wrap items-center gap-1.5">
									<span class="text-xs font-medium">
										{t(adapter.chargeRef)}
									</span>
									{#if entryDocNumber}
										<span class="font-mono text-xs font-medium text-muted-foreground tabular-nums">
											{entryDocNumber}
										</span>
									{/if}
									{#if item.openDoc}
										{#if isPartiallyPaid(item.openDoc)}
											<Badge
												variant="outline"
												class="border-warn/40 bg-warn/10 text-[11px] text-warn"
											>
												{t('account.partiallyPaid')}
											</Badge>
										{:else}
											<Badge variant="secondary" class="text-[11px]">{t('account.unpaid')}</Badge>
										{/if}
										{#if isOverdueDate(item.openDoc.due_date, todayIso)}
											<Badge variant="destructive" class="text-[11px]">
												{t('common.overdue')}
											</Badge>
										{/if}
									{:else}
										<Badge variant="outline" class="text-[11px] text-muted-foreground">
											{t('account.settled')}
										</Badge>
									{/if}
									{#if item.entry.isReversed}
										<Badge variant="destructive" class="text-[11px]">
											{t('reversal.reversed')}
										</Badge>
									{/if}
								</div>
								<div class="text-xs text-muted-foreground tabular-nums">
									{formatDateTime(item.entry.created_at)}
									{#if item.entry.operator}
										· {item.entry.operator.display_name}
									{/if}
									{#if item.openDoc}
										· {t('account.due')}
										<span class="font-medium text-foreground">
											{formatMoney(item.openDoc.outstanding)}
										</span>
										{#if item.openDoc.due_date}
											· {t('account.dueOn', {
												date: formatIsoDate(item.openDoc.due_date, currentLocale())
											})}
										{/if}
										{#if isNonZero(item.openDoc.allocated)}
											· {t('account.paid')} {formatMoney(item.openDoc.allocated)}
										{/if}
										{#if isNonZero(item.openDoc.cancelled)}
											· {t(adapter.cancelledLabel)} {formatMoney(item.openDoc.cancelled)}
										{/if}
									{/if}
								</div>
							{:else}
								<div class="flex flex-wrap items-center gap-1.5">
									<Badge variant="outline" class="text-[11px]">
										{item.entry.label}
									</Badge>
									{#if entryDocNumber}
										<span class="font-mono text-xs font-medium text-foreground tabular-nums">
											{entryDocNumber}
										</span>
									{/if}
									{#if item.entry.saleDocNumber}
										<span class="text-[11px] text-muted-foreground">
											{t('account.saleRef')}
											<span class="font-mono font-medium tabular-nums">
												{formatDocNumber('sale', item.entry.saleDocNumber)}
											</span>
										</span>
									{/if}
									{#if item.entry.isReversed}
										<Badge variant="destructive" class="text-[11px]">
											{t('reversal.reversed')}
										</Badge>
									{/if}
									<span class="text-xs text-muted-foreground">
										{formatDateTime(item.entry.created_at)}{#if item.entry.operator} · {item.entry.operator.display_name}{/if}
									</span>
								</div>
								{#if item.entry.referenceNumber}
									<div class="font-mono text-xs text-muted-foreground [overflow-wrap:anywhere]">
										{t('common.reference')}: {item.entry.referenceNumber}
									</div>
								{/if}
								{#if item.entry.note}
									<div class="text-xs text-muted-foreground [overflow-wrap:anywhere]">
										{item.entry.note}
									</div>
								{/if}
							{/if}
						</div>

						<div class="flex shrink-0 items-center gap-2">
							<div class="text-right tabular-nums">
								<div
									class={cn(
										'text-sm font-medium',
										item.entry.amount.startsWith('-') && 'text-primary'
									)}
								>
									{signedMoney(item.entry.amount)}
								</div>
								<div class="text-[11px] text-muted-foreground">
									{t('account.runningBalance', {
										amount: formatMoney(item.entry.running_balance)
									})}
								</div>
							</div>
							<ChevronRightIcon class="size-4 text-muted-foreground/70" aria-hidden="true" />
						</div>
					</button>

					{#if item.nested.length > 0}
						<div class="grid min-w-0 grid-cols-1 border-t border-border bg-background/30">
							{#each item.nested as nested (nested.id)}
								{@const nestedDocNumber = nested.docKind
									? formatDocNumber(nested.docKind, nested.docNumber)
									: null}
								<button
									type="button"
									class="flex w-full cursor-pointer items-start justify-between gap-3 border-t border-border/60 px-3.5 py-2 text-left text-xs transition-colors first:border-t-0 hover:bg-muted/40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
									onclick={() => {
										selectedDoc = nested.dialogTarget;
									}}
								>
									<div class="flex min-w-0 flex-wrap items-center gap-1.5">
										<span class="font-mono text-muted-foreground" aria-hidden="true">↳</span>
										<Badge variant="outline" class="text-[10px]">{nested.label}</Badge>
										{#if nestedDocNumber}
											<span class="font-mono font-medium text-foreground tabular-nums">
												{nestedDocNumber}
											</span>
										{/if}
										{#if nested.saleDocNumber}
											<span class="font-mono text-[10px] text-muted-foreground tabular-nums">
												{formatDocNumber('sale', nested.saleDocNumber)}
											</span>
										{/if}
										{#if nested.isReversed}
											<Badge variant="destructive" class="text-[10px]">
												{t('reversal.reversed')}
											</Badge>
										{/if}
										<span class="text-muted-foreground">{formatDateTime(nested.created_at)}</span>
										{#if nested.operator}
											<span class="text-muted-foreground">· {nested.operator.display_name}</span>
										{/if}
										{#if nested.note}
											<span class="truncate text-muted-foreground">· {nested.note}</span>
										{/if}
									</div>
									<div class="flex shrink-0 items-center gap-1.5">
										<div class="text-right tabular-nums">
											<span class="font-medium text-primary">{formatMoney(nested.amount)}</span>
											<span class="ml-1 text-[11px] text-muted-foreground">
												· {t('account.runningBalance', {
													amount: formatMoney(nested.running_balance)
												})}
											</span>
										</div>
										<ChevronRightIcon class="size-3.5 text-muted-foreground/70" aria-hidden="true" />
									</div>
								</button>
							{/each}
						</div>
					{/if}
				</div>
			{/each}
		</div>

		{#if statementLastPage > 1}
			<div class="flex items-center justify-between gap-2 pt-1 text-xs text-muted-foreground">
				<span class="tabular-nums">{statementRange}</span>
				<div class="flex items-center gap-1.5">
					<Button
						variant="outline"
						size="sm"
						disabled={loading || statementPage >= statementLastPage}
						onclick={() => loadAccount(entityId, statementPage + 1)}
						>{t('account.older')}</Button
					>
					<span class="tabular-nums">
						{t('common.pageOf', { page: statementPage, total: statementLastPage })}
					</span>
					<Button
						variant="outline"
						size="sm"
						disabled={loading || statementPage <= 1}
						onclick={() => loadAccount(entityId, statementPage - 1)}
						>{t('account.newer')}</Button
					>
				</div>
			</div>
		{/if}
	{/if}
</section>

<AccountDocumentDialog
	target={selectedDoc}
	role={callerRole}
	onClose={() => (selectedDoc = null)}
	onMutated={async () => {
		await Promise.all([loadAccount(entityId), onMutated()]);
	}}
/>

<CustomerUnpaidSalesDialog
	open={unpaidSalesDialogOpen && party === 'customer'}
	customerId={entityId}
	{customerName}
	onClose={() => (unpaidSalesDialogOpen = false)}
/>
