<script lang="ts">
	import {
		api,
		ApiError,
		type EmitCustomerDebitNotesResponse,
		type SalePriceUpdatePreview
	} from '$lib/api/client';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import { formatIsoDate } from '$lib/dates';
	import { formatCents, parseCents } from '$lib/money';
	import {
		currentLocale,
		formatDocNumber,
		formatMoney,
		t,
		tp
	} from '$lib/i18n/index.svelte.ts';
	import { formatUnpaidPercent } from '$lib/price-updates';
	import { untrack } from 'svelte';

	let {
		customerId,
		sales,
		onEmitted,
		onClose
	}: {
		customerId: string;
		sales: SalePriceUpdatePreview[];
		onEmitted: (result: EmitCustomerDebitNotesResponse) => Promise<void> | void;
		onClose: () => void;
	} = $props();

	let selected = $state<Record<string, boolean>>({});
	let note = $state('');
	let submitting = $state(false);
	let error = $state<string | null>(null);
	let idempotencyKey = $state<string | null>(null);

	$effect(() => {
		const currentSales = sales;
		untrack(() => {
			for (const sale of currentSales) {
				if (!(sale.sale_id in selected)) selected[sale.sale_id] = true;
			}
		});
	});

	$effect(() => {
		void note;
		for (const sale of sales) void selected[sale.sale_id];
		idempotencyKey = null;
	});

	const selectedSales = $derived(sales.filter((sale) => selected[sale.sale_id]));
	const selectedIds = $derived(selectedSales.map((sale) => sale.sale_id));
	const selectedDeltaCents = $derived(
		selectedSales.reduce((sum, sale) => sum + (parseCents(sale.delta_total) ?? 0n), 0n)
	);

	function signedMoney(value: string): string {
		const formatted = formatMoney(value);
		return formatted.startsWith('-') || formatted.startsWith('+') ? formatted : `+${formatted}`;
	}

	function selectedDeltaLabel(): string {
		return signedMoney(formatCents(selectedDeltaCents));
	}

	function quantityLabel(raw: string): string {
		const value = Number(raw);
		return Number.isFinite(value) ? String(value) : raw;
	}

	function newIdempotencyKey(): string {
		if (typeof crypto.randomUUID === 'function') return crypto.randomUUID();
		const bytes = new Uint8Array(16);
		if (typeof crypto.getRandomValues === 'function') {
			crypto.getRandomValues(bytes);
			return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
		}
		return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
	}

	function failure(cause: unknown): string {
		if (cause instanceof ApiError) {
			return cause.problem?.detail ?? t('account.priceUpdate.applyFailed');
		}
		return t('account.priceUpdate.applyFailed');
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (submitting) return;
		if (selectedIds.length === 0) {
			error = t('reports.receivables.priceUpdates.noSalesSelected');
			return;
		}
		error = null;
		submitting = true;
		try {
			const key = idempotencyKey ?? newIdempotencyKey();
			idempotencyKey = key;
			const result = await api.emitCustomerDebitNotes(
				customerId,
				{
					sale_ids: selectedIds,
					note: note.trim() || undefined
				},
				key
			);
			idempotencyKey = null;
			await onEmitted(result);
		} catch (cause) {
			error = failure(cause);
		} finally {
			submitting = false;
		}
	}
</script>

<form
	class="grid gap-3 rounded-lg border border-border bg-card p-3.5"
	onsubmit={submit}
	data-slot="price-update-review"
