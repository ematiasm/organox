<script lang="ts">
	import {
		api,
		ApiError,
		type PurchaseReturn,
		type PurchaseReturnsSummary,
		type SurplusMode
	} from '$lib/api/client';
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
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { formatMoney, formatNumber, t, tp } from '$lib/i18n/index.svelte.ts';
	import {
		newPurchaseReturnIdempotencyKey,
		purchaseReturnPreview,
		purchaseReturnRequestLines
	} from '$lib/purchase-return-form';

	let {
		summary,
		onClose,
		onCreated
	}: {
		summary: PurchaseReturnsSummary | null;
		onClose: () => void;
		onCreated: (ret: PurchaseReturn) => void;
	} = $props();

	// Local form state, reset whenever a different purchase is opened. The
	// dialog stays mounted across opens, so stale quantities from a previous
	// purchase must never leak into the next one.
	let quantities = $state<Record<string, number>>({});
	let surplusMode = $state<SurplusMode>('wallet_refund');
	let reason = $state('');
	let error = $state<string | null>(null);
	let busy = $state(false);

	// One idempotency key per intended return, kept across failures for
	// identical retries and cleared whenever form inputs change or after POST.
	let idempotencyKey: string | null = null;

	let lastPurchaseId: string | null = null;

	$effect(() => {
		const purchaseId = summary?.purchase_id ?? null;
		if (purchaseId === lastPurchaseId) return;
		lastPurchaseId = purchaseId;
		quantities = Object.fromEntries((summary?.items ?? []).map((line) => [line.product_id, 0]));
		surplusMode = 'wallet_refund';
		reason = '';
		error = null;
		busy = false;
		idempotencyKey = null;
	});

	$effect(() => {
		void [reason, surplusMode, ...Object.entries(quantities)];
		idempotencyKey = null;
	});

	const isCompleted = $derived(summary?.purchase_status === 'completed');

	const selectedUnits = $derived(
		Object.values(quantities).reduce(
			(sum, quantity) => sum + (Number.isFinite(quantity) && quantity > 0 ? quantity : 0),
			0
		)
	);

	// Preview of estimated return total, debt cancellation, and paid surplus.
	// The server always remains the authoritative calculator.
	const preview = $derived.by(() => {
		if (!summary) {
			return { totalCents: 0n, debtCents: 0n, surplusCents: 0n, walletCapCents: 0n };
		}
		return purchaseReturnPreview(
			summary.items.map((line) => ({
				unit_cost: line.unit_cost,
				quantity: quantities[line.product_id] ?? 0
			})),
			summary.purchase_outstanding,
			summary.wallet_refundable_capacity
		);
	});

	const walletRefundExceedsCapacity = $derived(
		surplusMode === 'wallet_refund' && preview.surplusCents > preview.walletCapCents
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

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (!canSubmit || !summary) return;

		error = null;
		busy = true;
		try {
			idempotencyKey ??= newPurchaseReturnIdempotencyKey();
			const items = purchaseReturnRequestLines(
				quantities,
				summary.items.map((line) => line.product_id)
			);
			const ret = await api.createPurchaseReturn(summary.purchase_id, {
				...(reason.trim() ? { reason: reason.trim() } : {}),
				items,
				surplus_mode: surplusMode,
				idempotency_key: idempotencyKey
			});
			idempotencyKey = null;
			onCreated(ret);
		} catch (e) {
			error = failure(e, t('purchaseReturn.issueFailed'));
		} finally {
			busy = false;
		}
	}
</script>

