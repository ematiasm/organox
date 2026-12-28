<script lang="ts">
	import { untrack } from 'svelte';
	import { invalidateAll } from '$app/navigation';
	import {
		api,
		ApiError,
		type PurchaseReturn,
		type SurplusMode
	} from '$lib/api/client';
	import { maxCents, minCents, parseCents } from '$lib/money';
	import { commercialPdfPath, isCommercialPdfAvailable } from '$lib/pdf';
	import {
		formatDateTime,
		formatDocNumber,
		formatMoney,
		formatNumber,
		t,
		tp
	} from '$lib/i18n/index.svelte.ts';
	import ReversalDialog from '$lib/components/reversal-dialog.svelte';
	import PdfActions from '$lib/components/pdf-actions.svelte';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';

	let { data } = $props();

	const summary = $derived(data.summary);

	// Quantities are local input state; they start at zero and reset after a
	// successful return.
	let quantities = $state<Record<string, number>>(
		untrack(() =>
			Object.fromEntries((data.summary?.items ?? []).map((line) => [line.product_id, 0]))
		)
	);
	let surplusMode = $state<SurplusMode>('wallet_refund');
	let reason = $state('');
	let error = $state<string | null>(null);
	let refreshNotice = $state<string | null>(null);
	let busy = $state(false);
	let created = $state<PurchaseReturn | null>(null);
	let reverseTarget = $state<PurchaseReturn | null>(null);

	// One idempotency key per intended return, kept across failures for
	// identical retries and cleared whenever form inputs change or after POST.
	let idempotencyKey: string | null = null;

	$effect(() => {
		void [reason, surplusMode, ...Object.entries(quantities)];
		idempotencyKey = null;
	});

	const isCompleted = $derived(summary?.purchase_status === 'completed');

	const selectedUnits = $derived(
		Object.values(quantities).reduce(
			(sum, quantity) => sum + (Number.isFinite(quantity) ? quantity : 0),
			0
		)
	);

	// Preview of estimated return total, debt cancellation, and paid surplus.
	// The server always remains the authoritative calculator.
	const preview = $derived.by(() => {
		if (!summary) {
			return { totalCents: 0n, debtCents: 0n, surplusCents: 0n, walletCapCents: 0n };
		}
		let totalFloat = 0;
		for (const line of summary.items) {
			const qty = quantities[line.product_id] ?? 0;
			if (!Number.isFinite(qty) || qty <= 0) continue;
			const costCents = parseCents(line.unit_cost) ?? 0n;
			totalFloat += qty * Number(costCents);
		}
		const totalCents = BigInt(Math.round(totalFloat));
		const outstandingCents = maxCents(parseCents(summary.purchase_outstanding) ?? 0n, 0n);
		const debtCents = minCents(totalCents, outstandingCents);
		const surplusCents = maxCents(totalCents - debtCents, 0n);
		const walletCapCents = maxCents(parseCents(summary.wallet_refundable_capacity) ?? 0n, 0n);
		return { totalCents, debtCents, surplusCents, walletCapCents };
	});

	const walletRefundExceedsCapacity = $derived(
		surplusMode === 'wallet_refund' &&
			preview.surplusCents > 0n &&
			preview.surplusCents > preview.walletCapCents
	);

	// The reason is optional: a return can be recorded with a quantity alone.
	const canSubmit = $derived(!busy && isCompleted && selectedUnits > 0);

	function failure(err: unknown, fallback: string): string {
		if (err instanceof ApiError) {
			return err.problem?.detail ?? t('purchaseReturn.rejected', { status: err.status });
		}
		return fallback;
	}

	/** A quantity keeps up to three decimals and is never padded like money. */
	function quantityLabel(raw: string | number): string {
		const value = Number(raw);
		return Number.isFinite(value) ? formatNumber(value, { maximumFractionDigits: 3 }) : String(raw);
	}

	function unitLabel(units: number): string {
		return tp('common.unitCount', units, { count: quantityLabel(units) });
	}

	function setQuantity(productId: string, raw: string): void {
		const parsed = Number(raw);
		// No clamping to the returnable maximum: the server owns that check and
		// its 409 detail is what the operator sees.
		quantities[productId] = Number.isFinite(parsed) ? Math.max(0, parsed) : 0;
	}

	/** Plain-HTTP-safe idempotency key generator (works on LAN/tailnet without HTTPS). */
	function newIdempotencyKey(): string {
		if (typeof crypto.randomUUID === 'function') return crypto.randomUUID();

		const bytes = new Uint8Array(16);
		if (typeof crypto.getRandomValues === 'function') {
			crypto.getRandomValues(bytes);
			return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
		}

		return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
	}

	function reversalFailure(err: unknown): string {
		if (err instanceof ApiError) {
			if (err.problem?.detail) return err.problem.detail;
			if (err.status === 404) return t('reversal.notFound');
			if (err.status === 409) return t('reversal.conflict');
			return t('reversal.failed', { status: err.status });
		}
		return t('reversal.networkFailed');
	}

	async function confirmReverse(reason: string) {
		const ret = reverseTarget;
		if (!ret) return;
		try {
			await api.reversePurchaseReturn(ret.id, { reason });
		} catch (e) {
			throw new Error(reversalFailure(e));
		}
		reverseTarget = null;
		try {
			await invalidateAll();
		} catch {
			refreshNotice = t('reversal.refreshFailed');
		}
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (!canSubmit || !summary) return;

		error = null;
		refreshNotice = null;
		busy = true;
		let ret: PurchaseReturn;
		try {
			idempotencyKey ??= newIdempotencyKey();
			const items = Object.entries(quantities)
				.filter(
					([productId, quantity]) =>
						summary.items.some((line) => line.product_id === productId) && quantity > 0
				)
				.map(([productId, quantity]) => ({ product_id: productId, quantity: String(quantity) }));

			ret = await api.createPurchaseReturn(data.purchaseId, {
				...(reason.trim() ? { reason: reason.trim() } : {}),
				items,
				surplus_mode: surplusMode,
				idempotency_key: idempotencyKey
			});
		} catch (e) {
			error = failure(e, t('purchaseReturn.issueFailed'));
			busy = false;
			return;
		}

		created = ret;
		idempotencyKey = null;
		reason = '';
		for (const productId of Object.keys(quantities)) quantities[productId] = 0;
		try {
			await invalidateAll();
		} catch {
			refreshNotice = t('purchaseReturn.refreshFailed');
		} finally {
			busy = false;
		}
	}
