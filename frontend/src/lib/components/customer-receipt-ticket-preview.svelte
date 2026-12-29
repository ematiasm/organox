<script lang="ts">
	import { Button } from '$lib/components/ui/button';
	import {
		formatDateTime,
		formatDocNumber,
		formatMoney,
		formatNumber,
		t
	} from '$lib/i18n/index.svelte.ts';
	import { formatUnpaidPercent, type ReceiptPreviewTicket } from '$lib/price-updates';
	import { cn } from '$lib/utils';

	let {
		ticket,
		businessName = null,
		businessMeta = null,
		onClose = undefined
	}: {
		ticket: ReceiptPreviewTicket;
		businessName?: string | null;
		businessMeta?: string | null;
		onClose?: () => void;
	} = $props();

	let format = $state<'80mm' | 'a4'>('80mm');
	const openedAt = new Date().toISOString();

	function signedMoney(value: string): string {
		const formatted = formatMoney(value);
		return formatted.startsWith('-') || formatted.startsWith('+') ? formatted : `+${formatted}`;
	}

	function quantityLabel(raw: string): string {
		const value = Number(raw);
		return Number.isFinite(value) ? formatNumber(value, { maximumFractionDigits: 3 }) : raw;
	}

	function saleLabel(docNumber: number | null): string | null {
		return formatDocNumber('sale', docNumber);
	}

	function isZeroMoney(value: string): boolean {
		return value === '0.00' || value === '0';
	}
</script>

