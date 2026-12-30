<script lang="ts">
	import { onDestroy, tick, untrack } from 'svelte';
	import { goto, invalidateAll } from '$app/navigation';
	import {
		api,
		ApiError,
		type BulkUpdatePricingResponse,
		type CompletedPurchase,
		type Product,
		type Purchase,
		type PurchasePayment,
		type PurchaseReturn,
		type PurchaseReturnsSummary,
		type PurchaseStatus,
		type Supplier
	} from '$lib/api/client';
	import PartyPicker from '$lib/components/party-picker.svelte';
	import ProductPicker from '$lib/components/product-picker.svelte';
	import PurchaseCostUpdatesDrawer from '$lib/components/purchase-cost-updates-drawer.svelte';
	import PurchaseReturnCreateDialog from '$lib/components/purchase-return-create-dialog.svelte';
	import PurchaseReturnDetailDialog from '$lib/components/purchase-return-detail-dialog.svelte';
	import PdfActions from '$lib/components/pdf-actions.svelte';
	import {
		autoOnAccountFromPayments,
		formatCents,
		lineSubtotalCents,
		minCents,
		normalizeDecimalInput,
		parseCents,
		unitCostFromSubtotalCents
	} from '$lib/money';
	import { dueDateOverrideForComplete } from '$lib/dates';
	import {
		draftCostDrift,
		supplierLastCost,
		type DraftCostDrift
	} from '$lib/purchase-cost-updates';
	import {
		buildPurchasesUrl,
		externalReferenceOverrideForComplete,
		formatIsoDate,
		hasActiveLedgerFilters,
		matchingProductNames,
		normalizeExternalReference
	} from '$lib/purchases-ledger';
	import {
		PAYMENT_REFERENCE_MAX_LENGTH,
		PAYMENT_TENDER_NOTE_MAX_LENGTH,
		buildTenderPayload
	} from '$lib/operational-payments';
	import {
		currentLocale,
		formatDateTime,
		formatDocNumber,
		formatMoney,
		formatNumber,
		t,
		tp
	} from '$lib/i18n/index.svelte.ts';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import {
		Sheet,
		SheetContent,
		SheetDescription,
		SheetHeader,
		SheetTitle
	} from '$lib/components/ui/sheet';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { commercialPdfPath, isCommercialPdfAvailable } from '$lib/pdf';
	import { cn } from '$lib/utils';
	import ChevronRightIcon from '@lucide/svelte/icons/chevron-right';
	import SearchIcon from '@lucide/svelte/icons/search';
	import TruckIcon from '@lucide/svelte/icons/truck';

	let { data } = $props();

	let draft = $state<Purchase | null>(untrack(() => data.draft));
	let selectedSupplier = $state<Supplier | null>(untrack(() => data.selectedSupplier));
	let purchaseDateInput = $state(untrack(() => data.draft?.purchase_date ?? ''));
	let dueDateInput = $state(untrack(() => data.draft?.due_date ?? ''));
	let externalReferenceInput = $state(untrack(() => data.draft?.external_reference ?? ''));
	let busy = $state(false);
	let updatingDueDate = $state(false);
	let error = $state<string | null>(null);
	let itemsError = $state<string | null>(null);
	let completedBanner = $state<{
		result: CompletedPurchase;
		onAccount: string | null;
		creditApplied: string | null;
		pricingApplied: BulkUpdatePricingResponse | null;
	} | null>(null);
	let costReviewOpen = $state(false);

	// Ledger search inputs synced with URL query params
	let supplierSearchInput = $state(untrack(() => data.supplierSearch));
	let productSearchInput = $state(untrack(() => data.productSearch));
	let searchDebounce: ReturnType<typeof setTimeout> | null = null;

	// Add-item inputs
	let selectedProduct = $state<Product | null>(null);
	let addQuantity = $state('1');
	let addUnitCost = $state('');
	let addSubtotal = $state('');
	// True while addUnitCost holds an auto-filled supplier last cost, so a
	// supplier change may refresh it without clobbering a typed value.
	let addCostAuto = false;
	let supplierCostLookup = 0;
	let productSearchInputRef = $state<HTMLInputElement | null>(null);
	let addQtyInputRef = $state<HTMLInputElement | null>(null);

	// Inline line edit state
	let editingProductId = $state<string | null>(null);
	let editQuantity = $state('');
	let editUnitCost = $state('');

	// Payment legs and on-account input for completion
	type PaymentRow = {
		key: number;
		paymentMethodId: string;
		amount: string;
		referenceNumber: string;
		note: string;
	};
	let nextPaymentKey = 1;
	let paymentRows = $state<PaymentRow[]>([
		{ key: 0, paymentMethodId: '', amount: '', referenceNumber: '', note: '' }
	]);
	let onAccountInput = $state('');
	let completionNote = $state('');
	// One idempotency key per completion attempt: kept across retries of the same
	// draft/payment snapshot and cleared whenever that snapshot changes or the
	// attempt succeeds.
	let completionIdempotencyKey: string | null = null;

	$effect(() => {
		void [
			draft?.id,
			draft?.items,
			draft?.total,
			draft?.supplier_id,
			draft?.supplier_name,
			draft?.purchase_date,
			draft?.due_date,
			draft?.external_reference,
			paymentRows.map((row) => [
				row.key,
				row.paymentMethodId,
				row.amount,
				row.referenceNumber,
				row.note
			]),
			onAccountInput,
			completionNote,
			purchaseDateInput,
			dueDateInput,
			externalReferenceInput
		];
		completionIdempotencyKey = null;
	});

	// History detail drawer
	let inspected = $state<Purchase | null>(null);

	// Purchase returns open in place so the workspace (and the draft composer
	// state) survives; the standalone return page is only a fallback for when
	// this purchase's summary lookup failed.
	let selectedReturn = $state<PurchaseReturn | null>(null);
	let selectedReturnPurchase = $state<Purchase | null>(null);
	let selectedReturnSummary = $state<PurchaseReturnsSummary | null>(null);
	let returnFormSummary = $state<PurchaseReturnsSummary | null>(null);
	let returnFormPurchase = $state<Purchase | null>(null);

	function openReturnDetail(
		ret: PurchaseReturn,
		purchase: Purchase | null,
		summary: PurchaseReturnsSummary | null
	) {
		selectedReturn = ret;
		selectedReturnPurchase = purchase;
		selectedReturnSummary = summary;
	}

	function openReturnForm(purchaseId: string) {
		const summary = data.summariesByPurchaseId[purchaseId];
		if (summary) {
			returnFormSummary = summary;
			returnFormPurchase = data.historyItems.find((item) => item.id === purchaseId) ?? null;
		} else void goto(`/operations/purchases/${purchaseId}/return`);
	}

	// Keep local draft, supplier, and date synchronized when navigation reloads the draft.
	$effect(() => {
		draft = data.draft;
		selectedSupplier = data.selectedSupplier;
		purchaseDateInput = data.draft?.purchase_date ?? '';
		dueDateInput = data.draft?.due_date ?? '';
		externalReferenceInput = data.draft?.external_reference ?? '';
	});

	// Sync URL-backed search inputs on navigation without clobbering active typing.
	$effect(() => {
		const nextSupplierSearch = data.supplierSearch;
		const nextProductSearch = data.productSearch;
		if (!searchDebounce) {
			supplierSearchInput = nextSupplierSearch;
			productSearchInput = nextProductSearch;
		}
	});

	onDestroy(() => {
		if (searchDebounce) clearTimeout(searchDebounce);
	});

	const supplierName = $derived(
		draft?.supplier_name ?? selectedSupplier?.name ?? t('purchases.inactiveSupplierName')
	);
	const supplierInactive = $derived(selectedSupplier !== null && !selectedSupplier.is_active);
	const supplierChoice = $derived(
		draft?.supplier_id
			? {
					id: draft.supplier_id,
					name: supplierInactive
						? t('purchases.inactiveSupplier', { name: supplierName })
						: supplierName
				}
			: null
	);

	// --- On-account & payment preview (exact integer cents) ---
	const totalCents = $derived(parseCents(draft?.total ?? '0.00') ?? 0n);
	const onAccountTrimmed = $derived(onAccountInput.trim());
	const onAccountNormalized = $derived(
		!draft?.supplier_id || !selectedSupplier || onAccountTrimmed === ''
			? null
			: normalizeDecimalInput(onAccountTrimmed, 2)
	);
	const onAccountCents = $derived(
		onAccountNormalized === null ? null : parseCents(onAccountNormalized)
	);
	const onAccountError = $derived.by(() => {
		if (!draft?.supplier_id || !selectedSupplier || onAccountTrimmed === '') return null;
		if (onAccountNormalized === null) return t('validation.decimal', { decimals: 2 });
		const cents = parseCents(onAccountNormalized) ?? 0n;
		if (cents < 0n) return t('purchases.amountNegative');
		if (cents > totalCents) return t('purchases.exceedsTotal');
		return null;
	});
	const activeOnAccountCents = $derived(
		onAccountError === null && onAccountCents !== null ? onAccountCents : 0n
	);
	const cashTargetCents = $derived(totalCents - activeOnAccountCents);
	const cashTargetDisplay = $derived(
		onAccountError === null ? formatMoney(cashTargetCents) : t('common.none')
	);
	const availableCreditCents = $derived(
		selectedSupplier ? (parseCents(selectedSupplier.available_credit) ?? 0n) : 0n
	);
	const creditAppliedPreviewCents = $derived(
		activeOnAccountCents > 0n && availableCreditCents > 0n
			? minCents(activeOnAccountCents, availableCreditCents)
			: 0n
	);
	const debtAddedPreviewCents = $derived(activeOnAccountCents - creditAppliedPreviewCents);
	const limitPreview = $derived.by(() => {
		if (!selectedSupplier) return null;
		if (selectedSupplier.credit_limit === null || selectedSupplier.credit_limit === undefined) {
			return { unlimited: true as const };
		}
		const limit = parseCents(selectedSupplier.credit_limit) ?? 0n;
		const balance = parseCents(selectedSupplier.balance) ?? 0n;
		const remaining = limit - (balance + activeOnAccountCents);
		return {
			unlimited: false as const,
			cashOnly: limit === 0n,
			limitText: selectedSupplier.credit_limit,
			remainingCents: remaining > 0n ? remaining : 0n,
			exceedsByCents: remaining < 0n ? -remaining : 0n
		};
	});
	const paidCents = $derived.by(() => {
		let sum = 0n;
		for (const row of paymentRows) {
			const c = parseCents(row.amount.trim());
			if (c !== null && c > 0n) sum += c;
		}
		return sum;
	});
	const remainingCents = $derived(cashTargetCents - paidCents);
	const paymentAmounts = $derived(
		paymentRows.map((row) => (row.amount.trim() === '' ? '' : normalizeDecimalInput(row.amount, 2)))
	);
	const paymentAmountError = $derived(paymentAmounts.some((amount) => amount === null));

	const activePaymentRowCount = $derived.by(() => {
		if (totalCents === 0n || cashTargetCents === 0n) return 0;
		return paymentRows.filter((row) => {
			const c = parseCents(row.amount.trim());
			return c !== null && c > 0n;
		}).length;
	});

	const supplierAccountSummary = $derived.by(() => {
		if (!selectedSupplier) return null;
		const limitText =
			selectedSupplier.credit_limit === null || selectedSupplier.credit_limit === undefined
				? t('common.unlimited')
				: formatMoney(selectedSupplier.credit_limit);
		return t('purchases.supplierAccountSummary', {
			payable: formatMoney(selectedSupplier.balance),
			credit: formatMoney(selectedSupplier.available_credit),
			limit: limitText
		});
	});

	const filtersActive = $derived(
		hasActiveLedgerFilters({
			statusTab: data.statusTab,
			supplierSearch: supplierSearchInput,
			productSearch: productSearchInput
		})
	);

	const draftShortDate = $derived(
		draft
			? formatIsoDate(purchaseDateInput || draft.purchase_date, currentLocale(), {
					includeYear: false
				})
			: ''
	);

	const historyCounter = $derived.by(() => {
		if (data.total === 0) return t('purchases.emptyHistoryCount');
		const from = data.offset + 1;
		const to = data.offset + data.historyItems.length;
		return tp('purchases.range', data.total, { from, to });
	});

	/**
	 * A key that survives one intended completion. `crypto.randomUUID` exists only
	 * in secure contexts, and this app is served over plain HTTP on a LAN or a
	 * tailnet on purpose, so fall back to `getRandomValues` and then to a
	 * timestamp: the server only needs the same string on a retry, not a UUID.
	 */
	function newIdempotencyKey(): string {
		if (typeof crypto.randomUUID === 'function') return crypto.randomUUID();

		const bytes = new Uint8Array(16);
		if (typeof crypto.getRandomValues === 'function') {
			crypto.getRandomValues(bytes);
			return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
		}

		return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
	}

	function failure(err: unknown, fallback: string): string {
		if (err instanceof ApiError) {
			return err.problem?.detail ?? t('purchases.rejected', { status: err.status });
		}
		return fallback;
	}

	function quantityLabel(raw: string | number): string {
		const value = Number(raw);
		return Number.isFinite(value) ? formatNumber(value, { maximumFractionDigits: 3 }) : String(raw);
	}

	function statusLabel(status: PurchaseStatus): string {
		if (status === 'completed') return t('purchases.statusCompleted');
		return t('purchases.statusDraft');
	}

	function driftBadgeLabel(drift: DraftCostDrift): string {
		if (drift.direction === 'initial') return t('purchases.costNew');
		if (drift.percent) {
			const trimmed = drift.percent.trim();
			const sign = trimmed.startsWith('-') ? '' : '+';
			return `${sign}${trimmed}%`;
		}
		return drift.direction === 'increase' ? '+' : '−';
	}

	function ledgerUrl(overrides?: {
		status?: string;
		supplierSearch?: string;
		productSearch?: string;
		page?: number;
	}): string {
		return buildPurchasesUrl({
			status: overrides?.status ?? data.statusTab,
			supplierSearch: overrides?.supplierSearch ?? supplierSearchInput,
			productSearch: overrides?.productSearch ?? productSearchInput,
			page: overrides?.page ?? data.page
		});
	}

	function scheduleSearchNavigation() {
		if (searchDebounce) clearTimeout(searchDebounce);
		searchDebounce = setTimeout(() => {
			searchDebounce = null;
			goto(ledgerUrl({ page: 1 }), {
				reset: false,
				replace: true
			});
		}, 220);
	}

	function clearAllFilters() {
		if (searchDebounce) {
			clearTimeout(searchDebounce);
			searchDebounce = null;
		}
		supplierSearchInput = '';
		productSearchInput = '';
		goto(buildPurchasesUrl({ status: 'completed', page: 1 }), {
			reset: false,
			replace: true
		});
	}

	async function onSupplierPick(supplierId: string | null) {
		const activeDraft = draft;
		if (!activeDraft) return;
		busy = true;
		error = null;
		itemsError = null;
		try {
			await api.setPurchaseSupplier(activeDraft.id, supplierId);
			const [nextDraft, nextSupplier] = await Promise.all([
				api.getPurchase(activeDraft.id),
				supplierId ? api.getSupplier(supplierId) : Promise.resolve(null)
			]);
			draft = nextDraft;
			selectedSupplier = nextSupplier;
			dueDateInput = nextDraft.due_date ?? '';
			onAccountInput = '';
			resetPaymentRows();
			if (selectedProduct && (addCostAuto || addUnitCost.trim() === '')) {
				const seq = ++supplierCostLookup;
				addUnitCost = '';
				addSubtotal = '';
				addCostAuto = false;
				void fillSupplierLastCost(selectedProduct, seq);
			}
		} catch (err) {
			error = failure(err, t('purchases.supplierUpdateFailed'));
		} finally {
			busy = false;
		}
	}

	async function onPurchaseDateChange(event: Event) {
		const activeDraft = draft;
		if (!activeDraft) return;
		const target = event.currentTarget as HTMLInputElement;
		const nextDate = target.value.trim();
		if (!/^\d{4}-\d{2}-\d{2}$/.test(nextDate)) return;
		const previousDate = activeDraft.purchase_date;
		purchaseDateInput = nextDate;
		busy = true;
		error = null;
		itemsError = null;
		try {
			await api.setPurchaseDate(activeDraft.id, nextDate);
			const nextDraft = await api.getPurchase(activeDraft.id);
			draft = nextDraft;
			purchaseDateInput = nextDraft.purchase_date;
			dueDateInput = nextDraft.due_date ?? '';
		} catch (err) {
			purchaseDateInput = previousDate;
			error = failure(err, t('purchases.dateUpdateFailed'));
		} finally {
			busy = false;
		}
	}

	async function commitDueDate(nextDueDate: string | null) {
		const activeDraft = draft;
		if (!activeDraft) return;
		const previousDueDate = activeDraft.due_date ?? null;
		if (nextDueDate === previousDueDate) return;
		dueDateInput = nextDueDate ?? '';
		updatingDueDate = true;
		error = null;
		itemsError = null;
		try {
			await api.setPurchaseDueDate(activeDraft.id, nextDueDate);
			draft = { ...activeDraft, due_date: nextDueDate };
		} catch (err) {
			dueDateInput = previousDueDate ?? '';
			error = failure(err, t('purchases.dueDateUpdateFailed'));
		} finally {
			updatingDueDate = false;
		}
	}

	function onDueDateChange(event: Event) {
		const target = event.currentTarget as HTMLInputElement;
		const nextValue = target.value.trim();
		if (nextValue !== '' && !/^\d{4}-\d{2}-\d{2}$/.test(nextValue)) return;
		void commitDueDate(nextValue === '' ? null : nextValue);
	}

	function clearDueDate() {
		void commitDueDate(null);
	}

	/**
	 * Persist the supplier's document reference on the open draft. Blur and Enter
	 * both land here, and an unchanged (or only re-spaced) value writes nothing.
	 */
	async function commitExternalReference() {
		const activeDraft = draft;
		if (!activeDraft || busy) return;
		const previousReference = activeDraft.external_reference ?? null;
		const nextReference = normalizeExternalReference(externalReferenceInput);
		if (nextReference === previousReference) return;
		busy = true;
		error = null;
		itemsError = null;
		try {
			await api.setPurchaseExternalReference(activeDraft.id, nextReference);
			draft = { ...activeDraft, external_reference: nextReference };
		} catch (err) {
			externalReferenceInput = previousReference ?? '';
			error = failure(err, t('purchases.externalReferenceUpdateFailed'));
		} finally {
			busy = false;
		}
	}

	function onExternalReferenceKeydown(event: KeyboardEvent) {
		if (event.key !== 'Enter') return;
		event.preventDefault();
		void commitExternalReference();
	}

	const TRAILING_DECIMAL = /^\d+[.,]$/;

	function onAddQuantityInput(value: string) {
		addQuantity = value;
		if (addUnitCost.trim() !== '') {
			const sub = lineSubtotalCents(value, addUnitCost);
			if (sub !== null) {
				addSubtotal = formatCents(sub);
			} else if (value.trim() === '' || !TRAILING_DECIMAL.test(value.trim())) {
				addSubtotal = '';
			}
		} else if (addSubtotal.trim() !== '') {
			const unit = unitCostFromSubtotalCents(addSubtotal, value);
			if (unit !== null) {
				addUnitCost = formatCents(unit);
			}
		}
	}

	function onAddUnitCostInput(value: string) {
		addUnitCost = value;
		addCostAuto = false;
		const sub = lineSubtotalCents(addQuantity, value);
		if (sub !== null) {
			addSubtotal = formatCents(sub);
		} else if (value.trim() === '' || !TRAILING_DECIMAL.test(value.trim())) {
			addSubtotal = '';
		}
	}

	function onAddSubtotalInput(value: string) {
		addSubtotal = value;
		addCostAuto = false;
		const unit = unitCostFromSubtotalCents(value, addQuantity);
		if (unit !== null) {
			addUnitCost = formatCents(unit);
		} else if (value.trim() === '' || !TRAILING_DECIMAL.test(value.trim())) {
			addUnitCost = '';
		}
	}

	/**
	 * Fill the add-item unit cost with the selected supplier's last cost for
	 * the picked product. Stale lookups (newer pick or supplier change) and a
	 * value the operator already typed are ignored.
	 */
	async function fillSupplierLastCost(product: Product, seq: number) {
		const supplierId = draft?.supplier_id;
		if (!supplierId) return;
		try {
			const costs = await api.listProductSupplierCosts(product.id);
			if (seq !== supplierCostLookup || selectedProduct?.id !== product.id) return;
			if (addUnitCost.trim() !== '') return;
			const lastCost = supplierLastCost(costs, supplierId);
			if (lastCost === null) return;
			addUnitCost = lastCost;
			addCostAuto = true;
			const sub = lineSubtotalCents(addQuantity, lastCost);
			addSubtotal = sub !== null ? formatCents(sub) : '';
		} catch {
			// A failed lookup leaves the cost empty so the operator types it.
		}
	}

	function onProductPick(product: Product | null) {
		const seq = ++supplierCostLookup;
		selectedProduct = product;
		addUnitCost = '';
		addSubtotal = '';
		addCostAuto = false;
		if (!product) return;
		void tick().then(() => {
			addQtyInputRef?.focus();
			addQtyInputRef?.select();
		});
		void fillSupplierLastCost(product, seq);
	}

	async function onAddItem(event: Event) {
		event.preventDefault();
		const activeDraft = draft;
		if (!activeDraft) return;
		const product = selectedProduct;
		if (!product) {
			error = null;
			itemsError = t('purchases.selectProductFirst');
			return;
		}
		const quantity = normalizeDecimalInput(addQuantity, 3);
		const unitCost = normalizeDecimalInput(addUnitCost, 2);
		if (quantity === null || unitCost === null) {
			error = null;
			itemsError = t('validation.decimal', { decimals: quantity === null ? 3 : 2 });
			return;
		}
		busy = true;
		error = null;
		itemsError = null;
		completedBanner = null;
		costReviewOpen = false;
		let added = false;
		try {
			draft = await api.addPurchaseItem(activeDraft.id, product.id, quantity, unitCost);
			supplierCostLookup += 1;
			selectedProduct = null;
			addQuantity = '1';
			addUnitCost = '';
			addSubtotal = '';
			addCostAuto = false;
			added = true;
		} catch (err) {
			itemsError = failure(err, t('purchases.addItemFailed'));
		} finally {
			busy = false;
		}
		if (added) {
			await tick();
			productSearchInputRef?.focus();
		}
	}

	function startEditLine(productId: string, quantity: string, unitCost: string) {
		editingProductId = productId;
		editQuantity = quantity;
		editUnitCost = unitCost;
		error = null;
		itemsError = null;
	}

	async function saveEditLine(productId: string) {
		const activeDraft = draft;
		if (!activeDraft) return;
		const quantity = normalizeDecimalInput(editQuantity, 3);
		const unitCost = normalizeDecimalInput(editUnitCost, 2);
		if (quantity === null || unitCost === null) {
			error = null;
			itemsError = t('validation.decimal', { decimals: quantity === null ? 3 : 2 });
			return;
		}
		busy = true;
		error = null;
		itemsError = null;
		try {
			draft = await api.setPurchaseItem(activeDraft.id, productId, quantity, unitCost);
			editingProductId = null;
		} catch (err) {
			itemsError = failure(err, t('purchases.updateItemFailed'));
		} finally {
			busy = false;
		}
	}

	async function removeLine(productId: string) {
		const activeDraft = draft;
		if (!activeDraft) return;
		busy = true;
		error = null;
		itemsError = null;
		try {
			draft = await api.removePurchaseItem(activeDraft.id, productId);
			if (editingProductId === productId) editingProductId = null;
		} catch (err) {
			itemsError = failure(err, t('purchases.removeItemFailed'));
		} finally {
			busy = false;
		}
	}

	function syncOnAccountFromPayments(rows: PaymentRow[]) {
		if (!draft?.supplier_id || !selectedSupplier || totalCents <= 0n) return;
		const next = autoOnAccountFromPayments(
			totalCents,
			rows.map((row) => row.amount),
			onAccountInput
		);
		if (next !== null) onAccountInput = next;
	}

	function onPaymentAmountInput(key: number, value: string) {
		paymentRows = paymentRows.map((row) => (row.key === key ? { ...row, amount: value } : row));
		syncOnAccountFromPayments(paymentRows);
	}

	function fillRowWithTotal(key: number) {
		if (totalCents <= 0n) return;
		const target = formatCents(totalCents);
		paymentRows = paymentRows.map((row) => ({
			...row,
			amount: row.key === key ? target : ''
		}));
		onAccountInput = '';
	}

	function addPaymentRow() {
		const defaultAmount = remainingCents > 0n ? formatCents(remainingCents) : '';
		paymentRows = [
			...paymentRows,
			{
				key: nextPaymentKey++,
				paymentMethodId: '',
				amount: defaultAmount,
				referenceNumber: '',
				note: ''
			}
		];
	}

	function removePaymentRow(key: number) {
		const nextRows = paymentRows.filter((row) => row.key !== key);
		paymentRows =
			nextRows.length === 0
				? [
						{
							key: nextPaymentKey++,
							paymentMethodId: '',
							amount: '',
							referenceNumber: '',
							note: ''
						}
					]
				: nextRows;
		syncOnAccountFromPayments(paymentRows);
	}

	function fillRemainingCash() {
		const target = formatCents(cashTargetCents);
		const first = paymentRows[0];
		if (!first) {
			paymentRows = [
				{ key: nextPaymentKey++, paymentMethodId: '', amount: target, referenceNumber: '', note: '' }
			];
		} else {
			paymentRows = [
				{
					key: first.key,
					paymentMethodId: first.paymentMethodId,
					amount: target,
					referenceNumber: first.referenceNumber,
					note: first.note
				}
			];
		}
	}

	function resetPaymentRows() {
		paymentRows = [
			{ key: nextPaymentKey++, paymentMethodId: '', amount: '', referenceNumber: '', note: '' }
		];
	}

	function setFullOnAccount() {
		if (!draft) return;
		onAccountInput = draft.total;
		resetPaymentRows();
	}

	function applyAvailableCredit() {
		onAccountInput = formatCents(minCents(totalCents, availableCreditCents));
		resetPaymentRows();
	}

	async function completePurchase() {
		const activeDraft = draft;
		if (!activeDraft || onAccountError !== null) return;
		if (paymentAmountError) {
			error = t('validation.decimal', { decimals: 2 });
			return;
		}
		busy = true;
		error = null;
		itemsError = null;
		try {
			const hasOnAccount = activeOnAccountCents > 0n;
			const onAccountParam =
				hasOnAccount && onAccountNormalized !== null ? onAccountNormalized : undefined;
			const payments: PurchasePayment[] =
				totalCents === 0n || cashTargetCents === 0n
					? []
					: paymentRows
							.filter((row) => row.paymentMethodId !== '' || row.amount.trim() !== '')
							.map((row) =>
								buildTenderPayload({
									payment_method_id: row.paymentMethodId,
									amount: normalizeDecimalInput(row.amount, 2) ?? '',
									reference_number: row.referenceNumber,
									note: row.note
								})
							);
			const dateToSend = /^\d{4}-\d{2}-\d{2}$/.test(purchaseDateInput)
				? purchaseDateInput
				: undefined;
			// Unsaved reference edits travel with the completion; an untouched input
			// omits the field so the draft keeps the reference it already stores.
			const externalReferenceParam = externalReferenceOverrideForComplete(
				externalReferenceInput,
				activeDraft.external_reference
			);
			const dueDateParam = dueDateOverrideForComplete(dueDateInput, activeDraft.due_date);
			completionIdempotencyKey ??= newIdempotencyKey();
			const result = await api.completePurchase(
				activeDraft.id,
				payments,
				completionNote.trim() || undefined,
				onAccountParam,
				dateToSend,
				externalReferenceParam,
				dueDateParam,
				completionIdempotencyKey
			);
			completionIdempotencyKey = null;
			const creditAppliedCents = parseCents(result.credit_applied) ?? 0n;
			completedBanner = {
				result,
				onAccount: onAccountParam ?? null,
				creditApplied: creditAppliedCents > 0n ? result.credit_applied : null,
				pricingApplied: null
			};
			costReviewOpen = (result.cost_changes?.length ?? 0) > 0;
			onAccountInput = '';
			completionNote = '';
			dueDateInput = '';
			externalReferenceInput = '';
			resetPaymentRows();
			editingProductId = null;
			await invalidateAll();
		} catch (err) {
			error = failure(err, t('purchases.completeFailed'));
		} finally {
			busy = false;
		}
	}

	async function handlePricingApplied(applied: BulkUpdatePricingResponse) {
		if (completedBanner) {
			completedBanner = { ...completedBanner, pricingApplied: applied };
		}
		costReviewOpen = false;
		await invalidateAll();
	}

	async function cancelDraft() {
		const activeDraft = draft;
		if (!activeDraft) return;
		busy = true;
		error = null;
		itemsError = null;
		try {
			await api.cancelPurchase(activeDraft.id);
			onAccountInput = '';
			completionNote = '';
			dueDateInput = '';
			externalReferenceInput = '';
			resetPaymentRows();
			editingProductId = null;
			await invalidateAll();
		} catch (err) {
			error = failure(err, t('purchases.cancelFailed'));
		} finally {
			busy = false;
		}
	}
