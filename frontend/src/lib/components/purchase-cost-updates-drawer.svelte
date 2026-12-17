<script lang="ts">
	import {
		api,
		ApiError,
		type BulkUpdatePricingResponse,
		type PurchaseCostChange
	} from '$lib/api/client';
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
	import { formatMoney, formatNumber, t, tp } from '$lib/i18n/index.svelte.ts';
	import {
		applyRoundingStepToRows,
		buildBulkPricingPayload,
		buildCostReviewRows,
		findShareCostGroupConflicts,
		findSharePriceGroupConflicts,
		QUICK_ROUND_STEPS,
		resetRowsToSuggested,
		rowMarkupPercent,
		setKeepCurrentPrice,
		type CostReviewRow
	} from '$lib/purchase-cost-updates';
	import { cn } from '$lib/utils';

	let {
		open,
		changes,
		onClose,
		onApplied
	}: {
		open: boolean;
		changes: PurchaseCostChange[];
		onClose: () => void;
		onApplied: (result: BulkUpdatePricingResponse) => Promise<void> | void;
	} = $props();

	let rows = $state<CostReviewRow[]>([]);
	let activeRoundingStep = $state<number | null>(null);
	let saving = $state(false);
	let error = $state<string | null>(null);

	$effect(() => {
		if (!open) return;
		rows = buildCostReviewRows(changes);
		activeRoundingStep = null;
		error = null;
	});

	const selectedCount = $derived(rows.filter((row) => row.selected).length);
	const allSelected = $derived(rows.length > 0 && selectedCount === rows.length);
	const costGroupConflicts = $derived(findShareCostGroupConflicts(rows));
	const priceGroupConflicts = $derived(findSharePriceGroupConflicts(rows));

	function groupSyncNotice(sync: NonNullable<PurchaseCostChange['group_sync']>): string {
		const params = { group: sync.group_name };
		if (sync.share_cost && sync.share_price) {
			return tp('purchases.costReview.groupSyncNoticeBoth', sync.sibling_count, params);
		}
		if (sync.share_price) {
			return tp('purchases.costReview.groupSyncNoticePrice', sync.sibling_count, params);
		}
		return tp('purchases.costReview.groupSyncNotice', sync.sibling_count, params);
	}

	function formatChangeBadge(change: PurchaseCostChange): string {
		if (change.direction === 'initial') return t('purchases.costReview.directionInitial');
		if (change.change_percent) {
			const trimmed = change.change_percent.trim();
			const sign = trimmed.startsWith('-') ? '' : '+';
			return `${sign}${trimmed}%`;
		}
		return change.direction === 'increase'
			? t('purchases.costReview.directionIncrease')
			: t('purchases.costReview.directionDecrease');
	}

	function applyRounding(stepUnits: number) {
		error = null;
		activeRoundingStep = stepUnits;
		rows = applyRoundingStepToRows(rows, stepUnits);
	}

	function resetSuggested() {
		error = null;
		activeRoundingStep = null;
		rows = resetRowsToSuggested(rows);
	}

	function handleManualPriceInput(row: CostReviewRow, value: string) {
		activeRoundingStep = null;
		row.roundingBasePrice = value;
	}

	function toggleKeepPrice(row: CostReviewRow, keep: boolean) {
		error = null;
		rows = setKeepCurrentPrice(rows, row.change.product_id, keep, activeRoundingStep);
	}

	function toggleSelectAll() {
		const nextSelected = !allSelected;
		rows = rows.map((row) => ({ ...row, selected: nextSelected }));
	}

	function failure(err: unknown): string {
		if (err instanceof ApiError) {
			return err.problem?.detail ?? t('common.serverRejected', { status: err.status });
		}
		return t('purchases.costReview.applyFailed');
	}

	async function applyUpdates() {
		error = null;
		if (selectedCount === 0) {
			error = t('purchases.costReview.selectAtLeastOne');
			return;
		}
		if (costGroupConflicts.size > 0) {
			error = t('purchases.costReview.groupConflictError');
			return;
		}
		if (priceGroupConflicts.size > 0) {
			error = t('purchases.costReview.priceGroupConflictError');
			return;
		}

		const built = buildBulkPricingPayload(rows);
		if (!built.ok) {
			const target = rows.find((row) => row.change.product_id === built.invalidProductId);
			error = t('purchases.costReview.invalidPriceError', {
				name: target?.change.product_name ?? ''
			});
			return;
		}

		saving = true;
		try {
			const result = await api.bulkUpdatePricing(built.items);
			await onApplied(result);
		} catch (err) {
			error = failure(err);
		} finally {
			saving = false;
		}
	}
