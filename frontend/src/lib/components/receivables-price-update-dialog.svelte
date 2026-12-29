<script lang="ts">
	import { untrack } from 'svelte';
	import {
		api,
		ApiError,
		type ApplyBatchPriceUpdatesResponse,
		type BatchPriceUpdatePreview
	} from '$lib/api/client';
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
	import { formatIsoDate } from '$lib/dates';
	import {
		currentLocale,
		formatDocNumber,
		formatMoney,
		t,
		tp
	} from '$lib/i18n/index.svelte.ts';
	import { formatUnpaidPercent } from '$lib/price-updates';
	import {
		buildBatchPriceUpdatePayload,
		clearBatchSelection,
		initialBatchSelection,
		isBatchCustomerSelected,
		newBatchPriceUpdateIdempotencyKey,
		summarizeBatchSelection,
		toggleBatchCustomer,
		toggleBatchSale,
		type BatchPriceUpdateIdempotency,
		type BatchPriceUpdateSelection
	} from '$lib/receivables-price-updates';

	let {
		open,
		onClose,
		onApplied
	}: {
		open: boolean;
		onClose: () => void;
		onApplied: (result: ApplyBatchPriceUpdatesResponse) => Promise<void> | void;
	} = $props();

	let loading = $state(false);
	let loadError = $state<string | null>(null);
	let preview = $state<BatchPriceUpdatePreview | null>(null);
	let selection = $state<BatchPriceUpdateSelection>({});
	let expanded = $state<Record<string, boolean>>({});
	let note = $state('');
	let applying = $state(false);
	let applyError = $state<string | null>(null);
	let result = $state<ApplyBatchPriceUpdatesResponse | null>(null);
	let idempotency = $state<BatchPriceUpdateIdempotency | null>(null);
	// Not reactive: only guards stale responses against the current load.
	let requestToken = 0;

	const customers = $derived(preview?.customers ?? []);
	const summary = $derived(summarizeBatchSelection(customers, selection));

	async function loadPreview() {
		const token = ++requestToken;
		loading = true;
		loadError = null;
		preview = null;
		result = null;
		applyError = null;
		idempotency = null;
		selection = {};
		expanded = {};
		note = '';
		try {
			const next = await api.getBatchPriceUpdatePreview();
			if (token !== requestToken) return;
			preview = next;
			selection = initialBatchSelection(next.customers);
		} catch (cause) {
			if (token !== requestToken) return;
			loadError = failure(cause, t('reports.receivables.priceUpdates.loadFailed'));
		} finally {
			if (token === requestToken) loading = false;
		}
	}

	$effect(() => {
		if (!open) {
			requestToken += 1;
			return;
		}
		untrack(() => {
			void loadPreview();
		});
	});

	function failure(cause: unknown, fallback: string): string {
		if (cause instanceof ApiError) {
			return cause.problem?.detail ?? fallback;
		}
		return fallback;
	}

	function signedMoney(value: string): string {
		const formatted = formatMoney(value);
		if (formatted === '0.00') return formatted;
		return formatted.startsWith('-') || formatted.startsWith('+') ? formatted : `+${formatted}`;
	}

	function quantityLabel(raw: string): string {
		const value = Number(raw);
		return Number.isFinite(value) ? String(value) : raw;
	}

	function toggleExpanded(saleId: string) {
		expanded = { ...expanded, [saleId]: expanded[saleId] !== true };
	}

	async function applyUpdates() {
		const current = preview;
		if (applying || !current) return;
		if (summary.saleCount === 0) {
			applyError = t('reports.receivables.priceUpdates.noSalesSelected');
			return;
		}
		applyError = null;
		applying = true;
		try {
			const built = buildBatchPriceUpdatePayload({
				customers: current.customers,
				selection,
				note,
				idempotency,
				createKey: newBatchPriceUpdateIdempotencyKey
			});
			idempotency = built.idempotency;
			const response = await api.applyBatchPriceUpdates(built.payload);
			idempotency = null;
			result = response;
			await onApplied(response);
		} catch (cause) {
			applyError = failure(cause, t('reports.receivables.priceUpdates.applyFailed'));
		} finally {
			applying = false;
		}
	}
</script>

