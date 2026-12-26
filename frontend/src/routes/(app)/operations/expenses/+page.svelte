<script lang="ts">
	import { untrack } from 'svelte';
	import { goto, invalidateAll } from '$app/navigation';
	import type { ExpenseStatus } from '$lib/api/client';
	import ExpenseCategoriesTab from '$lib/components/expenses/expense-categories-tab.svelte';
	import ExpenseCreateDialog from '$lib/components/expenses/expense-create-dialog.svelte';
	import ExpenseDetailDrawer from '$lib/components/expenses/expense-detail-drawer.svelte';
	import ExpenseSummaryTab from '$lib/components/expenses/expense-summary-tab.svelte';
	import { Badge, type BadgeVariant } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { Card, CardContent } from '$lib/components/ui/card';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Select from '$lib/components/ui/select';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { Tabs, TabsContent, TabsList, TabsTrigger } from '$lib/components/ui/tabs';
	import { formatIsoDate, todayInTimezone } from '$lib/dates';
	import {
		EXPENSE_STATUSES,
		buildExpenseListQuery,
		parseExpenseStatus,
		popExpenseCursor,
		pushExpenseCursor,
		summarizeVisibleExpenses
	} from '$lib/expenses';
	import { EXPENSE_STATUS_LABEL, labelKey } from '$lib/i18n/enums.ts';
	import { currentLocale, formatDocNumber, formatMoney, t, tp } from '$lib/i18n/index.svelte.ts';
	import { currentTimezone } from '$lib/settings.svelte.ts';
	import { cn } from '$lib/utils';
	import PlusIcon from '@lucide/svelte/icons/plus';

	type Filters = {
		q: string;
		category_id: string;
		supplier_id: string;
		status: ExpenseStatus | null;
		overdue: boolean | null;
		date_from: string;
		date_to: string;
	};

	let { data } = $props();

	let createOpen = $state(false);
	let selectedExpenseId = $state<string | null>(null);
	let cursorStack = $state<Array<string | null>>([]);
	let searchInput = $state(untrack(() => data.filters.q));
	let searchTimer: ReturnType<typeof setTimeout> | null = null;

	$effect(() => {
		const urlQ = data.filters.q;
		searchInput = urlQ;
	});

	// Derive the back-cursor stack from observed `before_id` transitions so
	// Previous/Next stay coherent even when the browser Back/Forward buttons
	// move between keyset pages.
	let lastBeforeId: string | null = untrack(() => data.before_id);
	$effect(() => {
		const nextBeforeId = data.before_id;
		if (nextBeforeId === lastBeforeId) return;
		const previousBeforeId = lastBeforeId;
		lastBeforeId = nextBeforeId;
		if (nextBeforeId === null) {
			cursorStack = [];
			return;
		}
		const stack = untrack(() => cursorStack);
		const top = stack.length > 0 ? stack[stack.length - 1] : null;
		if (stack.length > 0 && nextBeforeId === top) {
			const popped = popExpenseCursor(stack);
			cursorStack = popped ? popped.stack : [];
		} else {
			cursorStack = pushExpenseCursor(stack, previousBeforeId);
		}
	});

	const todayIso = $derived(todayInTimezone(currentTimezone()));
	const totals = $derived(summarizeVisibleExpenses(data.items, todayIso));
	const hasActiveFilters = $derived(
		Boolean(
			data.filters.q.trim() ||
				data.filters.category_id ||
				data.filters.supplier_id ||
				data.filters.status ||
				data.filters.overdue !== null ||
				data.filters.date_from ||
				data.filters.date_to
		)
	);

	function currentFilters(): Filters {
		return {
			q: data.filters.q,
			category_id: data.filters.category_id,
			supplier_id: data.filters.supplier_id,
			status: data.filters.status,
			overdue: data.filters.overdue,
			date_from: data.filters.date_from,
			date_to: data.filters.date_to
		};
	}

	function expenseListUrl(filters: Filters, beforeId?: string | null): string {
		const query = buildExpenseListQuery({
			q: filters.q,
			category_id: filters.category_id,
			supplier_id: filters.supplier_id,
			status: filters.status,
			overdue: filters.overdue,
			date_from: filters.date_from,
			date_to: filters.date_to,
			before_id: beforeId ?? undefined
		});
		return `/operations/expenses${query}`;
	}

	function navigateFilters(overrides: Partial<Filters>) {
		selectedExpenseId = null;
		void goto(expenseListUrl({ ...currentFilters(), ...overrides }));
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
		if (searchTimer) {
			clearTimeout(searchTimer);
			searchTimer = null;
		}
		navigateFilters({ q: searchInput });
	}

	function clearFilters() {
		if (searchTimer) {
			clearTimeout(searchTimer);
			searchTimer = null;
		}
		searchInput = '';
		selectedExpenseId = null;
		void goto('/operations/expenses');
	}

	function goNext() {
		if (!data.has_more || !data.next_before_id) return;
		selectedExpenseId = null;
		void goto(expenseListUrl(currentFilters(), data.next_before_id));
	}

	function goPrevious() {
		if (cursorStack.length === 0) return;
		selectedExpenseId = null;
		const target = cursorStack[cursorStack.length - 1] ?? null;
		void goto(expenseListUrl(currentFilters(), target));
	}

	function handleTabChange(next: string) {
		selectedExpenseId = null;
		if (next === 'categories' && data.isOwner) {
			void goto('/operations/expenses?tab=categories');
		} else if (next === 'summary' && data.isOwner) {
			void goto('/operations/expenses?tab=summary');
		} else if (next === 'expenses') {
			void goto('/operations/expenses');
		}
	}

	async function onExpenseCreated() {
		selectedExpenseId = null;
		if (data.before_id) {
			await goto(expenseListUrl(currentFilters()));
		} else {
			await invalidateAll();
		}
	}

	async function onCategoriesChanged() {
		await invalidateAll();
	}

	function statusLabel(status: ExpenseStatus): string {
		const key = labelKey(EXPENSE_STATUS_LABEL, status);
		return key ? t(key) : status;
	}

	function statusVariant(status: ExpenseStatus): BadgeVariant {
		if (status === 'paid') return 'secondary';
		if (status === 'voided') return 'destructive';
		if (status === 'partial') return 'default';
		return 'outline';
	}

	const selectedCategoryLabel = $derived.by(() => {
		if (!data.filters.category_id) return t('expenses.filters.allCategories');
		const found =
			data.categories.find((category) => category.id === data.filters.category_id) ??
			data.allCategories.find((category) => category.id === data.filters.category_id);
		return found ? found.name : t('expenses.filters.allCategories');
	});

	const selectedStatusLabel = $derived(
		data.filters.status
			? statusLabel(data.filters.status)
			: t('expenses.filters.allStatuses')
	);

	const overdueFilterValue = $derived(
		data.filters.overdue === null ? 'all' : data.filters.overdue ? 'true' : 'false'
	);

	const selectedOverdueLabel = $derived(
		data.filters.overdue === null
			? t('expenses.filters.allDue')
			: data.filters.overdue
				? t('expenses.filters.overdueOnly')
				: t('expenses.filters.notOverdue')
	);

	const pageNumber = $derived(cursorStack.length + 1);