</script>

<Sheet {open}>
	<SheetContent
		side="right"
		showCloseButton={false}
		interactOutsideBehavior="ignore"
		escapeKeydownBehavior="ignore"
		class="gap-0 overflow-hidden p-0 sm:max-w-2xl"
	>
		<SheetHeader class="border-b border-border px-5 py-4">
			<SheetTitle class="text-base font-semibold">{t('purchases.costReview.title')}</SheetTitle>
			<SheetDescription class="text-xs text-muted-foreground">
				{tp('purchases.costReview.description', changes.length)}
			</SheetDescription>
		</SheetHeader>

		<div class="border-b border-border px-5 py-2.5">
			<div class="flex flex-wrap items-center justify-between gap-2">
				<div class="flex flex-wrap items-center gap-1.5">
					<span class="text-xs text-muted-foreground">
						{t('purchases.costReview.roundUpLabel')}
					</span>
					{#each QUICK_ROUND_STEPS as step (step)}
						<Button
							type="button"
							variant={activeRoundingStep === step ? 'secondary' : 'outline'}
							size="xs"
							aria-pressed={activeRoundingStep === step}
							disabled={saving || selectedCount === 0}
							onclick={() => applyRounding(step)}
						>
							{t('purchases.costReview.roundUpStep', { step: formatNumber(step) })}
						</Button>
					{/each}
					<Button
						type="button"
						variant="ghost"
						size="xs"
						disabled={saving || selectedCount === 0}
						onclick={resetSuggested}
					>
						{t('purchases.costReview.resetSuggested')}
					</Button>
				</div>

				<Button type="button" variant="ghost" size="xs" disabled={saving} onclick={toggleSelectAll}>
					{allSelected ? t('purchases.costReview.selectNone') : t('purchases.costReview.selectAll')}
				</Button>
			</div>
		</div>

		<div class="grid flex-1 content-start gap-3 overflow-y-auto px-5 py-4">
			{#if costGroupConflicts.size > 0}
				<div
					class="rounded-lg border border-destructive/40 bg-destructive/10 px-3.5 py-2.5 text-xs text-destructive"
					role="alert"
				>
					{t('purchases.costReview.groupConflictError')}
				</div>
			{/if}
			{#if priceGroupConflicts.size > 0}
				<div
					class="rounded-lg border border-destructive/40 bg-destructive/10 px-3.5 py-2.5 text-xs text-destructive"
					role="alert"
				>
					{t('purchases.costReview.priceGroupConflictError')}
				</div>
			{/if}

			{#each rows as row (row.change.product_id)}
				{@const hasConflict = Boolean(
					row.selected &&
						row.change.group_sync &&
						((row.change.group_sync.share_cost &&
							costGroupConflicts.has(row.change.group_sync.group_id)) ||
							(row.change.group_sync.share_price &&
								priceGroupConflicts.has(row.change.group_sync.group_id)))
				)}
				{@const markup = rowMarkupPercent(row)}
				<div
					class={cn(
						'grid gap-3 rounded-lg border p-3.5 transition-colors',
						hasConflict
							? 'border-destructive/60 bg-destructive/5'
							: row.selected
								? 'border-border bg-card'
								: 'border-border/60 bg-muted/25 opacity-75'
					)}
				>
					<div class="flex items-start justify-between gap-3">
						<label class="flex min-w-0 cursor-pointer items-start gap-2.5">
							<input
								type="checkbox"
								class="mt-0.5 size-4 rounded border-input accent-primary"
								bind:checked={row.selected}
								disabled={saving}
								aria-label={t('purchases.costReview.selectProduct', {
									name: row.change.product_name
								})}
							/>
							<span class="min-w-0">
								<span class="block truncate text-sm font-semibold">
									{row.change.product_name}
								</span>
								{#if row.change.product_sku}
									<span class="block truncate font-mono text-[0.72rem] text-muted-foreground">
										{row.change.product_sku}
									</span>
								{/if}
							</span>
						</label>

						<Badge
							variant={row.change.direction === 'increase'
								? 'destructive'
								: row.change.direction === 'decrease'
									? 'secondary'
									: 'outline'}
							class="shrink-0 tabular-nums"
						>
							{formatChangeBadge(row.change)}
						</Badge>
					</div>

					<div class="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1 pl-6.5 text-xs tabular-nums">
						<span>
							<span class="text-muted-foreground">{t('purchases.costReview.catalogCost')}:</span>
							<span class="ml-1 text-muted-foreground">
								{row.change.current_cost !== null && row.change.current_cost !== undefined
									? formatMoney(row.change.current_cost)
									: t('common.none')}
							</span>
							<span class="mx-1 text-muted-foreground" aria-hidden="true">→</span>
							<span class="font-semibold text-foreground">{formatMoney(row.change.new_cost)}</span>
						</span>

						{#if row.change.supplier_previous_cost}
							<span class="text-muted-foreground">
								{t('purchases.costReview.supplierPrevious', {
									cost: formatMoney(row.change.supplier_previous_cost)
								})}
							</span>
						{/if}
					</div>

					<div class="flex flex-wrap items-end justify-between gap-3 pl-6.5">
						<div class="grid gap-1">
							<Label
								for={`review-price-${row.change.product_id}`}
								class="text-xs text-muted-foreground"
							>
								{t('purchases.costReview.newSalePrice')}
							</Label>
							<div class="flex items-center gap-2">
								<Input
									id={`review-price-${row.change.product_id}`}
									type="text"
									inputmode="decimal"
									bind:value={row.priceInput}
									oninput={(e) => handleManualPriceInput(row, e.currentTarget.value)}
									disabled={saving || !row.selected || row.keepCurrentPrice}
									placeholder={t('common.none')}
									class="h-8 w-32 text-right tabular-nums"
								/>
								<span class="inline-flex items-baseline gap-1 text-xs whitespace-nowrap">
									<span class="text-muted-foreground">{t('purchases.costReview.markup')}</span>
									<span
										class={cn(
											'font-semibold tabular-nums',
											markup !== null && markup.startsWith('-')
												? 'text-destructive'
												: 'text-foreground'
										)}
									>
										{markup !== null ? `${markup}%` : t('common.none')}
									</span>
								</span>
							</div>
						</div>

						<div class="grid justify-items-end gap-1.5 text-xs">
							<span class="text-muted-foreground tabular-nums">
								{t('purchases.costReview.currentPrice', {
									price:
										row.change.current_price !== null && row.change.current_price !== undefined
											? formatMoney(row.change.current_price)
											: t('common.none')
								})}
							</span>

							{#if row.change.current_price !== null && row.change.current_price !== undefined}
								<label class="flex cursor-pointer items-center gap-1.5 text-xs text-muted-foreground">
									<input
										type="checkbox"
										class="size-3.5 rounded border-input accent-primary"
										checked={row.keepCurrentPrice}
										onchange={(e) => toggleKeepPrice(row, e.currentTarget.checked)}
										disabled={saving || !row.selected}
									/>
									<span>{t('purchases.costReview.keepSalePrice')}</span>
								</label>
							{/if}
						</div>
					</div>

					{#if row.change.group_sync}
						<p
							class={cn(
								'pl-6.5 text-xs',
								hasConflict ? 'font-medium text-destructive' : 'text-muted-foreground'
							)}
						>
							{groupSyncNotice(row.change.group_sync)}
						</p>
					{/if}
				</div>
			{/each}

			{#if error}
				<p class="text-xs text-destructive" role="alert">{error}</p>
			{/if}
		</div>

		<footer
			class="flex flex-wrap items-center justify-end gap-2 border-t border-border px-5 py-3.5"
		>
			<Button type="button" variant="outline" size="sm" disabled={saving} onclick={onClose}>
				{t('purchases.costReview.skip')}
			</Button>
			<Button
				type="button"
				size="sm"
				disabled={saving ||
					selectedCount === 0 ||
					costGroupConflicts.size > 0 ||
					priceGroupConflicts.size > 0}
				onclick={applyUpdates}
			>
				{saving
					? t('purchases.costReview.applying')
					: tp('purchases.costReview.apply', selectedCount)}
			</Button>
		</footer>
	</SheetContent>
</Sheet>
