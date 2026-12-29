<script lang="ts">
	import { api, ApiError, type Supplier, type SupplierProductCost } from '$lib/api/client';
	import AccountPanel from '$lib/components/account-panel.svelte';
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
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { activeLabelKey } from '$lib/i18n/enums.ts';
	import { formatDateTime, formatMoney, t, tp } from '$lib/i18n/index.svelte.ts';
	import { normalizeDecimalInput } from '$lib/money';
	import {
		MAX_PAYMENT_TERM_DAYS,
		parsePaymentTermDaysInput,
		resolvePaymentTermPatch
	} from '$lib/payment-terms';
	import { cn } from '$lib/utils';
	import { PreferredRequestGuard } from './preferred-request-guard.ts';
	import { applyPreferredSupplierProductCost } from './supplier-preferred.ts';

	let {
		open,
		creating,
		supplier,
		onClose,
		onSaved,
		onCreated
	}: {
		/** Driven by `?id=` in the URL: true whenever a supplier is selected. */
		open: boolean;
		/** Driven by `?new=1` in the URL: opens empty for creation. */
		creating: boolean;
		supplier: Supplier | null;
		onClose: () => void;
		onSaved: () => Promise<void>;
		onCreated: (id: string) => void;
	} = $props();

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
	let fieldErrors = $state<{ credit_limit?: string; payment_term_days?: string }>({});
	let form = $state<Form>(emptyForm());
	let loadedProductCosts = $state<{ supplierId: string; rows: SupplierProductCost[] } | null>(null);
	let productCostsFailed = $state(false);
	/** The product row currently saving its preferred flag, or `null` while idle. */
	let preferredSavingProductId = $state<string | null>(null);
	let preferredError = $state<string | null>(null);
	const preferredRequests = new PreferredRequestGuard();

	function emptyForm(): Form {
		return { name: '', tax_id: '', email: '', phone: '', credit_limit: '', payment_term_days: '' };
	}

	function seededForm(target: Supplier): Form {
		return {
			name: target.name,
			tax_id: target.tax_id ?? '',
			email: target.email ?? '',
			phone: target.phone ?? '',
			credit_limit: target.credit_limit ?? '',
			payment_term_days:
				target.payment_term_days !== null && target.payment_term_days !== undefined
					? String(target.payment_term_days)
					: ''
		};
	}

	$effect(() => {
		open && supplier?.id;
		editing = false;
		confirmDeactivate = false;
		formError = null;
		fieldErrors = {};
		preferredError = null;
		preferredSavingProductId =
			open && supplier && !creating ? preferredRequests.pendingRowId(supplier.id) : null;
		form = supplier && !creating ? seededForm(supplier) : emptyForm();
	});

	$effect(() => {
		const supplierId = supplier?.id ?? '';
		supplier?.updated_at;
		loadedProductCosts = null;
		productCostsFailed = false;
		if (!open || creating || !supplierId) return;
		let cancelled = false;
		api
			.listSupplierProductCosts(supplierId)
			.then((rows) => {
				if (!cancelled) loadedProductCosts = { supplierId, rows };
			})
			.catch(() => {
				if (!cancelled) productCostsFailed = true;
			});
		return () => {
			cancelled = true;
		};
	});

	let productCosts = $derived(
		loadedProductCosts && loadedProductCosts.supplierId === supplier?.id
			? loadedProductCosts.rows
			: null
	);

	function formatCostChangePercent(percent: string | null | undefined): string {
		if (!percent) return t('common.none');
		const trimmed = percent.trim();
		const sign = trimmed.startsWith('-') ? '' : '+';
		return `${sign}${trimmed}%`;
	}

	function startEdit() {
		if (!supplier) return;
		form = seededForm(supplier);
		formError = null;
		fieldErrors = {};
		editing = true;
	}

	function cancelEdit() {
		if (!supplier) return;
		form = seededForm(supplier);
		formError = null;
		fieldErrors = {};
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
			fieldErrors = { ...fieldErrors, credit_limit: t('validation.decimal', { decimals: 2 }) };
			return null;
		}
		return normalized;
	}

	function typedPaymentTermDays(): number | undefined | null {
		const parsed = parsePaymentTermDaysInput(form.payment_term_days);
		if (parsed === null) {
			fieldErrors = {
				...fieldErrors,
				payment_term_days: t('validation.paymentTermDays', { max: MAX_PAYMENT_TERM_DAYS })
			};
			return null;
		}
		return parsed;
	}

	async function saveEdit() {
		if (!supplier) return;
		formError = null;
		fieldErrors = {};
		const typed = typedCreditLimit();
		if (typed === null) return;
		const typedTerm = typedPaymentTermDays();
		if (typedTerm === null) return;
		saving = true;
		try {
			// Tri-state PATCH contract (S4): explicit `null` clears an existing
			// limit back to unlimited; omitting keeps it unchanged; a value sets it.
			let creditLimit: string | null | undefined;
			if (typed !== undefined) {
				creditLimit = typed;
			} else if (supplier.credit_limit !== null && supplier.credit_limit !== undefined) {
				creditLimit = null;
			}
			const paymentTermDays = resolvePaymentTermPatch(typedTerm, supplier.payment_term_days);

			await api.updateSupplier(supplier.id, {
				name: form.name,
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
		fieldErrors = {};
		const typed = typedCreditLimit();
		if (typed === null) return;
		const typedTerm = typedPaymentTermDays();
		if (typedTerm === null) return;
		saving = true;
		try {
			const { id } = await api.createSupplier({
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

	/** Explicit preferred-supplier toggle for this supplier's product row. */
	async function togglePreferredProduct(row: SupplierProductCost) {
		if (!supplier) return;
		const supplierId = supplier.id;
		const request = preferredRequests.begin(supplierId, row.product_id);
		if (!request) return;
		const costsScope = loadedProductCosts;
		preferredSavingProductId = row.product_id;
		preferredError = null;
		try {
			const updated = await api.setProductSupplierCostPreferred(
				row.product_id,
				supplierId,
				!row.is_preferred
			);
			if (loadedProductCosts === costsScope && loadedProductCosts?.supplierId === supplierId) {
				loadedProductCosts = {
					supplierId,
					rows: applyPreferredSupplierProductCost(
						loadedProductCosts.rows,
						row.product_id,
						updated
					)
				};
			}
		} catch (error) {
			if (preferredRequests.isCurrent(request) && supplier?.id === supplierId) {
				preferredError = failure(error);
			}
		} finally {
			const finished = preferredRequests.finish(request);
			if (finished && supplier?.id === supplierId) preferredSavingProductId = null;
		}
	}

	async function deactivate() {
		if (!supplier) return;
		deactivating = true;
		formError = null;
		try {
			await api.deactivateSupplier(supplier.id);
			await onSaved();
			onClose();
		} catch (error) {
			formError = failure(error);
		} finally {
			deactivating = false;
			confirmDeactivate = false;
		}
	}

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
	<SheetContent side="right" class="overflow-y-auto sm:max-w-xl lg:max-w-2xl">
		{#if creating || (supplier && editing)}
			<SheetHeader>
				<SheetTitle>{creating ? t('suppliers.new') : t('suppliers.edit')}</SheetTitle>
				<SheetDescription>
					{creating ? t('common.serverValidates') : supplier?.name}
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
					<Label for="supplier-name">{t('common.name')}</Label>
					<Input id="supplier-name" bind:value={form.name} required maxlength={200} />
				</div>

				<div class="grid gap-2">
					<Label for="supplier-tax-id">{t('common.document')}</Label>
					<Input
						id="supplier-tax-id"
						bind:value={form.tax_id}
						maxlength={32}
						placeholder={optionalPlaceholder()}
					/>
				</div>

				<div class="grid gap-2">
					<Label for="supplier-email">{t('common.email')}</Label>
					<Input
						id="supplier-email"
						bind:value={form.email}
						maxlength={254}
						placeholder={optionalPlaceholder()}
					/>
				</div>

				<div class="grid gap-2">
					<Label for="supplier-phone">{t('common.phone')}</Label>
					<Input
						id="supplier-phone"
						bind:value={form.phone}
						maxlength={40}
						placeholder={optionalPlaceholder()}
					/>
				</div>

				<div class="grid gap-2">
					<Label for="supplier-credit-limit">{t('common.creditLimit')}</Label>
					<Input
						id="supplier-credit-limit"
						type="text"
						inputmode="decimal"
						bind:value={form.credit_limit}
						placeholder={t('suppliers.creditLimitPlaceholder')}
						class="tabular-nums"
						aria-invalid={fieldErrors.credit_limit ? true : undefined}
						oninput={() => {
							if (fieldErrors.credit_limit) {
								fieldErrors = { ...fieldErrors, credit_limit: undefined };
							}
						}}
					/>
					{#if fieldErrors.credit_limit}
						<p class="text-xs text-destructive" role="alert">{fieldErrors.credit_limit}</p>
					{/if}
					<p class="text-xs text-muted-foreground">
						{t('suppliers.creditLimitHint')}
					</p>
				</div>

				<div class="grid gap-2">
					<Label for="supplier-payment-term-days">{t('common.paymentTerm')}</Label>
					<Input
						id="supplier-payment-term-days"
						type="text"
						inputmode="numeric"
						bind:value={form.payment_term_days}
						placeholder={t('suppliers.paymentTermPlaceholder')}
						class="tabular-nums"
						aria-invalid={fieldErrors.payment_term_days ? true : undefined}
						oninput={() => {
							if (fieldErrors.payment_term_days) {
								fieldErrors = { ...fieldErrors, payment_term_days: undefined };
							}
						}}
					/>
					{#if fieldErrors.payment_term_days}
						<p class="text-xs text-destructive" role="alert">
							{fieldErrors.payment_term_days}
						</p>
					{/if}
					<p class="text-xs text-muted-foreground">
						{t('suppliers.paymentTermHint')}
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
						{saving ? t('common.saving') : creating ? t('suppliers.create') : t('common.save')}
					</Button>
				</div>
			</form>
		{:else if supplier}
			<SheetHeader class="gap-3 border-b border-border pb-4">
				<div class="flex items-center gap-2 pr-8">
					<SheetTitle>{supplier.name}</SheetTitle>
					<Badge variant={supplier.is_active ? 'outline' : 'secondary'}>
						{t(activeLabelKey(supplier.is_active))}
					</Badge>
				</div>

				<div class="rounded-lg border border-border bg-muted/30 p-3">
					<div class="mb-2.5 flex flex-wrap items-center justify-between gap-2">
						<span class="text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
							{t('suppliers.details')}
						</span>
						<div class="flex items-center gap-1.5">
							<Button variant="outline" size="xs" onclick={startEdit}>{t('common.edit')}</Button>
							{#if supplier.is_active}
								{#if confirmDeactivate}
									<Button
										variant="destructive"
										size="xs"
										disabled={deactivating}
										onclick={deactivate}
									>
										{deactivating ? t('common.deactivating') : t('common.confirmDeactivation')}
									</Button>
									<Button variant="ghost" size="xs" onclick={() => (confirmDeactivate = false)}>
										{t('common.cancel')}
									</Button>
								{:else}
									<Button
										variant="destructive"
										size="xs"
										onclick={() => (confirmDeactivate = true)}>{t('common.deactivate')}</Button
									>
								{/if}
							{/if}
						</div>
					</div>

					{#if formError}
						<p class="mb-2 text-xs text-destructive" role="alert">{formError}</p>
					{/if}

					<dl class="grid grid-cols-2 gap-x-4 gap-y-2 text-xs sm:grid-cols-3">
						<div class="min-w-0">
							<dt class="text-[11px] text-muted-foreground">{t('common.document')}</dt>
							<dd class="truncate font-medium">{supplier.tax_id ?? t('common.none')}</dd>
						</div>
						<div class="min-w-0">
							<dt class="text-[11px] text-muted-foreground">{t('common.email')}</dt>
							<dd class="truncate">{supplier.email ?? t('common.none')}</dd>
						</div>
						<div class="min-w-0">
							<dt class="text-[11px] text-muted-foreground">{t('common.phone')}</dt>
							<dd class="truncate">{supplier.phone ?? t('common.none')}</dd>
						</div>
						<div class="min-w-0">
							<dt class="text-[11px] text-muted-foreground">{t('common.creditLimit')}</dt>
							<dd class="truncate tabular-nums font-medium">
								{creditLimitLabel(supplier.credit_limit)}
							</dd>
						</div>
						<div class="min-w-0">
							<dt class="text-[11px] text-muted-foreground">{t('common.paymentTerm')}</dt>
							<dd class="truncate tabular-nums font-medium">
								{paymentTermLabel(supplier.payment_term_days)}
							</dd>
						</div>
						<div class="min-w-0">
							<dt class="text-[11px] text-muted-foreground">{t('common.created')}</dt>
							<dd class="truncate text-muted-foreground">{formatDateTime(supplier.created_at)}</dd>
						</div>
						<div class="min-w-0">
							<dt class="text-[11px] text-muted-foreground">{t('common.updated')}</dt>
							<dd class="truncate text-muted-foreground">{formatDateTime(supplier.updated_at)}</dd>
						</div>
					</dl>
				</div>
			</SheetHeader>

			<AccountPanel
				party="supplier"
				entityId={supplier.id}
				balance={supplier.balance}
				availableCredit={supplier.available_credit}
				onMutated={onSaved}
			/>

			<section class="grid gap-3 px-4 pb-6">
				<h2 class="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
					{t('suppliers.productCosts')}
				</h2>
				{#if preferredError}
					<p
						role="alert"
						class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive"
					>
						{preferredError}
					</p>
				{/if}
				{#if productCostsFailed}
					<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
						{t('common.serverUnreachable')}
					</div>
				{:else if productCosts === null}
					<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
						{t('suppliers.loadingProductCosts')}
					</div>
				{:else if productCosts.length === 0}
					<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
						{t('suppliers.noProductCosts')}
					</div>
				{:else}
					<div class="overflow-x-auto rounded-lg border border-border bg-muted/20">
						<Table>
							<TableHeader>
								<TableRow>
									<TableHead>{t('suppliers.productCostColumn')}</TableHead>
									<TableHead class="text-right">{t('suppliers.previousCost')}</TableHead>
									<TableHead class="text-right">{t('suppliers.currentCost')}</TableHead>
									<TableHead class="text-right">{t('suppliers.costChange')}</TableHead>
									<TableHead class="text-right">{t('suppliers.costUpdatedAt')}</TableHead>
									<TableHead class="text-right">{t('common.actions')}</TableHead>
								</TableRow>
							</TableHeader>
							<TableBody>
								{#each productCosts as row (row.product_id)}
									<TableRow>
										<TableCell>
											<div class="flex flex-wrap items-center gap-1.5">
												<span class="font-medium">{row.product_name}</span>
												{#if !row.product_is_active}
													<Badge variant="secondary" class="text-[10px]">
														{t(activeLabelKey(false))}
													</Badge>
												{/if}
												{#if row.is_preferred}
													<Badge variant="outline" class="text-[10px] uppercase">
														{t('products.preferred')}
													</Badge>
												{/if}
											</div>
											{#if row.product_sku}
												<span class="block font-mono text-[11px] text-muted-foreground">
													{row.product_sku}
												</span>
											{/if}
										</TableCell>
										<TableCell class="text-right text-muted-foreground tabular-nums">
											{row.previous_cost !== null && row.previous_cost !== undefined
												? formatMoney(row.previous_cost)
												: t('common.none')}
										</TableCell>
										<TableCell class="text-right font-medium tabular-nums">
											{formatMoney(row.current_cost)}
										</TableCell>
										<TableCell
											class={cn(
												'text-right tabular-nums',
												row.change_percent &&
													!row.change_percent.trim().startsWith('-') &&
													'text-destructive'
											)}
										>
											{formatCostChangePercent(row.change_percent)}
										</TableCell>
										<TableCell class="text-right text-xs text-muted-foreground tabular-nums">
											{formatDateTime(row.current_cost_updated_at)}
										</TableCell>
										<TableCell class="text-right">
											<Button
												variant={row.is_preferred ? 'outline' : 'secondary'}
												size="xs"
												disabled={preferredSavingProductId !== null}
												aria-label={t(
													row.is_preferred
														? 'suppliers.unsetPreferredForProductAria'
														: 'suppliers.setPreferredForProductAria',
													{ product: row.product_name }
												)}
												onclick={() => togglePreferredProduct(row)}
											>
												{preferredSavingProductId === row.product_id
													? t('common.saving')
													: row.is_preferred
														? t('products.unsetPreferred')
														: t('products.setPreferred')}
											</Button>
										</TableCell>
									</TableRow>
								{/each}
							</TableBody>
						</Table>
					</div>
				{/if}
			</section>
		{:else}
			<SheetHeader>
				<SheetTitle>{t('suppliers.notFound')}</SheetTitle>
				<SheetDescription>{t('suppliers.notFoundDescription')}</SheetDescription>
			</SheetHeader>
		{/if}
	</SheetContent>
</Sheet>
