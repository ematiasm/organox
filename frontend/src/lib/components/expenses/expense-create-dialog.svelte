<script lang="ts">
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import {
		api,
		type CreateExpenseInput,
		type Expense,
		type ExpenseCategory,
		type ExpenseDocumentType,
		type ExpenseTenderInput,
		type PaymentMethod
	} from '$lib/api/client';
	import { describeError } from '$lib/api/errors';
	import PartyPicker from '$lib/components/party-picker.svelte';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Select from '$lib/components/ui/select';
	import { todayInTimezone } from '$lib/dates';
	import { validateExpenseTenders } from '$lib/expenses';
	import { EXPENSE_DOCUMENT_TYPE_LABEL, labelKey } from '$lib/i18n/enums.ts';
	import { formatDocNumber, t } from '$lib/i18n/index.svelte.ts';
	import { formatCents, parseCents } from '$lib/money';
	import { currentTimezone } from '$lib/settings.svelte.ts';

	type Props = {
		open: boolean;
		categories: ExpenseCategory[];
		categoriesError?: string | null;
		paymentMethods: PaymentMethod[];
		paymentMethodsError?: string | null;
		onClose: () => void;
		onCreated: (expense: Expense) => void | Promise<void>;
	};

	let {
		open,
		categories,
		categoriesError = null,
		paymentMethods,
		paymentMethodsError = null,
		onClose,
		onCreated
	}: Props = $props();

	const DOCUMENT_TYPES: readonly ExpenseDocumentType[] = [
		'invoice',
		'receipt',
		'ticket',
		'tax_bill',
		'other'
	];

	type PaymentMode = 'later' | 'now';
	type TenderRow = {
		key: number;
		payment_method_id: string;
		amount: string;
		reference_number: string;
		note: string;
	};

	let categoryId = $state('');
	let payeeName = $state('');
	let description = $state('');
	let documentType = $state<ExpenseDocumentType>('invoice');
	let expenseDate = $state('');
	let dueDate = $state('');
	let supplierId = $state<string | null>(null);
	let supplierSelection = $state<{ id: string; name: string } | null>(null);
	let supplierBusy = $state(false);
	let externalReference = $state('');
	let note = $state('');
	let total = $state('');
	let paymentMode = $state<PaymentMode>('later');
	let tenders = $state<TenderRow[]>([]);
	let idempotencyKey = $state('');
	let saving = $state(false);
	let formError = $state<string | null>(null);

	let supplierRequestSeq = 0;
	let tenderSeq = 0;

	function newIdempotencyKey(): string {
		return crypto.randomUUID();
	}

	function resetKey() {
		idempotencyKey = newIdempotencyKey();
	}

	$effect(() => {
		if (!open) return;
		supplierRequestSeq += 1;
		categoryId = '';
		payeeName = '';
		description = '';
		documentType = 'invoice';
		expenseDate = untrack(() => todayInTimezone(currentTimezone()));
		dueDate = '';
		supplierId = null;
		supplierSelection = null;
		supplierBusy = false;
		externalReference = '';
		note = '';
		total = '';
		paymentMode = 'later';
		tenders = [];
		formError = null;
		saving = false;
		idempotencyKey = newIdempotencyKey();
	});

	const selectedCategoryLabel = $derived.by(() => {
		const found = categories.find((category) => category.id === categoryId);
		return found ? found.name : t('expenses.create.selectCategory');
	});

	const selectedDocumentTypeLabel = $derived(
		t(
			labelKey(EXPENSE_DOCUMENT_TYPE_LABEL, documentType) ??
				'enums.expenseDocumentType.invoice'
		)
	);

	function methodLabel(method: PaymentMethod): string {
		return `${method.name} (${method.wallet_name})`;
	}

	function selectedMethodLabel(methodId: string): string {
		const found = paymentMethods.find((method) => method.id === methodId);
		return found ? methodLabel(found) : t('expenses.create.selectMethod');
	}

	function setCategory(value: string) {
		categoryId = value;
		resetKey();
	}

	function setDocumentType(value: string) {
		documentType = value as ExpenseDocumentType;
		resetKey();
	}

	function setPaymentMode(mode: PaymentMode) {
		if (paymentMode === mode) return;
		paymentMode = mode;
		resetKey();
		if (mode === 'now' && tenders.length === 0) {
			tenders = [
				{
					key: ++tenderSeq,
					payment_method_id: '',
					amount: total.trim(),
					reference_number: '',
					note: ''
				}
			];
		}
	}

	function addTender() {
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

	async function onSupplierPick(nextId: string | null) {
		resetKey();
		const seq = ++supplierRequestSeq;
		if (nextId === null) {
			supplierId = null;
			supplierSelection = null;
			supplierBusy = false;
			return;
		}
		supplierBusy = true;
		formError = null;
		try {
			const supplier = await api.getSupplier(nextId);
			if (seq !== supplierRequestSeq) return;
			supplierId = supplier.id;
			supplierSelection = { id: supplier.id, name: supplier.name };
			if (payeeName.trim() === '') payeeName = supplier.name;
		} catch (error) {
			if (seq !== supplierRequestSeq) return;
			formError = describeError(error);
		} finally {
			if (seq === supplierRequestSeq) supplierBusy = false;
		}
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (saving) return;
		formError = null;

		if (
			categoryId === '' ||
			payeeName.trim() === '' ||
			description.trim() === '' ||
			expenseDate.trim() === ''
		) {
			formError = t('expenses.create.validationRequired');
			return;
		}

		const totalCents = parseCents(total.trim());
		if (totalCents === null || totalCents <= 0n) {
			formError = t('expenses.create.validationTotal');
			return;
		}

		let payments: ExpenseTenderInput[] = [];
		if (paymentMode === 'now') {
			const validation = validateExpenseTenders(
				tenders.map((row) => ({
					payment_method_id: row.payment_method_id,
					amount: row.amount,
					reference_number: row.reference_number,
					note: row.note
				})),
				totalCents,
				{ required: true }
			);
			if (!validation.ok) {
				formError = t('expenses.create.validationTenders');
				return;
			}
			payments = validation.tenders;
		}

		if (idempotencyKey === '') idempotencyKey = newIdempotencyKey();

		const payload: CreateExpenseInput = {
			category_id: categoryId,
			payee_name: payeeName.trim(),
			description: description.trim(),
			document_type: documentType,
			expense_date: expenseDate,
			due_date: dueDate.trim() === '' ? null : dueDate.trim(),
			supplier_id: supplierId,
			external_reference: externalReference.trim() === '' ? null : externalReference.trim(),
			note: note.trim() === '' ? null : note.trim(),
			total: formatCents(totalCents),
			payments,
			idempotency_key: idempotencyKey
		};

		saving = true;
		try {
			const created = await api.createExpense(payload);
			const docNumber = formatDocNumber('expense', created.doc_number) ?? '';
			toast.success(t('expenses.create.created', { docNumber }));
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
	<Dialog.Content class="max-h-[90vh] overflow-y-auto sm:max-w-2xl">
		<Dialog.Header>
			<Dialog.Title>{t('expenses.create.title')}</Dialog.Title>
			<Dialog.Description>{t('expenses.create.subtitle')}</Dialog.Description>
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
			{#if categoriesError}
				<p
					role="alert"
					class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
				>
					{categoriesError}
				</p>
			{/if}

			<div class="grid gap-4 sm:grid-cols-2">
				<div class="grid gap-1.5">
					<Label for="expense-create-category">{t('expenses.create.category')}</Label>
					<Select.Root type="single" value={categoryId} onValueChange={setCategory}>
						<Select.Trigger
							id="expense-create-category"
							class="w-full"
							disabled={saving}
						>
							{selectedCategoryLabel}
						</Select.Trigger>
						<Select.Content>
							{#each categories as category (category.id)}
								<Select.Item value={category.id} label={category.name} />
							{/each}
						</Select.Content>
					</Select.Root>
				</div>

				<div class="grid gap-1.5">
					<Label for="expense-create-document-type">{t('expenses.create.documentType')}</Label>
					<Select.Root type="single" value={documentType} onValueChange={setDocumentType}>
						<Select.Trigger
							id="expense-create-document-type"
							class="w-full"
							disabled={saving}
						>
							{selectedDocumentTypeLabel}
						</Select.Trigger>
						<Select.Content>
							{#each DOCUMENT_TYPES as type (type)}
								<Select.Item
									value={type}
									label={t(
										labelKey(EXPENSE_DOCUMENT_TYPE_LABEL, type) ??
											'enums.expenseDocumentType.invoice'
									)}
								/>
							{/each}
						</Select.Content>
					</Select.Root>
				</div>

				<div class="grid gap-1.5">
					<Label for="expense-create-payee">{t('expenses.create.payee')}</Label>
					<Input
						id="expense-create-payee"
						type="text"
						autocomplete="off"
						aria-required="true"
						placeholder={t('expenses.create.payeePlaceholder')}
						value={payeeName}
						oninput={(event) => {
							payeeName = event.currentTarget.value;
							resetKey();
						}}
						disabled={saving}
					/>
				</div>

				<div class="grid gap-1.5">
					<PartyPicker
						party="supplier"
						id="expense-create-supplier"
						label={t('expenses.create.supplier')}
						selected={supplierSelection}
						disabled={saving || supplierBusy}
						onPick={onSupplierPick}
					/>
				</div>

				<div class="grid gap-1.5 sm:col-span-2">
					<Label for="expense-create-description">{t('expenses.create.description')}</Label>
					<Input
						id="expense-create-description"
						type="text"
						autocomplete="off"
						aria-required="true"
						placeholder={t('expenses.create.descriptionPlaceholder')}
						value={description}
						oninput={(event) => {
							description = event.currentTarget.value;
							resetKey();
						}}
						disabled={saving}
					/>
				</div>

				<div class="grid gap-1.5">
					<Label for="expense-create-expense-date">{t('expenses.create.expenseDate')}</Label>
					<Input
						id="expense-create-expense-date"
						type="date"
						aria-required="true"
						value={expenseDate}
						oninput={(event) => {
							expenseDate = event.currentTarget.value;
							resetKey();
						}}
						disabled={saving}
					/>
				</div>

				<div class="grid gap-1.5">
					<Label for="expense-create-due-date">{t('expenses.create.dueDate')}</Label>
					<Input
						id="expense-create-due-date"
						type="date"
						value={dueDate}
						oninput={(event) => {
							dueDate = event.currentTarget.value;
							resetKey();
						}}
						disabled={saving}
					/>
				</div>

				<div class="grid gap-1.5">
					<Label for="expense-create-total">{t('expenses.create.total')}</Label>
					<Input
						id="expense-create-total"
						type="text"
						inputmode="decimal"
						class="text-right tabular-nums"
						placeholder="0.00"
						aria-required="true"
						value={total}
						oninput={(event) => {
							total = event.currentTarget.value;
							resetKey();
						}}
						disabled={saving}
					/>
					<p class="text-xs text-muted-foreground">{t('expenses.create.totalHint')}</p>
				</div>

				<div class="grid gap-1.5">
					<Label for="expense-create-external-reference">
						{t('expenses.create.externalReference')}
					</Label>
					<Input
						id="expense-create-external-reference"
						type="text"
						autocomplete="off"
						placeholder={t('expenses.create.externalReferencePlaceholder')}
						value={externalReference}
						oninput={(event) => {
							externalReference = event.currentTarget.value;
							resetKey();
						}}
						disabled={saving}
					/>
				</div>

				<div class="grid gap-1.5 sm:col-span-2">
					<Label for="expense-create-note">{t('expenses.create.note')}</Label>
					<Input
						id="expense-create-note"
						type="text"
						autocomplete="off"
						placeholder={t('expenses.create.notePlaceholder')}
						value={note}
						oninput={(event) => {
							note = event.currentTarget.value;
							resetKey();
						}}
						disabled={saving}
					/>
				</div>

				<div class="grid gap-2 sm:col-span-2">
					<span class="text-sm font-medium">{t('expenses.create.paymentTiming')}</span>
					<div
						class="flex flex-wrap gap-2"
						role="group"
						aria-label={t('expenses.create.paymentTiming')}
					>
						<Button
							type="button"
							size="sm"
							variant={paymentMode === 'later' ? 'default' : 'outline'}
							aria-pressed={paymentMode === 'later'}
							disabled={saving}
							onclick={() => setPaymentMode('later')}
						>
							{t('expenses.create.payLater')}
						</Button>
						<Button
							type="button"
							size="sm"
							variant={paymentMode === 'now' ? 'default' : 'outline'}
							aria-pressed={paymentMode === 'now'}
							disabled={saving}
							onclick={() => setPaymentMode('now')}
						>
							{t('expenses.create.payNow')}
						</Button>
					</div>
					<p class="text-xs text-muted-foreground">
						{paymentMode === 'later'
							? t('expenses.create.payLaterHint')
							: t('expenses.create.payNowHint')}
					</p>
					{#if paymentMethodsError}
						<p role="alert" class="text-xs text-destructive">{paymentMethodsError}</p>
					{/if}
				</div>

				{#if paymentMode === 'now'}
					<div class="grid gap-2 sm:col-span-2">
						<div class="flex items-center justify-between gap-2">
							<span class="text-sm font-medium">{t('expenses.create.tenders')}</span>
							<Button
								type="button"
								variant="outline"
								size="xs"
								disabled={saving}
								onclick={addTender}
							>
								{t('expenses.create.addTender')}
							</Button>
						</div>
						<p class="text-xs text-muted-foreground">{t('expenses.create.tendersHint')}</p>
						{#each tenders as row (row.key)}
							<div class="grid gap-2 rounded-md border border-border p-2.5">
								<div class="grid gap-2 sm:grid-cols-2">
									<div class="grid gap-1.5">
										<Label for={`expense-tender-method-${row.key}`}>
											{t('expenses.create.paymentMethod')}
										</Label>
										<Select.Root
											type="single"
											value={row.payment_method_id}
											onValueChange={(value) =>
												updateTender(row.key, { payment_method_id: value })}
										>
											<Select.Trigger
												id={`expense-tender-method-${row.key}`}
												class="w-full"
												disabled={saving}
											>
												{selectedMethodLabel(row.payment_method_id)}
											</Select.Trigger>
											<Select.Content>
												{#each paymentMethods as method (method.id)}
													<Select.Item value={method.id} label={methodLabel(method)} />
												{/each}
											</Select.Content>
										</Select.Root>
									</div>
									<div class="grid gap-1.5">
										<Label for={`expense-tender-amount-${row.key}`}>
											{t('expenses.create.amount')}
										</Label>
										<Input
											id={`expense-tender-amount-${row.key}`}
											type="text"
											inputmode="decimal"
											class="text-right tabular-nums"
											placeholder="0.00"
											value={row.amount}
											oninput={(event) =>
												updateTender(row.key, { amount: event.currentTarget.value })}
											disabled={saving}
										/>
									</div>
									<div class="grid gap-1.5">
										<Label for={`expense-tender-reference-${row.key}`}>
											{t('expenses.create.reference')}
										</Label>
										<Input
											id={`expense-tender-reference-${row.key}`}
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
										<Label for={`expense-tender-note-${row.key}`}>
											{t('expenses.create.tenderNote')}
										</Label>
										<Input
											id={`expense-tender-note-${row.key}`}
											type="text"
											autocomplete="off"
											value={row.note}
											oninput={(event) =>
												updateTender(row.key, { note: event.currentTarget.value })}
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
											{t('expenses.create.removeTender')}
										</Button>
									</div>
								{/if}
							</div>
						{/each}
					</div>
				{/if}
			</div>

			<Dialog.Footer class="sm:col-span-2">
				<Button type="button" variant="outline" disabled={saving} onclick={onClose}>
					{t('common.cancel')}
				</Button>
				<Button type="submit" disabled={saving}>
					{saving ? t('expenses.create.submitting') : t('expenses.create.submit')}
				</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
