<script lang="ts">
	import { untrack } from 'svelte';
	import { goto, invalidateAll } from '$app/navigation';
	import type { OperationalPaymentKind, PaymentDirection, Wallet } from '$lib/api/client';
	import OperationalPaymentDrawer from '$lib/components/operational-payment-drawer.svelte';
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
		PAYMENT_DIRECTION_LABEL,
		labelKey
	} from '$lib/i18n/enums.ts';
	import {
		formatDateTime,
		formatDocNumber,
		formatMoney,
		t,
		tp
	} from '$lib/i18n/index.svelte.ts';
	import {
		OPERATIONAL_PAYMENT_KINDS,
		PAYMENT_DIRECTIONS,
		buildOperationalPaymentsQuery,
		counterpartyFromPayment,
		isPayrollPaymentRedacted,
		operationalPaymentKindLabelKey,
		payrollPaymentHref,
		resolvePaymentDocument
	} from '$lib/operational-payments';
	import { cn } from '$lib/utils';

	let { data } = $props();

	const role = $derived(data.user.role);

	let searchInput = $state(untrack(() => data.q));
	let selectedId = $state<string | null>(null);
	let searchTimer: ReturnType<typeof setTimeout> | null = null;

	// Sync local search input when URL changes via Back/Forward or Clear filters.
	$effect(() => {
		const urlQ = data.q;
		searchInput = urlQ;
	});

	const hasActiveFilters = $derived(
		Boolean(data.kind || data.direction || data.walletId || data.q.trim())
	);

	function navigate(
		overrides: Partial<{
			kind: string;
			direction: string;
			walletId: string;
			q: string;
			page: number;
		}>,
		replaceState = false
	) {
		const query = buildOperationalPaymentsQuery({
			kind: overrides.kind !== undefined ? overrides.kind : data.kind,
			direction: overrides.direction !== undefined ? overrides.direction : data.direction,
			walletId: overrides.walletId !== undefined ? overrides.walletId : data.walletId,
			q: overrides.q !== undefined ? overrides.q : data.q,
			page: overrides.page !== undefined ? overrides.page : 1
		});
		void goto(`/operations/payments${query}`, replaceState ? { replace: true, reset: false } : {});
	}

	function onSearchInput(value: string) {
		searchInput = value;
		if (searchTimer) clearTimeout(searchTimer);
		searchTimer = setTimeout(() => {
			searchTimer = null;
			navigate({ q: value, page: 1 }, true);
		}, 280);
	}

	function onSearchSubmit(event: SubmitEvent) {
		event.preventDefault();
		if (searchTimer) {
			clearTimeout(searchTimer);
			searchTimer = null;
		}
		navigate({ q: searchInput, page: 1 }, false);
	}

	function clearFilters() {
		if (searchTimer) {
			clearTimeout(searchTimer);
			searchTimer = null;
		}
		searchInput = '';
		void goto('/operations/payments');
	}

	function kindLabel(kind: OperationalPaymentKind, redacted = false): string {
		return t(operationalPaymentKindLabelKey(kind, redacted));
	}

	function directionLabel(direction: PaymentDirection): string {
		const key = labelKey(PAYMENT_DIRECTION_LABEL, direction);
		return key ? t(key) : direction;
	}

	function walletLabel(wallet: Wallet): string {
		return wallet.is_active ? wallet.name : t('payments.inactiveWallet', { name: wallet.name });
	}

	const selectedKindLabel = $derived(
		data.kind
			? kindLabel(data.kind, data.kind === 'employee_payment' && role !== 'owner')
			: t('operationalPayments.allKinds')
	);

	const selectedDirectionLabel = $derived(
		data.direction ? directionLabel(data.direction) : t('operationalPayments.allDirections')
	);

	const selectedWalletLabel = $derived.by(() => {
		if (!data.walletId) return t('operationalPayments.allWallets');
		const found = data.wallets.find((wallet) => wallet.id === data.walletId);
		return found ? walletLabel(found) : t('operationalPayments.allWallets');
	});

	const counter = $derived.by(() => {
		if (data.total === 0) return tp('operationalPayments.total', 0);
		const from = data.offset + 1;
		const to = data.offset + data.items.length;
		return tp('operationalPayments.range', data.total, { from, to });
	});
</script>

<div class="mb-4">
	<h1 class="text-xl font-semibold tracking-tight">{t('operationalPayments.title')}</h1>
	<p class="mt-1 text-sm text-muted-foreground">
		{t('operationalPayments.description')}
	</p>
</div>

<form
	class="mb-4 flex flex-wrap items-center gap-2.5"
	onsubmit={onSearchSubmit}
	aria-label={t('operationalPayments.searchLabel')}
