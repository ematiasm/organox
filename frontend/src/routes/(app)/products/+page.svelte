<script lang="ts">
	import { goto, invalidateAll } from '$app/navigation';
	import { api, type ProductUnit } from '$lib/api/client';
	import CategoryDrawer from '$lib/components/category-drawer.svelte';
	import CategoryPanel from '$lib/components/category-panel.svelte';
	import ProductDrawer from '$lib/components/product-drawer.svelte';
	import ProductGroupDrawer from '$lib/components/product-group-drawer.svelte';
	import ProductGroupPanel from '$lib/components/product-group-panel.svelte';
	import UnitDrawer from '$lib/components/unit-drawer.svelte';
	import UnitPanel from '$lib/components/unit-panel.svelte';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import * as Select from '$lib/components/ui/select';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
	import { Tabs, TabsContent, TabsList, TabsTrigger } from '$lib/components/ui/tabs';
	import { PRODUCT_KIND_LABEL, activeLabelKey, labelKey } from '$lib/i18n/enums.ts';
	import { formatMoney, t, tp } from '$lib/i18n/index.svelte.ts';

	let { data } = $props();

	const ALL_CATEGORIES = 'all';

	/**
	 * The page hosts four panels and the tab says which one is on screen. The URL
	 * is the source of truth for it too, for the same reason as the search and the
	 * page: Back returns to the previous tab and a link opens the panel it names.
	 */
	const TABS = ['products', 'groups', 'categories', 'units'] as const;
	type Tab = (typeof TABS)[number];

	/** Local state so the trigger reacts before the navigation completes; the
	 * effect re-syncs it from the load, which is the source of truth. */
	let activeTab = $state<Tab>('products');

	$effect(() => {
		activeTab = data.tab;
	});

	// Use `$derived` instead of seeded `$state`: the URL is the source of truth
	// for search, keeping the input in sync after using Back.
	let search = $derived(data.search);
	let selectedCategory = $derived(data.productCategoryId || ALL_CATEGORIES);
	let timer: ReturnType<typeof setTimeout> | undefined;

	let filterCategoryOptions = $derived(
		data.categories.filter((c) => c.is_active || c.id === data.productCategoryId)
	);

	function filterCategoryLabel(value: string): string {
		if (value === ALL_CATEGORIES) return t('products.allCategories');
		const found = data.categories.find((c) => c.id === value);
		if (!found) return t('products.allCategories');
		return found.is_active ? found.name : t('categories.inactiveOption', { name: found.name });
	}

	/**
	 * Build a products URL from the state that must survive navigation.
	 *
	 * Contract of `page`: omitting it KEEPS the current page; every caller that
	 * must reset passes `1` explicitly. The search call site resets that way on
	 * purpose — staying on page 4 of an old result set after a new search would
	 * show an empty screen that reads as "no matches" — and keeping the page on
	 * omission is what lets the drawer open and close without moving the list
	 * underneath it.
	 *
	 * `new`, `id`, `group`, `categoryDrawer` and `unit` are mutually exclusive drawer
	 * states; `productCategoryId` is the catalog's `category_id` filter and
	 * `categoryDrawer` is the categories panel's `category_drawer` drawer selection:
	 * different concepts that must never share a query key. Search, page and
	 * include-inactive changes drop the drawer states, because a new result set
	 * closes the peek. Switching tabs drops them as well, so a drawer never floats
	 * over another panel, while the product filters survive the trip.
	 */
	function productsUrl(params: {
		search?: string;
		productCategoryId?: string | null;
		page?: number;
		includeInactive?: boolean;
		id?: string | null;
		new?: boolean;
		group?: string | null;
		categoryDrawer?: string | null;
		unit?: string | null;
		tab?: Tab;
	}): string {
		const query = new URLSearchParams();
		const term = (params.search ?? search).trim();
		if (term) query.set('search', term);
		const catId =
			params.productCategoryId === undefined
				? data.productCategoryId
				: (params.productCategoryId ?? '');
		if (catId) query.set('category_id', catId);
		if ((params.page ?? data.page) > 1) query.set('page', String(params.page ?? data.page));
		if (params.includeInactive ?? data.includeInactive) query.set('include_inactive', '1');
		// The products panel is the default view, so it stays out of the URL.
		const tab = params.tab ?? data.tab;
		if (tab !== 'products') query.set('tab', tab);
		if (params.new) query.set('new', '1');
		else if (params.id) query.set('id', params.id);
		else if (params.group) query.set('group', params.group);
		else if (params.categoryDrawer) query.set('category_drawer', params.categoryDrawer);
		else if (params.unit) query.set('unit', params.unit);

		const qs = query.toString();
		return qs ? `/products?${qs}` : '/products';
	}

	/** bits-ui hands over a plain string; anything unknown is the products panel. */
	function onTabChange(value: string) {
		const next: Tab = TABS.find((tab) => tab === value) ?? 'products';
		if (next === activeTab) return;
		activeTab = next;
		goto(productsUrl({ tab: next }));
	}

	function onInput(event: Event) {
		const value = (event.target as HTMLInputElement).value;
		clearTimeout(timer);
		timer = setTimeout(() => {
			// `reset: false` preserves input focus; `replace` avoids adding each
			// keystroke to the history.
			goto(productsUrl({ search: value, page: 1 }), { reset: false, replace: true });
		}, 300);
	}

	// Page changes are real navigations, not replaces: Back must return to the
	// previous page instead of leaving the list entirely.
	function goTo(page: number) {
		goto(productsUrl({ page }));
	}

	// Opening the drawer is a real navigation too, so Back closes it. Closing
	// replaces the entry instead: after a close, Back leaves the list rather
	// than reopening what the user just dismissed.
	function openProduct(id: string) {
		goto(productsUrl({ id }));
	}

	function closeDrawer() {
		goto(productsUrl(data.creating ? { new: false } : { id: null }), { replace: true });
	}

	// The groups panel edits in the same side drawer: the row and the actions
	// column open it by URL, so Back closes it and a link names the group.
	function openGroup(id: string) {
		goto(productsUrl({ group: id }));
	}

	function closeGroupDrawer() {
		goto(productsUrl({ new: false, group: null }), { replace: true });
	}

	// The categories panel uses the same side drawer, selected by
	// `?category_drawer=<id>`; the catalog's `category_id` filter is a different key.
	function openCategory(id: string) {
		goto(productsUrl({ categoryDrawer: id }));
	}

	function closeCategoryDrawer() {
		goto(productsUrl({ new: false, categoryDrawer: null }), { replace: true });
	}

	// The units panel owns its list, so a save in the drawer bumps this counter
	// to reload it while the page load refreshes the rest of the screen.
	let unitsRefresh = $state(0);

	// The units panel uses the same side drawer, selected by `?unit=<id>`.
	// Resolution is keyed by id so a late detail answer can only fill its own
	// slot, never replace or close another unit: row clicks seed `unitsById[id]`
	// with the panel's list object (zero detail requests), while a cold/shared
	// link hits the detail endpoint; a failed cold fetch leaves the drawer closed.
	let unitsById = $state<Record<string, ProductUnit>>({});
	const unitDetailPending = new Set<string>();
	const unitDetailFailed = new Set<string>();

	$effect(() => {
		const unitId = data.unitId;
		if (!unitId) return;
		if (unitsById[unitId]) return;
		if (unitDetailPending.has(unitId) || unitDetailFailed.has(unitId)) return;
		unitDetailPending.add(unitId);
		void loadDrawerUnit(unitId).finally(() => unitDetailPending.delete(unitId));
	});

	async function loadDrawerUnit(id: string) {
		try {
			const unit = await api.getProductUnit(id);
			unitsById = { ...unitsById, [id]: unit };
		} catch {
			unitDetailFailed.add(id);
		}
	}

	function openUnit(unit: ProductUnit) {
		unitsById = { ...unitsById, [unit.id]: unit };
		goto(productsUrl({ unit: unit.id }));
	}

	function closeUnitDrawer() {
		goto(productsUrl({ new: false, unit: null }), { replace: true });
	}

	// The page has one create state (`?new=1`) and the tab says which panel owns
	// it: the catalog creates a product, the groups panel a group, the categories
	// panel a category and the units panel a unit.
	function startCreate() {
		goto(productsUrl({ new: true }));
	}

	// A create replaces the `?new` entry with the new product's `?id`, so Back
	// after saving leaves the list instead of reopening an empty form.
	function created(id: string) {
		goto(productsUrl({ id }), { replace: true });
	}

	/** A wire value becomes a label key, so the catalog owns every visible word. */
	function kindLabel(kind: string): string {
		const key = labelKey(PRODUCT_KIND_LABEL, kind);
		return key ? t(key) : kind;
	}

	function stock(product: { stock?: string | null; kind: string }): string {
		// `null` for a service means "not applicable", not "zero".
		if (product.kind === 'service') return t('common.none');
		return product.stock ?? '0';
	}

	/** "1–50 of 137": the range on screen and the real total. */
	let counter = $derived.by(() => {
		if (data.total === 0) return tp('products.total', 0);
		const from = data.offset + 1;
		const to = data.offset + data.items.length;
		return tp('products.range', data.total, { from, to });
	});
