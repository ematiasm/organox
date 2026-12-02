<script lang="ts">
	import {
		api,
		ApiError,
		type AccountEntryKind,
		type AccountStatementEntry,
		type CustomerAccount,
		type OutstandingPurchase,
		type OutstandingSale,
		type PaymentMethod,
		type SupplierAccount,
		type SupplierAccountEntryKind,
		type SupplierAccountStatementEntry
	} from '$lib/api/client';
	import {
		allocateOldestFirst,
		allocatePurchasesOldestFirst,
		formatCents,
		maxRefundableCents,
		parseCents
	} from '$lib/money';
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
		heading: string;
		balance: string;
		available_credit: string;
	};

	/** Balance position returned by every recording endpoint. */
	type RecordedOutcome = {
		balance: string;
		available_credit: string;
	};

	/** Open document (outstanding sale or purchase) in party-neutral shape. */
	type OpenDocument = {
		id: string;
		outstanding: string;
		allocated: string;
		cancelled: string;
		completed_at: string;
	};

	/** Raw statement fields every ledger row is built from. */
	type EntrySource = {
		id: string;
		amount: string;
		running_balance: string;
		created_at: string;
		note?: string | null;
	};

	/** One ledger row in party-neutral shape, with its dialog target pre-built. */
	type PanelEntry = {
		id: string;
		amount: string;
		running_balance: string;
		created_at: string;
		note: string | null;
		/** Badge or heading label (`Sale`, `Receipt`, `Credit note`, …). */
		label: string;
		/** Document reference rendered as `#…` (charge doc or reversing doc id). */
		refId: string | null;
		isCharge: boolean;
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
		note: string | undefined;
		idempotency_key: string;
	};

	/** Credit-refund request; both parties send the same wire fields. */
	type RefundSubmitBody = {
		payment_method_id: string;
		amount: string;
		note: string;
		idempotency_key: string;
	};

	/** How one party's raw statement entries plug into the shared ledger builder. */
	type EntryAdapter<E extends EntrySource, D> = {
		label: (entry: E) => string;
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
		/** Heading noun for a charged document (`Sale` / `Purchase`). */
		chargeLabel: string;
		/** Word for the cancelled amount on an open document (`Credited` / `Returned`). */
		cancelledLabel: string;
		/** Badge for a nested reversing document (`Credit note` / `Purchase return`). */
		nestedLabel: string;
		/** Singular open-document noun (`sale` / `purchase`); plural adds `s`. */
		openNoun: string;
		/** Balance hint when the account is in the party's favor. */
		negativeHint: string;
		/** Balance hint when the party owes the business. */
		positiveHint: string;
		loadErrorFallback: string;
		primary: {
			action: string;
			submit: string;
			methodId: string;
			amountId: string;
			noteId: string;
			notePlaceholder: string;
			allocateHeading: string;
			emptyOpenDocs: string;
			successHeading: string;
			errorFallback: string;
			refreshFallback: string;
			/** Wallet flow arrow on the primary method select. */
			walletArrow: string;
		};
		refund: {
			methodId: string;
			amountId: string;
			noteId: string;
			notePlaceholder: string;
			/** Wallet flow arrow on the refund method select. */
			walletArrow: string;
		};
		loadAccount: (id: string, limit: number, offset: number) => Promise<PanelAccount>;
		allocateOldest: (cents: bigint, openDocs: OpenDocument[]) => Record<string, string>;
		recordPrimary: (id: string, body: PrimarySubmitBody) => Promise<RecordedOutcome>;
		recordRefund: (id: string, body: RefundSubmitBody) => Promise<RecordedOutcome>;
	};

	/** Ledger badge labels for each customer entry kind. */
	const CUSTOMER_ENTRY_LABELS: Record<AccountEntryKind, string> = {
		sale_charge: 'Sale',
		receipt: 'Receipt',
		credit_note: 'Credit note',
		credit_note_credit: 'Return credit',
		credit_refund: 'Credit refund'
	};

	/** Ledger badge labels for each supplier entry kind. */
	const SUPPLIER_ENTRY_LABELS: Record<SupplierAccountEntryKind, string> = {
		purchase_charge: 'Purchase',
		payment: 'Payment',
		purchase_return: 'Purchase return',
		purchase_return_credit: 'Return credit',
		credit_refund: 'Credit refund'
	};

	const CUSTOMER_ENTRY: EntryAdapter<AccountStatementEntry, OutstandingSale> = {
		label: (entry) => CUSTOMER_ENTRY_LABELS[entry.kind],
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
		label: (entry) => SUPPLIER_ENTRY_LABELS[entry.kind],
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

		function panelEntry(entry: E, openDoc: OpenDocument | null, rawOpenDoc: D | null): PanelEntry {
			return {
				id: entry.id,
				amount: entry.amount,
				running_balance: entry.running_balance,
				created_at: entry.created_at,
				note: entry.note ?? null,
				label: entryAdapter.label(entry),
				refId: entryAdapter.isCharge(entry)
					? entryAdapter.chargeDocId(entry)
					: entryAdapter.isNested(entry)
						? entryAdapter.nestedRefId(entry)
						: null,
				isCharge: entryAdapter.isCharge(entry),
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
					entry: panelEntry(entry, openDoc, rawOpenDoc),
					openDoc,
					nested: [...(nestedByCharge.get(chargeDocId) ?? [])]
						.reverse()
						.map((nested) => panelEntry(nested, openDoc, rawOpenDoc))
				});
				continue;
			}
			items.push({ entry: panelEntry(entry, null, null), openDoc: null, nested: [] });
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
				outstanding: sale.outstanding,
				allocated: sale.allocated,
				cancelled: sale.cancelled,
				completed_at: sale.completed_at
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
				outstanding: purchase.outstanding,
				allocated: purchase.allocated,
				cancelled: purchase.cancelled,
				completed_at: purchase.completed_at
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
		chargeLabel: 'Sale',
		cancelledLabel: 'Credited',
		nestedLabel: 'Credit note',
		openNoun: 'sale',
		negativeHint: 'In customer favor',
		positiveHint: 'Customer owes',
		loadErrorFallback: 'Could not load the customer account.',
		primary: {
			action: 'Collect payment',
			submit: 'Record receipt',
			methodId: 'receipt-method',
			amountId: 'receipt-amount',
			noteId: 'receipt-note',
			notePlaceholder: 'Optional reference or receipt note',
			allocateHeading: 'Allocate to open sales (optional)',
			emptyOpenDocs: 'No open sales. The full receipt amount will remain as available credit.',
			successHeading: 'Receipt recorded.',
			errorFallback: 'Could not record the receipt.',
			refreshFallback: 'Receipt recorded, but the screen could not refresh.',
			walletArrow: '→'
		},
		refund: {
			methodId: 'customer-refund-method',
			amountId: 'customer-refund-amount',
			noteId: 'customer-refund-note',
			notePlaceholder: 'Reason for refunding credit',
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
				note: body.note,
				idempotency_key: body.idempotency_key
			}),
		recordRefund: (id, body) => api.refundCustomerCredit(id, body)
	};

	const SUPPLIER_ADAPTER: PartyAdapter = {
		chargeLabel: 'Purchase',
		cancelledLabel: 'Returned',
		nestedLabel: 'Purchase return',
		openNoun: 'purchase',
		negativeHint: 'Credit with supplier',
		positiveHint: 'We owe supplier',
		loadErrorFallback: 'Could not load the supplier account.',
		primary: {
			action: 'Pay supplier',
			submit: 'Record payment',
			methodId: 'supplier-payment-method',
			amountId: 'supplier-payment-amount',
			noteId: 'supplier-payment-note',
			notePlaceholder: 'Optional reference or payment note',
			allocateHeading: 'Allocate to open purchases (optional)',
			emptyOpenDocs:
				'No open purchases. The full payment amount will remain as available credit.',
			successHeading: 'Payment recorded.',
			errorFallback: 'Could not record the payment.',
			refreshFallback: 'Payment recorded, but the screen could not refresh.',
			walletArrow: '←'
		},
		refund: {
			methodId: 'supplier-refund-method',
			amountId: 'supplier-refund-amount',
			noteId: 'supplier-refund-note',
			notePlaceholder: 'Reason for supplier credit refund',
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
	let note = $state('');
	let allocations = $state<Record<string, string>>({});
	let manualAllocations = $state(false);
	let primaryError = $state<string | null>(null);

	// --- Credit refund form state ---
	let refundPaymentMethodId = $state('');
	let refundAmount = $state('');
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
		void [paymentMethodId, amount, note, manualAllocations, ...Object.entries(allocations)];
		idempotencyKey = null;
	});

	$effect(() => {
		void [refundPaymentMethodId, refundAmount, refundNote];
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
		if (value.startsWith('-')) return adapter.negativeHint;
		if (value === '0.00' || value === '0') return 'Settled';
		return adapter.positiveHint;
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

	function formatSigned(value: string): string {
		return value.startsWith('-') || value.startsWith('+') ? value : `+${value}`;
	}

	function failure(error: unknown, fallback: string): string {
		if (error instanceof ApiError) {
			return error.problem?.detail ?? `The server rejected the request (HTTP ${error.status}).`;
		}
		return fallback;
	}

	function when(iso: string): string {
		const date = new Date(iso);
		return Number.isNaN(date.getTime())
			? iso
			: date.toLocaleString('en-US', { dateStyle: 'short', timeStyle: 'short' });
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
		note = '';
		allocations = {};
		manualAllocations = false;
		primaryError = null;
		idempotencyKey = null;
	}

	function resetRefundForm() {
		refundAmount = '';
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
		return `${from}–${to} of ${account.entries_total}`;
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
		submitting = true;

		const openDocIds = new Set(account?.outstanding.map((doc) => doc.id) ?? []);
		const allocationList = Object.entries(allocations)
			.map(([docId, raw]) => ({ docId, amount: raw.trim() }))
			.filter((item) => {
				if (!openDocIds.has(item.docId) || !item.amount) return false;
				const parsed = parseCents(item.amount);
				return parsed === null || parsed !== 0n;
			});

		let recorded: RecordedOutcome;
		try {
			idempotencyKey ??= newIdempotencyKey();
			recorded = await adapter.recordPrimary(entityId, {
				payment_method_id: selectedMethod.id,
				amount: amount.trim(),
				allocations: allocationList,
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
			available_credit: recorded.available_credit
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
		submitting = true;

		let recorded: RecordedOutcome;
		try {
			refundIdempotencyKey ??= newIdempotencyKey();
			recorded = await adapter.recordRefund(entityId, {
				payment_method_id: selectedRefundMethod.id,
				amount: refundAmount.trim(),
				note: refundNote.trim(),
				idempotency_key: refundIdempotencyKey
			});
		} catch (error) {
			// Keep the idempotency key so a retry replays this intended refund.
			refundError = failure(error, 'Could not record the credit refund.');
			submitting = false;
			return;
		}

		// Clear the key and form before refreshing so a refresh failure cannot
		// invite a second POST for a refund that already landed.
		lastOutcome = {
			heading: 'Credit refund recorded.',
			balance: recorded.balance,
			available_credit: recorded.available_credit
		};
		resetRefundForm();
		try {
			await Promise.all([loadAccount(entityId), onMutated()]);
		} catch (error) {
			refundError = failure(error, 'Credit refund recorded, but the screen could not refresh.');
		} finally {
			submitting = false;
		}
	}
</script>

<!-- Balance & Available credit + payment action toolbar -->
<section class="grid gap-3 border-b border-border px-4 pb-4">
	<div class="grid grid-cols-2 gap-3">
		<div class="rounded-lg border border-border bg-muted/30 p-3">
			<div class="text-xs text-muted-foreground">Balance</div>
			<div class="mt-0.5 text-xl font-semibold tracking-tight tabular-nums">{displayBalance}</div>
			<div class="text-[11px] text-muted-foreground">{balanceHint(displayBalance)}</div>
		</div>
		<div class="rounded-lg border border-border bg-muted/30 p-3">
			<div class="text-xs text-muted-foreground">Available credit</div>
			<div class="mt-0.5 text-xl font-semibold tracking-tight tabular-nums">{displayCredit}</div>
			<div class="text-[11px] text-muted-foreground">Advance credit</div>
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
			{adapter.primary.action}
		</Button>
		<Button
			type="button"
			size="sm"
			variant={activeForm === 'refund' ? 'secondary' : 'outline'}
			aria-pressed={activeForm === 'refund'}
			class={cn(activeForm === 'refund' && 'border-primary')}
			onclick={() => toggleForm('refund')}
		>
			Refund credit
		</Button>
	</div>

	{#if loadError}
		<p class="text-sm text-destructive" role="alert">{loadError}</p>
	{/if}

	{#if lastOutcome}
		<div
			class="rounded-md border border-primary/40 bg-primary/10 px-3 py-2 text-xs"
			role="status"
		>
			<strong>{lastOutcome.heading}</strong>
			Balance: <span class="tabular-nums font-medium">{lastOutcome.balance}</span>
			· Available credit:
			<span class="tabular-nums font-medium">{lastOutcome.available_credit}</span>.
		</div>
	{/if}

	{#if activeForm === 'primary'}
		<form
			class="grid gap-3 rounded-lg border border-border bg-muted/20 p-3.5"
			onsubmit={submitPrimary}
		>
			<div class="flex items-center justify-between gap-2">
				<h3 class="text-sm font-semibold">{adapter.primary.action}</h3>
				<Button
					type="button"
					variant="ghost"
					size="xs"
					disabled={submitting}
					onclick={() => (activeForm = null)}
				>
					Close
				</Button>
			</div>

			<div class="grid gap-3 sm:grid-cols-2">
				<div class="grid gap-1.5">
					<Label for={adapter.primary.methodId}>Payment method</Label>
					{#if methods.length === 0}
						<p class="text-xs text-destructive">
							No active payment methods.
							<a href="/settings/payments" class="text-primary underline">Add one in settings</a>
							first.
						</p>
					{:else}
						<Select.Root type="single" bind:value={paymentMethodId}>
							<Select.Trigger id={adapter.primary.methodId} class="w-full" disabled={submitting}>
								{selectedMethod?.name ?? 'Choose a payment method'}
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
					<Label for={adapter.primary.amountId}>Amount</Label>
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

			<div class="grid gap-1.5">
				<Label for={adapter.primary.noteId}>Note</Label>
				<Input
					id={adapter.primary.noteId}
					type="text"
					placeholder={adapter.primary.notePlaceholder}
					bind:value={note}
					maxlength={240}
					disabled={submitting}
				/>
			</div>

			{#if account && account.outstanding.length > 0}
				<div class="grid gap-2">
					<div class="flex items-center justify-between gap-2">
						<span class="text-xs font-medium text-muted-foreground">
							{adapter.primary.allocateHeading}
						</span>
						<div class="flex gap-1.5">
							<Button
								type="button"
								variant="outline"
								size="xs"
								disabled={submitting || amountCents === null || amountCents <= 0n}
								onclick={prefillOldestFirst}
							>
								Oldest first
							</Button>
							<Button
								type="button"
								variant="ghost"
								size="xs"
								disabled={submitting}
								onclick={clearAllocations}
							>
								Clear
							</Button>
						</div>
					</div>

					<div class="grid gap-2 rounded-md border border-border bg-background/40 p-2.5">
						{#each account.outstanding as doc (doc.id)}
							<div class="flex items-center justify-between gap-3 text-xs">
								<div class="min-w-0">
									<div class="font-mono" title={doc.id}>
										{doc.id.slice(0, 8)}
									</div>
									<div class="text-muted-foreground">
										{when(doc.completed_at)} · Due
										<span class="tabular-nums font-medium">{doc.outstanding}</span>
									</div>
								</div>
								<Input
									type="text"
									inputmode="decimal"
									placeholder="0.00"
									aria-label={`Allocation for ${adapter.openNoun} ${doc.id.slice(0, 8)}`}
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
							Allocated: {formatCents(allocationSummary.total)}
							{#if allocationSummary.autoFifo > 0n}
								· Auto oldest-first: {formatCents(allocationSummary.autoFifo)}
							{/if}
						</span>
						{#if amountCents !== null && !allocationSummary.invalid}
							{#if allocationSummary.overflow > 0n}
								<span class="text-destructive">
									Exceeds amount by {formatCents(allocationSummary.overflow)}
								</span>
							{:else if allocationSummary.creditSurplus > 0n}
								<span>Available credit: {formatCents(allocationSummary.creditSurplus)}</span>
							{:else if allocationSummary.autoFifo > 0n}
								<span>Remaining auto-allocated oldest-first</span>
							{:else}
								<span>Available credit: 0.00</span>
							{/if}
						{/if}
					</div>
				</div>
			{:else if account}
				<p class="text-xs text-muted-foreground">{adapter.primary.emptyOpenDocs}</p>
			{/if}

			{#if primaryError}
				<p class="text-sm text-destructive" role="alert">{primaryError}</p>
			{/if}

			<div class="flex justify-end">
				<Button type="submit" size="sm" disabled={submitting || !selectedMethod || !amount.trim()}>
					{submitting ? 'Recording…' : adapter.primary.submit}
				</Button>
			</div>
		</form>
	{:else if activeForm === 'refund'}
		<form
			class="grid gap-3 rounded-lg border border-border bg-muted/20 p-3.5"
			onsubmit={submitCreditRefund}
		>
			<div class="flex items-center justify-between gap-2">
				<h3 class="text-sm font-semibold">Refund credit</h3>
				<Button
					type="button"
					variant="ghost"
					size="xs"
					disabled={submitting}
					onclick={() => (activeForm = null)}
				>
					Close
				</Button>
			</div>

			{#if account}
				<div
					class="flex items-center justify-between gap-2 rounded-md border border-border bg-background/40 px-3 py-2 text-xs"
				>
					<div>
						<span class="text-muted-foreground">Refundable credit:</span>
						<span class="ml-1 font-medium tabular-nums">{formatCents(refundableCents)}</span>
					</div>
					{#if refundableCents > 0n}
						<Button
							type="button"
							variant="outline"
							size="xs"
							disabled={submitting}
							onclick={fillMaxRefund}
						>
							Use full credit
						</Button>
					{/if}
				</div>
				{#if refundableCents === 0n}
					<p class="text-xs text-muted-foreground">
						No refundable credit available right now. Refunds require available credit and a
						negative balance.
					</p>
				{/if}
			{/if}

			<div class="grid gap-3 sm:grid-cols-2">
				<div class="grid gap-1.5">
					<Label for={adapter.refund.methodId}>Payment method</Label>
					{#if methods.length === 0}
						<p class="text-xs text-destructive">
							No active payment methods.
							<a href="/settings/payments" class="text-primary underline">Add one in settings</a>
							first.
						</p>
					{:else}
						<Select.Root type="single" bind:value={refundPaymentMethodId}>
							<Select.Trigger id={adapter.refund.methodId} class="w-full" disabled={submitting}>
								{selectedRefundMethod?.name ?? 'Choose a payment method'}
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
					<Label for={adapter.refund.amountId}>Amount</Label>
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
							Exceeds refundable credit ({formatCents(refundableCents)}).
						</p>
					{/if}
				</div>
			</div>

			<div class="grid gap-1.5">
				<Label for={adapter.refund.noteId}>Note</Label>
				<Input
					id={adapter.refund.noteId}
					type="text"
					placeholder={adapter.refund.notePlaceholder}
					bind:value={refundNote}
					required
					maxlength={240}
					disabled={submitting}
				/>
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
					{submitting ? 'Recording…' : 'Record credit refund'}
				</Button>
			</div>
		</form>
	{/if}
</section>

<!-- Unified balance ledger: charges (+ nested reversing documents), movements, refunds -->
<section class="grid gap-3 px-4 pb-6" data-slot="balance-ledger">
	<div class="flex flex-wrap items-center justify-between gap-2">
		<h3 class="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
			Balance ledger
			{#if account}
				({account.entries_total})
			{/if}
		</h3>
		{#if account && account.outstanding.length > 0}
			<span class="text-xs text-muted-foreground tabular-nums">
				{account.outstanding.length} open
				{account.outstanding.length === 1 ? adapter.openNoun : `${adapter.openNoun}s`} ·
				<strong class="font-medium text-foreground">{account.outstanding_total}</strong> due
			</span>
		{/if}
	</div>

	{#if loading && !account}
		<p class="py-4 text-center text-sm text-muted-foreground">Loading account…</p>
	{:else if account && account.items.length === 0}
		<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
			No account movements yet.
		</div>
	{:else if account}
		<div class="grid gap-2">
			{#each account.items as item (item.entry.id)}
				<div class="overflow-hidden rounded-lg border border-border bg-muted/20">
					<button
						type="button"
						class="flex w-full cursor-pointer items-start justify-between gap-3 px-3.5 py-2.5 text-left transition-colors hover:bg-muted/50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
						onclick={() => {
							selectedDoc = item.entry.dialogTarget;
						}}
					>
						<div class="min-w-0 grid gap-1">
							{#if item.entry.isCharge && item.entry.refId}
								<div class="flex flex-wrap items-center gap-1.5">
									<span class="font-mono text-xs font-medium" title={item.entry.refId}>
										{adapter.chargeLabel} #{item.entry.refId.slice(0, 8)}
									</span>
									{#if item.openDoc}
										{#if isPartiallyPaid(item.openDoc)}
											<Badge
												variant="outline"
												class="border-warn/40 bg-warn/10 text-[11px] text-warn"
											>
												Partially paid
											</Badge>
										{:else}
											<Badge variant="secondary" class="text-[11px]">Unpaid</Badge>
										{/if}
									{:else}
										<Badge variant="outline" class="text-[11px] text-muted-foreground">
											Settled
										</Badge>
									{/if}
								</div>
								<div class="text-xs text-muted-foreground tabular-nums">
									{when(item.entry.created_at)}
									{#if item.openDoc}
										· Due
										<span class="font-medium text-foreground">{item.openDoc.outstanding}</span>
										{#if isNonZero(item.openDoc.allocated)}
											· Paid {item.openDoc.allocated}
										{/if}
										{#if isNonZero(item.openDoc.cancelled)}
											· {adapter.cancelledLabel} {item.openDoc.cancelled}
										{/if}
									{/if}
								</div>
							{:else}
								<div class="flex flex-wrap items-center gap-1.5">
									<Badge variant="outline" class="text-[11px]">
										{item.entry.label}
									</Badge>
									<span class="text-xs text-muted-foreground">
										{when(item.entry.created_at)}
									</span>
								</div>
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
									{formatSigned(item.entry.amount)}
								</div>
								<div class="text-[11px] text-muted-foreground">
									Bal {item.entry.running_balance}
								</div>
							</div>
							<ChevronRightIcon class="size-4 text-muted-foreground/70" aria-hidden="true" />
						</div>
					</button>

					{#if item.nested.length > 0}
						<div class="grid border-t border-border bg-background/30">
							{#each item.nested as nested (nested.id)}
								<button
									type="button"
									class="flex w-full cursor-pointer items-start justify-between gap-3 border-t border-border/60 px-3.5 py-2 text-left text-xs transition-colors first:border-t-0 hover:bg-muted/40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
									onclick={() => {
										selectedDoc = nested.dialogTarget;
									}}
								>
									<div class="flex min-w-0 flex-wrap items-center gap-1.5">
										<span class="font-mono text-muted-foreground" aria-hidden="true">↳</span>
										<Badge variant="outline" class="text-[10px]">{adapter.nestedLabel}</Badge>
										{#if nested.refId}
											<span class="font-mono text-muted-foreground" title={nested.refId}>
												#{nested.refId.slice(0, 8)}
											</span>
										{/if}
										<span class="text-muted-foreground">{when(nested.created_at)}</span>
										{#if nested.note}
											<span class="truncate text-muted-foreground">· {nested.note}</span>
										{/if}
									</div>
									<div class="flex shrink-0 items-center gap-1.5">
										<div class="text-right tabular-nums">
											<span class="font-medium text-primary">{nested.amount}</span>
											<span class="ml-1 text-[11px] text-muted-foreground">
												· Bal {nested.running_balance}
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
						onclick={() => loadAccount(entityId, statementPage + 1)}>Older</Button
					>
					<span class="tabular-nums">Page {statementPage} of {statementLastPage}</span>
					<Button
						variant="outline"
						size="sm"
						disabled={loading || statementPage <= 1}
						onclick={() => loadAccount(entityId, statementPage - 1)}>Newer</Button
					>
				</div>
			</div>
		{/if}
	{/if}
</section>

<AccountDocumentDialog target={selectedDoc} onClose={() => (selectedDoc = null)} />
