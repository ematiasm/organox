<script lang="ts">
	import { untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import {
		api,
		type Product,
		type PurchaseOrder,
		type PurchaseOrderItem,
		type PurchaseOrderStatus
	} from '$lib/api/client';
	import { describeError } from '$lib/api/errors';
	import ProductPicker from '$lib/components/product-picker.svelte';
	import PurchaseOrderPreviewDialog from '$lib/components/purchase-order-preview-dialog.svelte';
	import PdfActions from '$lib/components/pdf-actions.svelte';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import {
		Dialog,
		DialogContent,
		DialogDescription,
		DialogFooter,
		DialogHeader,
		DialogTitle
	} from '$lib/components/ui/dialog';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { labelKey, PURCHASE_ORDER_STATUS_LABEL } from '$lib/i18n/enums.ts';
	import { formatDateTime, formatMoney, formatNumber, t, tp } from '$lib/i18n/index.svelte.ts';
	import {
		createSerialQueue,
		filterPurchaseOrders,
		PURCHASE_ORDER_NOTE_MAX_LENGTH,
		validateQuantityInput,
		validateUnitCostInput,
		type PurchaseOrderStatusFilter,
		type QuantityValidationError,
		type UnitCostValidationError
	} from '$lib/purchase-orders';
	import { commercialPdfPath, isCommercialPdfAvailable } from '$lib/pdf';
	import { cn } from '$lib/utils';

	let { data } = $props();

	let orders = $state<PurchaseOrder[]>(untrack(() => data.orders));
	let suppliers = $derived(data.suppliers);
	let statusFilter = $state<PurchaseOrderStatusFilter>('all');
	let selectedId = $state<string | null>(untrack(() => data.orders[0]?.id ?? null));
	let refreshing = $state(false);
	let listError = $state<string | null>(null);
	let detailError = $state<string | null>(null);
	let notice = $state<string | null>(null);
	let previewOpen = $state(false);

	// Serialize mutations and list refreshes so an earlier response can never
	// apply a stale whole-order snapshot after a later mutation committed.
	const mutationQueue = createSerialQueue();

	// Draft editing state, reset whenever the selected order changes.
	let noteInput = $state('');
	let noteSaving = $state(false);
	let editingItemId = $state<string | null>(null);
	let editQuantity = $state('');
	let editUnitCost = $state('');
	let itemBusy = $state(false);
	let manualProduct = $state<Product | null>(null);
	let manualQuantity = $state('1');
	let manualUnitCost = $state('');
	let manualBusy = $state(false);
	let formOrderId = $state<string | null>(null);

	type PendingActionKind = 'confirm' | 'discard' | 'cancel' | 'convert';
	let pendingAction = $state<{ kind: PendingActionKind; order: PurchaseOrder } | null>(null);
	let actionBusy = $state(false);
	let actionError = $state<string | null>(null);

	const STATUS_FILTERS: PurchaseOrderStatusFilter[] = [
		'all',
		'draft',
		'confirmed',
		'converted',
		'cancelled'
	];

	const selectedOrder = $derived(orders.find((order) => order.id === selectedId) ?? null);
	const filteredOrders = $derived(filterPurchaseOrders(orders, statusFilter));
	const noteDirty = $derived(
		selectedOrder ? noteInput.trim() !== (selectedOrder.note ?? '') : false
	);

	$effect(() => {
		const incoming = data.orders;
		untrack(() => {
			orders = incoming;
			if (!selectedId || !incoming.some((order) => order.id === selectedId)) {
				selectedId = incoming[0]?.id ?? null;
			}
		});
	});

	$effect(() => {
		const order = selectedOrder;
		if (!order) {
			formOrderId = null;
			noteInput = '';
			editingItemId = null;
			manualProduct = null;
			manualQuantity = '1';
			manualUnitCost = '';
			detailError = null;
			return;
		}
		if (formOrderId === order.id) return;
		formOrderId = order.id;
		noteInput = order.note ?? '';
		editingItemId = null;
		manualProduct = null;
		manualQuantity = '1';
		manualUnitCost = '';
		detailError = null;
	});

	function statusLabel(status: PurchaseOrderStatus): string {
		const key = labelKey(PURCHASE_ORDER_STATUS_LABEL, status);
		return key ? t(key) : status;
	}

	function filterLabel(filter: PurchaseOrderStatusFilter): string {
		return filter === 'all' ? t('purchaseOrders.filters.all') : statusLabel(filter);
	}

	function statusVariant(status: PurchaseOrderStatus) {
		switch (status) {
			case 'draft':
				return 'secondary' as const;
			case 'confirmed':
				return 'default' as const;
			case 'converted':
				return 'outline' as const;
			case 'cancelled':
				return 'destructive' as const;
		}
	}

	function docNumberLabel(order: PurchaseOrder): string {
		return order.doc_number != null
			? t('purchaseOrders.docNumber', { number: order.doc_number })
			: t('purchaseOrders.draftTitle');
	}

	function quantityLabel(raw: string): string {
		const value = Number(raw);
		return Number.isFinite(value) ? formatNumber(value, { maximumFractionDigits: 3 }) : raw;
	}

	function quantityErrorMessage(error: QuantityValidationError, unit: string): string {
		switch (error) {
			case 'required':
				return t('purchaseOrders.errors.quantityRequired');
			case 'decimal':
				return t('purchaseOrders.errors.quantityDecimal');
			case 'positive':
				return t('purchaseOrders.errors.quantityPositive');
			case 'whole':
				return t('purchaseOrders.errors.quantityWhole', { unit });
		}
	}

	function costErrorMessage(error: UnitCostValidationError): string {
		switch (error) {
			case 'required':
				return t('purchaseOrders.errors.costRequired');
			case 'decimal':
				return t('purchaseOrders.errors.costDecimal');
			case 'positive':
				return t('purchaseOrders.errors.costPositive');
		}
	}

	function applyOrder(updated: PurchaseOrder) {
		orders = orders.some((order) => order.id === updated.id)
			? orders.map((order) => (order.id === updated.id ? updated : order))
			: [updated, ...orders];
	}

	async function refreshOrdersNow() {
		refreshing = true;
		listError = null;
		try {
			const list = await api.listPurchaseOrders({ limit: 200, offset: 0 });
			orders = list.items ?? [];
			if (!selectedId || !orders.some((order) => order.id === selectedId)) {
				selectedId = orders[0]?.id ?? null;
			}
		} catch (cause) {
			listError = describeError(cause);
		} finally {
			refreshing = false;
		}
	}

	function refreshOrders() {
		return mutationQueue.enqueue(refreshOrdersNow);
	}

	function selectOrder(id: string) {
		selectedId = id;
		notice = null;
		detailError = null;
	}

	async function onOrdersCreated(created: PurchaseOrder[]) {
		const first = created[0];
		if (!first) return;
		const createdIds = new Set(created.map((order) => order.id));
		orders = [...created, ...orders.filter((order) => !createdIds.has(order.id))];
		statusFilter = 'all';
		selectedId = first.id;
		notice = tp('purchaseOrders.createdNotice', created.length);
		await refreshOrders();
		if (selectedId && !orders.some((order) => order.id === selectedId)) {
			selectedId = first.id;
		}
	}

	async function saveNote() {
		const order = selectedOrder;
		if (!order || order.status !== 'draft' || !noteDirty || noteSaving) return;
		const orderId = order.id;
		const note = noteInput.trim() || null;
		noteSaving = true;
		detailError = null;
		try {
			await mutationQueue.enqueue(async () => {
				const updated = await api.updatePurchaseOrderNote(orderId, note);
				applyOrder(updated);
				if (selectedId === orderId) noteInput = updated.note ?? '';
			});
		} catch (cause) {
			if (selectedId === orderId) detailError = describeError(cause);
		} finally {
			noteSaving = false;
		}
	}

	async function addManualItem(event: SubmitEvent) {
		event.preventDefault();
		const order = selectedOrder;
		if (!order || order.status !== 'draft' || manualBusy) return;
		detailError = null;
		if (!manualProduct) {
			detailError = t('purchaseOrders.selectProductFirst');
			return;
		}
		const product = manualProduct;
		const quantity = validateQuantityInput(manualQuantity, product.unit.allows_fractional);
		if (!quantity.ok) {
			detailError = quantityErrorMessage(quantity.error, product.unit.code);
			return;
		}
		let unitCost: string | undefined;
		if (manualUnitCost.trim() !== '') {
			const cost = validateUnitCostInput(manualUnitCost);
			if (!cost.ok) {
				detailError = costErrorMessage(cost.error);
				return;
			}
			unitCost = cost.value;
		}

		const orderId = order.id;
		manualBusy = true;
		try {
			await mutationQueue.enqueue(async () => {
				const updated = await api.addPurchaseOrderItem(orderId, {
					product_id: product.id,
					quantity: quantity.value,
					...(unitCost !== undefined ? { unit_cost: unitCost } : {})
				});
				applyOrder(updated);
				manualProduct = null;
				manualQuantity = '1';
				manualUnitCost = '';
			});
		} catch (cause) {
			detailError = describeError(cause);
		} finally {
			manualBusy = false;
		}
	}

	function startEditItem(item: PurchaseOrderItem) {
		editingItemId = item.id;
		editQuantity = item.quantity;
		editUnitCost = item.unit_cost;
		detailError = null;
	}

	async function saveEditItem(item: PurchaseOrderItem) {
		const order = selectedOrder;
		if (!order || order.status !== 'draft' || itemBusy) return;
		const quantity = validateQuantityInput(editQuantity, true);
		if (!quantity.ok) {
			detailError = quantityErrorMessage(quantity.error, item.unit_code);
			return;
		}
		const cost = validateUnitCostInput(editUnitCost);
		if (!cost.ok) {
			detailError = costErrorMessage(cost.error);
			return;
		}
		const orderId = order.id;
		const itemId = item.id;
		itemBusy = true;
		detailError = null;
		try {
			await mutationQueue.enqueue(async () => {
				const updated = await api.updatePurchaseOrderItem(orderId, itemId, {
					quantity: quantity.value,
					unit_cost: cost.value
				});
				applyOrder(updated);
				editingItemId = null;
			});
		} catch (cause) {
			detailError = describeError(cause);
		} finally {
			itemBusy = false;
		}
	}

	async function removeItem(item: PurchaseOrderItem) {
		const order = selectedOrder;
		if (!order || order.status !== 'draft' || itemBusy) return;
		const orderId = order.id;
		const itemId = item.id;
		itemBusy = true;
		detailError = null;
		try {
			await mutationQueue.enqueue(async () => {
				const updated = await api.removePurchaseOrderItem(orderId, itemId);
				applyOrder(updated);
				if (editingItemId === itemId) editingItemId = null;
			});
		} catch (cause) {
			detailError = describeError(cause);
		} finally {
			itemBusy = false;
		}
	}

	function requestAction(kind: PendingActionKind, order: PurchaseOrder) {
		detailError = null;
		actionError = null;
		pendingAction = { kind, order };
	}

	function closeAction() {
		if (actionBusy) return;
		pendingAction = null;
		actionError = null;
	}

	function actionTitle(kind: PendingActionKind): string {
		switch (kind) {
			case 'confirm':
				return t('purchaseOrders.confirmTitle');
			case 'discard':
				return t('purchaseOrders.discardTitle');
			case 'cancel':
				return t('purchaseOrders.cancelTitle');
			case 'convert':
				return t('purchaseOrders.convertTitle');
		}
	}

	function actionDescription(kind: PendingActionKind): string {
		switch (kind) {
			case 'confirm':
				return t('purchaseOrders.confirmDescription');
			case 'discard':
				return t('purchaseOrders.discardDescription');
			case 'cancel':
				return t('purchaseOrders.cancelDescription');
			case 'convert':
				return t('purchaseOrders.convertDescription');
		}
	}

	function actionConfirmLabel(kind: PendingActionKind): string {
		switch (kind) {
			case 'confirm':
				return t('purchaseOrders.confirmAction');
			case 'discard':
				return t('purchaseOrders.discardAction');
			case 'cancel':
				return t('purchaseOrders.cancelAction');
			case 'convert':
				return t('purchaseOrders.convertAction');
		}
	}

	function actionVariant(kind: PendingActionKind) {
		return kind === 'discard' || kind === 'cancel'
			? ('destructive' as const)
			: ('default' as const);
	}

	async function runPendingAction() {
		if (!pendingAction || actionBusy) return;
		const { kind, order } = pendingAction;
		actionBusy = true;
		actionError = null;
		try {
			await mutationQueue.enqueue(async () => {
				if (kind === 'confirm') {
					const updated = await api.confirmPurchaseOrder(order.id);
					applyOrder(updated);
					notice = t('purchaseOrders.confirmedNotice');
					await refreshOrdersNow();
				} else if (kind === 'discard') {
					await api.discardPurchaseOrder(order.id);
					orders = orders.filter((candidate) => candidate.id !== order.id);
					if (selectedId === order.id) selectedId = orders[0]?.id ?? null;
					notice = t('purchaseOrders.discardedNotice');
					await refreshOrdersNow();
				} else if (kind === 'cancel') {
					const updated = await api.cancelPurchaseOrder(order.id);
					applyOrder(updated);
					notice = t('purchaseOrders.cancelledNotice');
					await refreshOrdersNow();
				} else {
					const updated = await api.convertPurchaseOrder(order.id);
					applyOrder(updated);
					pendingAction = null;
					if (updated.purchase_id) {
						await goto(`/operations/purchases?draft=${encodeURIComponent(updated.purchase_id)}`);
						return;
					}
					await refreshOrdersNow();
				}
				pendingAction = null;
			});
		} catch (cause) {
			actionError = describeError(cause);
		} finally {
			actionBusy = false;
		}
	}
</script>

<div class="grid gap-4">
	<header class="flex flex-wrap items-start justify-between gap-4">
		<div>
			<h1 class="text-xl font-semibold tracking-tight">{t('purchaseOrders.title')}</h1>
			<p class="mt-1 max-w-3xl text-sm text-muted-foreground">
				{t('purchaseOrders.description')}
			</p>
		</div>
		<Button type="button" onclick={() => (previewOpen = true)}>
			{t('purchaseOrders.generate')}
		</Button>
	</header>

	{#if listError}
		<p
			class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
			role="alert"
		>
			{listError}
		</p>
	{/if}
	{#if notice}
		<p
			class="rounded-md border border-primary/40 bg-primary/5 px-3 py-2 text-sm"
			role="status"
		>
			{notice}
		</p>
	{/if}

	<div class="grid items-start gap-4 lg:grid-cols-[minmax(0,420px)_minmax(0,1fr)]">
		<section class="grid gap-3 rounded-lg border border-border bg-card p-4">
			<div
				class="flex flex-wrap items-center gap-1"
				role="group"
				aria-label={t('purchaseOrders.filterAria')}
			>
				{#each STATUS_FILTERS as filter (filter)}
					<Button
						type="button"
						size="xs"
						variant={statusFilter === filter ? 'default' : 'outline'}
						aria-pressed={statusFilter === filter}
						onclick={() => (statusFilter = filter)}
					>
						{filterLabel(filter)}
					</Button>
				{/each}
				{#if refreshing}
					<span class="ml-auto text-xs text-muted-foreground">{t('common.loading')}</span>
				{/if}
			</div>

			{#if orders.length === 0}
				<p class="rounded-md border border-dashed border-border px-4 py-8 text-center text-sm text-muted-foreground">
					{t('purchaseOrders.empty')}
				</p>
			{:else if filteredOrders.length === 0}
				<p class="rounded-md border border-dashed border-border px-4 py-8 text-center text-sm text-muted-foreground">
					{t('purchaseOrders.emptyFiltered')}
				</p>
			{:else}
				<ul class="grid max-h-[70vh] gap-2 overflow-y-auto pr-1">
					{#each filteredOrders as order (order.id)}
						<li>
							<button
								type="button"
								class={cn(
									'w-full cursor-pointer rounded-lg border px-3 py-2.5 text-left transition-colors focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none',
									selectedId === order.id ? 'border-primary bg-muted/40' : 'border-border hover:bg-muted/20'
								)}
								aria-current={selectedId === order.id ? 'true' : undefined}
								onclick={() => selectOrder(order.id)}
							>
								<div class="flex items-center justify-between gap-2">
									<span class="font-mono text-xs font-medium tabular-nums">
										{docNumberLabel(order)}
									</span>
									<Badge variant={statusVariant(order.status)}>{statusLabel(order.status)}</Badge>
								</div>
								<div class="mt-1 truncate text-sm font-medium">
									{order.supplier_name ?? t('common.none')}
								</div>
								<div class="mt-1 flex items-center justify-between gap-2 text-xs text-muted-foreground">
									<span>{tp('common.itemCount', order.item_count)}</span>
									<span class="font-medium text-foreground tabular-nums">
										{formatMoney(order.total)}
									</span>
								</div>
								<div class="mt-1 grid gap-0.5 text-[0.68rem] text-muted-foreground">
									<span>{t('purchaseOrders.createdAt', { date: formatDateTime(order.created_at) })}</span>
									{#if order.confirmed_at}
										<span>
											{t('purchaseOrders.confirmedAt', { date: formatDateTime(order.confirmed_at) })}
										</span>
									{/if}
									{#if order.cancelled_at}
										<span>
											{t('purchaseOrders.cancelledAt', { date: formatDateTime(order.cancelled_at) })}
										</span>
									{/if}
									{#if order.converted_at}
										<span>
											{t('purchaseOrders.convertedAt', { date: formatDateTime(order.converted_at) })}
										</span>
									{/if}
								</div>
							</button>
						</li>
					{/each}
				</ul>
			{/if}
		</section>

		<section class="rounded-lg border border-border bg-card p-4">
			{#if !selectedOrder}
				<div
					class="rounded-md border border-dashed border-border px-4 py-12 text-center text-sm text-muted-foreground"
				>
					{t('purchaseOrders.selectOrder')}
				</div>
			{:else}
				{@const order = selectedOrder}
				<div class="grid gap-4">
					<header class="flex flex-wrap items-start justify-between gap-3 border-b border-border pb-4">
						<div class="grid min-w-0 gap-1">
							<div class="flex flex-wrap items-center gap-2">
								<h2 class="text-lg font-semibold tracking-tight">{docNumberLabel(order)}</h2>
								<Badge variant={statusVariant(order.status)}>{statusLabel(order.status)}</Badge>
							</div>
							<p class="text-sm text-muted-foreground">
								{order.supplier_name ?? t('common.none')}
								{#if order.supplier_tax_id}
									· {t('purchaseOrders.supplierTaxId', { taxId: order.supplier_tax_id })}
								{/if}
							</p>
							<div class="flex flex-wrap gap-x-3 gap-y-0.5 text-xs text-muted-foreground">
								<span>
									{t('purchaseOrders.createdAt', { date: formatDateTime(order.created_at) })}
								</span>
								{#if order.confirmed_at}
									<span>
										{t('purchaseOrders.confirmedAt', { date: formatDateTime(order.confirmed_at) })}
									</span>
								{/if}
								{#if order.cancelled_at}
									<span>
										{t('purchaseOrders.cancelledAt', { date: formatDateTime(order.cancelled_at) })}
									</span>
								{/if}
								{#if order.converted_at}
									<span>
										{t('purchaseOrders.convertedAt', { date: formatDateTime(order.converted_at) })}
									</span>
								{/if}
							</div>
							{#if order.purchase_id}
								<div class="flex flex-wrap items-center gap-2 text-xs">
									<span class="text-muted-foreground">{t('purchaseOrders.linkedPurchase')}:</span>
									<a
										class="font-medium text-primary underline-offset-4 hover:underline"
										href={`/operations/purchases?draft=${encodeURIComponent(order.purchase_id)}`}
									>
										{t('purchaseOrders.openLinkedPurchase')}
									</a>
									<span class="font-mono text-[0.68rem] text-muted-foreground">
										{order.purchase_id}
									</span>
								</div>
							{/if}
							{#if isCommercialPdfAvailable('purchase_order', order.status)}
								<div class="mt-1.5">
									<PdfActions
										path={commercialPdfPath('purchase_order', order.id)}
										filename={docNumberLabel(order)}
									/>
								</div>
							{/if}
						</div>

						<div class="flex flex-wrap items-center gap-2">
							{#if order.status === 'draft'}
								<Button
									type="button"
									variant="ghost"
									size="sm"
									class="text-destructive hover:bg-destructive/15 hover:text-destructive"
									onclick={() => requestAction('discard', order)}
								>
									{t('purchaseOrders.discard')}
								</Button>
								<Button
									type="button"
									size="sm"
									disabled={order.items.length === 0}
									onclick={() => requestAction('confirm', order)}
								>
									{t('purchaseOrders.confirm')}
								</Button>
							{:else if order.status === 'confirmed'}
								<Button
									type="button"
									variant="ghost"
									size="sm"
									class="text-destructive hover:bg-destructive/15 hover:text-destructive"
									onclick={() => requestAction('cancel', order)}
								>
									{t('purchaseOrders.cancel')}
								</Button>
								<Button type="button" size="sm" onclick={() => requestAction('convert', order)}>
									{t('purchaseOrders.convert')}
								</Button>
							{/if}
						</div>
					</header>

					{#if detailError}
						<p
							class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
							role="alert"
						>
							{detailError}
						</p>
					{/if}
					{#if order.status === 'draft' && order.items.length === 0}
						<p class="text-xs text-muted-foreground">{t('purchaseOrders.confirmRequiresLine')}</p>
					{/if}

					<section class="grid gap-2 rounded-lg border border-border bg-background p-4">
						<div class="flex items-center justify-between gap-2">
							<h3 class="text-sm font-semibold">{t('common.note')}</h3>
							{#if order.status === 'draft'}
								<Button
									type="button"
									size="xs"
									variant="outline"
									disabled={noteSaving || !noteDirty}
									onclick={saveNote}
								>
									{noteSaving ? t('common.saving') : t('purchaseOrders.saveNote')}
								</Button>
							{/if}
						</div>
						{#if order.status === 'draft'}
							<textarea
								id="order-note"
								rows="2"
								maxlength={PURCHASE_ORDER_NOTE_MAX_LENGTH}
								bind:value={noteInput}
								disabled={noteSaving}
								placeholder={t('purchaseOrders.notePlaceholder')}
								class="flex min-h-16 w-full rounded-md border border-input bg-transparent px-2.5 py-2 text-sm shadow-xs outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-50"
							></textarea>
							<p class="text-xs text-muted-foreground">
								{t('purchaseOrders.noteHint', { max: PURCHASE_ORDER_NOTE_MAX_LENGTH })}
							</p>
						{:else}
							<p class="text-sm text-muted-foreground">{order.note || t('common.none')}</p>
						{/if}
					</section>

					<section class="grid gap-3 rounded-lg border border-border bg-background p-4">
						<div class="flex flex-wrap items-center justify-between gap-2">
							<h3 class="text-sm font-semibold">{t('common.items')}</h3>
							<span class="font-mono text-xs font-semibold tabular-nums">
								{t('common.total')}: {formatMoney(order.total)}
							</span>
						</div>

						{#if order.status === 'draft'}
							<form
								class="grid gap-3 rounded-md border border-dashed border-border p-3 md:grid-cols-[minmax(0,2fr)_minmax(0,1fr)_minmax(0,1fr)_auto]"
								onsubmit={addManualItem}
							>
								<ProductPicker
									id="order-add-product"
									label={t('common.product')}
									selected={manualProduct}
									disabled={manualBusy}
									onPick={(product) => {
										manualProduct = product;
									}}
								/>
								<div class="grid gap-1.5">
									<Label for="order-add-qty">{t('common.quantity')}</Label>
									<Input
										id="order-add-qty"
										type="text"
										inputmode="decimal"
										bind:value={manualQuantity}
										disabled={manualBusy}
										class="text-right tabular-nums"
									/>
								</div>
								<div class="grid gap-1.5">
									<Label for="order-add-cost">{t('common.unitCost')}</Label>
									<Input
										id="order-add-cost"
										type="text"
										inputmode="decimal"
										bind:value={manualUnitCost}
										placeholder={t('purchaseOrders.unitCostPlaceholder')}
										disabled={manualBusy}
										class="text-right tabular-nums"
									/>
								</div>
								<div class="grid gap-1.5">
									<span class="hidden text-sm leading-none font-medium select-none md:block" aria-hidden="true"
										>&nbsp;</span
									>
									<Button type="submit" class="h-9 whitespace-nowrap" disabled={manualBusy}>
										{t('purchaseOrders.addLine')}
									</Button>
								</div>
								<p class="text-xs text-muted-foreground md:col-span-4">
									{t('purchaseOrders.unitCostHint')}
								</p>
							</form>
						{/if}

						{#if order.items.length === 0}
							<p
								class="rounded-md border border-dashed border-border px-4 py-6 text-center text-sm text-muted-foreground"
							>
								{order.status === 'draft'
									? t('purchaseOrders.emptyDraft')
									: t('purchaseOrders.noItems')}
							</p>
						{:else}
							<div class="overflow-x-auto rounded-md border border-border">
								<Table>
									<TableHeader>
										<TableRow>
											<TableHead>{t('common.product')}</TableHead>
											<TableHead class="text-right">{t('common.quantity')}</TableHead>
											<TableHead class="text-right">{t('common.unitCost')}</TableHead>
											<TableHead class="text-right">{t('common.subtotal')}</TableHead>
											{#if order.status === 'draft'}
												<TableHead class="text-right">{t('common.actions')}</TableHead>
											{/if}
										</TableRow>
									</TableHeader>
									<TableBody>
										{#each order.items as item (item.id)}
											<TableRow>
												<TableCell>
													<div class="font-medium">{item.product_name}</div>
													<div class="text-xs text-muted-foreground">
														{#if item.product_sku}{item.product_sku} · {/if}{item.unit_code}
													</div>
												</TableCell>
												{#if order.status === 'draft' && editingItemId === item.id}
													<TableCell class="text-right">
														<Input
															type="text"
															inputmode="decimal"
															aria-label={`${t('common.quantity')} ${item.product_name}`}
															bind:value={editQuantity}
															disabled={itemBusy}
															class="ml-auto h-8 w-24 text-right tabular-nums"
														/>
													</TableCell>
													<TableCell class="text-right">
														<Input
															type="text"
															inputmode="decimal"
															aria-label={`${t('common.unitCost')} ${item.product_name}`}
															bind:value={editUnitCost}
															disabled={itemBusy}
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
																disabled={itemBusy}
																onclick={() => saveEditItem(item)}
															>
																{t('common.saveInline')}
															</Button>
															<Button
																type="button"
																size="xs"
																variant="ghost"
																disabled={itemBusy}
																onclick={() => (editingItemId = null)}
															>
																{t('common.cancel')}
															</Button>
														</div>
													</TableCell>
												{:else}
													<TableCell class="text-right tabular-nums">
														{quantityLabel(item.quantity)}
													</TableCell>
													<TableCell class="text-right tabular-nums">
														{formatMoney(item.unit_cost)}
													</TableCell>
													<TableCell class="text-right font-medium tabular-nums">
														{formatMoney(item.subtotal)}
													</TableCell>
													{#if order.status === 'draft'}
														<TableCell class="text-right">
															<div class="flex justify-end gap-1">
																<Button
																	type="button"
																	size="xs"
																	variant="ghost"
																	disabled={itemBusy}
																	onclick={() => startEditItem(item)}
																>
																	{t('common.edit')}
																</Button>
																<Button
																	type="button"
																	size="xs"
																	variant="ghost"
																	class="text-destructive hover:bg-destructive/15 hover:text-destructive"
																	disabled={itemBusy}
																	onclick={() => removeItem(item)}
																>
																	{t('common.remove')}
																</Button>
															</div>
														</TableCell>
													{/if}
												{/if}
											</TableRow>
										{/each}
									</TableBody>
								</Table>
							</div>
						{/if}
					</section>
				</div>
			{/if}
		</section>
	</div>
</div>

<PurchaseOrderPreviewDialog
	open={previewOpen}
	{suppliers}
	onClose={() => (previewOpen = false)}
	onCreated={onOrdersCreated}
/>

<Dialog
	open={pendingAction !== null}
	onOpenChange={(value) => !value && !actionBusy && closeAction()}
>
	<DialogContent class="sm:max-w-md" data-slot="purchase-order-action-dialog">
		{#if pendingAction}
			<DialogHeader>
				<DialogTitle>{actionTitle(pendingAction.kind)}</DialogTitle>
				<DialogDescription>{actionDescription(pendingAction.kind)}</DialogDescription>
			</DialogHeader>
			{#if actionError}
				<p
					class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
					role="alert"
				>
					{actionError}
				</p>
			{/if}
			<DialogFooter>
				<Button
					type="button"
					variant="secondary"
					size="sm"
					disabled={actionBusy}
					onclick={closeAction}
				>
					{t('common.cancel')}
				</Button>
				<Button
					type="button"
					variant={actionVariant(pendingAction.kind)}
					size="sm"
					disabled={actionBusy}
					onclick={runPendingAction}
				>
					{actionBusy ? t('common.saving') : actionConfirmLabel(pendingAction.kind)}
				</Button>
			</DialogFooter>
		{/if}
	</DialogContent>
</Dialog>
