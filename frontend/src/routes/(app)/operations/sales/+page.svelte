<script lang="ts">
	import { goto } from '$app/navigation';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { formatIsoDate } from '$lib/dates';
	import { currentLocale, formatDateTime, formatMoney, t, tp } from '$lib/i18n/index.svelte.ts';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';

	let { data } = $props();

	// Page changes are real navigations, not replaces: Back must return to the
	// previous page instead of leaving the list entirely.
	function goTo(page: number) {
		goto(page > 1 ? `/operations/sales?page=${page}` : '/operations/sales');
	}

	/** "1–50 of 137": the range on screen and the real total. */
	let counter = $derived.by(() => {
		if (data.total === 0) return tp('sales.total', 0);
		const from = data.offset + 1;
		const to = data.offset + data.items.length;
		return tp('sales.range', data.total, { from, to });
	});
</script>

<div class="mb-4">
	<h1 class="text-xl font-semibold tracking-tight">{t('sales.title')}</h1>
	<p class="mt-1 text-sm text-muted-foreground">
		{t('sales.description')}
	</p>
</div>

{#if data.total === 0}
	<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
		{t('sales.empty')}
	</div>
{:else if data.items.length === 0}
	<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
		<p>
			{t('sales.emptyPage', { page: data.page })}
			{t('sales.across', {
				total: tp('sales.total', data.total),
				pages: tp('sales.pages', data.lastPage)
			})}
		</p>
		<Button variant="outline" size="sm" class="mt-4" onclick={() => goTo(data.lastPage)}>
			{t('sales.goToPage', { page: data.lastPage })}
		</Button>
	</div>
{:else}
	<div class="overflow-hidden rounded-lg border border-border">
		<Table>
			<TableHeader>
				<TableRow>
					<TableHead>{t('common.when')}</TableHead>
					<TableHead>{t('sales.sale')}</TableHead>
					<TableHead>{t('common.customer')}</TableHead>
					<TableHead>{t('common.operator')}</TableHead>
					<TableHead>{t('common.dueDate')}</TableHead>
					<TableHead>{t('common.items')}</TableHead>
					<TableHead class="text-right">{t('common.total')}</TableHead>
					<TableHead class="text-right">{t('sales.action')}</TableHead>
				</TableRow>
			</TableHeader>
			<TableBody>
				{#each data.items as sale (sale.id)}
					{@const stamp = sale.completed_at ?? sale.created_at}
					<TableRow>
						<TableCell class="text-muted-foreground"
							>{stamp ? formatDateTime(stamp) : t('common.none')}</TableCell
						>
						<TableCell class="font-mono text-xs" title={sale.id}>{sale.id.slice(0, 8)}</TableCell>
						<!-- The name the server carries: for a charged sale it is the one
						     frozen at checkout, never the registry's live name. -->
						<TableCell>{sale.customer_name ?? t('common.none')}</TableCell>
						<TableCell class="text-muted-foreground"
							>{sale.operator?.display_name ?? t('common.none')}</TableCell
						>
						<TableCell class="whitespace-nowrap text-muted-foreground tabular-nums">
							{sale.due_date ? formatIsoDate(sale.due_date, currentLocale()) : t('common.none')}
						</TableCell>
						<TableCell>
							<Badge variant="secondary">
								{tp('common.itemCount', sale.item_count)}
							</Badge>
						</TableCell>
						<TableCell class="text-right font-medium tabular-nums"
							>{formatMoney(sale.total)}</TableCell
						>
						<TableCell class="text-right">
							<Button size="sm" variant="outline" href={`/operations/sales/${sale.id}/credit-note`}>
								{t('sales.creditNote')}
							</Button>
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
				<span class="tabular-nums">{t('common.pageOf', { page: data.page, total: data.lastPage })}</span>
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
