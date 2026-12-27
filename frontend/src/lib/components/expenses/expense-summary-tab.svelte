<script lang="ts">
	import { onMount } from 'svelte';
	import { Button } from '$lib/components/ui/button';
	import { Card, CardContent } from '$lib/components/ui/card';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { api, type ExpensesSummary } from '$lib/api/client';
	import { describeError } from '$lib/api/errors';
	import { formatIsoDate, todayInTimezone } from '$lib/dates';
	import { isInvertedDateRange } from '$lib/expenses';
	import { currentLocale, formatMoney, formatNumber, t, tp } from '$lib/i18n/index.svelte.ts';
	import { currentTimezone } from '$lib/settings.svelte.ts';
	import { cn } from '$lib/utils';

	let dateFrom = $state('');
	let dateTo = $state('');
	let summary = $state<ExpensesSummary | null>(null);
	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let requestSeq = 0;

	const businessToday = $derived(todayInTimezone(currentTimezone()));

	async function load(from: string, to: string) {
		const seq = ++requestSeq;
		const trimmedFrom = from.trim();
		const trimmedTo = to.trim();
		loadError = null;
		if (isInvertedDateRange(trimmedFrom, trimmedTo)) {
			summary = null;
			loading = false;
			loadError = t('expenses.summary.invalidRange');
			return;
		}
		loading = true;
		try {
			const result = await api.getExpensesSummary({
				date_from: trimmedFrom || undefined,
				date_to: trimmedTo || undefined
			});
			if (seq !== requestSeq) return;
			summary = result;
		} catch (error) {
			if (seq !== requestSeq) return;
			summary = null;
			loadError = describeError(error);
		} finally {
			if (seq === requestSeq) loading = false;
		}
	}

	onMount(() => {
		void load('', '');
	});

	function applyRange(event: SubmitEvent) {
		event.preventDefault();
		void load(dateFrom, dateTo);
	}

	function clearRange() {
		dateFrom = '';
		dateTo = '';
		void load('', '');
	}

	function categoryLabel(category: { category_name: string; category_is_active: boolean }): string {
		return category.category_is_active
			? category.category_name
			: t('expenses.summary.categoryInactive', { name: category.category_name });
	}
</script>

