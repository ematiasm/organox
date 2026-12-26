<script lang="ts">
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import {
		api,
		type CreateExpenseInput,
		type Expense,
		type ExpenseCategory,
		type ExpenseDocumentType,
		type PaymentMethod,
		type Wallet
	} from '$lib/api/client';
	import { describeError } from '$lib/api/errors';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Select from '$lib/components/ui/select';
	import { todayInTimezone } from '$lib/dates';
	import { EXPENSE_DOCUMENT_TYPE_LABEL, labelKey } from '$lib/i18n/enums.ts';
	import { formatDocNumber, t } from '$lib/i18n/index.svelte.ts';
	import { formatCents, normalizeDecimalInput, parseCents } from '$lib/money';
	import { currentTimezone } from '$lib/settings.svelte.ts';

	type Props = {
		open: boolean;
		wallet: Wallet | null;
		activeMethods: PaymentMethod[];
		onClose: () => void;
		onCreated: (expense: Expense) => Promise<void> | void;
	};

	let { open, wallet, activeMethods, onClose, onCreated }: Props = $props();

	const DOCUMENT_TYPES: readonly ExpenseDocumentType[] = [
		'invoice',
		'receipt',
		'ticket',
		'tax_bill',
		'other'
	];

	let categories = $state<ExpenseCategory[]>([]);
	let categoriesLoading = $state(false);
	let categoriesError = $state<string | null>(null);
	let categoryId = $state('');
	let paymentMethodId = $state('');
	let payeeName = $state('');
	let description = $state('');
	let documentType = $state<ExpenseDocumentType>('receipt');
	let amount = $state('');
	let expenseDate = $state('');
	let externalReference = $state('');
	let note = $state('');
	let idempotencyKey = $state('');
	let saving = $state(false);
	let formError = $state<string | null>(null);
	let categorySeq = 0;
	let sessionSeq = 0;

	function newIdempotencyKey(): string {
		return crypto.randomUUID();
	}

	function touchKey() {
		idempotencyKey = newIdempotencyKey();
	}

	async function loadCategories() {
		const seq = ++categorySeq;
		categoriesLoading = true;
		categoriesError = null;
		categories = [];
		try {
			const result = await api.listExpenseCategories(false);
			if (seq !== categorySeq) return;
			categories = result.items ?? [];
		} catch (error) {
			if (seq !== categorySeq) return;
			categoriesError = describeError(error);
		} finally {
			if (seq === categorySeq) categoriesLoading = false;
		}
	}

	$effect(() => {
		sessionSeq += 1;
		if (!open) {
			categorySeq += 1;
			saving = false;
			return;
		}
		const methods = untrack(() => activeMethods);
		categoryId = '';
		paymentMethodId = methods[0]?.id ?? '';
		payeeName = '';
		description = '';
		documentType = 'receipt';
		amount = '';
		expenseDate = untrack(() => todayInTimezone(currentTimezone()));
		externalReference = '';
		note = '';
		formError = null;
		saving = false;
		idempotencyKey = newIdempotencyKey();
		void loadCategories();
	});

	const selectedCategoryLabel = $derived.by(() => {
		const found = categories.find((category) => category.id === categoryId);
		return found ? found.name : t('payments.quickExpenseSelectCategory');
	});

	const selectedMethodLabel = $derived.by(() => {
		const found = activeMethods.find((method) => method.id === paymentMethodId);
		return found ? found.name : t('payments.quickExpenseSelectMethod');
	});

	const selectedDocumentTypeLabel = $derived(
		t(
			labelKey(EXPENSE_DOCUMENT_TYPE_LABEL, documentType) ??
				'enums.expenseDocumentType.receipt'
		)
	);

	function setCategory(value: string) {
		categoryId = value;
		touchKey();
	}

	function setPaymentMethod(value: string) {
		paymentMethodId = value;
		touchKey();
	}

	function setDocumentType(value: string) {
		documentType = value as ExpenseDocumentType;
		touchKey();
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
		if (paymentMethodId === '') {
			formError = t('payments.quickExpenseValidation');
			return;
		}
		const normalized = normalizeDecimalInput(amount, 2);
		const totalCents = normalized === null ? null : parseCents(normalized);
		if (totalCents === null || totalCents <= 0n) {
			formError = t('expenses.create.validationTotal');
			return;
		}
		if (idempotencyKey === '') idempotencyKey = newIdempotencyKey();
		const total = formatCents(totalCents);

		const payload: CreateExpenseInput = {
			category_id: categoryId,
			payee_name: payeeName.trim(),
			description: description.trim(),
			document_type: documentType,
			expense_date: expenseDate,
			total,
			external_reference: externalReference.trim() === '' ? null : externalReference.trim(),
			note: note.trim() === '' ? null : note.trim(),
			payments: [{ payment_method_id: paymentMethodId, amount: total }],
			idempotency_key: idempotencyKey
		};

		const session = sessionSeq;
		saving = true;
		try {
			const created = await api.createExpense(payload);
			const docNumber = formatDocNumber('expense', created.doc_number) ?? '';
			toast.success(t('payments.quickExpenseCreated', { docNumber }));
			if (session === sessionSeq) {
				sessionSeq += 1;
				saving = false;
				onClose();
			}
			await onCreated(created);
		} catch (error) {
			if (session === sessionSeq) {
				formError = describeError(error);
			}
		} finally {
			if (session === sessionSeq) {
				saving = false;
			}
		}
	}
</script>

