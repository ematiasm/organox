<script lang="ts">
	import {
		api,
		ApiError,
		type CustomerUnpaidSales,
		type UnpaidSaleDetail
	} from '$lib/api/client';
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
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { formatIsoDate, isOverdueDate, todayInTimezone } from '$lib/dates';
	import {
		currentLocale,
		formatDateTime,
		formatDocNumber,
		formatMoney,
		formatNumber,
		t,
		tp
	} from '$lib/i18n/index.svelte.ts';
	import { parseCents } from '$lib/money';
	import { customerUnpaidSalesPdfPath } from '$lib/pdf';
	import { formatUnpaidPercent } from '$lib/price-updates';
	import { currentTimezone } from '$lib/settings.svelte.ts';

	let {
		open,
		customerId,
		customerName = null,
		onClose
	}: {
		open: boolean;
		customerId: string;
		customerName?: string | null;
		onClose: () => void;
	} = $props();

	let loading = $state(false);
	let loadError = $state<string | null>(null);
	let data = $state<CustomerUnpaidSales | null>(null);
	let loadSeq = 0;

	const todayIso = $derived(todayInTimezone(currentTimezone()));

	function failure(error: unknown): string {
		if (error instanceof ApiError) {
			return (
				error.problem?.detail ?? t('account.serverRejected', { status: error.status })
			);
		}
		return t('account.unpaidSales.loadFailed');
	}

	async function loadUnpaidSales(id: string) {
		const seq = ++loadSeq;
		loading = true;
		loadError = null;
		data = null;
		try {
			const result = await api.getCustomerUnpaidSales(id);
			if (seq !== loadSeq) return;
			data = result;
		} catch (error) {
			if (seq !== loadSeq) return;
			loadError = failure(error);
		} finally {
			if (seq === loadSeq) loading = false;
		}
	}

	$effect(() => {
		const isOpen = open;
		const id = customerId;
		if (!isOpen) {
			++loadSeq;
			loading = false;
			loadError = null;
			data = null;
			return;
		}
		void loadUnpaidSales(id);
	});

	function isPartiallyPaid(sale: UnpaidSaleDetail): boolean {
		const allocated = parseCents(sale.allocated) ?? 0n;
		return allocated > 0n;
	}

	function isNonZero(value: string): boolean {
		const cents = parseCents(value);
		return cents !== null && cents !== 0n;
	}

	function quantityLabel(raw: string): string {
		const value = Number(raw);
		return Number.isFinite(value) ? formatNumber(value, { maximumFractionDigits: 3 }) : raw;
	}

	/** Signed money for adjustments: keeps a minus, prefixes a plus. */
	function signedMoney(value: string): string {
		const formatted = formatMoney(value);
		return formatted.startsWith('-') || formatted.startsWith('+') ? formatted : `+${formatted}`;
	}

	const pdfFilename = $derived(
		`${t('account.unpaidSales.pdfFilenamePrefix')}-${(data?.customer_name ?? customerName ?? customerId).trim()}`
	);
	const pdfDisabled = $derived(loading || !!loadError || !data || data.sales.length === 0);
</script>