<section class="grid gap-4" data-testid="expense-summary-tab">
	<div>
		<h2 class="text-base font-semibold tracking-tight">{t('expenses.summary.title')}</h2>
		<p class="mt-1 text-sm text-muted-foreground">{t('expenses.summary.description')}</p>
		<p
			class="mt-1 text-xs text-muted-foreground tabular-nums"
			data-testid="summary-business-today"
		>
			{t('expenses.summary.businessToday', {
				date: formatIsoDate(businessToday, currentLocale())
			})}
		</p>
	</div>

	<form
		class="flex flex-wrap items-end gap-2.5"
		onsubmit={applyRange}
		aria-label={t('expenses.summary.title')}
	>
		<div class="grid gap-1">
			<Label for="summary-date-from" class="text-xs text-muted-foreground">
				{t('expenses.summary.dateFrom')}
			</Label>
			<Input
				id="summary-date-from"
				type="date"
				class="w-40 tabular-nums"
				bind:value={dateFrom}
				disabled={loading}
			/>
		</div>
		<div class="grid gap-1">
			<Label for="summary-date-to" class="text-xs text-muted-foreground">
				{t('expenses.summary.dateTo')}
			</Label>
			<Input
				id="summary-date-to"
				type="date"
				class="w-40 tabular-nums"
				bind:value={dateTo}
				disabled={loading}
			/>
		</div>
		<Button type="submit" size="sm" disabled={loading}>
			{t('expenses.summary.apply')}
		</Button>
		{#if dateFrom || dateTo}
			<Button type="button" variant="ghost" size="sm" disabled={loading} onclick={clearRange}>
				{t('expenses.summary.clearRange')}
			</Button>
		{/if}
	</form>

	{#if loadError}
		<p
			role="alert"
			class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
		>
			{loadError}
		</p>
	{/if}

	{#if loading}
		<p class="px-5 py-8 text-center text-sm text-muted-foreground">{t('common.loading')}</p>
	{:else if summary}
		<section aria-labelledby="summary-consolidated-heading" class="grid gap-2">
			<h3 id="summary-consolidated-heading" class="text-sm font-semibold">
				{t('expenses.summary.consolidatedOutflows')}
			</h3>
			<div class="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
				<Card size="sm">
					<CardContent class="gap-1">
						<span class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
							{t('expenses.summary.operatingTotal')}
						</span>
						<span
							class="text-lg font-semibold tabular-nums"
							data-testid="summary-operating-total"
						>
							{formatMoney(summary.consolidated.operating_expenses_total)}
						</span>
					</CardContent>
				</Card>
				<Card size="sm">
					<CardContent class="gap-1">
						<span class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
							{t('expenses.summary.purchasesNetTotal')}
						</span>
						<span
							class="text-lg font-semibold tabular-nums"
							data-testid="summary-purchases-net-total"
						>
							{formatMoney(summary.consolidated.merchandise_purchases_net_total)}
						</span>
					</CardContent>
				</Card>
				<Card size="sm">
					<CardContent class="gap-1">
						<span class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
							{t('expenses.summary.payrollTotal')}
						</span>
						<span
							class="text-lg font-semibold tabular-nums"
							data-testid="summary-payroll-total"
						>
							{formatMoney(summary.consolidated.payroll_total)}
						</span>
					</CardContent>
				</Card>
				<Card size="sm">
					<CardContent class="gap-1">
						<span class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
							{t('expenses.summary.totalOutflows')}
						</span>
						<span
							class="text-lg font-semibold tabular-nums"
							data-testid="summary-total-outflows"
						>
							{formatMoney(summary.consolidated.total_outflows)}
						</span>
					</CardContent>
				</Card>
			</div>
		</section>

		<section aria-labelledby="summary-operating-heading" class="grid gap-3">
			<div class="flex flex-wrap items-baseline justify-between gap-2">
				<h3 id="summary-operating-heading" class="text-sm font-semibold">
					{t('expenses.summary.operatingExpenses')}
				</h3>
				<span class="text-xs text-muted-foreground tabular-nums">
					{tp('expenses.summary.expenseCount', summary.operating_expenses.expense_count)}
				</span>
			</div>
			<p class="text-xs text-muted-foreground">{t('expenses.summary.voidedExcluded')}</p>

			<div class="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
				<Card size="sm">
					<CardContent class="gap-1">
						<span class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
							{t('expenses.summary.accrued')}
						</span>
						<span class="text-lg font-semibold tabular-nums">
							{formatMoney(summary.operating_expenses.accrued_total)}
						</span>
					</CardContent>
				</Card>
				<Card size="sm">
					<CardContent class="gap-1">
						<span class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
							{t('expenses.summary.paid')}
						</span>
						<span class="text-lg font-semibold tabular-nums">
							{formatMoney(summary.operating_expenses.paid_total)}
						</span>
					</CardContent>
				</Card>
				<Card size="sm">
					<CardContent class="gap-1">
						<span class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
							{t('expenses.summary.pending')}
						</span>
						<span class="text-lg font-semibold tabular-nums">
							{formatMoney(summary.operating_expenses.pending_total)}
						</span>
					</CardContent>
				</Card>
				<Card size="sm">
					<CardContent class="gap-1">
						<span class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
							{t('expenses.summary.overdue')}
						</span>
						<span
							class={cn(
								'text-lg font-semibold tabular-nums',
								summary.operating_expenses.overdue_count > 0 && 'text-destructive'
							)}
						>
							{formatMoney(summary.operating_expenses.overdue_total)}
						</span>
						<span class="text-xs text-muted-foreground tabular-nums">
							{tp(
								'expenses.summary.overdueExpenses',
								summary.operating_expenses.overdue_count
							)}
						</span>
					</CardContent>
				</Card>
			</div>

			<div>
				<h4 class="mb-2 text-xs font-semibold uppercase tracking-wide text-muted-foreground">
					{t('expenses.summary.byCategory')}
				</h4>
				{#if summary.by_category.length === 0}
					<p class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
						{t('expenses.summary.noExpenses')}
					</p>
				{:else}
					<div class="overflow-x-auto rounded-lg border border-border">
						<Table>
							<TableHeader>
								<TableRow>
									<TableHead>{t('expenses.summary.category')}</TableHead>
									<TableHead class="text-right">{t('expenses.tabs.expenses')}</TableHead>
									<TableHead class="text-right">{t('expenses.summary.accrued')}</TableHead>
									<TableHead class="text-right">{t('expenses.summary.paid')}</TableHead>
									<TableHead class="text-right">{t('expenses.summary.pending')}</TableHead>
									<TableHead class="text-right">{t('expenses.summary.overdue')}</TableHead>
								</TableRow>
							</TableHeader>
							<TableBody>
								{#each summary.by_category as row (row.category_id)}
									<TableRow data-testid="summary-category-row">
										<TableCell class="text-xs font-medium">
											{categoryLabel(row)}
										</TableCell>
										<TableCell class="text-right text-xs tabular-nums">
											{row.expense_count}
										</TableCell>
										<TableCell class="text-right text-xs font-medium tabular-nums">
											{formatMoney(row.accrued_total)}
										</TableCell>
										<TableCell class="text-right text-xs tabular-nums">
											{formatMoney(row.paid_total)}
										</TableCell>
										<TableCell class="text-right text-xs tabular-nums">
											{formatMoney(row.pending_total)}
										</TableCell>
										<TableCell class="text-right text-xs tabular-nums">
											<div class={cn(row.overdue_count > 0 && 'text-destructive')}>
												{formatMoney(row.overdue_total)}
											</div>
											{#if row.overdue_count > 0}
												<div class="text-[10px] text-muted-foreground">
													{tp('expenses.summary.overdueExpenses', row.overdue_count)}
												</div>
											{/if}
										</TableCell>
									</TableRow>
								{/each}
							</TableBody>
						</Table>
					</div>
				{/if}
			</div>
		</section>

		<section aria-labelledby="summary-purchases-heading" class="grid gap-3">
			<div class="flex flex-wrap items-baseline justify-between gap-2">
				<h3 id="summary-purchases-heading" class="text-sm font-semibold">
					{t('expenses.summary.merchandisePurchases')}
				</h3>
				<span class="text-xs text-muted-foreground tabular-nums">
					{tp('expenses.summary.purchaseCount', summary.merchandise_purchases.purchase_count)}
				</span>
			</div>
			<p class="text-xs text-muted-foreground">{t('expenses.summary.purchasesNote')}</p>
			<dl class="grid gap-3 rounded-xl border border-border bg-card p-4 text-card-foreground shadow-xs sm:grid-cols-3">
				<div class="grid gap-1">
					<dt class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
						{t('expenses.summary.gross')}
					</dt>
					<dd class="text-lg font-semibold tabular-nums" data-testid="summary-purchases-gross">
						{formatMoney(summary.merchandise_purchases.gross_total)}
					</dd>
				</div>
				<div class="grid gap-1">
					<dt class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
						{t('expenses.summary.returns')}
					</dt>
					<dd
						class="text-lg font-semibold tabular-nums"
						data-testid="summary-purchases-returns"
					>
						{formatMoney(summary.merchandise_purchases.returns_total)}
					</dd>
				</div>
				<div class="grid gap-1">
					<dt class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
						{t('expenses.summary.net')}
					</dt>
					<dd class="text-lg font-semibold tabular-nums" data-testid="summary-purchases-net">
						{formatMoney(summary.merchandise_purchases.net_total)}
					</dd>
				</div>
			</dl>
		</section>

		<section aria-labelledby="summary-payroll-heading" class="grid gap-3">
			<div class="flex flex-wrap items-baseline justify-between gap-2">
				<h3 id="summary-payroll-heading" class="text-sm font-semibold">
					{t('expenses.summary.payroll')}
				</h3>
				<div class="flex flex-wrap items-baseline gap-3">
					<span class="text-xs text-muted-foreground tabular-nums">
						{tp('expenses.summary.payrollSettlementCount', summary.payroll.settlement_count)}
					</span>
					<a
						href="/operations/payroll"
						class="text-xs font-medium text-primary underline-offset-2 hover:underline focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
						data-testid="summary-open-payroll"
					>
						{t('expenses.summary.openPayroll')}
					</a>
				</div>
			</div>
			<p class="text-xs text-muted-foreground">{t('expenses.summary.payrollNote')}</p>
			<dl
				class="grid gap-3 rounded-xl border border-border bg-card p-4 text-card-foreground shadow-xs sm:grid-cols-2 lg:grid-cols-3"
			>
				<div class="grid gap-1">
					<dt class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
						{t('payroll.tabs.settlements')}
					</dt>
					<dd
						class="text-lg font-semibold tabular-nums"
						data-testid="summary-payroll-settlement-count"
					>
						{formatNumber(summary.payroll.settlement_count)}
					</dd>
				</div>
				<div class="grid gap-1">
					<dt class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
						{t('expenses.summary.accrued')}
					</dt>
					<dd
						class="text-lg font-semibold tabular-nums"
						data-testid="summary-payroll-accrued"
					>
						{formatMoney(summary.payroll.accrued_total)}
					</dd>
				</div>
				<div class="grid gap-1">
					<dt class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
						{t('expenses.summary.paid')}
					</dt>
					<dd
						class="text-lg font-semibold tabular-nums"
						data-testid="summary-payroll-paid"
					>
						{formatMoney(summary.payroll.paid_total)}
					</dd>
				</div>
				<div class="grid gap-1">
					<dt class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
						{t('expenses.summary.pending')}
					</dt>
					<dd
						class="text-lg font-semibold tabular-nums"
						data-testid="summary-payroll-pending"
					>
						{formatMoney(summary.payroll.pending_total)}
					</dd>
				</div>
				<div class="grid gap-1">
					<dt class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
						{t('expenses.summary.overdue')}
					</dt>
					<dd
						class={cn(
							'text-lg font-semibold tabular-nums',
							summary.payroll.overdue_count > 0 && 'text-destructive'
						)}
						data-testid="summary-payroll-overdue"
					>
						{formatMoney(summary.payroll.overdue_total)}
					</dd>
					<span class="text-xs text-muted-foreground tabular-nums">
						{tp('expenses.summary.payrollOverdueCount', summary.payroll.overdue_count)}
					</span>
				</div>
				<div class="grid gap-1">
					<dt class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
						{t('expenses.summary.unallocatedAdvances')}
					</dt>
					<dd
						class="text-lg font-semibold tabular-nums"
						data-testid="summary-payroll-unallocated-advances"
					>
						{formatMoney(summary.payroll.unallocated_advances_total)}
					</dd>
				</div>
			</dl>
		</section>
	{/if}
</section>
