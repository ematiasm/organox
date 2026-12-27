<script lang="ts">
	import { untrack } from 'svelte';
	import { goto, invalidateAll } from '$app/navigation';
	import { page } from '$app/state';
	import type { PayrollProfileSummary, PayrollSettlementStatus } from '$lib/api/client';
	import PayrollAdvanceDialog from '$lib/components/payroll/payroll-advance-dialog.svelte';
	import PayrollEmployeeLedgerDrawer from '$lib/components/payroll/payroll-employee-ledger-drawer.svelte';
	import PayrollProfileDialog from '$lib/components/payroll/payroll-profile-dialog.svelte';
	import PayrollSettlementCreateDialog from '$lib/components/payroll/payroll-settlement-create-dialog.svelte';
	import PayrollSettlementDetailDrawer from '$lib/components/payroll/payroll-settlement-detail-drawer.svelte';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import {
		Card,
		CardContent,
		CardDescription,
		CardHeader,
		CardTitle
	} from '$lib/components/ui/card';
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
	import { formatIsoDate } from '$lib/dates';
	import { payFrequencyLabel } from '$lib/i18n/enums.ts';
	import { currentLocale, formatDocNumber, formatMoney, t, tp } from '$lib/i18n/index.svelte.ts';
	import {
		PAYROLL_SETTLEMENT_STATUSES,
		parsePayrollSettlementStatus,
		payrollSettlementStatusLabelKey,
		payrollSettlementStatusTone,
		popPayrollCursor,
		pushPayrollCursor,
		summarizePayrollBalances
	} from '$lib/payroll';
	import { cn } from '$lib/utils';
	import BookOpenIcon from '@lucide/svelte/icons/book-open';
	import HandCoinsIcon from '@lucide/svelte/icons/hand-coins';
	import PencilIcon from '@lucide/svelte/icons/pencil';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import UserPlusIcon from '@lucide/svelte/icons/user-plus';

	type SettlementFilters = {
		q: string;
		profile_id: string;
		status: PayrollSettlementStatus | null;
		overdue: boolean | null;
		date_from: string;
		date_to: string;
	};

	let { data } = $props();

	let createSettlementOpen = $state(false);
	let profileDialogOpen = $state(false);
	let profileDialogTarget = $state<PayrollProfileSummary | null>(null);
	let advanceOpen = $state(false);
	let advanceProfileId = $state<string | null>(null);

	// Settlement detail and employee ledger drawers. A `?settlement=<id>`
	// deep link opens the settlement drawer once and reconciles on URL changes.
	let selectedSettlementId = $state<string | null>(
		untrack(() => data.settlement_id ?? null)
	);
	let selectedLedgerProfileId = $state<string | null>(null);
	let lastSettlementParam: string | null = untrack(() => data.settlement_id ?? null);

	$effect(() => {
		const nextParam = data.settlement_id ?? null;
		if (nextParam === lastSettlementParam) return;
		lastSettlementParam = nextParam;
		selectedSettlementId = nextParam;
	});

	let cursorStack = $state<Array<string | null>>([]);
	let settlementSearchInput = $state(untrack(() => data.filters.q));
	let employeeSearchInput = $state(untrack(() => data.employeeFilters.q));
	let settlementSearchTimer: ReturnType<typeof setTimeout> | null = null;
	let employeeSearchTimer: ReturnType<typeof setTimeout> | null = null;

	$effect(() => {
		const urlQ = data.filters.q;
		settlementSearchInput = urlQ;
	});

	$effect(() => {
		const urlQ = data.employeeFilters.q;
		employeeSearchInput = urlQ;
	});

	// Derive the back-cursor stack from observed `before_id` transitions so
	// Previous/Next stay coherent across browser Back/Forward navigation.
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
			const popped = popPayrollCursor(stack);
			cursorStack = popped ? popped.stack : [];
		} else {
			cursorStack = pushPayrollCursor(stack, previousBeforeId);
		}
	});

	const pageNumber = $derived(cursorStack.length + 1);
	const hasActiveSettlementFilters = $derived(
		Boolean(
			data.filters.q.trim() ||
				data.filters.profile_id ||
				data.filters.status ||
				data.filters.overdue !== null ||
				data.filters.date_from ||
				data.filters.date_to
		)
	);
	const hasActiveEmployeeFilters = $derived(
		Boolean(data.employeeFilters.q.trim() || data.employeeFilters.active_only)
	);
	const linkedUserIds = $derived(data.allProfiles.map((profile) => profile.user_id));

	const selectedProfileLabel = $derived.by(() => {
		if (!data.filters.profile_id) return t('payroll.filters.allEmployees');
		const found = data.allProfiles.find((profile) => profile.id === data.filters.profile_id);
		return found ? `${found.display_name} · @${found.username}` : t('payroll.filters.allEmployees');
	});

	const selectedStatusLabel = $derived(
		data.filters.status
			? t(payrollSettlementStatusLabelKey(data.filters.status))
			: t('payroll.filters.allStatuses')
	);

	const overdueFilterValue = $derived(
		data.filters.overdue === null ? 'all' : data.filters.overdue ? 'true' : 'false'
	);

	const selectedOverdueLabel = $derived(
		data.filters.overdue === null
			? t('payroll.filters.allDue')
			: data.filters.overdue
				? t('payroll.filters.overdueOnly')
				: t('payroll.filters.notOverdue')
	);

	function currentSettlementFilters(): SettlementFilters {
		return {
			q: data.filters.q,
			profile_id: data.filters.profile_id,
			status: data.filters.status,
			overdue: data.filters.overdue,
			date_from: data.filters.date_from,
			date_to: data.filters.date_to
		};
	}

	function settlementListUrl(filters: SettlementFilters, beforeId?: string | null): string {
		const search = new URLSearchParams();
		const q = filters.q.trim();
		if (q) search.set('q', q);
		if (filters.profile_id) search.set('profile_id', filters.profile_id);
		if (filters.status) search.set('status', filters.status);
		if (filters.overdue !== null) search.set('overdue', String(filters.overdue));
		if (filters.date_from) search.set('date_from', filters.date_from);
		if (filters.date_to) search.set('date_to', filters.date_to);
		if (beforeId) search.set('before_id', beforeId);
		const query = search.toString();
		return `/operations/payroll${query ? `?${query}` : ''}`;
	}

	function employeeListUrl(q: string, activeOnly: boolean): string {
		const search = new URLSearchParams();
		search.set('tab', 'employees');
		const trimmed = q.trim();
		if (trimmed) search.set('q', trimmed);
		if (activeOnly) search.set('active_only', 'true');
		return `/operations/payroll?${search.toString()}`;
	}

	function navigateSettlementFilters(overrides: Partial<SettlementFilters>) {
		selectedSettlementId = null;
		void goto(settlementListUrl({ ...currentSettlementFilters(), ...overrides }));
	}

	function onSettlementSearchInput(value: string) {
		settlementSearchInput = value;
		if (settlementSearchTimer) clearTimeout(settlementSearchTimer);
		settlementSearchTimer = setTimeout(() => {
			settlementSearchTimer = null;
			navigateSettlementFilters({ q: value });
		}, 280);
	}

	function onSettlementSearchSubmit(event: SubmitEvent) {
		event.preventDefault();
		if (settlementSearchTimer) {
			clearTimeout(settlementSearchTimer);
			settlementSearchTimer = null;
		}
		navigateSettlementFilters({ q: settlementSearchInput });
	}

	function clearSettlementFilters() {
		if (settlementSearchTimer) {
			clearTimeout(settlementSearchTimer);
			settlementSearchTimer = null;
		}
		settlementSearchInput = '';
		selectedSettlementId = null;
		void goto('/operations/payroll');
	}

	function goNext() {
		if (!data.has_more || !data.next_before_id) return;
		selectedSettlementId = null;
		void goto(settlementListUrl(currentSettlementFilters(), data.next_before_id));
	}

	function goPrevious() {
		if (cursorStack.length === 0) return;
		selectedSettlementId = null;
		const target = cursorStack[cursorStack.length - 1] ?? null;
		void goto(settlementListUrl(currentSettlementFilters(), target));
	}

	function onEmployeeSearchInput(value: string) {
		employeeSearchInput = value;
		if (employeeSearchTimer) clearTimeout(employeeSearchTimer);
		employeeSearchTimer = setTimeout(() => {
			employeeSearchTimer = null;
			void goto(employeeListUrl(value, data.employeeFilters.active_only));
		}, 280);
	}

	function onEmployeeSearchSubmit(event: SubmitEvent) {
		event.preventDefault();
		if (employeeSearchTimer) {
			clearTimeout(employeeSearchTimer);
			employeeSearchTimer = null;
		}
		void goto(employeeListUrl(employeeSearchInput, data.employeeFilters.active_only));
	}

	function toggleActiveOnly(next: boolean) {
		if (employeeSearchTimer) {
			clearTimeout(employeeSearchTimer);
			employeeSearchTimer = null;
		}
		void goto(employeeListUrl(employeeSearchInput, next));
	}

	function clearEmployeeFilters() {
		if (employeeSearchTimer) {
			clearTimeout(employeeSearchTimer);
			employeeSearchTimer = null;
		}
		employeeSearchInput = '';
		void goto('/operations/payroll?tab=employees');
	}

	function handleTabChange(next: string) {
		selectedSettlementId = null;
		selectedLedgerProfileId = null;
		if (settlementSearchTimer) {
			clearTimeout(settlementSearchTimer);
			settlementSearchTimer = null;
		}
		if (employeeSearchTimer) {
			clearTimeout(employeeSearchTimer);
			employeeSearchTimer = null;
		}
		if (next === 'employees') {
			void goto('/operations/payroll?tab=employees');
		} else {
			void goto('/operations/payroll');
		}
	}

	function openNewProfile() {
		profileDialogTarget = null;
		profileDialogOpen = true;
	}

	function openEditProfile(profile: PayrollProfileSummary) {
		profileDialogTarget = profile;
		profileDialogOpen = true;
	}

	function openAdvance(profileId: string | null) {
		advanceProfileId = profileId;
		advanceOpen = true;
	}

	async function onSettlementCreated() {
		selectedSettlementId = null;
		if (data.before_id) {
			await goto(settlementListUrl(currentSettlementFilters()));
		} else {
			await invalidateAll();
		}
	}

	async function onDataChanged() {
		await invalidateAll();
	}

	function closeSettlementDrawer() {
		selectedSettlementId = null;
		if (!data.settlement_id) return;
		const url = new URL(page.url.href);
		url.searchParams.delete('settlement');
		void goto(`${url.pathname}${url.search}${url.hash}`, { replace: true, reset: false });
	}

	function openSettlementFromLedger(settlementId: string) {
		selectedSettlementId = settlementId;
	}