<Dialog open={summary !== null} onOpenChange={(open) => !open && onClose()}>
	<DialogContent
		class="max-h-[85vh] overflow-y-auto sm:max-w-3xl"
		data-slot="purchase-return-create-dialog"
	>
		{#if summary}
			{@const current = summary}
			<DialogHeader>
				<DialogTitle>{t('purchaseReturn.title')}</DialogTitle>
				<DialogDescription>
					{t('purchases.purchase')}{#if current.supplier_name} · {current.supplier_name}{/if} {t('purchaseReturn.subtitle')}
				</DialogDescription>
			</DialogHeader>

			{#if !isCompleted}
				<div
					class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground"
					role="status"
				>
					{t('purchaseReturn.onlyCompleted')}
				</div>
				<DialogFooter>
					<Button variant="secondary" size="sm" onclick={onClose}>{t('common.close')}</Button>
				</DialogFooter>
			{:else}
				{#if error}
					<p class="text-sm text-destructive" role="alert">{error}</p>
				{/if}

				{#if Number(current.returnable_total) === 0}
					<p class="text-sm text-muted-foreground" role="status">
						{t('purchaseReturn.fullyReturned')}
					</p>
				{/if}

				<section class="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
					<div class="rounded-lg border border-border p-4">
						<div class="text-xs text-muted-foreground">{t('purchaseReturn.purchaseTotal')}</div>
						<div class="mt-1 text-lg font-semibold tabular-nums">
							{formatMoney(current.purchase_total)}
						</div>
					</div>
					<div class="rounded-lg border border-border p-4">
						<div class="text-xs text-muted-foreground">{t('purchaseReturn.alreadyReturned')}</div>
						<div class="mt-1 text-lg font-semibold tabular-nums">
							{formatMoney(current.returned_total)}
						</div>
					</div>
					<div class="rounded-lg border border-border p-4">
						<div class="text-xs text-muted-foreground">{t('purchaseReturn.openPayable')}</div>
						<div class="mt-1 text-lg font-semibold tabular-nums">
							{formatMoney(current.purchase_outstanding)}
						</div>
					</div>
					<div class="rounded-lg border border-border p-4">
						<div class="text-xs text-muted-foreground">{t('purchaseReturn.walletCapacity')}</div>
						<div class="mt-1 text-lg font-semibold tabular-nums">
							{formatMoney(current.wallet_refundable_capacity)}
						</div>
					</div>
				</section>

				<form class="min-w-0" onsubmit={submit} novalidate>
					<div class="mb-4 overflow-x-auto rounded-lg border border-border">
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
								{#each current.items as line (line.product_id)}
									{@const fullyReturned = Number(line.returnable_quantity) === 0}
									<TableRow
										id={`purchase-return-line-${line.product_id}`}
										class={fullyReturned ? 'opacity-60' : ''}
									>
										<TableCell class="font-medium">{line.product_name}</TableCell>
										<TableCell class="text-right tabular-nums">
											{formatMoney(line.unit_cost)}
										</TableCell>
										<TableCell class="text-right tabular-nums">
											{quantityLabel(line.quantity)}
										</TableCell>
										<TableCell class="text-right tabular-nums">
											{quantityLabel(line.returned_quantity)}
										</TableCell>
										<TableCell>
											<div class="flex flex-wrap items-center gap-2">
												<Input
													id={`purchase-return-qty-${line.product_id}`}
													type="number"
													min="0"
													max={line.returnable_quantity}
													step="any"
													value={quantities[line.product_id] ?? 0}
													disabled={busy || fullyReturned}
													class="w-24"
													aria-label={t('purchaseReturn.unitsToReturn', {
														product: line.product_name
													})}
													oninput={(event) =>
														setQuantity(line.product_id, event.currentTarget.value)}
												/>
												{#if fullyReturned}
													<Badge variant="secondary">
														{t('purchaseReturn.fullyReturned')}
													</Badge>
												{:else}
													<span class="text-xs text-muted-foreground tabular-nums">
														{tp('purchaseReturn.left', Number(line.returnable_quantity), {
															count: quantityLabel(line.returnable_quantity)
														})}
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
								amount: formatMoney(current.purchase_outstanding)
							})}
						</p>
						<div class="grid gap-2">
							<label
								class="flex cursor-pointer items-start gap-2.5 rounded-md border border-border p-2.5 text-sm"
							>
								<input
									id="purchase-return-surplus-wallet"
									type="radio"
									name="purchase_return_surplus_mode"
									value="wallet_refund"
									bind:group={surplusMode}
									disabled={busy}
									class="mt-0.5"
								/>
								<span>
									<span class="font-medium">{t('purchaseReturn.walletOption')}</span>
									<span class="block text-xs text-muted-foreground">
										{t('purchaseReturn.walletOptionHelp', {
											amount: formatMoney(current.wallet_refundable_capacity)
										})}
									</span>
								</span>
							</label>
							<label
								class="flex cursor-pointer items-start gap-2.5 rounded-md border border-border p-2.5 text-sm"
							>
								<input
									id="purchase-return-surplus-credit"
									type="radio"
									name="purchase_return_surplus_mode"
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
									capacity: formatMoney(current.wallet_refundable_capacity)
								})}
								{t('purchaseReturn.exceedsAdviceCredit', {
									option: t('purchaseReturn.creditOption')
								})}
							</p>
						{/if}
					</fieldset>

					<div class="mb-4 grid max-w-xl gap-1">
						<Label for="purchase-return-reason">
							{t('common.reason')} ({t('common.optional')})
						</Label>
						<textarea
							id="purchase-return-reason"
							rows="3"
							maxlength="500"
							bind:value={reason}
							placeholder={t('purchaseReturn.reasonPlaceholder')}
							class="flex min-h-20 w-full rounded-md border border-input bg-transparent px-2.5 py-2 text-sm shadow-xs outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50"
						></textarea>
						<span id="purchase-return-reason-counter" class="text-xs text-muted-foreground tabular-nums">
							{tp('purchaseReturn.characters', reason.length)}
						</span>
					</div>

					<div
						id="purchase-return-summary"
						class="mb-4 rounded-md border border-border bg-muted/30 p-3 text-sm"
					>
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

					<DialogFooter>
						<Button
							type="button"
							variant="outline"
							disabled={busy}
							onclick={onClose}
						>
							{t('common.cancel')}
						</Button>
						<Button type="submit" disabled={!canSubmit}>
							{busy ? t('purchaseReturn.recording') : t('purchaseReturn.record')}
						</Button>
					</DialogFooter>
				</form>
			{/if}
		{/if}
	</DialogContent>
</Dialog>
