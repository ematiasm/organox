<script lang="ts">
	/**
	 * The catalog searcher the point of sale uses, as a single-product field
	 * (odd/tasks/shared-searchers.md, T3).
	 *
	 * A purchase draft adds one concrete product per line, so this field is
	 * single-select: the shared catalog search answers by term, a group hit
	 * shows its members because only a member is purchasable, and the picked
	 * product stays visible until the draft clears it.
	 *
	 * The field asks for active physical products only (odd/tasks/
	 * searcher-followups.md, T4 #220): a purchase of a service, or of a
	 * deactivated item, is something the server would refuse, so it is not
	 * offered here.
	 */
	import type { Product } from '$lib/api/client';
	import { Badge } from '$lib/components/ui/badge';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import { createCatalogSearch } from '$lib/catalog-search.svelte.ts';
	import { formatNumber, t, tp } from '$lib/i18n/index.svelte.ts';
	import { moveHighlight } from '$lib/picker.ts';
	import { posRows, type PosRow } from '$lib/pos.ts';

	let {
		selected = null,
		disabled = false,
		label = undefined,
		id = undefined,
		inputRef = $bindable<HTMLInputElement | null>(null),
		onPick
	}: {
		/** The product the draft line will carry, if one was picked. */
		selected?: Product | null;
		disabled?: boolean;
		label?: string;
		/** Put on the search box so `<Label for>` and tests can reach it. */
		id?: string;
		/** Reference to the search `<input>` so the enclosing form can return focus to it. */
		inputRef?: HTMLInputElement | null;
		/** `null` clears the pick without the draft adding anything. */
		onPick: (product: Product | null) => void | Promise<void>;
	} = $props();

	const catalog = createCatalogSearch({
		describeError: (e) => (e instanceof Error && e.message ? e.message : t('pickers.productSearchFailed')),
		kind: 'product',
		includeInactive: false
	});

	const rows = $derived<PosRow[]>(catalog.settled ? posRows(catalog.settled) : []);
	const options = $derived<Product[]>(
		rows.flatMap((row) => (row.kind === 'product' ? [row.product] : row.members))
	);
	const optionIndexById = $derived(new Map(options.map((product, index) => [product.id, index])));

	let highlighted = $state(-1);
	let listboxEl: HTMLDivElement | null = $state(null);

	const baseId = $derived(id ?? 'product-picker');
	const activeOptionId = $derived(
		highlighted >= 0 && highlighted < options.length ? `${baseId}-option-${highlighted}` : undefined
	);

	// A landed answer starts the keyboard highlight at its first option; an empty one clears it.
	$effect(() => {
		highlighted = options.length > 0 ? 0 : -1;
	});

	$effect(() => {
		if (highlighted < 0 || !listboxEl) return;
		const active = listboxEl.querySelector<HTMLElement>(`[data-option-index="${highlighted}"]`);
		active?.scrollIntoView({ block: 'nearest' });
	});

	/** The stock a hit shows; a service has none, and an empty shelf says so.
	 *
	 * It is information, never a gate: a purchase is how an empty shelf gets
	 * filled, so a product with no stock must stay selectable. */
	function stockLabel(product: Product): string {
		if (product.stock === null || product.stock === undefined) return t('common.none');
		if (Number(product.stock) <= 0) return t('pos.outOfStockBadge');
		const quantity = formatNumber(Number(product.stock), { maximumFractionDigits: 3 });
		return `${quantity} ${product.unit.code}`;
	}

	function pick(product: Product) {
		catalog.reset();
		void onPick(product);
	}

	/** A wrong pick is undone here; the draft adds nothing until the operator's
	 * next submit, and a cleared field cannot carry the stale id. */
	function clear() {
		catalog.reset();
		void onPick(null);
	}

	function onKey(event: KeyboardEvent) {
		if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
			if (options.length === 0) return;
			event.preventDefault();
			highlighted = moveHighlight(highlighted, event.key === 'ArrowDown' ? 1 : -1, options.length);
		} else if (event.key === 'Enter') {
			if (options.length > 0 && highlighted >= 0) {
				event.preventDefault();
				const product = options[highlighted];
				if (product) pick(product);
			} else if (catalog.wanted) {
				// While a search term is active (pending or unmatched), Enter must
				// never submit the enclosing purchase form by mistake.
				event.preventDefault();
			}
		} else if (event.key === 'Escape') {
			if (catalog.term !== '' || options.length > 0) {
				event.preventDefault();
				catalog.reset();
			}
		}
	}
</script>