<aside class="grid gap-2" aria-labelledby="receipt-preview-heading">
	<div class="flex items-start justify-between gap-2">
		<div>
			<h2 id="receipt-preview-heading" class="text-sm font-semibold">
				{t('account.receiptPreview.title')}
			</h2>
			<p class="text-xs text-muted-foreground">{t('account.receiptPreview.subtitle')}</p>
		</div>
		<div class="flex items-center gap-1.5">
			<div
				role="group"
				aria-label={t('account.receiptPreview.formatLabel')}
				class="inline-flex items-center gap-0.5 rounded-md border border-border bg-muted p-0.5 text-xs"
			>
				<button
					type="button"
					aria-pressed={format === '80mm'}
					onclick={() => (format = '80mm')}
					class={cn(
						'rounded-sm px-2 py-1 font-medium transition-colors',
						format === '80mm'
							? 'bg-card text-foreground shadow-xs'
							: 'text-muted-foreground hover:text-foreground'
					)}
				>
					{t('account.receiptPreview.format80')}
				</button>
				<button
					type="button"
					aria-pressed={format === 'a4'}
					onclick={() => (format = 'a4')}
					class={cn(
						'rounded-sm px-2 py-1 font-medium transition-colors',
						format === 'a4'
							? 'bg-card text-foreground shadow-xs'
							: 'text-muted-foreground hover:text-foreground'
					)}
				>
					{t('account.receiptPreview.formatA4')}
				</button>
			</div>
			{#if onClose}
				<Button type="button" variant="ghost" size="xs" onclick={onClose}>
					{t('common.close')}
				</Button>
			{/if}
		</div>
	</div>

	<div
		class={cn(
			'relative justify-self-end rounded-md border border-border bg-card px-4 py-4 text-[11px] leading-relaxed text-card-foreground shadow-md',
			format === '80mm' ? 'w-[300px] max-w-full font-mono' : 'w-[360px] max-w-full font-sans'
		)}
		data-format={format}
	>
		{#if businessName}
			<div class={cn('grid gap-0.5', format === 'a4' ? 'text-left' : 'text-center')}>
				<div class="text-[13px] font-bold tracking-tight">{businessName}</div>
				{#if businessMeta}
					<div class="text-[10px] text-muted-foreground">{businessMeta}</div>
				{/if}
			</div>
			<div class="my-2 border-t border-dashed border-border"></div>
		{/if}

		<div class="grid gap-1">
			<div class="flex justify-between gap-2">
				<span class="text-muted-foreground">{t('common.customer')}</span>
				<strong class="text-right font-semibold">{ticket.customerName}</strong>
			</div>
			<div class="flex justify-between gap-2">
				<span class="text-muted-foreground">{t('common.date')}</span>
				<strong class="text-right font-semibold tabular-nums">{formatDateTime(openedAt)}</strong>
			</div>
			<div class="flex justify-between gap-2">
				<span class="text-muted-foreground">{t('account.document.receiptTitle')}</span>
				<strong class="text-right font-semibold tabular-nums">
					{ticket.receiptDocNumber ?? t('common.none')}
				</strong>
			</div>
			{#if ticket.debitNoteNumbers.length > 0}
				<div class="flex justify-between gap-2">
					<span class="text-muted-foreground">{t('account.debitNote')}</span>
					<strong class="text-right font-mono font-semibold">
						{ticket.debitNoteNumbers.join(', ')}
					</strong>
				</div>
			{/if}
		</div>

		<div class="my-2 border-t border-dashed border-border"></div>

		<div class="grid gap-1">
			<div class="flex justify-between gap-2">
				<span>{t('account.receiptPreview.originalBalance')}</span>
				<span class="tabular-nums">{formatMoney(ticket.data.originalBalance)}</span>
			</div>

			{#if ticket.data.priceUpdateItems.length > 0}
				<div
					class="mt-1 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground"
				>
					{#if ticket.debitNoteNumbers.length > 0}
						{t('account.receiptPreview.priceAdjustment', {
							docNumber: ticket.debitNoteNumbers.join(', ')
						})}
					{:else}
						{t('account.document.priceAdjustment')}
					{/if}
				</div>
				<div class="grid gap-1">
					{#each ticket.data.priceUpdateItems as item, index (`${item.sale_id}-${item.product_name}-${index}`)}
						{@const qty = `${quantityLabel(item.net_quantity)}${item.unit_code ? ` ${item.unit_code}` : ''}`}
						<div
							class="flex items-start justify-between gap-2 border-t border-dashed border-border/70 pt-1"
						>
							<span class="grid min-w-0 gap-0.5">
								<span class="break-words font-medium">{item.product_name}</span>
								<small class="text-[10px] text-muted-foreground">
									{t('account.priceUpdate.lineMetaUnpaid', {
										quantity: qty,
										unpaidPercent: formatUnpaidPercent(item.unpaid_ratio),
										previous: formatMoney(item.previous_unit_price),
										new: formatMoney(item.new_unit_price)
									})}
								</small>
							</span>
							<span class="shrink-0 font-semibold text-primary tabular-nums">
								{signedMoney(item.delta_amount)}
							</span>
						</div>
					{/each}
				</div>
				<div class="flex justify-between gap-2 border-t border-border pt-1 font-semibold">
					<span>{t('account.receiptPreview.adjustedBalance')}</span>
					<span class="tabular-nums">{formatMoney(ticket.data.adjustedBalance)}</span>
				</div>
			{/if}
		</div>

		<div class="my-2 border-t border-border"></div>

		<div class="grid gap-1">
			<div class="flex justify-between gap-2 font-semibold">
				<span>
					{#if ticket.paid}
						{t('account.receiptPreview.paidToday', {
							docNumber: ticket.receiptDocNumber ?? t('common.none')
						})}
					{:else if !isZeroMoney(ticket.data.paymentAmount)}
						{t('account.receiptPreview.plannedPayment')}
					{:else}
						{t('account.receiptPreview.noPaymentCollected')}
					{/if}
				</span>
				<span class="tabular-nums">{formatMoney(ticket.data.paymentAmount)}</span>
			</div>
			<div class="flex justify-between gap-2 text-[10px] text-muted-foreground">
				<span>{t('account.receiptPreview.method')}</span>
				<span class="text-right">
					{#if ticket.methodLabel}
						{ticket.methodLabel}
					{:else if isZeroMoney(ticket.data.paymentAmount)}
						{t('account.receiptPreview.noPaymentCollected')}
					{:else}
						{t('account.receiptPreview.methodPending')}
					{/if}
				</span>
			</div>
			{#if ticket.note}
				<div class="flex justify-between gap-2 text-[10px] text-muted-foreground">
					<span>{t('common.note')}</span>
					<span class="break-words text-right">{ticket.note}</span>
				</div>
			{/if}
			<div class="flex justify-between gap-2 border-t border-border pt-1 text-[13px] font-bold">
				<span>{t('account.receiptPreview.remainingBalance')}</span>
				<span class="tabular-nums">{formatMoney(ticket.data.remainingBalance)}</span>
			</div>
		</div>

		{#if ticket.data.allocations.length > 0}
			<div class="my-2 border-t border-dashed border-border"></div>
			<div class="grid gap-1">
				<div class="text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
					{t('account.receiptPreview.appliedToOpenSales')}
				</div>
				{#each ticket.data.allocations as allocation (allocation.sale_id)}
					<div class="flex justify-between gap-2 text-[10px]">
						<span>
							<span class="font-mono">{saleLabel(allocation.sale_doc_number) ?? allocation.sale_id.slice(0, 8)}</span>
							{#if isZeroMoney(allocation.paid)}
								· {t('account.receiptPreview.unpaid')}
							{/if}
						</span>
						<span class="tabular-nums">{formatMoney(allocation.paid)}</span>
					</div>
				{/each}
				{#if !isZeroMoney(ticket.data.creditInFavor)}
					<div class="flex justify-between gap-2 text-[10px]">
						<span>{t('account.receiptPreview.creditInFavor')}</span>
						<span class="tabular-nums">{formatMoney(ticket.data.creditInFavor)}</span>
					</div>
				{/if}
			</div>
		{/if}

		<div class="mt-3 grid place-items-center gap-1.5">
			<div
				class="h-6 w-3/4 opacity-80"
				style="background: repeating-linear-gradient(90deg, currentColor 0 2px, transparent 2px 4px, currentColor 4px 5px, transparent 5px 8px);"
				aria-hidden="true"
			></div>
			<div class="text-[10px] text-muted-foreground">{t('account.receiptPreview.thanks')}</div>
		</div>

		{#if ticket.paid}
			<div
				class="absolute top-[42%] right-3 -rotate-12 rounded-sm border-2 border-primary bg-card/85 px-2 py-0.5 font-sans text-base font-extrabold tracking-widest text-primary"
			>
				{t('account.receiptPreview.paidStamp')}
			</div>
		{/if}
	</div>
</aside>