<Dialog.Root {open} onOpenChange={(next) => !next && !saving && onClose()}>
	<Dialog.Content
		class="max-h-[90vh] overflow-y-auto sm:max-w-2xl"
		data-slot="wallet-quick-expense-dialog"
	>
		<Dialog.Header>
			<Dialog.Title>{t('payments.quickExpenseTitle')}</Dialog.Title>
			<Dialog.Description>
				{t('payments.quickExpenseHint')}
				{#if wallet}
					<span class="block text-xs">{wallet.name}</span>
				{/if}
			</Dialog.Description>
		</Dialog.Header>

		<form class="grid gap-4" onsubmit={submit} novalidate>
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
					<Label for="quick-expense-category">{t('payments.quickExpenseCategory')}</Label>
					<Select.Root type="single" value={categoryId} onValueChange={setCategory}>
						<Select.Trigger
							id="quick-expense-category"
							class="w-full"
							disabled={saving || categoriesLoading || categories.length === 0}
						>
							{categoriesLoading
								? t('common.loading')
								: selectedCategoryLabel}
						</Select.Trigger>
						<Select.Content>
							{#each categories as category (category.id)}
								<Select.Item value={category.id} label={category.name} />
							{/each}
						</Select.Content>
					</Select.Root>
					{#if !categoriesLoading && !categoriesError && categories.length === 0}
						<p class="text-xs text-muted-foreground">
							{t('payments.quickExpenseNoCategories')}
						</p>
					{/if}
				</div>

				<div class="grid gap-1.5">
					<Label for="quick-expense-method">{t('payments.quickExpenseMethod')}</Label>
					{#if activeMethods.length === 0}
						<p class="text-xs text-muted-foreground">
							{t('payments.quickExpenseNoMethods')}
						</p>
					{:else if activeMethods.length === 1}
						<div
							id="quick-expense-method"
							class="flex h-9 items-center rounded-md border border-input bg-muted/40 px-2.5 text-sm"
							data-readonly-method={activeMethods[0]?.id}
						>
							{activeMethods[0]?.name}
						</div>
					{:else}
						<Select.Root type="single" value={paymentMethodId} onValueChange={setPaymentMethod}>
							<Select.Trigger
								id="quick-expense-method"
								class="w-full"
								disabled={saving}
							>
								{selectedMethodLabel}
							</Select.Trigger>
							<Select.Content>
								{#each activeMethods as method (method.id)}
									<Select.Item value={method.id} label={method.name} />
								{/each}
							</Select.Content>
						</Select.Root>
					{/if}
				</div>

				<div class="grid gap-1.5">
					<Label for="quick-expense-payee">{t('payments.quickExpensePayee')}</Label>
					<Input
						id="quick-expense-payee"
						type="text"
						autocomplete="off"
						aria-required="true"
						placeholder={t('expenses.create.payeePlaceholder')}
						bind:value={payeeName}
						oninput={touchKey}
						disabled={saving}
					/>
				</div>

				<div class="grid gap-1.5">
					<Label for="quick-expense-description">
						{t('payments.quickExpenseDescription')}
					</Label>
					<Input
						id="quick-expense-description"
						type="text"
						autocomplete="off"
						aria-required="true"
						placeholder={t('expenses.create.descriptionPlaceholder')}
						bind:value={description}
						oninput={touchKey}
						disabled={saving}
					/>
				</div>

				<div class="grid gap-1.5">
					<Label for="quick-expense-document-type">
						{t('expenses.create.documentType')}
					</Label>
					<Select.Root type="single" value={documentType} onValueChange={setDocumentType}>
						<Select.Trigger
							id="quick-expense-document-type"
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
											'enums.expenseDocumentType.other'
									)}
								/>
							{/each}
						</Select.Content>
					</Select.Root>
				</div>

				<div class="grid gap-1.5">
					<Label for="quick-expense-amount">{t('payments.quickExpenseAmount')}</Label>
					<Input
						id="quick-expense-amount"
						type="text"
						inputmode="decimal"
						class="text-right tabular-nums"
						placeholder="0.00"
						aria-required="true"
						bind:value={amount}
						oninput={touchKey}
						disabled={saving}
					/>
				</div>

				<div class="grid gap-1.5">
					<Label for="quick-expense-date">{t('payments.quickExpenseDate')}</Label>
					<Input
						id="quick-expense-date"
						type="date"
						class="tabular-nums"
						bind:value={expenseDate}
						oninput={touchKey}
						disabled={saving}
					/>
				</div>

				<div class="grid gap-1.5">
					<Label for="quick-expense-reference">{t('payments.quickExpenseReference')}</Label>
					<Input
						id="quick-expense-reference"
						type="text"
						autocomplete="off"
						bind:value={externalReference}
						oninput={touchKey}
						disabled={saving}
					/>
				</div>

				<div class="grid gap-1.5 sm:col-span-2">
					<Label for="quick-expense-note">{t('payments.quickExpenseNote')}</Label>
					<Input
						id="quick-expense-note"
						type="text"
						autocomplete="off"
						bind:value={note}
						oninput={touchKey}
						disabled={saving}
					/>
				</div>
			</div>

			<div class="flex flex-wrap justify-end gap-2">
				<Button type="button" variant="secondary" size="sm" disabled={saving} onclick={onClose}>
					{t('common.cancel')}
				</Button>
				<Button
					type="submit"
					size="sm"
					disabled={saving || activeMethods.length === 0}
					data-testid="submit-quick-expense"
				>
					{saving ? t('payments.quickExpenseSubmitting') : t('payments.quickExpenseSubmit')}
				</Button>
			</div>
		</form>
	</Dialog.Content>
</Dialog.Root>
