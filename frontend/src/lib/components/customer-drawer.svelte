<script lang="ts">
	import { api, ApiError, type BusinessProfile, type Customer } from '$lib/api/client';
	import AccountPanel from '$lib/components/account-panel.svelte';
	import CustomerReceiptTicketPreview from '$lib/components/customer-receipt-ticket-preview.svelte';
	import type { ReceiptPreviewTicket } from '$lib/price-updates';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import {
		Sheet,
		SheetContent,
		SheetDescription,
		SheetHeader,
		SheetTitle
	} from '$lib/components/ui/sheet';
	import { activeLabelKey } from '$lib/i18n/enums.ts';
	import { formatDateTime, formatMoney, t, tp } from '$lib/i18n/index.svelte.ts';
	import { normalizeDecimalInput } from '$lib/money';
	import {
		MAX_PAYMENT_TERM_DAYS,
		parsePaymentTermDaysInput,
		resolvePaymentTermPatch
	} from '$lib/payment-terms';

	let {
		open,
		creating,
		customer,
		onClose,
		onSaved,
		onCreated
	}: {
		/** Driven by `?id=` in the URL: true whenever a customer is selected. */
		open: boolean;
		/** Driven by `?new` in the URL: the drawer opens empty, saving a POST. */
		creating: boolean;
		customer: Customer | null;
		/** Close the drawer: the page navigates the `?id`/`?new` params away. */
		onClose: () => void;
		/** A mutation landed: the page invalidates its load data. */
		onSaved: () => Promise<void>;
		/** Create landed: the page replaces `?new` with `?id=<uuid>`. */
		onCreated: (id: string) => void;
	} = $props();

	// --- Form state ---------------------------------------------------------
	//
	// Edit mode is transient component state, not URL state: it is not
	// shareable, and Back closes the whole drawer (the URL pops the `id`).
	// Create mode IS URL state (`?new`) for the same reason as `?id`.

	type Form = {
		name: string;
		tax_id: string;
		email: string;
		phone: string;
		credit_limit: string;
		payment_term_days: string;
	};

	let editing = $state(false);
	let saving = $state(false);
	let deactivating = $state(false);
	let confirmDeactivate = $state(false);
	let formError = $state<string | null>(null);
	let form = $state<Form>(emptyForm());
	let previewTicket = $state<ReceiptPreviewTicket | null>(null);
	let narrowPreviewOpen = $state(false);
	let businessProfile = $state<BusinessProfile | null>(null);
	let businessProfileRequested = false;

	function handlePreviewChange(next: ReceiptPreviewTicket | null) {
		previewTicket = next;
		if (!next) narrowPreviewOpen = false;
	}

	const businessName = $derived(
		businessProfile?.trade_name ?? businessProfile?.legal_name ?? null
	);
	const businessMeta = $derived.by(() => {
		const parts = [businessProfile?.address, businessProfile?.tax_id].filter(
			(part): part is string => Boolean(part)
		);
		return parts.length > 0 ? parts.join(' · ') : null;
	});

	$effect(() => {
		if (!previewTicket || businessProfile || businessProfileRequested) return;
		businessProfileRequested = true;
		api
			.getBusinessProfile()
			.then((profile) => {
				businessProfile = profile;
			})
			.catch(() => {
				businessProfile = null;
			});
	});

	function emptyForm(): Form {
		return { name: '', tax_id: '', email: '', phone: '', credit_limit: '', payment_term_days: '' };
	}

	/** Seed the form from the customer; blank strings for what is `null`. */
	function seededForm(customer: Customer): Form {
		return {
			name: customer.name,
			tax_id: customer.tax_id ?? '',
			email: customer.email ?? '',
			phone: customer.phone ?? '',
			credit_limit: customer.credit_limit ?? '',
			payment_term_days:
				customer.payment_term_days !== null && customer.payment_term_days !== undefined
					? String(customer.payment_term_days)
					: ''
		};
	}

	// Reset the transient state whenever the drawer closes or switches target:
	// a stale "editing" or a half-confirmed deactivation must not survive a
	// reopen on another customer.
	$effect(() => {
		open && customer?.id;
		editing = false;
		confirmDeactivate = false;
		formError = null;
		previewTicket = null;
		narrowPreviewOpen = false;
		form = customer && !creating ? seededForm(customer) : emptyForm();
	});

	function startEdit() {
		if (!customer) return;
		form = seededForm(customer);
		formError = null;
		editing = true;
	}

	function cancelEdit() {
		if (!customer) return;
		form = seededForm(customer);
		formError = null;
		editing = false;
	}

	/** The server is the only validator; its `problem.detail` is the message. */
	function failure(error: unknown): string {
		if (error instanceof ApiError) {
			return error.problem?.detail ?? t('common.serverRejected', { status: error.status });
		}
		return t('common.serverUnreachable');
	}

	/**
	 * The credit limit the operator typed, canonicalized to a dot decimal (S8).
	 * `undefined` is an empty input, which means "unchanged"; `null` means the
	 * input broke the decimal rule and the rule is now on screen.
	 */
	function typedCreditLimit(): string | undefined | null {
		const trimmed = form.credit_limit.trim();
		if (trimmed === '') return undefined;
		const normalized = normalizeDecimalInput(trimmed, 2);
		if (normalized === null) {
			formError = t('validation.decimal', { decimals: 2 });
			return null;
		}
		return normalized;
	}

	function typedPaymentTermDays(): number | undefined | null {
		const parsed = parsePaymentTermDaysInput(form.payment_term_days);
		if (parsed === null) {
			formError = t('validation.paymentTermDays', { max: MAX_PAYMENT_TERM_DAYS });
			return null;
		}
		return parsed;
	}

	async function saveEdit() {
		if (!customer) return;
		formError = null;
		const typed = typedCreditLimit();
		if (typed === null) return;
		const typedTerm = typedPaymentTermDays();
		if (typedTerm === null) return;
		saving = true;
		try {
			// Tri-state PATCH contract (S7): explicit `null` clears an existing
			// limit back to unlimited; omitting keeps it unchanged; a value sets it.
			let creditLimit: string | null | undefined;
			if (typed !== undefined) {
				creditLimit = typed;
			} else if (customer.credit_limit !== null && customer.credit_limit !== undefined) {
				creditLimit = null;
			}
			const paymentTermDays = resolvePaymentTermPatch(typedTerm, customer.payment_term_days);

			await api.updateCustomer(customer.id, {
				name: form.name,
				// The API cannot clear a document, an email or a phone (COALESCE on
				// PATCH): an empty input leaves the field unchanged instead of
				// pretending to clear, and an empty string would be rejected.
				tax_id: form.tax_id || undefined,
				email: form.email || undefined,
				phone: form.phone || undefined,
				credit_limit: creditLimit,
				payment_term_days: paymentTermDays
			});
			editing = false;
			await onSaved();
		} catch (error) {
			formError = failure(error);
		} finally {
			saving = false;
		}
	}

	async function saveCreate() {
		formError = null;
		const typed = typedCreditLimit();
		if (typed === null) return;
		const typedTerm = typedPaymentTermDays();
		if (typedTerm === null) return;
		saving = true;
		try {
			const { id } = await api.createCustomer({
				name: form.name,
				tax_id: form.tax_id || undefined,
				email: form.email || undefined,
				phone: form.phone || undefined,
				credit_limit: typed,
				payment_term_days: typedTerm
			});
			onCreated(id);
		} catch (error) {
			formError = failure(error);
		} finally {
			saving = false;
		}
	}

	async function deactivate() {
		if (!customer) return;
		deactivating = true;
		formError = null;
		try {
			// Idempotent: pressing twice is a duplicate no-op, and the drawer
			// closes after the first success anyway.
			await api.deactivateCustomer(customer.id);
			await onSaved();
			onClose();
		} catch (error) {
			formError = failure(error);
		} finally {
			deactivating = false;
			confirmDeactivate = false;
		}
	}

	/** Edit placeholders differ from create ones: PATCH keeps what is empty. */
	function optionalPlaceholder(): string {
		return creating ? t('common.optional') : t('common.unchangedWhenEmpty');
	}
	function creditLimitLabel(limit: string | null | undefined): string {
		if (limit === null || limit === undefined) return t('common.unlimited');
		if (limit === '0.00' || limit === '0') {
			return t('common.cashOnly', { amount: formatMoney('0.00') });
		}
		return formatMoney(limit);
	}

	function paymentTermLabel(days: number | null | undefined): string {
		if (days === null || days === undefined) return t('common.paymentTermNone');
		if (days === 0) return t('common.paymentTermSameDay');
		return tp('common.paymentTermDays', days);
	}
