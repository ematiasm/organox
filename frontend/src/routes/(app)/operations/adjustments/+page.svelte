<script lang="ts">
	import { untrack } from 'svelte';
	import { goto, invalidateAll } from '$app/navigation';
	import type {
		StockAdjustmentDetail,
		StockAdjustmentReason,
		StockAdjustmentStatus
	} from '$lib/api/client';
	import CreateDialog from './create-dialog.svelte';
	import DetailDrawer from './detail-drawer.svelte';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import * as Select from '$lib/components/ui/select';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import {
		STOCK_ADJUSTMENT_REASON_LABEL,
		STOCK_ADJUSTMENT_STATUS_LABEL,
		labelKey
	} from '$lib/i18n/enums.ts';
	import { formatDateTime, formatDocNumber, formatMoney, t, tp } from '$lib/i18n/index.svelte.ts';
	import { cn } from '$lib/utils';
	import {
		STOCK_ADJUSTMENT_REASONS,
		STOCK_ADJUSTMENT_STATUSES,
		parseStockAdjustmentReason,
		parseStockAdjustmentStatus
	} from './adjustments.ts';
	import PlusIcon from '@lucide/svelte/icons/plus';

	let { data } = $props();

	let createOpen = $state(false);
	let searchInput = $state(untrack(() => data.q));
	let searchTimer: ReturnType<typeof setTimeout> | null = null;

	$effect(() => {
		const urlQ = data.q;
		searchInput = urlQ;
	});

	const hasActiveFilters = $derived(Boolean(data.q || data.reason || data.status));

	function reasonLabel(value: StockAdjustmentReason): string {
		const key = labelKey(STOCK_ADJUSTMENT_REASON_LABEL, value);
		return key ? t(key) : value;
	}

	function statusLabel(value: StockAdjustmentStatus): string {
		const key = labelKey(STOCK_ADJUSTMENT_STATUS_LABEL, value);
		return key ? t(key) : value;
	}

	function reasonBadgeClass(value: StockAdjustmentReason): string {
		return value === 'count_correction'
			? 'border-primary/35 bg-primary/10 text-primary dark:border-primary/30 dark:bg-primary/15'
			: 'border-destructive/35 bg-destructive/10 text-destructive dark:border-destructive/30 dark:bg-destructive/15';
	}

	function statusBadgeClass(value: StockAdjustmentStatus): string {
		return value === 'reversed'
			? 'border-warn/50 bg-warn/15 text-foreground dark:border-warn/40 dark:bg-warn/15 dark:text-warn'
			: 'border-primary/40 bg-primary/10 text-primary dark:border-primary/35 dark:bg-primary/15';
	}

	function adjustmentsUrl(params: {
		q?: string | null;
		reason?: StockAdjustmentReason | null;
		status?: StockAdjustmentStatus | null;
		page?: number;
		id?: string | null;
	}): string {
		const query = new URLSearchParams();
		const q = params.q === undefined ? data.q : (params.q ?? '');
		if (q.trim()) query.set('q', q.trim());
		const reason = params.reason === undefined ? data.reason : params.reason;
		if (reason) query.set('reason', reason);
		const status = params.status === undefined ? data.status : params.status;
		if (status) query.set('status', status);
		const page = params.page ?? data.page;
		if (page > 1) query.set('page', String(page));
		const id = params.id === undefined ? data.id : params.id;
		if (id) query.set('id', id);
		const qs = query.toString();
		return qs ? `/operations/adjustments?${qs}` : '/operations/adjustments';
	}

	function navigateFilters(
		overrides: Partial<{
			q: string;
			reason: StockAdjustmentReason | null;
			status: StockAdjustmentStatus | null;
		}>
	) {
		void goto(adjustmentsUrl({ ...overrides, page: 1, id: null }));
	}

	function onSearchInput(value: string) {
		searchInput = value;
		if (searchTimer) clearTimeout(searchTimer);
		searchTimer = setTimeout(() => {
			searchTimer = null;
			navigateFilters({ q: value });
		}, 280);
	}

	function onSearchSubmit(event: SubmitEvent) {
		event.preventDefault();
		if (searchTimer) clearTimeout(searchTimer);
		searchTimer = null;
		navigateFilters({ q: searchInput });
	}

	function clearFilters() {
		if (searchTimer) clearTimeout(searchTimer);
		searchTimer = null;
		searchInput = '';
		void goto('/operations/adjustments');
	}

	function openDetail(id: string) {
		void goto(adjustmentsUrl({ id }));
	}

	function closeDetail() {
		void goto(adjustmentsUrl({ id: null }), { replace: true });
	}

	async function onCreated(created: StockAdjustmentDetail) {
		createOpen = false;
		await goto(adjustmentsUrl({ page: 1, id: created.id }));
	}

	async function onReversed() {
		await invalidateAll();
	}