>
	<div class="flex items-center justify-between gap-2">
		<div class="flex flex-wrap items-center gap-2">
			<h3 class="text-sm font-semibold">{t('account.updatePricesOnly')}</h3>
			<Badge variant="outline" class="border-warn/45 bg-warn/15 text-[10px] uppercase tracking-wide">
				{t('enums.role.owner')}
			</Badge>
		</div>
		<Button type="button" variant="ghost" size="xs" disabled={submitting} onclick={onClose}>
			{t('common.close')}
		</Button>
	</div>

	{#if sales.length === 0}
		<p class="text-xs text-muted-foreground">{t('account.priceUpdate.noPriceUpdates')}</p>
	{:else}
		<div class="grid gap-2.5">
			{#each sales as sale (sale.sale_id)}
				{@const saleDocNumber = formatDocNumber('sale', sale.sale_doc_number)}
				{@const checked = selected[sale.sale_id] ?? false}
				<article class="overflow-hidden rounded-md border border-border bg-background/60">
					<label
						class="flex cursor-pointer items-start justify-between gap-3 p-2.5 transition-colors hover:bg-muted/30"
					>
						<span class="flex min-w-0 items-start gap-2.5">
							<input
								type="checkbox"
								class="mt-1 size-4 accent-primary"
								checked={checked}
								disabled={submitting}
								onchange={(event) => {
									selected[sale.sale_id] = (event.currentTarget as HTMLInputElement).checked;
								}}
							/>
							<span class="grid min-w-0 gap-1">
								<span class="flex flex-wrap items-center gap-1.5">
									<span class="font-mono text-xs font-semibold tabular-nums">
										{saleDocNumber ?? sale.sale_id.slice(0, 8)}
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
									{t('account.priceUpdate.baseDue', { amount: formatMoney(sale.base_outstanding) })}
									· {t('account.priceUpdate.updatedDue')}
									<strong class="font-semibold text-foreground">
										{formatMoney(sale.updated_outstanding)}
									</strong>
								</span>
							</span>
						</span>
						<span class="shrink-0 text-right">
							<span class="block text-sm font-semibold text-primary tabular-nums">
								{signedMoney(sale.delta_total)}
							</span>
						</span>
					</label>

					<ul class="border-t border-dashed border-border px-2.5">
						{#each sale.items as item (item.sale_item_id)}
							{@const qty = `${quantityLabel(item.net_quantity)}${item.unit_code ? ` ${item.unit_code}` : ''}`}
							<li class="flex items-baseline justify-between gap-3 py-1.5 text-xs">
								<span class="grid min-w-0 gap-0.5">
									<span class="break-words font-medium">{item.product_name}</span>
									<span class="text-[11px] text-muted-foreground tabular-nums">
										{t('account.priceUpdate.lineMetaUnpaid', {
											quantity: qty,
											unpaidPercent: formatUnpaidPercent(sale.unpaid_ratio),
											previous: formatMoney(item.previous_unit_price),
											new: formatMoney(item.new_unit_price)
										})}
									</span>
								</span>
								<span class="shrink-0 text-[11px] font-semibold text-primary tabular-nums">
									{signedMoney(item.delta_amount)}
								</span>
							</li>
						{/each}
					</ul>
				</article>
			{/each}
		</div>

		<div class="grid gap-1.5">
			<Label for="price-review-note">{t('common.note')}</Label>
			<Input
				id="price-review-note"
				type="text"
				maxlength={500}
				placeholder={t('reports.receivables.priceUpdates.notePlaceholder')}
				bind:value={note}
				disabled={submitting}
			/>
		</div>

		<div
			class="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-muted/30 px-2.5 py-2 text-xs"
		>
			<span class="text-muted-foreground">
				{tp('account.customer.openDocs', selectedIds.length)}
			</span>
			<span class="font-medium tabular-nums">
				{t('reports.receivables.priceUpdates.totalDelta')}:
				<span class="text-primary">{selectedDeltaLabel()}</span>
			</span>
		</div>

		{#if error}
			<p class="text-sm text-destructive" role="alert">{error}</p>
		{/if}

		<div class="flex flex-wrap justify-end gap-2">
			<Button type="button" variant="outline" size="sm" disabled={submitting} onclick={onClose}>
				{t('common.cancel')}
			</Button>
			<Button type="submit" size="sm" disabled={submitting || selectedIds.length === 0}>
				{submitting
					? t('reports.receivables.priceUpdates.applying')
					: t('reports.receivables.priceUpdates.apply')}
			</Button>
		</div>
	{/if}
</form>
