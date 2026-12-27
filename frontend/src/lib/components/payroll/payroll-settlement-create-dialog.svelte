<script lang="ts">
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import {
		api,
		type CreatePayrollSettlementRequest,
		type PayrollProfileSummary,
		type PayrollSettlement,
		type PayrollSettlementItemKind,
		type PaymentMethod
	} from '$lib/api/client';
	import { describeError } from '$lib/api/errors';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Select from '$lib/components/ui/select';
	import { todayInTimezone } from '$lib/dates';
	import { payrollSettlementItemKindLabel } from '$lib/i18n/enums.ts';
	import { formatDocNumber, formatMoney, t } from '$lib/i18n/index.svelte.ts';
	import { parseCents } from '$lib/money';
	import {
		MAX_PAYROLL_TENDERS,
		PAYROLL_SETTLEMENT_ITEM_KINDS,
		calculatePayrollSettlementTotals,
		parsePayrollSettlementItemKind,
		validatePayrollSettlementForm,
		validatePayrollTenders,
		type PayrollSettlementFormDraft,
		type PayrollSettlementFormError
	} from '$lib/payroll';
	import { currentTimezone } from '$lib/settings.svelte.ts';

	type Props = {
		open: boolean;
		profiles: PayrollProfileSummary[];
		profilesError?: string | null;
		paymentMethods: PaymentMethod[];
		paymentMethodsError?: string | null;
		onClose: () => void;
		onCreated: (settlement: PayrollSettlement) => void | Promise<void>;
	};

	let {
		open,
		profiles,
		profilesError = null,
		paymentMethods,
		paymentMethodsError = null,
		onClose,
		onCreated
	}: Props = $props();

	type AdjustmentRow = {
		key: number;
		kind: PayrollSettlementItemKind;
		label: string;
		amount: string;
	};

	type TenderRow = {
		key: number;
		payment_method_id: string;
		amount: string;
		reference_number: string;
		note: string;
	};

	let profileId = $state('');
	let periodStart = $state('');
	let periodEnd = $state('');
	let settlementDate = $state('');
	let dueDate = $state('');
	let baseAmount = $state('');
	let adjustments = $state<AdjustmentRow[]>([]);
	let applyAdvances = $state(true);
	let tenders = $state<TenderRow[]>([]);
	let note = $state('');
	let idempotencyKey = $state('');
	let saving = $state(false);
	let formError = $state<string | null>(null);

	let adjustmentSeq = 0;
	let tenderSeq = 0;

	function newIdempotencyKey(): string {
		return crypto.randomUUID();
	}

	function resetKey() {
		idempotencyKey = newIdempotencyKey();
	}

	$effect(() => {
		if (!open) return;
		profileId = '';
		periodStart = '';
		periodEnd = '';
		settlementDate = untrack(() => todayInTimezone(currentTimezone()));
		dueDate = '';
		baseAmount = '';
		adjustments = [];
		applyAdvances = true;
		tenders = [];
		note = '';
		formError = null;
		saving = false;
		idempotencyKey = newIdempotencyKey();
	});

	const selectedProfile = $derived(profiles.find((entry) => entry.id === profileId) ?? null);

	const selectedProfileLabel = $derived.by(() => {
		const found = selectedProfile;
		return found
			? `${found.display_name} · @${found.username}`
			: t('payroll.create.selectEmployee');
	});

	const effectiveBase = $derived.by(() => {
		if (baseAmount.trim() !== '') return baseAmount;
		return selectedProfile?.base_salary ?? '';
	});

	const totalsPreview = $derived(
		calculatePayrollSettlementTotals(
			effectiveBase,
			adjustments.map((row) => ({ kind: row.kind, amount: row.amount }))
		)
	);

	const netPreviewCents = $derived.by(() => {
		if (!totalsPreview) return null;
		return parseCents(totalsPreview.netTotal);
	});

	const advanceCreditCents = $derived.by(() => {
		if (!selectedProfile) return 0n;
		const parsed = parseCents(selectedProfile.advance_credit);
		return parsed !== null && parsed > 0n ? parsed : 0n;
	});

	const advanceAppliedCents = $derived.by(() => {
		if (!applyAdvances || netPreviewCents === null || netPreviewCents <= 0n) return 0n;
		return netPreviewCents < advanceCreditCents ? netPreviewCents : advanceCreditCents;
	});

	const remainingAfterAdvancesCents = $derived.by(() => {
		if (netPreviewCents === null || netPreviewCents <= 0n) return null;
		return netPreviewCents - advanceAppliedCents;
	});

	const tenderTotalCents = $derived.by(() => {
		const validation = validatePayrollTenders(
			tenders.map((row) => ({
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
		if (remainingAfterAdvancesCents === null || tenderTotalCents === null) return null;
		return remainingAfterAdvancesCents - tenderTotalCents;
	});

	function setProfile(value: string) {
		profileId = value;
		const found = profiles.find((entry) => entry.id === value);
		baseAmount = found ? found.base_salary : '';
		resetKey();
	}

	function methodLabel(method: PaymentMethod): string {
		return `${method.name} (${method.wallet_name})`;
	}

	function selectedMethodLabel(methodId: string): string {
		const found = paymentMethods.find((method) => method.id === methodId);
		return found ? methodLabel(found) : t('payroll.create.selectMethod');
	}

	function addAdjustment() {
		adjustments = [
			...adjustments,
			{ key: ++adjustmentSeq, kind: 'addition', label: '', amount: '' }
		];
		resetKey();
	}

	function updateAdjustment(key: number, patch: Partial<Omit<AdjustmentRow, 'key'>>) {
		adjustments = adjustments.map((row) => (row.key === key ? { ...row, ...patch } : row));
		resetKey();
	}

	function removeAdjustment(key: number) {
		adjustments = adjustments.filter((row) => row.key !== key);
		resetKey();
	}

	function addTender() {
		if (tenders.length >= MAX_PAYROLL_TENDERS) return;
		tenders = [
			...tenders,
			{
				key: ++tenderSeq,
				payment_method_id: '',
				amount: '',
				reference_number: '',
				note: ''
			}
		];
		resetKey();
	}

	function updateTender(key: number, patch: Partial<Omit<TenderRow, 'key'>>) {
		tenders = tenders.map((row) => (row.key === key ? { ...row, ...patch } : row));
		resetKey();
	}

	function removeTender(key: number) {
		tenders = tenders.filter((row) => row.key !== key);
		resetKey();
	}

	function buildDraft(): PayrollSettlementFormDraft {
		return {
			payroll_profile_id: profileId,
			period_start: periodStart,
			period_end: periodEnd,
			settlement_date: settlementDate,
			due_date: dueDate,
			base_amount: baseAmount,
			items: adjustments.map((row) => ({
				kind: row.kind,
				label: row.label,
				amount: row.amount
			})),
			note,
			apply_advances: applyAdvances,
			tenders: tenders.map((row) => ({
				payment_method_id: row.payment_method_id,
				amount: row.amount,
				reference_number: row.reference_number,
				note: row.note
			})),
			idempotency_key: idempotencyKey
		};
	}

	function errorText(error: PayrollSettlementFormError): string {
		switch (error) {
			case 'profile_required':
			case 'period_start_required':
			case 'period_end_required':
			case 'period_date_invalid':
			case 'period_reversed':
				return t('payroll.create.validationRequired');
			case 'settlement_date_invalid':
			case 'due_date_invalid':
			case 'due_before_settlement':
				return t('payroll.create.validationDates');
			case 'base_amount_required':
			case 'base_amount_invalid':
			case 'base_amount_negative':
			case 'item_label_required':
			case 'item_label_too_long':
			case 'item_amount_required':
			case 'item_amount_invalid':
			case 'item_amount_not_positive':
			case 'net_total_not_positive':
			case 'advance_credit_invalid':
				return t('payroll.create.validationAmounts');
			case 'note_too_long':
				return t('payroll.profiles.noteTooLong');
			case 'too_many_tenders':
			case 'tender_method_required':
			case 'tender_amount_required':
			case 'tender_amount_invalid':
			case 'tender_amount_positive':
			case 'tenders_exceed_remaining':
				return t('payroll.create.validationTenders');
			default:
				return t('payroll.create.failed');
		}
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (saving) return;
		formError = null;

		if (idempotencyKey === '') idempotencyKey = newIdempotencyKey();

		const validation = validatePayrollSettlementForm(buildDraft(), {
			profile_base_salary: selectedProfile?.base_salary ?? undefined,
			advance_credit: selectedProfile?.advance_credit ?? undefined
		});
		if (!validation.ok) {
			formError = errorText(validation.error);
			return;
		}

		const payload: CreatePayrollSettlementRequest = validation.payload;
		saving = true;
		try {
			const created = await api.createPayrollSettlement(payload);
			const docNumber = formatDocNumber('payroll_settlement', created.doc_number) ?? '';
			toast.success(t('payroll.create.created', { docNumber }));
			await onCreated(created);
			onClose();
		} catch (error) {
			formError = describeError(error);
		} finally {
			saving = false;
		}
	}
</script>

<Dialog.Root {open} onOpenChange={(next) => !next && !saving && onClose()}>
	<Dialog.Content class="max-h-[90vh] overflow-y-auto sm:max-w-3xl">
		<Dialog.Header>
			<Dialog.Title>{t('payroll.create.title')}</Dialog.Title>
			<Dialog.Description>{t('payroll.create.subtitle')}</Dialog.Description>
		</Dialog.Header>

		<form class="grid gap-4" onsubmit={submit}>
			{#if formError}
				<p
					role="alert"
					class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
				>
					{formError}
				</p>
			{/if}
			{#if profilesError}
				<p role="alert" class="text-xs text-destructive">{profilesError}</p>
			{/if}

			<div class="grid gap-4 sm:grid-cols-2">
				<div class="grid gap-1.5 sm:col-span-2">
					<Label for="payroll-settlement-profile">{t('payroll.create.employee')}</Label>
					<Select.Root type="single" value={profileId} onValueChange={setProfile}>
						<Select.Trigger
							id="payroll-settlement-profile"
							class="w-full"
							disabled={saving || profiles.length === 0}
						>
							{selectedProfileLabel}
						</Select.Trigger>
						<Select.Content>
							{#each profiles as profile (profile.id)}
								<Select.Item
									value={profile.id}
									label={`${profile.display_name} · @${profile.username}`}
								/>
							{/each}
						</Select.Content>
					</Select.Root>
					{#if profiles.length === 0}
						<p class="text-xs text-muted-foreground">{t('payroll.create.noEmployees')}</p>
					{:else if selectedProfile}
						<p class="text-xs text-muted-foreground tabular-nums">
							{t('payroll.create.advanceAvailable', {
								amount: formatMoney(selectedProfile.advance_credit)
							})}
						</p>
					{/if}
				</div>

				<div class="grid gap-1.5">
					<Label for="payroll-settlement-period-start">{t('payroll.create.periodStart')}</Label>
					<Input
						id="payroll-settlement-period-start"
						type="date"
						aria-required="true"
						value={periodStart}
						oninput={(event) => {
							periodStart = event.currentTarget.value;
							resetKey();
						}}
						disabled={saving}
					/>
				</div>

				<div class="grid gap-1.5">
					<Label for="payroll-settlement-period-end">{t('payroll.create.periodEnd')}</Label>
					<Input
						id="payroll-settlement-period-end"
						type="date"
						aria-required="true"
						value={periodEnd}
						oninput={(event) => {
							periodEnd = event.currentTarget.value;
							resetKey();
						}}
						disabled={saving}
					/>
				</div>

				<div class="grid gap-1.5">
					<Label for="payroll-settlement-date">{t('payroll.create.settlementDate')}</Label>
					<Input
						id="payroll-settlement-date"
						type="date"
						value={settlementDate}
						oninput={(event) => {
							settlementDate = event.currentTarget.value;
							resetKey();
						}}
						disabled={saving}
					/>
					<p class="text-xs text-muted-foreground">{t('payroll.create.settlementDateHint')}</p>
				</div>

				<div class="grid gap-1.5">
					<Label for="payroll-settlement-due-date">{t('payroll.create.dueDate')}</Label>
					<Input
						id="payroll-settlement-due-date"
						type="date"
						value={dueDate}
						oninput={(event) => {
							dueDate = event.currentTarget.value;
							resetKey();
						}}
						disabled={saving}
					/>
				</div>

				<div class="grid gap-1.5 sm:col-span-2 sm:max-w-xs">
					<Label for="payroll-settlement-base">{t('payroll.create.baseAmount')}</Label>
					<Input
						id="payroll-settlement-base"
						type="text"
						inputmode="decimal"
						class="text-right tabular-nums"
						placeholder="0.00"
						value={baseAmount}
						oninput={(event) => {
							baseAmount = event.currentTarget.value;
							resetKey();
						}}
						disabled={saving}
					/>
					<p class="text-xs text-muted-foreground">{t('payroll.create.baseAmountHint')}</p>
				</div>

				<div class="grid gap-2 sm:col-span-2">
					<div class="flex items-center justify-between gap-2">
						<span class="text-sm font-medium">{t('payroll.create.adjustments')}</span>
						<Button
							type="button"
							variant="outline"
							size="xs"
							disabled={saving}
							onclick={addAdjustment}
						>
							{t('payroll.create.addAdjustment')}
						</Button>
					</div>
					<p class="text-xs text-muted-foreground">{t('payroll.create.adjustmentsHint')}</p>
					{#if adjustments.length === 0}
						<p class="text-sm text-muted-foreground">{t('payroll.create.adjustmentsEmpty')}</p>
					{:else}
						{#each adjustments as row (row.key)}
							<div class="grid gap-2 rounded-md border border-border p-2.5 sm:grid-cols-12">
								<div class="grid gap-1.5 sm:col-span-3">
									<Label for={`payroll-adjustment-kind-${row.key}`}>
										{t('payroll.create.adjustmentKind')}
									</Label>
									<Select.Root
										type="single"
										value={row.kind}
										onValueChange={(value) =>
											updateAdjustment(row.key, {
												kind:
													parsePayrollSettlementItemKind(value) ?? row.kind
											})}
									>
										<Select.Trigger
											id={`payroll-adjustment-kind-${row.key}`}
											class="w-full"
											disabled={saving}
										>
											{t(payrollSettlementItemKindLabel(row.kind))}
										</Select.Trigger>
										<Select.Content>
											{#each PAYROLL_SETTLEMENT_ITEM_KINDS as kind (kind)}
												<Select.Item
													value={kind}
													label={t(payrollSettlementItemKindLabel(kind))}
												/>
											{/each}
										</Select.Content>
									</Select.Root>
								</div>
								<div class="grid gap-1.5 sm:col-span-5">
									<Label for={`payroll-adjustment-label-${row.key}`}>
										{t('payroll.create.adjustmentLabel')}
									</Label>
									<Input
										id={`payroll-adjustment-label-${row.key}`}
										type="text"
										autocomplete="off"
										placeholder={t('payroll.create.adjustmentLabelPlaceholder')}
										value={row.label}
										oninput={(event) =>
											updateAdjustment(row.key, {
												label: event.currentTarget.value
											})}
										disabled={saving}
									/>
								</div>
								<div class="grid gap-1.5 sm:col-span-3">
									<Label for={`payroll-adjustment-amount-${row.key}`}>
										{t('payroll.create.adjustmentAmount')}
									</Label>
									<Input
										id={`payroll-adjustment-amount-${row.key}`}
										type="text"
										inputmode="decimal"
										class="text-right tabular-nums"
										placeholder="0.00"
										value={row.amount}
										oninput={(event) =>
											updateAdjustment(row.key, {
												amount: event.currentTarget.value
											})}
										disabled={saving}
									/>
								</div>
								<div class="flex items-end justify-end sm:col-span-1">
									<Button
										type="button"
										variant="ghost"
										size="xs"
										disabled={saving}
										onclick={() => removeAdjustment(row.key)}
									>
										{t('payroll.create.removeAdjustment')}
									</Button>
								</div>
							</div>
						{/each}
					{/if}
				</div>

				<div class="grid gap-1.5 rounded-md border border-border p-3 text-sm sm:col-span-2">
					<span class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
						{t('payroll.create.totals')}
					</span>
					<div class="flex justify-between gap-2">
						<span class="text-muted-foreground">{t('payroll.table.base')}</span>
						<span class="tabular-nums">
							{totalsPreview ? formatMoney(totalsPreview.base) : t('common.none')}
						</span>
					</div>
					<div class="flex justify-between gap-2">
						<span class="text-muted-foreground">{t('payroll.create.additionsTotal')}</span>
						<span class="tabular-nums">
							{totalsPreview ? formatMoney(totalsPreview.additionsTotal) : t('common.none')}
						</span>
					</div>
					<div class="flex justify-between gap-2">
						<span class="text-muted-foreground">{t('payroll.create.deductionsTotal')}</span>
						<span class="tabular-nums">
							{totalsPreview ? formatMoney(totalsPreview.deductionsTotal) : t('common.none')}
						</span>
					</div>
					<div class="flex justify-between gap-2 border-t border-border pt-1.5 font-medium">
						<span>{t('payroll.create.netTotal')}</span>
						<span class="tabular-nums">
							{totalsPreview ? formatMoney(totalsPreview.netTotal) : t('common.none')}
						</span>
					</div>
					<div class="flex justify-between gap-2 text-muted-foreground">
						<span>
							{t('payroll.create.advanceAppliedPreview', {
								amount: formatMoney(advanceAppliedCents)
							})}
						</span>
					</div>
					<div class="flex justify-between gap-2 text-muted-foreground">
						<span>
							{t('payroll.create.remainingAfterAdvances', {
								amount:
									remainingAfterAdvancesCents === null
										? t('common.none')
										: formatMoney(remainingAfterAdvancesCents)
							})}
						</span>
					</div>
					<div class="flex justify-between gap-2 text-muted-foreground">
						<span>
							{t('payroll.create.remainingAfterTenders', {
								amount:
									remainingAfterTendersCents === null
										? t('common.none')
										: formatMoney(remainingAfterTendersCents)
							})}
						</span>
					</div>
				</div>

				<div class="grid gap-2 sm:col-span-2">
					<label class="flex items-center gap-2 text-sm font-medium">
						<input
							type="checkbox"
							class="size-4 accent-primary"
							checked={applyAdvances}
							onchange={(event) => {
								applyAdvances = event.currentTarget.checked;
								resetKey();
							}}
							disabled={saving}
						/>
						<span>{t('payroll.create.applyAdvances')}</span>
					</label>
					<p class="text-xs text-muted-foreground">{t('payroll.create.applyAdvancesHint')}</p>
				</div>

				<div class="grid gap-2 sm:col-span-2">
					<div class="flex items-center justify-between gap-2">
						<span class="text-sm font-medium">{t('payroll.create.tenders')}</span>
						<Button
							type="button"
							variant="outline"
							size="xs"
							disabled={saving || tenders.length >= MAX_PAYROLL_TENDERS}
							onclick={addTender}
						>
							{t('payroll.create.addTender')}
						</Button>
					</div>
					<p class="text-xs text-muted-foreground">{t('payroll.create.tendersHint')}</p>
					{#if paymentMethodsError}
						<p role="alert" class="text-xs text-destructive">{paymentMethodsError}</p>
					{/if}
					{#if tenders.length === 0}
						<p class="text-sm text-muted-foreground">{t('payroll.create.tendersEmpty')}</p>
					{:else}
						{#each tenders as row (row.key)}
							<div class="grid gap-2 rounded-md border border-border p-2.5">
								<div class="grid gap-2 sm:grid-cols-2">
									<div class="grid gap-1.5">
										<Label for={`payroll-settlement-tender-method-${row.key}`}>
											{t('payroll.create.paymentMethod')}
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
												id={`payroll-settlement-tender-method-${row.key}`}
												class="w-full"
												disabled={saving}
											>
												{selectedMethodLabel(row.payment_method_id)}
											</Select.Trigger>
											<Select.Content>
												{#each paymentMethods as method (method.id)}
													<Select.Item
														value={method.id}
														label={methodLabel(method)}
													/>
												{/each}
											</Select.Content>
										</Select.Root>
									</div>
									<div class="grid gap-1.5">
										<Label for={`payroll-settlement-tender-amount-${row.key}`}>
											{t('payroll.create.amount')}
										</Label>
										<Input
											id={`payroll-settlement-tender-amount-${row.key}`}
											type="text"
											inputmode="decimal"
											class="text-right tabular-nums"
											placeholder="0.00"
											value={row.amount}
											oninput={(event) =>
												updateTender(row.key, {
													amount: event.currentTarget.value
												})}
											disabled={saving}
										/>
									</div>
									<div class="grid gap-1.5">
										<Label for={`payroll-settlement-tender-reference-${row.key}`}>
											{t('payroll.create.reference')}
										</Label>
										<Input
											id={`payroll-settlement-tender-reference-${row.key}`}
											type="text"
											autocomplete="off"
											value={row.reference_number}
											oninput={(event) =>
												updateTender(row.key, {
													reference_number: event.currentTarget.value
												})}
											disabled={saving}
										/>
									</div>
									<div class="grid gap-1.5">
										<Label for={`payroll-settlement-tender-note-${row.key}`}>
											{t('payroll.create.tenderNote')}
										</Label>
										<Input
											id={`payroll-settlement-tender-note-${row.key}`}
											type="text"
											autocomplete="off"
											value={row.note}
											oninput={(event) =>
												updateTender(row.key, {
													note: event.currentTarget.value
												})}
											disabled={saving}
										/>
									</div>
								</div>
								<div class="flex justify-end">
									<Button
										type="button"
										variant="ghost"
										size="xs"
										disabled={saving}
										onclick={() => removeTender(row.key)}
									>
										{t('payroll.create.removeTender')}
									</Button>
								</div>
							</div>
						{/each}
					{/if}
				</div>

				<div class="grid gap-1.5 sm:col-span-2">
					<Label for="payroll-settlement-note">{t('payroll.create.note')}</Label>
					<Input
						id="payroll-settlement-note"
						type="text"
						autocomplete="off"
						placeholder={t('payroll.create.notePlaceholder')}
						value={note}
						oninput={(event) => {
							note = event.currentTarget.value;
							resetKey();
						}}
						disabled={saving}
					/>
				</div>
			</div>

			<Dialog.Footer>
				<Button type="button" variant="outline" disabled={saving} onclick={onClose}>
					{t('common.cancel')}
				</Button>
				<Button type="submit" disabled={saving || profiles.length === 0}>
					{saving ? t('payroll.create.submitting') : t('payroll.create.submit')}
				</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
