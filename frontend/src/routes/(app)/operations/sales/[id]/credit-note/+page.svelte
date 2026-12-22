<script lang="ts">
	import { untrack } from 'svelte';
	import { afterNavigate, invalidateAll } from '$app/navigation';
	import {
		api,
		ApiError,
		type CreditNote,
		type CreditNoteSurplusMode
	} from '$lib/api/client';
	import { formatCents, maxCents, minCents, parseCents } from '$lib/money';
	import {
		formatDateTime,
		formatDocNumber,
		formatMoney,
		formatNumber,
		t,
		tp
	} from '$lib/i18n/index.svelte.ts';
	import ReversalDialog from '$lib/components/reversal-dialog.svelte';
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

	const credits = $derived(data.credits);

	// Quantities are local input state, not money. They start at zero for the
	// loaded lines and are reset after a successful note.
	let quantities = $state<Record<string, number>>(
		untrack(() =>
			Object.fromEntries((data.credits?.items ?? []).map((line) => [line.product_id, 0]))
		)
	);
	let surplusMode = $state<CreditNoteSurplusMode>('wallet_refund');
	let reason = $state('');
	let error = $state<string | null>(null);
	// Non-blocking: the note is created; only the screen refresh failed.
	let refreshNotice = $state<string | null>(null);
	let busy = $state(false);
	let created = $state<CreditNote | null>(null);
	let reverseTarget = $state<CreditNote | null>(null);

	// A movement deep link names one already-issued note: bring its row into view
	// once the router's own scroll reset has run, so the scroll is not undone.
	afterNavigate(() => {
		if (typeof document === 'undefined') return;
		const id = data.focusedNoteId;
		if (!id) return;
		document.getElementById(`credit-note-row-${id}`)?.scrollIntoView({ block: 'center' });
	});

	// One idempotency key per intended note, kept across failures for identical
	// retries and cleared whenever form inputs change or after a successful POST.
	let idempotencyKey: string | null = null;

	$effect(() => {
		void [reason, surplusMode, ...Object.entries(quantities)];
		idempotencyKey = null;
	});

	const hasCustomer = $derived(Boolean(credits?.customer_id));

	$effect(() => {
		if (!hasCustomer && surplusMode === 'customer_credit') {
			surplusMode = 'wallet_refund';
		}
	});

	/** Only units are counted here; every money amount is the server's string. */
	const selectedUnits = $derived(
		Object.values(quantities).reduce(
			(sum, quantity) => sum + (Number.isFinite(quantity) ? quantity : 0),
			0
		)
	);

	// Preview of estimated credit-note total, debt cancellation, and paid surplus.
	// The server always remains the authoritative calculator.
	const preview = $derived.by(() => {
		if (!credits) {
			return { totalCents: 0n, debtCents: 0n, surplusCents: 0n, walletCapCents: 0n };
		}
		let totalFloat = 0;
		for (const line of credits.items) {
			const qty = quantities[line.product_id] ?? 0;
			if (!Number.isFinite(qty) || qty <= 0) continue;
			const priceCents = parseCents(line.unit_price) ?? 0n;
			totalFloat += qty * Number(priceCents);
		}
		const totalCents = BigInt(Math.round(totalFloat));
		const outstandingCents = maxCents(parseCents(credits.sale_outstanding) ?? 0n, 0n);
		const debtCents = minCents(totalCents, outstandingCents);
		const surplusCents = maxCents(totalCents - debtCents, 0n);
		const walletCapCents = maxCents(parseCents(credits.wallet_refundable_capacity) ?? 0n, 0n);
		return { totalCents, debtCents, surplusCents, walletCapCents };
	});

	const walletRefundExceedsCapacity = $derived(
		surplusMode === 'wallet_refund' &&
			preview.surplusCents > 0n &&
			preview.surplusCents > preview.walletCapCents
	);

	// The reason is optional: a return can be recorded with a quantity alone.
	const canSubmit = $derived(!busy && selectedUnits > 0);

	function failure(err: unknown, fallback: string): string {
		if (err instanceof ApiError) {
			return err.problem?.detail ?? t('creditNote.rejected', { status: err.status });
		}
		return fallback;
	}

	/** A quantity keeps up to three decimals and is never padded like money. */
	function quantityLabel(raw: string): string {
		const value = Number(raw);
		return Number.isFinite(value) ? formatNumber(value, { maximumFractionDigits: 3 }) : raw;
	}

	function unitLabel(units: number): string {
		return tp('common.unitCount', units, {
			count: formatNumber(units, { maximumFractionDigits: 3 })
		});
	}

	function setQuantity(productId: string, raw: string): void {
		const parsed = Number(raw);
		// No clamping to the returnable maximum: the server owns that check and
		// its 409 detail is what the operator sees.
		quantities[productId] = Number.isFinite(parsed) ? Math.max(0, parsed) : 0;
	}

	/**
	 * A key that survives one intended note. `crypto.randomUUID` exists only in
	 * secure contexts, and this app is served over plain HTTP on a LAN or a
	 * tailnet on purpose, so fall back to `getRandomValues` and then to a
	 * timestamp: the server only needs the same string on a retry, not a UUID.
	 */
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
		const note = reverseTarget;
		if (!note) return;
		try {
			await api.reverseCreditNote(note.id, { reason });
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
		if (!canSubmit || !credits) return;

		error = null;
		refreshNotice = null;
		busy = true;
		let note: CreditNote;
		try {
			idempotencyKey ??= newIdempotencyKey();
			const items = Object.entries(quantities)
				.filter(
					([productId, quantity]) =>
						credits.items.some((line) => line.product_id === productId) && quantity > 0
				)
				.map(([productId, quantity]) => ({ product_id: productId, quantity: String(quantity) }));

			note = await api.createCreditNote(data.saleId, {
				...(reason.trim() ? { reason: reason.trim() } : {}),
				items,
				surplus_mode: surplusMode,
				idempotency_key: idempotencyKey
			});
		} catch (e) {
			// The key is kept for identical retries and cleared automatically if the
			// operator edits any field.
			error = failure(e, t('creditNote.issueFailed'));
			busy = false;
			return;
		}

		// The note exists on the server now: show it and reset the form before
		// the refresh, so a failed refresh cannot hide a created note or invite
		// a retry that would issue a second one.
		created = note;
		idempotencyKey = null;
		reason = '';
		for (const productId of Object.keys(quantities)) quantities[productId] = 0;
		try {
			// The notes list and the returnable quantities both come from the
			// load, so one invalidation refreshes the whole screen.
			await invalidateAll();
		} catch {
			refreshNotice = t('creditNote.refreshFailed');
		} finally {
			busy = false;
		}
	}
