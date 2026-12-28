<script lang="ts">
	import { untrack } from 'svelte';
	import {
	api,
	ApiError,
	type Customer,
	type Product,
	type Sale,
	type SaleItem
} from '$lib/api/client';
	import { createCatalogSearch } from '$lib/catalog-search.svelte.ts';
	import PartyPicker from '$lib/components/party-picker.svelte';
	import PdfActions from '$lib/components/pdf-actions.svelte';
	import { dueDateOverrideForComplete } from '$lib/dates';
	import { formatCents, minCents, normalizeDecimalInput, parseCents } from '$lib/money';
	import { formatDocNumber, formatMoney, t, tp } from '$lib/i18n/index.svelte.ts';
	import { salePdfPath } from '$lib/pdf';
	import {
		inStock,
		normalizeQuantity,
		posRows,
		productRows,
		quantityMayBeFractional,
		scanTarget,
		steppedQuantity,
		type PosRow,
		type QuantityRejection
	} from '$lib/pos.ts';
	import {
		PAYMENT_REFERENCE_MAX_LENGTH,
		PAYMENT_TENDER_NOTE_MAX_LENGTH,
		buildTenderPayload
	} from '$lib/operational-payments';
	import { currentAllowOutOfStockSales } from '$lib/settings.svelte.ts';
	import * as Select from '$lib/components/ui/select';

	let { data } = $props();

	// The server calculates the sale; this state only reflects its response.
	// The browser never adds or validates totals that may differ from the charge.
	// `data.sale` is copied to local state because mutations replace it without
	// navigation. A derived value would require a page reload for each response.
	let sale = $state<Sale>(untrack(() => data.sale));
	let selectedCustomer = $state<Customer | null>(untrack(() => data.selectedCustomer));
	let dueDateInput = $state(untrack(() => data.sale.due_date ?? ''));
	let updatingDueDate = $state(false);
	let onAccountInput = $state('');
	let error = $state<string | null>(null);
	let busy = $state(false);
	// One idempotency key per checkout attempt: kept across retries of the same
	// cart/payment snapshot and cleared whenever that snapshot changes or the
	// attempt succeeds.
	let checkoutIdempotencyKey: string | null = null;
	let scanInput: HTMLInputElement | undefined = $state();
	let completed = $state<{
		saleId: string;
		docNumber: number;
		paymentDocNumber: number | null;
		total: string;
		paid: string | null;
		method: string | null;
		destination: string | null;
		onAccount: string | null;
		creditApplied: string | null;
	} | null>(null);
	// Nothing is preselected: a charge must name a method explicitly.
	let paymentMethodId = $state('');
	let paymentReference = $state('');
	let paymentNote = $state('');
	let showPaymentDetails = $state(false);

	$effect(() => {
		void [
			sale.id,
			sale.items,
			sale.total,
			sale.customer_id,
			sale.due_date,
			paymentMethodId,
			paymentReference,
			paymentNote,
			onAccountInput,
			dueDateInput
		];
		checkoutIdempotencyKey = null;
	});

	// --- Customer picker ---
	//
	// The shared party searcher (odd/tasks/shared-searchers.md, T2) searches the
	// active registry server-side: a deactivated customer never appears, and the
	// one it already loaded is still clickable, which is how a refusal gets a
	// chance to be shown. It closes itself before handing the choice over; the
	// sale stays the only thing this page writes to.
	const customerChoice = $derived(
		sale.customer_id
			? {
					id: sale.customer_id,
					name: sale.customer_name ?? selectedCustomer?.name ?? t('pickers.noCustomer')
				}
			: null
	);

	// --- Product search ---
	//
	// The shared catalog searcher (odd/tasks/shared-searchers.md, T1) owns the
	// debounce, the in-flight sequence guard and the "the answer is only current
	// while its term is on screen" rule. A search goes through the server's
	// group-aware catalog search, so one hit arrives with its group equivalents
	// and their live stock (S24): one request, never one per member. The initial,
	// unsearched grid stays on the products the loader returned.
	const catalog = createCatalogSearch({
		describeError: (e) => (e instanceof ApiError ? e.message : t('pos.searchFailed'))
	});

	// Only rows that answer the term actually on screen are shown: a slow answer
	// for an older keystroke must not replace the newer one, and an unsearched
	// box keeps the loader's page.
	const rows = $derived<PosRow[]>(
		catalog.wanted === ''
			? productRows(data.products)
			: catalog.settled !== null
				? posRows(catalog.settled)
				: []
	);

	/** The stock a tile shows; a service has none, and an empty shelf says so
	 *  unless the store allows selling without stock. */
	function stockLabel(item: Product): string {
		if (item.stock === null || item.stock === undefined) return t('common.none');
		return inStock(item, allowOutOfStockSales) ? tp('common.unitCount', Number(item.stock)) : t('pos.outOfStockBadge');
	}

	const allowOutOfStockSales = $derived(currentAllowOutOfStockSales());

	const itemOf = $derived(
		(id: string) => sale.items.find((i) => i.product_id === id)
	);

	const selectedMethod = $derived(data.methods.find((m) => m.id === paymentMethodId) ?? null);

	// --- On-account preview (exact integer cents) ---
	//
	// The server still validates every amount and ceiling on completion. These
	// derivations exist only so the cashier sees what will be charged at the
	// till, how much available credit applies automatically (S8), and what
	// remains of the customer's limit (S7) before clicking Charge.
	const totalCents = $derived(parseCents(sale.total) ?? 0n);
	const onAccountTrimmed = $derived(onAccountInput.trim());
	// The input is canonicalized before it reaches the request: a comma decimal is
	// accepted, a thousands separator is not, and the rule travels with the
	// rejection instead of a client-side guess.
	const onAccountNormalized = $derived(
		!sale.customer_id || !selectedCustomer || onAccountTrimmed === ''
			? null
			: normalizeDecimalInput(onAccountTrimmed, 2)
	);
	const onAccountCents = $derived(
		onAccountNormalized === null ? null : parseCents(onAccountNormalized)
	);
	const onAccountError = $derived.by(() => {
		if (!sale.customer_id || !selectedCustomer || onAccountTrimmed === '') return null;
		if (onAccountNormalized === null) return t('validation.decimal', { decimals: 2 });
		const cents = parseCents(onAccountNormalized) ?? 0n;
		if (cents < 0n) return t('pos.amountNegative');
		if (cents > totalCents) return t('pos.amountExceedsTotal');
		return null;
	});
	const activeOnAccountCents = $derived(
		onAccountError === null && onAccountCents !== null ? onAccountCents : 0n
	);
	const toChargeCents = $derived(totalCents - activeOnAccountCents);
	const toChargeDisplay = $derived(
		onAccountError === null ? formatMoney(toChargeCents) : t('common.none')
	);
	// A 0.00 sale moves no money at the till, and a total covered by the account
	// does not need a method either: only a positive cash remainder does.
	const needsPaymentMethod = $derived(toChargeCents > 0n);
	const availableCreditCents = $derived(
		selectedCustomer ? (parseCents(selectedCustomer.available_credit) ?? 0n) : 0n
	);
	const creditAppliedPreviewCents = $derived(
		activeOnAccountCents > 0n && availableCreditCents > 0n
			? minCents(activeOnAccountCents, availableCreditCents)
			: 0n
	);
	const debtAddedPreviewCents = $derived(activeOnAccountCents - creditAppliedPreviewCents);
	const limitPreview = $derived.by(() => {
		if (!selectedCustomer) return null;
		if (selectedCustomer.credit_limit === null || selectedCustomer.credit_limit === undefined) {
			return { unlimited: true as const };
		}
		const limit = parseCents(selectedCustomer.credit_limit) ?? 0n;
		const balance = parseCents(selectedCustomer.balance) ?? 0n;
		const remaining = limit - (balance + activeOnAccountCents);
		return {
			unlimited: false as const,
			cashOnly: limit === 0n,
			limitText: selectedCustomer.credit_limit,
			remainingCents: remaining > 0n ? remaining : 0n,
			exceedsByCents: remaining < 0n ? -remaining : 0n
		};
	});
	const canComplete = $derived(
		!busy &&
			!completed &&
			sale.item_count > 0 &&
			onAccountError === null &&
			(!needsPaymentMethod || selectedMethod !== null)
	);

	/** Apply the server response, the cart's only source of truth. */
	function apply(next: Sale) {
		sale = next;
		error = null;
	}

	/**
	 * A key that survives one intended checkout. `crypto.randomUUID` exists only
	 * in secure contexts, and this app is served over plain HTTP on a LAN or a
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

	async function run(action: () => Promise<Sale>) {
		if (busy) return;
		busy = true;
		try {
			apply(await action());
		} catch (e) {
			error = e instanceof ApiError ? e.message : t('pos.updateFailed');
		} finally {
			busy = false;
		}
	}

	async function add(product: Product) {
		await run(() => api.addItem(sale.id, product.id, '1'));
	}

	/**
	 * The word for a quantity the till refuses, naming the unit when the rule
	 * is the unit's: a fractional value for a whole unit is rejected before it
	 * leaves the till, never rounded into a different sale.
	 */
	function quantityRejection(reason: QuantityRejection, item: SaleItem): string {
		switch (reason) {
			case 'notWhole':
				return t('pos.quantityWholeOnly', { unit: item.unit.name });
			case 'empty':
				return t('pos.quantityEmpty');
			case 'negative':
				return t('pos.quantityNegative');
			case 'invalid':
				return t('pos.quantityInvalid');
		}
	}

	async function changeQuantity(item: SaleItem, delta: number) {
		// The rule comes from `unit` on the sale item, so a line reloaded from
		// an open draft is judged by its own unit. `steppedQuantity` works in
		// thousandths and steps by whole amounts: a whole-unit row moves
		// 1 -> 2 -> 3, never through a fraction.
		const next = steppedQuantity(item.quantity, delta);
		await run(() => api.setItemQuantity(sale.id, item.product_id, next));
	}

	/**
	 * The manual quantity, committed on change. `step="1"` on the input is
	 * presentation only and is not validation: `normalizeQuantity` parses both
	 * decimal separators and rejects a fraction for a whole unit (and empty,
	 * negative or malformed input) before anything is sent, restoring the
	 * quantity the server last answered. `0` is the API's remove-the-line.
	 */
	async function commitQuantity(item: SaleItem, raw: string, input: HTMLInputElement) {
		if (busy) return;
		const result = normalizeQuantity(raw, item.unit);
		if (!result.ok) {
			error = quantityRejection(result.reason, item);
			input.value = item.quantity;
			return;
		}
		const current = normalizeQuantity(item.quantity, item.unit);
		if (current.ok && current.quantity === result.quantity) return;
		await run(() => api.setItemQuantity(sale.id, item.product_id, result.quantity));
	}

	async function remove(productId: string) {
		await run(() => api.removeItem(sale.id, productId));
	}

	async function complete() {
		if (!canComplete) return;
		busy = true;
		try {
			const hasOnAccount = activeOnAccountCents > 0n;
			const onAccountParam =
				hasOnAccount && onAccountNormalized !== null ? onAccountNormalized : undefined;
			const payments =
				needsPaymentMethod && selectedMethod
					? [
							buildTenderPayload({
								payment_method_id: selectedMethod.id,
								amount: formatCents(toChargeCents),
								reference_number: paymentReference,
								note: paymentNote
							})
						]
					: [];

			const dueDateParam = dueDateOverrideForComplete(dueDateInput, sale.due_date);
			checkoutIdempotencyKey ??= newIdempotencyKey();
			const done = await api.completeSale(
				sale.id,
				payments,
				onAccountParam,
				dueDateParam,
				checkoutIdempotencyKey
			);
			checkoutIdempotencyKey = null;
			// The sale moved the customer's balance, credit and limit preview;
			// read the account again instead of showing pre-sale numbers.
			if (sale.customer_id) {
				try {
					selectedCustomer = await api.getCustomer(sale.customer_id);
				} catch {
					// The sale is recorded: a stale preview beats a false failure.
				}
			}
			const creditAppliedCents = parseCents(done.credit_applied) ?? 0n;
			const tillPayment = payments[0] ?? null;
			completed = {
				saleId: done.sale_id,
				docNumber: done.doc_number,
				paymentDocNumber: done.payment_doc_number ?? null,
				total: done.total,
				paid: tillPayment ? tillPayment.amount : null,
				method: tillPayment ? (selectedMethod?.name ?? null) : null,
				destination: tillPayment ? (selectedMethod?.wallet_name ?? null) : null,
				onAccount: onAccountParam ?? null,
				creditApplied: creditAppliedCents > 0n ? done.credit_applied : null
			};
			paymentReference = '';
			paymentNote = '';
			showPaymentDetails = false;
			error = null;
		} catch (e) {
			// The server checks the sum, the method and the credit limit. A 409/422's
			// `problem.detail` is displayed verbatim, never replaced by a client-side guess.
			error =
				e instanceof ApiError
					? (e.problem?.detail ?? t('pos.rejected', { status: e.status }))
					: t('pos.chargeFailed');
		} finally {
			busy = false;
		}
	}

	async function cancel() {
		if (busy) return;
		busy = true;
		try {
			await api.cancelSale(sale.id);
			window.location.href = '/operations/pos';
		} catch (e) {
			error = e instanceof ApiError ? e.message : t('pos.cancelFailed');
		} finally {
			busy = false;
		}
	}

	/**
	 * The barcode scanner types and sends Enter.
	 *
	 * The rows must answer the term on screen; when the debounced search has not
	 * landed yet, this Enter waits for that one request instead of guessing from
	 * the loader's page. The pick itself lives in `pos.ts`, where the tests pin it.
	 */
	async function onScanKey(event: KeyboardEvent) {
		if (event.key !== 'Enter') return;
		event.preventDefault();
		const term = catalog.wanted;
		if (!term) return;

		// A settled answer already answers this term; otherwise this Enter waits
		// for that one request (the store drops the debounced one) instead of
		// guessing from the loader's page.
		const found = catalog.settled ?? (await catalog.run(term));
		if (found === null) return;
		const target = scanTarget(posRows(found), term, allowOutOfStockSales);
		if (!target) return;
		await add(target);
		catalog.reset();
	}

	function focusScan() {
		scanInput?.focus();
	}

	/**
	 * Attach or clear the draft's customer. The PUT answers 204, so the sale is
	 * re-read: the cart's only source of truth is the server response. On a
	 * refusal the previous customer stays exactly as it was, and the server's
	 * `problem.detail` is shown verbatim.
	 */
	async function chooseCustomer(customerId: string | null) {
		if (busy) return;
		busy = true;
		try {
			await api.setSaleCustomer(sale.id, customerId);
			const [nextSale, nextCustomer] = await Promise.all([
				api.getSale(sale.id),
				customerId ? api.getCustomer(customerId) : Promise.resolve(null)
			]);
			apply(nextSale);
			selectedCustomer = nextCustomer;
			dueDateInput = nextSale.due_date ?? '';
			onAccountInput = '';
		} catch (e) {
			error = e instanceof ApiError ? e.message : t('pos.customerSetFailed');
		} finally {
			busy = false;
		}
	}

	async function commitDueDate(nextDueDate: string | null) {
		const previousDueDate = sale.due_date ?? null;
		if (nextDueDate === previousDueDate) return;
		dueDateInput = nextDueDate ?? '';
		updatingDueDate = true;
		error = null;
		try {
			await api.setSaleDueDate(sale.id, nextDueDate);
			sale = { ...sale, due_date: nextDueDate };
		} catch (e) {
			dueDateInput = previousDueDate ?? '';
			error = e instanceof ApiError ? (e.problem?.detail ?? e.message) : t('pos.dueDateUpdateFailed');
		} finally {
			updatingDueDate = false;
		}
	}

	function onDueDateChange(event: Event) {
		const target = event.currentTarget as HTMLInputElement;
		const nextValue = target.value.trim();
		if (nextValue !== '' && !/^\d{4}-\d{2}-\d{2}$/.test(nextValue)) return;
		void commitDueDate(nextValue === '' ? null : nextValue);
	}

	function clearDueDate() {
		void commitDueDate(null);
	}