<Dialog open={open} onOpenChange={(next) => !next && onClose()}>
	<DialogContent
		class="max-h-[85vh] overflow-y-auto sm:max-w-2xl"
		data-slot="customer-unpaid-sales-dialog"
	>
		<DialogHeader>
			<DialogTitle class="text-base">{t('account.unpaidSales.title')}</DialogTitle>
			<DialogDescription>{t('account.unpaidSales.description')}</DialogDescription>
		</DialogHeader>

		{#if loading}
			<p class="py-6 text-center text-sm text-muted-foreground">
				{t('account.unpaidSales.loading')}
			</p>
		{:else if loadError}
			<p class="text-sm text-destructive" role="alert">{loadError}</p>
		{:else if data && data.sales.length === 0}
			<p class="py-6 text-center text-sm text-muted-foreground">
				{t('account.unpaidSales.empty')}
			</p>
		{:else if data}
			<div
				class="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-muted/30 px-3 py-2 text-xs"
				data-slot="unpaid-sales-summary"
			>
				<span class="font-medium">
					{tp('account.unpaidSales.summaryCount', data.sales.length)}
				</span>
				<span class="flex items-baseline gap-1.5">
					<span class="text-muted-foreground">{t('account.unpaidSales.totalDue')}</span>
					<span class="text-sm font-semibold tabular-nums">
						{formatMoney(data.outstanding_total)}
					</span>
				</span>
			</div>

			<div class="grid min-w-0 grid-cols-1 gap-3">
				{#each data.sales as sale (sale.sale_id)}
					<article
						class="min-w-0 overflow-hidden rounded-lg border border-border bg-card"
						data-slot="unpaid-sale-card"
					>
						<header class="grid min-w-0 grid-cols-1 gap-1.5 p-3">
							<div class="flex flex-wrap items-center gap-1.5">
								<span class="font-mono text-xs font-semibold tabular-nums">
									{formatDocNumber('sale', sale.doc_number) ?? sale.sale_id.slice(0, 8)}
								</span>
								{#if isPartiallyPaid(sale)}
									<Badge
										variant="outline"
										class="border-warn/40 bg-warn/10 text-[11px] text-warn"
									>
										{t('account.partiallyPaid')}
									</Badge>
								{:else}
									<Badge variant="secondary" class="text-[11px]">
										{t('account.unpaid')}
									</Badge>
								{/if}
								{#if isOverdueDate(sale.due_date, todayIso)}
									<Badge variant="destructive" class="text-[11px]">
										{t('common.overdue')}
									</Badge>
								{/if}
							</div>
							<div
								class="flex flex-wrap items-center gap-x-2 gap-y-1 text-[11px] text-muted-foreground"
							>
								<span>{formatDateTime(sale.completed_at)}</span>
								{#if sale.due_date}
									<span>
										· {t('account.dueOn', {
											date: formatIsoDate(sale.due_date, currentLocale())
										})}
									</span>
								{/if}
							</div>
						</header>

						{#if sale.items.length === 0}
							<p class="border-t border-border px-3 py-2.5 text-xs text-muted-foreground">
								{t('account.unpaidSales.noItems')}
							</p>
						{:else}
							<div class="overflow-x-auto border-t border-border">
								<Table>
									<TableHeader>
										<TableRow>
											<TableHead>{t('account.unpaidSales.item')}</TableHead>
											<TableHead class="text-right">{t('account.unpaidSales.qty')}</TableHead>
											<TableHead class="text-right">
												{t('account.unpaidSales.unitPrice')}
											</TableHead>
											<TableHead class="text-right">{t('common.subtotal')}</TableHead>
										</TableRow>
									</TableHeader>
									<TableBody>
										{#each sale.items as item (item.id)}
											<TableRow>
												<TableCell class="text-xs">
													<div class="font-medium">{item.product_name}</div>
													{#if item.product_sku?.trim()}
														<div class="text-[11px] text-muted-foreground">
															{item.product_sku.trim()}
														</div>
													{/if}
												</TableCell>
												<TableCell class="text-right text-xs tabular-nums">
													{quantityLabel(item.quantity)}{#if item.unit_code.trim()}
														{item.unit_code.trim()}{/if}
												</TableCell>
												<TableCell class="text-right text-xs tabular-nums">
													{formatMoney(item.unit_price)}
												</TableCell>
												<TableCell class="text-right text-xs font-medium tabular-nums">
													{formatMoney(item.subtotal)}
												</TableCell>
											</TableRow>
										{/each}
									</TableBody>
								</Table>
							</div>
						{/if}

						{#if sale.debit_notes.length > 0}
							<div
								class="border-t border-border px-3 py-2.5"
								data-slot="unpaid-sale-debit-notes"
							>
								<h4
									class="text-[11px] font-semibold uppercase tracking-wide text-muted-foreground"
								>
									{t('account.unpaidSales.debitNotesHeading')}
								</h4>
								<div class="mt-2 grid gap-2">
									{#each sale.debit_notes as note (note.id)}
										<div
											class="rounded-md border border-border bg-muted/20"
											data-slot="unpaid-sale-debit-note"
										>
											<div
												class="flex flex-wrap items-center justify-between gap-2 px-2.5 py-1.5"
											>
												<div class="flex flex-wrap items-center gap-1.5">
													<Badge
														variant="outline"
														class="font-mono text-[10px] tabular-nums"
													>
														{formatDocNumber('debit_note', note.doc_number)}
													</Badge>
													<span
														class="text-[11px] text-muted-foreground tabular-nums"
													>
														{formatDateTime(note.created_at)}
													</span>
													<Badge variant="secondary" class="text-[10px]">
														{t('account.priceUpdate.unpaidBadge', {
															percent: formatUnpaidPercent(note.unpaid_ratio)
														})}
													</Badge>
												</div>
												<span class="text-xs font-semibold tabular-nums">
													{signedMoney(note.total)}
												</span>
											</div>
											{#if note.items.length > 0}
												<ul class="border-t border-dashed border-border px-2.5">
													{#each note.items as item}
														{@const unit = item.unit_code.trim()}
														{@const quantity = quantityLabel(item.net_quantity)}
														<li
															class="flex items-baseline justify-between gap-3 py-1.5 text-xs"
														>
															<span class="grid min-w-0 gap-0.5">
																<span class="break-words font-medium">
																	{item.product_name}
																	{#if item.sku?.trim()}
																		<span class="font-normal text-muted-foreground">
																			{item.sku.trim()}
																		</span>
																	{/if}
																</span>
																<span
																	class="text-[11px] text-muted-foreground tabular-nums"
																>
																	{t('account.priceUpdate.lineMeta', {
																		quantity: unit ? `${quantity} ${unit}` : quantity,
																		previous: formatMoney(item.previous_unit_price),
																		new: formatMoney(item.new_unit_price)
																	})}
																</span>
															</span>
															<span
																class="shrink-0 text-right text-[11px] font-medium tabular-nums"
															>
																{signedMoney(item.delta_amount)}
															</span>
														</li>
													{/each}
												</ul>
											{/if}
										</div>
									{/each}
								</div>
							</div>
						{/if}

						<dl
							class="grid grid-cols-2 gap-x-4 gap-y-2 border-t border-border bg-muted/20 px-3 py-2.5 text-xs sm:grid-cols-4"
						>
							<div>
								<dt class="text-[11px] text-muted-foreground">
									{t('account.unpaidSales.charged')}
								</dt>
								<dd class="font-medium tabular-nums">{formatMoney(sale.charged)}</dd>
							</div>
							{#if isNonZero(sale.cancelled)}
								<div>
									<dt class="text-[11px] text-muted-foreground">
										{t('account.unpaidSales.credited')}
									</dt>
									<dd class="font-medium tabular-nums">{formatMoney(sale.cancelled)}</dd>
								</div>
							{/if}
							{#if isNonZero(sale.allocated)}
								<div>
									<dt class="text-[11px] text-muted-foreground">
										{t('account.unpaidSales.paid')}
									</dt>
									<dd class="font-medium tabular-nums">{formatMoney(sale.allocated)}</dd>
								</div>
							{/if}
							<div>
								<dt class="text-[11px] text-muted-foreground">
									{t('account.unpaidSales.balanceDue')}
								</dt>
								<dd class="text-sm font-semibold text-foreground tabular-nums">
									{formatMoney(sale.outstanding)}
								</dd>
							</div>
						</dl>
					</article>
				{/each}
			</div>
		{/if}

		<DialogFooter class="flex-wrap items-center gap-2 sm:justify-between">
			<PdfActions
				path={customerUnpaidSalesPdfPath(customerId)}
				filename={pdfFilename}
				supportsTicket80
				disabled={pdfDisabled}
				class="sm:mr-auto"
			/>
			<Button variant="secondary" size="sm" onclick={onClose}>{t('common.close')}</Button>
		</DialogFooter>
	</DialogContent>
</Dialog>
