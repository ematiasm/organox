<script lang="ts">
	import { toast } from 'svelte-sonner';
	import {
		api,
		type PaymentMethod,
		type PayrollProfilePayment,
		type PayrollProfileSummary
	} from '$lib/api/client';
	import { describeError } from '$lib/api/errors';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Select from '$lib/components/ui/select';
	import { formatDocNumber, formatMoney, t } from '$lib/i18n/index.svelte.ts';
	import {
		MAX_PAYROLL_TENDERS,
		validatePayrollProfilePayment,
		type PayrollProfilePaymentError
	} from '$lib/payroll';

	type Props = {
		open: boolean;
		profiles: PayrollProfileSummary[];
		initialProfileId?: string | null;
		profilesError?: string | null;
		paymentMethods: PaymentMethod[];
		paymentMethodsError?: string | null;
		onClose: () => void;
		onRecorded: (result: PayrollProfilePayment) => void | Promise<void>;
	};

	let {
		open,
		profiles,
		initialProfileId = null,
		profilesError = null,
		paymentMethods,
		paymentMethodsError = null,
		onClose,
		onRecorded
	}: Props = $props();

	type TenderRow = {
		key: number;
		payment_method_id: string;
		amount: string;
		reference_number: string;
		note: string;
	};

	let profileId = $state('');
	let tenders = $state<TenderRow[]>([]);
	let applyToOpenSettlements = $state(false);
	let note = $state('');
	let idempotencyKey = $state('');
	let saving = $state(false);
	let formError = $state<string | null>(null);
	let paymentResult = $state<PayrollProfilePayment | null>(null);

	let tenderSeq = 0;

	function newIdempotencyKey(): string {
		return crypto.randomUUID();
	}

	function resetKey() {
		idempotencyKey = newIdempotencyKey();
	}

	$effect(() => {
		if (!open) return;
		profileId = initialProfileId ?? '';
		tenders = [
			{
				key: ++tenderSeq,
				payment_method_id: '',
				amount: '',
				reference_number: '',
				note: ''
			}
		];
		applyToOpenSettlements = false;
		note = '';
		formError = null;
		saving = false;
		paymentResult = null;
		idempotencyKey = newIdempotencyKey();
	});

	const selectedProfile = $derived(profiles.find((entry) => entry.id === profileId) ?? null);

	const selectedProfileLabel = $derived.by(() => {
		const found = selectedProfile;
		return found
			? `${found.display_name} · @${found.username}`
			: t('payroll.create.selectEmployee');
	});

	function methodLabel(method: PaymentMethod): string {
		return `${method.name} (${method.wallet_name})`;
	}

	function selectedMethodLabel(methodId: string): string {
		const found = paymentMethods.find((method) => method.id === methodId);
		return found ? methodLabel(found) : t('payroll.payment.selectMethod');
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
		if (tenders.length <= 1) return;
		tenders = tenders.filter((row) => row.key !== key);
		resetKey();
	}

	function errorText(error: PayrollProfilePaymentError): string {
		switch (error) {
			case 'tenders_required':
			case 'too_many_tenders':
			case 'tender_method_required':
			case 'tender_amount_required':
			case 'tender_amount_invalid':
			case 'tender_amount_positive':
				return t('payroll.payment.validation');
			case 'note_too_long':
				return t('payroll.profiles.noteTooLong');
			case 'idempotency_key_too_long':
				return t('payroll.payment.failed');
		}
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (saving) return;
		formError = null;

		if (profileId.trim() === '') {
			formError = t('payroll.create.selectEmployee');
			return;
		}
		if (idempotencyKey === '') idempotencyKey = newIdempotencyKey();

		const validation = validatePayrollProfilePayment({
			tenders: tenders.map((row) => ({
				payment_method_id: row.payment_method_id,
				amount: row.amount,
				reference_number: row.reference_number,
				note: row.note
			})),
			apply_to_open_settlements: applyToOpenSettlements,
			note,
			idempotency_key: idempotencyKey
		});
		if (!validation.ok) {
			formError = errorText(validation.error);
			return;
		}

		saving = true;
		try {
			const recorded = await api.recordPayrollProfilePayment(profileId, validation.payload);
			paymentResult = recorded;
			toast.success(t('payroll.payment.recorded'));
			try {
				await onRecorded(recorded);
			} catch {
				// The payment succeeded; a list refresh failure is non-fatal.
			}
		} catch (error) {
			formError = describeError(error);
		} finally {
			saving = false;
		}
	}
</script>