</script>

<!-- Starting a sale lives in the rail; the page does not repeat the link. -->
<div class="mb-4">
	<h1 class="text-xl font-semibold tracking-tight">{t('products.title')}</h1>
</div>

<!-- One page, four panels: the catalog, the groups that join variants, the
     categories that classify them and the units they are measured in.
     Assignments between the four stay in the product drawer. -->
<Tabs value={activeTab} onValueChange={onTabChange}>
	<TabsList class="mb-4">
		<TabsTrigger value="products">{t('products.tabs.products')}</TabsTrigger>
		<TabsTrigger value="groups">{t('products.tabs.groups')}</TabsTrigger>
		<TabsTrigger value="categories">{t('products.tabs.categories')}</TabsTrigger>
		<TabsTrigger value="units">{t('products.tabs.units')}</TabsTrigger>
	</TabsList>

	<TabsContent value="products">
		<div class="mb-4 flex flex-wrap items-center gap-4">
			<div class="max-w-sm grow">
				<Input
					type="search"
					placeholder={t('products.searchPlaceholder')}
					value={search}
					oninput={onInput}
				/>
			</div>
			<div class="w-52">
				<Select.Root
					type="single"
					value={selectedCategory}
					onValueChange={(value) => {
						goto(
							productsUrl({
								productCategoryId: value === ALL_CATEGORIES ? null : value,
								page: 1
							}),
							{ reset: false }
						);
					}}
				>
					<Select.Trigger id="filter-category" class="w-full" aria-label={t('products.category')}>
						{filterCategoryLabel(selectedCategory)}
					</Select.Trigger>
					<Select.Content>
						<Select.Item value={ALL_CATEGORIES} label={t('products.allCategories')} />
						{#each filterCategoryOptions as category (category.id)}
							<Select.Item value={category.id} label={filterCategoryLabel(category.id)} />
						{/each}
					</Select.Content>
				</Select.Root>
			</div>
			<label class="flex items-center gap-2 text-sm text-muted-foreground">
				<input
					id="include-inactive"
					type="checkbox"
					class="size-4 accent-primary"
					checked={data.includeInactive}
					onchange={(e) =>
						goto(productsUrl({ includeInactive: (e.target as HTMLInputElement).checked }), {
							reset: false
						})}
				/>
				{t('common.includeInactive')}
			</label>
			<!-- The create button closes the panel's first row, exactly where the groups
			     and categories panels put theirs: top-right, same variant, same size. -->
			<Button class="ml-auto" size="sm" onclick={startCreate}>{t('products.new')}</Button>
		</div>

		{#if data.items.length === 0}
			<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
				{#if data.search}
					{t('products.emptySearch', { term: data.search })}
				{:else if data.productCategoryId}
					{t('products.emptyCategory')}
				{:else}
					{t('products.empty')}
				{/if}
			</div>
		{:else}
			<div class="overflow-hidden rounded-lg border border-border">
				<Table>
					<TableHeader>
						<TableRow>
							<TableHead>{t('common.name')}</TableHead>
							<TableHead>{t('products.category')}</TableHead>
							<TableHead>{t('units.unit')}</TableHead>
							<TableHead>{t('products.sku')}</TableHead>
							<TableHead>{t('products.barcode')}</TableHead>
							<TableHead>{t('common.type')}</TableHead>
							<TableHead class="text-right">{t('products.cost')}</TableHead>
							<TableHead class="text-right">{t('products.markup')}</TableHead>
							<TableHead class="text-right">{t('products.price')}</TableHead>
							<TableHead class="text-right">{t('common.stock')}</TableHead>
							<TableHead>{t('common.status')}</TableHead>
						</TableRow>
					</TableHeader>
					<TableBody>
						{#each data.items as product (product.id)}
							<TableRow class="cursor-pointer" onclick={() => openProduct(product.id)}>
								<TableCell class="font-medium">
									<!-- A real button so the row is reachable by keyboard; the click bubbles
									     to the row handler. -->
									<button type="button" class="text-left">{product.name}</button>
								</TableCell>
								<TableCell class="text-muted-foreground">
									{product.category?.name ?? t('common.none')}
								</TableCell>
								<!-- The unit's name is the operator's data (e.g. `kg`), shown as
								     typed and never translated. -->
								<TableCell class="text-muted-foreground">
									{product.unit?.name ?? t('common.none')}
								</TableCell>
								<TableCell class="text-muted-foreground">{product.sku ?? t('common.none')}</TableCell>
								<TableCell class="font-mono text-muted-foreground">
									{product.barcode ?? t('common.none')}
								</TableCell>
								<TableCell>
									{kindLabel(product.kind)}
								</TableCell>
								<TableCell class="text-right tabular-nums">{formatMoney(product.cost)}</TableCell>
								<TableCell class="text-right tabular-nums">
									{product.markup_percent ? `${product.markup_percent}%` : t('common.none')}
								</TableCell>
								<TableCell class="text-right tabular-nums">{formatMoney(product.price)}</TableCell>
								<TableCell class="text-right tabular-nums">
									{stock(product)}
									{#if product.low_stock}
										<Badge variant="outline" class="ml-1.5 text-[10px] uppercase"
											>{t('products.low')}</Badge
										>
									{/if}
								</TableCell>
								<TableCell>
									<Badge variant={product.is_active ? 'outline' : 'secondary'}>
										{t(activeLabelKey(product.is_active))}
									</Badge>
								</TableCell>
							</TableRow>
						{/each}
					</TableBody>
				</Table>
			</div>

			<div class="mt-3 flex items-center justify-between gap-4 text-sm text-muted-foreground">
				<span>{counter}</span>

				{#if data.lastPage > 1}
					<div class="flex items-center gap-2">
						<Button
							variant="outline"
							size="sm"
							disabled={data.page <= 1}
							onclick={() => goTo(data.page - 1)}>{t('common.previous')}</Button
						>
						<span class="tabular-nums"
							>{t('common.pageOf', { page: data.page, total: data.lastPage })}</span
						>
						<Button
							variant="outline"
							size="sm"
							disabled={data.page >= data.lastPage}
							onclick={() => goTo(data.page + 1)}>{t('common.next')}</Button
						>
					</div>
				{/if}
			</div>
		{/if}
	</TabsContent>

	<TabsContent value="groups">
		<ProductGroupPanel
			groups={data.groups}
			total={data.groupsTotal}
			onChanged={invalidateAll}
			onOpen={openGroup}
			onCreate={startCreate}
		/>
	</TabsContent>

	<TabsContent value="categories">
		<CategoryPanel
			categories={data.categories}
			total={data.categoriesTotal}
			onChanged={invalidateAll}
			onOpen={openCategory}
			onCreate={startCreate}
		/>
	</TabsContent>

	<TabsContent value="units">
		<UnitPanel refresh={unitsRefresh} onOpen={openUnit} onCreate={startCreate} />
	</TabsContent>
</Tabs>

<ProductDrawer
	open={data.tab === 'products' && (data.id !== '' || data.creating)}
	creating={data.creating}
	product={data.product}
	movements={data.movements}
	groups={data.groups}
	categories={data.categories}
	onClose={closeDrawer}
	onSaved={invalidateAll}
	onCreated={created}
	onOpenProduct={openProduct}
/>

<!-- The groups panel edits in the same side sheet the catalog, suppliers and
     customers use, selected by `?group=<id>` on its own tab. -->
<ProductGroupDrawer
	open={data.tab === 'groups' && (data.group !== null || data.creating)}
	group={data.group}
	onClose={closeGroupDrawer}
	onSaved={invalidateAll}
/>

<!-- The categories panel edits in the same side sheet, selected by
     `?category_drawer=<id>` on its own tab. -->
<CategoryDrawer
	open={data.tab === 'categories' && (data.drawerCategory !== null || data.creating)}
	category={data.drawerCategory}
	onClose={closeCategoryDrawer}
	onSaved={invalidateAll}
/>

<!-- The units panel edits in the same side sheet, selected by `?unit=<id>` on its
     own tab. -->
<UnitDrawer
	open={data.tab === 'units' &&
		((data.unitId !== '' && unitsById[data.unitId] != null) || data.creating)}
	unit={data.unitId === '' ? null : (unitsById[data.unitId] ?? null)}
	onClose={closeUnitDrawer}
	onSaved={async () => {
		unitsById = {};
		unitDetailPending.clear();
		unitDetailFailed.clear();
		unitsRefresh += 1;
		await invalidateAll();
	}}
/>
