<script lang="ts">
	import { toast } from 'svelte-sonner';
	import {
		api,
		ApiError,
		type Expense,
		type ExpenseStatus,
		type PayExpenseInput,
		type PaymentMethod
	} from '$lib/api/client';
	import { describeError } from '$lib/api/errors';
	import PdfActions from '$lib/components/pdf-actions.svelte';
	import ReversalDialog from '$lib/components/reversal-dialog.svelte';
	import { Badge, type BadgeVariant } from '$lib/components/ui/badge';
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
	import {
		Sheet,
		SheetContent,
		SheetHeader,
		SheetTitle
	} from '$lib/components/ui/sheet';
	import { formatIsoDate, todayInTimezone } from '$lib/dates';
	import {
		buildExpenseUpdatePatch,
		canEditExpenseMetadata,
		canPayExpense,
		canVoidExpense,
		isExpenseOverdue,
		validateExpenseTenders,
		voidExpenseBlockerReason
	} from '$lib/expenses';
	import {
		EXPENSE_DOCUMENT_TYPE_LABEL,
		EXPENSE_STATUS_LABEL,
		labelKey
	} from '$lib/i18n/enums.ts';
	import {
		currentLocale,
		formatDateTime,
		formatDocNumber,
		formatMoney,
		t,
		tp
	} from '$lib/i18n/index.svelte.ts';
	import { parseCents } from '$lib/money';
	import { expensePdfPath } from '$lib/pdf';
	import {
		REVERSAL_REASON_MAX_LENGTH,
		normalizeReversalReason
	} from '$lib/operational-payments';
	import { currentTimezone } from '$lib/settings.svelte.ts';
	import { cn } from '$lib/utils';

	type Props = {
		expenseId: string | null;
		isOwner: boolean;
		paymentMethods: PaymentMethod[];
		paymentMethodsError?: string | null;
		onClose: () => void;
		onMutated: () => Promise<void> | void;
	};

	let {
		expenseId,
		isOwner,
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
	let detail = $state<Expense | null>(null);
	let loadSeq = 0;

	let editOpen = $state(false);
	let draftDueDate = $state('');
	let draftExternalReference = $state('');
	let draftNote = $state('');
	let metadataError = $state<string | null>(null);
	let savingMetadata = $state(false);

	let payOpen = $state(false);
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
	const metadataInitial = $derived(
		detail
			? {
					due_date: detail.due_date ?? null,
					external_reference: detail.external_reference ?? null,
					note: detail.note ?? null
				}
			: { due_date: null, external_reference: null, note: null }
	);
	const voidReasonNormalized = $derived(normalizeReversalReason(voidReason));
	const canConfirmVoid = $derived(voidReasonNormalized !== null && !voiding);

	function resetTransientState() {
		editOpen = false;
		draftDueDate = '';
		draftExternalReference = '';
		draftNote = '';
		metadataError = null;
		savingMetadata = false;
		payOpen = false;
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
			const refreshed = await api.getExpense(id);
			if (expenseId === id) detail = refreshed;
		} catch {
			// Keep the last known state when the background refresh fails.
		}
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

	function documentTypeLabel(expense: Expense): string {
		const key = labelKey(EXPENSE_DOCUMENT_TYPE_LABEL, expense.document_type);
		return key ? t(key) : expense.document_type;
	}

	function methodLabel(method: PaymentMethod): string {
		return `${method.name} (${method.wallet_name})`;
	}

	function selectedMethodLabel(methodId: string): string {
		const found = activeMethods.find((method) => method.id === methodId);
		return found ? methodLabel(found) : t('expenses.create.selectMethod');
	}

	async function loadExpense(id: string) {
		const seq = ++loadSeq;
		loading = true;
		loadError = null;
		detail = null;
		resetTransientState();
		try {
			const loaded = await api.getExpense(id);
			if (seq !== loadSeq) return;
			detail = loaded;
		} catch (error) {
			if (seq !== loadSeq) return;
			loadError = failureMessage(error, t('expenses.detail.loadFailed'));
		} finally {
			if (seq === loadSeq) loading = false;
		}
	}

	$effect(() => {
		const id = expenseId;
		if (!id) {
			++loadSeq;
			loading = false;
			loadError = null;
			detail = null;
			resetTransientState();
			return;
		}
		void loadExpense(id);
	});

	function startEditMetadata() {
		if (!detail || !canEditExpenseMetadata(detail.status)) return;
		draftDueDate = detail.due_date ?? '';
		draftExternalReference = detail.external_reference ?? '';
		draftNote = detail.note ?? '';
		metadataError = null;
		editOpen = true;
	}

	async function submitMetadata(event: SubmitEvent) {
		event.preventDefault();
		if (!detail || savingMetadata) return;
		const id = detail.id;
		const patch = buildExpenseUpdatePatch(metadataInitial, {
			due_date: draftDueDate,
			external_reference: draftExternalReference,
			note: draftNote
		});
		if (!patch) {
			editOpen = false;
			metadataError = null;
			return;
		}
		savingMetadata = true;
		metadataError = null;
		try {
			const updated = await api.updateExpense(id, patch);
			if (expenseId === id) detail = updated;
			editOpen = false;
			await refreshDetail(id);
			await notifyMutated();
			toast.success(t('expenses.detail.metadataSaved'));
		} catch (error) {
			if (expenseId === id) {
				metadataError = failureMessage(error, t('expenses.detail.metadataFailed'));
			}
		} finally {
			savingMetadata = false;
		}
	}

	function resetPaymentKey() {
		paymentIdempotencyKey = crypto.randomUUID();
	}

	function openPayForm() {
		if (!detail || !canPayExpense(detail.status)) return;
		tenderRows = [
			{
				key: ++tenderSeq,
				payment_method_id: '',
				amount: detail.outstanding_total,
				reference_number: '',
				note: ''
			}
		];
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

	function addTenderRow() {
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
		if (tenderRows.length <= 1) return;
		tenderRows = tenderRows.filter((row) => row.key !== key);
		resetPaymentKey();
	}

	function onPaymentNoteInput(value: string) {
		paymentNote = value;
		resetPaymentKey();
	}

	async function submitPayment(event: SubmitEvent) {
		event.preventDefault();
		if (!detail || paying) return;
		const id = detail.id;
		paymentError = null;
		const outstandingCents = parseCents(detail.outstanding_total) ?? 0n;
		const validation = validateExpenseTenders(
			tenderRows.map((row) => ({
				payment_method_id: row.payment_method_id,
				amount: row.amount,
				reference_number: row.reference_number,
				note: row.note
			})),
			outstandingCents,
			{ required: true }
		);
		if (!validation.ok) {
			paymentError = t('expenses.detail.pay.validation');
			return;
		}
		if (paymentIdempotencyKey === '') resetPaymentKey();
		const payload: PayExpenseInput = {
			payments: validation.tenders,
			note: paymentNote.trim() === '' ? null : paymentNote.trim(),
			idempotency_key: paymentIdempotencyKey
		};
		paying = true;
		try {
			const updated = await api.payExpense(id, payload);
			if (expenseId === id) detail = updated;
			payOpen = false;
			await notifyMutated();
			toast.success(t('expenses.detail.pay.recorded'));
		} catch (error) {
			if (expenseId === id) {
				paymentError = failureMessage(error, t('expenses.detail.pay.failed'));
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
			throw new Error(failureMessage(error, t('expenses.detail.reverseFailed')));
		}
		reversePaymentId = null;
		await refreshDetail(id);
		await notifyMutated();
		toast.success(t('expenses.detail.reversed'));
	}

	function openVoidDialog() {
		if (!detail || !canVoidExpense(detail, isOwner)) return;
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
			const updated = await api.voidExpense(id, {
				reason: normalized,
				idempotency_key: voidIdempotencyKey
			});
			if (expenseId === id) detail = updated;
			voidOpen = false;
			await notifyMutated();
			toast.success(t('expenses.detail.voided'));
		} catch (error) {
			if (expenseId === id) {
				voidError = failureMessage(error, t('expenses.detail.voidFailed'));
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

<Sheet open={expenseId !== null} onOpenChange={(open) => !open && onClose()}>
	<SheetContent
		side="right"
		class="gap-0 overflow-hidden p-0 sm:max-w-[620px]"
		data-slot="expense-detail-drawer"
	>
		{#if loading && !detail}
			<SheetHeader class="border-b border-border px-5 py-4 pr-12">
				<SheetTitle class="text-base font-semibold">{t('expenses.detail.title')}</SheetTitle>
			</SheetHeader>
			<div class="flex-1 px-5 py-10 text-center text-sm text-muted-foreground">
				{t('expenses.detail.loading')}
			</div>
		{:else if loadError}
			<SheetHeader class="border-b border-border px-5 py-4 pr-12">
				<SheetTitle class="text-base font-semibold">{t('expenses.detail.title')}</SheetTitle>
			</SheetHeader>
			<div class="flex-1 px-5 py-6">
				<p class="text-sm text-destructive" role="alert">{loadError}</p>
			</div>
		{:else if detail}
			{@const docNumber = formatDocNumber('expense', detail.doc_number) ?? t('common.none')}
			{@const overdue = isExpenseOverdue(detail, todayIso)}
			{@const canEdit = canEditExpenseMetadata(detail.status)}
			{@const canPay = canPayExpense(detail.status)}
			{@const canVoid = canVoidExpense(detail, isOwner)}
			{@const voidBlocker = voidExpenseBlockerReason(detail, isOwner)}
			{@const showVoidAction = isOwner && detail.status !== 'voided'}
			<SheetHeader class="border-b border-border px-5 py-4 pr-12">
				<div class="flex flex-wrap items-center gap-2">
					<SheetTitle class="text-base font-semibold">{t('expenses.detail.title')}</SheetTitle>
					<Badge
						variant="secondary"
						class="font-mono text-xs tabular-nums"
						data-testid="expense-doc-number"
					>
						{docNumber}
					</Badge>
					<Badge variant={statusVariant(detail.status)} data-testid="expense-status">
						{statusLabel(detail.status)}
					</Badge>
					{#if overdue}
						<Badge variant="destructive" class="text-xs">{t('common.overdue')}</Badge>
					{/if}
					<Badge variant="outline" class="text-xs">{documentTypeLabel(detail)}</Badge>
				</div>
			</SheetHeader>

			<div class="grid flex-1 content-start gap-5 overflow-y-auto px-5 py-4">
				{#if detail.is_voided}
					<div
						data-testid="expense-voided-indicator"
						class="flex flex-wrap items-center gap-2 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive"
					>
						<Badge variant="destructive" class="text-[11px]">
							{t('expenses.detail.voidedBadge')}
						</Badge>
						<span>{t('common.updated')}: {formatDateTime(detail.updated_at)}</span>
					</div>
				{/if}

				<section aria-labelledby="expense-summary-heading" class="grid gap-2">
					<h3 id="expense-summary-heading" class="text-sm font-semibold">
						{t('expenses.detail.summary')}
					</h3>
					<div class="grid grid-cols-3 gap-2" data-testid="expense-summary">
						<div class="rounded-md border border-border bg-muted/25 px-3 py-2">
							<div
								class="text-[0.68rem] tracking-[0.05em] text-muted-foreground uppercase"
							>
								{t('common.total')}
							</div>
							<div class="text-sm font-semibold tabular-nums" data-testid="expense-total">
								{formatMoney(detail.total)}
							</div>
						</div>
						<div class="rounded-md border border-border bg-muted/25 px-3 py-2">
							<div
								class="text-[0.68rem] tracking-[0.05em] text-muted-foreground uppercase"
							>
								{t('expenses.table.paid')}
							</div>
							<div class="text-sm font-semibold tabular-nums" data-testid="expense-paid">
								{formatMoney(detail.paid_total)}
							</div>
						</div>
						<div class="rounded-md border border-border bg-muted/25 px-3 py-2">
							<div
								class="text-[0.68rem] tracking-[0.05em] text-muted-foreground uppercase"
							>
								{t('expenses.table.outstanding')}
							</div>
							<div class="text-sm font-semibold tabular-nums" data-testid="expense-outstanding">
								{formatMoney(detail.outstanding_total)}
							</div>
						</div>
					</div>
				</section>

				<section aria-labelledby="expense-metadata-heading" class="grid gap-2">
					<div class="flex items-center justify-between gap-2">
						<h3 id="expense-metadata-heading" class="text-sm font-semibold">
							{t('expenses.detail.metadata')}
						</h3>
						{#if canEdit && !editOpen}
							<Button
								type="button"
								variant="outline"
								size="xs"
								onclick={startEditMetadata}
								data-testid="edit-expense-metadata"
							>
								{t('expenses.detail.editMetadata')}
							</Button>
						{/if}
					</div>

					{#if editOpen && canEdit}
						<form
							class="grid gap-3 rounded-lg border border-border p-3"
							onsubmit={submitMetadata}
							novalidate
							data-testid="expense-metadata-form"
						>
							<div class="grid gap-3 sm:grid-cols-2">
								<div class="grid gap-1.5">
									<Label for="expense-edit-due-date">
										{t('expenses.detail.dueDate')}
									</Label>
									<Input
										id="expense-edit-due-date"
										type="date"
										value={draftDueDate}
										oninput={(event) => (draftDueDate = event.currentTarget.value)}
										disabled={savingMetadata}
									/>
								</div>
								<div class="grid gap-1.5">
									<Label for="expense-edit-external-reference">
										{t('expenses.detail.externalReference')}
									</Label>
									<Input
										id="expense-edit-external-reference"
										type="text"
										autocomplete="off"
										value={draftExternalReference}
										oninput={(event) =>
											(draftExternalReference = event.currentTarget.value)}
										disabled={savingMetadata}
									/>
								</div>
								<div class="grid gap-1.5 sm:col-span-2">
									<Label for="expense-edit-note">{t('expenses.detail.note')}</Label>
									<Input
										id="expense-edit-note"
										type="text"
										autocomplete="off"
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
									data-testid="save-expense-metadata"
								>
									{savingMetadata
										? t('expenses.detail.savingMetadata')
										: t('expenses.detail.saveMetadata')}
								</Button>
							</div>
						</form>
					{/if}

					<dl class="grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-3">
						{@render metaPair(t('expenses.table.category'), detail.category_name)}
						{@render metaPair(t('expenses.table.payee'), detail.payee_name)}
						{#if detail.supplier_name || detail.supplier_id}
							{@render metaPair(
								t('expenses.table.supplier'),
								detail.supplier_name ?? detail.supplier_id ?? t('common.none')
							)}
						{/if}
						{@render metaPair(
							t('expenses.table.expenseDate'),
							formatIsoDate(detail.expense_date, currentLocale())
						)}
						{@render metaPair(
							t('expenses.detail.dueDate'),
							detail.due_date
								? formatIsoDate(detail.due_date, currentLocale())
								: t('common.none')
						)}
						{@render metaPair(
							t('expenses.detail.externalReference'),
							detail.external_reference ?? t('common.none'),
							true
						)}
						{@render metaPair(t('expenses.table.description'), detail.description)}
						{@render metaPair(
							t('expenses.detail.note'),
							detail.note ?? t('common.none')
						)}
						{@render metaPair(
							t('expenses.table.operator'),
							detail.operator?.display_name ?? t('common.none')
						)}
						{@render metaPair(t('common.created'), formatDateTime(detail.created_at))}
						{@render metaPair(t('common.updated'), formatDateTime(detail.updated_at))}
					</dl>
				</section>

				<section aria-labelledby="expense-payments-heading" class="grid gap-3">
					<div class="flex flex-wrap items-center justify-between gap-2">
						<div class="flex items-baseline gap-2">
							<h3 id="expense-payments-heading" class="text-sm font-semibold">
								{t('expenses.detail.payments')}
							</h3>
							<span class="text-xs text-muted-foreground tabular-nums">
								{tp('expenses.detail.paymentCount', detail.payments.length)}
							</span>
						</div>
						{#if canPay && !payOpen}
							<Button
								type="button"
								size="sm"
								onclick={openPayForm}
								data-testid="add-expense-payment"
							>
								{t('expenses.detail.addPayment')}
							</Button>
						{/if}
					</div>

					{#if payOpen && canPay}
						<form
							class="grid gap-3 rounded-lg border border-border p-3"
							onsubmit={submitPayment}
							novalidate
							data-testid="expense-payment-form"
						>
							<div class="flex flex-wrap items-baseline justify-between gap-2">
								<h4 class="text-sm font-semibold">{t('expenses.detail.pay.title')}</h4>
								<span class="text-xs text-muted-foreground tabular-nums">
									{t('expenses.detail.pay.outstanding', {
										amount: formatMoney(detail.outstanding_total)
									})}
								</span>
							</div>
							{#if paymentMethodsError}
								<p class="text-xs text-destructive" role="alert">{paymentMethodsError}</p>
							{/if}
							<div class="grid gap-2">
								<div class="flex items-center justify-between gap-2">
									<span class="text-xs font-medium">
										{t('expenses.detail.pay.tenders')}
									</span>
									<Button
										type="button"
										variant="outline"
										size="xs"
										disabled={paying}
										onclick={addTenderRow}
									>
										{t('expenses.create.addTender')}
									</Button>
								</div>
								<p class="text-xs text-muted-foreground">
									{t('expenses.detail.pay.hint')}
								</p>
								{#each tenderRows as row (row.key)}
									<div class="grid gap-2 rounded-md border border-border p-2.5">
										<div class="grid gap-2 sm:grid-cols-2">
											<div class="grid gap-1.5">
												<Label for={`expense-pay-method-${row.key}`}>
													{t('expenses.create.paymentMethod')}
												</Label>
												<Select.Root
													type="single"
													value={row.payment_method_id}
													onValueChange={(value) =>
														updateTender(row.key, { payment_method_id: value })}
												>
													<Select.Trigger
														id={`expense-pay-method-${row.key}`}
														class="w-full"
														disabled={paying}
													>
														{selectedMethodLabel(row.payment_method_id)}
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
												<Label for={`expense-pay-amount-${row.key}`}>
													{t('expenses.create.amount')}
												</Label>
												<Input
													id={`expense-pay-amount-${row.key}`}
													type="text"
													inputmode="decimal"
													class="text-right tabular-nums"
													placeholder="0.00"
													value={row.amount}
													oninput={(event) =>
														updateTender(row.key, {
															amount: event.currentTarget.value
														})}
													disabled={paying}
												/>
											</div>
											<div class="grid gap-1.5">
												<Label for={`expense-pay-reference-${row.key}`}>
													{t('expenses.create.reference')}
												</Label>
												<Input
													id={`expense-pay-reference-${row.key}`}
													type="text"
													autocomplete="off"
													value={row.reference_number}
													oninput={(event) =>
														updateTender(row.key, {
															reference_number: event.currentTarget.value
														})}
													disabled={paying}
												/>
											</div>
											<div class="grid gap-1.5">
												<Label for={`expense-pay-tender-note-${row.key}`}>
													{t('expenses.create.tenderNote')}
												</Label>
												<Input
													id={`expense-pay-tender-note-${row.key}`}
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
										{#if tenderRows.length > 1}
											<div class="flex justify-end">
												<Button
													type="button"
													variant="ghost"
													size="xs"
													disabled={paying}
													onclick={() => removeTenderRow(row.key)}
												>
													{t('expenses.create.removeTender')}
												</Button>
											</div>
										{/if}
									</div>
								{/each}
							</div>
							<div class="grid gap-1.5">
								<Label for="expense-pay-note">{t('expenses.detail.pay.note')}</Label>
								<Input
									id="expense-pay-note"
									type="text"
									autocomplete="off"
									value={paymentNote}
									oninput={(event) => onPaymentNoteInput(event.currentTarget.value)}
									disabled={paying}
								/>
							</div>
							{#if paymentError}
								<p class="text-xs text-destructive" role="alert">{paymentError}</p>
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
									data-testid="submit-expense-payment"
								>
									{paying
										? t('expenses.detail.pay.submitting')
										: t('expenses.detail.pay.submit')}
								</Button>
							</div>
						</form>
					{/if}

					{#if detail.payments.length === 0}
						<p class="text-sm text-muted-foreground">
							{t('expenses.detail.paymentsEmpty')}
						</p>
					{:else}
						<ul class="grid gap-2">
							{#each detail.payments as payment (payment.id)}
								{@const payDocNumber =
									formatDocNumber('payment', payment.doc_number) ?? t('common.none')}
								<li
									class="rounded-lg border border-border p-3"
									data-testid="expense-payment-row"
								>
									<div class="flex flex-wrap items-start justify-between gap-2">
										<div class="flex flex-wrap items-center gap-1.5">
											<Badge
												variant="secondary"
												class="font-mono text-xs tabular-nums"
											>
												{payDocNumber}
											</Badge>
											<span class="text-xs text-muted-foreground">
												{formatDateTime(payment.created_at)}
											</span>
											{#if payment.is_reversed}
												<Badge variant="destructive" class="text-[11px]">
													{t('expenses.detail.paymentReversed')}
												</Badge>
											{:else}
												<Badge variant="outline" class="text-[11px]">
													{t('expenses.detail.paymentActive')}
												</Badge>
											{/if}
										</div>
										<div class="flex items-center gap-2">
											<span class="text-sm font-semibold tabular-nums">
												{formatMoney(payment.total)}
											</span>
											{#if !payment.is_reversed}
												<Button
													type="button"
													variant="destructive"
													size="xs"
													onclick={() => (reversePaymentId = payment.id)}
													data-testid="reverse-expense-payment"
												>
													{t('expenses.detail.reversePayment')}
												</Button>
											{/if}
										</div>
									</div>
									<div class="mt-1 text-xs text-muted-foreground">
										{t('expenses.table.operator')}:
										{payment.operator?.display_name ?? t('common.none')}
									</div>
									{#if payment.note}
										<div class="mt-1 text-xs">
											<span class="text-muted-foreground">
												{t('expenses.detail.note')}:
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
											<span class="text-[0.68rem] text-muted-foreground uppercase">
												{t('expenses.detail.paymentMethods')} ·
												{tp('expenses.detail.tenderCount', payment.tenders.length)}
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
																<span class="font-mono text-muted-foreground">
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
				</section>
			</div>

			<footer
				class="flex flex-wrap items-center justify-between gap-3 border-t border-border px-5 py-3.5"
			>
				<div class="flex flex-wrap items-center gap-2">
					<PdfActions
						path={expensePdfPath(detail.id)}
						filename={formatDocNumber('expense', detail.doc_number) ?? undefined}
						supportsTicket80={false}
					/>
					{#if showVoidAction}
						<Button
							type="button"
							variant="destructive"
							size="sm"
							disabled={!canVoid}
							onclick={openVoidDialog}
							data-testid="void-expense-btn"
						>
							{t('expenses.detail.voidAction')}
						</Button>
						{#if !canVoid && voidBlocker === 'active_payments'}
							<span class="text-xs text-muted-foreground">
								{t('expenses.detail.voidBlocked')}
							</span>
						{/if}
					{/if}
				</div>
				<Button type="button" size="sm" onclick={onClose}>
					{t('expenses.detail.closed')}
				</Button>
			</footer>
		{/if}
	</SheetContent>
</Sheet>

{#if detail}
	<ReversalDialog
		open={reversePaymentId !== null}
		title={t('expenses.detail.reverseTitle')}
		description={t('expenses.detail.reverseHint')}
		onConfirm={confirmReverse}
		onClose={() => (reversePaymentId = null)}
	/>

	<Dialog open={voidOpen} onOpenChange={(next) => !next && closeVoidDialog()}>
		<DialogContent class="sm:max-w-md" data-slot="expense-void-dialog">
			<DialogHeader>
				<DialogTitle>{t('expenses.detail.voidTitle')}</DialogTitle>
				<DialogDescription>{t('expenses.detail.voidHint')}</DialogDescription>
			</DialogHeader>

			<form class="grid gap-4" onsubmit={submitVoid} novalidate>
				<div class="grid gap-1.5">
					<Label for="expense-void-reason">{t('expenses.detail.voidReason')}</Label>
					<textarea
						id="expense-void-reason"
						rows="3"
						maxlength={REVERSAL_REASON_MAX_LENGTH}
						value={voidReason}
						oninput={(event) => onVoidReasonInput(event.currentTarget.value)}
						disabled={voiding}
						placeholder={t('expenses.detail.voidReasonPlaceholder')}
						class="flex min-h-20 w-full rounded-md border border-input bg-transparent px-2.5 py-2 text-sm shadow-xs outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-50"
					></textarea>
					<span class="text-xs text-muted-foreground">
						{t('reversal.reasonHint', { max: REVERSAL_REASON_MAX_LENGTH })}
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
						data-testid="confirm-void-expense"
					>
						{voiding ? t('expenses.detail.voiding') : t('expenses.detail.voidConfirm')}
					</Button>
				</DialogFooter>
			</form>
		</DialogContent>
	</Dialog>
{/if}