<Dialog.Root {open} onOpenChange={(next) => !next && !saving && onClose()}>
	<Dialog.Content class="max-h-[90vh] overflow-y-auto sm:max-w-2xl">
		<Dialog.Header>
			<Dialog.Title>{t('payroll.payment.advanceTitle')}</Dialog.Title>
			<Dialog.Description>{t('payroll.payment.advanceSubtitle')}</Dialog.Description>
		</Dialog.Header>

		{#if paymentResult}
			<div class="grid gap-4">
				<div class="grid gap-2 rounded-md border border-border p-3 text-sm">
					<span class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
						{t('payroll.payment.allocationsTitle')}
					</span>
					{#if paymentResult.allocations.length === 0}
						<p class="text-muted-foreground">{t('payroll.payment.allocationsEmpty')}</p>
					{:else}
						{#each paymentResult.allocations as allocation (allocation.settlement_id)}
							<div class="flex justify-between gap-2">
								<span class="font-mono text-xs">
									{formatDocNumber(
										'payroll_settlement',
										allocation.settlement_doc_number
									) ?? ''}
								</span>
								<span class="tabular-nums">
									{formatMoney(allocation.amount)}
								</span>
							</div>
						{/each}
					{/if}
					<div class="flex justify-between gap-2 border-t border-border pt-1.5">
						<span class="text-muted-foreground">{t('payroll.payment.appliedTotal')}</span>
						<span class="tabular-nums">{formatMoney(paymentResult.applied_total)}</span>
					</div>
					<div class="flex justify-between gap-2">
						<span class="text-muted-foreground">
							{t('payroll.payment.unallocatedTotal')}
						</span>
						<span class="tabular-nums">
							{formatMoney(paymentResult.unallocated_total)}
						</span>
					</div>
					<div class="flex justify-between gap-2">
						<span class="text-muted-foreground">{t('payroll.balances.advance')}</span>
						<span class="tabular-nums">{formatMoney(paymentResult.advance_credit)}</span>
					</div>
				</div>
				<Dialog.Footer>
					<Button type="button" onclick={onClose}>{t('payroll.payment.done')}</Button>
				</Dialog.Footer>
			</div>
		{:else}
			<form class="grid gap-4" onsubmit={submit}>
				{#if formError}
					<p
						role="alert"
						class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
					>
						{formError}
					</p>
				{/if}

				<div class="grid gap-1.5">
					<Label for="payroll-advance-profile">{t('payroll.payment.employee')}</Label>
					<Select.Root
						type="single"
						value={profileId}
						onValueChange={(value) => {
							profileId = value;
							resetKey();
						}}
					>
						<Select.Trigger
							id="payroll-advance-profile"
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
					{#if profilesError}
						<p role="alert" class="text-xs text-destructive">{profilesError}</p>
					{/if}
					{#if profiles.length === 0}
						<p class="text-xs text-muted-foreground">{t('payroll.profiles.empty')}</p>
					{/if}
				</div>

				{#if selectedProfile}
					<div class="grid gap-1 rounded-md border border-border p-3 text-sm">
						<div class="flex justify-between gap-2">
							<span class="text-muted-foreground">{t('payroll.balances.payable')}</span>
							<span class="tabular-nums">
								{formatMoney(selectedProfile.payable_balance)}
							</span>
						</div>
						<div class="text-muted-foreground tabular-nums">
							{t('payroll.payment.advanceCredit', {
								amount: formatMoney(selectedProfile.advance_credit)
							})}
						</div>
					</div>
				{/if}

				<div class="grid gap-2">
					<div class="flex items-center justify-between gap-2">
						<span class="text-sm font-medium">{t('payroll.payment.tenders')}</span>
						<Button
							type="button"
							variant="outline"
							size="xs"
							disabled={saving || tenders.length >= MAX_PAYROLL_TENDERS}
							onclick={addTender}
						>
							{t('payroll.payment.addTender')}
						</Button>
					</div>
					<p class="text-xs text-muted-foreground">{t('payroll.payment.tendersHint')}</p>
					{#if paymentMethodsError}
						<p role="alert" class="text-xs text-destructive">{paymentMethodsError}</p>
					{/if}
					{#each tenders as row (row.key)}
						<div class="grid gap-2 rounded-md border border-border p-2.5">
							<div class="grid gap-2 sm:grid-cols-2">
								<div class="grid gap-1.5">
									<Label for={`payroll-advance-tender-method-${row.key}`}>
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
											id={`payroll-advance-tender-method-${row.key}`}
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
									<Label for={`payroll-advance-tender-amount-${row.key}`}>
										{t('payroll.payment.amount')}
									</Label>
									<Input
										id={`payroll-advance-tender-amount-${row.key}`}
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
									<Label for={`payroll-advance-tender-reference-${row.key}`}>
										{t('payroll.payment.reference')}
									</Label>
									<Input
										id={`payroll-advance-tender-reference-${row.key}`}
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
									<Label for={`payroll-advance-tender-note-${row.key}`}>
										{t('payroll.payment.tenderNote')}
									</Label>
									<Input
										id={`payroll-advance-tender-note-${row.key}`}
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
							{#if tenders.length > 1}
								<div class="flex justify-end">
									<Button
										type="button"
										variant="ghost"
										size="xs"
										disabled={saving}
										onclick={() => removeTender(row.key)}
									>
										{t('payroll.payment.removeTender')}
									</Button>
								</div>
							{/if}
						</div>
					{/each}
				</div>

				<div class="grid gap-1.5">
					<label class="flex items-center gap-2 text-sm font-medium">
						<input
							type="checkbox"
							class="size-4 accent-primary"
							checked={applyToOpenSettlements}
							onchange={(event) => {
								applyToOpenSettlements = event.currentTarget.checked;
								resetKey();
							}}
							disabled={saving}
						/>
						<span>{t('payroll.payment.applyToOpenSettlements')}</span>
					</label>
					<p class="text-xs text-muted-foreground">
						{t('payroll.payment.applyToOpenSettlementsHint')}
					</p>
				</div>

				<div class="grid gap-1.5">
					<Label for="payroll-advance-note">{t('payroll.payment.note')}</Label>
					<Input
						id="payroll-advance-note"
						type="text"
						autocomplete="off"
						placeholder={t('payroll.payment.notePlaceholder')}
						value={note}
						oninput={(event) => {
							note = event.currentTarget.value;
							resetKey();
						}}
						disabled={saving}
					/>
				</div>

				<Dialog.Footer>
					<Button type="button" variant="outline" disabled={saving} onclick={onClose}>
						{t('common.cancel')}
					</Button>
					<Button type="submit" disabled={saving || profiles.length === 0}>
						{saving ? t('payroll.payment.submitting') : t('payroll.payment.submit')}
					</Button>
				</Dialog.Footer>
			</form>
		{/if}
	</Dialog.Content>
</Dialog.Root>
