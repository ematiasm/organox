<script lang="ts" generics="Row extends AgingRow">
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
	import { cn } from '$lib/utils';
	import type { AgingPageData, AgingPartyConfig, AgingRow } from './account-aging-report';

	let {
		data,
		config
	}: { data: AgingPageData<Row>; config: AgingPartyConfig<Row> } = $props();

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
		const noun = data.total === 1 ? 'account' : 'accounts';
		if (data.total === 0) {
			return data.search ? `0 ${noun} matching “${data.search}”` : `0 ${noun}`;
		}
		const from = data.offset + 1;
		const to = data.offset + data.report.items.length;
		const range = `${from}–${to} of ${data.total} ${noun}`;
		return data.search ? `${range} matching “${data.search}”` : range;
	});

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
		<h1 class="text-xl font-semibold tracking-tight">{config.title}</h1>
		<p class="mt-1 text-sm text-muted-foreground">{config.subtitle}</p>
	</div>
	<Button variant="outline" size="sm" disabled={refreshing} onclick={refresh}>
		{refreshing ? 'Refreshing…' : 'Refresh'}
	</Button>
</div>

<div class="mb-4 grid gap-3 sm:grid-cols-3">
	<div class="rounded-lg border border-border p-3.5">
		<div class="text-xs text-muted-foreground">Total balance</div>
		<div class="mt-1 text-xl font-semibold tabular-nums">{data.report.total_balance}</div>
	</div>
	<div class="rounded-lg border border-border p-3.5">
		<div class="text-xs text-muted-foreground">Total outstanding</div>
		<div class="mt-1 text-xl font-semibold tabular-nums">{data.report.total_outstanding}</div>
	</div>
	<div class="rounded-lg border border-border p-3.5">
		<div class="text-xs text-muted-foreground">Available credit</div>
		<div class="mt-1 text-xl font-semibold tabular-nums">
			{data.report.total_available_credit}
		</div>
	</div>
</div>

<div class="mb-4 grid grid-cols-2 gap-3 rounded-lg border border-border bg-muted/30 p-3 sm:grid-cols-4">
	<div>
		<div class="text-xs text-muted-foreground">0–30 days</div>
		<div class="mt-0.5 text-sm font-medium tabular-nums">{data.report.aging.days_0_30}</div>
	</div>
	<div>
		<div class="text-xs text-muted-foreground">31–60 days</div>
		<div class="mt-0.5 text-sm font-medium tabular-nums">{data.report.aging.days_31_60}</div>
	</div>
	<div>
		<div class="text-xs text-muted-foreground">61–90 days</div>
		<div class="mt-0.5 text-sm font-medium tabular-nums">{data.report.aging.days_61_90}</div>
	</div>
	<div>
		<div class="text-xs text-muted-foreground">90+ days</div>
		<div class="mt-0.5 text-sm font-medium tabular-nums">{data.report.aging.days_90_plus}</div>
	</div>
</div>

<div class="mb-4 max-w-sm">
	<Input
		type="search"
		placeholder={config.searchPlaceholder}
		value={search}
		oninput={(event) => onSearchInput(event.currentTarget.value)}
	/>
</div>

{#if data.total === 0 && !data.search}
	<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
		{config.empty}
	</div>
{:else if data.report.items.length === 0}
	<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
		{#if data.total > 0}
			<p>
				No {config.partyPlural} on page {data.page}. There are {data.total}
				{data.total === 1 ? 'account' : 'accounts'} across {data.lastPage}
				{data.lastPage === 1 ? 'page' : 'pages'}.
			</p>
			<Button variant="outline" size="sm" class="mt-4" onclick={() => goTo(data.lastPage)}>
				Go to page {data.lastPage}
			</Button>
		{:else if data.search}
			<p>No open accounts match “{data.search}”.</p>
		{:else}
			<p>{config.empty}</p>
		{/if}
	</div>
{:else}
		<div class="overflow-x-auto rounded-lg border border-border">
			<Table>
				<TableHeader>
					<TableRow>
						<TableHead>{config.partyHead}</TableHead>
						<TableHead>Document</TableHead>
						<TableHead class="text-right">Balance</TableHead>
						<TableHead class="text-right">Credit</TableHead>
						<TableHead class="text-right">Outstanding</TableHead>
						<TableHead class="text-right">0–30d</TableHead>
						<TableHead class="text-right">31–60d</TableHead>
						<TableHead class="text-right">61–90d</TableHead>
						<TableHead class="text-right">90+d</TableHead>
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
									<Badge variant="secondary" class="ml-1.5 text-[11px]">Inactive</Badge>
								{/if}
							</TableCell>
							<TableCell class="text-muted-foreground">{row.tax_id ?? '—'}</TableCell>
							<TableCell
								class={cn(
									'text-right font-medium tabular-nums',
									row.balance.startsWith('-') && 'text-primary'
								)}
							>
								{row.balance}
							</TableCell>
							<TableCell class={bucketClass(row.available_credit)}>
								{row.available_credit}
							</TableCell>
							<TableCell class={bucketClass(row.outstanding_total)}>
								{row.outstanding_total}
							</TableCell>
							<TableCell class={bucketClass(row.aging.days_0_30)}>
								{row.aging.days_0_30}
							</TableCell>
							<TableCell class={bucketClass(row.aging.days_31_60)}>
								{row.aging.days_31_60}
							</TableCell>
							<TableCell class={bucketClass(row.aging.days_61_90)}>
								{row.aging.days_61_90}
							</TableCell>
							<TableCell class={bucketClass(row.aging.days_90_plus)}>
								{row.aging.days_90_plus}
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
						onclick={() => goTo(data.page - 1)}>Previous</Button
					>
					<span class="tabular-nums">Page {data.page} of {data.lastPage}</span>
					<Button
						variant="outline"
						size="sm"
						disabled={data.page >= data.lastPage}
						onclick={() => goTo(data.page + 1)}>Next</Button
					>
				</div>
			{/if}
		</div>
{/if}
