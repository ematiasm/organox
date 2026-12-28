<script lang="ts">
	import { toast } from 'svelte-sonner';
	import {
		api,
		ApiError,
		type PaymentMethod,
		type PayrollProfileSummary,
		type PayrollSettlement
	} from '$lib/api/client';
	import { describeError } from '$lib/api/errors';
	import PdfActions from '$lib/components/pdf-actions.svelte';
	import ReversalDialog from '$lib/components/reversal-dialog.svelte';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import {
		Dialog,
		DialogContent,
		DialogDescription,
		DialogFooter,
		DialogHeader,
		DialogTitle
	} from '$lib/components/ui/dialog';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Select from '$lib/components/ui/select';
	import { Sheet, SheetContent, SheetHeader, SheetTitle } from '$lib/components/ui/sheet';
	import { formatIsoDate, todayInTimezone } from '$lib/dates';
	import { payrollSettlementItemKindLabel } from '$lib/i18n/enums.ts';
	import {
		currentLocale,
		formatDateTime,
		formatDocNumber,
		formatMoney,
		t,
		tp
	} from '$lib/i18n/index.svelte.ts';
	import { formatCents, parseCents } from '$lib/money';
	import { normalizeReversalReason } from '$lib/operational-payments';
	import { payrollSettlementPdfPath } from '$lib/pdf';
	import {
		MAX_PAYROLL_NOTE_LENGTH,
		MAX_PAYROLL_TENDERS,
		canEditPayrollSettlementMetadata,
		canPayPayrollSettlement,
		canVoidPayrollSettlement,
		isPayrollSettlementOverdue,
		payrollSettlementStatusLabelKey,
		payrollSettlementStatusTone,
		validatePayrollSettlementPayment,
		validatePayrollTenders,
		type PayrollSettlementPaymentError
	} from '$lib/payroll';
	import { currentTimezone } from '$lib/settings.svelte.ts';
	import { cn } from '$lib/utils';
	import { buildPayrollSettlementMetadataPatch } from './payroll-settlement-metadata.ts';

	type Props = {
		settlementId: string | null;
		profiles: PayrollProfileSummary[];
		paymentMethods: PaymentMethod[];
		paymentMethodsError?: string | null;
		onClose: () => void;
		onMutated: () => Promise<void> | void;
	};

	let {
		settlementId,
		profiles,
		paymentMethods,
		paymentMethodsError = null,
		onClose,
		onMutated
	}: Props = $props();

	type TenderRow = {
		key: number;
		payment_method_id: string;
		amount: string;
		reference_number: string;
		note: string;
	};

	let loading = $state(false);
	let loadError = $state<string | null>(null);
	let detail = $state<PayrollSettlement | null>(null);
	let loadSeq = 0;

	let editOpen = $state(false);
	let draftDueDate = $state('');
	let draftNote = $state('');
	let metadataError = $state<string | null>(null);
	let savingMetadata = $state(false);

	let payOpen = $state(false);
	let payApplyAdvances = $state(false);
	let tenderRows = $state<TenderRow[]>([]);
	let paymentNote = $state('');
	let paymentError = $state<string | null>(null);
	let paying = $state(false);
	let paymentIdempotencyKey = $state('');
	let tenderSeq = 0;

	let reversePaymentId = $state<string | null>(null);

	let voidOpen = $state(false);
	let voidReason = $state('');
	let voidError = $state<string | null>(null);
	let voiding = $state(false);
	let voidIdempotencyKey = $state('');

	const activeMethods = $derived(
		paymentMethods.filter((method) => method.is_active && method.wallet_is_active)
	);
	const todayIso = $derived(todayInTimezone(currentTimezone()));
	const profile = $derived.by(() => {
		const current = detail;
		if (!current) return null;
		return profiles.find((entry) => entry.id === current.payroll_profile_id) ?? null;
	});
	const advanceCredit = $derived(profile?.advance_credit ?? '0.00');
	const paidCents = $derived.by(() => {
		if (!detail) return 0n;
		return parseCents(detail.paid_total) ?? 0n;
	});
	const outstandingCents = $derived.by(() => {
		if (!detail) return 0n;
		return parseCents(detail.outstanding_total) ?? 0n;
	});
	const overdue = $derived(detail ? isPayrollSettlementOverdue(detail, todayIso) : false);
	const canEdit = $derived(detail ? canEditPayrollSettlementMetadata(detail.status) : false);
	const canPay = $derived(
		detail ? canPayPayrollSettlement(detail.status) && outstandingCents > 0n : false
	);
	const showVoidAction = $derived(detail ? canVoidPayrollSettlement(detail.status) : false);
	const advanceCreditCents = $derived.by(() => {
		const parsed = parseCents(advanceCredit);
		return parsed !== null && parsed > 0n ? parsed : 0n;
	});
	const appliedAdvanceCents = $derived.by(() => {
		if (!detail || !payApplyAdvances) return 0n;
		return outstandingCents < advanceCreditCents ? outstandingCents : advanceCreditCents;
	});
	const remainingAfterAdvancesCents = $derived(
		outstandingCents > appliedAdvanceCents ? outstandingCents - appliedAdvanceCents : 0n
	);
	const tenderTotalCents = $derived.by(() => {
		const validation = validatePayrollTenders(
			tenderRows.map((row) => ({
				payment_method_id: row.payment_method_id,
				amount: row.amount,
				reference_number: row.reference_number,
				note: row.note
			})),
			null
		);
		return validation.ok ? validation.totalCents : null;
	});
	const remainingAfterTendersCents = $derived.by(() => {
		if (tenderTotalCents === null) return remainingAfterAdvancesCents;
		return remainingAfterAdvancesCents - tenderTotalCents;
	});
	const voidReasonNormalized = $derived(normalizeReversalReason(voidReason));
	const canConfirmVoid = $derived(voidReasonNormalized !== null && !voiding);

	function resetTransientState() {
		editOpen = false;
		draftDueDate = '';
		draftNote = '';
		metadataError = null;
		savingMetadata = false;
		payOpen = false;
		payApplyAdvances = false;
		tenderRows = [];
		paymentNote = '';
		paymentError = null;
		paying = false;
		paymentIdempotencyKey = '';
		reversePaymentId = null;
		voidOpen = false;
		voidReason = '';
		voidError = null;
		voiding = false;
		voidIdempotencyKey = '';
	}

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

	async function refreshDetail(id: string) {
		try {
			const refreshed = await api.getPayrollSettlement(id);
			if (settlementId === id) detail = refreshed;
		} catch {
			// Keep the last known state when the background refresh fails.
		}
	}

	async function loadSettlement(id: string) {
		const seq = ++loadSeq;
		loading = true;
		loadError = null;
		detail = null;
		resetTransientState();
		try {
			const loaded = await api.getPayrollSettlement(id);
			if (seq !== loadSeq) return;
			detail = loaded;
		} catch (error) {
			if (seq !== loadSeq) return;
			loadError = failureMessage(error, t('payroll.detail.loadFailed'));
		} finally {
			if (seq === loadSeq) loading = false;
		}
	}

	$effect(() => {
		const id = settlementId;
		if (!id) {
			++loadSeq;
			loading = false;
			loadError = null;
			detail = null;
			resetTransientState();
			return;
		}
		void loadSettlement(id);
	});

	function methodLabel(method: PaymentMethod): string {
		return `${method.name} (${method.wallet_name})`;
	}

	function selectedMethodLabel(methodId: string): string {
		const found = activeMethods.find((method) => method.id === methodId);
		return found ? methodLabel(found) : t('payroll.payment.selectMethod');
	}

	function startEditMetadata() {
		if (!detail || !canEdit) return;
		draftDueDate = detail.due_date ?? '';
		draftNote = detail.note ?? '';
		metadataError = null;
		editOpen = true;
	}

	async function submitMetadata(event: SubmitEvent) {
		event.preventDefault();
		if (!detail || savingMetadata) return;
		const id = detail.id;
		const result = buildPayrollSettlementMetadataPatch(
			{
				settlement_date: detail.settlement_date,
				due_date: detail.due_date ?? null,
				note: detail.note ?? null
			},
			{ due_date: draftDueDate, note: draftNote }
		);
		if (!result.ok) {
			metadataError =
				result.error === 'note_too_long'
					? t('payroll.profiles.noteTooLong')
					: t('payroll.create.validationDates');
			return;
		}
		if (result.patch === null) {
			editOpen = false;
			metadataError = null;
			toast.info(t('payroll.detail.metadataUnchanged'));
			return;
		}
		savingMetadata = true;
		metadataError = null;
		try {
			const updated = await api.updatePayrollSettlement(id, result.patch);
			if (settlementId === id) detail = updated;
			editOpen = false;
			await notifyMutated();
			toast.success(t('payroll.detail.metadataSaved'));
		} catch (error) {
			if (settlementId === id) {
				metadataError = failureMessage(error, t('payroll.detail.metadataFailed'));
			}
		} finally {
			savingMetadata = false;
		}
	}

	function resetPaymentKey() {
		paymentIdempotencyKey = crypto.randomUUID();
	}

	function openPayForm() {
		if (!detail || !canPay) return;
		const outstanding = parseCents(detail.outstanding_total) ?? 0n;
		const credit = advanceCreditCents;
		payApplyAdvances = credit > 0n;
		const applied = payApplyAdvances ? (outstanding < credit ? outstanding : credit) : 0n;
		const remaining = outstanding > applied ? outstanding - applied : 0n;
		tenderRows =
			remaining > 0n
				? [
						{
							key: ++tenderSeq,
							payment_method_id: '',
							amount: formatCents(remaining),
							reference_number: '',
							note: ''
						}
					]
				: [];
		paymentNote = '';
		paymentError = null;
		paying = false;
		resetPaymentKey();
		payOpen = true;
	}

	function closePayForm() {
		if (paying) return;
		payOpen = false;
		paymentError = null;
	}

	function setApplyAdvances(next: boolean) {
		payApplyAdvances = next;
		resetPaymentKey();
	}

	function addTenderRow() {
		if (tenderRows.length >= MAX_PAYROLL_TENDERS) return;
		tenderRows = [
			...tenderRows,
			{
				key: ++tenderSeq,
				payment_method_id: '',
				amount: '',
				reference_number: '',
				note: ''
			}
		];
		resetPaymentKey();
	}

	function updateTender(key: number, patch: Partial<Omit<TenderRow, 'key'>>) {
		tenderRows = tenderRows.map((row) => (row.key === key ? { ...row, ...patch } : row));
		resetPaymentKey();
	}

	function removeTenderRow(key: number) {
		tenderRows = tenderRows.filter((row) => row.key !== key);
		resetPaymentKey();
	}

	function onPaymentNoteInput(value: string) {
		paymentNote = value;
		resetPaymentKey();
	}

	function errorText(error: PayrollSettlementPaymentError): string {
		if (error === 'note_too_long') return t('payroll.profiles.noteTooLong');
		if (error === 'idempotency_key_too_long' || error === 'idempotency_key_requires_tender') {
			return t('payroll.detail.pay.failed');
		}
		return t('payroll.detail.pay.validation');
	}

	async function submitPayment(event: SubmitEvent) {
		event.preventDefault();
		if (!detail || paying) return;
		const id = detail.id;
		paymentError = null;
		const hasTenders = tenderRows.length > 0;
		if (hasTenders && paymentIdempotencyKey === '') resetPaymentKey();
		const validation = validatePayrollSettlementPayment(
			{
				apply_advances: payApplyAdvances,
				tenders: tenderRows.map((row) => ({
					payment_method_id: row.payment_method_id,
					amount: row.amount,
					reference_number: row.reference_number,
					note: row.note
				})),
				note: paymentNote,
				...(hasTenders ? { idempotency_key: paymentIdempotencyKey } : {})
			},
			{
				outstanding_total: detail.outstanding_total,
				advance_credit: advanceCredit,
				status: detail.status,
				is_voided: detail.is_voided
			}
		);
		if (!validation.ok) {
			paymentError = errorText(validation.error);
			return;
		}
		paying = true;
		try {
			const updated = await api.recordPayrollSettlementPayment(id, validation.payload);
			if (settlementId === id) detail = updated;
			payOpen = false;
			await notifyMutated();
			toast.success(t('payroll.detail.pay.recorded'));
		} catch (error) {
			if (settlementId === id) {
				paymentError = failureMessage(error, t('payroll.detail.pay.failed'));
			}
		} finally {
			paying = false;
		}
	}

	async function confirmReverse(reason: string) {
		if (!reversePaymentId || !detail) return;
		const paymentId = reversePaymentId;
		const id = detail.id;
		try {
			await api.reversePayment(paymentId, { reason });
		} catch (error) {
			throw new Error(failureMessage(error, t('payroll.detail.reverseFailed')));
		}
		reversePaymentId = null;
		await refreshDetail(id);
		await notifyMutated();
		toast.success(t('payroll.detail.reversed'));
	}

	function openVoidDialog() {
		if (!detail || !showVoidAction) return;
		voidReason = '';
		voidError = null;
		voidIdempotencyKey = crypto.randomUUID();
		voidOpen = true;
	}

	function closeVoidDialog() {
		if (voiding) return;
		voidOpen = false;
		voidError = null;
	}

	function onVoidReasonInput(value: string) {
		voidReason = value;
		voidIdempotencyKey = crypto.randomUUID();
	}

	async function submitVoid(event: SubmitEvent) {
		event.preventDefault();
		if (!detail || voiding) return;
		const normalized = normalizeReversalReason(voidReason);
		if (!normalized) return;
		const id = detail.id;
		if (voidIdempotencyKey === '') voidIdempotencyKey = crypto.randomUUID();
		voiding = true;
		voidError = null;
		try {
			const updated = await api.voidPayrollSettlement(id, {
				reason: normalized,
				idempotency_key: voidIdempotencyKey
			});
			if (settlementId === id) detail = updated;
			voidOpen = false;
			await notifyMutated();
			toast.success(t('payroll.detail.voided'));
		} catch (error) {
			if (settlementId === id) {
				voidError = failureMessage(error, t('payroll.detail.voidFailed'));
			}
		} finally {
			voiding = false;
		}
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

<Sheet open={settlementId !== null} onOpenChange={(open) => !open && onClose()}>
	<SheetContent
		side="right"
		class="gap-0 overflow-hidden p-0 sm:max-w-[620px]"
		data-slot="payroll-settlement-detail-drawer"
	>
		{#if loading && !detail}
			<SheetHeader class="border-b border-border px-5 py-4 pr-12">
				<SheetTitle class="text-base font-semibold">{t('payroll.detail.title')}</SheetTitle>
			</SheetHeader>
			<div class="flex-1 px-5 py-10 text-center text-sm text-muted-foreground">
				{t('payroll.detail.loading')}
			</div>
		{:else if loadError}
			<SheetHeader class="border-b border-border px-5 py-4 pr-12">
				<SheetTitle class="text-base font-semibold">{t('payroll.detail.title')}</SheetTitle>
			</SheetHeader>
			<div class="flex-1 px-5 py-6">
				<p class="text-sm text-destructive" role="alert">{loadError}</p>
			</div>
		{:else if detail}
			{@const docNumber =
				formatDocNumber('payroll_settlement', detail.doc_number) ?? t('common.none')}
			{@const canVoid = showVoidAction}
			<SheetHeader class="border-b border-border px-5 py-4 pr-12">
				<div class="flex flex-wrap items-center gap-2">
					<SheetTitle class="text-base font-semibold">{t('payroll.detail.title')}</SheetTitle>
					<Badge
						variant="secondary"
						class="font-mono text-xs tabular-nums"
						data-testid="payroll-settlement-doc-number"
					>
						{docNumber}
					</Badge>
					<Badge
						variant={payrollSettlementStatusTone(detail.status)}
						data-testid="payroll-settlement-status"
					>
						{t(payrollSettlementStatusLabelKey(detail.status))}
					</Badge>
					{#if overdue}
						<Badge variant="destructive" class="text-xs">{t('common.overdue')}</Badge>
					{/if}
				</div>
				<div class="mt-1.5 flex flex-wrap items-baseline gap-x-2 gap-y-0.5 text-sm">
					<span class="font-medium">{detail.display_name}</span>
					<span class="text-xs text-muted-foreground">@{detail.username}</span>
				</div>
				<dl class="mt-2.5 grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-3">
					{@render metaPair(
						t('payroll.detail.period'),
						t('payroll.detail.periodRange', {
							start: formatIsoDate(detail.period_start, currentLocale()),
							end: formatIsoDate(detail.period_end, currentLocale())
						})
					)}
					{@render metaPair(
						t('payroll.detail.settlementDate'),
						formatIsoDate(detail.settlement_date, currentLocale())
					)}
					{@render metaPair(
						t('payroll.detail.dueDate'),
						detail.due_date
							? formatIsoDate(detail.due_date, currentLocale())
							: t('common.none')
					)}
				</dl>
			</SheetHeader>

			<div class="grid flex-1 content-start gap-5 overflow-y-auto px-5 py-4">
				{#if detail.is_voided}
					<div
						data-testid="payroll-settlement-voided-indicator"
						class="flex flex-wrap items-center gap-2 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive"
					>
						<Badge variant="destructive" class="text-[11px]">
							{t('payroll.detail.voidedBadge')}
						</Badge>
						{#if detail.voided_at}
							<span>
								{t('payroll.detail.voidedAt')}: {formatDateTime(detail.voided_at)}
							</span>
						{/if}
						{#if detail.void_reason}
							<span class="w-full">
								{t('payroll.detail.voidReasonRecorded')}: {detail.void_reason}
							</span>
						{/if}
					</div>
				{/if}

				<section aria-labelledby="payroll-breakdown-heading" class="grid gap-2">
					<h3 id="payroll-breakdown-heading" class="text-sm font-semibold">
						{t('payroll.detail.breakdown')}
					</h3>
					<div class="grid gap-2 rounded-lg border border-border p-3 text-sm">
						<div class="flex justify-between gap-2">
							<span class="text-muted-foreground">{t('payroll.detail.baseAmount')}</span>
							<span class="tabular-nums">{formatMoney(detail.base_amount)}</span>
						</div>
						<div class="grid gap-1.5 border-t border-border pt-2">
							<span class="text-xs font-medium text-muted-foreground uppercase">
								{t('payroll.detail.items')}
							</span>
							{#if detail.items.length === 0}
								<p class="text-xs text-muted-foreground">
									{t('payroll.detail.itemsEmpty')}
								</p>
							{:else}
								<ul class="grid gap-1">
									{#each detail.items as item (item.id)}
										<li
											class="flex items-start justify-between gap-2 text-xs"
											data-testid="payroll-settlement-item-row"
										>
											<span class="flex flex-wrap items-center gap-1.5">
												<Badge
													variant={item.kind === 'addition'
														? 'secondary'
														: 'outline'}
													class="text-[11px]"
												>
													{t(payrollSettlementItemKindLabel(item.kind))}
												</Badge>
												<span>{item.label}</span>
											</span>
											<span class="font-medium whitespace-nowrap tabular-nums">
												{formatMoney(item.amount)}
											</span>
										</li>
									{/each}
								</ul>
							{/if}
						</div>
						<div class="grid gap-1 border-t border-border pt-2">
							<div
								class="flex justify-between gap-2 text-xs text-muted-foreground"
							>
								<span>{t('payroll.detail.additions')}</span>
								<span class="text-foreground tabular-nums">
									{formatMoney(detail.additions_total)}
								</span>
							</div>
							<div
								class="flex justify-between gap-2 text-xs text-muted-foreground"
							>
								<span>{t('payroll.detail.deductions')}</span>
								<span class="text-foreground tabular-nums">
									{formatMoney(detail.deductions_total)}
								</span>
							</div>
						</div>
						<div class="grid gap-1 border-t border-border pt-2">
							<div class="flex justify-between gap-2 font-semibold">
								<span>{t('payroll.detail.netTotal')}</span>
								<span class="tabular-nums" data-testid="payroll-settlement-net">
									{formatMoney(detail.net_total)}
								</span>
							</div>
							<div class="flex justify-between gap-2 text-muted-foreground">
								<span>{t('payroll.detail.paid')}</span>
								<span class="tabular-nums" data-testid="payroll-settlement-paid">
									{formatMoney(detail.paid_total)}
								</span>
							</div>
							<div class="flex justify-between gap-2 font-medium">
								<span>{t('payroll.detail.outstanding')}</span>
								<span class="tabular-nums" data-testid="payroll-settlement-outstanding">
									{formatMoney(detail.outstanding_total)}
								</span>
							</div>
						</div>
					</div>
				</section>

				<section aria-labelledby="payroll-metadata-heading" class="grid gap-2">
					<div class="flex items-center justify-between gap-2">
						<h3 id="payroll-metadata-heading" class="text-sm font-semibold">
							{t('payroll.detail.metadata')}
						</h3>
						{#if canEdit && !editOpen}
							<Button
								type="button"
								variant="outline"
								size="xs"
								onclick={startEditMetadata}
								data-testid="edit-payroll-settlement-metadata"
							>
								{t('payroll.detail.editMetadata')}
							</Button>
						{/if}
					</div>

					{#if editOpen && canEdit}
						<form
							class="grid gap-3 rounded-lg border border-border p-3"
							onsubmit={submitMetadata}
							novalidate
							data-testid="payroll-settlement-metadata-form"
						>
							<div class="grid gap-3 sm:grid-cols-2">
								<div class="grid gap-1.5">
									<Label for="payroll-edit-due-date">
										{t('payroll.detail.dueDate')}
									</Label>
									<Input
										id="payroll-edit-due-date"
										type="date"
										value={draftDueDate}
										oninput={(event) => (draftDueDate = event.currentTarget.value)}
										disabled={savingMetadata}
									/>
								</div>
								<div class="grid gap-1.5 sm:col-span-2">
									<Label for="payroll-edit-note">{t('payroll.detail.note')}</Label>
									<Input
										id="payroll-edit-note"
										type="text"
										autocomplete="off"
										maxlength={MAX_PAYROLL_NOTE_LENGTH}
										value={draftNote}
										oninput={(event) => (draftNote = event.currentTarget.value)}
										disabled={savingMetadata}
									/>
								</div>
							</div>
							{#if metadataError}
								<p class="text-xs text-destructive" role="alert">{metadataError}</p>
							{/if}
							<div class="flex justify-end gap-2">
								<Button
									type="button"
									variant="secondary"
									size="sm"
									disabled={savingMetadata}
									onclick={() => {
										editOpen = false;
										metadataError = null;
									}}
								>
									{t('common.cancel')}
								</Button>
								<Button
									type="submit"
									size="sm"
									disabled={savingMetadata}
									data-testid="save-payroll-settlement-metadata"
								>
									{savingMetadata
										? t('payroll.detail.savingMetadata')
										: t('payroll.detail.saveMetadata')}
								</Button>
							</div>
						</form>
					{/if}

					<dl class="grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-3">
						{@render metaPair(
							t('common.operator'),
							detail.operator?.display_name ?? t('common.none')
						)}
						{@render metaPair(t('common.created'), formatDateTime(detail.created_at))}
						{@render metaPair(t('common.updated'), formatDateTime(detail.updated_at))}
						{@render metaPair(
							t('payroll.detail.note'),
							detail.note ?? t('common.none')
						)}
					</dl>
				</section>

				{#if canPay}
					<section aria-labelledby="payroll-pay-heading" class="grid gap-3">
						<div class="flex flex-wrap items-start justify-between gap-2">
							<div class="grid gap-0.5">
								<h3 id="payroll-pay-heading" class="text-sm font-semibold">
									{t('payroll.detail.pay.title')}
								</h3>
								<p class="text-xs text-muted-foreground tabular-nums">
									{t('payroll.detail.pay.advanceAvailable', {
										amount: formatMoney(advanceCredit)
									})}
								</p>
							</div>
							{#if !payOpen}
								<Button
									type="button"
									size="sm"
									onclick={openPayForm}
									data-testid="add-payroll-settlement-payment"
								>
									{t('payroll.detail.addPayment')}
								</Button>
							{/if}
						</div>

						{#if payOpen}
							<form
								class="grid gap-3 rounded-lg border border-border p-3"
								onsubmit={submitPayment}
								novalidate
								data-testid="payroll-settlement-payment-form"
							>
								<div class="flex flex-wrap items-baseline justify-between gap-2">
									<h4 class="text-sm font-semibold">
										{t('payroll.detail.pay.title')}
									</h4>
									<span class="text-xs text-muted-foreground tabular-nums">
										{t('payroll.detail.pay.outstanding', {
											amount: formatMoney(detail.outstanding_total)
										})}
									</span>
								</div>
								{#if paymentMethodsError}
									<p class="text-xs text-destructive" role="alert">
										{paymentMethodsError}
									</p>
								{/if}

								<div class="grid gap-1.5 rounded-md border border-border p-2.5">
									<label class="flex items-center gap-2 text-sm font-medium">
										<input
											type="checkbox"
											class="size-4 accent-primary"
											checked={payApplyAdvances}
											onchange={(event) =>
												setApplyAdvances(event.currentTarget.checked)}
											disabled={paying}
										/>
										<span>{t('payroll.detail.pay.applyAdvances')}</span>
									</label>
									<p class="text-xs text-muted-foreground">
										{t('payroll.detail.pay.applyAdvancesHint')}
									</p>
									<p class="text-xs text-muted-foreground tabular-nums">
										{t('payroll.detail.pay.advanceAvailable', {
											amount: formatMoney(advanceCredit)
										})}
									</p>
									{#if payApplyAdvances}
										<p
											class="text-xs text-muted-foreground tabular-nums"
											data-testid="payroll-payment-remaining-after-advances"
										>
											{t('payroll.detail.pay.remainingAfterAdvances', {
												amount: formatMoney(remainingAfterAdvancesCents)
											})}
										</p>
									{/if}
									<p
										class={cn(
											'text-xs tabular-nums',
											remainingAfterTendersCents < 0n
												? 'text-destructive'
												: 'text-muted-foreground'
										)}
										data-testid="payroll-payment-remaining-after-tenders"
									>
										{t('payroll.create.remainingAfterTenders', {
											amount: formatMoney(remainingAfterTendersCents)
										})}
									</p>
								</div>

								<div class="grid gap-2">
									<div class="flex items-center justify-between gap-2">
										<span class="text-xs font-medium">
											{t('payroll.detail.pay.tenders')}
										</span>
										<Button
											type="button"
											variant="outline"
											size="xs"
											disabled={paying ||
												tenderRows.length >= MAX_PAYROLL_TENDERS}
											onclick={addTenderRow}
										>
											{t('payroll.payment.addTender')}
										</Button>
									</div>
									<p class="text-xs text-muted-foreground">
										{t('payroll.detail.pay.tendersHint')}
									</p>
									{#each tenderRows as row (row.key)}
										<div class="grid gap-2 rounded-md border border-border p-2.5">
											<div class="grid gap-2 sm:grid-cols-2">
												<div class="grid gap-1.5">
													<Label for={`payroll-pay-method-${row.key}`}>
														{t('payroll.payment.paymentMethod')}
													</Label>
													<Select.Root
														type="single"
														value={row.payment_method_id}
														onValueChange={(value) =>
															updateTender(row.key, {
																payment_method_id: value
															})}
													>
														<Select.Trigger
															id={`payroll-pay-method-${row.key}`}
															class="w-full"
															disabled={paying}
														>
															{selectedMethodLabel(
																row.payment_method_id
															)}
														</Select.Trigger>
														<Select.Content>
															{#each activeMethods as method (method.id)}
																<Select.Item
																	value={method.id}
																	label={methodLabel(method)}
																/>
															{/each}
														</Select.Content>
													</Select.Root>
												</div>
												<div class="grid gap-1.5">
													<Label for={`payroll-pay-amount-${row.key}`}>
														{t('payroll.payment.amount')}
													</Label>
													<Input
														id={`payroll-pay-amount-${row.key}`}
														type="text"
														inputmode="decimal"
														class="text-right tabular-nums"
														placeholder="0.00"
														value={row.amount}
														oninput={(event) =>
															updateTender(row.key, {
																amount: event.currentTarget
																	.value
															})}
														disabled={paying}
													/>
												</div>
												<div class="grid gap-1.5">
													<Label for={`payroll-pay-reference-${row.key}`}>
														{t('payroll.payment.reference')}
													</Label>
													<Input
														id={`payroll-pay-reference-${row.key}`}
														type="text"
														autocomplete="off"
														value={row.reference_number}
														oninput={(event) =>
															updateTender(row.key, {
																reference_number:
																	event.currentTarget.value
															})}
														disabled={paying}
													/>
												</div>
												<div class="grid gap-1.5">
													<Label for={`payroll-pay-tender-note-${row.key}`}>
														{t('payroll.payment.tenderNote')}
													</Label>
													<Input
														id={`payroll-pay-tender-note-${row.key}`}
														type="text"
														autocomplete="off"
														value={row.note}
														oninput={(event) =>
															updateTender(row.key, {
																note: event.currentTarget.value
															})}
														disabled={paying}
													/>
												</div>
											</div>
											<div class="flex justify-end">
												<Button
													type="button"
													variant="ghost"
													size="xs"
													disabled={paying}
													onclick={() => removeTenderRow(row.key)}
												>
													{t('payroll.payment.removeTender')}
												</Button>
											</div>
										</div>
									{/each}
								</div>

								<div class="grid gap-1.5">
									<Label for="payroll-pay-note">
										{t('payroll.detail.pay.note')}
									</Label>
									<Input
										id="payroll-pay-note"
										type="text"
										autocomplete="off"
										value={paymentNote}
										oninput={(event) =>
											onPaymentNoteInput(event.currentTarget.value)}
										disabled={paying}
									/>
								</div>
								{#if paymentError}
									<p class="text-xs text-destructive" role="alert">
										{paymentError}
									</p>
								{/if}
								<div class="flex justify-end gap-2">
									<Button
										type="button"
										variant="secondary"
										size="sm"
										disabled={paying}
										onclick={closePayForm}
									>
										{t('common.cancel')}
									</Button>
									<Button
										type="submit"
										size="sm"
										disabled={paying}
										data-testid="submit-payroll-settlement-payment"
									>
										{paying
											? t('payroll.detail.pay.submitting')
											: t('payroll.detail.pay.submit')}
									</Button>
								</div>
							</form>
						{/if}
					</section>
				{/if}

				<section aria-labelledby="payroll-payments-heading" class="grid gap-3">
					<div class="flex flex-wrap items-baseline justify-between gap-2">
						<h3 id="payroll-payments-heading" class="text-sm font-semibold">
							{t('payroll.detail.payments')}
						</h3>
						<span class="text-xs text-muted-foreground tabular-nums">
							{tp('payroll.detail.paymentCount', detail.payments.length)}
						</span>
					</div>

					{#if detail.payments.length === 0}
						<p class="text-sm text-muted-foreground">
							{t('payroll.detail.paymentsEmpty')}
						</p>
					{:else}
						<ul class="grid gap-2">
							{#each detail.payments as payment (payment.id)}
								<li
									class="rounded-lg border border-border p-3"
									data-testid="payroll-settlement-payment-row"
								>
									<div class="flex flex-wrap items-start justify-between gap-2">
										<div class="flex flex-wrap items-center gap-1.5">
											<Badge
												variant="secondary"
												class="font-mono text-xs tabular-nums"
											>
												{formatDocNumber('payment', payment.doc_number) ??
													t('common.none')}
											</Badge>
											<span class="text-xs text-muted-foreground">
												{formatDateTime(payment.created_at)}
											</span>
											{#if payment.is_reversed}
												<Badge variant="destructive" class="text-[11px]">
													{t('payroll.detail.paymentReversed')}
												</Badge>
											{:else}
												<Badge variant="outline" class="text-[11px]">
													{t('payroll.detail.paymentActive')}
												</Badge>
											{/if}
										</div>
										<div class="flex items-center gap-2">
											<span class="text-sm font-semibold tabular-nums">
												{formatMoney(payment.total)}
											</span>
											{#if payment.kind === 'employee_payment' && !payment.is_reversed}
												<Button
													type="button"
													variant="destructive"
													size="xs"
													onclick={() => (reversePaymentId = payment.id)}
													data-testid="reverse-payroll-payment"
												>
													{t('payroll.detail.reversePayment')}
												</Button>
											{/if}
										</div>
									</div>
									<div class="mt-1 text-xs text-muted-foreground">
										{t('common.operator')}:
										{payment.operator?.display_name ?? t('common.none')}
									</div>
									{#if payment.note}
										<div class="mt-1 text-xs">
											<span class="text-muted-foreground">
												{t('payroll.detail.note')}:
											</span>
											{payment.note}
										</div>
									{/if}
									{#if payment.is_reversed}
										<div
											class="mt-1.5 rounded-md border border-destructive/30 bg-destructive/5 px-2 py-1 text-xs text-destructive"
										>
											{#if payment.reversed_at}
												<span>
													{t('reversal.reversedAt')}:
													{formatDateTime(payment.reversed_at)}
												</span>
											{/if}
											{#if payment.reversal_reason}
												<span class="ml-2">
													{t('reversal.reversalReason')}:
													{payment.reversal_reason}
												</span>
											{/if}
										</div>
									{/if}
									{#if payment.tenders.length > 0}
										<div class="mt-2 grid gap-1 border-t border-border pt-2">
											<span
												class="text-[0.68rem] text-muted-foreground uppercase"
											>
												{t('payroll.detail.paymentMethods')} ·
												{tp(
													'payroll.detail.tenderCount',
													payment.tenders.length
												)}
											</span>
											<ul class="grid gap-1">
												{#each payment.tenders as tender (tender.id)}
													<li
														class="flex flex-wrap items-center justify-between gap-2 text-xs"
													>
														<span
															class="flex flex-wrap items-center gap-1.5"
														>
															<span class="font-medium">
																{tender.payment_method_name}
															</span>
															<span class="text-muted-foreground">
																· {tender.wallet_name}
															</span>
															{#if tender.reference_number}
																<span
																	class="font-mono text-muted-foreground"
																>
																	· {tender.reference_number}
																</span>
															{/if}
															{#if tender.note}
																<span class="text-muted-foreground">
																	· {tender.note}
																</span>
															{/if}
														</span>
														<span class="font-medium tabular-nums">
															{formatMoney(tender.amount)}
														</span>
													</li>
												{/each}
											</ul>
										</div>
									{/if}
								</li>
							{/each}
						</ul>
					{/if}

					<div class="grid gap-2 border-t border-border pt-3">
						<h4 class="text-sm font-semibold">{t('payroll.detail.allocations')}</h4>
						{#if detail.allocations.length === 0}
							<p class="text-sm text-muted-foreground">
								{t('payroll.detail.allocationsEmpty')}
							</p>
						{:else}
							<ul class="grid gap-1.5">
								{#each detail.allocations as allocation (allocation.id)}
									{@const allocationActive =
										allocation.is_active && !allocation.is_reversed}
									<li
										class="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border px-2.5 py-1.5 text-xs"
										data-testid="payroll-settlement-allocation-row"
									>
										<div class="flex flex-wrap items-center gap-1.5">
											<span class="text-muted-foreground">
												{formatDateTime(allocation.created_at)}
											</span>
											<span class="text-muted-foreground">
												{t('payroll.detail.allocationSource')}:
											</span>
											{#if allocation.payment_doc_number != null}
												<span class="font-mono">
													{t('payroll.detail.allocationPayment')}
													{formatDocNumber(
														'payment',
														allocation.payment_doc_number
													) ?? ''}
												</span>
											{:else}
												<span>{t('payroll.detail.allocationAdvance')}</span>
											{/if}
											<Badge
												variant={allocationActive
													? 'outline'
													: 'destructive'}
												class="text-[11px]"
											>
												{allocationActive
													? t('payroll.detail.allocationActive')
													: t('payroll.detail.allocationReversed')}
											</Badge>
										</div>
										<div class="flex items-center gap-2">
											{#if allocation.reversed_at}
												<span class="text-muted-foreground">
													{t('reversal.reversedAt')}:
													{formatDateTime(allocation.reversed_at)}
												</span>
											{/if}
											<span class="font-medium tabular-nums">
												{formatMoney(allocation.amount)}
											</span>
										</div>
									</li>
								{/each}
							</ul>
						{/if}
					</div>
				</section>

				{#if canVoid && paidCents > 0n}
					<div
						data-testid="payroll-settlement-void-credit-hint"
						class="grid gap-1 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive"
					>
						<p class="font-medium">{t('payroll.detail.voidHint')}</p>
						<p>{t('payroll.detail.voidCreditReleaseHint')}</p>
					</div>
				{/if}
			</div>

			<footer
				class="flex flex-wrap items-center justify-between gap-3 border-t border-border px-5 py-3.5"
			>
				<div class="flex flex-wrap items-center gap-2">
					<PdfActions
						path={payrollSettlementPdfPath(detail.id)}
						filename={formatDocNumber('payroll_settlement', detail.doc_number) ?? undefined}
						supportsTicket80={false}
					/>
					{#if showVoidAction}
						<Button
							type="button"
							variant="destructive"
							size="sm"
							onclick={openVoidDialog}
							data-testid="void-payroll-settlement-btn"
						>
							{t('payroll.detail.voidAction')}
						</Button>
					{/if}
				</div>
				<Button type="button" size="sm" onclick={onClose}>
					{t('common.close')}
				</Button>
			</footer>
		{/if}
	</SheetContent>
</Sheet>

{#if detail}
	<ReversalDialog
		open={reversePaymentId !== null}
		title={t('payroll.detail.reverseTitle')}
		description={t('payroll.detail.reverseHint')}
		onConfirm={confirmReverse}
		onClose={() => (reversePaymentId = null)}
	/>

	<Dialog open={voidOpen} onOpenChange={(next) => !next && closeVoidDialog()}>
		<DialogContent class="sm:max-w-md" data-slot="payroll-settlement-void-dialog">
			<DialogHeader>
				<DialogTitle>{t('payroll.detail.voidTitle')}</DialogTitle>
				<DialogDescription>{t('payroll.detail.voidHint')}</DialogDescription>
			</DialogHeader>

			<form class="grid gap-4" onsubmit={submitVoid} novalidate>
				{#if paidCents > 0n}
					<div
						data-testid="payroll-settlement-void-dialog-credit-hint"
						class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive"
					>
						{t('payroll.detail.voidCreditReleaseHint')}
					</div>
				{/if}
				<div class="grid gap-1.5">
					<Label for="payroll-void-reason">{t('payroll.detail.voidReason')}</Label>
					<textarea
						id="payroll-void-reason"
						rows="3"
						maxlength={MAX_PAYROLL_NOTE_LENGTH}
						value={voidReason}
						oninput={(event) => onVoidReasonInput(event.currentTarget.value)}
						disabled={voiding}
						placeholder={t('payroll.detail.voidReasonPlaceholder')}
						class="flex min-h-20 w-full rounded-md border border-input bg-transparent px-2.5 py-2 text-sm shadow-xs outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-50"
					></textarea>
					<span class="text-xs text-muted-foreground">
						{t('reversal.reasonHint', { max: MAX_PAYROLL_NOTE_LENGTH })}
					</span>
				</div>

				{#if voidError}
					<p class="text-sm text-destructive" role="alert">{voidError}</p>
				{/if}

				<DialogFooter>
					<Button
						type="button"
						variant="secondary"
						size="sm"
						disabled={voiding}
						onclick={closeVoidDialog}
					>
						{t('common.cancel')}
					</Button>
					<Button
						type="submit"
						variant="destructive"
						size="sm"
						disabled={!canConfirmVoid}
						data-testid="confirm-void-payroll-settlement"
					>
						{voiding
							? t('payroll.detail.voiding')
							: t('payroll.detail.voidConfirm')}
					</Button>
				</DialogFooter>
			</form>
		</DialogContent>
	</Dialog>
{/if}
