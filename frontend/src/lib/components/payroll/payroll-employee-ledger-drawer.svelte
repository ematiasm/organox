<script lang="ts">
	import {
		api,
		ApiError,
		type PaymentMethod,
		type PayrollLedgerEntry,
		type PayrollProfile,
		type PayrollProfileLedger,
		type PayrollProfileSummary
	} from '$lib/api/client';
	import { describeError } from '$lib/api/errors';
	import PayrollAdvanceDialog from '$lib/components/payroll/payroll-advance-dialog.svelte';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { Sheet, SheetContent, SheetHeader, SheetTitle } from '$lib/components/ui/sheet';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import {
		activeLabelKey,
		payFrequencyLabel,
		payrollLedgerEntryKindLabel
	} from '$lib/i18n/enums.ts';
	import {
		formatDateTime,
		formatDocNumber,
		formatMoney,
		t
	} from '$lib/i18n/index.svelte.ts';
	import { summarizePayrollBalances } from '$lib/payroll';
	import { cn } from '$lib/utils';
	import HandCoinsIcon from '@lucide/svelte/icons/hand-coins';

	type Props = {
		profileId: string | null;
		profiles: PayrollProfileSummary[];
		profilesError?: string | null;
		paymentMethods: PaymentMethod[];
		paymentMethodsError?: string | null;
		onClose: () => void;
		onMutated: () => Promise<void> | void;
		onOpenSettlement: (settlementId: string) => void;
	};

	let {
		profileId,
		profiles,
		profilesError = null,
		paymentMethods,
		paymentMethodsError = null,
		onClose,
		onMutated,
		onOpenSettlement
	}: Props = $props();

	const LEDGER_PAGE_SIZE = 50;

	let loading = $state(false);
	let loadError = $state<string | null>(null);
	let profile = $state<PayrollProfile | null>(null);
	let ledger = $state<PayrollProfileLedger | null>(null);
	let entries = $state<PayrollLedgerEntry[]>([]);
	let nextBeforeId = $state<string | null>(null);
	let loadingMore = $state(false);
	let loadMoreError = $state<string | null>(null);
	let advanceOpen = $state(false);
	let loadSeq = 0;

	const fallbackProfile = $derived(
		profileId ? (profiles.find((entry) => entry.id === profileId) ?? null) : null
	);
	const currentProfile = $derived(profile ?? fallbackProfile);
	const balanceSummary = $derived(ledger ? summarizePayrollBalances(ledger) : null);
	const netDirectionLabel = $derived.by(() => {
		if (!balanceSummary) return '';
		if (balanceSummary.direction === 'payable') return t('payroll.balances.payableDirection');
		if (balanceSummary.direction === 'advance') return t('payroll.balances.advanceDirection');
		return t('payroll.balances.settledDirection');
	});

	function failureMessage(error: unknown, fallback: string): string {
		return error instanceof ApiError ? describeError(error) : fallback;
	}

	async function notifyMutated() {
		try {
			await onMutated();
		} catch {
			// The mutation succeeded; a list refresh failure is non-fatal.
		}
	}

	async function loadProfileAndLedger(id: string) {
		const seq = ++loadSeq;
		loading = true;
		loadError = null;
		loadMoreError = null;
		try {
			const [loadedProfile, loadedLedger] = await Promise.all([
				api.getPayrollProfile(id),
				api.getPayrollProfileLedger(id, { limit: LEDGER_PAGE_SIZE })
			]);
			if (seq !== loadSeq) return;
			profile = loadedProfile;
			ledger = loadedLedger;
			entries = loadedLedger.entries;
			nextBeforeId = loadedLedger.next_before_id ?? null;
		} catch (error) {
			if (seq !== loadSeq) return;
			loadError = failureMessage(error, t('payroll.ledger.loadFailed'));
		} finally {
			if (seq === loadSeq) loading = false;
		}
	}

	$effect(() => {
		const id = profileId;
		if (!id) {
			++loadSeq;
			loading = false;
			loadError = null;
			loadingMore = false;
			loadMoreError = null;
			profile = null;
			ledger = null;
			entries = [];
			nextBeforeId = null;
			advanceOpen = false;
			return;
		}
		profile = null;
		ledger = null;
		entries = [];
		nextBeforeId = null;
		loadingMore = false;
		loadMoreError = null;
		advanceOpen = false;
		void loadProfileAndLedger(id);
	});

	async function loadMore() {
		if (!profileId || loadingMore || !nextBeforeId) return;
		const seq = loadSeq;
		loadingMore = true;
		loadMoreError = null;
		try {
			const page = await api.getPayrollProfileLedger(profileId, {
				limit: LEDGER_PAGE_SIZE,
				before_id: nextBeforeId
			});
			if (seq !== loadSeq) return;
			const seen = new Set(entries.map((entry) => entry.journal_line_id));
			entries = [
				...entries,
				...page.entries.filter((entry) => !seen.has(entry.journal_line_id))
			];
			ledger = page;
			nextBeforeId = page.next_before_id ?? null;
		} catch (error) {
			if (seq === loadSeq) {
				loadMoreError = failureMessage(error, t('payroll.ledger.loadFailed'));
			}
		} finally {
			if (seq === loadSeq) loadingMore = false;
		}
	}

	async function handleAdvanceRecorded() {
		const id = profileId;
		if (!id) return;
		await loadProfileAndLedger(id);
		await notifyMutated();
	}

	function entryKindLabel(entry: PayrollLedgerEntry): string {
		const key = payrollLedgerEntryKindLabel(entry.line_kind);
		return key ? t(key) : entry.line_kind;
	}

	function openSettlement(settlementId: string | null | undefined) {
		if (!settlementId) return;
		onOpenSettlement(settlementId);
	}
