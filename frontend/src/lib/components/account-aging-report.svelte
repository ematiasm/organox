<script lang="ts" generics="Row extends AgingRow">
	import type { Snippet } from 'svelte';
	import { goto, invalidateAll } from '$app/navigation';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { formatMoney, t, tp } from '$lib/i18n/index.svelte.ts';
	import { cn } from '$lib/utils';
	import type { AgingPageData, AgingPartyConfig, AgingRow } from './account-aging-report';

	let {
		data,
		config,
		headerActions
	}: {
		data: AgingPageData<Row>;
		config: AgingPartyConfig<Row>;
		headerActions?: Snippet;
	} = $props();

	let search = $state('');
	let pendingSearch: ReturnType<typeof setTimeout> | undefined;
	let refreshing = $state(false);

	// Keep the box in step with the URL: a reload or a pager click restores the
	// term the server actually answered with.
	$effect(() => {
		const committed = data.search ?? '';
		// A pending keystroke owns the box: the server's answer arrives after it.
		if (pendingSearch !== undefined) return;
		search = committed;
	});

	// The timer belongs to the box and dies with it.
	$effect(() => () => clearTimeout(pendingSearch));

	const rows = $derived(data.report.items);

	function href(page: number, term: string): string {
		const params = new URLSearchParams();
		if (page > 1) params.set('page', String(page));
		if (term.trim()) params.set('search', term.trim());
		const query = params.toString();
		return query ? `${config.route}?${query}` : config.route;
	}

	function goTo(page: number) {
		// Any other navigation cancels a pending keystroke, so a late timer can
		// never pull the operator back to the report or overwrite a chosen page.
		clearTimeout(pendingSearch);
		pendingSearch = undefined;
		goto(href(page, search));
	}

	/// The server owns the search. Ask once the operator stops typing, and go
	/// back to page 1 because the match set changed.
	function onSearchInput(value: string) {
		search = value;
		clearTimeout(pendingSearch);
		pendingSearch = setTimeout(() => {
			pendingSearch = undefined;
			goto(href(1, value), { replace: true, reset: false });
		}, 250);
	}

	const counter = $derived.by(() => {
		const noun = tp('reports.aging.accountNoun', data.total);
		const range =
			data.total === 0
				? `0 ${noun}`
				: `${t('reports.aging.range', {
						from: data.offset + 1,
						to: data.offset + data.report.items.length,
						total: data.total
					})} ${noun}`;
		return data.search ? `${range} ${t('reports.aging.matching', { search: data.search })}` : range;
	});

	/// The out-of-range page names the party, then counts accounts and pages in
	/// two independent plural pairs, which is why it is three segments.
	const outOfRange = $derived.by(() =>
		[
			t('reports.aging.noPartyOnPage', {
				party: t(config.partyPlural),
				page: data.page
			}),
			tp('reports.aging.totalAccounts', data.total),
			tp('reports.aging.acrossPages', data.lastPage)
		].join(' ')
	);

	async function refresh() {
		refreshing = true;
		try {
			await invalidateAll();
		} finally {
			refreshing = false;
		}
	}

	function bucketClass(amount: string): string {
		return cn('text-right tabular-nums', amount === '0.00' && 'text-muted-foreground');
	}
</script>

<div class="mb-4 flex items-center justify-between gap-4">
	<div>
		<h1 class="text-xl font-semibold tracking-tight">{t(config.title)}</h1>
		<p class="mt-1 text-sm text-muted-foreground">{t(config.subtitle)}</p>
	</div>
	<div class="flex items-center gap-2">
		{@render headerActions?.()}
		<Button variant="outline" size="sm" disabled={refreshing} onclick={refresh}>
			{refreshing ? t('reports.aging.refreshing') : t('reports.aging.refresh')}
		</Button>
	</div>
</div>

<div class="mb-4 grid gap-3 sm:grid-cols-3">
	<div class="rounded-lg border border-border p-3.5">
		<div class="text-xs text-muted-foreground">{t('reports.aging.totalBalance')}</div>
		<div class="mt-1 text-xl font-semibold tabular-nums">
			{formatMoney(data.report.total_balance)}
		</div>
	</div>
	<div class="rounded-lg border border-border p-3.5">
		<div class="text-xs text-muted-foreground">{t('reports.aging.totalOutstanding')}</div>
		<div class="mt-1 text-xl font-semibold tabular-nums">
			{formatMoney(data.report.total_outstanding)}
		</div>
	</div>
	<div class="rounded-lg border border-border p-3.5">
		<div class="text-xs text-muted-foreground">{t('reports.aging.availableCredit')}</div>
		<div class="mt-1 text-xl font-semibold tabular-nums">
			{formatMoney(data.report.total_available_credit)}
		</div>
	</div>
</div>