>
	<div class="min-w-[220px] flex-1 sm:max-w-xs">
		<Input
			id="payments-search"
			type="search"
			value={searchInput}
			placeholder={t('operationalPayments.searchPlaceholder')}
			aria-label={t('operationalPayments.searchLabel')}
			oninput={(e) => onSearchInput(e.currentTarget.value)}
		/>
	</div>

	<Select.Root
		type="single"
		value={data.kind || 'all'}
		onValueChange={(value) => navigate({ kind: value === 'all' ? '' : value, page: 1 })}
	>
		<Select.Trigger
			id="payments-kind-filter"
			class="w-48"
			aria-label={t('operationalPayments.kindFilter')}
		>
			{selectedKindLabel}
		</Select.Trigger>
		<Select.Content>
			<Select.Item value="all" label={t('operationalPayments.allKinds')} />
			{#each OPERATIONAL_PAYMENT_KINDS as kind (kind)}
				<Select.Item
					value={kind}
					label={kindLabel(kind, kind === 'employee_payment' && role !== 'owner')}
				/>
			{/each}
		</Select.Content>
	</Select.Root>

	<Select.Root
		type="single"
		value={data.direction || 'all'}
		onValueChange={(value) => navigate({ direction: value === 'all' ? '' : value, page: 1 })}
	>
		<Select.Trigger
			id="payments-direction-filter"
			class="w-36"
			aria-label={t('operationalPayments.directionFilter')}
		>
			{selectedDirectionLabel}
		</Select.Trigger>
		<Select.Content>
			<Select.Item value="all" label={t('operationalPayments.allDirections')} />
			{#each PAYMENT_DIRECTIONS as dir (dir)}
				<Select.Item value={dir} label={directionLabel(dir)} />
			{/each}
		</Select.Content>
	</Select.Root>

	<Select.Root
		type="single"
		value={data.walletId || 'all'}
		onValueChange={(value) => navigate({ walletId: value === 'all' ? '' : value, page: 1 })}
	>
		<Select.Trigger
			id="payments-wallet-filter"
			class="w-48"
			aria-label={t('operationalPayments.walletFilter')}
		>
			{selectedWalletLabel}
		</Select.Trigger>
		<Select.Content>
			<Select.Item value="all" label={t('operationalPayments.allWallets')} />
			{#each data.wallets as wallet (wallet.id)}
				<Select.Item value={wallet.id} label={walletLabel(wallet)} />
			{/each}
		</Select.Content>
	</Select.Root>

	{#if hasActiveFilters}
		<Button type="button" variant="ghost" size="sm" onclick={clearFilters}>
			{t('operationalPayments.clearFilters')}
		</Button>
	{/if}
</form>

{#if data.total === 0}
	<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
		{hasActiveFilters ? t('operationalPayments.emptyFiltered') : t('operationalPayments.empty')}
	</div>
{:else if data.items.length === 0}
	<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
		<p>
			{t('operationalPayments.emptyPage', { page: data.page })}
			{t('operationalPayments.across', {
				total: tp('operationalPayments.total', data.total),
				pages: tp('operationalPayments.pages', data.lastPage)
			})}
		</p>
		<Button
			variant="outline"
			size="sm"
			class="mt-4"
			onclick={() => navigate({ page: data.lastPage })}
		>
			{t('operationalPayments.goToPage', { page: data.lastPage })}
		</Button>
	</div>
{:else}
	<div class="overflow-hidden rounded-lg border border-border">
		<Table>
			<TableHeader>
				<TableRow>
					<TableHead>{t('common.number')}</TableHead>
					<TableHead>{t('common.when')}</TableHead>
					<TableHead>{t('common.type')}</TableHead>
					<TableHead>{t('operationalPayments.directionFilter')}</TableHead>
					<TableHead>{t('operationalPayments.counterparty')}</TableHead>
					<TableHead>{t('operationalPayments.linkedDocument')}</TableHead>
					<TableHead>{t('operationalPayments.methodsAndReferences')}</TableHead>
					<TableHead class="text-right">{t('common.total')}</TableHead>
				</TableRow>
			</TableHeader>
			<TableBody>
				{#each data.items as payment (payment.id)}
					{@const docNumber = formatDocNumber('payment', payment.doc_number)}
					{@const when = formatDateTime(payment.created_at)}
					{@const isPayrollPayment = payment.kind === 'employee_payment'}
					{@const payrollRedacted = isPayrollPaymentRedacted(payment, role)}
					{@const linkedDoc = resolvePaymentDocument(payment, role)}
					{@const linkedDocNumber = linkedDoc
						? formatDocNumber(linkedDoc.kind, linkedDoc.docNumber)
						: null}
					{@const payrollHref = payrollPaymentHref(payment, role)}
					{@const party = counterpartyFromPayment(payment, role)}
					{@const isSelected = selectedId === payment.id}
					<TableRow
						class={cn('cursor-pointer', isSelected && 'bg-muted/55')}
						data-active={isSelected}
						onclick={() => (selectedId = payment.id)}
					>
						<TableCell class="whitespace-nowrap font-mono text-xs font-medium tabular-nums">
							<button
								type="button"
								class="text-left"
								aria-label={`${t('operationalPayments.openDetail')}: ${docNumber ?? when}`}
							>
								{docNumber ?? t('common.none')}
							</button>
						</TableCell>
						<TableCell class="whitespace-nowrap text-muted-foreground">{when}</TableCell>
						<TableCell>
							<div class="flex flex-wrap items-center gap-1.5">
								<Badge variant="outline" class="text-xs">
									{kindLabel(payment.kind, payrollRedacted)}
								</Badge>
								{#if payment.is_reversed}
									<Badge
										variant="destructive"
										class="text-xs"
										title={payment.reversal_reason ?? undefined}
									>
										{t('reversal.reversed')}
									</Badge>
								{/if}
							</div>
						</TableCell>
						<TableCell>
							<Badge
								variant="outline"
								class={cn(
									'text-xs',
									payment.direction === 'inflow'
										? 'border-primary/40 bg-primary/10 text-primary'
										: 'border-destructive/40 bg-destructive/10 text-destructive'
								)}
							>
								{directionLabel(payment.direction)}
							</Badge>
						</TableCell>
						<TableCell>
							{#if payrollRedacted}
								<span class="text-muted-foreground">
									{t('operationalPayments.redactedEmployee')}
								</span>
							{:else if party}
								{party.name}
							{:else if isPayrollPayment}
								<span class="text-muted-foreground">{t('common.none')}</span>
							{:else}
								<span class="text-muted-foreground">{t('operationalPayments.walkIn')}</span>
							{/if}
						</TableCell>
						<TableCell class="whitespace-nowrap">
							{#if linkedDocNumber}
								{#if isPayrollPayment && payrollHref}
									<a
										href={payrollHref}
										class="rounded-sm focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
										data-testid="payments-payroll-doc-link"
									>
										<Badge
											variant="secondary"
											class="font-mono text-xs tabular-nums hover:underline"
										>
											{linkedDocNumber}
										</Badge>
									</a>
								{:else}
									<Badge
										variant="secondary"
										class="font-mono text-xs tabular-nums"
									>
										{linkedDocNumber}
									</Badge>
								{/if}
							{:else if isPayrollPayment && !payrollRedacted && payrollHref}
								<a
									href={payrollHref}
									class="rounded-sm text-xs font-medium text-primary underline-offset-2 hover:underline focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
									data-testid="payments-payroll-advance-link"
								>
									{t('operationalPayments.payrollAdvance')}
								</a>
							{:else}
								<span class="text-muted-foreground">{t('common.none')}</span>
							{/if}
						</TableCell>
						<TableCell class="whitespace-normal">
							<div class="flex flex-wrap items-center gap-1.5 text-xs">
								{#if payment.payment_method_names.length > 0}
									<span>{payment.payment_method_names.join(', ')}</span>
								{:else}
									<span class="text-muted-foreground">{t('common.none')}</span>
								{/if}
								{#if payment.reference_numbers.length > 0}
									{#each payment.reference_numbers as reference, idx (idx)}
										<Badge variant="secondary" class="font-mono text-[11px] font-normal">
											{reference}
										</Badge>
									{/each}
								{/if}
							</div>
						</TableCell>
						<TableCell
							class={cn(
								'text-right font-medium whitespace-nowrap tabular-nums',
								payment.direction === 'outflow' && 'text-destructive'
							)}
						>
							{formatMoney(payment.total)}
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
					onclick={() => navigate({ page: data.page - 1 })}
				>
					{t('common.previous')}
				</Button>
				<span class="tabular-nums">
					{t('common.pageOf', { page: data.page, total: data.lastPage })}
				</span>
				<Button
					variant="outline"
					size="sm"
					disabled={data.page >= data.lastPage}
					onclick={() => navigate({ page: data.page + 1 })}
				>
					{t('common.next')}
				</Button>
			</div>
		{/if}
	</div>
{/if}

<OperationalPaymentDrawer
	paymentId={selectedId}
	role={role}
	onClose={() => (selectedId = null)}
	onReversed={() => invalidateAll()}
/>
