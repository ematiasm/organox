<script lang="ts">
	import { untrack } from 'svelte';
	import { goto, invalidateAll } from '$app/navigation';
	import {
		api,
		ApiError,
		type CompletedPurchase,
		type Purchase,
		type PurchasePayment,
		type Supplier
	} from '$lib/api/client';
	import { formatCents, minCents, normalizeDecimalInput, parseCents } from '$lib/money';
	import { formatDateTime, formatMoney, formatNumber, t, tp } from '$lib/i18n/index.svelte.ts';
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
	import { cn } from '$lib/utils';

	let { data } = $props();

	let draft = $state<Purchase>(untrack(() => data.draft));
	let selectedSupplier = $state<Supplier | null>(untrack(() => data.selectedSupplier));
	let busy = $state(false);
	let error = $state<string | null>(null);
	let completedBanner = $state<{
		result: CompletedPurchase;
		onAccount: string | null;
		creditApplied: string | null;
	} | null>(null);

	// Add-item inputs
	let selectedProductId = $state('');
	let addQuantity = $state('1');
	let addUnitCost = $state('');

	// Inline line edit state
	let editingProductId = $state<string | null>(null);
	let editQuantity = $state('');
	let editUnitCost = $state('');

	// Payment legs and on-account input for completion
	type PaymentRow = { key: number; paymentMethodId: string; amount: string };
	let nextPaymentKey = 1;
	let paymentRows = $state<PaymentRow[]>([{ key: 0, paymentMethodId: '', amount: '' }]);
	let onAccountInput = $state('');
	let completionNote = $state('');

	// History detail drawer
	let inspected = $state<Purchase | null>(null);

	// Keep local draft and selected supplier synchronized when navigation/invalidation refreshes data.
	$effect(() => {
		draft = data.draft;
		selectedSupplier = data.selectedSupplier;
	});

	// --- On-account & payment preview (exact integer cents) ---
	//
	// The server still validates every amount and ceiling on completion. These
	// derivations exist only so the operator sees how much cash remains to pay,
	// how much available credit applies automatically (S6), and what remains of
	// the supplier's credit limit (S4) before completing.
	const totalCents = $derived(parseCents(draft.total) ?? 0n);
	const onAccountTrimmed = $derived(onAccountInput.trim());
	// The input is canonicalized before it reaches the request: a comma decimal is
	// accepted, a thousands separator is not, and the rule travels with the
	// rejection instead of a client-side guess.
	const onAccountNormalized = $derived(
		!draft.supplier_id || !selectedSupplier || onAccountTrimmed === ''
			? null
			: normalizeDecimalInput(onAccountTrimmed, 2)
	);
	const onAccountCents = $derived(
		onAccountNormalized === null ? null : parseCents(onAccountNormalized)
	);
	const onAccountError = $derived.by(() => {
		if (!draft.supplier_id || !selectedSupplier || onAccountTrimmed === '') return null;
		if (onAccountNormalized === null) return t('validation.decimal', { decimals: 2 });
		const cents = parseCents(onAccountNormalized) ?? 0n;
		if (cents < 0n) return t('purchases.amountNegative');
		if (cents > totalCents) return t('purchases.exceedsTotal');
		return null;
	});
	const activeOnAccountCents = $derived(
		onAccountError === null && onAccountCents !== null ? onAccountCents : 0n
	);
	const cashTargetCents = $derived(totalCents - activeOnAccountCents);
	const cashTargetDisplay = $derived(
		onAccountError === null ? formatMoney(cashTargetCents) : t('common.none')
	);
	const availableCreditCents = $derived(
		selectedSupplier ? (parseCents(selectedSupplier.available_credit) ?? 0n) : 0n
	);
	const creditAppliedPreviewCents = $derived(
		activeOnAccountCents > 0n && availableCreditCents > 0n
			? minCents(activeOnAccountCents, availableCreditCents)
			: 0n
	);
	const debtAddedPreviewCents = $derived(activeOnAccountCents - creditAppliedPreviewCents);
	const limitPreview = $derived.by(() => {
		if (!selectedSupplier) return null;
		if (selectedSupplier.credit_limit === null || selectedSupplier.credit_limit === undefined) {
			return { unlimited: true as const };
		}
		const limit = parseCents(selectedSupplier.credit_limit) ?? 0n;
		const balance = parseCents(selectedSupplier.balance) ?? 0n;
		const remaining = limit - (balance + activeOnAccountCents);
		return {
			unlimited: false as const,
			cashOnly: limit === 0n,
			limitText: selectedSupplier.credit_limit,
			remainingCents: remaining > 0n ? remaining : 0n,
			exceedsByCents: remaining < 0n ? -remaining : 0n
		};
	});
	const paidCents = $derived.by(() => {
		let sum = 0n;
		for (const row of paymentRows) {
			const c = parseCents(row.amount.trim());
			if (c !== null && c > 0n) sum += c;
		}
		return sum;
	});
	const remainingCents = $derived(cashTargetCents - paidCents);
	// Each cash leg is canonicalized before the request; a `null` means the
	// operator typed something the decimal rule rejects and the submit must stop.
	const paymentAmounts = $derived(
		paymentRows.map((row) => (row.amount.trim() === '' ? '' : normalizeDecimalInput(row.amount, 2)))
	);
	const paymentAmountError = $derived(paymentAmounts.some((amount) => amount === null));

	function failure(err: unknown, fallback: string): string {
		if (err instanceof ApiError) {
			return err.problem?.detail ?? t('purchases.rejected', { status: err.status });
		}
		return fallback;
	}

	/** A quantity keeps up to three decimals and is never padded like money. */
	function quantityLabel(raw: string | number): string {
		const value = Number(raw);
		return Number.isFinite(value) ? formatNumber(value, { maximumFractionDigits: 3 }) : String(raw);
	}

	function purchasesUrl(params: { status?: string; page?: number }): string {
		const query = new URLSearchParams();
		const status = params.status ?? data.statusTab;
		if (status && status !== 'completed') query.set('status', status);
		const page = params.page ?? data.page;
		if (page > 1) query.set('page', String(page));
		const qs = query.toString();
		return qs ? `/operations/purchases?${qs}` : '/operations/purchases';
	}

	async function onSupplierChange(event: Event) {
		const value = (event.target as HTMLSelectElement).value;
		busy = true;
		error = null;
		try {
			await api.setPurchaseSupplier(draft.id, value || null);
			const [nextDraft, nextSupplier] = await Promise.all([
				api.getPurchase(draft.id),
				value ? api.getSupplier(value) : Promise.resolve(null)
			]);
			draft = nextDraft;
			selectedSupplier = nextSupplier;
			onAccountInput = '';
			// The cash legs belonged to the previous supplier's draft; reset them.
			resetPaymentRows();
		} catch (err) {
			error = failure(err, t('purchases.supplierUpdateFailed'));
		} finally {
			busy = false;
		}
	}

	async function onAddItem(event: Event) {
		event.preventDefault();
		if (!selectedProductId) {
			error = t('purchases.selectProductFirst');
			return;
		}
		const quantity = normalizeDecimalInput(addQuantity, 3);
		const unitCost = normalizeDecimalInput(addUnitCost, 2);
		if (quantity === null || unitCost === null) {
			error = t('validation.decimal', { decimals: quantity === null ? 3 : 2 });
			return;
		}
		busy = true;
		error = null;
		completedBanner = null;
		try {
			draft = await api.addPurchaseItem(draft.id, selectedProductId, quantity, unitCost);
			selectedProductId = '';
			addQuantity = '1';
			addUnitCost = '';
		} catch (err) {
			error = failure(err, t('purchases.addItemFailed'));
		} finally {
			busy = false;
		}
	}

	function startEditLine(productId: string, quantity: string, unitCost: string) {
		editingProductId = productId;
		editQuantity = quantity;
		editUnitCost = unitCost;
		error = null;
	}

	async function saveEditLine(productId: string) {
		const quantity = normalizeDecimalInput(editQuantity, 3);
		const unitCost = normalizeDecimalInput(editUnitCost, 2);
		if (quantity === null || unitCost === null) {
			error = t('validation.decimal', { decimals: quantity === null ? 3 : 2 });
			return;
		}
		busy = true;
		error = null;
		try {
			draft = await api.setPurchaseItem(draft.id, productId, quantity, unitCost);
			editingProductId = null;
		} catch (err) {
			error = failure(err, t('purchases.updateItemFailed'));
		} finally {
			busy = false;
		}
	}

	async function removeLine(productId: string) {
		busy = true;
		error = null;
		try {
			draft = await api.removePurchaseItem(draft.id, productId);
			if (editingProductId === productId) editingProductId = null;
		} catch (err) {
			error = failure(err, t('purchases.removeItemFailed'));
		} finally {
			busy = false;
		}
	}

	function addPaymentRow() {
		const defaultAmount = remainingCents > 0n ? formatCents(remainingCents) : '';
		paymentRows = [
			...paymentRows,
			{ key: nextPaymentKey++, paymentMethodId: '', amount: defaultAmount }
		];
	}

	function removePaymentRow(key: number) {
		paymentRows = paymentRows.filter((row) => row.key !== key);
		if (paymentRows.length === 0) {
			paymentRows = [{ key: nextPaymentKey++, paymentMethodId: '', amount: '' }];
		}
	}

	function fillRemainingCash() {
		const target = formatCents(cashTargetCents);
		const first = paymentRows[0];
		if (!first) {
			paymentRows = [{ key: nextPaymentKey++, paymentMethodId: '', amount: target }];
		} else {
			paymentRows = [{ key: first.key, paymentMethodId: first.paymentMethodId, amount: target }];
		}
	}

	function resetPaymentRows() {
		paymentRows = [{ key: nextPaymentKey++, paymentMethodId: '', amount: '' }];
	}

	function setFullOnAccount() {
		onAccountInput = draft.total;
		resetPaymentRows();
	}

	/// The credit or the supplier moved the cash target, so legs typed against
	/// the previous one are stale; start the payment section clean.
	function applyAvailableCredit() {
		onAccountInput = formatCents(minCents(totalCents, availableCreditCents));
		resetPaymentRows();
	}

	async function completePurchase() {
		if (onAccountError !== null) return;
		if (paymentAmountError) {
			error = t('validation.decimal', { decimals: 2 });
			return;
		}
		busy = true;
		error = null;
		try {
			const hasOnAccount = activeOnAccountCents > 0n;
			const onAccountParam =
				hasOnAccount && onAccountNormalized !== null ? onAccountNormalized : undefined;
			const payments: PurchasePayment[] =
				totalCents === 0n || cashTargetCents === 0n
					? []
					: paymentRows
							.filter((row) => row.paymentMethodId !== '' || row.amount.trim() !== '')
							.map((row) => ({
								payment_method_id: row.paymentMethodId,
								// Normalized from the row itself. Indexing `paymentAmounts` here
								// mismatched after the filter and dropped the typed amount.
								amount: normalizeDecimalInput(row.amount, 2) ?? ''
							}));

			const result = await api.completePurchase(
				draft.id,
				payments,
				completionNote.trim() || undefined,
				onAccountParam
			);
			const creditAppliedCents = parseCents(result.credit_applied) ?? 0n;
			completedBanner = {
				result,
				onAccount: onAccountParam ?? null,
				creditApplied: creditAppliedCents > 0n ? result.credit_applied : null
			};
			onAccountInput = '';
			completionNote = '';
			paymentRows = [{ key: nextPaymentKey++, paymentMethodId: '', amount: '' }];
			editingProductId = null;
			await invalidateAll();
		} catch (err) {
			error = failure(err, t('purchases.completeFailed'));
		} finally {
			busy = false;
		}
	}

	async function cancelDraft() {
		busy = true;
		error = null;
		try {
			await api.cancelPurchase(draft.id);
			onAccountInput = '';
			completionNote = '';
			paymentRows = [{ key: nextPaymentKey++, paymentMethodId: '', amount: '' }];
			editingProductId = null;
			await invalidateAll();
		} catch (err) {
			error = failure(err, t('purchases.cancelFailed'));
		} finally {
			busy = false;
		}
	}

	let historyCounter = $derived.by(() => {
		if (data.total === 0) return t('purchases.emptyHistoryCount');
		const from = data.offset + 1;
		const to = data.offset + data.historyItems.length;
		return tp('purchases.range', data.total, { from, to });
	});
