<script lang="ts">
	import {
		api,
		ApiError,
		type AccountStatementEntry,
		type ActorRef,
		type CustomerAccount,
		type OutstandingPurchase,
		type OutstandingSale,
		type PaymentMethod,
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
	import { currentTimezone } from '$lib/settings.svelte.ts';
	import AccountDocumentDialog, {
		type AccountDocumentTarget
	} from '$lib/components/account-document-dialog.svelte';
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
		onMutated
	}: {
		/** Which account side this panel renders; selects the typed party adapter. */
		party: Party;
		entityId: string;
		balance: string;
		availableCredit: string;
		/** Refresh the parent party summary and list after recording an account mutation. */
		onMutated: () => Promise<void>;
	} = $props();

	type ActiveForm = 'primary' | 'refund' | null;

	type ActionOutcome = {
		heading: MessagesKey;
		balance: string;
		available_credit: string;
		docNumber: number | null;
	};

	/** Balance position returned by every recording endpoint. */
	type RecordedOutcome = {
		balance: string;
		available_credit: string;
		doc_number?: number | null;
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
		nestedRefId: (entry) => entry.credit_note_id ?? null,
		isCharge: (entry) => entry.kind === 'sale_charge',
		isNested: (entry) => entry.kind === 'credit_note',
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
				idempotency_key: body.idempotency_key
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
	let loading = $state(false);
	let loadError = $state<string | null>(null);
	let account = $state<PanelAccount | null>(null);
	let statementPage = $state(1);
	let methods = $state<PaymentMethod[]>([]);
	let submitting = $state(false);
	let lastOutcome = $state<ActionOutcome | null>(null);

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
	const refundAmountCents = $derived(refundAmount.trim() === '' ? null : parseCents(refundAmount));
	const refundableCents = $derived(
		account ? maxRefundableCents(account.balance, account.available_credit) : 0n
	);
	const allocationSummary = $derived.by(() => {
		let total = 0n;
		let invalid = false;
		const openDocs = account?.outstanding ?? [];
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
		const overflow = amountCents !== null && !invalid && total > amountCents ? total - amountCents : 0n;
		const remainder =
			amountCents !== null && !invalid && amountCents > total ? amountCents - total : 0n;
		const autoFifo = remainder < openAfterManual ? remainder : openAfterManual;
		const creditSurplus = remainder > openAfterManual ? remainder - openAfterManual : 0n;
		return { total, invalid, overflow, autoFifo, creditSurplus };
	});

	function balanceHint(value: string): string {
		if (value.startsWith('-')) return t(adapter.negativeHint);
		if (value === '0.00' || value === '0') return t('account.settled');
		return t(adapter.positiveHint);
	}

	function isPartiallyPaid(doc: OpenDocument): boolean {
		const allocated = parseCents(doc.allocated) ?? 0n;
		const cancelled = parseCents(doc.cancelled) ?? 0n;
		return allocated > 0n || cancelled > 0n;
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
		}
	}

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
			const [nextAccount, nextMethods] = await Promise.all([
				adapter.loadAccount(id, STATEMENT_PAGE_SIZE, 0),
				api.listPaymentMethods()
			]);
			if (seq !== loadSeq) return;

			account = nextAccount;
			statementPage = 1;
			// A method on a deactivated wallet is no longer a way to take money.
			methods = nextMethods.filter((m) => m.is_active && m.wallet_is_active);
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
		account = null;
		statementPage = 1;
		lastOutcome = null;
		paymentMethodId = '';
		refundPaymentMethodId = '';
		resetPrimaryForm();
		resetRefundForm();
		void loadAccount(id);
	});

	$effect(() => {
		if (manualAllocations || activeForm !== 'primary' || !account) return;
		const cents = amountCents;
		allocations =
			cents !== null && cents > 0n ? adapter.allocateOldest(cents, account.outstanding) : {};
	});

	function prefillOldestFirst() {
		manualAllocations = false;
		if (!account || amountCents === null || amountCents <= 0n) {
			allocations = {};
			return;
		}
		allocations = adapter.allocateOldest(amountCents, account.outstanding);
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
		if (submitting || !selectedMethod || !amount.trim()) return;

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
		const openDocIds = new Set(account?.outstanding.map((doc) => doc.id) ?? []);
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
				idempotency_key: idempotencyKey
			});
		} catch (error) {
			// Keep the idempotency key so a retry replays this intended movement.
			primaryError = failure(error, adapter.primary.errorFallback);
			submitting = false;
			return;
		}

		// Clear the key and form before refreshing so a refresh failure cannot
		// invite a second POST for a movement that already landed.
		lastOutcome = {
			heading: adapter.primary.successHeading,
			balance: recorded.balance,
			available_credit: recorded.available_credit,
			docNumber: recorded.doc_number ?? null
		};
		resetPrimaryForm();
		try {
			await Promise.all([loadAccount(entityId), onMutated()]);
		} catch (error) {
			primaryError = failure(error, adapter.primary.refreshFallback);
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

<!-- Balance & Available credit + payment action toolbar -->
<section class="grid gap-3 border-b border-border px-4 pb-4">
	<div class="grid grid-cols-2 gap-3">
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
			<strong>{t(lastOutcome.heading)}</strong>
			{#if outcomePayDocNumber}
				<span class="mx-1 font-mono font-medium tabular-nums">{outcomePayDocNumber}</span>
			{/if}
			{t('common.balance')}: <span class="tabular-nums font-medium"
				>{formatMoney(lastOutcome.balance)}</span
			>
			· {t('account.availableCredit')}:
			<span class="tabular-nums font-medium">{formatMoney(lastOutcome.available_credit)}</span>.
		</div>
	{/if}

	{#if activeForm === 'primary'}
		<form
			class="grid gap-3 rounded-lg border border-border bg-muted/20 p-3.5"
			onsubmit={submitPrimary}
		>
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

			<div class="grid gap-3 sm:grid-cols-2">
				<div class="grid gap-1.5">
					<Label for={adapter.primary.methodId}>{t('account.paymentMethod')}</Label>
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

				<div class="grid gap-1.5">
					<Label for={adapter.primary.amountId}>{t('account.amount')}</Label>
					<Input
						id={adapter.primary.amountId}
						type="text"
						inputmode="decimal"
						placeholder="0.00"
						bind:value={amount}
						required
						disabled={submitting}
						class="tabular-nums"
					/>
				</div>
			</div>

			<div class="grid gap-3 sm:grid-cols-2">
				<div class="grid gap-1.5">
					<Label for={adapter.primary.referenceId}>{t('account.referenceNumber')}</Label>
					<Input
						id={adapter.primary.referenceId}
						type="text"
						placeholder={t('account.referencePlaceholder')}
						bind:value={referenceNumber}
						maxlength={PAYMENT_REFERENCE_MAX_LENGTH}
						disabled={submitting}
					/>
				</div>

				<div class="grid gap-1.5">
					<Label for={adapter.primary.noteId}>{t('common.note')}</Label>
					<Input
						id={adapter.primary.noteId}
						type="text"
						placeholder={t(adapter.primary.notePlaceholder)}
						bind:value={note}
						maxlength={240}
						disabled={submitting}
					/>
				</div>
			</div>

			{#if account && account.outstanding.length > 0}
				<div class="grid gap-2">
					<div class="flex items-center justify-between gap-2">
						<span class="text-xs font-medium text-muted-foreground">
							{t(adapter.primary.allocateHeading)}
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

					<div class="grid gap-2 rounded-md border border-border bg-background/40 p-2.5">
						{#each account.outstanding as doc (doc.id)}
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
						{#if amountCents !== null && !allocationSummary.invalid}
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

			<div class="flex justify-end">
				<Button type="submit" size="sm" disabled={submitting || !selectedMethod || !amount.trim()}>
					{submitting ? t('account.recording') : t(adapter.primary.submit)}
				</Button>
			</div>
		</form>
	{:else if activeForm === 'refund'}
		<form
			class="grid gap-3 rounded-lg border border-border bg-muted/20 p-3.5"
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

			<div class="grid gap-3 sm:grid-cols-2">
				<div class="grid gap-1.5">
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

				<div class="grid gap-1.5">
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

			<div class="grid gap-3 sm:grid-cols-2">
				<div class="grid gap-1.5">
					<Label for={adapter.refund.referenceId}>{t('account.referenceNumber')}</Label>
					<Input
						id={adapter.refund.referenceId}
						type="text"
						placeholder={t('account.referencePlaceholder')}
						bind:value={refundReferenceNumber}
						maxlength={PAYMENT_REFERENCE_MAX_LENGTH}
						disabled={submitting}
					/>
				</div>

				<div class="grid gap-1.5">
					<Label for={adapter.refund.noteId}>{t('common.note')}</Label>
					<Input
						id={adapter.refund.noteId}
						type="text"
						placeholder={t(adapter.refund.notePlaceholder)}
						bind:value={refundNote}
						required
						maxlength={240}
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
<section class="grid gap-3 px-4 pb-6" data-slot="balance-ledger">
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
		<div class="grid gap-2">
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
						<div class="min-w-0 grid gap-1">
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
									<div class="font-mono text-xs text-muted-foreground">
										{t('common.reference')}: {item.entry.referenceNumber}
									</div>
								{/if}
								{#if item.entry.note}
									<div class="text-xs text-muted-foreground">{item.entry.note}</div>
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
						<div class="grid border-t border-border bg-background/30">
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
										<Badge variant="outline" class="text-[10px]">{t(adapter.nestedLabel)}</Badge>
										{#if nestedDocNumber}
											<span class="font-mono font-medium text-foreground tabular-nums">
												{nestedDocNumber}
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
	onClose={() => (selectedDoc = null)}
	onMutated={async () => {
		await Promise.all([loadAccount(entityId), onMutated()]);
	}}
/>