</script>

{#snippet metaPair(label: string, value: string, mono = false)}
	<div class="grid min-w-0 gap-0.5">
		<dt class="text-[0.68rem] leading-[1.35] tracking-[0.05em] text-muted-foreground uppercase">
			{label}
		</dt>
		<dd
			class={cn(
				'text-[0.8125rem] leading-[1.35] font-medium tabular-nums [overflow-wrap:anywhere]',
				mono && 'font-mono'
			)}
		>
			{value}
		</dd>
	</div>
{/snippet}

{#snippet kpiCard(label: string, value: string, testid: string, hint = '')}
	<div class="rounded-md border border-border bg-muted/25 px-3 py-2" data-testid={testid}>
		<div class="text-[0.68rem] tracking-[0.05em] text-muted-foreground uppercase">
			{label}
		</div>
		<div class="text-sm font-semibold tabular-nums">{value}</div>
		{#if hint}
			<div class="text-xs text-muted-foreground">{hint}</div>
		{/if}
	</div>
{/snippet}

<Sheet open={profileId !== null} onOpenChange={(open) => !open && onClose()}>
	<SheetContent
		side="right"
		class="gap-0 overflow-hidden p-0 sm:max-w-[780px]"
		data-slot="payroll-employee-ledger-drawer"
	>
		{#if loading && !ledger}
			<SheetHeader class="border-b border-border px-5 py-4 pr-12">
				<SheetTitle class="text-base font-semibold">{t('payroll.ledger.title')}</SheetTitle>
			</SheetHeader>
			<div class="flex-1 px-5 py-10 text-center text-sm text-muted-foreground">
				{t('payroll.ledger.loading')}
			</div>
		{:else if loadError && !ledger}
			<SheetHeader class="border-b border-border px-5 py-4 pr-12">
				<SheetTitle class="text-base font-semibold">{t('payroll.ledger.title')}</SheetTitle>
			</SheetHeader>
			<div class="flex-1 px-5 py-6">
				<p class="text-sm text-destructive" role="alert">{loadError}</p>
			</div>
		{:else if ledger && currentProfile}
			<SheetHeader class="border-b border-border px-5 py-4 pr-12">
				<div class="flex flex-wrap items-center gap-2">
					<SheetTitle class="text-base font-semibold">{t('payroll.ledger.title')}</SheetTitle>
					<Badge
						variant={currentProfile.is_active ? 'secondary' : 'outline'}
						data-testid="payroll-ledger-profile-status"
					>
						{t(activeLabelKey(currentProfile.is_active))}
					</Badge>
				</div>
				<div class="mt-1.5 grid gap-0.5">
					<div class="text-sm font-medium">{currentProfile.display_name}</div>
					<div class="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-muted-foreground">
						<span class="font-mono">@{currentProfile.username}</span>
						{#if currentProfile.email}
							<span>{currentProfile.email}</span>
						{/if}
					</div>
				</div>
				<dl class="mt-2.5 grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-3">
					{@render metaPair(
						t('payroll.profiles.payFrequency'),
						t(payFrequencyLabel(currentProfile.pay_frequency))
					)}
					{@render metaPair(
						t('payroll.profiles.baseSalary'),
						formatMoney(currentProfile.base_salary)
					)}
				</dl>
			</SheetHeader>

			<div class="grid flex-1 content-start gap-5 overflow-y-auto px-5 py-4">
				<div class="flex flex-wrap items-center justify-end gap-2">
					<Button
						type="button"
						size="sm"
						onclick={() => (advanceOpen = true)}
						data-testid="payroll-ledger-record-advance"
					>
						<HandCoinsIcon />
						{t('payroll.payment.advanceAction')}
					</Button>
				</div>

				<div class="grid grid-cols-2 gap-2 sm:grid-cols-3">
					{@render kpiCard(
						t('payroll.balances.accrued'),
						formatMoney(ledger.accrued_total),
						'payroll-ledger-accrued'
					)}
					{@render kpiCard(
						t('payroll.balances.paid'),
						formatMoney(ledger.paid_total),
						'payroll-ledger-paid'
					)}
					{@render kpiCard(
						t('payroll.balances.allocated'),
						formatMoney(ledger.allocated_total),
						'payroll-ledger-allocated'
					)}
					{@render kpiCard(
						t('payroll.balances.payable'),
						formatMoney(ledger.payable_balance),
						'payroll-ledger-payable'
					)}
					{@render kpiCard(
						t('payroll.balances.advance'),
						formatMoney(ledger.advance_credit),
						'payroll-ledger-advance'
					)}
					{@render kpiCard(
						t('payroll.balances.net'),
						formatMoney(ledger.net_balance),
						'payroll-ledger-net',
						netDirectionLabel
					)}
				</div>

				<section aria-labelledby="payroll-ledger-entries-heading" class="grid gap-2">
					<div class="flex flex-wrap items-baseline justify-between gap-2">
						<h3 id="payroll-ledger-entries-heading" class="text-sm font-semibold">
							{t('payroll.ledger.entries')}
						</h3>
						<span class="text-xs text-muted-foreground tabular-nums">
							{entries.length}
						</span>
					</div>

					{#if entries.length === 0}
						<p class="text-sm text-muted-foreground">
							{t('payroll.ledger.entriesEmpty')}
						</p>
					{:else}
						<div class="overflow-x-auto rounded-lg border border-border">
							<Table>
								<TableHeader>
									<TableRow>
										<TableHead>{t('payroll.ledger.entryDate')}</TableHead>
										<TableHead>{t('payroll.ledger.entryKind')}</TableHead>
										<TableHead>{t('payroll.ledger.entryDocument')}</TableHead>
										<TableHead class="text-right">
											{t('payroll.ledger.entryDebit')}
										</TableHead>
										<TableHead class="text-right">
											{t('payroll.ledger.entryCredit')}
										</TableHead>
										<TableHead>{t('payroll.ledger.entryNote')}</TableHead>
									</TableRow>
								</TableHeader>
								<TableBody>
									{#each entries as entry (entry.journal_line_id)}
										{@const settlementDoc =
											entry.payroll_settlement_doc_number != null
												? formatDocNumber(
														'payroll_settlement',
														entry.payroll_settlement_doc_number
													)
												: null}
										{@const paymentDoc =
											entry.payment_doc_number != null
												? formatDocNumber(
														'payment',
														entry.payment_doc_number
													)
												: null}
										<TableRow data-testid="payroll-ledger-entry-row">
											<TableCell class="text-xs whitespace-nowrap">
												{formatDateTime(entry.created_at)}
											</TableCell>
											<TableCell>
												<div class="flex flex-wrap items-center gap-1.5">
													<Badge variant="outline" class="text-[11px]">
														{entryKindLabel(entry)}
													</Badge>
													{#if entry.is_reversed}
														<Badge
															variant="destructive"
															class="text-[11px]"
														>
															{t('payroll.ledger.reversed')}
														</Badge>
													{/if}
												</div>
											</TableCell>
											<TableCell>
												<div class="grid gap-0.5">
													{#if entry.payroll_settlement_id && settlementDoc}
														<button
															type="button"
															class="w-fit text-left font-mono text-xs font-medium tabular-nums underline-offset-2 hover:underline"
															onclick={() =>
																openSettlement(
																	entry.payroll_settlement_id
																)}
															aria-label={`${t('payroll.ledger.openSettlement')}: ${settlementDoc}`}
															data-testid="payroll-ledger-settlement-link"
														>
															{settlementDoc}
														</button>
													{/if}
													{#if paymentDoc}
														<span
															class="font-mono text-[11px] text-muted-foreground"
														>
															{t('payroll.ledger.entryPayment')}
															{paymentDoc}
														</span>
													{/if}
													{#if !settlementDoc && !paymentDoc}
														<span class="text-xs text-muted-foreground">
															{t('common.none')}
														</span>
													{/if}
												</div>
											</TableCell>
											<TableCell
												class="text-right text-xs whitespace-nowrap tabular-nums"
											>
												{formatMoney(entry.debit)}
											</TableCell>
											<TableCell
												class="text-right text-xs whitespace-nowrap tabular-nums"
											>
												{formatMoney(entry.credit)}
											</TableCell>
											<TableCell
												class="max-w-[220px] text-xs whitespace-normal [overflow-wrap:anywhere]"
											>
												{entry.note ?? t('common.none')}
											</TableCell>
										</TableRow>
									{/each}
								</TableBody>
							</Table>
						</div>
					{/if}

					{#if loadMoreError}
						<p class="text-xs text-destructive" role="alert">{loadMoreError}</p>
					{/if}

					{#if nextBeforeId}
						<div class="flex flex-wrap items-center justify-between gap-2">
							<p class="text-xs text-muted-foreground">
								{t('payroll.ledger.truncated')}
							</p>
							<Button
								type="button"
								variant="outline"
								size="sm"
								disabled={loadingMore}
								onclick={loadMore}
								data-testid="payroll-ledger-load-more"
							>
								{loadingMore
									? t('payroll.ledger.loadingMore')
									: t('payroll.ledger.loadMore')}
							</Button>
						</div>
					{/if}
				</section>
			</div>

			<footer class="flex justify-end border-t border-border px-5 py-3.5">
				<Button type="button" size="sm" onclick={onClose}>
					{t('payroll.ledger.close')}
				</Button>
			</footer>
		{/if}
	</SheetContent>
</Sheet>

<PayrollAdvanceDialog
	open={advanceOpen}
	profiles={profiles}
	initialProfileId={profileId}
	profilesError={profilesError}
	paymentMethods={paymentMethods}
	paymentMethodsError={paymentMethodsError}
	onClose={() => (advanceOpen = false)}
	onRecorded={handleAdvanceRecorded}
/>