</script>

<div class="mb-4 flex flex-wrap items-start justify-between gap-3">
	<div>
		<h1 class="text-xl font-semibold tracking-tight">{t('expenses.title')}</h1>
		<p class="mt-1 text-sm text-muted-foreground">{t('expenses.description')}</p>
	</div>
	<Button data-testid="new-expense-btn" onclick={() => (createOpen = true)}>
		<PlusIcon />
		{t('expenses.create.action')}
	</Button>
</div>

<Tabs value={data.tab} onValueChange={handleTabChange}>
	<TabsList class="mb-4">
		<TabsTrigger value="expenses">{t('expenses.tabs.expenses')}</TabsTrigger>
		{#if data.isOwner}
			<TabsTrigger value="categories">{t('expenses.tabs.categories')}</TabsTrigger>
			<TabsTrigger value="summary">{t('expenses.tabs.summary')}</TabsTrigger>
		{/if}
	</TabsList>

	<TabsContent value="expenses" class="grid gap-4">
		<div class="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
			<Card size="sm">
				<CardContent class="gap-1">
					<span class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
						{t('expenses.kpi.accrued')}
					</span>
					<span class="text-lg font-semibold tabular-nums">{formatMoney(totals.accrued)}</span>
				</CardContent>
			</Card>
			<Card size="sm">
				<CardContent class="gap-1">
					<span class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
						{t('expenses.kpi.paid')}
					</span>
					<span class="text-lg font-semibold tabular-nums">{formatMoney(totals.paid)}</span>
				</CardContent>
			</Card>
			<Card size="sm">
				<CardContent class="gap-1">
					<span class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
						{t('expenses.kpi.pending')}
					</span>
					<span class="text-lg font-semibold tabular-nums">{formatMoney(totals.pending)}</span>
				</CardContent>
			</Card>
			<Card size="sm">
				<CardContent class="gap-1">
					<span class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
						{t('expenses.kpi.overdue')}
					</span>
					<span
						class={cn(
							'text-lg font-semibold tabular-nums',
							totals.overdueCount > 0 && 'text-destructive'
						)}
					>
						{formatMoney(totals.overdueTotal)}
					</span>
					<span class="text-xs text-muted-foreground tabular-nums">
						{tp('expenses.kpi.overdueExpenses', totals.overdueCount)}
					</span>
				</CardContent>
			</Card>
		</div>

		<form
			class="flex flex-wrap items-end gap-2.5"
			onsubmit={onSearchSubmit}
			aria-label={t('expenses.filters.searchLabel')}
		>
			<div class="min-w-[220px] flex-1 sm:max-w-xs">
				<Input
					id="expenses-search"
					type="search"
					value={searchInput}
					placeholder={t('expenses.filters.searchPlaceholder')}
					aria-label={t('expenses.filters.searchLabel')}
					oninput={(event) => onSearchInput(event.currentTarget.value)}
				/>
			</div>

			<Select.Root
				type="single"
				value={data.filters.category_id || 'all'}
				onValueChange={(value) =>
					navigateFilters({ category_id: value === 'all' ? '' : value })}
			>
				<Select.Trigger
					id="expenses-category-filter"
					class="w-48"
					aria-label={t('expenses.filters.category')}
				>
					{selectedCategoryLabel}
				</Select.Trigger>
				<Select.Content>
					<Select.Item value="all" label={t('expenses.filters.allCategories')} />
					{#each data.categories as category (category.id)}
						<Select.Item value={category.id} label={category.name} />
					{/each}
				</Select.Content>
			</Select.Root>

			<Select.Root
				type="single"
				value={data.filters.status ?? 'all'}
				onValueChange={(value) =>
					navigateFilters({ status: parseExpenseStatus(value) ?? null })}
			>
				<Select.Trigger
					id="expenses-status-filter"
					class="w-44"
					aria-label={t('expenses.filters.status')}
				>
					{selectedStatusLabel}
				</Select.Trigger>
				<Select.Content>
					<Select.Item value="all" label={t('expenses.filters.allStatuses')} />
					{#each EXPENSE_STATUSES as status (status)}
						<Select.Item value={status} label={statusLabel(status)} />
					{/each}
				</Select.Content>
			</Select.Root>

			<Select.Root
				type="single"
				value={overdueFilterValue}
				onValueChange={(value) =>
					navigateFilters({ overdue: value === 'all' ? null : value === 'true' })}
			>
				<Select.Trigger
					id="expenses-overdue-filter"
					class="w-40"
					aria-label={t('expenses.filters.overdue')}
				>
					{selectedOverdueLabel}
				</Select.Trigger>
				<Select.Content>
					<Select.Item value="all" label={t('expenses.filters.allDue')} />
					<Select.Item value="true" label={t('expenses.filters.overdueOnly')} />
					<Select.Item value="false" label={t('expenses.filters.notOverdue')} />
				</Select.Content>
			</Select.Root>

			<div class="grid gap-1">
				<Label for="expenses-date-from" class="text-xs text-muted-foreground">
					{t('expenses.filters.dateFrom')}
				</Label>
				<Input
					id="expenses-date-from"
					type="date"
					class="w-40 tabular-nums"
					value={data.filters.date_from}
					onchange={(event) => navigateFilters({ date_from: event.currentTarget.value })}
				/>
			</div>

			<div class="grid gap-1">
				<Label for="expenses-date-to" class="text-xs text-muted-foreground">
					{t('expenses.filters.dateTo')}
				</Label>
				<Input
					id="expenses-date-to"
					type="date"
					class="w-40 tabular-nums"
					value={data.filters.date_to}
					onchange={(event) => navigateFilters({ date_to: event.currentTarget.value })}
				/>
			</div>

			{#if hasActiveFilters}
				<Button type="button" variant="ghost" size="sm" onclick={clearFilters}>
					{t('expenses.filters.clear')}
				</Button>
			{/if}
		</form>

		{#if data.loadErrors.expenses}
			<p
				role="alert"
				class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
			>
				{data.loadErrors.expenses}
			</p>
		{/if}

		{#if data.items.length === 0}
			{#if !data.loadErrors.expenses}
				<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
					{hasActiveFilters ? t('expenses.emptyFiltered') : t('expenses.empty')}
				</div>
			{/if}
		{:else}
			<div class="overflow-hidden rounded-lg border border-border">
				<Table>
					<TableHeader>
						<TableRow>
							<TableHead>{t('expenses.table.document')}</TableHead>
							<TableHead>{t('expenses.table.expenseDate')}</TableHead>
							<TableHead>{t('expenses.table.category')}</TableHead>
							<TableHead>{t('expenses.table.payee')}</TableHead>
							<TableHead>{t('expenses.table.description')}</TableHead>
							<TableHead class="text-right">{t('expenses.table.total')}</TableHead>
							<TableHead class="text-right">{t('expenses.table.paid')}</TableHead>
							<TableHead class="text-right">{t('expenses.table.outstanding')}</TableHead>
							<TableHead>{t('expenses.table.status')}</TableHead>
						</TableRow>
					</TableHeader>
					<TableBody>
						{#each data.items as item (item.id)}
							{@const docNumber = formatDocNumber('expense', item.doc_number) ?? t('common.none')}
							{@const isSelected = selectedExpenseId === item.id}
							<TableRow
								class={cn('cursor-pointer', isSelected && 'bg-muted/55')}
								data-active={isSelected}
								onclick={() => (selectedExpenseId = item.id)}
							>
								<TableCell
									class="whitespace-nowrap font-mono text-xs font-medium tabular-nums"
								>
									<button
										type="button"
										class="text-left"
										aria-label={`${t('expenses.openDetail')}: ${docNumber}`}
									>
										{docNumber}
									</button>
								</TableCell>
								<TableCell class="whitespace-nowrap">
									<div class="text-sm">{formatIsoDate(item.expense_date, currentLocale())}</div>
									{#if item.due_date}
										<div
											class="mt-0.5 flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground"
										>
											<span>
												{t('common.dueDate')}
												{formatIsoDate(item.due_date, currentLocale())}
											</span>
											{#if item.is_overdue}
												<Badge variant="destructive" class="text-[11px]">
													{t('common.overdue')}
												</Badge>
											{/if}
										</div>
									{/if}
								</TableCell>
								<TableCell>{item.category_name}</TableCell>
								<TableCell>
									<div class="flex flex-wrap items-center gap-1.5">
										<span>{item.payee_name}</span>
										{#if item.supplier_name}
											<Badge
												variant="outline"
												class="text-[11px]"
												title={t('expenses.table.supplier')}
											>
												{item.supplier_name}
											</Badge>
										{/if}
									</div>
								</TableCell>
								<TableCell class="max-w-xs whitespace-normal">
									<span class="line-clamp-2" title={item.description}>{item.description}</span>
								</TableCell>
								<TableCell class="text-right font-medium whitespace-nowrap tabular-nums">
									{formatMoney(item.total)}
								</TableCell>
								<TableCell class="text-right whitespace-nowrap tabular-nums">
									{formatMoney(item.paid_total)}
								</TableCell>
								<TableCell class="text-right whitespace-nowrap tabular-nums">
									{formatMoney(item.outstanding_total)}
								</TableCell>
								<TableCell>
									<Badge variant={statusVariant(item.status)}>{statusLabel(item.status)}</Badge>
								</TableCell>
							</TableRow>
						{/each}
					</TableBody>
				</Table>
			</div>

			<div class="flex flex-wrap items-center justify-between gap-3 text-sm text-muted-foreground">
				<span class="tabular-nums">{t('expenses.page', { page: pageNumber })}</span>
				<div class="flex items-center gap-2">
					<Button
						variant="outline"
						size="sm"
						disabled={cursorStack.length === 0}
						onclick={goPrevious}
					>
						{t('common.previous')}
					</Button>
					<Button
						variant="outline"
						size="sm"
						disabled={!data.has_more || !data.next_before_id}
						onclick={goNext}
					>
						{t('common.next')}
					</Button>
				</div>
			</div>
		{/if}
	</TabsContent>

	{#if data.isOwner}
		<TabsContent value="categories">
			<ExpenseCategoriesTab
				categories={data.allCategories}
				loadError={data.loadErrors.allCategories}
				onChanged={onCategoriesChanged}
			/>
		</TabsContent>
		<TabsContent value="summary">
			<ExpenseSummaryTab />
		</TabsContent>
	{/if}
</Tabs>

<ExpenseCreateDialog
	open={createOpen}
	categories={data.categories}
	categoriesError={data.loadErrors.categories}
	paymentMethods={data.paymentMethods}
	paymentMethodsError={data.loadErrors.paymentMethods}
	onClose={() => (createOpen = false)}
	onCreated={onExpenseCreated}
/>

<ExpenseDetailDrawer
	expenseId={selectedExpenseId}
	isOwner={data.isOwner}
	paymentMethods={data.paymentMethods}
	paymentMethodsError={data.loadErrors.paymentMethods}
	onClose={() => (selectedExpenseId = null)}
	onMutated={() => invalidateAll()}
/>