</script>

{#if !data.canManage}
	<div class="mb-4">
		<h1 class="text-xl font-semibold tracking-tight">{t('payroll.title')}</h1>
	</div>
	<Card class="mx-auto max-w-md">
		<CardHeader>
			<CardTitle>{t('payroll.title')}</CardTitle>
			<CardDescription>{t('payroll.description')}</CardDescription>
		</CardHeader>
		<CardContent>
			<p
				role="alert"
				class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
			>
				{t('payroll.ownerOnly')}
			</p>
		</CardContent>
	</Card>
{:else}
	<div class="mb-4 flex flex-wrap items-start justify-between gap-3">
		<div>
			<h1 class="text-xl font-semibold tracking-tight">{t('payroll.title')}</h1>
			<p class="mt-1 text-sm text-muted-foreground">{t('payroll.description')}</p>
		</div>
		<div class="flex flex-wrap items-center gap-2">
			<Button
				data-testid="new-payroll-settlement-btn"
				onclick={() => (createSettlementOpen = true)}
			>
				<PlusIcon />
				{t('payroll.create.action')}
			</Button>
			{#if data.tab === 'employees'}
				<Button
					variant="outline"
					data-testid="new-payroll-profile-btn"
					onclick={openNewProfile}
				>
					<UserPlusIcon />
					{t('payroll.profiles.new')}
				</Button>
				<Button
					data-testid="record-payroll-advance-btn"
					disabled={data.allProfiles.length === 0}
					onclick={() => openAdvance(null)}
				>
					<HandCoinsIcon />
					{t('payroll.payment.advanceAction')}
				</Button>
			{/if}
		</div>
	</div>

	<Tabs value={data.tab} onValueChange={handleTabChange}>
		<TabsList class="mb-4">
			<TabsTrigger value="settlements">{t('payroll.tabs.settlements')}</TabsTrigger>
			<TabsTrigger value="employees">{t('payroll.tabs.employees')}</TabsTrigger>
		</TabsList>

		<TabsContent value="settlements" class="grid gap-4">
			{#if data.loadErrors.settlements}
				<p
					role="alert"
					class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
				>
					{data.loadErrors.settlements}
				</p>
			{/if}
			{#if data.loadErrors.allProfiles}
				<p role="alert" class="text-xs text-destructive">{data.loadErrors.allProfiles}</p>
			{/if}

			<form
				class="flex flex-wrap items-end gap-2.5"
				onsubmit={onSettlementSearchSubmit}
				aria-label={t('payroll.filters.searchLabel')}
			>
				<div class="min-w-[220px] flex-1 sm:max-w-xs">
					<Input
						id="payroll-search"
						type="search"
						value={settlementSearchInput}
						placeholder={t('payroll.filters.searchPlaceholder')}
						aria-label={t('payroll.filters.searchLabel')}
						oninput={(event) => onSettlementSearchInput(event.currentTarget.value)}
					/>
				</div>

				<Select.Root
					type="single"
					value={data.filters.profile_id || 'all'}
					onValueChange={(value) =>
						navigateSettlementFilters({ profile_id: value === 'all' ? '' : value })}
				>
					<Select.Trigger
						id="payroll-profile-filter"
						class="w-56"
						aria-label={t('payroll.filters.employee')}
					>
						{selectedProfileLabel}
					</Select.Trigger>
					<Select.Content>
						<Select.Item value="all" label={t('payroll.filters.allEmployees')} />
						{#each data.allProfiles as profile (profile.id)}
							<Select.Item
								value={profile.id}
								label={`${profile.display_name} · @${profile.username}`}
							/>
						{/each}
					</Select.Content>
				</Select.Root>

				<Select.Root
					type="single"
					value={data.filters.status ?? 'all'}
					onValueChange={(value) =>
						navigateSettlementFilters({
							status: parsePayrollSettlementStatus(value) ?? null
						})}
				>
					<Select.Trigger
						id="payroll-status-filter"
						class="w-44"
						aria-label={t('payroll.filters.status')}
					>
						{selectedStatusLabel}
					</Select.Trigger>
					<Select.Content>
						<Select.Item value="all" label={t('payroll.filters.allStatuses')} />
						{#each PAYROLL_SETTLEMENT_STATUSES as status (status)}
							<Select.Item
								value={status}
								label={t(payrollSettlementStatusLabelKey(status))}
							/>
						{/each}
					</Select.Content>
				</Select.Root>

				<Select.Root
					type="single"
					value={overdueFilterValue}
					onValueChange={(value) =>
						navigateSettlementFilters({
							overdue: value === 'all' ? null : value === 'true'
						})}
				>
					<Select.Trigger
						id="payroll-overdue-filter"
						class="w-40"
						aria-label={t('payroll.filters.overdue')}
					>
						{selectedOverdueLabel}
					</Select.Trigger>
					<Select.Content>
						<Select.Item value="all" label={t('payroll.filters.allDue')} />
						<Select.Item value="true" label={t('payroll.filters.overdueOnly')} />
						<Select.Item value="false" label={t('payroll.filters.notOverdue')} />
					</Select.Content>
				</Select.Root>

				<div class="grid gap-1">
					<Label for="payroll-date-from" class="text-xs text-muted-foreground">
						{t('payroll.filters.dateFrom')}
					</Label>
					<Input
						id="payroll-date-from"
						type="date"
						class="w-40 tabular-nums"
						value={data.filters.date_from}
						onchange={(event) =>
							navigateSettlementFilters({ date_from: event.currentTarget.value })}
					/>
				</div>

				<div class="grid gap-1">
					<Label for="payroll-date-to" class="text-xs text-muted-foreground">
						{t('payroll.filters.dateTo')}
					</Label>
					<Input
						id="payroll-date-to"
						type="date"
						class="w-40 tabular-nums"
						value={data.filters.date_to}
						onchange={(event) =>
							navigateSettlementFilters({ date_to: event.currentTarget.value })}
					/>
				</div>

				{#if hasActiveSettlementFilters}
					<Button type="button" variant="ghost" size="sm" onclick={clearSettlementFilters}>
						{t('payroll.filters.clear')}
					</Button>
				{/if}
			</form>

			{#if data.items.length === 0}
				{#if !data.loadErrors.settlements}
					<div
						class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground"
					>
						{hasActiveSettlementFilters ? t('payroll.emptyFiltered') : t('payroll.empty')}
					</div>
				{/if}
			{:else}
				<div class="overflow-x-auto rounded-lg border border-border">
					<Table>
						<TableHeader>
							<TableRow>
								<TableHead>{t('payroll.table.document')}</TableHead>
								<TableHead>{t('payroll.table.employee')}</TableHead>
								<TableHead>{t('payroll.table.period')}</TableHead>
								<TableHead>{t('payroll.table.settlementDate')}</TableHead>
								<TableHead>{t('payroll.table.dueDate')}</TableHead>
								<TableHead class="text-right">{t('payroll.table.net')}</TableHead>
								<TableHead class="text-right">{t('payroll.table.paid')}</TableHead>
								<TableHead class="text-right">
									{t('payroll.table.outstanding')}
								</TableHead>
								<TableHead>{t('payroll.table.status')}</TableHead>
							</TableRow>
						</TableHeader>
						<TableBody>
							{#each data.items as item (item.id)}
								{@const docNumber =
									formatDocNumber('payroll_settlement', item.doc_number) ??
									t('common.none')}
								{@const isSelected = selectedSettlementId === item.id}
								<TableRow
									class={cn('cursor-pointer', isSelected && 'bg-muted/55')}
									data-active={isSelected}
									onclick={() => (selectedSettlementId = item.id)}
								>
									<TableCell
										class="whitespace-nowrap font-mono text-xs font-medium tabular-nums"
									>
										<button
											type="button"
											class="text-left"
											aria-label={`${t('payroll.openDetail')}: ${docNumber}`}
										>
											{docNumber}
										</button>
									</TableCell>
									<TableCell>
										<div class="text-sm">{item.display_name}</div>
										<div class="text-xs text-muted-foreground">
											@{item.username}
										</div>
									</TableCell>
									<TableCell class="whitespace-nowrap text-sm">
										{t('payroll.detail.periodRange', {
											start: formatIsoDate(item.period_start, currentLocale()),
											end: formatIsoDate(item.period_end, currentLocale())
										})}
									</TableCell>
									<TableCell class="whitespace-nowrap text-sm">
										{formatIsoDate(item.settlement_date, currentLocale())}
									</TableCell>
									<TableCell class="whitespace-nowrap text-sm">
										{#if item.due_date}
											<div class="flex flex-wrap items-center gap-1.5">
												<span>
													{formatIsoDate(item.due_date, currentLocale())}
												</span>
												{#if item.is_overdue}
													<Badge variant="destructive" class="text-[11px]">
														{t('common.overdue')}
													</Badge>
												{/if}
											</div>
										{:else}
											{t('common.none')}
										{/if}
									</TableCell>
									<TableCell class="text-right font-medium whitespace-nowrap tabular-nums">
										{formatMoney(item.net_total)}
									</TableCell>
									<TableCell class="text-right whitespace-nowrap tabular-nums">
										{formatMoney(item.paid_total)}
									</TableCell>
									<TableCell class="text-right whitespace-nowrap tabular-nums">
										{formatMoney(item.outstanding_total)}
									</TableCell>
									<TableCell>
										<Badge variant={payrollSettlementStatusTone(item.status)}>
											{t(payrollSettlementStatusLabelKey(item.status))}
										</Badge>
									</TableCell>
								</TableRow>
							{/each}
						</TableBody>
					</Table>
				</div>

				<div
					class="flex flex-wrap items-center justify-between gap-3 text-sm text-muted-foreground"
				>
					<span class="tabular-nums">
						{t('payroll.page', { page: pageNumber })} ·
						{tp('payroll.total', data.items.length)}
					</span>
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

		<TabsContent value="employees" class="grid gap-4">
			{#if data.loadErrors.profiles}
				<p
					role="alert"
					class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
				>
					{data.loadErrors.profiles}
				</p>
			{/if}
			{#if data.loadErrors.users}
				<p role="alert" class="text-xs text-destructive">{data.loadErrors.users}</p>
			{/if}

			<form
				class="flex flex-wrap items-end gap-3"
				onsubmit={onEmployeeSearchSubmit}
				aria-label={t('payroll.profiles.searchLabel')}
			>
				<div class="min-w-[220px] flex-1 sm:max-w-xs">
					<Input
						id="payroll-employee-search"
						type="search"
						value={employeeSearchInput}
						placeholder={t('payroll.profiles.searchPlaceholder')}
						aria-label={t('payroll.profiles.searchLabel')}
						oninput={(event) => onEmployeeSearchInput(event.currentTarget.value)}
					/>
				</div>
				<label class="inline-flex items-center gap-2 text-sm">
					<input
						type="checkbox"
						class="size-4 accent-primary"
						checked={data.employeeFilters.active_only}
						onchange={(event) => toggleActiveOnly(event.currentTarget.checked)}
					/>
					<span>{t('payroll.profiles.activeOnly')}</span>
				</label>
				{#if hasActiveEmployeeFilters}
					<Button type="button" variant="ghost" size="sm" onclick={clearEmployeeFilters}>
						{t('payroll.filters.clear')}
					</Button>
				{/if}
			</form>

			{#if data.profiles.length === 0}
				{#if !data.loadErrors.profiles}
					<div
						class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground"
					>
						{hasActiveEmployeeFilters
							? t('payroll.profiles.emptyFiltered')
							: t('payroll.profiles.empty')}
					</div>
				{/if}
			{:else}
				<div class="overflow-x-auto rounded-lg border border-border">
					<Table>
						<TableHeader>
							<TableRow>
								<TableHead>{t('payroll.profiles.table.employee')}</TableHead>
								<TableHead>{t('payroll.profiles.table.user')}</TableHead>
								<TableHead>{t('payroll.profiles.table.frequency')}</TableHead>
								<TableHead class="text-right">
									{t('payroll.profiles.table.baseSalary')}
								</TableHead>
								<TableHead>{t('payroll.profiles.table.hireDate')}</TableHead>
								<TableHead>{t('payroll.profiles.table.status')}</TableHead>
								<TableHead class="text-right">
									{t('payroll.profiles.table.payable')}
								</TableHead>
								<TableHead class="text-right">
									{t('payroll.profiles.table.advance')}
								</TableHead>
								<TableHead class="text-right">
									{t('payroll.profiles.table.net')}
								</TableHead>
								<TableHead class="text-right">
									{t('payroll.profiles.table.actions')}
								</TableHead>
							</TableRow>
						</TableHeader>
						<TableBody>
							{#each data.profiles as profile (profile.id)}
								{@const balances = summarizePayrollBalances(profile)}
								{@const isSelected = selectedLedgerProfileId === profile.id}
								<TableRow class={cn(isSelected && 'bg-muted/55')}>
									<TableCell class="font-medium">{profile.display_name}</TableCell>
									<TableCell class="font-mono text-xs text-muted-foreground">
										@{profile.username}
									</TableCell>
									<TableCell>
										{t(payFrequencyLabel(profile.pay_frequency))}
									</TableCell>
									<TableCell class="text-right whitespace-nowrap tabular-nums">
										{formatMoney(profile.base_salary)}
									</TableCell>
									<TableCell class="whitespace-nowrap text-sm">
										{profile.hire_date
											? formatIsoDate(profile.hire_date, currentLocale())
											: t('common.none')}
									</TableCell>
									<TableCell>
										<Badge variant={profile.is_active ? 'secondary' : 'outline'}>
											{profile.is_active
												? t('users.active')
												: t('users.inactive')}
										</Badge>
									</TableCell>
									<TableCell class="text-right whitespace-nowrap tabular-nums">
										{formatMoney(profile.payable_balance)}
									</TableCell>
									<TableCell class="text-right whitespace-nowrap tabular-nums">
										{formatMoney(profile.advance_credit)}
									</TableCell>
									<TableCell class="text-right whitespace-nowrap tabular-nums">
										<span>{formatMoney(profile.net_balance)}</span>
										{#if balances}
											<span class="block text-xs text-muted-foreground">
												{balances.direction === 'payable'
													? t('payroll.balances.payableDirection')
													: balances.direction === 'advance'
														? t('payroll.balances.advanceDirection')
														: t('payroll.balances.settledDirection')}
											</span>
										{/if}
									</TableCell>
									<TableCell class="text-right">
										<div class="inline-flex flex-wrap items-center justify-end gap-1.5">
											<Button
												variant="outline"
												size="sm"
												onclick={() => openEditProfile(profile)}
											>
												<PencilIcon />
												{t('payroll.profiles.edit')}
											</Button>
											<Button
												variant="outline"
												size="sm"
												onclick={() => openAdvance(profile.id)}
											>
												<HandCoinsIcon />
												{t('payroll.profiles.recordPayment')}
											</Button>
											<Button
												variant="outline"
												size="sm"
												aria-pressed={isSelected}
												onclick={() =>
													(selectedLedgerProfileId = profile.id)}
											>
												<BookOpenIcon />
												{t('payroll.profiles.openLedger')}
											</Button>
										</div>
									</TableCell>
								</TableRow>
							{/each}
						</TableBody>
					</Table>
				</div>

				<div class="text-sm text-muted-foreground">
					{tp('payroll.profiles.total', data.profiles.length)}
				</div>
			{/if}
		</TabsContent>
	</Tabs>

	<PayrollSettlementCreateDialog
		open={createSettlementOpen}
		profiles={data.allProfiles}
		profilesError={data.loadErrors.allProfiles}
		paymentMethods={data.paymentMethods}
		paymentMethodsError={data.loadErrors.paymentMethods}
		onClose={() => (createSettlementOpen = false)}
		onCreated={onSettlementCreated}
	/>

	<PayrollProfileDialog
		open={profileDialogOpen}
		profile={profileDialogTarget}
		users={data.users}
		linkedUserIds={linkedUserIds}
		usersError={data.loadErrors.users}
		onClose={() => (profileDialogOpen = false)}
		onSaved={onDataChanged}
	/>

	<PayrollAdvanceDialog
		open={advanceOpen}
		profiles={data.allProfiles}
		initialProfileId={advanceProfileId}
		profilesError={data.loadErrors.allProfiles}
		paymentMethods={data.paymentMethods}
		paymentMethodsError={data.loadErrors.paymentMethods}
		onClose={() => (advanceOpen = false)}
		onRecorded={onDataChanged}
	/>

	<PayrollEmployeeLedgerDrawer
		profileId={selectedLedgerProfileId}
		profiles={data.allProfiles}
		profilesError={data.loadErrors.allProfiles}
		paymentMethods={data.paymentMethods}
		paymentMethodsError={data.loadErrors.paymentMethods}
		onClose={() => (selectedLedgerProfileId = null)}
		onMutated={onDataChanged}
		onOpenSettlement={openSettlementFromLedger}
	/>

	<PayrollSettlementDetailDrawer
		settlementId={selectedSettlementId}
		profiles={data.allProfiles}
		paymentMethods={data.paymentMethods}
		paymentMethodsError={data.loadErrors.paymentMethods}
		onClose={closeSettlementDrawer}
		onMutated={onDataChanged}
	/>
{/if}