</script>

<div class="purchases-workspace">
	<!-- LEFT MASTER RAIL: Pinned Active Draft + Searchable Purchase Ledger -->
	<aside class="queue" aria-label={t('purchases.ledgerAria')}>
		<div class="queue-head">
			<div class="flex items-center justify-between gap-2">
				<h1 class="text-[1.15rem] font-semibold tracking-tight">{t('purchases.title')}</h1>
			</div>

			<div class="grid gap-1.5" role="search" aria-label={t('purchases.filterLedgerAria')}>
				<div class="relative flex items-center">
					<label class="sr-only" for="search-supplier">{t('purchases.searchSupplierLabel')}</label>
					<TruckIcon
						class="pointer-events-none absolute left-2.5 size-3.5 text-muted-foreground"
						aria-hidden="true"
					/>
					<Input
						id="search-supplier"
						type="search"
						autocomplete="off"
						bind:value={supplierSearchInput}
						oninput={scheduleSearchNavigation}
						placeholder={t('purchases.searchSupplierPlaceholder')}
						class="h-8 pl-8 pr-2.5 text-[0.8125rem]"
					/>
				</div>

				<div class="relative flex items-center">
					<label class="sr-only" for="search-product">{t('purchases.searchProductLabel')}</label>
					<SearchIcon
						class="pointer-events-none absolute left-2.5 size-3.5 text-muted-foreground"
						aria-hidden="true"
					/>
					<Input
						id="search-product"
						type="search"
						autocomplete="off"
						bind:value={productSearchInput}
						oninput={scheduleSearchNavigation}
						placeholder={t('purchases.searchProductPlaceholder')}
						class="h-8 pl-8 pr-2.5 text-[0.8125rem]"
					/>
				</div>
			</div>

			<div class="flex flex-wrap items-center justify-between gap-1.5">
				<div
					class="flex items-center gap-1"
					role="group"
					aria-label={t('purchases.statusFilterAria')}
				>
					{#each [
						{ id: 'all', label: t('purchases.all') },
						{ id: 'completed', label: t('purchases.completed') }
					] as tab (tab.id)}
						<Button
							type="button"
							size="xs"
							variant={data.statusTab === tab.id ? 'default' : 'outline'}
							aria-pressed={data.statusTab === tab.id}
							onclick={() => goto(ledgerUrl({ status: tab.id, page: 1 }), { reset: false })}
						>
							{tab.label}
						</Button>
					{/each}
				</div>

				{#if filtersActive}
					<Button type="button" size="xs" variant="ghost" onclick={clearAllFilters}>
						{t('common.clear')}
					</Button>
				{/if}
			</div>
		</div>

		<div class="queue-list">
			<div
				class="px-1.5 pt-1 pb-0.5 text-[0.68rem] font-semibold tracking-[0.08em] text-muted-foreground uppercase"
			>
				{t('purchases.activeWorkspace')}
			</div>

			{#if draft}
			<button
				type="button"
				class={cn(
					'min-w-0 w-full cursor-pointer rounded-lg border px-3 py-2.5 text-left transition-colors focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none',
					inspected === null
						? 'border-primary bg-card'
						: 'border-border bg-muted/35 hover:bg-muted/55'
				)}
				data-active={inspected === null}
				aria-current={inspected === null ? 'true' : undefined}
				onclick={() => (inspected = null)}
			>
				<div class="flex items-baseline justify-between gap-2">
					<span class="truncate text-sm font-semibold">
						{draft.supplier_name
							? t('purchases.draftQueueTitle', { supplier: draft.supplier_name })
							: t('purchases.openDraft')}
					</span>
					<span class="flex-none text-sm font-semibold tabular-nums">
						{formatMoney(draft.total)}
					</span>
				</div>
				<div class="mt-1 flex items-center justify-between gap-2 text-xs text-muted-foreground">
					<span class="truncate text-[0.74rem]">
						{draftShortDate}{#if draft.due_date}{' · '}{t('purchases.dueOn', {
								date: formatIsoDate(draft.due_date, currentLocale(), { includeYear: false })
							})}{/if} · {tp('common.itemCount', draft.item_count)}
					</span>
					<span
						class="inline-flex h-5 flex-none items-center rounded-full border border-warn/50 bg-warn/18 px-2 text-[0.72rem] font-medium text-foreground dark:border-transparent dark:text-warn"
					>
						{t('purchases.draft')}
					</span>
				</div>
				{#if draft.external_reference}
					<div
						class="mt-1 truncate font-mono text-[0.72rem] text-muted-foreground"
						title={draft.external_reference}
					>
						{draft.external_reference}
					</div>
				{/if}
			</button>
			{:else if data.linkedDraftUnavailable}
			<div
				class="min-w-0 w-full rounded-lg border border-destructive/40 bg-destructive/5 px-3 py-2.5 text-left"
				role="status"
			>
				<div class="text-sm font-semibold">{t('purchases.linkedDraftUnavailableTitle')}</div>
				<p class="mt-1 text-xs text-muted-foreground">
					{data.linkedDraftUnavailable.reason === 'not_draft'
						? t('purchases.linkedDraftUnavailableNotDraft')
						: data.linkedDraftUnavailable.reason === 'invalid'
							? t('purchases.linkedDraftUnavailableInvalid')
							: t('purchases.linkedDraftUnavailableNotFound')}
				</p>
				<div class="mt-1 truncate font-mono text-[0.72rem] text-muted-foreground">
					{data.linkedDraftUnavailable.requestedId}
				</div>
			</div>
			{/if}

			<div class="flex items-center justify-between gap-2 px-1.5 pt-2 pb-0.5">
				<span
					class="text-[0.68rem] font-semibold tracking-[0.08em] text-muted-foreground uppercase"
				>
					{t('purchases.purchaseLedger')}
				</span>
				<span class="text-xs text-muted-foreground tabular-nums">
					{t('purchases.shownCount', { count: data.historyItems.length })}
				</span>
			</div>

			{#if data.historyItems.length === 0}
				<div
					class="mt-1 grid justify-items-center gap-2 rounded-lg border border-dashed border-border px-3.5 py-5 text-center text-[0.8125rem] text-muted-foreground"
					role="status"
				>
					<p class="m-0">
						{filtersActive ? t('purchases.emptyFiltered') : t('purchases.emptyHistory')}
					</p>
					{#if filtersActive}
						<Button type="button" size="xs" variant="outline" onclick={clearAllFilters}>
							{t('purchases.clearFilters')}
						</Button>
					{/if}
				</div>
			{:else}
				<div class="grid min-w-0 grid-cols-1 gap-2">
					{#each data.historyItems as purchase (purchase.id)}
						{@const purchaseDocNumber = formatDocNumber('purchase', purchase.doc_number)}
						{@const stamp = purchase.completed_at ?? purchase.created_at}
						{@const isSelected = inspected?.id === purchase.id}
						{@const matchedNames = matchingProductNames(purchase.items, data.productSearch)}
						{@const purchaseReturns = data.returnsByPurchaseId[purchase.id] ?? []}
						<div
							class={cn(
								'min-w-0 rounded-lg border px-3 py-2.5 transition-colors',
								isSelected
									? 'border-ring bg-card'
									: 'border-border bg-card hover:bg-muted/55'
							)}
							data-active={isSelected}
						>
							<button
								type="button"
								class="grid w-full min-w-0 cursor-pointer grid-cols-1 gap-1 text-left focus-visible:rounded-sm focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none"
								onclick={() => (inspected = purchase)}
							>
								<div class="flex items-baseline justify-between gap-2">
									<span class="flex min-w-0 items-baseline gap-1.5">
										{#if purchaseDocNumber}
											<span
												class="shrink-0 font-mono text-xs font-medium text-muted-foreground tabular-nums"
											>
												{purchaseDocNumber}
											</span>
										{/if}
										<span class="truncate text-sm font-semibold">
											{purchase.supplier_name ?? t('purchases.noSupplier')}
										</span>
									</span>
									<span class="flex-none text-sm font-semibold tabular-nums">
										{formatMoney(purchase.total)}
									</span>
								</div>
								<div
									class="flex items-center justify-between gap-2 text-xs text-muted-foreground"
								>
									<span class="truncate tabular-nums">
										{stamp ? formatDateTime(stamp) : formatIsoDate(purchase.purchase_date, currentLocale())} · {tp(
											'common.itemCount',
											purchase.item_count
										)}
									</span>
									<span class="inline-flex flex-none items-center gap-1">
										<Badge
											variant={purchase.status === 'completed' ? 'outline' : 'secondary'}
											class="h-5 px-2 text-[0.72rem]"
										>
											{statusLabel(purchase.status)}
										</Badge>
										<ChevronRightIcon class="size-3.5 text-muted-foreground" aria-hidden="true" />
									</span>
								</div>
								{#if purchase.external_reference}
									<div
										class="truncate font-mono text-[0.72rem] text-muted-foreground"
										title={purchase.external_reference}
									>
										{purchase.external_reference}
									</div>
								{/if}
								{#if matchedNames.length > 0}
									<div class="truncate pt-0.5 text-[0.72rem] text-muted-foreground">
										{t('purchases.matchesPrefix')}
										<strong class="font-medium text-foreground">{matchedNames.join(', ')}</strong>
									</div>
								{/if}
							</button>

							{#if purchase.status === 'completed'}
								<div class="mt-1.5 grid gap-1 border-t border-border/60 pt-1.5">
									<div class="flex items-center justify-between gap-2">
										<span class="text-[0.72rem] text-muted-foreground">
											{formatIsoDate(purchase.purchase_date, currentLocale(), { includeYear: false })}{#if purchase.due_date}{' · '}{t('purchases.dueOn', {
												date: formatIsoDate(purchase.due_date, currentLocale(), { includeYear: false })
											})}{/if}
										</span>
										<Button
											type="button"
											variant="ghost"
											size="xs"
											onclick={() => openReturnForm(purchase.id)}
											class="h-6 px-2 text-xs text-muted-foreground hover:text-foreground"
										>
											{t('purchases.returnAction')}
										</Button>
									</div>
									{#if purchase.operator}
										<span
											class="truncate text-[0.72rem] text-muted-foreground"
											title={purchase.operator.display_name}
										>
											{t('purchases.registeredBy')}
											<span class="text-foreground">{purchase.operator.display_name}</span>
										</span>
									{/if}
									{#if purchaseReturns.length > 0}
										<div class="grid gap-1">
											{#each purchaseReturns as purchaseReturn (purchaseReturn.id)}
												{@const returnDocNumber = formatDocNumber(
													'purchase_return',
													purchaseReturn.doc_number
												)}
												<button
													type="button"
													onclick={() =>
														openReturnDetail(
															purchaseReturn,
															purchase,
															data.summariesByPurchaseId[purchase.id] ?? null
														)
													}
													class="flex w-full cursor-pointer items-start justify-between gap-2 rounded-md border border-border bg-muted/25 px-2 py-1.5 text-left text-xs transition-colors hover:bg-muted/55 focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none"
												>
													<span class="flex min-w-0 flex-wrap items-center gap-1.5">
														<span class="font-mono text-muted-foreground" aria-hidden="true">↳</span>
														<Badge variant="outline" class="text-[10px]">
															{t('account.purchaseReturn')}
														</Badge>
														{#if returnDocNumber}
															<span class="font-mono font-medium text-foreground tabular-nums">
																{returnDocNumber}
															</span>
														{/if}
														{#if purchaseReturn.is_reversed}
															<Badge
																variant="destructive"
																class="text-[10px]"
																title={purchaseReturn.reversal_reason ?? undefined}
															>
																{t('reversal.reversed')}
															</Badge>
														{/if}
														<span class="text-muted-foreground">
															{formatDateTime(purchaseReturn.created_at)}
														</span>
														{#if purchaseReturn.operator}
															<span class="text-muted-foreground">
																· {purchaseReturn.operator.display_name}
															</span>
														{/if}
														{#if purchaseReturn.reason}
															<span
																class="truncate text-muted-foreground"
																title={purchaseReturn.reason}
															>
																· {purchaseReturn.reason}
															</span>
														{/if}
													</span>
													<span class="shrink-0 font-medium text-primary tabular-nums">
														−{formatMoney(purchaseReturn.total)}
													</span>
												</button>
											{/each}
										</div>
									{/if}
								</div>
							{/if}
						</div>
					{/each}
				</div>
			{/if}
		</div>

		<div class="queue-footer">
			<span class="tabular-nums" aria-live="polite">{historyCounter}</span>
			<div class="flex items-center gap-1.5">
				<Button
					type="button"
					variant="outline"
					size="xs"
					disabled={data.page <= 1}
					onclick={() => goto(ledgerUrl({ page: data.page - 1 }), { reset: false })}
				>
					{t('purchases.prevShort')}
				</Button>
				<Button
					type="button"
					variant="outline"
					size="xs"
					disabled={data.page >= data.lastPage}
					onclick={() => goto(ledgerUrl({ page: data.page + 1 }), { reset: false })}
				>
					{t('common.next')}
				</Button>
			</div>
		</div>
	</aside>

	<!-- RIGHT DETAIL PANE: Open Draft Composer -->
	<div class="detail">
		{#if completedBanner}
			{@const pendingCostChanges = completedBanner.result.cost_changes ?? []}
			{@const completedDocNumber = formatDocNumber('purchase', completedBanner.result.doc_number)}
			{@const completedPayDocNumber = formatDocNumber(
				'payment',
				completedBanner.result.payment_doc_number
			)}
			<div
				class="mb-4 rounded-xl border border-primary/40 bg-primary/5 px-4 py-3 text-sm"
				role="status"
			>
				<div class="flex flex-wrap items-start justify-between gap-2">
					<div>
						<div class="flex flex-wrap items-center gap-2 font-medium">
							{#if completedDocNumber}
								<Badge variant="outline" class="font-mono text-xs tabular-nums">
									{completedDocNumber}
								</Badge>
							{/if}
							{#if completedPayDocNumber}
								<Badge variant="secondary" class="font-mono text-xs tabular-nums">
									{completedPayDocNumber}
								</Badge>
							{/if}
							<span>
								{t('purchases.completedBanner', {
									total: formatMoney(completedBanner.result.total)
								})}
							</span>
						</div>
						<div class="mt-0.5 text-xs text-muted-foreground">
							{t('purchases.movementSummary', {
								stock: tp('purchases.stockEntries', completedBanner.result.movement_ids.length),
								payments: tp(
									'purchases.walletPayments',
									completedBanner.result.payment_movement_ids.length
								)
							})}
							{#if completedBanner.onAccount}
								{t('purchases.onAccountLine', { amount: formatMoney(completedBanner.onAccount) })}
							{/if}
							{#if completedBanner.creditApplied}
								{t('purchases.creditAppliedLine', {
									amount: formatMoney(completedBanner.creditApplied)
								})}
							{/if}
						</div>
						{#if completedBanner.pricingApplied}
							<div class="mt-1 text-xs font-medium text-primary">
								{#if completedBanner.pricingApplied.synced_sibling_count > 0}
									{tp(
										'purchases.pricingUpdatedWithSiblings',
										completedBanner.pricingApplied.synced_sibling_count,
										{
											updated: tp('products.total', completedBanner.pricingApplied.updated_count)
										}
									)}
								{:else}
									{tp(
										'purchases.pricingUpdatedBanner',
										completedBanner.pricingApplied.updated_count
									)}
								{/if}
							</div>
						{/if}
					</div>

					{#if pendingCostChanges.length > 0 && !completedBanner.pricingApplied}
						<Button
							type="button"
							variant="outline"
							size="xs"
							onclick={() => (costReviewOpen = true)}
						>
							{tp('purchases.reviewCostChanges', pendingCostChanges.length)}
						</Button>
					{/if}
				</div>
			</div>
		{/if}

		{#if draft}
		<header
			class="mb-5 flex flex-wrap items-start justify-between gap-4 border-b border-border pb-4"
		>
			<div>
				<div class="flex flex-wrap items-center gap-2.5">
					<h2 class="text-[1.15rem] font-semibold tracking-tight">{t('purchases.openDraft')}</h2>
					<Badge variant="secondary">{tp('common.itemCount', draft.item_count)}</Badge>
				</div>
				<p class="mt-1 text-xs text-muted-foreground">{t('purchases.draftHelper')}</p>
			</div>

			<div class="flex items-center gap-2">
				<Button
					type="button"
					variant="ghost"
					size="sm"
					class="text-destructive hover:bg-destructive/15 hover:text-destructive"
					disabled={busy}
					onclick={cancelDraft}
				>
					{t('purchases.cancelDraft')}
				</Button>
			</div>
		</header>

		<!-- Card 1: Supplier, Purchase date & Invoice reference -->
		<section
			class="mb-4 grid min-w-0 grid-cols-1 gap-3.5 rounded-xl border border-border bg-card p-5"
			aria-labelledby="draft-supplier-heading"
		>
			<div class="flex flex-wrap items-center justify-between gap-2">
				<h3 class="text-sm font-semibold" id="draft-supplier-heading">
					{t('purchases.supplierAndReference')}
				</h3>
				{#if supplierAccountSummary}
					<span class="text-xs text-muted-foreground tabular-nums">{supplierAccountSummary}</span>
				{/if}
			</div>

			<div class="reference-grid">
				<div class="cell-supplier grid min-w-0 grid-cols-1 gap-1.5">
					<PartyPicker
						party="supplier"
						id="draft-supplier"
						label={t('purchases.supplier')}
						selected={supplierChoice}
						disabled={busy}
						onPick={onSupplierPick}
					/>
					{#if data.suppliers.length === 0}
						<p class="text-xs text-muted-foreground">
							{t('purchases.noSuppliers')}
							<a href="/suppliers?new=1" class="underline">{t('purchases.createSupplier')}</a>
							{t('purchases.createSupplierAfter')}
						</p>
					{/if}
				</div>

				<div class="cell-reference grid min-w-0 grid-cols-1 gap-1.5">
					<Label for="purchase-external-reference">
						{t('purchases.externalReferenceOptional')}
					</Label>
					<Input
						id="purchase-external-reference"
						autocomplete="off"
						bind:value={externalReferenceInput}
						placeholder={t('purchases.externalReferencePlaceholder')}
						disabled={busy}
						class="font-mono"
						onblur={commitExternalReference}
						onkeydown={onExternalReferenceKeydown}
					/>
				</div>

				<div class="cell-purchase grid min-w-0 grid-cols-1 gap-1.5">
					<Label for="draft-purchase-date">{t('purchases.purchaseDate')}</Label>
					<Input
						id="draft-purchase-date"
						type="date"
						value={purchaseDateInput}
						onchange={onPurchaseDateChange}
						disabled={busy}
						class="tabular-nums"
					/>
				</div>

				<div class="cell-due grid min-w-0 grid-cols-1 gap-1.5">
					<div class="flex items-center justify-between gap-2">
						<Label for="draft-due-date">{t('common.dueDate')}</Label>
						{#if dueDateInput !== ''}
							<Button
								type="button"
								variant="ghost"
								size="xs"
								class="h-5 px-1.5 text-xs text-muted-foreground hover:text-foreground"
								disabled={busy || updatingDueDate}
								onclick={clearDueDate}
							>
								{t('common.clear')}
							</Button>
						{/if}
					</div>
					<Input
						id="draft-due-date"
						type="date"
						value={dueDateInput}
						onchange={onDueDateChange}
						disabled={busy || updatingDueDate}
						class="tabular-nums"
					/>
				</div>

				<div class="cell-note grid min-w-0 grid-cols-1 gap-1.5">
					<Label for="purchase-note">{t('purchases.noteOptional')}</Label>
					<Input
						id="purchase-note"
						bind:value={completionNote}
						placeholder={t('purchases.notePlaceholder')}
						disabled={busy}
					/>
				</div>
			</div>
		</section>

		<!-- Card 2: Items -->
		<section
			class="mb-4 grid min-w-0 grid-cols-1 gap-3.5 rounded-xl border border-border bg-card p-5"
			aria-labelledby="draft-items-heading"
		>
			<div class="flex flex-wrap items-center justify-between gap-2">
				<h3 class="text-sm font-semibold" id="draft-items-heading">{t('common.items')}</h3>
				<span class="font-mono text-xs font-semibold tabular-nums">
					{t('purchases.itemsTotal', { total: formatMoney(draft.total) })}
				</span>
			</div>

			<form class="add-row" onsubmit={onAddItem}>
				<ProductPicker
					id="add-product"
					bind:inputRef={productSearchInputRef}
					label={t('common.product')}
					selected={selectedProduct}
					disabled={busy}
					onPick={onProductPick}
				/>

				<div class="grid gap-1.5">
					<Label for="add-qty" class="whitespace-nowrap">{t('purchases.qty')}</Label>
					<Input
						id="add-qty"
						bind:ref={addQtyInputRef}
						type="text"
						inputmode="decimal"
						value={addQuantity}
						oninput={(e) => onAddQuantityInput(e.currentTarget.value)}
						placeholder="1"
						class="text-right tabular-nums"
						required
					/>
				</div>

				<div class="grid gap-1.5">
					<Label for="add-cost" class="whitespace-nowrap">{t('common.unitCost')}</Label>
					<Input
						id="add-cost"
						type="text"
						inputmode="decimal"
						value={addUnitCost}
						oninput={(e) => onAddUnitCostInput(e.currentTarget.value)}
						placeholder="0.00"
						class="text-right tabular-nums"
						required
					/>
				</div>

				<div class="grid gap-1.5">
					<Label for="add-subtotal" class="whitespace-nowrap">{t('common.subtotal')}</Label>
					<Input
						id="add-subtotal"
						type="text"
						inputmode="decimal"
						value={addSubtotal}
						oninput={(e) => onAddSubtotalInput(e.currentTarget.value)}
						placeholder="0.00"
						class="text-right tabular-nums"
					/>
				</div>

				<div class="add-row-action grid gap-1.5">
					<span
						class="add-row-spacer flex items-center text-sm leading-none font-medium select-none"
						aria-hidden="true">&nbsp;</span
					>
					<Button type="submit" class="h-9 whitespace-nowrap" disabled={busy}>
						{t('purchases.addItem')}
					</Button>
				</div>
			</form>

			{#if itemsError}
				<p class="text-sm text-destructive" role="alert">{itemsError}</p>
			{/if}

			{#if draft.items.length === 0}
				<div
					class="rounded-lg border border-dashed border-border bg-background px-4 py-6 text-center text-sm text-muted-foreground"
				>
					{t('purchases.emptyDraft')}
				</div>
			{:else}
				<div class="overflow-x-auto rounded-lg border border-border bg-background">
					<Table>
						<TableHeader>
							<TableRow>
								<TableHead>{t('common.product')}</TableHead>
								<TableHead class="text-right">{t('purchases.qty')}</TableHead>
								<TableHead class="text-right">{t('common.unitCost')}</TableHead>
								<TableHead class="text-right">{t('common.subtotal')}</TableHead>
								<TableHead class="text-right">{t('common.actions')}</TableHead>
							</TableRow>
						</TableHeader>
						<TableBody>
							{#each draft.items as item (item.product_id)}
								<TableRow>
									<TableCell class="whitespace-normal font-medium [overflow-wrap:anywhere]">
										{item.product_name}
									</TableCell>
									{#if editingProductId === item.product_id}
										<TableCell class="text-right">
											<Input
												type="text"
												inputmode="decimal"
												bind:value={editQuantity}
												class="ml-auto h-8 w-20 text-right tabular-nums"
											/>
										</TableCell>
										<TableCell class="text-right">
											<Input
												type="text"
												inputmode="decimal"
												bind:value={editUnitCost}
												class="ml-auto h-8 w-24 text-right tabular-nums"
											/>
										</TableCell>
										<TableCell class="text-right text-muted-foreground tabular-nums">
											{formatMoney(item.subtotal)}
										</TableCell>
										<TableCell class="text-right">
											<div class="flex justify-end gap-1">
												<Button
													type="button"
													size="xs"
													variant="outline"
													disabled={busy}
													onclick={() => saveEditLine(item.product_id)}
												>
													{t('common.saveInline')}
												</Button>
												<Button
													type="button"
													size="xs"
													variant="ghost"
													onclick={() => (editingProductId = null)}
												>
													{t('common.cancel')}
												</Button>
											</div>
										</TableCell>
									{:else}
										{@const drift = draftCostDrift(item.catalog_cost, item.unit_cost)}
										<TableCell class="text-right tabular-nums">
											{quantityLabel(item.quantity)}
										</TableCell>
										<TableCell class="text-right tabular-nums">
											<div class="inline-flex items-center justify-end gap-1.5">
												<span>{formatMoney(item.unit_cost)}</span>
												{#if drift}
													<Badge
														variant={drift.direction === 'increase'
															? 'destructive'
															: drift.direction === 'decrease'
																? 'secondary'
																: 'outline'}
														class="h-5 px-1.5 text-[0.68rem] tabular-nums"
														title={item.catalog_cost != null
															? t('purchases.costDriftTitle', {
																	cost: formatMoney(item.catalog_cost)
																})
															: t('purchases.costDriftInitialTitle')}
													>
														{driftBadgeLabel(drift)}
													</Badge>
												{/if}
											</div>
										</TableCell>
										<TableCell class="text-right font-semibold tabular-nums">
											{formatMoney(item.subtotal)}
										</TableCell>
										<TableCell class="text-right">
											<div class="flex justify-end gap-1">
												<Button
													type="button"
													size="xs"
													variant="ghost"
													disabled={busy}
													onclick={() =>
														startEditLine(item.product_id, item.quantity, item.unit_cost)}
												>
													{t('common.edit')}
												</Button>
												<Button
													type="button"
													size="xs"
													variant="ghost"
													class="text-destructive hover:bg-destructive/15 hover:text-destructive"
													disabled={busy}
													onclick={() => removeLine(item.product_id)}
												>
													{t('common.remove')}
												</Button>
											</div>
										</TableCell>
									{/if}
								</TableRow>
							{/each}
						</TableBody>
					</Table>
				</div>
			{/if}
		</section>

		<!-- Card 3: Settlement -->
		<section
			class="mb-4 grid min-w-0 grid-cols-1 gap-4 rounded-xl border border-border bg-card p-5"
			aria-labelledby="draft-settlement-heading"
		>
			<div class="flex flex-wrap items-center justify-between gap-2">
				<h3 class="text-sm font-semibold" id="draft-settlement-heading">
					{t('purchases.settlement')}
				</h3>
				<span class="text-xs text-muted-foreground">{t('purchases.settlementHelper')}</span>
			</div>

			<div class="two-col">
				<!-- Left: On account -->
				<div class="grid content-start gap-2">
					<div class="flex flex-wrap items-center justify-between gap-2">
						<Label for="purchase-on-account">{t('purchases.onAccount')}</Label>
						{#if draft.supplier_id && selectedSupplier && totalCents > 0n}
							<div class="flex flex-wrap items-center gap-1">
								{#if availableCreditCents > 0n}
									<Button
										type="button"
										variant="outline"
										size="xs"
										disabled={busy}
										onclick={applyAvailableCredit}
									>
										{t('purchases.useCredit')}
									</Button>
								{/if}
								<Button
									type="button"
									variant="outline"
									size="xs"
									disabled={busy}
									onclick={setFullOnAccount}
								>
									{t('purchases.fullOnAccount')}
								</Button>
								{#if onAccountTrimmed !== ''}
									<Button
										type="button"
										variant="ghost"
										size="xs"
										disabled={busy}
										onclick={() => (onAccountInput = '')}
									>
										{t('common.clear')}
									</Button>
								{/if}
							</div>
						{/if}
					</div>

					<Input
						id="purchase-on-account"
						type="text"
						inputmode="decimal"
						placeholder="0.00"
						bind:value={onAccountInput}
						disabled={busy || !draft.supplier_id || !selectedSupplier || totalCents === 0n}
						class="text-right tabular-nums"
					/>

					{#if onAccountError}
						<p class="text-xs text-destructive" role="alert">{onAccountError}</p>
					{:else if !draft.supplier_id || !selectedSupplier || totalCents === 0n}
						<p class="text-xs text-muted-foreground">
							{totalCents === 0n
								? t('purchases.zeroTotal', { amount: formatMoney(0n) })
								: t('purchases.selectSupplierToUseAccount')}
						</p>
					{:else}
						<div class="grid gap-1 text-xs">
							{#if activeOnAccountCents > 0n}
								<div class="flex items-center justify-between gap-3 tabular-nums">
									<span class="text-muted-foreground">{t('purchases.cashToPayNow')}</span>
									<span class="font-medium">{cashTargetDisplay}</span>
								</div>
							{/if}
							{#if availableCreditCents > 0n}
								<div class="flex items-center justify-between gap-3 text-primary tabular-nums">
									<span>
										{activeOnAccountCents > 0n
											? t('purchases.applyAvailableCredit')
											: t('purchases.availableCredit')}
									</span>
									<span class="font-medium">
										{activeOnAccountCents > 0n
											? `−${formatMoney(creditAppliedPreviewCents)}`
											: formatMoney(selectedSupplier.available_credit)}
									</span>
								</div>
								{#if activeOnAccountCents > 0n}
									<p class="text-muted-foreground">
										{#if debtAddedPreviewCents > 0n}
											{t('purchases.addsPayable', {
												amount: formatMoney(debtAddedPreviewCents)
											})}
										{:else}
											{t('purchases.coveredByCredit')}
										{/if}
									</p>
								{/if}
							{/if}
							{#if limitPreview}
								<div
									class={cn(
										'flex items-center justify-between gap-3 tabular-nums',
										!limitPreview.unlimited && limitPreview.exceedsByCents > 0n
											? 'font-medium text-destructive'
											: 'text-muted-foreground'
									)}
								>
									<span>{t('purchases.remainingLimit')}</span>
									<span>
										{#if limitPreview.unlimited}
											{t('common.unlimited')}
										{:else if limitPreview.cashOnly && activeOnAccountCents === 0n}
											{t('common.cashOnly', { amount: formatMoney(0n) })}
										{:else if limitPreview.exceedsByCents > 0n}
											{t('purchases.exceedsBy', {
												amount: formatMoney(0n),
												over: formatMoney(limitPreview.exceedsByCents)
											})}
										{:else}
											{formatMoney(limitPreview.remainingCents)}
										{/if}
									</span>
								</div>
							{/if}
						</div>
					{/if}
				</div>

				<!-- Right: Cash / wallet payment -->
				<div class="grid content-start gap-2">
					<div class="flex flex-wrap items-center justify-between gap-2">
						<span class="text-sm font-medium">{t('purchases.cashWalletPayment')}</span>
						{#if totalCents > 0n}
							<div class="flex flex-wrap items-center gap-1">
								{#if activeOnAccountCents > 0n && cashTargetCents > 0n}
									<Button type="button" variant="ghost" size="xs" onclick={fillRemainingCash}>
										{t('purchases.fillRemainingCash', { amount: cashTargetDisplay })}
									</Button>
								{/if}
								<Button type="button" variant="outline" size="xs" onclick={addPaymentRow}>
									{t('purchases.splitPayment')}
								</Button>
							</div>
						{/if}
					</div>

					{#if totalCents === 0n}
						<p class="text-xs text-muted-foreground">
							{t('purchases.zeroTotal', { amount: formatMoney(0n) })}
						</p>
					{:else}
						<div class="grid gap-2">
							{#each paymentRows as row (row.key)}
								<div class="grid gap-1.5">
									<div class="pay-row">
										<select
											aria-label={t('purchases.paymentMethod')}
											class="flex h-9 w-full min-w-0 rounded-md border border-input bg-background px-2.5 py-1 text-sm shadow-xs focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none dark:bg-input/30"
											bind:value={row.paymentMethodId}
											disabled={busy}
										>
											<option value="">{t('purchases.selectPaymentMethod')}</option>
											{#each data.methods as m (m.id)}
												<option value={m.id}>{m.name} ({m.wallet_name})</option>
											{/each}
										</select>

										<Input
											type="text"
											inputmode="decimal"
											aria-label={t('purchases.paymentAmount')}
											placeholder="0.00"
											value={row.amount}
											oninput={(e) => onPaymentAmountInput(row.key, e.currentTarget.value)}
											class="text-right tabular-nums"
											disabled={busy}
										/>

										<div class="flex items-center gap-1">
											<Button
												type="button"
												variant="outline"
												size="xs"
												class="h-9 px-2.5 whitespace-nowrap"
												disabled={busy || totalCents === 0n}
												aria-label={t('purchases.fillExactTotal', {
													total: formatMoney(draft.total)
												})}
												title={t('purchases.fillExactTotal', {
													total: formatMoney(draft.total)
												})}
												onclick={() => fillRowWithTotal(row.key)}
											>
												{t('common.total')}
											</Button>
											{#if paymentRows.length > 1}
												<Button
													type="button"
													variant="ghost"
													size="xs"
													class="h-9 px-2 text-destructive hover:bg-destructive/15 hover:text-destructive"
													onclick={() => removePaymentRow(row.key)}
												>
													{t('common.remove')}
												</Button>
											{/if}
										</div>
									</div>

									<div class="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
										<Input
											type="text"
											aria-label={t('purchases.paymentReference')}
											placeholder={t('purchases.paymentReferencePlaceholder')}
											maxlength={PAYMENT_REFERENCE_MAX_LENGTH}
											bind:value={row.referenceNumber}
											class="h-8 text-xs"
											disabled={busy}
										/>
										<Input
											type="text"
											aria-label={t('purchases.paymentNote')}
											placeholder={t('purchases.paymentNotePlaceholder')}
											maxlength={PAYMENT_TENDER_NOTE_MAX_LENGTH}
											bind:value={row.note}
											class="h-8 text-xs"
											disabled={busy}
										/>
									</div>
								</div>
							{/each}
						</div>

						{#if paymentAmountError}
							<p class="text-xs text-destructive" role="alert">
								{t('validation.decimal', { decimals: 2 })}
							</p>
						{/if}

						{#if cashTargetCents === 0n && activeOnAccountCents > 0n}
							<p class="text-xs text-muted-foreground">{t('purchases.coveredByAccount')}</p>
						{:else}
							<p class="text-xs text-muted-foreground tabular-nums">
								{activeOnAccountCents > 0n ? t('purchases.cashCovered') : t('purchases.coveredNow')}:
								{t('purchases.paymentProgress', {
									paid: formatMoney(paidCents),
									limit: cashTargetDisplay
								})}
								{#if onAccountError === null}
									{#if remainingCents === 0n && cashTargetCents > 0n}
										· {t('purchases.balanced')}
									{:else if remainingCents !== 0n}
										· {t('purchases.remainingAmount', { amount: formatMoney(remainingCents) })}
									{/if}
								{/if}
							</p>
						{/if}
					{/if}
				</div>
			</div>

			<div
				class="flex flex-wrap items-center justify-between gap-4 border-t border-border pt-3"
			>
				<span class="text-xs text-muted-foreground">
					{#if draft.item_count > 0}
						{#if activePaymentRowCount > 0}
							{t('purchases.confirmConsequence', {
								stock: tp('purchases.stockEntries', draft.item_count),
								payments: tp('purchases.walletPayments', activePaymentRowCount)
							})}
						{:else}
							{t('purchases.confirmConsequenceNoWallet', {
								stock: tp('purchases.stockEntries', draft.item_count)
							})}
						{/if}
					{/if}
				</span>

				<Button
					type="button"
					disabled={busy ||
						draft.items.length === 0 ||
						!draft.supplier_id ||
						onAccountError !== null ||
						paymentAmountError}
					onclick={completePurchase}
				>
					{busy
						? t('purchases.processing')
						: t('purchases.completePurchase', { total: formatMoney(draft.total) })}
				</Button>
			</div>

			{#if error}
				<p class="text-sm text-destructive" role="alert">{error}</p>
			{/if}
		</section>
		{:else if data.linkedDraftUnavailable}
			<section
				class="rounded-xl border border-destructive/40 bg-destructive/5 p-5"
				role="alert"
				data-slot="linked-draft-unavailable"
			>
				<h2 class="text-[1.15rem] font-semibold tracking-tight">
					{t('purchases.linkedDraftUnavailableTitle')}
				</h2>
				<p class="mt-2 text-sm text-muted-foreground">
					{data.linkedDraftUnavailable.reason === 'not_draft'
						? t('purchases.linkedDraftUnavailableNotDraft')
						: data.linkedDraftUnavailable.reason === 'invalid'
							? t('purchases.linkedDraftUnavailableInvalid')
							: t('purchases.linkedDraftUnavailableNotFound')}
				</p>
				<p class="mt-2 font-mono text-xs text-muted-foreground">
					{data.linkedDraftUnavailable.requestedId}
				</p>
				<div class="mt-4">
					<Button type="button" size="sm" onclick={() => goto(ledgerUrl())}>
						{t('purchases.openManualDraft')}
					</Button>
				</div>
			</section>
		{/if}
	</div>
</div>

<!-- SLIDE-OVER PURCHASE DETAIL DRAWER -->
<Sheet open={inspected !== null} onOpenChange={(open) => !open && (inspected = null)}>
	<SheetContent side="right" class="gap-0 overflow-hidden p-0 sm:max-w-[580px]">
		{#if inspected}
			{@const inspectedDocNumber = formatDocNumber('purchase', inspected.doc_number)}
			{@const inspectedPayDocNumber = formatDocNumber('payment', inspected.payment_doc_number)}
			{@const inspectedReturns = data.returnsByPurchaseId[inspected.id] ?? []}
			<SheetHeader class="border-b border-border px-5 py-4 pr-16">
				<div class="flex items-start justify-between gap-4">
					<div class="grid min-w-0 gap-0.5">
						<div class="flex min-w-0 flex-wrap items-center gap-2">
							<SheetTitle class="min-w-0 truncate text-base font-semibold">
								{inspected.supplier_name ?? t('purchases.noSupplier')}
							</SheetTitle>
							{#if inspectedDocNumber}
								<Badge variant="secondary" class="font-mono text-xs tabular-nums">
									{inspectedDocNumber}
								</Badge>
							{/if}
							<Badge variant={inspected.status === 'completed' ? 'outline' : 'secondary'}>
								{statusLabel(inspected.status)}
							</Badge>
						</div>
						<SheetDescription class="text-xs text-muted-foreground">
							{formatIsoDate(inspected.purchase_date, currentLocale())}{#if inspected.due_date}{' · '}{t('purchases.dueOn', {
								date: formatIsoDate(inspected.due_date, currentLocale())
							})}{/if}
						</SheetDescription>
					</div>
					<div class="flex-none text-right">
						<div class="text-[0.68rem] tracking-[0.05em] text-muted-foreground uppercase">
							{t('common.total')}
						</div>
						<div class="text-lg font-semibold tabular-nums">{formatMoney(inspected.total)}</div>
					</div>
				</div>
			</SheetHeader>

			<div class="grid min-w-0 flex-1 grid-cols-1 content-start gap-4 overflow-y-auto px-5 py-4">
				{#if inspected.external_reference || inspected.note}
					<section class="min-w-0" aria-labelledby="drawer-meta-heading">
						<h3 class="mb-2 text-sm font-semibold" id="drawer-meta-heading">
							{t('purchases.invoiceDetails')}
						</h3>
						<dl class="grid min-w-0 grid-cols-1 divide-y divide-border/60 rounded-lg border border-border text-sm">
							{#if inspected.external_reference}
								<div class="flex min-w-0 items-baseline justify-between gap-4 px-4 py-2">
									<dt class="shrink-0 text-muted-foreground">{t('purchases.externalReference')}</dt>
									<dd class="min-w-0 text-right font-medium [overflow-wrap:anywhere]">
										{inspected.external_reference}
									</dd>
								</div>
							{/if}
							{#if inspected.note}
								<div class="flex min-w-0 items-baseline justify-between gap-4 px-4 py-2">
									<dt class="shrink-0 text-muted-foreground">{t('common.note')}</dt>
									<dd class="min-w-0 text-right font-medium [overflow-wrap:anywhere]">
										{inspected.note}
									</dd>
								</div>
							{/if}
						</dl>
					</section>
				{/if}

				<!-- Received items -->
				<section class="min-w-0" aria-labelledby="drawer-items-heading">
					<div class="mb-2 flex items-baseline justify-between gap-2">
						<h3 class="text-sm font-semibold" id="drawer-items-heading">
							{t('purchases.receivedItems')}
						</h3>
						<span class="text-xs text-muted-foreground tabular-nums">
							{tp('common.itemCount', inspected.item_count)}
						</span>
					</div>
					{#if inspected.items.length === 0}
						<p class="text-sm text-muted-foreground">{t('purchases.noItems')}</p>
					{:else}
						<div class="overflow-x-auto rounded-lg border border-border">
							<Table>
								<TableHeader>
									<TableRow>
										<TableHead>{t('common.product')}</TableHead>
										<TableHead class="text-right">{t('purchases.qty')}</TableHead>
										<TableHead class="text-right">{t('common.unitCost')}</TableHead>
										<TableHead class="text-right">{t('common.subtotal')}</TableHead>
									</TableRow>
								</TableHeader>
								<TableBody>
									{#each inspected.items as item (item.product_id)}
										<TableRow>
											<TableCell class="whitespace-normal [overflow-wrap:anywhere]">
												<div class="font-medium">{item.product_name}</div>
												{#if item.product_sku}
													<span class="block font-mono text-[0.72rem] text-muted-foreground">
														{item.product_sku}
													</span>
												{/if}
											</TableCell>
											<TableCell class="text-right tabular-nums">
												{quantityLabel(item.quantity)}
											</TableCell>
											<TableCell class="text-right tabular-nums">
												{formatMoney(item.unit_cost)}
											</TableCell>
											<TableCell class="text-right font-semibold tabular-nums">
												{formatMoney(item.subtotal)}
											</TableCell>
										</TableRow>
									{/each}
								</TableBody>
							</Table>
						</div>
					{/if}
				</section>

				<!-- Payments -->
				<section class="min-w-0" aria-labelledby="drawer-payments-heading">
					<div class="mb-2 flex flex-wrap items-center justify-between gap-2">
						<h3 class="text-sm font-semibold" id="drawer-payments-heading">
							{t('purchases.payments')}
						</h3>
						{#if inspectedPayDocNumber}
							<Badge variant="secondary" class="font-mono text-xs tabular-nums">
								{inspectedPayDocNumber}
							</Badge>
						{/if}
					</div>
					{#if inspected.payments.length === 0 && Number(inspected.on_account) === 0}
						<p class="text-sm text-muted-foreground">{t('purchases.noPayments')}</p>
					{:else}
						<div class="overflow-x-auto rounded-lg border border-border">
							<Table>
								<TableHeader>
									<TableRow>
										<TableHead>{t('purchases.paymentMethod')}</TableHead>
										<TableHead>{t('purchases.paymentWallet')}</TableHead>
										<TableHead class="text-right">{t('purchases.paymentAmount')}</TableHead>
									</TableRow>
								</TableHeader>
								<TableBody>
									{#each inspected.payments as payment, index (index)}
										<TableRow>
											<TableCell class="whitespace-normal [overflow-wrap:anywhere]">
												<div class="font-medium">{payment.payment_method_name}</div>
												{#if payment.reference_number}
													<div class="mt-0.5 font-mono text-xs text-muted-foreground">
														{t('purchases.paymentReference')}: {payment.reference_number}
													</div>
												{/if}
												{#if payment.note}
													<div class="mt-0.5 text-xs text-muted-foreground">
														{payment.note}
													</div>
												{/if}
											</TableCell>
											<TableCell class="text-muted-foreground">{payment.wallet_name}</TableCell>
											<TableCell class="text-right font-semibold tabular-nums">
												{formatMoney(payment.amount)}
											</TableCell>
										</TableRow>
									{/each}
									{#if Number(inspected.on_account) > 0}
										<TableRow>
											<TableCell class="font-medium">{t('purchases.onAccount')}</TableCell>
											<TableCell class="text-muted-foreground">{t('common.none')}</TableCell>
											<TableCell class="text-right font-semibold tabular-nums">
												{formatMoney(inspected.on_account)}
											</TableCell>
										</TableRow>
									{/if}
								</TableBody>
							</Table>
						</div>
					{/if}
				</section>

				<!-- Issued returns, nested like in the ledger and the supplier drawer -->
				{#if inspectedReturns.length > 0}
					<section class="min-w-0" aria-labelledby="drawer-returns-heading">
						<h3 class="mb-2 text-sm font-semibold" id="drawer-returns-heading">
							{t('purchaseReturn.issuedTitle')}
						</h3>
						<div class="grid gap-1.5">
							{#each inspectedReturns as purchaseReturn (purchaseReturn.id)}
								{@const returnDocNumber = formatDocNumber(
									'purchase_return',
									purchaseReturn.doc_number
								)}
								{@const returnPayDocNumber = formatDocNumber(
									'payment',
									purchaseReturn.payment_doc_number
								)}
								<div class="grid gap-1.5">
								<button
									type="button"
									onclick={() => {
										if (inspected) {
											openReturnDetail(
												purchaseReturn,
												inspected,
												data.summariesByPurchaseId[inspected.id] ?? null
											);
										}
									}}
									class="grid w-full cursor-pointer gap-1 rounded-lg border border-border px-3.5 py-2.5 text-left text-xs transition-colors hover:bg-muted/40 focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none"
								>
									<span class="flex items-start justify-between gap-2">
										<span class="flex min-w-0 flex-wrap items-center gap-1.5">
											<span class="font-mono text-muted-foreground" aria-hidden="true">↳</span>
											<Badge variant="outline" class="text-[10px]">
												{t('account.purchaseReturn')}
											</Badge>
											{#if returnDocNumber}
												<span class="font-mono font-medium text-foreground tabular-nums">
													{returnDocNumber}
												</span>
											{/if}
											{#if purchaseReturn.is_reversed}
												<Badge
													variant="destructive"
													class="text-[10px]"
													title={purchaseReturn.reversal_reason ?? undefined}
												>
													{t('reversal.reversed')}
												</Badge>
											{/if}
											{#if returnPayDocNumber}
												<Badge variant="secondary" class="font-mono text-[10px] tabular-nums">
													{returnPayDocNumber}
												</Badge>
											{/if}
											<span class="text-muted-foreground">
												{formatDateTime(purchaseReturn.created_at)}
											</span>
											{#if purchaseReturn.operator}
												<span class="text-muted-foreground">
													· {purchaseReturn.operator.display_name}
												</span>
											{/if}
											{#if purchaseReturn.reason}
												<span
													class="truncate text-muted-foreground"
													title={purchaseReturn.reason}
												>
													· {purchaseReturn.reason}
												</span>
											{/if}
										</span>
										<span class="shrink-0 font-medium text-primary tabular-nums">
											−{formatMoney(purchaseReturn.total)}
										</span>
									</span>
									{#if purchaseReturn.items.length > 0}
										<span class="truncate text-muted-foreground">
											{#each purchaseReturn.items as item, index (item.product_id)}
												{#if index > 0}· {/if}{item.product_name}: {quantityLabel(item.quantity)} × {formatMoney(item.unit_cost)} = {formatMoney(item.subtotal)}
											{/each}
										</span>
									{/if}
								</button>
								{#if isCommercialPdfAvailable('purchase_return')}
									<div class="flex justify-end">
										<PdfActions
											compact
											path={commercialPdfPath('purchase_return', purchaseReturn.id)}
											filename={returnDocNumber ?? undefined}
										/>
									</div>
								{/if}
								</div>
							{/each}
						</div>
					</section>
				{/if}

				<p class="text-xs text-muted-foreground tabular-nums">
					{t('purchases.createdOn', { date: formatDateTime(inspected.created_at) })}{#if inspected.completed_at}{' · '}{t('purchases.completedOn', {
							date: formatDateTime(inspected.completed_at)
						})}{/if}
				</p>
			</div>

			<footer
				class="flex flex-wrap items-center justify-end gap-3 border-t border-border px-5 py-3.5"
			>
				{#if isCommercialPdfAvailable('purchase', inspected.status)}
					<PdfActions
						class="sm:mr-auto"
						path={commercialPdfPath('purchase', inspected.id)}
						filename={inspectedDocNumber ?? undefined}
					/>
				{/if}
				<div class="flex items-center gap-2">
					{#if inspected.status === 'completed'}
						<Button
							variant="outline"
							size="sm"
							type="button"
							onclick={() => {
								const id = inspected?.id;
								inspected = null;
								if (id) openReturnForm(id);
							}}
						>
							{t('purchases.returnGoods')}
						</Button>
					{/if}
					<Button type="button" size="sm" onclick={() => (inspected = null)}>
						{t('purchases.done')}
					</Button>
				</div>
			</footer>
		{/if}
	</SheetContent>
</Sheet>

<PurchaseCostUpdatesDrawer
	open={costReviewOpen && (completedBanner?.result.cost_changes?.length ?? 0) > 0}
	changes={completedBanner?.result.cost_changes ?? []}
	onClose={() => (costReviewOpen = false)}
	onApplied={handlePricingApplied}
/>

<PurchaseReturnDetailDialog
	purchaseReturn={selectedReturn}
	purchase={selectedReturnPurchase}
	summary={selectedReturnSummary}
	onClose={() => {
		selectedReturn = null;
		selectedReturnPurchase = null;
		selectedReturnSummary = null;
	}}
	onReversed={async (updated) => {
		selectedReturn = updated;
		try {
			await invalidateAll();
		} catch {
			// The dialog shows the reversed return; a list refresh failure is non-fatal.
		}
	}}
/>

<PurchaseReturnCreateDialog
	purchase={returnFormPurchase}
	summary={returnFormSummary}
	onClose={() => {
		returnFormSummary = null;
		returnFormPurchase = null;
	}}
	onCreated={(ret) => {
		const createdPurchase =
			data.historyItems.find((item) => item.id === ret.purchase_id) ?? returnFormPurchase;
		const createdSummary = returnFormSummary;
		returnFormSummary = null;
		returnFormPurchase = null;
		openReturnDetail(ret, createdPurchase, createdSummary);
		void invalidateAll();
	}}
/>

<style>
	.purchases-workspace {
		display: grid;
		grid-template-columns: 368px minmax(0, 1fr);
		min-height: 100vh;
		min-width: 0;
	}

	.queue {
		border-right: 1px solid var(--border);
		background: color-mix(in oklch, var(--card) 55%, var(--background));
		display: flex;
		flex-direction: column;
		min-height: 100vh;
		max-height: 100vh;
		position: sticky;
		top: 0;
	}

	.queue-head {
		padding: 1.05rem 1rem 0.9rem;
		border-bottom: 1px solid var(--border);
		display: grid;
		gap: 0.65rem;
	}

	.queue-list {
		padding: 0.75rem;
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		gap: 0.4rem;
		align-content: start;
		flex: 1;
		overflow-y: auto;
	}

	.queue-footer {
		padding: 0.75rem 1rem;
		border-top: 1px solid var(--border);
		display: flex;
		align-items: center;
		justify-content: space-between;
		font-size: 0.78rem;
		color: var(--muted-foreground);
	}

	.detail {
		padding: 1.5rem 2rem 3rem;
		max-width: 1020px;
		width: 100%;
		min-width: 0;
	}

	.reference-grid {
		display: grid;
		grid-template-columns: minmax(0, 1.2fr) minmax(0, 0.85fr) minmax(0, 1fr);
		grid-template-areas:
			'supplier reference purchase'
			'note note due';
		gap: 0.9rem;
		align-items: start;
	}

	.cell-supplier {
		grid-area: supplier;
	}

	.cell-reference {
		grid-area: reference;
	}

	.cell-purchase {
		grid-area: purchase;
	}

	.cell-due {
		grid-area: due;
	}

	.cell-note {
		grid-area: note;
	}

	.two-col {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 1rem;
	}

	.add-row {
		display: grid;
		grid-template-columns: minmax(0, 1fr) 5rem 7.5rem 7.5rem auto;
		gap: 0.6rem;
		align-items: start;
	}

	.pay-row {
		display: grid;
		grid-template-columns: minmax(0, 1fr) 7.25rem auto;
		gap: 0.5rem;
		align-items: center;
	}

	@media (max-width: 1020px) {
		.purchases-workspace {
			grid-template-columns: 1fr;
		}
		.queue {
			position: static;
			min-height: auto;
			max-height: none;
			border-right: 0;
			border-bottom: 1px solid var(--border);
		}
		.detail {
			padding: 1.25rem;
		}
	}

	@media (max-width: 680px) {
		.two-col {
			grid-template-columns: 1fr;
		}
		.reference-grid {
			grid-template-columns: 1fr;
			grid-template-areas:
				'supplier'
				'reference'
				'purchase'
				'due'
				'note';
		}
		.add-row {
			grid-template-columns: repeat(3, minmax(0, 1fr));
		}
		.add-row > :first-child,
		.add-row > :last-child {
			grid-column: 1 / -1;
		}
		.add-row-spacer {
			display: none;
		}
	}

	@media (prefers-reduced-motion: reduce) {
		.purchases-workspace * {
			transition: none !important;
		}
	}
</style>
