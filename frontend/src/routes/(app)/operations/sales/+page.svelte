<script lang="ts">
	import { goto } from '$app/navigation';
	import type { Sale, SaleStatus } from '$lib/api/client';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import {
		Sheet,
		SheetContent,
		SheetDescription,
		SheetHeader,
		SheetTitle
	} from '$lib/components/ui/sheet';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { formatIsoDate } from '$lib/dates';
	import {
		currentLocale,
		formatDateTime,
		formatMoney,
		formatNumber,
		t,
		tp
	} from '$lib/i18n/index.svelte.ts';
	import { cn } from '$lib/utils';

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

	/** The selected row, or null when the detail drawer is closed. */
	let inspected = $state<Sale | null>(null);

	/**
	 * The label a human reads for a wire status. Every value is listed, so a new
	 * SaleStatus fails to compile here instead of silently reading as a draft.
	 */
	function statusLabel(status: SaleStatus): string {
		switch (status) {
			case 'completed':
				return t('sales.statusCompleted');
			case 'cancelled':
				return t('sales.statusCancelled');
			case 'draft':
				return t('sales.statusDraft');
		}
	}

	/**
	 * A stored decimal quantity without its trailing zeros: "3.000" -> "3".
	 * The column keeps three fraction digits (numeric(12,3)), so the cap below
	 * never rounds a real quantity away; anything unparsable is shown untouched.
	 */
	function quantityLabel(raw: string): string {
		const value = Number(raw);
		return Number.isFinite(value) ? formatNumber(value, { maximumFractionDigits: 3 }) : raw;
	}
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
					{@const isSelected = inspected?.id === sale.id}
					<TableRow
						class={cn('cursor-pointer', isSelected && 'bg-muted/55')}
						data-active={isSelected}
						onclick={() => (inspected = sale)}
					>
						<TableCell class="text-muted-foreground"
							>{stamp ? formatDateTime(stamp) : t('common.none')}</TableCell
						>
						<!-- The identifier is the row's keyboard handle: this button has no
						     handler of its own, so activating it bubbles to the row and opens
						     the drawer, exactly like a pointer click anywhere else in the row. -->
						<TableCell class="font-mono text-xs" title={sale.id}
							><button type="button" class="text-left">{sale.id.slice(0, 8)}</button></TableCell
						>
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
							<!-- The link navigates; it must not also select the row behind it. -->
							<Button
								size="sm"
								variant="outline"
								href={`/operations/sales/${sale.id}/credit-note`}
								onclick={(event) => event.stopPropagation()}
							>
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

