<script lang="ts">
	import { api, ApiError, type Movement, type Product, type ProductKind } from '$lib/api/client';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Select from '$lib/components/ui/select';
	import {
		Sheet,
		SheetContent,
		SheetDescription,
		SheetHeader,
		SheetTitle
	} from '$lib/components/ui/sheet';
	import {
		formatCents,
		formatPercent,
		markupFromPrice,
		normalizeDecimalInput,
		parseCents,
		parsePercent,
		priceFromMarkup,
		scalePrice
	} from '$lib/money';
	import { MOVEMENT_REASON_LABEL, PRODUCT_KIND_LABEL, activeLabelKey, labelKey } from '$lib/i18n/enums.ts';
	import { formatDateTime, formatMoney, t } from '$lib/i18n/index.svelte.ts';

	let {
		open,
		creating,
		product,
		movements,
		onClose,
		onSaved,
		onCreated
	}: {
		/** Driven by `?id=` in the URL: true whenever a product is selected. */
		open: boolean;
		/** Driven by `?new` in the URL: the drawer opens empty, saving a POST. */
		creating: boolean;
		product: Product | null;
		movements: Movement[];
		/** Close the drawer: the page navigates the `?id`/`?new` params away. */
		onClose: () => void;
		/** A mutation landed: the page invalidates its load data. */
		onSaved: () => Promise<void>;
		/** Create landed: the page replaces `?new` with `?id=<uuid>`. */
		onCreated: (id: string) => void;
	} = $props();

	/** A wire value becomes a label key, so the catalog owns every visible word. */
	function kindLabel(kind: ProductKind): string {
		const key = labelKey(PRODUCT_KIND_LABEL, kind);
		return key ? t(key) : kind;
	}

	/** The movement reasons the stock history shows; the movements screen shares them. */
	function reasonLabel(reason: Movement['reason']): string {
		const key = labelKey(MOVEMENT_REASON_LABEL, reason);
		return key ? t(key) : reason;
	}

	/** `null` stock on a service means "not applicable", not zero. */
	function stockOf(product: Product): string {
		if (product.kind === 'service') return t('common.none');
		return product.stock ?? '0';
	}

	/** The server applies the sign rule; the client only colors it. */
	function isOut(movement: Movement): boolean {
		return movement.signed_quantity.trim().startsWith('-');
	}

	// --- Form state ---------------------------------------------------------
	//
	// Edit mode is transient component state, not URL state: it is not
	// shareable, and Back closes the whole drawer (the URL pops the `id`).
	// Create mode IS URL state (`?new`) for the same reason as `?id`: Back
	// closes it and the page link stays clean.

	type Form = {
		kind: ProductKind;
		name: string;
		sku: string;
		description: string;
		cost: string;
		price: string;
		markup: string;
		min_stock: string;
	};

	let editing = $state(false);
	let saving = $state(false);
	let activating = $state(false);
	let deactivating = $state(false);
	let confirmDeactivate = $state(false);
	let formError = $state<string | null>(null);
	let form = $state<Form>(emptyForm());

	/** Which pricing fields the operator touched, so an untouched save changes
	 * nothing: renaming a product must never move its price. */
	let costTouched = $state(false);
	/** The side of the sale price named last, when one was named at all. */
	let priceSide = $state<'price' | 'markup' | null>(null);

	/** A new target starts with nothing touched. */
	function clearPricingTouches() {
		costTouched = false;
		priceSide = null;
	}

	function emptyForm(): Form {
		return {
			kind: 'product',
			name: '',
			sku: '',
			description: '',
			cost: '',
			price: '',
			markup: '',
			min_stock: ''
		};
	}

	/** Seed the form from the product; blank strings for what is `null`. */
	function seededForm(product: Product): Form {
		return {
			kind: product.kind,
			name: product.name,
			sku: product.sku ?? '',
			description: product.description ?? '',
			cost: product.cost ?? '',
			price: product.price ?? '',
			markup: product.markup_percent ?? '',
			min_stock: product.min_stock ?? ''
		};
	}

	// Reset the transient state whenever the drawer closes or switches target:
	// a stale "editing" or a half-confirmed deactivation must not survive a
	// reopen on another product.
	$effect(() => {
		open && product?.id;
		editing = false;
		confirmDeactivate = false;
		formError = null;
		form = product && !creating ? seededForm(product) : emptyForm();
		clearPricingTouches();
	});

	function startEdit() {
		if (!product) return;
		form = seededForm(product);
		formError = null;
		clearPricingTouches();
		editing = true;
	}

	function cancelEdit() {
		if (!product) return;
		form = seededForm(product);
		formError = null;
		clearPricingTouches();
		editing = false;
	}

	/** The server is the only validator; its `problem.detail` is the message. */
	function failure(error: unknown): string {
		if (error instanceof ApiError) {
			return error.problem?.detail ?? t('common.serverRejected', { status: error.status });
		}
		return t('common.serverUnreachable');
	}

	/** Reject a decimal input in place, stating the rule it broke (S8). */
	function rejectDecimal(decimals: number): null {
		formError = t('validation.decimal', { decimals });
		return null;
	}

	/**
	 * The pricing fields the request names: only the ones the operator touched.
	 *
	 * Nothing touched means nothing sent, so renaming a product cannot move its
	 * price. Cost and one side of the sale price travel together; the pair is 422
	 * when both sides are sent, and each one determines the other. Each value is
	 * canonicalized before it leaves the browser (S8), and `null` means one of
	 * them broke the input rule, so nothing is sent.
	 */
	function pricing(): { cost?: string; price?: string; markup_percent?: string } | null {
		const payload: { cost?: string; price?: string; markup_percent?: string } = {};
		if (costTouched && form.cost) {
			const cost = normalizeDecimalInput(form.cost, 2);
			if (cost === null) return rejectDecimal(2);
			payload.cost = cost;
		}
		if (priceSide === 'price' && form.price) {
			const price = normalizeDecimalInput(form.price, 2);
			if (price === null) return rejectDecimal(2);
			payload.price = price;
		} else if (priceSide === 'markup' && form.markup) {
			const markup = normalizeDecimalInput(form.markup, 2);
			if (markup === null) return rejectDecimal(2);
			payload.markup_percent = markup;
		}
		return payload;
	}

	/**
	 * The minimum stock the request names, canonicalized to a dot decimal. A
	 * service tracks none and an empty input leaves the row unchanged; `null`
	 * means the operator typed something that is not a three-decimal quantity.
	 */
	function minStock(kind: ProductKind): string | undefined | null {
		if (kind === 'service' || !form.min_stock) return undefined;
		return normalizeDecimalInput(form.min_stock, 3) ?? rejectDecimal(3);
	}

	/**
	 * Every edit keeps the other two fields in view (S8): type a cost or a markup
	 * and watch the sale price; type a price and watch the markup. Integer cents
	 * and hundredths of a percent, with the same rounding the server applies, so
	 * the preview is the same calculation and not a cousin of it.
	 */
	function editCost(raw: string) {
		costTouched = true;
		form.cost = raw;
		const cost = parseCents(raw);
		if (cost === null || cost <= 0n) return;
		if (priceSide === 'markup') {
			const markup = parsePercent(form.markup);
			if (markup !== null) form.price = formatCents(priceFromMarkup(cost, markup));
			return;
		}
		if (priceSide === 'price') {
			const price = parseCents(form.price);
			if (price !== null) form.markup = formatPercent(markupFromPrice(cost, price));
			return;
		}
		// The request will name the cost alone, so the server keeps the ratio the
		// product already had. The preview must use that same ratio, not the
		// two-decimal percent on screen, or the preview and the saved row disagree.
		const baseCost = parseCents(product?.cost ?? '');
		const basePrice = parseCents(product?.price ?? '');
		if (baseCost !== null && baseCost > 0n && basePrice !== null) {
			form.price = formatCents(scalePrice(cost, baseCost, basePrice));
			return;
		}
		// A row that predates `cost`: the price must not move, and the markup is
		// shown the way the server will derive it from that price.
		const price = parseCents(form.price);
		if (price !== null) form.markup = formatPercent(markupFromPrice(cost, price));
	}

	function editPrice(raw: string) {
		priceSide = 'price';
		form.price = raw;
		const cost = parseCents(form.cost);
		const price = parseCents(raw);
		if (cost === null || cost <= 0n || price === null) return;
		form.markup = formatPercent(markupFromPrice(cost, price));
	}

	function editMarkup(raw: string) {
		priceSide = 'markup';
		form.markup = raw;
		const cost = parseCents(form.cost);
		const markup = parsePercent(raw);
		if (cost === null || cost <= 0n || markup === null) return;
		form.price = formatCents(priceFromMarkup(cost, markup));
	}

	async function saveEdit() {
		if (!product) return;
		formError = null;
		const prices = pricing();
		if (prices === null) return;
		const minStockValue = minStock(product.kind);
		if (minStockValue === null) return;
		saving = true;
		try {
			await api.updateProduct(product.id, {
				name: form.name,
				sku: form.sku || undefined,
				description: form.description,
				// The API cannot clear a price, a cost or a min stock (COALESCE on
				// PATCH): an empty input leaves them unchanged instead of pretending
				// to clear.
				...prices,
				min_stock: minStockValue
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
		const prices = pricing();
		if (prices === null) return;
		const minStockValue = minStock(form.kind);
		if (minStockValue === null) return;
		saving = true;
		try {
			const { id } = await api.createProduct({
				kind: form.kind,
				name: form.name,
				sku: form.sku || undefined,
				description: form.description || undefined,
				...prices,
				min_stock: minStockValue
			});
			onCreated(id);
		} catch (error) {
			formError = failure(error);
		} finally {
			saving = false;
		}
	}

	async function activate() {
		if (!product) return;
		activating = true;
		formError = null;
		try {
			await api.updateProduct(product.id, { is_active: true });
			// Keep the drawer open: even with inactive rows included, this row stays
			// in the list, so the operator can see Active and Deactivate immediately.
			await onSaved();
		} catch (error) {
			formError = failure(error);
		} finally {
			activating = false;
		}
	}

	async function deactivate() {
		if (!product) return;
		deactivating = true;
		formError = null;
		try {
			// Idempotent: pressing twice is a duplicate no-op, and the drawer
			// closes after the first success anyway.
			await api.deactivateProduct(product.id);
			await onSaved();
			onClose();
		} catch (error) {
			formError = failure(error);
		} finally {
			deactivating = false;
			confirmDeactivate = false;
		}
	}

	/** A service tracks no stock, so the server rejects a min stock for it. */
	let tracksStock = $derived(creating ? form.kind !== 'service' : product?.kind !== 'service');

	/** S6: warn when the manual cost differs from the last purchase unit cost;
	 * the cost is never taken from a purchase automatically. */
	let costDiffersFromPurchase = $derived(
		product?.cost != null &&
			product.last_purchase_unit_cost != null &&
			Number(product.cost) !== Number(product.last_purchase_unit_cost)
	);

	/** The one thing the fields cannot show: a markup with nothing to price from. */
	let pricingWarning = $derived(
		form.markup.trim() !== '' && !(Number(form.cost) > 0) ? t('products.costRequired') : null
	);
</script>

<Sheet open={open} onOpenChange={(o) => !o && onClose()}>
	<SheetContent side="right" class="overflow-y-auto sm:max-w-xl lg:max-w-2xl">
		{#if creating || (product && editing)}
			<SheetHeader class="border-b border-border">
				<SheetTitle>{creating ? t('products.new') : t('products.edit')}</SheetTitle>
				<SheetDescription>
					{creating ? t('common.serverValidates') : product?.name}
				</SheetDescription>
			</SheetHeader>

			<form
				class="grid gap-4 px-4 pb-6"
				onsubmit={(e) => {
					e.preventDefault();
					creating ? saveCreate() : saveEdit();
				}}
			>
				<section class="grid gap-3 rounded-lg border border-border bg-muted/20 p-3.5">
					<h3 class="text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
						{t('common.identification')}
					</h3>

					{#if creating}
						<div class="grid gap-2">
							<Label for="kind">{t('common.type')}</Label>
							<Select.Root type="single" bind:value={form.kind}>
								<Select.Trigger id="kind" class="w-full">
									{kindLabel(form.kind)}
								</Select.Trigger>
								<Select.Content>
									<Select.Item value="product" label={t('enums.productKind.product')} />
									<Select.Item value="service" label={t('enums.productKind.service')} />
								</Select.Content>
							</Select.Root>
						</div>
					{/if}

					<div class="grid gap-2">
						<Label for="name">{t('common.name')}</Label>
						<Input id="name" bind:value={form.name} required maxlength={120} />
					</div>

					<div class="grid gap-2">
						<Label for="sku">{t('products.sku')}</Label>
						<!-- Empty keeps the current SKU on edit (the API cannot clear it) and
						     omits it on create. The server trims and enforces uniqueness. -->
						<Input
							id="sku"
							bind:value={form.sku}
							maxlength={40}
							placeholder={t('common.optional')}
						/>
					</div>
				</section>

				<section class="grid gap-3 rounded-lg border border-border bg-muted/20 p-3.5">
					<h3 class="text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
						{t('common.pricing')}
					</h3>

					<div class="grid grid-cols-3 gap-3">
						<div class="grid gap-2">
							<Label for="cost">{t('products.cost')}</Label>
							<Input
								id="cost"
								bind:value={form.cost}
								oninput={(e) => editCost(e.currentTarget.value)}
								inputmode="decimal"
								placeholder={creating ? t('common.optional') : t('common.unchangedWhenEmpty')}
							/>
						</div>
						<div class="grid gap-2">
							<Label for="price">{t('products.salePrice')}</Label>
							<Input
								id="price"
								bind:value={form.price}
								oninput={(e) => editPrice(e.currentTarget.value)}
								inputmode="decimal"
								placeholder={creating ? t('common.optional') : t('common.unchangedWhenEmpty')}
							/>
						</div>
						<div class="grid gap-2">
							<Label for="markup">{t('products.markupPercent')}</Label>
							<Input
								id="markup"
								bind:value={form.markup}
								oninput={(e) => editMarkup(e.currentTarget.value)}
								inputmode="decimal"
								placeholder={creating ? t('common.optional') : t('common.unchangedWhenEmpty')}
							/>
						</div>
					</div>

					<p class="text-xs text-muted-foreground">
						{t('products.pricingHint')}
					</p>

					{#if pricingWarning}
						<p class="text-xs text-destructive" role="alert">{pricingWarning}</p>
					{/if}
				</section>

				<section class="grid gap-3 rounded-lg border border-border bg-muted/20 p-3.5">
					<h3 class="text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
						{t('common.stock')}
					</h3>

					{#if tracksStock}
						<div class="grid gap-2">
							<Label for="min_stock">{t('products.minStock')}</Label>
							<Input
								id="min_stock"
								bind:value={form.min_stock}
								inputmode="decimal"
								placeholder={creating
									? t('products.optionalMinStock')
									: t('common.unchangedWhenEmpty')}
							/>
						</div>
					{:else}
						<p class="text-xs text-muted-foreground">{t('products.servicesNoStock')}</p>
					{/if}
				</section>

				<section class="grid gap-3 rounded-lg border border-border bg-muted/20 p-3.5">
					<h3 class="text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
						{t('common.description')}
					</h3>
					<textarea
						id="description"
						aria-label={t('common.description')}
						bind:value={form.description}
						rows="3"
						class="flex min-h-20 w-full rounded-md border border-input bg-transparent px-3 py-2
							text-sm shadow-xs placeholder:text-muted-foreground focus-visible:outline-none
							focus-visible:ring-2 focus-visible:ring-ring/50"
					></textarea>
				</section>

				{#if formError}
					<p class="text-xs text-destructive" role="alert">{formError}</p>
				{/if}

				<div class="flex justify-end gap-2">
					<Button
						type="button"
						variant="outline"
						onclick={() => (creating ? onClose() : cancelEdit())}>{t('common.cancel')}</Button
					>
					<Button type="submit" disabled={saving}>
						{saving ? t('common.saving') : creating ? t('products.create') : t('common.save')}
					</Button>
				</div>
			</form>
		{:else if product}
			<SheetHeader class="gap-3 border-b border-border pb-4">
				<div class="flex items-center gap-2 pr-8">
					<SheetTitle>{product.name}</SheetTitle>
					<Badge variant={product.is_active ? 'outline' : 'secondary'}>
						{t(activeLabelKey(product.is_active))}
					</Badge>
				</div>

				<div class="rounded-lg border border-border bg-muted/30 p-3">
					<div class="mb-2.5 flex flex-wrap items-center justify-between gap-2">
						<span class="text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
							{t('products.details')}
						</span>
						<div class="flex items-center gap-1.5">
							<Button variant="outline" size="xs" onclick={startEdit}>{t('common.edit')}</Button>
							<!-- Deactivate is offered only while the product is active. The call is
							     idempotent (200 on an already-inactive row), so the button would not
							     fail — it would just promise an action that changes nothing. Same
							     guard as the suppliers drawer. -->
							{#if product.is_active}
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
									<!-- Two steps instead of a dialog: one extra click, no new component,
									     and the destructive button stays visible as the price of the action. -->
									<Button
										variant="destructive"
										size="xs"
										onclick={() => (confirmDeactivate = true)}>{t('common.deactivate')}</Button
									>
								{/if}
							{:else}
								<!-- Activation keeps the drawer open because the row remains in the
								     include-inactive list; its badge and actions update in place. -->
								<Button
									variant="outline"
									size="xs"
									disabled={activating}
									onclick={activate}
								>
									{activating ? t('common.activating') : t('common.activate')}
								</Button>
							{/if}
						</div>
					</div>

					{#if formError}
						<p class="mb-2 text-xs text-destructive" role="alert">{formError}</p>
					{/if}

					<div class="grid gap-2.5">
						<div>
							<h3 class="mb-1 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
								{t('common.identification')}
							</h3>
							<dl class="grid grid-cols-2 gap-x-4 gap-y-2 text-xs">
								<div class="min-w-0">
									<dt class="text-[11px] text-muted-foreground">{t('common.type')}</dt>
									<dd class="truncate font-medium">{kindLabel(product.kind)}</dd>
								</div>
								<div class="min-w-0">
									<dt class="text-[11px] text-muted-foreground">{t('products.sku')}</dt>
									<dd class="truncate">{product.sku ?? t('common.none')}</dd>
								</div>
							</dl>
						</div>

						<div class="border-t border-border pt-2.5">
							<h3 class="mb-1 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
								{t('common.pricing')}
							</h3>
							<dl class="grid grid-cols-2 gap-x-4 gap-y-2 text-xs sm:grid-cols-4">
								<div class="min-w-0">
									<dt class="text-[11px] text-muted-foreground">{t('products.cost')}</dt>
									<dd class="truncate tabular-nums font-medium">{formatMoney(product.cost)}</dd>
								</div>
								<div class="min-w-0">
									<dt class="text-[11px] text-muted-foreground">{t('products.salePrice')}</dt>
									<dd class="truncate tabular-nums font-medium">{formatMoney(product.price)}</dd>
								</div>
								<div class="min-w-0">
									<dt class="text-[11px] text-muted-foreground">{t('products.markup')}</dt>
									<dd class="truncate tabular-nums">
										{product.markup_percent ? `${product.markup_percent}%` : t('common.none')}
									</dd>
								</div>
								<div class="min-w-0">
									<dt class="text-[11px] text-muted-foreground">{t('products.lastPurchase')}</dt>
									<dd class="truncate tabular-nums">
										{formatMoney(product.last_purchase_unit_cost)}
										{#if costDiffersFromPurchase}
											<Badge variant="outline" class="ml-1.5 text-[10px] uppercase"
												>{t('products.differs')}</Badge
											>
										{/if}
									</dd>
								</div>
							</dl>
						</div>

						<div class="border-t border-border pt-2.5">
							<h3 class="mb-1 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
								{t('common.stock')}
							</h3>
							<dl class="grid grid-cols-2 gap-x-4 gap-y-2 text-xs sm:grid-cols-4">
								<div class="min-w-0">
									<dt class="text-[11px] text-muted-foreground">{t('products.onHand')}</dt>
									<dd class="truncate">
										<span class="tabular-nums font-medium">{stockOf(product)}</span>
										{#if product.low_stock}
											<Badge variant="outline" class="ml-1.5 text-[10px] uppercase"
												>{t('products.low')}</Badge
											>
										{/if}
									</dd>
								</div>
								<div class="min-w-0">
									<dt class="text-[11px] text-muted-foreground">{t('products.minStock')}</dt>
									<dd class="truncate tabular-nums">{product.min_stock ?? t('common.none')}</dd>
								</div>
							</dl>
						</div>

						{#if product.description}
							<div class="border-t border-border pt-2.5">
								<h3 class="mb-1 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
									{t('common.description')}
								</h3>
								<p class="whitespace-pre-wrap text-xs">{product.description}</p>
							</div>
						{/if}
					</div>

					<p class="mt-2.5 border-t border-border pt-2 text-[11px] text-muted-foreground">
						{t('products.createdUpdated', {
							created: formatDateTime(product.created_at),
							updated: formatDateTime(product.updated_at)
						})}
					</p>
				</div>
			</SheetHeader>

			<section class="grid gap-3 px-4 pb-6">
				<h2 class="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
					{t('products.movements')}
				</h2>
				{#if movements.length === 0}
					<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
						{t('products.noMovements')}
					</div>
				{:else}
					<ul class="divide-y divide-border overflow-hidden rounded-lg border border-border bg-muted/20">
						{#each movements as movement (movement.id)}
							<li class="flex items-start justify-between gap-2 px-3 py-2">
								<div class="min-w-0">
									<Badge variant="outline" class="text-[10px] uppercase">
										{reasonLabel(movement.reason)}
									</Badge>
									<p class="mt-1 truncate text-xs text-muted-foreground">
										{movement.note ?? t('common.none')}
									</p>
								</div>
								<div class="shrink-0 text-right">
									<p
										class="tabular-nums text-sm font-medium"
										class:text-destructive={isOut(movement)}
									>
										{movement.signed_quantity}
									</p>
									<p class="text-[10px] text-muted-foreground">{formatDateTime(movement.created_at)}</p>
								</div>
							</li>
						{/each}
					</ul>
					{#if movements.length >= 50}
						<!-- The movements endpoint returns up to 50 by default and reports no
						     total, so a full page may be hiding older rows. Learned from the
						     movements screen review: never imply completeness. -->
						<p class="text-xs text-muted-foreground">
							{t('products.movementsTruncated')}
						</p>
					{/if}
				{/if}
			</section>
		{:else}
			<SheetHeader>
				<SheetTitle>{t('products.notFound')}</SheetTitle>
				<SheetDescription>{t('products.notFoundDescription')}</SheetDescription>
			</SheetHeader>
		{/if}
	</SheetContent>
</Sheet>
