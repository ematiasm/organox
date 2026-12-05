<script lang="ts">
	import { untrack } from 'svelte';
	import { api, ApiError, type Customer, type Product, type Sale } from '$lib/api/client';
	import { formatCents, minCents, normalizeDecimalInput, parseCents } from '$lib/money';
	import { formatMoney, t, tp } from '$lib/i18n/index.svelte.ts';
	import { inStock, posRows, productRows, scanTarget, type PosRow } from '$lib/pos.ts';
	import * as Select from '$lib/components/ui/select';

	let { data } = $props();

	// The server calculates the sale; this state only reflects its response.
	// The browser never adds or validates totals that may differ from the charge.
	// `data.sale` is copied to local state because mutations replace it without
	// navigation. A derived value would require a page reload for each response.
	let sale = $state<Sale>(untrack(() => data.sale));
	let selectedCustomer = $state<Customer | null>(untrack(() => data.selectedCustomer));
	let onAccountInput = $state('');
	let error = $state<string | null>(null);
	let busy = $state(false);
	let search = $state('');
	let scanInput: HTMLInputElement | undefined = $state();
	let completed = $state<{
		total: string;
		paid: string | null;
		method: string | null;
		destination: string | null;
		onAccount: string | null;
		creditApplied: string | null;
	} | null>(null);
	// Nothing is preselected: a charge must name a method explicitly.
	let paymentMethodId = $state('');

	// --- Customer picker ---
	//
	// The list loads lazily so the cart, the POS's hot path, stays as it was.
	// The picker searches the active registry server-side: a deactivated
	// customer never appears, and the one the cashier already loaded is still
	// clickable, which is how a refusal gets a chance to be shown.
	let pickerOpen = $state(false);
	let customerSearch = $state('');
	let customers = $state<Customer[]>([]);
	let pickerError = $state<string | null>(null);
	let customerTimer: ReturnType<typeof setTimeout> | undefined;

	// --- Product search ---
	//
	// A search goes through the server's group-aware catalog search, so one hit
	// arrives with its group equivalents and their live stock (S24): one request,
	// never one per member. The initial, unsearched grid stays on the products the
	// loader returned, and the box keeps the customer picker's debounce pace.
	const SEARCH_LIMIT = 24;
	const SEARCH_DEBOUNCE_MS = 250;

	/** The last landed search, tagged with the term it answers. */
	let catalog = $state<{ term: string; rows: PosRow[] } | null>(null);
	let searchError = $state<string | null>(null);
	let searchTimer: ReturnType<typeof setTimeout> | undefined;
	/** A response for a term no longer on screen is dropped, never rendered. */
	let searchSeq = 0;

	let searchTerm = $derived(search.trim());
	// Only rows that answer the term actually on screen are shown: a slow answer
	// for an older keystroke must not replace the newer one.
	let rows = $derived<PosRow[]>(
		searchTerm === ''
			? productRows(data.products)
			: catalog?.term === searchTerm
				? catalog.rows
				: []
	);

	/** Search the catalog for `term` and keep the answer when it is still current. */
	async function runSearch(term: string): Promise<PosRow[] | null> {
		const wanted = term.trim();
		if (!wanted) return null;
		const seq = ++searchSeq;
		try {
			const found = await api.searchCatalog({ search: wanted, limit: SEARCH_LIMIT });
			if (seq !== searchSeq) return null;
			const next = posRows(found.items);
			catalog = { term: wanted, rows: next };
			searchError = null;
			return next;
		} catch (e) {
			if (seq !== searchSeq) return null;
			catalog = null;
			searchError = e instanceof ApiError ? e.message : t('pos.searchFailed');
			return null;
		}
	}

	/** The search box follows the keystrokes; an empty box returns to the grid. */
	function onSearchInput(value: string) {
		clearTimeout(searchTimer);
		const term = value.trim();
		if (!term) {
			// Drop an in-flight answer for a term that is no longer on screen.
			searchSeq += 1;
			catalog = null;
			searchError = null;
			return;
		}
		searchTimer = setTimeout(() => void runSearch(term), SEARCH_DEBOUNCE_MS);
	}

	/** The stock a tile shows; a service has none, and an empty shelf says so. */
	function stockLabel(item: Product): string {
		if (item.stock === null || item.stock === undefined) return t('common.none');
		return inStock(item) ? tp('common.unitCount', Number(item.stock)) : t('pos.outOfStockBadge');
	}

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

	async function changeQuantity(productId: string, current: string, delta: number) {
		// Decimals travel as strings; Number is used only for the exact increment of 1.
		const next = Math.max(0, Number(current) + delta);
		await run(() => api.setItemQuantity(sale.id, productId, String(next)));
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
					? [{ payment_method_id: selectedMethod.id, amount: formatCents(toChargeCents) }]
					: [];

			const done = await api.completeSale(sale.id, payments, onAccountParam);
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
				total: done.total,
				paid: tillPayment ? tillPayment.amount : null,
				method: tillPayment ? (selectedMethod?.name ?? null) : null,
				destination: tillPayment ? (selectedMethod?.wallet_name ?? null) : null,
				onAccount: onAccountParam ?? null,
				creditApplied: creditAppliedCents > 0n ? done.credit_applied : null
			};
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
		const term = search.trim();
		if (!term) return;

		clearTimeout(searchTimer);
		const found = catalog?.term === term ? catalog.rows : await runSearch(term);
		if (found === null) return;
		const target = scanTarget(found, term);
		if (!target) return;
		await add(target);
		search = '';
		searchSeq += 1;
		catalog = null;
		searchError = null;
	}

	function focusScan() {
		scanInput?.focus();
	}

	/** Active customers matching the picker's search box, name or document. */
	async function loadCustomers() {
		try {
			const list = await api.listCustomers({
				search: customerSearch.trim() || undefined,
				limit: 20
			});
			customers = list.items;
			pickerError = null;
		} catch (e) {
			pickerError = e instanceof ApiError ? e.message : t('pos.customersLoadFailed');
		}
	}

	function togglePicker() {
		pickerOpen = !pickerOpen;
		if (pickerOpen) void loadCustomers();
	}

	/** The list follows the search box, at the customers screen's own pace. */
	function onCustomerInput() {
		clearTimeout(customerTimer);
		customerTimer = setTimeout(() => void loadCustomers(), 250);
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
			onAccountInput = '';
			pickerOpen = false;
		} catch (e) {
			error = e instanceof ApiError ? e.message : t('pos.customerSetFailed');
		} finally {
			busy = false;
		}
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
			<div class="done" role="status">
				<strong>{t('pos.charged')}</strong> {t('pos.chargedTotal', { total: formatMoney(completed.total) })}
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
				bind:value={search}
				oninput={(e) => onSearchInput(e.currentTarget.value)}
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
				{#if !searchTerm}
					{t('products.empty')}
				{:else if searchError}
					{searchError}
				{:else if catalog?.term !== searchTerm}
					{t('pos.searching')}
				{:else}
					{t('pos.noResults', { term: searchTerm })}
				{/if}
			</div>
		{:else}
			<div class="grid">
				{#each rows as row (row.key)}
					{#if row.kind === 'product'}
						{@const product = row.product}
						{@const inCart = itemOf(product.id)}
						{@const out = !inStock(product)}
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
								<span class="qty-badge">{inCart.quantity}</span>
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
									{@const out = !inStock(member)}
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
											<span class="qty-badge">{inCart.quantity}</span>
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
								onclick={() => changeQuantity(item.product_id, item.quantity, -1)}>−</button
							>
							<span class="v">{item.quantity}</span>
							<button
								type="button"
								aria-label={t('pos.addOne')}
								disabled={busy}
								onclick={() => changeQuantity(item.product_id, item.quantity, 1)}>+</button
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
				<label class="pm-label" for="customer-trigger">{t('common.customer')}</label>
				<button
					type="button"
					id="customer-trigger"
					class="cust-trigger"
					onclick={togglePicker}
					aria-expanded={pickerOpen}
					aria-haspopup="dialog"
					disabled={busy}
				>
					{sale.customer_name ?? t('pos.noCustomer')}
				</button>

				{#if pickerOpen}
					<div class="cust-panel" role="dialog" aria-label={t('pos.chooseCustomer')}>
						<input
							type="search"
							bind:value={customerSearch}
							oninput={onCustomerInput}
							placeholder={t('customers.searchPlaceholder')}
							aria-label={t('pos.searchCustomers')}
						/>
						<button
							type="button"
							class="cust-none"
							disabled={busy}
							onclick={() => chooseCustomer(null)}
						>
							{t('pos.noCustomer')}
						</button>
						{#each customers as customer (customer.id)}
							<button
								type="button"
								class="cust-option"
								disabled={busy}
								onclick={() => chooseCustomer(customer.id)}
							>
								<span>{customer.name}</span>
								{#if customer.tax_id}<span class="doc">{customer.tax_id}</span>{/if}
							</button>
						{/each}
						{#if pickerError}
							<p class="cust-error" role="alert">{pickerError}</p>
						{:else if customers.length === 0}
							<p class="cust-empty">
								{customerSearch.trim()
									? t('customers.emptySearch', { term: customerSearch })
									: t('customers.empty')}
							</p>
						{/if}
					</div>
				{/if}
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

	.qty .v {
		min-width: 2rem;
		text-align: center;
		font-size: 0.87rem;
		font-variant-numeric: tabular-nums;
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

	/* --- Customer picker --- */

	.customer {
		display: grid;
		gap: 0.35rem;
		margin-bottom: 0.6rem;
	}

	.cust-trigger {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem;
		width: 100%;
		padding: 0.45rem 0.6rem;
		font-size: 0.87rem;
		text-align: left;
		overflow-wrap: anywhere;
	}

	.cust-trigger::after {
		content: '▾';
		font-size: 0.7rem;
		color: var(--color-muted-foreground);
	}

	.cust-panel {
		display: grid;
		gap: 0.25rem;
		max-height: 240px;
		overflow-y: auto;
		padding: 0.5rem;
		background: var(--color-card);
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
	}

	.cust-panel input {
		font-size: 0.87rem;
		padding: 0.4rem 0.55rem;
	}

	.cust-none {
		justify-content: flex-start;
		padding: 0.35rem 0.5rem;
		font-size: 0.85rem;
		font-style: italic;
		color: var(--color-muted-foreground);
	}

	.cust-option {
		display: flex;
		justify-content: space-between;
		gap: 0.5rem;
		padding: 0.35rem 0.5rem;
		font-size: 0.85rem;
		text-align: left;
	}

	.cust-option .doc {
		color: var(--color-muted-foreground);
		font-size: 0.75rem;
	}

	.cust-empty,
	.cust-error {
		margin: 0;
		padding: 0.3rem 0.2rem;
		font-size: 0.78rem;
		text-align: center;
		color: var(--color-muted-foreground);
	}

	.cust-error {
		color: var(--color-destructive);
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