</script>

{#if data.notFound || !credits}
	<div class="mb-4">
		<h1 class="text-xl font-semibold tracking-tight">{t('creditNote.title')}</h1>
	</div>
	<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground" role="status">
		{t('creditNote.notFound')}
	</div>
	<div class="mt-4">
		<Button variant="outline" href="/operations/sales">{t('creditNote.back')}</Button>
	</div>
{:else}
	{@const saleDocNumber = formatDocNumber('sale', credits.sale_doc_number)}
	<div class="mb-4 flex flex-wrap items-start justify-between gap-4">
		<div>
			<h1 class="text-xl font-semibold tracking-tight">{t('creditNote.title')}</h1>
			<p class="mt-1 text-sm text-muted-foreground">
				{t('sales.sale')}
				{#if saleDocNumber}
					<span class="font-mono font-medium text-foreground tabular-nums">{saleDocNumber}</span>
				{/if}
				{#if credits.customer_name}
					· {credits.customer_name}
				{/if}
				{t('creditNote.subtitle')}
			</p>
		</div>
		<Button variant="outline" href="/operations/sales">{t('creditNote.back')}</Button>
	</div>

	{#if error}
		<p class="mb-4 text-sm text-destructive" role="alert">{error}</p>
	{/if}

	{#if refreshNotice}
		<p class="mb-4 text-sm text-muted-foreground" role="status">{refreshNotice}</p>
	{/if}

	{#if created}
		{@const createdDocNumber = formatDocNumber('credit_note', created.doc_number)}
		{@const createdPayDocNumber = formatDocNumber('payment', created.payment_doc_number)}
		<div class="issued mb-6 rounded-lg border border-border p-4 text-sm" role="status">
			<strong>{t('creditNote.issued')}</strong>
			{#if createdDocNumber}
				<span class="mx-1 font-mono font-semibold tabular-nums">{createdDocNumber}</span>
			{/if}
			{#if createdPayDocNumber}
				<Badge variant="secondary" class="mr-1 font-mono text-xs tabular-nums">
					{createdPayDocNumber}
				</Badge>
			{/if}
			{t('creditNote.issuedTotal', {
				total: formatMoney(created.total)
			})}
			<ul class="mt-2 space-y-0.5 text-muted-foreground">
				{#if Number(created.debt_cancelled) > 0}
					<li>{t('creditNote.debtCancelled', { amount: formatMoney(created.debt_cancelled) })}</li>
				{/if}
				{#if Number(created.credit_granted) > 0}
					<li>
						{t('creditNote.creditGranted', { amount: formatMoney(created.credit_granted) })}
					</li>
				{/if}
				<!-- One refund per wallet and payment method; the key names both, and the
				     index keeps it unique if a note ever repeats a tender. -->
				{#each created.refunds as refund, i (refund.wallet_id + ':' + refund.payment_method_id + ':' + i)}
					<li>
						{t('creditNote.walletRefund', {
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
			<div class="text-xs text-muted-foreground">{t('creditNote.saleTotal')}</div>
			<div class="mt-1 text-lg font-semibold tabular-nums">{formatMoney(credits.sale_total)}</div>
		</div>
		<div class="rounded-lg border border-border p-4">
			<div class="text-xs text-muted-foreground">{t('creditNote.alreadyRefunded')}</div>
			<div class="mt-1 text-lg font-semibold tabular-nums">
				{formatMoney(credits.refunded_total)}
			</div>
		</div>
		<div class="rounded-lg border border-border p-4">
			<div class="text-xs text-muted-foreground">{t('creditNote.openBalance')}</div>
			<div class="mt-1 text-lg font-semibold tabular-nums">
				{formatMoney(credits.sale_outstanding)}
			</div>
		</div>
		<div class="rounded-lg border border-border p-4">
			<div class="text-xs text-muted-foreground">{t('creditNote.walletCapacity')}</div>
			<div class="mt-1 text-lg font-semibold tabular-nums">
				{formatMoney(credits.wallet_refundable_capacity)}
			</div>
		</div>
	</section>

	<form onsubmit={submit} novalidate>
		<div class="mb-4 overflow-hidden rounded-lg border border-border">
			<Table>
				<TableHeader>
					<TableRow>
						<TableHead>{t('common.product')}</TableHead>
						<TableHead class="text-right">{t('creditNote.unitPrice')}</TableHead>
						<TableHead class="text-right">{t('creditNote.sold')}</TableHead>
						<TableHead class="text-right">{t('creditNote.alreadyCredited')}</TableHead>
						<TableHead>{t('creditNote.returnNow')}</TableHead>
					</TableRow>
				</TableHeader>
				<TableBody>
					{#each credits.items as line (line.product_id)}
						<!-- Zero at any decimal scale: the contract is a decimal string, not the literal "0". -->
						{@const fullyReturned = Number(line.returnable_quantity) === 0}
						<TableRow
							id={`return-line-${line.product_id}`}
							class={fullyReturned ? 'opacity-60' : ''}
						>
							<TableCell class="font-medium">{line.product_name}</TableCell>
							<TableCell class="text-right tabular-nums">{formatMoney(line.unit_price)}</TableCell>
							<TableCell class="text-right tabular-nums">{quantityLabel(line.quantity)}</TableCell>
							<TableCell class="text-right tabular-nums"
								>{quantityLabel(line.credited_quantity)}</TableCell
							>
							<TableCell>
								<div class="flex flex-wrap items-center gap-2">
									<Input
										id={`return-qty-${line.product_id}`}
										type="number"
										min="0"
										max={line.returnable_quantity}
										step="1"
										value={quantities[line.product_id] ?? 0}
										disabled={busy || fullyReturned}
										class="w-24"
										aria-label={t('creditNote.unitsToReturn', { product: line.product_name })}
										oninput={(event) => setQuantity(line.product_id, event.currentTarget.value)}
									/>
									{#if fullyReturned}
										<Badge variant="secondary">{t('creditNote.fullyReturned')}</Badge>
									{:else}
										<span class="text-xs text-muted-foreground tabular-nums">
											{tp('creditNote.left', Number(line.returnable_quantity), {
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
			<legend class="px-1 text-sm font-medium">{t('creditNote.surplusLegend')}</legend>
			<p class="mb-3 text-xs text-muted-foreground">
				{t('creditNote.surplusIntro', { amount: formatMoney(credits.sale_outstanding) })}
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
						<span class="font-medium">{t('creditNote.walletOption')}</span>
						<span class="block text-xs text-muted-foreground">
							{t('creditNote.walletOptionHelp', {
								amount: formatMoney(credits.wallet_refundable_capacity)
							})}
						</span>
					</span>
				</label>
				<label
					class="flex items-start gap-2.5 rounded-md border border-border p-2.5 text-sm {hasCustomer
						? 'cursor-pointer'
						: 'cursor-not-allowed opacity-60'}"
				>
					<input
						id="surplus-mode-credit"
						type="radio"
						name="surplus_mode"
						value="customer_credit"
						bind:group={surplusMode}
						disabled={busy || !hasCustomer}
						class="mt-0.5"
					/>
					<span>
						<span class="font-medium">{t('creditNote.creditOption')}</span>
						<span class="block text-xs text-muted-foreground">
							{#if hasCustomer}
								{t('creditNote.creditOptionHelp')}
							{:else}
								{t('creditNote.creditOptionUnavailable')}
							{/if}
						</span>
					</span>
				</label>
			</div>
			{#if walletRefundExceedsCapacity}
				<p class="mt-2 text-xs text-destructive" role="alert">
					{t('creditNote.exceedsCapacity', {
						amount: formatMoney(preview.surplusCents),
						capacity: formatMoney(credits.wallet_refundable_capacity)
					})}
					{#if hasCustomer}
						{t('creditNote.exceedsAdviceCredit', { option: t('creditNote.creditOption') })}
					{:else}
						{t('creditNote.exceedsAdviceReduce')}
					{/if}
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
				maxlength="200"
				bind:value={reason}
				placeholder={t('creditNote.reasonPlaceholder')}
				class="flex min-h-20 w-full rounded-md border border-input bg-transparent px-2.5 py-2 text-sm shadow-xs outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50"
			></textarea>
			<span id="reason-counter" class="text-xs text-muted-foreground tabular-nums">
				{tp('creditNote.characters', reason.length)}
			</span>
		</div>

		<p id="return-summary" class="mb-4 rounded-md border border-border bg-muted/30 p-3 text-sm">
			{t('creditNote.summary', { units: unitLabel(selectedUnits) })}
			<span class="font-semibold tabular-nums">{formatMoney(preview.totalCents)}</span>
			{#if preview.totalCents > 0n}
				{t('creditNote.summarySplit', {
					debt: formatMoney(preview.debtCents),
					surplus: formatMoney(preview.surplusCents),
					destination:
						surplusMode === 'customer_credit'
							? t('creditNote.asCredit')
							: t('creditNote.toWallets')
				})}
			{/if}
		</p>

		<Button type="submit" disabled={!canSubmit}>
			{busy ? t('creditNote.issuing') : t('creditNote.issue')}
		</Button>
	</form>

	<section class="mt-8">
		<div class="mb-3 flex items-center justify-between gap-4">
			<h2 class="text-lg font-semibold">{t('creditNote.listTitle')}</h2>
			<span class="text-sm text-muted-foreground">
				{tp('creditNote.noteCount', credits.credit_notes.length)}
			</span>
		</div>

		{#if credits.credit_notes.length === 0}
			<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
				{t('creditNote.empty')}
			</div>
		{:else}
			<div class="overflow-hidden rounded-lg border border-border">
				<Table id="credit-notes-table">
					<TableHeader>
						<TableRow>
							<TableHead>{t('common.number')}</TableHead>
							<TableHead>{t('common.when')}</TableHead>
							<TableHead>{t('common.operator')}</TableHead>
							<TableHead>{t('common.reason')}</TableHead>
							<TableHead class="text-right">{t('common.total')}</TableHead>
							<TableHead>{t('creditNote.lines')}</TableHead>
							<TableHead>{t('creditNote.settlement')}</TableHead>
						</TableRow>
					</TableHeader>
					<TableBody>
						{#each credits.credit_notes as note (note.id)}
							{@const isFocused = data.focusedNoteId === note.id}
							<TableRow
								id={`credit-note-row-${note.id}`}
								data-focused={isFocused ? 'true' : undefined}
								class={isFocused ? 'bg-muted/55' : undefined}
							>
								<TableCell class="whitespace-nowrap font-mono text-xs font-medium tabular-nums">
									<div class="flex flex-wrap items-center gap-1.5">
										<span>{formatDocNumber('credit_note', note.doc_number) ?? t('common.none')}</span>
										{#if note.is_reversed}
											<Badge variant="destructive" class="font-sans text-[11px]">
												{t('reversal.reversed')}
											</Badge>
										{/if}
									</div>
								</TableCell>
								<TableCell class="text-muted-foreground">{formatDateTime(note.created_at)}</TableCell>
								<TableCell class="text-muted-foreground"
									>{note.operator?.display_name ?? t('common.none')}</TableCell
								>
								<TableCell class="whitespace-normal">
									<div>{note.reason ?? t('common.none')}</div>
									{#if note.is_reversed}
										<div class="mt-1 text-xs text-muted-foreground">
											{t('reversal.reversedAt')}:
											{note.reversed_at ? formatDateTime(note.reversed_at) : t('common.none')}
										</div>
										{#if note.reversal_reason}
											<div class="text-xs text-muted-foreground">
												{t('reversal.reversalReason')}: {note.reversal_reason}
											</div>
										{/if}
									{/if}
								</TableCell>
								<TableCell class="text-right font-medium tabular-nums"
									>{formatMoney(note.total)}</TableCell
								>
								<TableCell class="whitespace-normal">
									<ul class="space-y-0.5 text-xs">
										{#each note.items as item (item.product_id)}
											<li>
												{t('creditNote.lineItem', {
													product: item.product_name,
													quantity: quantityLabel(item.quantity),
													price: formatMoney(item.unit_price),
													subtotal: formatMoney(item.subtotal)
												})}
											</li>
										{/each}
									</ul>
								</TableCell>
								<TableCell class="whitespace-normal">
									{@const notePayDocNumber = formatDocNumber('payment', note.payment_doc_number)}
									{#if notePayDocNumber}
										<div class="mb-1 flex items-center gap-1 text-xs">
											<span class="text-muted-foreground">{t('creditNote.refundPayment')}:</span>
											<Badge variant="secondary" class="font-mono text-[11px] tabular-nums">
												{notePayDocNumber}
											</Badge>
										</div>
									{/if}
									<ul class="space-y-0.5 text-xs">
										{#if Number(note.debt_cancelled) > 0}
											<li>
												{t('creditNote.debtCancelled', {
													amount: formatMoney(note.debt_cancelled)
												})}
											</li>
										{/if}
										{#if Number(note.credit_granted) > 0}
											<li>
												{t('creditNote.customerCredit', {
													amount: formatMoney(note.credit_granted)
												})}
											</li>
										{/if}
										{#each note.refunds as refund, i (refund.wallet_id + ':' + refund.payment_method_id + ':' + i)}
											<li>
												{t('creditNote.refundRow', {
													wallet: refund.wallet_name,
													method: refund.payment_method_name,
													amount: formatMoney(refund.amount)
												})}
											</li>
										{/each}
										{#if Number(note.debt_cancelled) === 0 && Number(note.credit_granted) === 0 && note.refunds.length === 0}
											<li class="text-muted-foreground">{t('creditNote.zeroAmount')}</li>
										{/if}
									</ul>
									{#if !note.is_reversed}
										<Button
											type="button"
											variant="destructive"
											size="xs"
											class="mt-2"
											onclick={() => (reverseTarget = note)}
										>
											{t('reversal.action')}
										</Button>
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
	title={t('reversal.creditNoteTitle')}
	description={t('reversal.creditNoteDescription')}
	onConfirm={confirmReverse}
	onClose={() => (reverseTarget = null)}
/>
