<script lang="ts">
	import type { Purchase, PurchaseReturnsSummary } from '$lib/api/client';
	import { formatIsoDate } from '$lib/dates';
	import { currentLocale, formatDocNumber, formatMoney, t } from '$lib/i18n/index.svelte.ts';

	let {
		purchase,
		summary
	}: {
		purchase: Purchase | null;
		summary: PurchaseReturnsSummary | null;
	} = $props();

	const purchaseDocNumber = $derived(
		formatDocNumber('purchase', purchase?.doc_number ?? summary?.purchase_doc_number)
	);
</script>

{#if purchase || summary}
	<section
		aria-label={t('purchases.purchase')}
		class="rounded-lg border border-border bg-muted/30 p-3"
	>
		<dl class="grid grid-cols-2 gap-x-4 gap-y-2 text-xs sm:grid-cols-3">
			{#if purchaseDocNumber}
				<div>
					<dt class="text-[11px] text-muted-foreground">{t('purchases.purchase')}</dt>
					<dd class="font-mono font-medium tabular-nums">{purchaseDocNumber}</dd>
				</div>
			{/if}
			<div>
				<dt class="text-[11px] text-muted-foreground">{t('purchases.supplier')}</dt>
				<dd class="font-medium">
					{purchase?.supplier_name ?? summary?.supplier_name ?? t('purchases.noSupplier')}
				</dd>
			</div>
			{#if purchase}
				<div>
					<dt class="text-[11px] text-muted-foreground">{t('purchases.purchaseDate')}</dt>
					<dd class="font-medium tabular-nums">
						{formatIsoDate(purchase.purchase_date, currentLocale())}
					</dd>
				</div>
				<div>
					<dt class="text-[11px] text-muted-foreground">{t('purchases.externalReference')}</dt>
					<dd
						class="truncate font-mono font-medium"
						title={purchase.external_reference ?? undefined}
					>
						{purchase.external_reference ?? t('common.none')}
					</dd>
				</div>
				<div>
					<dt class="text-[11px] text-muted-foreground">{t('common.dueDate')}</dt>
					<dd class="font-medium tabular-nums">
						{purchase.due_date
							? formatIsoDate(purchase.due_date, currentLocale())
							: t('common.none')}
					</dd>
				</div>
			{/if}
			<div>
				<dt class="text-[11px] text-muted-foreground">{t('purchaseReturn.purchaseTotal')}</dt>
				<dd class="font-medium tabular-nums">
					{formatMoney(summary?.purchase_total ?? purchase?.total ?? '0.00')}
				</dd>
			</div>
			{#if summary}
				<div>
					<dt class="text-[11px] text-muted-foreground">{t('purchaseReturn.alreadyReturned')}</dt>
					<dd class="font-medium tabular-nums">{formatMoney(summary.returned_total)}</dd>
				</div>
				<div>
					<dt class="text-[11px] text-muted-foreground">{t('purchaseReturn.openPayable')}</dt>
					<dd class="font-medium tabular-nums">{formatMoney(summary.purchase_outstanding)}</dd>
				</div>
			{/if}
		</dl>
	</section>
{/if}
