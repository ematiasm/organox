<script lang="ts">
	import { toast } from 'svelte-sonner';
	import { api, type StockAdjustmentDetail } from '$lib/api/client';
	import { describeError } from '$lib/api/errors';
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
	import { Label } from '$lib/components/ui/label';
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
	import { REVERSAL_REASON_MAX_LENGTH, normalizeReversalReason } from '$lib/operational-payments';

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
	let reversalReason = $state('');
	let reversalError = $state<string | null>(null);
	let reversalBusy = $state(false);

	const docNumber = $derived(
		detail ? (formatDocNumber('stock_adjustment', detail.doc_number) ?? t('common.none')) : null
	);
	const trimmedReversalReason = $derived(normalizeReversalReason(reversalReason));
	const canConfirmReversal = $derived(trimmedReversalReason !== null && !reversalBusy);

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

	function reasonBadgeClass(value: StockAdjustmentDetail['reason']): string {
		return value === 'count_correction'
			? 'border-primary/35 bg-primary/10 text-primary dark:border-primary/30 dark:bg-primary/15'
			: 'border-destructive/35 bg-destructive/10 text-destructive dark:border-destructive/30 dark:bg-destructive/15';
	}

	function statusBadgeClass(isReversed: boolean): string {
		return isReversed
			? 'border-warn/50 bg-warn/15 text-foreground dark:border-warn/40 dark:bg-warn/15 dark:text-warn'
			: 'border-primary/40 bg-primary/10 text-primary dark:border-primary/35 dark:bg-primary/15';
	}

	function directionBadgeClass(value: StockAdjustmentDetail['items'][number]['direction']): string {
		return value === 'in'
			? 'border-primary/40 bg-primary/10 text-primary dark:border-primary/35 dark:bg-primary/15'
			: 'border-destructive/35 bg-destructive/10 text-destructive dark:border-destructive/30 dark:bg-destructive/15';
	}

	function quantityLabel(raw: string): string {
		const value = Number(raw);
		return Number.isFinite(value)
			? formatNumber(value, { maximumFractionDigits: 3 })
			: raw;
	}

	function openReversal() {
		reversalKey = crypto.randomUUID();
		reversalReason = '';
		reversalError = null;
		reversalOpen = true;
	}

	function closeReversal() {
		if (reversalBusy) return;
		reversalOpen = false;
	}

	async function submitReversal(event: SubmitEvent) {
		event.preventDefault();
		if (!detail || !trimmedReversalReason || reversalBusy) return;
		reversalBusy = true;
		reversalError = null;
		try {
			await api.reverseStockAdjustment(detail.id, {
				reason: trimmedReversalReason,
				idempotency_key: reversalKey
			});
		} catch (error) {
			reversalError = describeError(error);
			reversalBusy = false;
			return;
		}
		reversalOpen = false;
		reversalBusy = false;
		try {
			await onReversed();
			toast.success(t('stockAdjustments.detail.reversalNotice'));
		} catch {
			toast.error(t('stockAdjustments.detail.refreshFailed'));
		}
	}
</script>