<div class="mb-4 grid grid-cols-2 gap-3 rounded-lg border border-border bg-muted/30 p-3 sm:grid-cols-4">
	<div>
		<div class="text-xs text-muted-foreground">{t('reports.aging.days0to30')}</div>
		<div class="mt-0.5 text-sm font-medium tabular-nums">
			{formatMoney(data.report.aging.days_0_30)}
		</div>
	</div>
	<div>
		<div class="text-xs text-muted-foreground">{t('reports.aging.days31to60')}</div>
		<div class="mt-0.5 text-sm font-medium tabular-nums">
			{formatMoney(data.report.aging.days_31_60)}
		</div>
	</div>
	<div>
		<div class="text-xs text-muted-foreground">{t('reports.aging.days61to90')}</div>
		<div class="mt-0.5 text-sm font-medium tabular-nums">
			{formatMoney(data.report.aging.days_61_90)}
		</div>
	</div>
	<div>
		<div class="text-xs text-muted-foreground">{t('reports.aging.days90Plus')}</div>
		<div class="mt-0.5 text-sm font-medium tabular-nums">
			{formatMoney(data.report.aging.days_90_plus)}
		</div>
	</div>
</div>

<div class="mb-4 max-w-sm">
	<Input
		type="search"
		placeholder={t(config.searchPlaceholder)}
		value={search}
		oninput={(event) => onSearchInput(event.currentTarget.value)}
	/>
</div>

{#if data.total === 0 && !data.search}
	<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
		{t(config.empty)}
	</div>
{:else if data.report.items.length === 0}
	<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
		{#if data.total > 0}
			<p>{outOfRange}</p>
			<Button variant="outline" size="sm" class="mt-4" onclick={() => goTo(data.lastPage)}>
				{t('reports.aging.goToPage', { page: data.lastPage })}
			</Button>
		{:else if data.search}
			<p>{t('reports.aging.noMatch', { search: data.search })}</p>
		{:else}
			<p>{t(config.empty)}</p>
		{/if}
	</div>
{:else}
		<div class="overflow-x-auto rounded-lg border border-border">
			<Table>
				<TableHeader>
					<TableRow>
						<TableHead>{t(config.partyHead)}</TableHead>
						<TableHead>{t('common.document')}</TableHead>
						<TableHead class="text-right">{t('common.balance')}</TableHead>
						<TableHead class="text-right">{t('reports.aging.credit')}</TableHead>
						<TableHead class="text-right">{t('reports.aging.outstanding')}</TableHead>
						<TableHead class="text-right">{t('reports.aging.days0to30Short')}</TableHead>
						<TableHead class="text-right">{t('reports.aging.days31to60Short')}</TableHead>
						<TableHead class="text-right">{t('reports.aging.days61to90Short')}</TableHead>
						<TableHead class="text-right">{t('reports.aging.days90PlusShort')}</TableHead>
					</TableRow>
				</TableHeader>
				<TableBody>
					{#each rows as row (config.entityId(row))}
						<TableRow>
							<TableCell class="font-medium">
								<a
									href={`${config.detailRoute}?id=${encodeURIComponent(config.entityId(row))}${row.is_active ? '' : '&include_inactive=1'}`}
									class="hover:underline"
								>
									{config.entityName(row)}
								</a>
								{#if !row.is_active}
									<Badge variant="secondary" class="ml-1.5 text-[11px]">
										{t('enums.inactive')}
									</Badge>
								{/if}
							</TableCell>
							<TableCell class="text-muted-foreground">
								{row.tax_id ?? t('common.none')}
							</TableCell>
							<TableCell
								class={cn(
									'text-right font-medium tabular-nums',
									row.balance.startsWith('-') && 'text-primary'
								)}
							>
								{formatMoney(row.balance)}
							</TableCell>
							<TableCell class={bucketClass(row.available_credit)}>
								{formatMoney(row.available_credit)}
							</TableCell>
							<TableCell class={bucketClass(row.outstanding_total)}>
								{formatMoney(row.outstanding_total)}
							</TableCell>
							<TableCell class={bucketClass(row.aging.days_0_30)}>
								{formatMoney(row.aging.days_0_30)}
							</TableCell>
							<TableCell class={bucketClass(row.aging.days_31_60)}>
								{formatMoney(row.aging.days_31_60)}
							</TableCell>
							<TableCell class={bucketClass(row.aging.days_61_90)}>
								{formatMoney(row.aging.days_61_90)}
							</TableCell>
							<TableCell class={bucketClass(row.aging.days_90_plus)}>
								{formatMoney(row.aging.days_90_plus)}
							</TableCell>
						</TableRow>
					{/each}
				</TableBody>
			</Table>
		</div>

		<div class="mt-3 flex items-center justify-between gap-4 text-sm text-muted-foreground">
			<span>{counter}</span>

			{#if data.lastPage > 1}
				<div class="flex items-center gap-2">
					<Button
						variant="outline"
						size="sm"
						disabled={data.page <= 1}
						onclick={() => goTo(data.page - 1)}>{t('common.previous')}</Button
					>
					<span class="tabular-nums">
						{t('common.pageOf', { page: data.page, total: data.lastPage })}
					</span>
					<Button
						variant="outline"
						size="sm"
						disabled={data.page >= data.lastPage}
						onclick={() => goTo(data.page + 1)}>{t('common.next')}</Button
					>
				</div>
			{/if}
		</div>
{/if}