</script>

{#if data.notFound || !summary}
	<div class="mb-4">
		<h1 class="text-xl font-semibold tracking-tight">{t('purchaseReturn.title')}</h1>
	</div>
	<div
		class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground"
		role="status"
	>
		{t('purchaseReturn.notFound')}
	</div>
	<div class="mt-4">
		<Button variant="outline" href="/operations/purchases">{t('purchaseReturn.back')}</Button>
	</div>
{:else if !isCompleted}
	<div class="mb-4 flex items-center justify-between gap-4">
		<div>
			<h1 class="text-xl font-semibold tracking-tight">{t('purchaseReturn.title')}</h1>
			<p class="mt-1 text-sm text-muted-foreground">
				{t('purchases.purchase')}
				({summary.purchase_status})
			</p>
		</div>
		<Button variant="outline" href="/operations/purchases">{t('purchaseReturn.back')}</Button>
	</div>
	<div
		class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground"
		role="status"
	>
		{t('purchaseReturn.onlyCompleted')}
	</div>
{:else}
	{@const purchaseDocNumber = formatDocNumber('purchase', summary.purchase_doc_number)}
	<div class="mb-4 flex flex-wrap items-start justify-between gap-4">
		<div>
			<h1 class="text-xl font-semibold tracking-tight">{t('purchaseReturn.title')}</h1>
			<p class="mt-1 text-sm text-muted-foreground">
				{t('purchases.purchase')}
				{#if purchaseDocNumber}
					<span class="font-mono font-medium text-foreground tabular-nums">{purchaseDocNumber}</span>
				{/if}
				{#if summary.supplier_name}
					· {summary.supplier_name}
				{/if}
				{t('purchaseReturn.subtitle')}
			</p>
		</div>
		<Button variant="outline" href="/operations/purchases">{t('purchaseReturn.back')}</Button>
	</div>

	{#if error}
		<p class="mb-4 text-sm text-destructive" role="alert">{error}</p>
	{/if}

	{#if refreshNotice}
		<p class="mb-4 text-sm text-muted-foreground" role="status">{refreshNotice}</p>
	{/if}

	{#if created}
		{@const createdDocNumber = formatDocNumber('purchase_return', created.doc_number)}
		{@const createdPayDocNumber = formatDocNumber('payment', created.payment_doc_number)}
		<div class="issued mb-6 rounded-lg border border-border p-4 text-sm" role="status">
			<strong>{t('purchaseReturn.recorded')}</strong>
			{#if createdDocNumber}
				<span class="mx-1 font-mono font-semibold tabular-nums">{createdDocNumber}</span>
			{/if}
			{#if createdPayDocNumber}
				<Badge variant="secondary" class="mr-1 font-mono text-xs tabular-nums">
					{createdPayDocNumber}
				</Badge>
			{/if}
			{t('purchaseReturn.totalLine', { total: formatMoney(created.total) })}
			<ul class="mt-2 space-y-0.5 text-muted-foreground">
				{#if Number(created.debt_cancelled) > 0}
					<li>
						{t('purchaseReturn.payableCancelled', {
							amount: formatMoney(created.debt_cancelled)
						})}
					</li>
				{/if}
				{#if Number(created.credit_granted) > 0}
					<li>
						{t('purchaseReturn.creditGranted', {
							amount: formatMoney(created.credit_granted)
						})}
					</li>
				{/if}
				{#each created.refunds as refund, i (refund.wallet_id + ':' + refund.payment_method_id + ':' + i)}
					<li>
						{t('purchaseReturn.walletRefund', {
							wallet: refund.wallet_name,
							method: refund.payment_method_name,
							amount: formatMoney(refund.amount)
						})}
					</li>
				{/each}
			</ul>
		</div>
	{/if}

	<section class="mb-6 grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
		<div class="rounded-lg border border-border p-4">
			<div class="text-xs text-muted-foreground">{t('purchaseReturn.purchaseTotal')}</div>
			<div class="mt-1 text-lg font-semibold tabular-nums">
				{formatMoney(summary.purchase_total)}
			</div>
		</div>
		<div class="rounded-lg border border-border p-4">
			<div class="text-xs text-muted-foreground">{t('purchaseReturn.alreadyReturned')}</div>
			<div class="mt-1 text-lg font-semibold tabular-nums">
				{formatMoney(summary.returned_total)}
			</div>
		</div>
		<div class="rounded-lg border border-border p-4">
			<div class="text-xs text-muted-foreground">{t('purchaseReturn.openPayable')}</div>
			<div class="mt-1 text-lg font-semibold tabular-nums">
				{formatMoney(summary.purchase_outstanding)}
			</div>
		</div>
		<div class="rounded-lg border border-border p-4">
			<div class="text-xs text-muted-foreground">{t('purchaseReturn.walletCapacity')}</div>
			<div class="mt-1 text-lg font-semibold tabular-nums">
				{formatMoney(summary.wallet_refundable_capacity)}
			</div>
		</div>
	</section>

	<form onsubmit={submit} novalidate>
		<div class="mb-4 overflow-hidden rounded-lg border border-border">
			<Table>
				<TableHeader>
					<TableRow>
						<TableHead>{t('common.product')}</TableHead>
						<TableHead class="text-right">{t('common.unitCost')}</TableHead>
						<TableHead class="text-right">{t('purchaseReturn.purchased')}</TableHead>
						<TableHead class="text-right">{t('purchaseReturn.alreadyReturned')}</TableHead>
						<TableHead>{t('purchaseReturn.returnNow')}</TableHead>
					</TableRow>
				</TableHeader>
				<TableBody>
					{#each summary.items as line (line.product_id)}
						{@const fullyReturned = Number(line.returnable_quantity) === 0}
						<TableRow
							id={`return-line-${line.product_id}`}
							class={fullyReturned ? 'opacity-60' : ''}
						>
							<TableCell class="font-medium">{line.product_name}</TableCell>
							<TableCell class="text-right tabular-nums">{formatMoney(line.unit_cost)}</TableCell>
							<TableCell class="text-right tabular-nums"
								>{quantityLabel(line.quantity)}</TableCell
							>
							<TableCell class="text-right tabular-nums"
								>{quantityLabel(line.returned_quantity)}</TableCell
							>
							<TableCell>
								<div class="flex flex-wrap items-center gap-2">
									<Input
										id={`return-qty-${line.product_id}`}
										type="number"
										min="0"
										max={line.returnable_quantity}
										step="any"
										value={quantities[line.product_id] ?? 0}
										disabled={busy || fullyReturned}
										class="w-24"
										aria-label={t('purchaseReturn.unitsToReturn', { product: line.product_name })}
										oninput={(event) => setQuantity(line.product_id, event.currentTarget.value)}
									/>
									{#if fullyReturned}
										<Badge variant="secondary">{t('purchaseReturn.fullyReturned')}</Badge>
									{:else}
										<span class="text-xs text-muted-foreground tabular-nums">
											{tp(
												'purchaseReturn.left',
												Number(line.returnable_quantity),
												{ count: quantityLabel(line.returnable_quantity) }
											)}
										</span>
									{/if}
								</div>
							</TableCell>
						</TableRow>
					{/each}
				</TableBody>
			</Table>
		</div>

		<fieldset class="mb-4 max-w-xl rounded-lg border border-border p-4">
			<legend class="px-1 text-sm font-medium">{t('purchaseReturn.surplusLegend')}</legend>
			<p class="mb-3 text-xs text-muted-foreground">
				{t('purchaseReturn.surplusIntro', {
					amount: formatMoney(summary.purchase_outstanding)
				})}
			</p>
			<div class="grid gap-2">
				<label
					class="flex cursor-pointer items-start gap-2.5 rounded-md border border-border p-2.5 text-sm"
				>
					<input
						id="surplus-mode-wallet"
						type="radio"
						name="surplus_mode"
						value="wallet_refund"
						bind:group={surplusMode}
						disabled={busy}
						class="mt-0.5"
					/>
					<span>
						<span class="font-medium">{t('purchaseReturn.walletOption')}</span>
						<span class="block text-xs text-muted-foreground">
							{t('purchaseReturn.walletOptionHelp', {
								amount: formatMoney(summary.wallet_refundable_capacity)
							})}
						</span>
					</span>
				</label>
				<label
					class="flex cursor-pointer items-start gap-2.5 rounded-md border border-border p-2.5 text-sm"
				>
					<input
						id="surplus-mode-credit"
						type="radio"
						name="surplus_mode"
						value="supplier_credit"
						bind:group={surplusMode}
						disabled={busy}
						class="mt-0.5"
					/>
					<span>
						<span class="font-medium">{t('purchaseReturn.creditOption')}</span>
						<span class="block text-xs text-muted-foreground">
							{t('purchaseReturn.creditOptionHelp')}
						</span>
					</span>
				</label>
			</div>
			{#if walletRefundExceedsCapacity}
				<p class="mt-2 text-xs text-destructive" role="alert">
					{t('purchaseReturn.exceedsCapacity', {
						amount: formatMoney(preview.surplusCents),
						capacity: formatMoney(summary.wallet_refundable_capacity)
					})}
					{t('purchaseReturn.exceedsAdviceCredit', {
						option: t('purchaseReturn.creditOption')
					})}
				</p>
			{/if}
		</fieldset>

		<div class="mb-4 grid max-w-xl gap-1">
			<Label for="return-reason"
				>{t('common.reason')} ({t('common.optional')})</Label
			>
			<textarea
				id="return-reason"
				rows="3"
				maxlength="500"
				bind:value={reason}
				placeholder={t('purchaseReturn.reasonPlaceholder')}
				class="flex min-h-20 w-full rounded-md border border-input bg-transparent px-2.5 py-2 text-sm shadow-xs outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50"
			></textarea>
			<span id="reason-counter" class="text-xs text-muted-foreground tabular-nums">
				{tp('purchaseReturn.characters', reason.length)}
			</span>
		</div>

		<div id="return-summary" class="mb-4 rounded-md border border-border bg-muted/30 p-3 text-sm">
			{t('purchaseReturn.summary', { units: unitLabel(selectedUnits) })}
			<span class="font-semibold tabular-nums">{formatMoney(preview.totalCents)}</span>
			{#if preview.totalCents > 0n}
				{t('purchaseReturn.summarySplit', {
					debt: formatMoney(preview.debtCents),
					surplus: formatMoney(preview.surplusCents),
					destination:
						surplusMode === 'supplier_credit'
							? t('purchaseReturn.asCredit')
							: t('purchaseReturn.toWallets')
				})}
			{/if}
		</div>

		<Button type="submit" disabled={!canSubmit}>
			{busy ? t('purchaseReturn.recording') : t('purchaseReturn.record')}
		</Button>
	</form>

	<section class="mt-8">
		<div class="mb-3 flex items-center justify-between gap-4">
			<h2 class="text-lg font-semibold">{t('purchaseReturn.issuedTitle')}</h2>
			<span class="text-sm text-muted-foreground">
				{tp('purchaseReturn.returnCount', summary.returns.length)}
			</span>
		</div>

		{#if summary.returns.length === 0}
			<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
				{t('purchaseReturn.empty')}
			</div>
		{:else}
			<div class="overflow-hidden rounded-lg border border-border">
				<Table id="purchase-returns-table">
					<TableHeader>
						<TableRow>
							<TableHead>{t('common.number')}</TableHead>
							<TableHead>{t('common.when')}</TableHead>
							<TableHead>{t('common.operator')}</TableHead>
							<TableHead>{t('common.reason')}</TableHead>
							<TableHead class="text-right">{t('common.total')}</TableHead>
							<TableHead>{t('purchaseReturn.lines')}</TableHead>
							<TableHead>{t('purchaseReturn.settlement')}</TableHead>
						</TableRow>
					</TableHeader>
					<TableBody>
						{#each summary.returns as ret (ret.id)}
							<TableRow>
								<TableCell class="whitespace-nowrap font-mono text-xs font-medium tabular-nums">
									<div class="flex flex-wrap items-center gap-1.5">
										<span>{formatDocNumber('purchase_return', ret.doc_number) ?? t('common.none')}</span>
										{#if ret.is_reversed}
											<Badge variant="destructive" class="font-sans text-[11px]">
												{t('reversal.reversed')}
											</Badge>
										{/if}
									</div>
								</TableCell>
								<TableCell class="text-muted-foreground">
									{formatDateTime(ret.created_at)}
								</TableCell>
								<TableCell class="text-muted-foreground">
									{ret.operator?.display_name ?? t('common.none')}
								</TableCell>
								<TableCell class="whitespace-normal">
									<div>{ret.reason ?? t('common.none')}</div>
									{#if ret.is_reversed}
										<div class="mt-1 text-xs text-muted-foreground">
											{t('reversal.reversedAt')}:
											{ret.reversed_at ? formatDateTime(ret.reversed_at) : t('common.none')}
										</div>
										{#if ret.reversal_reason}
											<div class="text-xs text-muted-foreground">
												{t('reversal.reversalReason')}: {ret.reversal_reason}
											</div>
										{/if}
									{/if}
								</TableCell>
								<TableCell class="text-right font-medium tabular-nums"
									>{formatMoney(ret.total)}</TableCell
								>
								<TableCell class="whitespace-normal">
									<ul class="space-y-0.5 text-xs">
										{#each ret.items as item (item.product_id)}
											<li>
												{t('purchaseReturn.lineItem', {
													product: item.product_name,
													quantity: quantityLabel(item.quantity),
													price: formatMoney(item.unit_cost),
													subtotal: formatMoney(item.subtotal)
												})}
											</li>
										{/each}
									</ul>
								</TableCell>
								<TableCell class="whitespace-normal">
									{@const retPayDocNumber = formatDocNumber('payment', ret.payment_doc_number)}
									{#if retPayDocNumber}
										<div class="mb-1 flex items-center gap-1 text-xs">
											<span class="text-muted-foreground">{t('purchaseReturn.refundPayment')}:</span>
											<Badge variant="secondary" class="font-mono text-[11px] tabular-nums">
												{retPayDocNumber}
											</Badge>
										</div>
									{/if}
									<ul class="space-y-0.5 text-xs">
										{#if Number(ret.debt_cancelled) > 0}
											<li>
												{t('purchaseReturn.debtCancelled', {
													amount: formatMoney(ret.debt_cancelled)
												})}
											</li>
										{/if}
										{#if Number(ret.credit_granted) > 0}
											<li>
												{t('purchaseReturn.supplierCredit', {
													amount: formatMoney(ret.credit_granted)
												})}
											</li>
										{/if}
										{#each ret.refunds as refund, i (refund.wallet_id + ':' + refund.payment_method_id + ':' + i)}
											<li>
												{t('purchaseReturn.refundRow', {
													wallet: refund.wallet_name,
													method: refund.payment_method_name,
													amount: formatMoney(refund.amount)
												})}
											</li>
										{/each}
										{#if Number(ret.debt_cancelled) === 0 && Number(ret.credit_granted) === 0 && ret.refunds.length === 0}
											<li class="text-muted-foreground">{t('purchaseReturn.zeroCost')}</li>
										{/if}
									</ul>
									{#if !ret.is_reversed}
										<Button
											type="button"
											variant="destructive"
											size="xs"
											class="mt-2"
											onclick={() => (reverseTarget = ret)}
										>
											{t('reversal.action')}
										</Button>
									{/if}
									{#if isCommercialPdfAvailable('purchase_return')}
										<div class="mt-2">
											<PdfActions
												compact
												path={commercialPdfPath('purchase_return', ret.id)}
												filename={formatDocNumber('purchase_return', ret.doc_number) ?? undefined}
											/>
										</div>
									{/if}
								</TableCell>
							</TableRow>
						{/each}
					</TableBody>
				</Table>
			</div>
		{/if}
	</section>
{/if}

<ReversalDialog
	open={reverseTarget !== null}
	title={t('reversal.purchaseReturnTitle')}
	description={t('reversal.purchaseReturnDescription')}
	onConfirm={confirmReverse}
	onClose={() => (reverseTarget = null)}
/>