</script>

<div class="mb-6 flex items-center justify-between gap-4">
	<div>
		<h1 class="text-xl font-semibold tracking-tight">{t('purchases.title')}</h1>
		<p class="mt-1 text-sm text-muted-foreground">
			{t('purchases.description')}
		</p>
	</div>
</div>

{#if completedBanner}
	<div class="mb-4 rounded-lg border border-primary/40 bg-primary/5 px-4 py-3 text-sm" role="status">
		<div class="font-medium">
			{t('purchases.completedBanner', {
				id: completedBanner.result.purchase_id.slice(0, 8),
				total: formatMoney(completedBanner.result.total)
			})}
		</div>
		<div class="text-xs text-muted-foreground">
			{t('purchases.movementSummary', {
				stock: tp('purchases.stockEntries', completedBanner.result.movement_ids.length),
				payments: tp(
					'purchases.walletPayments',
					completedBanner.result.payment_movement_ids.length
				)
			})}
			{#if completedBanner.onAccount}
				{t('purchases.onAccountLine', { amount: formatMoney(completedBanner.onAccount) })}
			{/if}
			{#if completedBanner.creditApplied}
				{t('purchases.creditAppliedLine', { amount: formatMoney(completedBanner.creditApplied) })}
			{/if}
		</div>
	</div>
{/if}

<!-- Active Draft Workspace -->
<section class="mb-8 rounded-lg border border-border p-4">
	<div class="mb-4 flex flex-wrap items-center justify-between gap-3 border-b border-border pb-3">
		<div class="flex items-center gap-2">
			<h2 class="text-base font-semibold">{t('purchases.openDraft')}</h2>
			<span class="font-mono text-xs text-muted-foreground" title={draft.id}>
				#{draft.id.slice(0, 8)}
			</span>
			<Badge variant="secondary">{tp('common.itemCount', draft.item_count)}</Badge>
		</div>
		<div class="flex items-center gap-3">
			<div class="text-right">
				<div class="text-xs text-muted-foreground">{t('purchases.serverTotal')}</div>
				<div class="text-lg font-semibold tabular-nums">{formatMoney(draft.total)}</div>
			</div>
			<Button variant="outline" size="sm" disabled={busy} onclick={cancelDraft}>
				{t('purchases.cancelDraft')}
			</Button>
		</div>
	</div>

	<!-- Supplier selection -->
	<div class="mb-4 grid gap-2 sm:max-w-md">
		<Label for="draft-supplier">{t('purchases.supplier')}</Label>
		<select
			id="draft-supplier"
			class="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
			value={draft.supplier_id ?? ''}
			disabled={busy}
			onchange={onSupplierChange}
		>
			<option value="">{t('purchases.selectSupplier')}</option>
			{#if draft.supplier_id && !data.suppliers.some((s) => s.id === draft.supplier_id)}
				<option value={draft.supplier_id}>
					{t('purchases.inactiveSupplier', {
						name: draft.supplier_name ?? t('purchases.inactiveSupplierName')
					})}
				</option>
			{/if}
			{#each data.suppliers as s (s.id)}
				<option value={s.id}>
					{s.name}{s.tax_id ? ` (${s.tax_id})` : ''}
				</option>
			{/each}
		</select>
		{#if data.suppliers.length === 0}
			<p class="text-xs text-muted-foreground">
				{t('purchases.noSuppliers')}
				<a href="/suppliers?new=1" class="underline">{t('purchases.createSupplier')}</a>
				{t('purchases.createSupplierAfter')}
			</p>
		{/if}
	</div>

	<!-- Add item form -->
	<form class="mb-4 grid gap-3 sm:grid-cols-[1fr_7rem_9rem_auto] sm:items-end" onsubmit={onAddItem}>
		<div class="grid gap-1.5">
			<Label for="add-product">{t('common.product')}</Label>
			<select
				id="add-product"
				class="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
				bind:value={selectedProductId}
				disabled={busy}
			>
				<option value="">{t('purchases.selectProduct')}</option>
				{#each data.products as p (p.id)}
					<option value={p.id}>
						{p.name}{p.sku ? ` · ${p.sku}` : ''}
					</option>
				{/each}
			</select>
		</div>

		<div class="grid gap-1.5">
			<Label for="add-qty">{t('common.quantity')}</Label>
			<Input
				id="add-qty"
				type="text"
				inputmode="decimal"
				bind:value={addQuantity}
				placeholder="1"
				class="tabular-nums"
				required
			/>
		</div>

		<div class="grid gap-1.5">
			<Label for="add-cost">{t('common.unitCost')}</Label>
			<Input
				id="add-cost"
				type="text"
				inputmode="decimal"
				bind:value={addUnitCost}
				placeholder="0.00"
				class="tabular-nums"
				required
			/>
		</div>

		<Button type="submit" size="sm" class="h-9" disabled={busy}>{t('purchases.addItem')}</Button>
	</form>

	<!-- Draft lines table -->
	{#if draft.items.length === 0}
		<div class="mb-4 rounded-md border border-dashed border-border p-6 text-center text-sm text-muted-foreground">
			{t('purchases.emptyDraft')}
		</div>
	{:else}
		<div class="mb-4 overflow-hidden rounded-md border border-border">
			<Table>
				<TableHeader>
					<TableRow>
						<TableHead>{t('common.product')}</TableHead>
						<TableHead class="text-right">{t('common.quantity')}</TableHead>
						<TableHead class="text-right">{t('common.unitCost')}</TableHead>
						<TableHead class="text-right">{t('common.subtotal')}</TableHead>
						<TableHead class="text-right">{t('common.actions')}</TableHead>
					</TableRow>
				</TableHeader>
				<TableBody>
					{#each draft.items as item (item.product_id)}
						<TableRow>
							<TableCell class="font-medium">{item.product_name}</TableCell>
							{#if editingProductId === item.product_id}
								<TableCell class="text-right">
									<Input
										type="text"
										inputmode="decimal"
										bind:value={editQuantity}
										class="ml-auto h-8 w-24 text-right tabular-nums"
									/>
								</TableCell>
								<TableCell class="text-right">
									<Input
										type="text"
										inputmode="decimal"
										bind:value={editUnitCost}
										class="ml-auto h-8 w-28 text-right tabular-nums"
									/>
								</TableCell>
								<TableCell class="text-right tabular-nums text-muted-foreground">
									{formatMoney(item.subtotal)}
								</TableCell>
								<TableCell class="text-right">
									<div class="flex justify-end gap-1">
										<Button
											size="sm"
											variant="outline"
											disabled={busy}
											onclick={() => saveEditLine(item.product_id)}>{t('common.saveInline')}</Button
										>
										<Button
											size="sm"
											variant="ghost"
											onclick={() => (editingProductId = null)}>{t('common.cancel')}</Button
										>
									</div>
								</TableCell>
							{:else}
								<TableCell class="text-right tabular-nums"
									>{quantityLabel(item.quantity)}</TableCell
								>
								<TableCell class="text-right tabular-nums"
									>{formatMoney(item.unit_cost)}</TableCell
								>
								<TableCell class="text-right font-medium tabular-nums">
									{formatMoney(item.subtotal)}
								</TableCell>
								<TableCell class="text-right">
									<div class="flex justify-end gap-1">
										<Button
											size="sm"
											variant="ghost"
											disabled={busy}
											onclick={() =>
												startEditLine(item.product_id, item.quantity, item.unit_cost)}
											>{t('common.edit')}</Button
										>
										<Button
											size="sm"
											variant="ghost"
											disabled={busy}
											onclick={() => removeLine(item.product_id)}>{t('common.remove')}</Button
										>
									</div>
								</TableCell>
							{/if}
						</TableRow>
					{/each}
				</TableBody>
			</Table>
		</div>
	{/if}

	<!-- Payment & confirmation -->
	<div class="border-t border-border pt-4">
		{#if draft.supplier_id && selectedSupplier && totalCents > 0n}
			<div class="mb-4 rounded-md border border-border bg-muted/20 p-3">
				<div class="mb-2 flex flex-wrap items-center justify-between gap-2">
					<Label for="purchase-on-account" class="text-sm font-semibold"
						>{t('purchases.onAccount')}</Label
					>
					<div class="flex flex-wrap items-center gap-1.5">
						{#if availableCreditCents > 0n}
							<Button
								type="button"
								variant="outline"
								size="sm"
								disabled={busy}
								onclick={applyAvailableCredit}
							>
								{t('purchases.useCredit')}
							</Button>
						{/if}
						<Button
							type="button"
							variant="outline"
							size="sm"
							disabled={busy}
							onclick={setFullOnAccount}
						>
							{t('purchases.fullOnAccount')}
						</Button>
						{#if onAccountTrimmed !== ''}
							<Button
								type="button"
								variant="ghost"
								size="sm"
								disabled={busy}
								onclick={() => (onAccountInput = '')}
							>
								{t('common.clear')}
							</Button>
						{/if}
					</div>
				</div>

				<div class="grid gap-3 sm:grid-cols-[12rem_1fr] sm:items-start">
					<div>
						<Input
							id="purchase-on-account"
							type="text"
							inputmode="decimal"
							placeholder="0.00"
							bind:value={onAccountInput}
							disabled={busy || draft.items.length === 0}
							class="tabular-nums"
						/>
						{#if onAccountError}
							<p class="mt-1 text-xs text-destructive" role="alert">{onAccountError}</p>
						{/if}
					</div>

					<div class="grid gap-1 text-xs">
						{#if activeOnAccountCents > 0n}
							<div class="flex items-center justify-between gap-4 tabular-nums">
								<span class="text-muted-foreground">{t('purchases.cashToPayNow')}</span>
								<span class="font-medium">{cashTargetDisplay}</span>
							</div>
						{/if}
						{#if availableCreditCents > 0n}
							<div class="flex items-center justify-between gap-4 tabular-nums text-primary">
								<span>
									{activeOnAccountCents > 0n
										? t('purchases.applyAvailableCredit')
										: t('purchases.availableCredit')}
								</span>
								<span class="font-medium">
									{activeOnAccountCents > 0n
										? `−${formatMoney(creditAppliedPreviewCents)}`
										: formatMoney(selectedSupplier.available_credit)}
								</span>
							</div>
							{#if activeOnAccountCents > 0n}
								<p class="text-muted-foreground">
									{#if debtAddedPreviewCents > 0n}
										{t('purchases.addsPayable', {
											amount: formatMoney(debtAddedPreviewCents)
										})}
									{:else}
										{t('purchases.coveredByCredit')}
									{/if}
								</p>
							{/if}
						{/if}
						{#if limitPreview}
							<div
								class={cn(
									'flex items-center justify-between gap-4 tabular-nums',
									!limitPreview.unlimited && limitPreview.exceedsByCents > 0n
										? 'font-medium text-destructive'
										: 'text-muted-foreground'
								)}
							>
								<span>{t('purchases.remainingLimit')}</span>
								<span>
									{#if limitPreview.unlimited}
										{t('common.unlimited')}
									{:else if limitPreview.cashOnly && activeOnAccountCents === 0n}
										{t('common.cashOnly', { amount: formatMoney(0n) })}
									{:else if limitPreview.exceedsByCents > 0n}
										{t('purchases.exceedsBy', {
											amount: formatMoney(0n),
											over: formatMoney(limitPreview.exceedsByCents)
										})}
									{:else}
										{formatMoney(limitPreview.remainingCents)}
									{/if}
								</span>
							</div>
						{/if}
					</div>
				</div>
			</div>
		{/if}

		<div class="mb-2 flex items-center justify-between gap-2">
			<h3 class="text-sm font-semibold">{t('purchases.cashPayment')}</h3>
			{#if totalCents > 0n && cashTargetCents > 0n}
				<div class="flex items-center gap-2">
					<Button type="button" variant="ghost" size="sm" onclick={fillRemainingCash}>
						{activeOnAccountCents > 0n
							? t('purchases.fillRemainingCash', { amount: cashTargetDisplay })
							: t('purchases.fillExactTotal', { total: formatMoney(draft.total) })}
					</Button>
					<Button type="button" variant="outline" size="sm" onclick={addPaymentRow}>
						{t('purchases.splitPayment')}
					</Button>
				</div>
			{/if}
		</div>

		{#if totalCents === 0n}
			<p class="mb-3 text-xs text-muted-foreground">
				{t('purchases.zeroTotal')}
			</p>
		{:else if cashTargetCents === 0n && activeOnAccountCents > 0n}
			<p class="mb-3 text-xs text-muted-foreground">
				{t('purchases.coveredByAccount')}
			</p>
		{:else}
			<div class="mb-3 grid gap-2">
				{#each paymentRows as row (row.key)}
					<div class="grid gap-2 sm:grid-cols-[1fr_10rem_auto] sm:items-center">
						<select
							aria-label={t('purchases.paymentMethod')}
							class="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
							bind:value={row.paymentMethodId}
							disabled={busy}
						>
							<option value="">{t('purchases.selectPaymentMethod')}</option>
							{#each data.methods as m (m.id)}
								<option value={m.id}>{m.name} ({m.wallet_name})</option>
							{/each}
						</select>

						<Input
							type="text"
							inputmode="decimal"
							aria-label={t('purchases.paymentAmount')}
							placeholder="0.00"
							bind:value={row.amount}
							class="tabular-nums"
							disabled={busy}
						/>

						{#if paymentRows.length > 1}
							<Button
								type="button"
								variant="ghost"
								size="sm"
								onclick={() => removePaymentRow(row.key)}>{t('common.remove')}</Button
							>
						{/if}
					</div>
				{/each}
			</div>

			{#if paymentAmountError}
				<p class="mb-3 text-xs text-destructive" role="alert">
					{t('validation.decimal', { decimals: 2 })}
				</p>
			{/if}

			<p class="mb-3 text-xs text-muted-foreground tabular-nums">
				{activeOnAccountCents > 0n ? t('purchases.cashCovered') : t('purchases.coveredNow')}:
				{t('purchases.paymentProgress', {
					paid: formatMoney(paidCents),
					limit: cashTargetDisplay
				})}
				{#if onAccountError === null && remainingCents !== 0n}
					· {t('purchases.remainingAmount', { amount: formatMoney(remainingCents) })}
				{/if}
			</p>
		{/if}

		<div class="flex flex-wrap items-end justify-between gap-3">
			<div class="grid grow gap-1.5 sm:max-w-md">
				<Label for="purchase-note">{t('purchases.noteOptional')}</Label>
				<Input
					id="purchase-note"
					bind:value={completionNote}
					placeholder={t('purchases.notePlaceholder')}
					disabled={busy}
				/>
			</div>

			<Button
				type="button"
				disabled={busy ||
					draft.items.length === 0 ||
					!draft.supplier_id ||
					onAccountError !== null ||
					paymentAmountError}
				onclick={completePurchase}
			>
				{busy
					? t('purchases.processing')
					: t('purchases.completePurchase', { total: formatMoney(draft.total) })}
			</Button>
		</div>

		{#if error}
			<p class="mt-3 text-sm text-destructive" role="alert">{error}</p>
		{/if}
	</div>
</section>

<!-- History Section -->
<section>
	<div class="mb-3 flex flex-wrap items-center justify-between gap-3">
		<h2 class="text-base font-semibold">{t('purchases.history')}</h2>
		<div class="flex items-center gap-1">
			{#each [
				{ id: 'completed', label: t('purchases.completed') },
				{ id: 'cancelled', label: t('purchases.cancelled') },
				{ id: 'all', label: t('purchases.all') }
			] as tab (tab.id)}
				<Button
					size="sm"
					variant={data.statusTab === tab.id ? 'default' : 'outline'}
					onclick={() => goto(purchasesUrl({ status: tab.id, page: 1 }))}
				>
					{tab.label}
				</Button>
			{/each}
		</div>
	</div>

	{#if data.historyItems.length === 0}
		<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
			{t('purchases.emptyHistory')}
		</div>
	{:else}
		<div class="overflow-hidden rounded-lg border border-border">
			<Table>
				<TableHeader>
					<TableRow>
						<TableHead>{t('common.when')}</TableHead>
						<TableHead>{t('purchases.purchase')}</TableHead>
						<TableHead>{t('purchases.supplier')}</TableHead>
						<TableHead>{t('common.items')}</TableHead>
						<TableHead>{t('common.status')}</TableHead>
						<TableHead class="text-right">{t('common.total')}</TableHead>
						<TableHead class="text-right">{t('common.actions')}</TableHead>
					</TableRow>
				</TableHeader>
				<TableBody>
					{#each data.historyItems as purchase (purchase.id)}
						{@const stamp = purchase.completed_at ?? purchase.created_at}
						<TableRow class="cursor-pointer" onclick={() => (inspected = purchase)}>
							<TableCell class="text-muted-foreground">
								{stamp ? formatDateTime(stamp) : t('common.none')}
							</TableCell>
							<TableCell class="font-mono text-xs" title={purchase.id}>
								<button type="button" class="text-left">{purchase.id.slice(0, 8)}</button>
							</TableCell>
							<TableCell>{purchase.supplier_name ?? t('common.none')}</TableCell>
							<TableCell>
								<Badge variant="secondary">{tp('common.itemCount', purchase.item_count)}</Badge>
							</TableCell>
							<TableCell>
								<Badge variant={purchase.status === 'completed' ? 'outline' : 'secondary'}>
									{purchase.status}
								</Badge>
							</TableCell>
							<TableCell class="text-right font-medium tabular-nums">
								{formatMoney(purchase.total)}
							</TableCell>
							<TableCell class="text-right">
								{#if purchase.status === 'completed'}
									<Button
										variant="outline"
										size="sm"
										href={`/operations/purchases/${purchase.id}/return`}
										onclick={(event: MouseEvent) => event.stopPropagation()}
									>
										{t('purchases.returnAction')}
									</Button>
								{/if}
							</TableCell>
						</TableRow>
					{/each}
				</TableBody>
			</Table>
		</div>

		<div class="mt-3 flex items-center justify-between gap-4 text-sm text-muted-foreground">
			<span>{historyCounter}</span>

			{#if data.lastPage > 1}
				<div class="flex items-center gap-2">
					<Button
						variant="outline"
						size="sm"
						disabled={data.page <= 1}
						onclick={() => goto(purchasesUrl({ page: data.page - 1 }))}>{t('common.previous')}</Button
					>
					<span class="tabular-nums"
						>{t('common.pageOf', { page: data.page, total: data.lastPage })}</span
					>
					<Button
						variant="outline"
						size="sm"
						disabled={data.page >= data.lastPage}
						onclick={() => goto(purchasesUrl({ page: data.page + 1 }))}>{t('common.next')}</Button
					>
				</div>
			{/if}
		</div>
	{/if}
</section>

<!-- Detail Sheet -->
<Sheet open={inspected !== null} onOpenChange={(o) => !o && (inspected = null)}>
	<SheetContent side="right" class="overflow-y-auto sm:max-w-xl">
		{#if inspected}
			<SheetHeader>
				<SheetTitle>{t('purchases.detailTitle', { id: inspected.id.slice(0, 8) })}</SheetTitle>
				<SheetDescription>
					{t('purchases.detailSubtitle', {
						supplier: inspected.supplier_name ?? t('purchases.noSupplier'),
						status: inspected.status
					})}
				</SheetDescription>
			</SheetHeader>

			<dl class="grid grid-cols-[7rem_1fr] gap-x-4 gap-y-2 px-4 text-sm">
				<dt class="text-muted-foreground">{t('purchases.supplier')}</dt>
				<dd>{inspected.supplier_name ?? t('common.none')}</dd>
				<dt class="text-muted-foreground">{t('common.status')}</dt>
				<dd>
					<Badge variant={inspected.status === 'completed' ? 'outline' : 'secondary'}>
						{inspected.status}
					</Badge>
				</dd>
				<dt class="text-muted-foreground">{t('common.total')}</dt>
				<dd class="font-semibold tabular-nums">{formatMoney(inspected.total)}</dd>
				<dt class="text-muted-foreground">{t('common.note')}</dt>
				<dd>{inspected.note ?? t('common.none')}</dd>
				<dt class="text-muted-foreground">{t('common.created')}</dt>
				<dd class="text-muted-foreground">{formatDateTime(inspected.created_at)}</dd>
				{#if inspected.completed_at}
					<dt class="text-muted-foreground">{t('purchases.completed')}</dt>
					<dd class="text-muted-foreground">{formatDateTime(inspected.completed_at)}</dd>
				{/if}
			</dl>

			<div class="px-4 pt-2">
				<div class="mb-2 flex items-center justify-between gap-2">
					<h3 class="text-sm font-semibold">{t('common.items')}</h3>
					{#if inspected.status === 'completed'}
						<Button
							variant="outline"
							size="sm"
							href={`/operations/purchases/${inspected.id}/return`}
						>
							{t('purchases.returnGoods')}
						</Button>
					{/if}
				</div>
				{#if inspected.items.length === 0}
					<p class="text-sm text-muted-foreground">{t('purchases.noItems')}</p>
				{:else}
					<div class="overflow-hidden rounded-md border border-border">
						<Table>
							<TableHeader>
								<TableRow>
									<TableHead>{t('common.product')}</TableHead>
									<TableHead class="text-right">{t('purchases.qty')}</TableHead>
									<TableHead class="text-right">{t('common.unitCost')}</TableHead>
									<TableHead class="text-right">{t('common.subtotal')}</TableHead>
								</TableRow>
							</TableHeader>
							<TableBody>
								{#each inspected.items as item (item.product_id)}
									<TableRow>
										<TableCell>{item.product_name}</TableCell>
										<TableCell class="text-right tabular-nums"
											>{quantityLabel(item.quantity)}</TableCell
										>
										<TableCell class="text-right tabular-nums"
											>{formatMoney(item.unit_cost)}</TableCell
										>
										<TableCell class="text-right font-medium tabular-nums">
											{formatMoney(item.subtotal)}
										</TableCell>
									</TableRow>
								{/each}
							</TableBody>
						</Table>
					</div>
				{/if}
			</div>
		{/if}
	</SheetContent>
</Sheet>