<Sheet open={id !== ''} onOpenChange={(open) => !open && onClose()}>
	<SheetContent
		side="right"
		class="min-w-0 gap-0 overflow-hidden p-0 sm:max-w-2xl"
	>
		<SheetHeader class="min-w-0 shrink-0 border-b border-border px-5 py-4 pr-12">
			<div class="flex min-w-0 flex-wrap items-center gap-2">
				<SheetTitle class="text-base font-semibold">
					{t('stockAdjustments.detail.title')}
				</SheetTitle>
				{#if docNumber}
					<Badge variant="secondary" class="font-mono text-xs tabular-nums">{docNumber}</Badge>
				{/if}
				{#if detail}
					<Badge variant="outline" class={reasonBadgeClass(detail.reason)}>
						{reasonLabel(detail.reason)}
					</Badge>
					<Badge variant="outline" class={statusBadgeClass(detail.is_reversed)}>
						{statusLabel(detail.is_reversed)}
					</Badge>
				{/if}
			</div>
		</SheetHeader>

		{#if loadError}
			<div class="min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto px-5 py-8">
				<p class="text-center text-sm text-destructive" role="alert">{loadError}</p>
			</div>
		{:else if !detail}
			<div class="min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto px-5 py-8">
				<p class="text-center text-sm text-muted-foreground">
					{t('stockAdjustments.detail.loading')}
				</p>
			</div>
		{:else}
			<div class="min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto">
				<div class="grid min-w-0 gap-5 px-5 py-4">
					<dl class="grid grid-cols-2 items-start gap-x-4 gap-y-3 text-xs sm:grid-cols-3">
						<div class="grid min-w-0 content-start gap-0.5">
							<dt
								class="text-[0.68rem] leading-[1.35] tracking-[0.05em] text-muted-foreground uppercase"
							>
								{t('stockAdjustments.detail.created')}
							</dt>
							<dd class="text-[0.8125rem] leading-[1.35] font-medium tabular-nums">
								{formatDateTime(detail.created_at)}
							</dd>
						</div>
						<div class="grid min-w-0 content-start gap-0.5">
							<dt
								class="text-[0.68rem] leading-[1.35] tracking-[0.05em] text-muted-foreground uppercase"
							>
								{t('stockAdjustments.detail.createdBy')}
							</dt>
							<dd
								class="text-[0.8125rem] leading-[1.35] font-medium [overflow-wrap:anywhere]"
							>
								{detail.operator?.display_name ?? t('common.none')}
							</dd>
						</div>
						<div class="grid min-w-0 content-start gap-0.5">
							<dt
								class="text-[0.68rem] leading-[1.35] tracking-[0.05em] text-muted-foreground uppercase"
							>
								{t('stockAdjustments.detail.reason')}
							</dt>
							<dd class="text-[0.8125rem] leading-[1.35] font-medium">
								{reasonLabel(detail.reason)}
							</dd>
						</div>
						<div class="col-span-2 grid min-w-0 content-start gap-0.5 sm:col-span-3">
							<dt
								class="text-[0.68rem] leading-[1.35] tracking-[0.05em] text-muted-foreground uppercase"
							>
								{t('stockAdjustments.detail.note')}
							</dt>
							<dd
								class="text-[0.8125rem] leading-snug whitespace-pre-wrap [overflow-wrap:anywhere]"
							>
								{detail.note}
							</dd>
						</div>
						{#if detail.is_reversed}
							<div class="grid min-w-0 content-start gap-0.5">
								<dt
									class="text-[0.68rem] leading-[1.35] tracking-[0.05em] text-muted-foreground uppercase"
								>
									{t('stockAdjustments.detail.reversedAt')}
								</dt>
								<dd class="text-[0.8125rem] leading-[1.35] font-medium tabular-nums">
									{detail.reversed_at
										? formatDateTime(detail.reversed_at)
										: t('common.none')}
								</dd>
							</div>
							<div class="grid min-w-0 content-start gap-0.5">
								<dt
									class="text-[0.68rem] leading-[1.35] tracking-[0.05em] text-muted-foreground uppercase"
								>
									{t('stockAdjustments.detail.reversedBy')}
								</dt>
								<dd
									class="text-[0.8125rem] leading-[1.35] font-medium [overflow-wrap:anywhere]"
								>
									{detail.reversed_by_operator?.display_name ?? t('common.none')}
								</dd>
							</div>
							<div
								class="col-span-2 grid min-w-0 content-start gap-0.5 sm:col-span-1"
							>
								<dt
									class="text-[0.68rem] leading-[1.35] tracking-[0.05em] text-muted-foreground uppercase"
								>
									{t('stockAdjustments.detail.reversalReason')}
								</dt>
								<dd class="text-[0.8125rem] leading-[1.35] [overflow-wrap:anywhere]">
									{detail.reversal_reason ?? t('common.none')}
								</dd>
							</div>
						{/if}
					</dl>

					<section class="min-w-0">
						<div class="mb-2 flex flex-wrap items-baseline justify-between gap-2">
							<h3 class="text-sm font-semibold">
								{t('stockAdjustments.detail.items')}
							</h3>
							<span class="text-xs whitespace-nowrap text-muted-foreground tabular-nums">
								{tp('common.itemCount', detail.item_count)}
							</span>
						</div>
						<div
							class="table-wrap min-w-0 max-w-full overflow-x-auto rounded-lg border border-border bg-background"
						>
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
									</TableRow>
								</TableHeader>
								<TableBody>
									{#each detail.items as item (item.id)}
										<TableRow>
											<TableCell
												class="min-w-[12rem] align-top whitespace-normal"
											>
												<div class="text-xs font-medium [overflow-wrap:anywhere]">
													{item.product_name}
												</div>
												{#if item.sku}
													<span
														class="mt-0.5 block font-mono text-[11px] text-muted-foreground"
													>
														{item.sku}
													</span>
												{/if}
												{#if item.note}
													<span
														class="mt-1 block text-[11px] leading-snug text-muted-foreground [overflow-wrap:anywhere]"
													>
														{item.note}
													</span>
												{/if}
											</TableCell>
											<TableCell class="align-top">
												<Badge
													variant="outline"
													class={directionBadgeClass(item.direction)}
												>
													{directionLabel(item.direction)}
												</Badge>
											</TableCell>
											<TableCell
												class="text-right text-xs whitespace-nowrap tabular-nums align-top"
											>
												{quantityLabel(item.quantity)} {item.unit_code}
											</TableCell>
											<TableCell
												class="text-right text-xs whitespace-nowrap tabular-nums align-top"
											>
												{formatMoney(item.unit_cost)}
											</TableCell>
											<TableCell
												class="text-right text-xs font-semibold whitespace-nowrap tabular-nums align-top"
											>
												{formatMoney(item.line_cost)}
											</TableCell>
										</TableRow>
									{/each}
								</TableBody>
								<TableFooter class="border-t border-input bg-muted/55">
									<TableRow class="hover:bg-transparent">
										<TableHead
											colspan={4}
											class="h-auto py-2.5 text-right text-xs font-semibold whitespace-normal"
										>
											{t('stockAdjustments.detail.totalCost')}
										</TableHead>
										<TableCell
											class="py-2.5 text-right text-sm font-bold whitespace-nowrap tabular-nums"
										>
											{formatMoney(detail.total_cost)}
										</TableCell>
									</TableRow>
								</TableFooter>
							</Table>
						</div>
					</section>
				</div>
			</div>

			{#if !detail.is_reversed}
				<div
					class="flex min-w-0 shrink-0 justify-end border-t border-border px-5 py-3.5"
				>
					<Button variant="destructive" size="sm" onclick={openReversal}>
						{t('stockAdjustments.detail.reverseAction')}
					</Button>
				</div>
			{/if}
		{/if}
	</SheetContent>
</Sheet>

<Dialog open={reversalOpen} onOpenChange={(value) => !value && closeReversal()}>
	<DialogContent
		class="max-h-[90vh] gap-4 overflow-y-auto sm:max-w-md"
		data-slot="reversal-dialog"
	>
		<DialogHeader>
			<DialogTitle>{t('stockAdjustments.detail.reversalTitle')}</DialogTitle>
			<DialogDescription>{t('stockAdjustments.detail.reversalDescription')}</DialogDescription>
		</DialogHeader>

		<form class="grid gap-4" onsubmit={submitReversal} novalidate>
			<div class="grid gap-1.5">
				<Label for="reversal-reason">{t('reversal.reason')}</Label>
				<textarea
					id="reversal-reason"
					rows="3"
					maxlength={REVERSAL_REASON_MAX_LENGTH}
					bind:value={reversalReason}
					disabled={reversalBusy}
					placeholder={t('reversal.reasonPlaceholder')}
					class="flex min-h-20 w-full rounded-md border border-input bg-background px-2.5 py-2 text-sm text-foreground shadow-xs outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-60 dark:bg-input/30"
				></textarea>
				<span class="text-xs text-muted-foreground">
					{t('reversal.reasonHint', { max: REVERSAL_REASON_MAX_LENGTH })}
				</span>
			</div>

			{#if reversalError}
				<p
					class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
					role="alert"
				>
					{reversalError}
				</p>
			{/if}

			<DialogFooter class="gap-2">
				<Button
					type="button"
					variant="secondary"
					size="sm"
					disabled={reversalBusy}
					onclick={closeReversal}
				>
					{t('common.cancel')}
				</Button>
				<Button
					type="submit"
					variant="destructive"
					size="sm"
					disabled={!canConfirmReversal}
					class="disabled:border-border disabled:bg-muted disabled:text-muted-foreground disabled:opacity-100 dark:disabled:border-border dark:disabled:bg-muted dark:disabled:text-muted-foreground"
				>
					{reversalBusy ? t('reversal.working') : t('reversal.confirm')}
				</Button>
			</DialogFooter>
		</form>
	</DialogContent>
</Dialog>
