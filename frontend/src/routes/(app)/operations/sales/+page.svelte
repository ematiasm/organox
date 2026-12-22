<script lang="ts">
	import { untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import type { Sale, SaleStatus } from '$lib/api/client';
	import { Badge } from '$lib/components/ui/badge';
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
	import { formatIsoDate } from '$lib/dates';
	import {
		currentLocale,
		formatDateTime,
		formatDocNumber,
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
	let inspected = $state<Sale | null>(untrack(() => data.selected ?? null));

	/** Closing a deep-linked drawer swaps the URL entry without dropping other filters. */
	function closeDetail() {
		inspected = null;
		if (!page.url.searchParams.has('id')) return;
		const url = new URL(page.url.href);
		url.searchParams.delete('id');
		void goto(`${url.pathname}${url.search}${url.hash}`, { replace: true, reset: false });
	}

	/**
	 * The label a human reads for a wire status. Every value is listed, so a new
	 * SaleStatus fails to compile here instead of silently reading as a draft.
	 */
	function statusLabel(status: SaleStatus): string {
		switch (status) {
			case 'completed':
				return t('sales.statusCompleted');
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
					<TableHead>{t('common.number')}</TableHead>
					<TableHead>{t('common.when')}</TableHead>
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
					{@const docNumber = formatDocNumber('sale', sale.doc_number)}
					{@const stamp = sale.completed_at ?? sale.created_at}
					{@const when = stamp ? formatDateTime(stamp) : t('common.none')}
					{@const isSelected = inspected?.id === sale.id}
					<TableRow
						class={cn('cursor-pointer', isSelected && 'bg-muted/55')}
						data-active={isSelected}
						onclick={() => (inspected = sale)}
					>
						<!-- The number cell is the row's keyboard handle: this button has no handler
						     of its own, so activating it bubbles to the row and opens the
						     drawer, exactly like a pointer click anywhere else in the row. -->
						<TableCell class="whitespace-nowrap font-mono text-xs font-medium tabular-nums">
							<button
								type="button"
								class="text-left"
								aria-label={`${t('sales.openDetail')}: ${docNumber ?? when}`}
							>
								{docNumber ?? t('common.none')}
							</button>
						</TableCell>
						<TableCell class="text-muted-foreground">{when}</TableCell>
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

<!-- One label/value pair of the drawer header metadata grid. -->
{#snippet metaPair(label: string, value: string)}
	<div class="grid min-w-0 gap-0.5">
		<dt class="text-[0.68rem] leading-[1.35] tracking-[0.05em] text-muted-foreground uppercase">
			{label}
		</dt>
		<dd
			class="text-[0.8125rem] leading-[1.35] font-medium tabular-nums [overflow-wrap:anywhere]"
		>
			{value}
		</dd>
	</div>
{/snippet}

<!-- SALE DETAIL DRAWER — the selected row, following the purchases ledger
     master-detail design (design/purchases-workspace/03-ledger-master-detail.html)
     and the ticket-integrated direction (design/sales-ticket-drawer/02-ticket-integrado.html). -->
<Sheet open={inspected !== null} onOpenChange={(open) => !open && closeDetail()}>
	<SheetContent side="right" class="gap-0 overflow-hidden p-0 sm:max-w-[580px]">
		{#if inspected}
			{@const docNumber = formatDocNumber('sale', inspected.doc_number)}
			{@const paymentDocNumber = formatDocNumber('payment', inspected.payment_doc_number)}
			{@const dueDate = inspected.due_date
				? formatIsoDate(inspected.due_date, currentLocale())
				: t('common.none')}
			<SheetHeader class="border-b border-border px-5 py-4 pr-12">
				<div class="flex flex-wrap items-center gap-2">
					<SheetTitle class="text-base font-semibold">
						{t('sales.sale')}
					</SheetTitle>
					{#if docNumber}
						<Badge variant="secondary" class="font-mono text-xs tabular-nums">
							{docNumber}
						</Badge>
					{/if}
					<Badge variant={inspected.status === 'completed' ? 'outline' : 'secondary'}>
						{statusLabel(inspected.status)}
					</Badge>
				</div>
				<dl class="mt-2.5 grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-3">
					{@render metaPair(t('common.created'), formatDateTime(inspected.created_at))}
					{@render metaPair(t('common.dueDate'), dueDate)}
					{@render metaPair(
						t('sales.chargedAt'),
						inspected.completed_at ? formatDateTime(inspected.completed_at) : t('common.none')
					)}
					{@render metaPair(t('common.customer'), inspected.customer_name ?? t('common.none'))}
					{@render metaPair(
						t('common.operator'),
						inspected.operator?.display_name ?? t('common.none')
					)}
				</dl>
			</SheetHeader>

			<div class="grid flex-1 content-start overflow-y-auto px-5 py-4">
				<section aria-labelledby="sale-detail-items-heading">
					<div class="mb-2 flex items-baseline justify-between gap-3">
						<h3 class="text-sm font-semibold" id="sale-detail-items-heading">
							{t('sales.chargedItems')}
						</h3>
						<span class="text-xs whitespace-nowrap text-muted-foreground tabular-nums">
							{tp('common.itemCount', inspected.item_count)}
						</span>
					</div>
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
								<TableFooter class="border-t border-input bg-muted/55">
									<TableRow class="hover:bg-transparent">
										<TableHead
											colspan={3}
											class="h-auto py-[0.7rem] pr-1.5 text-right text-[0.8125rem] font-semibold whitespace-nowrap"
										>
											{t('common.total')}
										</TableHead>
										<TableCell
											class="py-[0.7rem] pl-1.5 text-right text-lg font-bold tracking-[-0.01em] tabular-nums whitespace-nowrap"
										>
											{formatMoney(inspected.total)}
										</TableCell>
									</TableRow>
								</TableFooter>
							</Table>
						</div>
					{/if}
				</section>

				<section
					class="mt-4 border-t border-border pt-4"
					aria-labelledby="sale-detail-payments-heading"
				>
					<div class="mb-2 flex flex-wrap items-center justify-between gap-2">
						<h3 class="text-sm font-semibold" id="sale-detail-payments-heading">
							{t('sales.payments')}
						</h3>
						{#if paymentDocNumber}
							<Badge variant="secondary" class="font-mono text-xs tabular-nums">
								{paymentDocNumber}
							</Badge>
						{/if}
					</div>
					{#if inspected.payments.length === 0 && Number(inspected.on_account) === 0}
						<p class="text-sm text-muted-foreground">{t('sales.noPayments')}</p>
					{:else}
						<div class="overflow-x-auto rounded-lg border border-border bg-background">
							<Table>
								<TableHeader>
									<TableRow>
										<TableHead>{t('sales.paymentMethod')}</TableHead>
										<TableHead>{t('sales.paymentWallet')}</TableHead>
										<TableHead class="text-right">{t('sales.paymentAmount')}</TableHead>
									</TableRow>
								</TableHeader>
								<TableBody>
									{#each inspected.payments as payment, index (index)}
										<TableRow>
											<TableCell class="whitespace-normal">
												<div class="font-medium">{payment.payment_method_name}</div>
												{#if payment.reference_number}
													<div class="mt-0.5 font-mono text-xs text-muted-foreground">
														{t('sales.paymentReference')}: {payment.reference_number}
													</div>
												{/if}
												{#if payment.note}
													<div class="mt-0.5 text-xs text-muted-foreground">
														{payment.note}
													</div>
												{/if}
											</TableCell>
											<TableCell class="text-muted-foreground">{payment.wallet_name}</TableCell>
											<TableCell class="text-right font-semibold tabular-nums">
												{formatMoney(payment.amount)}
											</TableCell>
										</TableRow>
									{/each}
									{#if Number(inspected.on_account) > 0}
										<TableRow>
											<TableCell class="font-medium">{t('pos.onAccount')}</TableCell>
											<TableCell class="text-muted-foreground">{t('common.none')}</TableCell>
											<TableCell class="text-right font-semibold tabular-nums">
												{formatMoney(inspected.on_account)}
											</TableCell>
										</TableRow>
									{/if}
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
					<Button type="button" size="sm" onclick={closeDetail}>
						{t('sales.done')}
					</Button>
				</div>
			</footer>
		{/if}
	</SheetContent>
</Sheet>