</script>

<Sheet open={open} onOpenChange={(o) => !o && onClose()}>
	<SheetContent
		side="right"
		class="flex w-full max-w-full min-w-0 flex-col overflow-hidden sm:max-w-[600px] min-[1180px]:overflow-visible"
	>
		<div class="flex h-full min-h-0 min-w-0 flex-col">
			<div
				class="flex min-h-0 min-w-0 flex-1 flex-col gap-4 overflow-x-hidden overflow-y-auto px-4 sm:px-6"
				data-slot="drawer-body"
			>
			{#if creating || (customer && editing)}
				<SheetHeader>
					<SheetTitle>{creating ? t('customers.new') : t('customers.edit')}</SheetTitle>
					<SheetDescription>
						{creating ? t('common.serverValidates') : customer?.name}
					</SheetDescription>
				</SheetHeader>

				<form
					class="grid gap-4 px-4"
					onsubmit={(e) => {
						e.preventDefault();
						creating ? saveCreate() : saveEdit();
					}}
				>
					<div class="grid gap-2">
						<Label for="name">{t('common.name')}</Label>
						<Input id="name" bind:value={form.name} required maxlength={120} />
					</div>

					<div class="grid gap-2">
						<Label for="tax_id">{t('common.document')}</Label>
						<!-- Empty keeps the current document on edit (the API cannot clear
						     it) and omits it on create. The server enforces uniqueness. -->
						<Input
							id="tax_id"
							bind:value={form.tax_id}
							maxlength={32}
							placeholder={optionalPlaceholder()}
						/>
					</div>

					<div class="grid gap-2">
						<Label for="email">{t('common.email')}</Label>
						<Input
							id="email"
							bind:value={form.email}
							maxlength={120}
							placeholder={optionalPlaceholder()}
						/>
					</div>

					<div class="grid gap-2">
						<Label for="phone">{t('common.phone')}</Label>
						<Input
							id="phone"
							bind:value={form.phone}
							maxlength={40}
							placeholder={optionalPlaceholder()}
						/>
					</div>

					<div class="grid gap-2">
						<Label for="credit_limit">{t('common.creditLimit')}</Label>
						<Input
							id="credit_limit"
							type="text"
							inputmode="decimal"
							bind:value={form.credit_limit}
							placeholder={t('customers.creditLimitPlaceholder')}
							class="tabular-nums"
						/>
						<p class="text-xs text-muted-foreground">
							{t('customers.creditLimitHint')}
						</p>
					</div>

					<div class="grid gap-2">
						<Label for="payment_term_days">{t('common.paymentTerm')}</Label>
						<Input
							id="payment_term_days"
							type="text"
							inputmode="numeric"
							bind:value={form.payment_term_days}
							placeholder={t('customers.paymentTermPlaceholder')}
							class="tabular-nums"
						/>
						<p class="text-xs text-muted-foreground">
							{t('customers.paymentTermHint')}
						</p>
					</div>

					{#if formError}
						<p class="text-sm text-destructive">{formError}</p>
					{/if}

					<div class="flex justify-end gap-2">
						<Button
							type="button"
							variant="outline"
							onclick={() => (creating ? onClose() : cancelEdit())}>{t('common.cancel')}</Button
						>
						<Button type="submit" disabled={saving}>
							{saving ? t('common.saving') : creating ? t('customers.create') : t('common.save')}
						</Button>
					</div>
				</form>
			{:else if customer}
				<SheetHeader class="gap-3 border-b border-border pb-4">
					<div class="flex min-w-0 items-center gap-2 pr-8">
						<SheetTitle class="min-w-0 break-words">{customer.name}</SheetTitle>
						<Badge variant={customer.is_active ? 'outline' : 'secondary'}>
							{t(activeLabelKey(customer.is_active))}
						</Badge>
					</div>

					<div class="rounded-lg border border-border bg-muted/30 p-3">
						<div class="mb-2.5 flex flex-wrap items-center justify-between gap-2">
							<span class="text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
								{t('customers.details')}
							</span>
							<div class="flex items-center gap-1.5">
								<Button variant="outline" size="xs" onclick={startEdit}>{t('common.edit')}</Button>
								{#if confirmDeactivate}
									<Button variant="destructive" size="xs" disabled={deactivating} onclick={deactivate}>
										{deactivating ? t('common.deactivating') : t('common.confirmDeactivation')}
									</Button>
									<Button variant="ghost" size="xs" onclick={() => (confirmDeactivate = false)}>
										{t('common.cancel')}
									</Button>
								{:else}
									<!-- Two steps instead of a dialog: one extra click, no new component,
									     and the destructive button stays visible as the price of the action. -->
									<Button
										variant="destructive"
										size="xs"
										onclick={() => (confirmDeactivate = true)}>{t('common.deactivate')}</Button
									>
								{/if}
							</div>
						</div>

						{#if formError}
							<p class="mb-2 text-xs text-destructive" role="alert">{formError}</p>
						{/if}

						<dl class="grid grid-cols-2 gap-x-4 gap-y-2 text-xs sm:grid-cols-3">
							<div class="min-w-0">
								<dt class="text-[11px] text-muted-foreground">{t('common.document')}</dt>
								<dd class="truncate font-medium">{customer.tax_id ?? t('common.none')}</dd>
							</div>
							<div class="min-w-0">
								<dt class="text-[11px] text-muted-foreground">{t('common.email')}</dt>
								<dd class="truncate">{customer.email ?? t('common.none')}</dd>
							</div>
							<div class="min-w-0">
								<dt class="text-[11px] text-muted-foreground">{t('common.phone')}</dt>
								<dd class="truncate">{customer.phone ?? t('common.none')}</dd>
							</div>
							<div class="min-w-0">
								<dt class="text-[11px] text-muted-foreground">{t('common.creditLimit')}</dt>
								<dd class="truncate tabular-nums font-medium">
									{creditLimitLabel(customer.credit_limit)}
								</dd>
							</div>
							<div class="min-w-0">
								<dt class="text-[11px] text-muted-foreground">{t('common.paymentTerm')}</dt>
								<dd class="truncate tabular-nums font-medium">
									{paymentTermLabel(customer.payment_term_days)}
								</dd>
							</div>
							<div class="min-w-0">
								<dt class="text-[11px] text-muted-foreground">{t('common.created')}</dt>
								<dd class="truncate text-muted-foreground">{formatDateTime(customer.created_at)}</dd>
							</div>
							<div class="min-w-0">
								<dt class="text-[11px] text-muted-foreground">{t('common.updated')}</dt>
								<dd class="truncate text-muted-foreground">{formatDateTime(customer.updated_at)}</dd>
							</div>
						</dl>
					</div>
				</SheetHeader>

				<AccountPanel
					party="customer"
					entityId={customer.id}
					balance={customer.balance}
					availableCredit={customer.available_credit}
					customerName={customer.name}
					onMutated={onSaved}
					onCollectionPreviewChange={handlePreviewChange}
				/>
			{:else}
				<SheetHeader>
					<SheetTitle>{t('customers.notFound')}</SheetTitle>
					<SheetDescription>{t('customers.notFoundDescription')}</SheetDescription>
				</SheetHeader>
			{/if}
			</div>
			{#if previewTicket}
				<div
					class="shrink-0 border-t border-border bg-background px-4 py-2.5 min-[1180px]:hidden"
					data-slot="receipt-preview-bar"
				>
					{#if !narrowPreviewOpen}
						<Button
							type="button"
							variant="outline"
							size="sm"
							class="w-full"
							onclick={() => (narrowPreviewOpen = true)}
						>
							{t('account.receiptPreview.title')}
						</Button>
					{/if}
				</div>
			{/if}
		</div>
		{#if previewTicket}
			<div class="absolute top-4 right-full z-10 mr-4 hidden w-[360px] min-[1180px]:block">
				<CustomerReceiptTicketPreview
					ticket={previewTicket}
					{businessName}
					{businessMeta}
				/>
			</div>
			{#if narrowPreviewOpen}
				<div
					class="absolute inset-x-2 bottom-16 z-20 max-h-[70vh] overflow-y-auto rounded-lg border border-border bg-popover p-3 shadow-lg min-[1180px]:hidden"
				>
					<CustomerReceiptTicketPreview
						ticket={previewTicket}
						{businessName}
						{businessMeta}
						onClose={() => (narrowPreviewOpen = false)}
					/>
				</div>
			{/if}
		{/if}
	</SheetContent>
</Sheet>