<div class="grid gap-1.5">
	{#if label}
		<Label for={id}>{label}</Label>
	{/if}
	<Input
		{id}
		bind:ref={inputRef}
		type="search"
		{disabled}
		value={catalog.term}
		placeholder={t('pickers.searchProducts')}
		aria-label={t('pickers.searchProducts')}
		aria-expanded={options.length > 0}
		aria-controls={options.length > 0 ? `${baseId}-listbox` : undefined}
		aria-activedescendant={activeOptionId}
		aria-autocomplete="list"
		oninput={(e) => catalog.onInput(e.currentTarget.value)}
		onkeydown={onKey}
	/>

	{#if selected}
		<div class="flex items-center justify-between gap-2 rounded-md border border-border px-2 py-1.5 text-sm">
			<span class="flex min-w-0 items-center gap-2">
				<span class="truncate font-medium">{selected.name}</span>
				{#if selected.sku}
					<span class="shrink-0 text-xs text-muted-foreground tabular-nums">{selected.sku}</span>
				{/if}
			</span>
			<span class="flex items-center gap-2">
				<Badge variant="secondary">{stockLabel(selected)}</Badge>
				<button
					type="button"
					class="text-xs text-muted-foreground underline hover:text-foreground"
					disabled={disabled}
					onclick={clear}
				>
					{t('pickers.clearProduct')}
				</button>
			</span>
		</div>
	{/if}

	{#if rows.length > 0}
		<div
			bind:this={listboxEl}
			id={`${baseId}-listbox`}
			class="max-h-64 overflow-y-auto rounded-md border border-border"
			role="listbox"
			aria-label={t('pickers.searchProducts')}
		>
			{#each rows as row (row.key)}
				{#if row.kind === 'product'}
					{@const optionIndex = optionIndexById.get(row.product.id) ?? -1}
					<button
						type="button"
						id={`${baseId}-option-${optionIndex}`}
						data-option-index={optionIndex}
						role="option"
						aria-selected={optionIndex === highlighted}
						class="flex w-full items-center justify-between gap-2 px-2 py-1.5 text-left text-sm hover:bg-accent disabled:opacity-50"
						class:bg-accent={optionIndex === highlighted}
						disabled={disabled}
						onmouseenter={() => {
							highlighted = optionIndex;
						}}
						onclick={() => pick(row.product)}
					>
						<span class="truncate">{row.product.name}</span>
						<span class="flex shrink-0 items-center gap-2 text-xs text-muted-foreground tabular-nums">
							{#if row.product.sku}<span>{row.product.sku}</span>{/if}
							<span>{stockLabel(row.product)}</span>
						</span>
					</button>
				{:else}
					<!-- A group is not purchasable itself: each member is, so the line
					     names the variant actually being bought. -->
					<div class="border-t border-border px-2 py-1.5" role="group" aria-label={row.group.name}>
						<div class="mb-1 flex items-center justify-between gap-2 text-xs text-muted-foreground">
							<span class="truncate font-medium">{row.group.name}</span>
							<span>{tp('pos.equivalents', row.members.length)}</span>
						</div>
						{#each row.members as member (member.id)}
							{@const optionIndex = optionIndexById.get(member.id) ?? -1}
							<button
								type="button"
								id={`${baseId}-option-${optionIndex}`}
								data-option-index={optionIndex}
								role="option"
								aria-selected={optionIndex === highlighted}
								class="flex w-full items-center justify-between gap-2 rounded-sm px-2 py-1 text-left text-sm hover:bg-accent disabled:opacity-50"
								class:bg-accent={optionIndex === highlighted}
								disabled={disabled}
								onmouseenter={() => {
									highlighted = optionIndex;
								}}
								onclick={() => pick(member)}
							>
								<span class="truncate">{member.name}</span>
								<span class="flex shrink-0 items-center gap-2 text-xs text-muted-foreground tabular-nums">
									{#if member.sku}<span>{member.sku}</span>{/if}
									<span>{stockLabel(member)}</span>
								</span>
							</button>
						{/each}
					</div>
				{/if}
			{/each}
		</div>
	{:else if catalog.error}
		<p class="text-xs text-destructive" role="alert">{catalog.error}</p>
	{:else if catalog.pending && catalog.wanted}
		<p class="text-xs text-muted-foreground">{t('pos.searching')}</p>
	{:else if catalog.wanted && catalog.settled}
		<p class="text-xs text-muted-foreground">{t('pickers.noProductMatch', { term: catalog.wanted })}</p>
	{:else if !catalog.wanted}
		<p class="text-xs text-muted-foreground">{t('pickers.searchHint')}</p>
	{/if}
</div>
