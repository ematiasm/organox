<script lang="ts">
	import { goto } from '$app/navigation';
	import { Badge } from '$lib/components/ui/badge';
	import MovementDocumentDetail from '$lib/components/movement-document-detail.svelte';
	import { Sheet, SheetContent } from '$lib/components/ui/sheet';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { cn } from '$lib/utils';
	import type { MovementReason, MovementSource } from '$lib/api/client';
	import { formatDateTime, formatDocNumber, formatNumber, t, tp } from '$lib/i18n/index.svelte.ts';
	import { MOVEMENT_REASON_LABEL, labelKey } from '$lib/i18n/enums.ts';
	import type { MovementRow } from './+page';

	let { data } = $props();

	/** The movement whose originating document is open in the detail drawer. */
	let inspectedSource = $state<MovementSource | null>(null);

	/** Stock adjustments live in their own workspace; other sources open in the sheet. */
	function openSource(source: MovementSource) {
		if (source.kind === 'stock_adjustment') {
			void goto(`/operations/adjustments?id=${encodeURIComponent(source.id)}`);
			return;
		}
		inspectedSource = source;
	}

	function adjustmentDocNumber(source: Extract<MovementSource, { kind: 'stock_adjustment' }>): string {
		return formatDocNumber('stock_adjustment', source.doc_number) ?? t('stockAdjustments.documentTitle');
	}

	/** The wire reason becomes a label key; the product drawer shows the same words. */
	function reasonLabel(reason: MovementReason): string {
		const key = labelKey(MOVEMENT_REASON_LABEL, reason);
		return key ? t(key) : reason;
	}

	/** The server calculates `signed_quantity`, avoiding duplicated sign rules. */
	function isOut(movement: MovementRow): boolean {
		return movement.signed_quantity.trim().startsWith('-');
	}

	/** A quantity keeps up to three decimals and is never padded like money. */
	function quantityLabel(raw: string | number): string {
		const value = Number(raw);
		return Number.isFinite(value) ? formatNumber(value, { maximumFractionDigits: 3 }) : String(raw);
	}

	const shown = $derived(data.movements.length);
</script>

<div class="mb-4">
	<h1 class="text-xl font-semibold tracking-tight">{t('movements.title')}</h1>
	<p class="mt-1 text-sm text-muted-foreground">
		{#if data.productCount >= data.totalProducts}
			{tp('movements.acrossAll', data.totalProducts)}
		{:else}
			{tp('movements.acrossFirst', data.productCount, { total: data.totalProducts })}
			{t('movements.outsideSample')}
		{/if}
	</p>
</div>

{#if shown === 0}
	<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
		{t('movements.empty')}
	</div>
{:else}
	<div class="table-wrap w-full max-w-full overflow-x-auto rounded-lg border border-border bg-background">
		<Table class="min-w-[58rem]">
			<TableHeader>
				<TableRow>
					<TableHead>{t('common.date')}</TableHead>
					<TableHead>{t('common.product')}</TableHead>
					<TableHead>{t('movements.sku')}</TableHead>
					<TableHead>{t('common.reason')}</TableHead>
					<TableHead class="pr-7 text-right">{t('movements.quantity')}</TableHead>
					<TableHead>{t('common.operator')}</TableHead>
					<TableHead>{t('common.note')}</TableHead>
				</TableRow>
			</TableHeader>
			<TableBody>
				{#each data.movements as movement (movement.id)}
					{@const source = movement.source ?? null}
					{@const stockAdjustment =
						source?.kind === 'stock_adjustment' ? source : null}
					<TableRow
						class={cn(source && 'cursor-pointer')}
						onclick={source ? () => openSource(source) : undefined}
					>
						<TableCell class="text-muted-foreground">{formatDateTime(movement.created_at)}</TableCell>
						<TableCell>{movement.product_name}</TableCell>
						<TableCell class="font-mono text-xs text-muted-foreground">
							{movement.product_sku ?? t('common.none')}
						</TableCell>
						<TableCell
							><Badge variant="outline">{reasonLabel(movement.reason)}</Badge></TableCell
						>
						<TableCell
							class={cn(
								'whitespace-nowrap pr-7 text-right tabular-nums',
								isOut(movement) && 'text-destructive'
							)}
						>
							{quantityLabel(movement.signed_quantity)}
						</TableCell>
						<TableCell class="text-muted-foreground"
							>{movement.operator?.display_name ?? t('common.none')}</TableCell
						>
						<TableCell class="max-w-xs whitespace-normal text-muted-foreground">
							{#if stockAdjustment}
								{@const docNumber = adjustmentDocNumber(stockAdjustment)}
								<div class="flex min-w-0 flex-col items-start gap-0.5">
									<button
										type="button"
										class="rounded-sm text-left font-mono text-xs font-medium text-primary underline-offset-2 hover:underline focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
										aria-label={t('stockAdjustments.openDocument', { docNumber })}
										title={t('stockAdjustments.openDocument', { docNumber })}
										onclick={(event) => {
											event.stopPropagation();
											openSource(stockAdjustment);
										}}
									>
										{docNumber}
									</button>
									<span class="text-xs leading-snug text-muted-foreground">
										{movement.note ?? t('common.none')}
									</span>
								</div>
							{:else if source}
								<button
									type="button"
									class="rounded-sm text-left underline-offset-2 hover:underline focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
									aria-label={t('movements.openDocument')}
									title={t('movements.openDocument')}
									onclick={(event) => {
										event.stopPropagation();
										openSource(source);
									}}
								>
									{movement.note ?? t('common.none')}
								</button>
							{:else}
								{movement.note ?? t('common.none')}
							{/if}
						</TableCell>
					</TableRow>
				{/each}
			</TableBody>
		</Table>
	</div>
	<p class="mt-3 text-sm text-muted-foreground">
		{#if data.truncated}
			{t('movements.truncated', { count: shown })}
		{:else}
			{tp('movements.shown', shown)}
		{/if}
		{#if data.productCount < data.totalProducts}
			{t('movements.fullHistoryHint')}
		{/if}
	</p>
{/if}

<Sheet open={inspectedSource !== null} onOpenChange={(open) => !open && (inspectedSource = null)}>
	<SheetContent side="right" class="gap-0 overflow-y-auto p-0 sm:max-w-[580px]">
		{#if inspectedSource}
			<MovementDocumentDetail source={inspectedSource} />
		{/if}
	</SheetContent>
</Sheet>