<!-- One summary metric. Dates take the compact value size so a full date still
     fits on one line inside the 580px panel. -->
{#snippet metric(label: string, value: string, compact = false)}
	<div class="rounded-lg border border-border bg-card px-3.5 py-3">
		<div class="text-[0.72rem] tracking-[0.05em] text-muted-foreground uppercase">
			{label}
		</div>
		<div
			class={cn(
				'mt-0.5 font-semibold tabular-nums',
				compact ? 'text-[0.95rem]' : 'text-[1.1rem]'
			)}
		>
			{value}
		</div>
	</div>
{/snippet}

<!-- SALE DETAIL DRAWER — the selected row, following the purchases ledger
     master-detail design (design/purchases-workspace/03-ledger-master-detail.html). -->
<Sheet open={inspected !== null} onOpenChange={(open) => !open && (inspected = null)}>
	<SheetContent side="right" class="gap-0 overflow-hidden p-0 sm:max-w-[580px]">
		{#if inspected}
			{@const stamp = inspected.completed_at ?? inspected.created_at}
			{@const dueDate = inspected.due_date
				? formatIsoDate(inspected.due_date, currentLocale())
				: t('common.none')}
			<SheetHeader class="border-b border-border px-5 py-4 pr-12">
				<div class="flex flex-wrap items-center gap-2">
					<SheetTitle class="text-base font-semibold">
						{t('sales.detailTitle', { id: inspected.id.slice(0, 8) })}
					</SheetTitle>
					<Badge variant={inspected.status === 'completed' ? 'outline' : 'secondary'}>
						{statusLabel(inspected.status)}
					</Badge>
				</div>
				<SheetDescription class="text-xs text-muted-foreground">
					{inspected.customer_name ?? t('common.none')} ·
					{stamp ? formatDateTime(stamp) : t('common.none')}
				</SheetDescription>
			</SheetHeader>

			<div class="grid flex-1 content-start gap-4 overflow-y-auto px-5 py-4">
				<div class="grid gap-3 sm:grid-cols-3">
					{@render metric(t('common.total'), formatMoney(inspected.total))}
					{@render metric(t('common.items'), tp('common.itemCount', inspected.item_count))}
					{@render metric(t('common.dueDate'), dueDate, true)}
				</div>

				<section aria-labelledby="sale-detail-meta-heading">
					<h3 class="mb-2 text-sm font-semibold" id="sale-detail-meta-heading">
						{t('sales.saleDetails')}
					</h3>
					<dl class="grid gap-2 rounded-lg border border-border bg-background px-4 py-3 text-sm">
						<div class="flex items-baseline justify-between gap-4">
							<dt class="text-muted-foreground">{t('common.customer')}</dt>
							<dd class="text-right font-medium">{inspected.customer_name ?? t('common.none')}</dd>
						</div>
						<div class="flex items-baseline justify-between gap-4">
							<dt class="text-muted-foreground">{t('common.operator')}</dt>
							<dd class="text-right font-medium">
								{inspected.operator?.display_name ?? t('common.none')}
							</dd>
						</div>
						<div class="flex items-baseline justify-between gap-4">
							<dt class="text-muted-foreground">{t('common.created')}</dt>
							<dd class="text-right font-medium tabular-nums">
								{formatDateTime(inspected.created_at)}
							</dd>
						</div>
						{#if inspected.completed_at}
							<div class="flex items-baseline justify-between gap-4">
								<dt class="text-muted-foreground">{t('sales.chargedAt')}</dt>
								<dd class="text-right font-medium tabular-nums">
									{formatDateTime(inspected.completed_at)}
								</dd>
							</div>
						{/if}
					</dl>
				</section>

				<section aria-labelledby="sale-detail-items-heading">
					<h3 class="mb-2 text-sm font-semibold" id="sale-detail-items-heading">
						{t('sales.chargedItems')}
					</h3>
					{#if inspected.items.length === 0}
						<p class="text-sm text-muted-foreground">{t('sales.noItems')}</p>
					{:else}
						<div class="overflow-x-auto rounded-lg border border-border bg-background">
							<Table>
								<TableHeader>
									<TableRow>
										<TableHead>{t('common.product')}</TableHead>
										<TableHead class="text-right">{t('common.quantity')}</TableHead>
										<TableHead class="text-right">{t('sales.unitPrice')}</TableHead>
										<TableHead class="text-right">{t('common.subtotal')}</TableHead>
									</TableRow>
								</TableHeader>
								<TableBody>
									{#each inspected.items as item (item.product_id)}
										<TableRow>
											<TableCell class="font-medium">{item.product_name}</TableCell>
											<TableCell class="text-right tabular-nums">
												{quantityLabel(item.quantity)}
											</TableCell>
											<TableCell class="text-right tabular-nums">
												{formatMoney(item.unit_price)}
											</TableCell>
											<TableCell class="text-right font-semibold tabular-nums">
												{formatMoney(item.subtotal)}
											</TableCell>
										</TableRow>
									{/each}
								</TableBody>
							</Table>
						</div>
					{/if}
				</section>
			</div>

			<footer
				class="flex flex-wrap items-center justify-between gap-3 border-t border-border px-5 py-3.5"
			>
				<span class="text-xs text-muted-foreground">{t('sales.drawerHelper')}</span>
				<div class="flex items-center gap-2">
					<Button
						variant="outline"
						size="sm"
						href={`/operations/sales/${inspected.id}/credit-note`}
					>
						{t('sales.creditNote')}
					</Button>
					<Button type="button" size="sm" onclick={() => (inspected = null)}>
						{t('sales.done')}
					</Button>
				</div>
			</footer>
		{/if}
	</SheetContent>
</Sheet>
