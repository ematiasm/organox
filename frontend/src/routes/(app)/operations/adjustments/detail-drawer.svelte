<script lang="ts">
	import { toast } from 'svelte-sonner';
	import { api, type StockAdjustmentDetail } from '$lib/api/client';
	import { describeError } from '$lib/api/errors';
	import ReversalDialog from '$lib/components/reversal-dialog.svelte';
	import { Badge, type BadgeVariant } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import {
		Sheet,
		SheetContent,
		SheetHeader,
		SheetTitle
	} from '$lib/components/ui/sheet';
	import {
		Table,
		TableBody,
		TableCell,
		TableFooter,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import {
		STOCK_ADJUSTMENT_DIRECTION_LABEL,
		STOCK_ADJUSTMENT_REASON_LABEL,
		STOCK_ADJUSTMENT_STATUS_LABEL,
		labelKey
	} from '$lib/i18n/enums.ts';
	import {
		formatDateTime,
		formatDocNumber,
		formatMoney,
		formatNumber,
		t,
		tp
	} from '$lib/i18n/index.svelte.ts';

	type Props = {
		id: string;
		detail: StockAdjustmentDetail | null;
		loadError: string | null;
		onClose: () => void;
		onReversed: () => Promise<void> | void;
	};

	let { id, detail, loadError, onClose, onReversed }: Props = $props();

	let reversalOpen = $state(false);
	let reversalKey = $state('');

	const docNumber = $derived(
		detail ? (formatDocNumber('stock_adjustment', detail.doc_number) ?? t('common.none')) : null
	);

	function reasonLabel(value: StockAdjustmentDetail['reason']): string {
		const key = labelKey(STOCK_ADJUSTMENT_REASON_LABEL, value);
		return key ? t(key) : value;
	}

	function directionLabel(value: StockAdjustmentDetail['items'][number]['direction']): string {
		const key = labelKey(STOCK_ADJUSTMENT_DIRECTION_LABEL, value);
		return key ? t(key) : value;
	}

	function statusLabel(isReversed: boolean): string {
		const key = labelKey(STOCK_ADJUSTMENT_STATUS_LABEL, isReversed ? 'reversed' : 'active');
		return key ? t(key) : isReversed ? 'reversed' : 'active';
	}

	function statusVariant(isReversed: boolean): BadgeVariant {
		return isReversed ? 'destructive' : 'outline';
	}

	function quantityLabel(raw: string): string {
		const value = Number(raw);
		return Number.isFinite(value)
			? formatNumber(value, { maximumFractionDigits: 3 })
			: raw;
	}

	function openReversal() {
		reversalKey = crypto.randomUUID();
		reversalOpen = true;
	}

	async function confirmReversal(reason: string) {
		if (!detail) return;
		try {
			await api.reverseStockAdjustment(detail.id, {
				reason,
				idempotency_key: reversalKey
			});
		} catch (error) {
			throw new Error(describeError(error));
		}
		reversalOpen = false;
		try {
			await onReversed();
			toast.success(t('stockAdjustments.detail.reversalNotice'));
		} catch {
			toast.error(t('stockAdjustments.detail.refreshFailed'));
		}
	}
</script>

<Sheet open={id !== ''} onOpenChange={(open) => !open && onClose()}>
	<SheetContent side="right" class="gap-0 overflow-y-auto p-0 sm:max-w-2xl">
		<SheetHeader class="border-b border-border px-5 py-4 pr-12">
			<div class="flex flex-wrap items-center gap-2">
				<SheetTitle class="text-base font-semibold">
					{t('stockAdjustments.detail.title')}
				</SheetTitle>
				{#if docNumber}
					<Badge variant="secondary" class="font-mono text-xs tabular-nums">{docNumber}</Badge>
				{/if}
				{#if detail}
					<Badge variant="outline">{reasonLabel(detail.reason)}</Badge>
					<Badge variant={statusVariant(detail.is_reversed)}>
						{statusLabel(detail.is_reversed)}
					</Badge>
				{/if}
			</div>
		</SheetHeader>

		{#if loadError}
			<p class="px-5 py-8 text-center text-sm text-destructive" role="alert">{loadError}</p>
		{:else if !detail}
			<p class="px-5 py-8 text-center text-sm text-muted-foreground">
				{t('stockAdjustments.detail.loading')}
			</p>
		{:else}
			<div class="grid gap-4 px-5 py-4">
				<dl class="grid grid-cols-2 gap-x-4 gap-y-2 text-xs sm:grid-cols-3">
					<div class="min-w-0">
						<dt class="text-[11px] text-muted-foreground">
							{t('stockAdjustments.detail.created')}
						</dt>
						<dd class="font-medium tabular-nums">{formatDateTime(detail.created_at)}</dd>
					</div>
					<div class="min-w-0">
						<dt class="text-[11px] text-muted-foreground">
							{t('stockAdjustments.detail.createdBy')}
						</dt>
						<dd class="truncate font-medium">
							{detail.operator?.display_name ?? t('common.none')}
						</dd>
					</div>
					<div class="min-w-0">
						<dt class="text-[11px] text-muted-foreground">
							{t('stockAdjustments.detail.reason')}
						</dt>
						<dd class="font-medium">{reasonLabel(detail.reason)}</dd>
					</div>
					<div class="col-span-2 min-w-0 sm:col-span-3">
						<dt class="text-[11px] text-muted-foreground">
							{t('stockAdjustments.detail.note')}
						</dt>
						<dd class="whitespace-pre-wrap [overflow-wrap:anywhere]">{detail.note}</dd>
					</div>
					{#if detail.is_reversed}
						<div class="min-w-0">
							<dt class="text-[11px] text-muted-foreground">
								{t('stockAdjustments.detail.reversedAt')}
							</dt>
							<dd class="font-medium tabular-nums">
								{detail.reversed_at ? formatDateTime(detail.reversed_at) : t('common.none')}
							</dd>
						</div>
						<div class="min-w-0">
							<dt class="text-[11px] text-muted-foreground">
								{t('stockAdjustments.detail.reversedBy')}
							</dt>
							<dd class="truncate font-medium">
								{detail.reversed_by_operator?.display_name ?? t('common.none')}
							</dd>
						</div>
						<div class="min-w-0 sm:col-span-1">
							<dt class="text-[11px] text-muted-foreground">
								{t('stockAdjustments.detail.reversalReason')}
							</dt>
							<dd class="[overflow-wrap:anywhere]">
								{detail.reversal_reason ?? t('common.none')}
							</dd>
						</div>
					{/if}
				</dl>

				<section>
					<div class="mb-2 flex items-baseline justify-between gap-2">
						<h3 class="text-sm font-semibold">{t('stockAdjustments.detail.items')}</h3>
						<span class="text-xs text-muted-foreground tabular-nums">
							{tp('common.itemCount', detail.item_count)}
						</span>
					</div>
					<div class="overflow-x-auto rounded-lg border border-border">
						<Table>
							<TableHeader>
								<TableRow>
									<TableHead>{t('stockAdjustments.detail.product')}</TableHead>
									<TableHead>{t('stockAdjustments.detail.direction')}</TableHead>
									<TableHead class="text-right">
										{t('stockAdjustments.detail.quantity')}
									</TableHead>
									<TableHead class="text-right">
										{t('stockAdjustments.detail.unitCost')}
									</TableHead>
									<TableHead class="text-right">
										{t('stockAdjustments.detail.lineCost')}
									</TableHead>
									<TableHead>{t('stockAdjustments.detail.lineNote')}</TableHead>
								</TableRow>
							</TableHeader>
							<TableBody>
								{#each detail.items as item (item.id)}
									<TableRow>
										<TableCell>
											<div class="text-xs font-medium">{item.product_name}</div>
											{#if item.sku}
												<span class="block font-mono text-[11px] text-muted-foreground">
													{item.sku}
												</span>
											{/if}
										</TableCell>
										<TableCell>
											<Badge variant={item.direction === 'in' ? 'secondary' : 'outline'}>
												{directionLabel(item.direction)}
											</Badge>
										</TableCell>
										<TableCell class="text-right text-xs whitespace-nowrap tabular-nums">
											{quantityLabel(item.quantity)} {item.unit_code}
										</TableCell>
										<TableCell class="text-right text-xs whitespace-nowrap tabular-nums">
											{formatMoney(item.unit_cost)}
										</TableCell>
										<TableCell class="text-right text-xs font-semibold whitespace-nowrap tabular-nums">
											{formatMoney(item.line_cost)}
										</TableCell>
										<TableCell class="text-xs text-muted-foreground">
											{item.note ?? t('common.none')}
										</TableCell>
									</TableRow>
								{/each}
							</TableBody>
							<TableFooter class="border-t border-input bg-muted/55">
								<TableRow class="hover:bg-transparent">
									<TableHead colspan={4} class="text-right text-xs font-semibold">
										{t('stockAdjustments.detail.totalCost')}
									</TableHead>
									<TableCell class="text-right text-sm font-bold tabular-nums">
										{formatMoney(detail.total_cost)}
									</TableCell>
									<TableCell></TableCell>
								</TableRow>
							</TableFooter>
						</Table>
					</div>
				</section>

				{#if !detail.is_reversed}
					<div class="flex justify-end border-t border-border pt-4">
						<Button variant="destructive" size="sm" onclick={openReversal}>
							{t('stockAdjustments.detail.reverseAction')}
						</Button>
					</div>
				{/if}
			</div>
		{/if}
	</SheetContent>
</Sheet>

<ReversalDialog
	open={reversalOpen}
	title={t('stockAdjustments.detail.reversalTitle')}
	description={t('stockAdjustments.detail.reversalDescription')}
	onConfirm={confirmReversal}
	onClose={() => (reversalOpen = false)}
/>