</script>

<svelte:window onkeydown={(e) => e.key === 'F2' && (e.preventDefault(), focusScan())} />

<div class="pos">
	<section class="main">
		<header class="head">
			<h1>{t('pos.title')}</h1>
			<span class="pill">{tp('common.itemCount', sale.item_count)}</span>
		</header>

		{#if completed}
			{@const completedDocNumber = formatDocNumber('sale', completed.docNumber)}
			{@const completedPayDocNumber = formatDocNumber('payment', completed.paymentDocNumber)}
			<div class="done" role="status">
				<strong>{t('pos.charged')}</strong>
				{#if completedDocNumber}
					<code class="done-doc">{completedDocNumber}</code>
				{/if}
				{#if completedPayDocNumber}
					<code class="done-doc">{completedPayDocNumber}</code>
				{/if}
				{t('pos.chargedTotal', { total: formatMoney(completed.total) })}
				{#if completed.paid && completed.method && completed.destination}
					{#if completed.onAccount}
						{t('pos.paidAmount', {
							amount: formatMoney(completed.paid),
							method: completed.method,
							destination: completed.destination
						})}
					{:else}
						{t('pos.paid', { method: completed.method, destination: completed.destination })}
					{/if}
				{/if}
				{#if completed.onAccount}
					{t('pos.onAccountLine', { amount: formatMoney(completed.onAccount) })}
				{/if}
				{#if completed.creditApplied}
					{t('pos.creditAppliedLine', { amount: formatMoney(completed.creditApplied) })}
				{/if}
				{t('pos.stockDeducted')}
				<PdfActions
					path={salePdfPath(completed.saleId)}
					filename={completedDocNumber ?? undefined}
					supportsTicket80
					defaultFormat="ticket80"
					compact
				/>
				<button type="button" onclick={() => (window.location.href = '/operations/pos')}
					>{t('pos.newSale')}</button
				>
			</div>
		{/if}

		{#if error}
			<p class="error" role="alert">{error}</p>
		{/if}

		<div class="scan">
			<input
				bind:this={scanInput}
				value={catalog.term}
				oninput={(e) => catalog.onInput(e.currentTarget.value)}
				onkeydown={onScanKey}
				type="text"
				placeholder={t('pos.scanPlaceholder')}
				aria-label={t('pos.scanLabel')}
			/>
			<span class="hint"
				><kbd>F2</kbd> {t('pos.hintFocus')} · <kbd>Enter</kbd> {t('pos.hintAdd')}</span
			>
		</div>

		{#if rows.length === 0}
			<div class="empty">
				{#if catalog.wanted === ''}
					{t('products.empty')}
				{:else if catalog.error}
					{catalog.error}
				{:else if catalog.settled === null}
					{t('pos.searching')}
				{:else}
					{t('pos.noResults', { term: catalog.wanted })}
				{/if}
			</div>
		{:else}
			<div class="grid">
				{#each rows as row (row.key)}
					{#if row.kind === 'product'}
						{@const product = row.product}
						{@const inCart = itemOf(product.id)}
						{@const out = !inStock(product, allowOutOfStockSales)}
						<button
							type="button"
							class="tile"
							class:low={product.low_stock}
							class:out
							onclick={() => add(product)}
							disabled={busy || out}
							title={out ? t('pos.outOfStock') : t('pos.addProduct', { name: product.name })}
						>
							{#if inCart}
								<span class="qty-badge">{inCart.quantity} {inCart.unit.name}</span>
							{/if}
							<span class="n">{product.name}</span>
							<span class="p">{formatMoney(product.price)}</span>
							<span class="m">
								<span class="s">{stockLabel(product)}</span>
								<span>{product.sku ?? t('common.none')}</span>
							</span>
						</button>
					{:else}
						<!-- A group is not addable itself: the operator picks the equivalent that has
						     stock, and that member adds exactly like a direct product hit. -->
						<div class="catalog-group" role="group" aria-label={row.group.name}>
							<div class="group-head">
								<span class="n">{row.group.name}</span>
								<span class="m">{tp('pos.equivalents', row.members.length)}</span>
							</div>
							<div class="members">
								{#each row.members as member (member.id)}
									{@const inCart = itemOf(member.id)}
									{@const out = !inStock(member, allowOutOfStockSales)}
									<button
										type="button"
										class="member"
										class:low={member.low_stock}
										class:out
										class:matched={member.id === row.matchedProductId}
										onclick={() => add(member)}
										disabled={busy || out}
										title={out ? t('pos.outOfStock') : t('pos.addProduct', { name: member.name })}
									>
										{#if inCart}
											<span class="qty-badge">{inCart.quantity} {inCart.unit.name}</span>
										{/if}
										{#if member.id === row.matchedProductId}
											<span class="tag">{t('pos.matched')}</span>
										{/if}
										<span class="n">{member.name}</span>
										<span class="p">{formatMoney(member.price)}</span>
										<span class="m">
											<span class="s">{stockLabel(member)}</span>
											<span>{member.sku ?? t('common.none')}</span>
										</span>
									</button>
								{/each}
							</div>
						</div>
					{/if}
				{/each}
			</div>
		{/if}
	</section>

	<!-- The cart lives on the server; this panel only displays its response. -->
	<aside class="cart" aria-label={t('pos.cart')}>
		<div class="cart-head">
			<span class="t">{t('pos.cart')}</span>
			<span class="n">{tp('common.itemCount', sale.item_count)}</span>
		</div>

		{#if sale.items.length === 0}
			<div class="empty-cart">
				{t('pos.emptyCart')}
			</div>
		{:else}
			<div class="lines">
				{#each sale.items as item (item.product_id)}
					<div class="line">
						<div>
							<div class="n">{item.product_name}</div>
							<div class="u">{formatMoney(item.unit_price)} ×</div>
						</div>
						<div class="qty">
							<button
								type="button"
								aria-label={t('pos.removeOne')}
								disabled={busy}
								onclick={() => changeQuantity(item, -1)}>−</button
							>
							<!-- `step` is presentation only (1 for a whole unit): the
							     commit below is the validation, via `normalizeQuantity`. -->
							<input
								class="qty-input"
								type="text"
								inputmode="decimal"
								step={quantityMayBeFractional(item.unit) ? 'any' : '1'}
								value={item.quantity}
								disabled={busy}
								aria-label={t('pos.quantityLabel', { name: item.product_name })}
								onchange={(e) => commitQuantity(item, e.currentTarget.value, e.currentTarget)}
							/>
							<span class="qty-unit">{item.unit.name}</span>
							<button
								type="button"
								aria-label={t('pos.addOne')}
								disabled={busy}
								onclick={() => changeQuantity(item, 1)}>+</button
							>
						</div>
						<div class="sub">{formatMoney(item.subtotal)}</div>
						<button
							type="button"
							class="rm"
							aria-label={t('pos.removeProduct', { name: item.product_name })}
							disabled={busy}
							onclick={() => remove(item.product_id)}>×</button
						>
					</div>
				{/each}
			</div>
		{/if}

		<div class="totals">
			<div class="customer">
				<PartyPicker
					party="customer"
					id="customer-trigger"
					label={t('common.customer')}
					selected={customerChoice}
					disabled={busy}
					onPick={chooseCustomer}
				/>
			</div>

			<div class="trow big"
				><span>{t('common.total')}</span><span>{formatMoney(sale.total)}</span></div
			>

			{#if sale.customer_id && selectedCustomer}
				<div class="acct-box">
					<div class="acct-head">
						<label class="pm-label" for="on-account">{t('pos.onAccount')}</label>
						<div class="acct-quick">
							{#if availableCreditCents > 0n && totalCents > 0n}
								<button
									type="button"
									class="acct-chip"
									disabled={busy}
									onclick={() =>
										(onAccountInput = formatCents(minCents(totalCents, availableCreditCents)))}
								>
									{t('pos.useCredit')}
								</button>
							{/if}
							{#if totalCents > 0n}
								<button
									type="button"
									class="acct-chip"
									disabled={busy}
									onclick={() => (onAccountInput = sale.total)}
								>
									{t('pos.full')}
								</button>
							{/if}
							{#if onAccountTrimmed !== ''}
								<button
									type="button"
									class="acct-chip"
									disabled={busy}
									onclick={() => (onAccountInput = '')}
								>
									{t('common.clear')}
								</button>
							{/if}
						</div>
					</div>
					<input
						id="on-account"
						class="acct-input"
						type="text"
						inputmode="decimal"
						placeholder="0.00"
						bind:value={onAccountInput}
						disabled={busy || sale.item_count === 0}
					/>
					{#if onAccountError}
						<p class="acct-warn" role="alert">{onAccountError}</p>
					{/if}

					<div class="acct-meta">
						{#if activeOnAccountCents > 0n}
							<div class="trow acct-charge">
								<span>{t('pos.toChargeNow')}</span>
								<span>{toChargeDisplay}</span>
							</div>
						{/if}
						{#if availableCreditCents > 0n}
							<div class="trow acct-credit">
								<span>
									{t(activeOnAccountCents > 0n ? 'pos.applyCredit' : 'pos.availableCredit')}
								</span>
								<span>
									{activeOnAccountCents > 0n
										? `−${formatMoney(creditAppliedPreviewCents)}`
										: formatMoney(selectedCustomer.available_credit)}
								</span>
							</div>
							{#if activeOnAccountCents > 0n}
								<p class="pm-hint">
									{#if debtAddedPreviewCents > 0n}
										{t('pos.addsDebt', { amount: formatMoney(debtAddedPreviewCents) })}
									{:else}
										{t('pos.coveredByCredit')}
									{/if}
								</p>
							{/if}
						{/if}
						{#if limitPreview}
							<div class="trow" class:acct-warn={!limitPreview.unlimited && limitPreview.exceedsByCents > 0n}>
								<span>{t('pos.remainingLimit')}</span>
								<span>
									{#if limitPreview.unlimited}
										{t('common.unlimited')}
									{:else if limitPreview.cashOnly && activeOnAccountCents === 0n}
										{t('common.cashOnly', { amount: formatMoney('0.00') })}
									{:else if limitPreview.exceedsByCents > 0n}
										{t('pos.exceedsBy', {
											amount: formatMoney('0.00'),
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
			{/if}

			<div class="due-date-box">
				<div class="acct-head">
					<label class="pm-label" for="sale-due-date">{t('common.dueDate')}</label>
					{#if dueDateInput !== ''}
						<button
							type="button"
							class="acct-chip"
							disabled={busy || updatingDueDate}
							onclick={clearDueDate}
						>
							{t('common.clear')}
						</button>
					{/if}
				</div>
				<input
					id="sale-due-date"
					class="acct-input"
					type="date"
					value={dueDateInput}
					disabled={busy || updatingDueDate}
					onchange={onDueDateChange}
				/>
			</div>

			<div class="pay-method">
				<label class="pm-label" for="payment-method">{t('pos.paymentMethod')}</label>
				{#if !needsPaymentMethod}
					<p class="pm-hint">
						{t(totalCents === 0n ? 'pos.noAmount' : 'pos.coveredByAccount')}
					</p>
				{:else if data.methods.length === 0}
					<p class="pm-empty">
						{t('pos.noMethods')} <a href="/settings/payments">{t('pos.noMethodsLink')}</a>
						{t('pos.noMethodsAfter')}
					</p>
				{:else}
					<Select.Root type="single" bind:value={paymentMethodId}>
						<Select.Trigger id="payment-method" class="w-full" disabled={busy}>
							{selectedMethod?.name ?? t('pos.chooseMethod')}
						</Select.Trigger>
						<Select.Content>
							{#each data.methods as method (method.id)}
								<Select.Item value={method.id} label={method.name}>
									{method.name}
									<span class="pm-wallet">→ {method.wallet_name}</span>
								</Select.Item>
							{/each}
						</Select.Content>
					</Select.Root>
					{#if selectedMethod}
						<p class="pm-hint">
							{activeOnAccountCents > 0n
								? t('pos.paysAmountInto', {
										amount: toChargeDisplay,
										wallet: selectedMethod.wallet_name
									})
								: t('pos.paysInto', { wallet: selectedMethod.wallet_name })}
						</p>
						<div class="mt-2">
							<button
								type="button"
								class="acct-chip"
								disabled={busy}
								aria-expanded={showPaymentDetails}
								onclick={() => (showPaymentDetails = !showPaymentDetails)}
							>
								{showPaymentDetails
									? t('pos.hidePaymentDetails')
									: t('pos.paymentDetailsToggle')}
							</button>
							{#if showPaymentDetails}
								<div class="mt-2 grid gap-2">
									<div>
										<label class="pm-label" for="payment-reference">
											{t('pos.paymentReference')}
										</label>
										<input
											id="payment-reference"
											class="acct-input"
											type="text"
											maxlength={PAYMENT_REFERENCE_MAX_LENGTH}
											placeholder={t('pos.paymentReferencePlaceholder')}
											bind:value={paymentReference}
											disabled={busy}
										/>
									</div>
									<div>
										<label class="pm-label" for="payment-note">
											{t('pos.paymentNote')}
										</label>
										<input
											id="payment-note"
											class="acct-input"
											type="text"
											maxlength={PAYMENT_TENDER_NOTE_MAX_LENGTH}
											placeholder={t('pos.paymentNotePlaceholder')}
											bind:value={paymentNote}
											disabled={busy}
										/>
									</div>
								</div>
							{/if}
						</div>
					{/if}
				{/if}
			</div>

			<p class="note">{t('pos.serverCalculates')}</p>
			<div class="pay">
				<button type="button" onclick={cancel} disabled={busy || sale.item_count === 0}>
					{t('common.cancel')}
				</button>
				<button
					type="button"
					class="primary"
					onclick={complete}
					disabled={!canComplete}
					title={needsPaymentMethod && !selectedMethod
						? t('pos.chooseMethodFirst')
						: undefined}
				>
					{busy ? t('pos.processing') : t('pos.charge')}
				</button>
			</div>
		</div>
	</aside>
</div>

<style>
	.pos {
		display: grid;
		grid-template-columns: 1fr 360px;
		min-height: 100vh;
	}

	/* --- Grid --- */
	.main {
		padding: 1.15rem 1.5rem 1.5rem;
		min-width: 0;
	}

	.head {
		display: flex;
		align-items: center;
		gap: 0.75rem;
		margin-bottom: 1rem;
	}

	.head h1 {
		margin: 0;
		font-size: 1.2rem;
	}

	.pill {
		font-size: 0.72rem;
		padding: 0.15rem 0.55rem;
		border-radius: 999px;
		border: 1px solid var(--color-border);
		color: var(--color-muted-foreground);
	}

	.scan {
		display: flex;
		gap: 0.6rem;
		align-items: center;
		margin-bottom: 1rem;
	}

	.scan input {
		flex: 1;
		font-size: 1.02rem;
		padding: 0.65rem 0.8rem;
		border-color: color-mix(in srgb, var(--color-primary) 55%, var(--color-border));
	}

	.hint {
		font-size: 0.78rem;
		color: var(--color-muted-foreground);
		white-space: nowrap;
	}

	kbd {
		font-family: ui-monospace, monospace;
		font-size: 0.7rem;
		padding: 0.05rem 0.3rem;
		border-radius: 4px;
		border: 1px solid var(--color-border);
		color: var(--color-muted-foreground);
	}

	.grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(168px, 1fr));
		gap: 0.6rem;
	}

	.tile,
	.member {
		position: relative;
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
		text-align: left;
		padding: 0.7rem 0.75rem;
		background: var(--color-card);
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		color: var(--color-foreground);
		font: inherit;
	}

	.tile:hover:not(:disabled),
	.member:hover:not(:disabled) {
		border-color: color-mix(in srgb, var(--color-primary) 45%, var(--color-border));
	}

	.tile:disabled,
	.member:disabled {
		opacity: 0.45;
		cursor: not-allowed;
	}

	.tile.low .s,
	.member.low .s {
		color: var(--color-warn);
	}

	.tile .n,
	.member .n {
		font-size: 0.93rem;
		font-weight: 500;
		line-height: 1.3;
	}

	.tile .p,
	.member .p {
		font-size: 0.95rem;
		font-weight: 600;
		font-variant-numeric: tabular-nums;
	}

	.tile .m,
	.member .m {
		display: flex;
		justify-content: space-between;
		gap: 0.5rem;
		font-size: 0.77rem;
		color: var(--color-muted-foreground);
		font-variant-numeric: tabular-nums;
	}

	/* A group hit: the matched item beside every equivalent it resolves to.
	   `catalog-group`, not `group`: Tailwind's global `group` utility class is
	   also on this page, so a bare `.group` selector is ambiguous. */
	.catalog-group {
		grid-column: 1 / -1;
		padding: 0.65rem 0.75rem 0.75rem;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		background: color-mix(in srgb, var(--color-muted) 35%, transparent);
	}

	.group-head {
		display: flex;
		align-items: baseline;
		justify-content: space-between;
		gap: 0.75rem;
		margin-bottom: 0.5rem;
	}

	.group-head .n {
		font-size: 0.93rem;
		font-weight: 600;
	}

	.group-head .m {
		font-size: 0.77rem;
		color: var(--color-muted-foreground);
	}

	.members {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(168px, 1fr));
		gap: 0.5rem;
	}

	.member.matched {
		border-color: color-mix(in srgb, var(--color-primary) 55%, var(--color-border));
		box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--color-primary) 30%, transparent);
	}

	.tag {
		align-self: flex-start;
		font-size: 0.65rem;
		font-weight: 600;
		text-transform: uppercase;
		letter-spacing: 0.03em;
		padding: 0.05rem 0.35rem;
		border-radius: 999px;
		background: color-mix(in srgb, var(--color-primary) 12%, transparent);
		color: var(--color-primary);
	}

	.qty-badge {
		position: absolute;
		top: 0.4rem;
		right: 0.4rem;
		min-width: 1.35rem;
		padding: 0 0.3rem;
		border-radius: 999px;
		background: var(--color-primary);
		color: var(--color-primary-foreground);
		font-size: 0.72rem;
		font-weight: 700;
		text-align: center;
		font-variant-numeric: tabular-nums;
	}

	/* --- Cart --- */
	.cart {
		background: var(--color-card);
		border-left: 1px solid var(--color-border);
		display: flex;
		flex-direction: column;
	}

	.cart-head {
		display: flex;
		justify-content: space-between;
		align-items: baseline;
		padding: 1.1rem 1.25rem 0.9rem;
		border-bottom: 1px solid var(--color-border);
	}

	.cart-head .t {
		font-weight: 600;
	}

	.cart-head .n {
		font-size: 0.8rem;
		color: var(--color-muted-foreground);
	}

	.lines {
		flex: 1;
		overflow-y: auto;
		padding: 0.25rem 1.25rem;
	}

	.line {
		display: grid;
		grid-template-columns: 1fr auto auto auto;
		gap: 0.6rem;
		align-items: center;
		padding: 0.6rem 0;
		border-bottom: 1px solid var(--color-border);
	}

	.line:last-child {
		border-bottom: none;
	}

	.line .n {
		font-size: 0.9rem;
		line-height: 1.3;
	}

	.line .u {
		font-size: 0.75rem;
		color: var(--color-muted-foreground);
		font-variant-numeric: tabular-nums;
	}

	.qty {
		display: flex;
		align-items: center;
		gap: 0.15rem;
	}

	.qty button {
		width: 24px;
		height: 24px;
		padding: 0;
		line-height: 1;
		border-radius: 6px;
		font-size: 0.9rem;
	}

	.qty .qty-input {
		width: 3.25rem;
		text-align: center;
		font-size: 0.87rem;
		font-variant-numeric: tabular-nums;
		padding: 0.1rem 0.15rem;
	}

	.qty .qty-unit {
		font-size: 0.75rem;
		color: var(--color-muted-foreground);
		min-width: 1.25rem;
	}

	.sub {
		min-width: 4.5rem;
		text-align: right;
		font-size: 0.9rem;
		font-variant-numeric: tabular-nums;
	}

	.rm {
		padding: 0 0.35rem;
		border: none;
		background: transparent;
		color: var(--color-muted-foreground);
		font-size: 1rem;
	}

	.rm:hover {
		color: var(--color-destructive);
	}

	.empty-cart,
	.empty {
		padding: 2.5rem 1.25rem;
		text-align: center;
		color: var(--color-muted-foreground);
		font-size: 0.9rem;
	}

	.totals {
		padding: 1rem 1.25rem;
		border-top: 1px solid var(--color-border);
		background: color-mix(in srgb, var(--color-primary) 3%, var(--color-card));
	}

	.trow {
		display: flex;
		justify-content: space-between;
		font-variant-numeric: tabular-nums;
	}

	/* --- Customer --- */

	.customer {
		display: grid;
		gap: 0.35rem;
		margin-bottom: 0.6rem;
	}

	.trow.big {
		font-size: 1.3rem;
		font-weight: 700;
		margin-bottom: 0.5rem;
	}

	.acct-box {
		display: grid;
		gap: 0.4rem;
		padding: 0.6rem 0.7rem;
		margin-bottom: 0.75rem;
		background: var(--color-card);
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
	}

	.due-date-box {
		display: grid;
		gap: 0.35rem;
		margin-bottom: 0.75rem;
	}

	.acct-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem;
	}

	.acct-quick {
		display: flex;
		gap: 0.25rem;
	}

	.acct-chip {
		padding: 0.15rem 0.45rem;
		font-size: 0.72rem;
		line-height: 1.3;
	}

	.acct-input {
		width: 100%;
		padding: 0.4rem 0.55rem;
		font-size: 0.9rem;
		font-variant-numeric: tabular-nums;
	}

	.acct-meta {
		display: grid;
		gap: 0.25rem;
		font-size: 0.8rem;
		color: var(--color-muted-foreground);
	}

	.acct-charge {
		font-weight: 600;
		color: var(--color-foreground);
	}

	.acct-credit {
		color: var(--color-primary);
		font-weight: 500;
	}

	.acct-warn {
		margin: 0;
		font-size: 0.78rem;
		color: var(--color-destructive);
	}

	.pay-method {
		display: grid;
		gap: 0.35rem;
		margin-bottom: 0.85rem;
	}

	.pm-label {
		font-size: 0.78rem;
		font-weight: 500;
		color: var(--color-muted-foreground);
	}

	.pm-empty {
		margin: 0;
		font-size: 0.78rem;
		line-height: 1.4;
		color: var(--color-destructive);
	}

	.pm-empty a {
		color: var(--color-primary);
		text-decoration: underline;
	}

	.pm-hint {
		margin: 0;
		font-size: 0.75rem;
		color: var(--color-muted-foreground);
	}

	.pm-wallet {
		font-size: 0.8rem;
		color: var(--color-muted-foreground);
	}

	.note {
		font-size: 0.75rem;
		color: var(--color-muted-foreground);
		margin: 0 0 0.85rem;
	}

	.pay {
		display: flex;
		gap: 0.5rem;
	}

	.pay button {
		flex: 1;
		padding: 0.7rem;
		font-weight: 600;
	}

	.pay .primary {
		background: var(--color-primary);
		border-color: var(--color-primary);
		color: var(--color-primary-foreground);
	}

	.done {
		border: 1px solid color-mix(in srgb, var(--color-primary) 50%, var(--color-border));
		background: color-mix(in srgb, var(--color-primary) 10%, transparent);
		padding: 0.7rem 0.85rem;
		border-radius: var(--radius);
		margin-bottom: 1rem;
		font-size: 0.9rem;
		display: flex;
		align-items: center;
		gap: 0.6rem;
		flex-wrap: wrap;
	}

	.done button {
		font-size: 0.85rem;
		padding: 0.3rem 0.7rem;
	}

	.done-doc {
		font-family: ui-monospace, monospace;
		font-size: 0.8rem;
		font-weight: 600;
		font-variant-numeric: tabular-nums;
		padding: 0.1rem 0.45rem;
		border-radius: 999px;
		border: 1px solid color-mix(in srgb, var(--color-primary) 40%, var(--color-border));
		background: var(--color-card);
	}

	@media (max-width: 980px) {
		.pos {
			grid-template-columns: 1fr;
		}

		.cart {
			border-left: none;
			border-top: 1px solid var(--color-border);
		}
	}
</style>