</script>

<div class="mb-4 flex flex-wrap items-start justify-between gap-3">
	<div>
		<h1 class="text-xl font-semibold tracking-tight">{t('stockAdjustments.title')}</h1>
		<p class="mt-1 text-sm text-muted-foreground">{t('stockAdjustments.description')}</p>
	</div>
	<Button data-testid="new-adjustment-btn" onclick={() => (createOpen = true)}>
		<PlusIcon />
		{t('stockAdjustments.createAction')}
	</Button>
</div>

<form
	class="mb-4 flex min-w-0 flex-wrap items-end gap-2.5"
	onsubmit={onSearchSubmit}
	aria-label={t('stockAdjustments.filters.searchLabel')}
>
	<div class="w-full min-w-0 flex-1 sm:max-w-xs">
		<Input
			id="adjustments-search"
			type="search"
			value={searchInput}
			placeholder={t('stockAdjustments.filters.searchPlaceholder')}
			aria-label={t('stockAdjustments.filters.searchLabel')}
			oninput={(event) => onSearchInput(event.currentTarget.value)}
		/>
	</div>

	<Select.Root
		type="single"
		value={data.reason ?? 'all'}
		onValueChange={(value) =>
			navigateFilters({ reason: parseStockAdjustmentReason(value) ?? null })}
	>
		<Select.Trigger
			id="adjustments-reason-filter"
			class="w-full min-w-0 sm:w-48"
			aria-label={t('stockAdjustments.filters.reason')}
		>
			{data.reason ? reasonLabel(data.reason) : t('stockAdjustments.filters.allReasons')}
		</Select.Trigger>
		<Select.Content>
			<Select.Item value="all" label={t('stockAdjustments.filters.allReasons')} />
			{#each STOCK_ADJUSTMENT_REASONS as option (option)}
				<Select.Item value={option} label={reasonLabel(option)} />
			{/each}
		</Select.Content>
	</Select.Root>

	<Select.Root
		type="single"
		value={data.status ?? 'all'}
		onValueChange={(value) =>
			navigateFilters({ status: parseStockAdjustmentStatus(value) ?? null })}
	>
		<Select.Trigger
			id="adjustments-status-filter"
			class="w-full min-w-0 sm:w-44"
			aria-label={t('stockAdjustments.filters.status')}
		>
			{data.status ? statusLabel(data.status) : t('stockAdjustments.filters.allStatuses')}
		</Select.Trigger>
		<Select.Content>
			<Select.Item value="all" label={t('stockAdjustments.filters.allStatuses')} />
			{#each STOCK_ADJUSTMENT_STATUSES as option (option)}
				<Select.Item value={option} label={statusLabel(option)} />
			{/each}
		</Select.Content>
	</Select.Root>

	{#if hasActiveFilters}
		<Button type="button" variant="ghost" size="sm" class="w-full sm:w-auto" onclick={clearFilters}>
			{t('stockAdjustments.filters.clear')}
		</Button>
	{/if}
</form>

{#if data.listError}
	<p
		role="alert"
		class="mb-4 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
	>
		{data.listError}
	</p>
{/if}

{#if data.items.length === 0}
	{#if !data.listError}
		<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
			{hasActiveFilters ? t('stockAdjustments.emptyFiltered') : t('stockAdjustments.empty')}
		</div>
	{/if}
{:else}
	<div class="table-wrap w-full max-w-full overflow-x-auto rounded-lg border border-border bg-background">
		<Table class="min-w-[62rem]">
			<TableHeader>
				<TableRow>
					<TableHead>{t('stockAdjustments.table.document')}</TableHead>
					<TableHead>{t('stockAdjustments.table.reason')}</TableHead>
					<TableHead>{t('stockAdjustments.table.note')}</TableHead>
					<TableHead class="pr-7 text-right">{t('stockAdjustments.table.items')}</TableHead>
					<TableHead class="pr-7 text-right">{t('stockAdjustments.table.totalCost')}</TableHead>
					<TableHead>{t('stockAdjustments.table.operator')}</TableHead>
					<TableHead>{t('stockAdjustments.table.date')}</TableHead>
					<TableHead>{t('stockAdjustments.table.status')}</TableHead>
				</TableRow>
			</TableHeader>
			<TableBody>
				{#each data.items as item (item.id)}
					{@const docNumber = formatDocNumber('stock_adjustment', item.doc_number) ?? t('common.none')}
					{@const status: StockAdjustmentStatus = item.is_reversed ? 'reversed' : 'active'}
					{@const isSelected = data.id === item.id}
					<TableRow
						class={cn('group cursor-pointer', isSelected && 'bg-muted/60')}
						data-active={isSelected}
						onclick={() => openDetail(item.id)}
					>
						<TableCell class="font-mono text-xs font-medium whitespace-nowrap tabular-nums">
							<button
								type="button"
								class="rounded-sm text-left font-mono font-medium text-primary underline-offset-2 hover:underline group-hover:underline focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
								aria-label={t('stockAdjustments.table.openDetail', { docNumber })}
								onclick={(event) => {
									event.stopPropagation();
									openDetail(item.id);
								}}
							>
								{docNumber}
							</button>
						</TableCell>
						<TableCell>
							<Badge variant="outline" class={reasonBadgeClass(item.reason)}>
								{reasonLabel(item.reason)}
							</Badge>
						</TableCell>
						<TableCell class="max-w-xs whitespace-normal">
							<span class="line-clamp-2" title={item.note}>{item.note}</span>
						</TableCell>
						<TableCell
							class="pr-7 text-right text-xs whitespace-nowrap text-muted-foreground tabular-nums"
						>
							{tp('common.itemCount', item.item_count)}
						</TableCell>
						<TableCell
							class="pr-7 text-right text-sm font-medium whitespace-nowrap tabular-nums"
						>
							{formatMoney(item.total_cost)}
						</TableCell>
						<TableCell class="whitespace-nowrap text-muted-foreground">
							{item.operator?.display_name ?? t('common.none')}
						</TableCell>
						<TableCell class="text-xs whitespace-nowrap text-muted-foreground tabular-nums">
							{formatDateTime(item.created_at)}
						</TableCell>
						<TableCell>
							<Badge variant="outline" class={statusBadgeClass(status)}>
								{statusLabel(status)}
							</Badge>
						</TableCell>
					</TableRow>
				{/each}
			</TableBody>
		</Table>
	</div>

	<div class="mt-3 flex flex-wrap items-center justify-between gap-3 text-sm text-muted-foreground">
		<span class="tabular-nums">
			{t('common.pageOf', { page: data.page, total: data.lastPage })}
			· {tp('stockAdjustments.totalCount', data.total)}
		</span>
		<div class="flex items-center gap-2">
			<Button
				variant="outline"
				size="sm"
				disabled={data.page <= 1}
				onclick={() => goto(adjustmentsUrl({ page: data.page - 1 }))}
			>
				{t('common.previous')}
			</Button>
			<Button
				variant="outline"
				size="sm"
				disabled={data.page >= data.lastPage}
				onclick={() => goto(adjustmentsUrl({ page: data.page + 1 }))}
			>
				{t('common.next')}
			</Button>
		</div>
	</div>
{/if}

<CreateDialog
	open={createOpen}
	products={data.products}
	productsError={data.productsError}
	onClose={() => (createOpen = false)}
	onCreated={onCreated}
/>

<DetailDrawer
	id={data.id}
	detail={data.detail}
	loadError={data.detailError}
	onClose={closeDetail}
	onReversed={onReversed}
/>