<Dialog open={open} onOpenChange={(next) => !next && onClose()}>
	<DialogContent
		class="max-h-[85vh] overflow-y-auto sm:max-w-2xl"
		data-slot="receivables-price-update-dialog"
	>
		<DialogHeader>
			<DialogTitle class="text-base">
				{t('reports.receivables.priceUpdates.title')}
			</DialogTitle>
			<DialogDescription>
				{t('reports.receivables.priceUpdates.subtitle')}
			</DialogDescription>
		</DialogHeader>

		{#if loading}
			<p class="text-sm text-muted-foreground" role="status">
				{t('reports.receivables.priceUpdates.loading')}
			</p>
		{:else if loadError}
			<div class="grid gap-3">
				<p class="text-sm text-destructive" role="alert">{loadError}</p>
				<DialogFooter>
					<Button type="button" variant="secondary" size="sm" onclick={onClose}>
						{t('reports.receivables.priceUpdates.close')}
					</Button>
				</DialogFooter>
			</div>
		{:else if result}
			<div class="grid gap-3">
				<div
					class="grid gap-2 rounded-lg border border-border bg-muted/30 p-3.5"
					role="status"
				>
					<p class="text-sm font-semibold text-primary">
						{t('reports.receivables.priceUpdates.applied')}
					</p>
					<p class="text-xs text-muted-foreground tabular-nums">
						{tp(
							'reports.receivables.priceUpdates.salesUpdated',
							result.sale_count
						)}
						·
						{tp(
							'reports.receivables.priceUpdates.debitNotesIssued',
							result.debit_notes.length
						)}
					</p>
					{#if result.debit_notes.length > 0}
						<div class="flex flex-wrap items-center gap-1.5">
							{#each result.debit_notes as debitNote (debitNote.id)}
								<Badge variant="secondary" class="font-mono text-xs tabular-nums">
									{formatDocNumber('debit_note', debitNote.doc_number) ?? debitNote.id}
								</Badge>
							{/each}
						</div>
					{/if}
					<div class="flex items-center justify-between gap-2 text-xs">
						<span class="text-muted-foreground">
							{t('reports.receivables.priceUpdates.totalDelta')}
						</span>
						<span class="font-semibold text-primary tabular-nums">
							{signedMoney(result.total_delta)}
						</span>
					</div>
				</div>
				<DialogFooter>
					<Button type="button" variant="secondary" size="sm" onclick={onClose}>
						{t('reports.receivables.priceUpdates.close')}
					</Button>
				</DialogFooter>
			</div>
		{:else if preview && !preview.enabled}
			<div class="grid gap-3">
				<p class="text-sm text-muted-foreground">
					{t('reports.receivables.priceUpdates.disabled')}
				</p>
				<DialogFooter>
					<Button type="button" variant="secondary" size="sm" onclick={onClose}>
						{t('reports.receivables.priceUpdates.close')}
					</Button>
				</DialogFooter>
			</div>
		{:else if preview && customers.length === 0}
			<div class="grid gap-3">
				<p class="text-sm text-muted-foreground">
					{t('reports.receivables.priceUpdates.empty')}
				</p>
				<DialogFooter>
					<Button type="button" variant="secondary" size="sm" onclick={onClose}>
						{t('reports.receivables.priceUpdates.close')}
					</Button>
				</DialogFooter>
			</div>
		{:else if preview}
			<div class="grid gap-3">
				<div class="flex flex-wrap items-center justify-between gap-2">
					<span class="text-xs text-muted-foreground">
						{t('reports.receivables.priceUpdates.customer')}
					</span>
					<div class="flex items-center gap-2">
						<Button
							type="button"
							variant="outline"
							size="xs"
							disabled={applying}
							onclick={() => (selection = initialBatchSelection(customers))}
						>
							{t('reports.receivables.priceUpdates.selectAll')}
						</Button>
						<Button
							type="button"
							variant="outline"
							size="xs"
							disabled={applying}
							onclick={() => (selection = clearBatchSelection(customers))}
						>
							{t('reports.receivables.priceUpdates.clearSelection')}
						</Button>
					</div>
				</div>

				<div class="grid gap-3">
					{#each customers as customer (customer.customer_id)}
						{@const customerSelected = isBatchCustomerSelected(selection, customer)}
						<article class="overflow-hidden rounded-lg border border-border bg-card">
							<div
								class="flex items-start justify-between gap-3 border-b border-border bg-muted/30 p-3"
							>
								<label class="flex min-w-0 cursor-pointer items-start gap-2.5">
									<input
										type="checkbox"
										class="mt-1 size-4 accent-primary"
										checked={customerSelected}
										disabled={applying}
										aria-label={t(
											'reports.receivables.priceUpdates.selectCustomer',
											{ customer: customer.customer_name }
										)}
										onchange={() => (selection = toggleBatchCustomer(selection, customer))}
									/>
									<span class="grid min-w-0 gap-0.5">
										<span class="font-medium">{customer.customer_name}</span>
										<span class="text-xs text-muted-foreground">
											{customer.customer_tax_id ?? t('common.none')}
										</span>
									</span>
								</label>
								<span class="shrink-0 text-right">
									<span class="block text-[11px] text-muted-foreground">
										{t('reports.receivables.priceUpdates.delta')}
									</span>
									<span class="block text-sm font-semibold text-primary tabular-nums">
										{signedMoney(customer.total_delta)}
									</span>
								</span>
							</div>

							<ul class="divide-y divide-border">
								{#each customer.sales as sale (sale.sale_id)}
									{@const saleLabel =
										formatDocNumber('sale', sale.sale_doc_number) ??
										sale.sale_id.slice(0, 8)}
									{@const checked = selection[sale.sale_id] === true}
									{@const itemsOpen = expanded[sale.sale_id] === true}
									<li class="p-3">
										<div class="flex items-start justify-between gap-3">
											<label class="flex min-w-0 cursor-pointer items-start gap-2.5">
												<input
													type="checkbox"
													class="mt-1 size-4 accent-primary"
													checked={checked}
													disabled={applying}
													aria-label={t(
														'reports.receivables.priceUpdates.selectSale',
														{ label: saleLabel }
													)}
													onchange={() =>
														(selection = toggleBatchSale(selection, sale.sale_id))}
												/>
												<span class="grid min-w-0 gap-1">
													<span class="flex flex-wrap items-center gap-1.5">
														<span class="font-mono text-xs font-semibold tabular-nums">
															{saleLabel}
														</span>
														<Badge variant="secondary" class="text-[10px]">
															{t('account.priceUpdate.unpaidBadge', {
																percent: formatUnpaidPercent(sale.unpaid_ratio)
															})}
														</Badge>
														{#if sale.due_date}
															<span class="text-[11px] text-muted-foreground tabular-nums">
																{t('account.dueOn', {
																	date: formatIsoDate(sale.due_date, currentLocale())
																})}
															</span>
														{/if}
													</span>
													<span class="text-[11px] text-muted-foreground tabular-nums">
														{t('account.priceUpdate.baseDue', {
															amount: formatMoney(sale.base_outstanding)
														})}
														· {t('account.priceUpdate.updatedDue')}
														<strong class="font-semibold text-foreground">
															{formatMoney(sale.updated_outstanding)}
														</strong>
													</span>
												</span>
											</label>
											<span class="grid shrink-0 justify-items-end gap-1 text-right">
												<span class="text-sm font-semibold text-primary tabular-nums">
													{signedMoney(sale.delta_total)}
												</span>
												{#if sale.items.length > 0}
													<Button
														type="button"
														variant="ghost"
														size="xs"
														aria-expanded={itemsOpen}
														onclick={() => toggleExpanded(sale.sale_id)}
													>
														{itemsOpen ? '▾' : '▸'}
														{t('common.items')}
													</Button>
												{/if}
											</span>
										</div>

										{#if itemsOpen && sale.items.length > 0}
											<div class="mt-2 overflow-x-auto rounded-md border border-border">
												<Table>
													<TableHeader>
														<TableRow>
															<TableHead class="text-xs">{t('common.product')}</TableHead>
															<TableHead class="text-right text-xs">
																{t('common.quantity')}
															</TableHead>
															<TableHead class="text-right text-xs">
																{t('products.price')}
															</TableHead>
															<TableHead class="text-right text-xs">
																{t('reports.receivables.priceUpdates.delta')}
															</TableHead>
														</TableRow>
													</TableHeader>
													<TableBody>
														{#each sale.items as item (item.sale_item_id)}
															{@const qty = `${quantityLabel(item.net_quantity)}${item.unit_code ? ` ${item.unit_code}` : ''}`}
															<TableRow>
																<TableCell class="text-xs">
																	{item.product_name}
																</TableCell>
																<TableCell class="text-right text-xs tabular-nums">
																	{qty}
																</TableCell>
																<TableCell class="text-right text-xs tabular-nums">
																	{formatMoney(item.previous_unit_price)} →
																	{formatMoney(item.new_unit_price)}
																</TableCell>
																<TableCell
																	class="text-right text-xs font-semibold text-primary tabular-nums"
																>
																	{signedMoney(item.delta_amount)}
																</TableCell>
															</TableRow>
														{/each}
													</TableBody>
												</Table>
											</div>
										{/if}
									</li>
								{/each}
							</ul>
						</article>
					{/each}
				</div>

				<div class="grid gap-1.5">
					<Label for="batch-price-update-note">
						{t('reports.receivables.priceUpdates.note')}
					</Label>
					<Input
						id="batch-price-update-note"
						type="text"
						maxlength={500}
						placeholder={t('reports.receivables.priceUpdates.notePlaceholder')}
						bind:value={note}
						disabled={applying}
					/>
				</div>

				<div
					class="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-muted/30 px-2.5 py-2 text-xs"
				>
					<span class="text-muted-foreground tabular-nums">
						{tp('reports.receivables.priceUpdates.customerCount', summary.customerCount)}
						·
						{tp('reports.receivables.priceUpdates.saleCount', summary.saleCount)}
					</span>
					<span class="font-semibold text-primary tabular-nums">
						{signedMoney(summary.totalDelta)}
					</span>
				</div>

				{#if applyError}
					<p class="text-sm text-destructive" role="alert">{applyError}</p>
				{/if}

				<DialogFooter>
					<Button
						type="button"
						variant="outline"
						size="sm"
						disabled={applying}
						onclick={onClose}
					>
						{t('reports.receivables.priceUpdates.cancel')}
					</Button>
					<Button
						type="button"
						size="sm"
						disabled={applying || summary.saleCount === 0}
						onclick={applyUpdates}
					>
						{applying
							? t('reports.receivables.priceUpdates.applying')
							: t('reports.receivables.priceUpdates.apply')}
					</Button>
				</DialogFooter>
			</div>
		{/if}
	</DialogContent>
</Dialog>
