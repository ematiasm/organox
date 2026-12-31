<script lang="ts">
	import {
		api,
		ApiError,
		type Category,
		type Movement,
		type MovementSource,
		type Product,
		type ProductGroup,
		type ProductKind,
		type ProductSupplierCost,
		type ProductUnit
	} from '$lib/api/client';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { Dialog, DialogContent } from '$lib/components/ui/dialog';
	import MovementDocumentDetail from '$lib/components/movement-document-detail.svelte';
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
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';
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
	import { formatDateTime, formatDocNumber, formatMoney, t, tp } from '$lib/i18n/index.svelte.ts';
	import { groupSyncConfirmation, type GroupSyncPending } from '$lib/product-groups.ts';
	import { resolveStockBounds, type StockBoundsError } from './product-stock-bounds.ts';
	import { PreferredRequestGuard } from './preferred-request-guard.ts';
	import { applyPreferredProductSupplierCost } from './supplier-preferred.ts';
	import { cn } from '$lib/utils';

	/** The select value for "belongs to no group". A uuid never equals it. */
	const NO_GROUP = 'none';
	/** The select value for "belongs to no category". A uuid never equals it. */
	const NO_CATEGORY = 'none';

	let {
		open,
		creating,
		product,
		movements,
		groups,
		categories,
		onClose,
		onSaved,
		onCreated,
		onOpenProduct
	}: {
		/** Driven by `?id=` in the URL: true whenever a product is selected. */
		open: boolean;
		/** Driven by `?new` in the URL: the drawer opens empty, saving a POST. */
		creating: boolean;
		product: Product | null;
		movements: Movement[];
		/** The first page of groups; the selector offers the active ones. */
		groups: ProductGroup[];
		/** Categories loaded by the page; the selector offers the active ones plus the current one. */
		categories: Category[];
		/** Close the drawer: the page navigates the `?id`/`?new` params away. */
		onClose: () => void;
		/** A mutation landed: the page invalidates its load data. */
		onSaved: () => Promise<void>;
		/** Create landed: the page replaces `?new` with `?id=<uuid>`. */
		onCreated: (id: string) => void;
		/** A sibling variant was picked: the page opens it through the same `?id`. */
		onOpenProduct: (id: string) => void;
	} = $props();

	/** The movement whose originating document is open in the modal window. */
	let inspectedSource = $state<MovementSource | null>(null);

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
		barcode: string;
		description: string;
		cost: string;
		price: string;
		markup: string;
		min_stock: string;
		max_stock: string;
		/** The group the product belongs to, or `NO_GROUP`. */
		group_id: string;
		/** The category the product or service belongs to, or `NO_CATEGORY`. */
		category_id: string;
		/** The unit the product or service is measured in; `''` until one is picked/loaded. */
		unit_id: string;
	};

	let editing = $state(false);
	let saving = $state(false);
	let activating = $state(false);
	let deactivating = $state(false);
	let confirmDeactivate = $state(false);
	let formError = $state<string | null>(null);
	let form = $state<Form>(emptyForm());

	/** The policies the operator still has to consent to, or `null`. */
	let pendingGroupSync = $state<GroupSyncPending | null>(null);
	/** The loaded members of the product's group, keyed by the group they belong
	 * to so a stale response cannot be read as the current group's members. */
	let loadedGroup = $state<{ id: string; members: Product[] } | null>(null);
	let variantsFailed = $state(false);
	/** Per-supplier cost history loaded for physical products, keyed by product id. */
	let loadedSupplierCosts = $state<{ productId: string; rows: ProductSupplierCost[] } | null>(null);
	let supplierCostsFailed = $state(false);
	/** The supplier row currently saving its preferred flag, or `null` while idle. */
	let preferredSavingSupplierId = $state<string | null>(null);
	let preferredError = $state<string | null>(null);
	const preferredRequests = new PreferredRequestGuard();
	/** Every unit, inactive included, fetched when the drawer opens: the loader
	 * page does not carry them, and a shop manages a handful of rows. */
	let loadedUnits = $state<ProductUnit[]>([]);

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
			barcode: '',
			description: '',
			cost: '',
			price: '',
			markup: '',
			min_stock: '',
			max_stock: '',
			group_id: NO_GROUP,
			category_id: NO_CATEGORY,
			unit_id: ''
		};
	}

	/** Seed the form from the product; blank strings for what is `null`. */
	function seededForm(product: Product): Form {
		return {
			kind: product.kind,
			name: product.name,
			sku: product.sku ?? '',
			barcode: product.barcode ?? '',
			description: product.description ?? '',
			cost: product.cost ?? '',
			price: product.price ?? '',
			markup: product.markup_percent ?? '',
			min_stock: product.min_stock ?? '',
			max_stock: product.max_stock ?? '',
			group_id: product.group_id ?? NO_GROUP,
			category_id: product.category_id ?? NO_CATEGORY,
			unit_id: product.unit_id ?? product.unit?.id ?? ''
		};
	}

	// Reset the transient state whenever the drawer closes or switches target:
	// a stale "editing" or a half-confirmed deactivation must not survive a
	// reopen on another product.
	$effect(() => {
		open && product?.id;
		editing = false;
		confirmDeactivate = false;
		pendingGroupSync = null;
		formError = null;
		preferredError = null;
		preferredSavingSupplierId =
			open && product && !creating ? preferredRequests.pendingRowId(product.id) : null;
		form = product && !creating ? seededForm(product) : emptyForm();
		clearPricingTouches();
	});

	// The siblings live in the group detail, not in the product response: load it
	// once the drawer shows a grouped product. A failure is shown, never hidden:
	// "no other variant" and "could not load" are different facts.
	$effect(() => {
		const groupId = product?.group_id ?? '';
		// `updated_at` is part of the key so a save reloads the siblings: a shared
		// cost edit moves their margin-linked prices too.
		product?.updated_at;
		loadedGroup = null;
		variantsFailed = false;
		if (!open || creating || !groupId) return;
		let cancelled = false;
		api
			.getProductGroup(groupId)
			.then((detail) => {
				if (!cancelled) loadedGroup = { id: detail.group.id, members: detail.members };
			})
			.catch(() => {
				if (!cancelled) variantsFailed = true;
			});
		return () => {
			cancelled = true;
		};
	});

	// Per-supplier cost history is read-only and updated solely by completed
	// purchases. Services cannot be purchased, so only physical products load it.
	$effect(() => {
		const productId = product?.id ?? '';
		const productKind = product?.kind;
		product?.updated_at;
		loadedSupplierCosts = null;
		supplierCostsFailed = false;
		if (!open || creating || !productId || productKind !== 'product') return;
		let cancelled = false;
		api
			.listProductSupplierCosts(productId)
			.then((rows) => {
				if (!cancelled) loadedSupplierCosts = { productId, rows };
			})
			.catch(() => {
				if (!cancelled) supplierCostsFailed = true;
			});
		return () => {
			cancelled = true;
		};
	});

	let supplierCosts = $derived(
		loadedSupplierCosts && loadedSupplierCosts.productId === product?.id
			? loadedSupplierCosts.rows
			: null
	);

	function formatCostChangePercent(percent: string | null | undefined): string {
		if (!percent) return t('common.none');
		const trimmed = percent.trim();
		const sign = trimmed.startsWith('-') ? '' : '+';
		return `${sign}${trimmed}%`;
	}

	// The units live in their own collection, not in the product response beyond
	// the current one: load them whenever the drawer opens so a unit created in
	// the units panel is offered here straight away. On create, preselect the
	// seeded `unit` fallback (else the first active unit) once they arrive.
	$effect(() => {
		if (!open) return;
		let cancelled = false;
		api
			.listProductUnits({ includeInactive: true })
			.then((units) => {
				if (cancelled) return;
				loadedUnits = units;
				if (creating && !form.unit_id) {
					const fallback =
						units.find((unit) => unit.code.trim().toLowerCase() === 'unit') ??
						units.find((unit) => unit.is_active);
					if (fallback) form.unit_id = fallback.id;
				}
			})
			.catch(() => {
				if (!cancelled) loadedUnits = [];
			});
		return () => {
			cancelled = true;
		};
	});

	function startEdit() {
		if (!product) return;
		form = seededForm(product);
		formError = null;
		pendingGroupSync = null;
		clearPricingTouches();
		editing = true;
	}

	function cancelEdit() {
		if (!product) return;
		form = seededForm(product);
		formError = null;
		pendingGroupSync = null;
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
	 * The sale price the request will resolve to, mirroring the server's
	 * `resolve_cost_and_price`: an explicit `price` wins, `markup_percent`
	 * derives it from the cost the request writes (or the stored one), and a
	 * cost-only edit keeps the stored ratio. `undefined` means the request names
	 * no pricing change.
	 */
	function resolvedNextPrice(prices: {
		cost?: string;
		price?: string;
		markup_percent?: string;
	}): string | undefined {
		if (prices.price !== undefined) return prices.price;
		if (prices.markup_percent !== undefined) {
			const cost = parseCents(prices.cost ?? product?.cost ?? '');
			const markup = parsePercent(prices.markup_percent);
			if (cost === null || cost <= 0n || markup === null) return undefined;
			return formatCents(priceFromMarkup(cost, markup));
		}
		if (prices.cost !== undefined) {
			const nextCost = parseCents(prices.cost);
			const storedCost = parseCents(product?.cost ?? '');
			const storedPrice = parseCents(product?.price ?? '');
			if (
				nextCost !== null &&
				storedCost !== null &&
				storedCost > 0n &&
				storedPrice !== null
			) {
				return formatCents(scalePrice(nextCost, storedCost, storedPrice));
			}
			return product?.price ?? undefined;
		}
		return undefined;
	}

	/**
	 * The warning title and body for the pending policies, named in server guard
	 * order (cost, then price, then category).
	 */
	function pendingSyncCopy(pending: GroupSyncPending): { title: string; warning: string } {
		const params = {
			price: formatMoney(form.price),
			category: categoryLabel(form.category_id)
		};
		const { policies, siblings } = pending;
		const hasCost = policies.includes('cost');
		const hasPrice = policies.includes('price');
		const hasCategory = policies.includes('category');
		if (hasCost && hasPrice && hasCategory) {
			return {
				title: t('productGroups.allSyncTitle'),
				warning: tp('productGroups.allSyncWarning', siblings, params)
			};
		}
		if (hasCost && hasPrice) {
			return {
				title: t('productGroups.costPriceSyncTitle'),
				warning: tp('productGroups.costPriceSyncWarning', siblings, params)
			};
		}
		if (hasCost && hasCategory) {
			return {
				title: t('productGroups.bothSyncTitle'),
				warning: tp('productGroups.bothSyncWarning', siblings, params)
			};
		}
		if (hasPrice && hasCategory) {
			return {
				title: t('productGroups.priceCategorySyncTitle'),
				warning: tp('productGroups.priceCategorySyncWarning', siblings, params)
			};
		}
		if (hasCost) {
			return {
				title: t('productGroups.costSyncTitle'),
				warning: tp('productGroups.costSyncWarning', siblings)
			};
		}
		if (hasPrice) {
			return {
				title: t('productGroups.priceSyncTitle'),
				warning: tp('productGroups.priceSyncWarning', siblings, params)
			};
		}
		return {
			title: t('productGroups.categorySyncTitle'),
			warning: tp('productGroups.categorySyncWarning', siblings, params)
		};
	}

	/** Translate a stock-bounds rule failure into the catalog message shown in the form. */
	function stockBoundsMessage(error: StockBoundsError): string {
		switch (error) {
			case 'paired':
				return t('products.stockBoundsPaired');
			case 'decimal':
				return t('validation.decimal', { decimals: 3 });
			case 'negative':
				return t('products.stockBoundsNegative');
			case 'order':
				return t('products.stockBoundsOrder');
		}
	}

	/**
	 * The stock bounds the request names, resolved as one paired tri-state:
	 * omitted when unchanged, both `null` when cleared, both values when set.
	 * A service tracks none and always omits both.
	 */
	function stockBounds(
		kind: ProductKind,
		stored?: { min_stock?: string | null; max_stock?: string | null }
	) {
		const result = resolveStockBounds(
			{ kind, min: form.min_stock, max: form.max_stock },
			stored
		);
		if (!result.ok) {
			formError = stockBoundsMessage(result.error);
			return null;
		}
		return result.patch;
	}

	/**
	 * Every edit keeps the other two fields in view (S8): type a cost or a markup
	 * and watch the sale price; type a price and watch the markup. Integer cents
	 * and hundredths of a percent, with the same rounding the server applies, so
	 * the preview is the same calculation and not a cousin of it.
	 */
	function editCost(raw: string) {
		costTouched = true;
		// A different number is a different question: never carry the previous
		// sibling count into a confirmation for the new one.
		pendingGroupSync = null;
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

	/**
	 * The group the request names: tri-state, with the three meanings kept apart.
	 *
	 * `undefined` omits the field (leave membership as stored), `null` clears it,
	 * a uuid assigns or moves it. An unchanged selection is an omission, and a
	 * cleared selection is `null` that travels as `null`: the two must never
	 * collapse into one another. A service cannot join a group (the server
	 * rejects it with 422), so its selection never travels.
	 */
	function groupMembership(kind: ProductKind): string | null | undefined {
		const stored = product?.group_id ?? null;
		const next = kind === 'service' || form.group_id === NO_GROUP ? null : form.group_id;
		if (next === stored) return undefined;
		return next;
	}

	/** Tri-state category assignment for both products and services. */
	function categoryAssignment(): string | null | undefined {
		const stored = product?.category_id ?? null;
		const next = form.category_id === NO_CATEGORY ? null : form.category_id;
		if (next === stored) return undefined;
		return next;
	}

	/**
	 * Tri-state unit assignment, with `null` kept out of it: a product always
	 * has a unit, so the select has no empty choice to clear to. An unchanged
	 * unit is omitted (the server preserves it), a different one travels as its
	 * id, and `null` is never sent — the server answers 422 for it.
	 */
	function unitAssignment(): string | undefined {
		const stored = product?.unit_id ?? product?.unit?.id;
		if (!stored || !form.unit_id || form.unit_id === stored) return undefined;
		return form.unit_id;
	}

	/** A different unit is a different question, like a category or a group. */
	function editUnit(value: string) {
		pendingGroupSync = null;
		form.unit_id = value;
	}

	function unitLabel(id: string): string {
		const option = unitOptions.find((candidate) => candidate.id === id);
		if (!option) return product?.unit?.name ?? t('units.unit');
		return option.is_active ? option.name : t('units.inactiveOption', { name: option.name });
	}

	/** Active units plus the item's current one even if inactive, for products and services alike. */
	let unitOptions = $derived.by((): { id: string; name: string; is_active: boolean }[] => {
		const options = loadedUnits
			.filter((unit) => unit.is_active || unit.id === product?.unit_id || unit.id === form.unit_id)
			.map((unit) => ({ id: unit.id, name: unit.name, is_active: unit.is_active }));
		const current = product?.unit;
		if (current && !options.some((option) => option.id === current.id)) {
			options.push({ id: current.id, name: current.name, is_active: true });
		}
		return options;
	});

	/** The selected unit's name, so the minimum stock can be labelled with it. */
	let selectedUnitName = $derived(
		unitOptions.find((option) => option.id === form.unit_id)?.name ?? product?.unit?.name ?? null
	);

	/** A different category is a different question: never carry the previous
	 * sibling count into a confirmation for the new one. */
	function editCategory(value: string) {
		pendingGroupSync = null;
		form.category_id = value;
	}

	/** A different group is a different question too: another group means other
	 * members and another count, so a confirmation opened for the previous group
	 * must never be confirmed against this one. */
	function editGroup(value: string) {
		pendingGroupSync = null;
		form.group_id = value;
	}

	function categoryLabel(id: string): string {
		const option = categoryOptions.find((candidate) => candidate.id === id);
		if (!option) return t('categories.noCategory');
		return option.is_active ? option.name : t('categories.inactiveOption', { name: option.name });
	}

	/** Active categories plus the item's current category even if inactive. */
	let categoryOptions = $derived.by((): { id: string; name: string; is_active: boolean }[] => {
		const options = categories
			.filter((category) => category.is_active || category.id === product?.category_id)
			.map((category) => ({
				id: category.id,
				name: category.name,
				is_active: category.is_active
			}));
		const current = product?.category;
		if (current && !options.some((option) => option.id === current.id)) {
			options.push({ id: current.id, name: current.name, is_active: true });
		}
		return options;
	});

	/** The group label, marking an inactive one: it keeps its members but cannot
	 * receive new ones, so it cannot be picked for a product it does not hold. */
	function groupLabel(id: string): string {
		const option = groupOptions.find((candidate) => candidate.id === id);
		if (!option) return t('productGroups.noGroup');
		return option.is_active ? option.name : t('productGroups.inactiveOption', { name: option.name });
	}

	/** The options the selector offers: every active group, plus the one the
	 * product already belongs to, so an inactive membership stays visible. A group
	 * can be off the first page; the product's own summary still names it. */
	let groupOptions = $derived.by((): { id: string; name: string; is_active: boolean }[] => {
		const options = groups
			.filter((group) => group.is_active || group.id === product?.group_id)
			.map((group) => ({ id: group.id, name: group.name, is_active: group.is_active }));
		const current = product?.group;
		if (current && !options.some((option) => option.id === current.id)) {
			options.push({ id: current.id, name: current.name, is_active: true });
		}
		return options;
	});

	/** The group's members, once the load belongs to the group on screen. */
	let groupMembers = $derived(
		loadedGroup && loadedGroup.id === product?.group_id ? loadedGroup.members : null
	);

	/** Every variant of the group except the one on screen. */
	let siblings = $derived(
		(groupMembers ?? []).filter((member) => member.id !== product?.id)
	);

	/**
	 * How many variants a shared-cost, shared-price or shared-category edit would
	 * rewrite.
	 *
	 * The group detail is authoritative (it includes inactive members). Until it
	 * arrives, the group's `member_count` from the list answers the same question;
	 * when neither is available the count is unknown (`null`) and the save is sent
	 * unconfirmed, which the server then refuses with its own 409 detail. Falling
	 * back to a guess would be worse than letting the server be the guard.
	 */
	let siblingCount = $derived.by((): number | null => {
		const groupId = product?.group_id;
		if (!groupId) return 0;
		if (groupMembers) return siblings.length;
		const listed = groups.find((group) => group.id === groupId);
		return listed ? Math.max(0, listed.member_count - 1) : null;
	});

	async function saveEdit(confirmed = false) {
		if (!product) return;
		formError = null;
		const prices = pricing();
		if (prices === null) return;
		const bounds = stockBounds(product.kind, {
			min_stock: product.min_stock ?? null,
			max_stock: product.max_stock ?? null
		});
		if (bounds === null) return;
		const membership = groupMembership(product.kind);
		const category = categoryAssignment();

		// A cost, sale-price or category edit inside a group that shares that value
		// rewrites its siblings too, so the operator sees how many before anything
		// is sent (S23; shared-price S7). The rule lives in `product-groups.ts`,
		// where the unit tests pin it for every policy.
		const nextPrice = resolvedNextPrice(prices);
		const pending = groupSyncConfirmation({
			shareCost: product.group?.share_cost,
			sharePrice: product.group?.share_price,
			shareCategory: product.group?.share_category,
			siblingCount,
			storedCost: product.cost ?? null,
			nextCost: prices.cost,
			storedPrice: product.price ?? null,
			nextPrice,
			storedCategory: product.category_id ?? null,
			nextCategory: category,
			staysInGroup: membership === undefined,
			confirmed
		});
		if (pending !== null) {
			pendingGroupSync = pending;
			return;
		}

		saving = true;
		try {
			const trimmedBarcode = form.barcode.trim();
			const initialBarcode = product.barcode ?? '';
			await api.updateProduct(product.id, {
				name: form.name,
				sku: form.sku || undefined,
				// Tri-state: omit when unchanged, send `null` when cleared so the
				// server releases the unique slot, or send the trimmed value.
				...(trimmedBarcode !== initialBarcode ? { barcode: trimmedBarcode || null } : {}),
				description: form.description,
				// The API cannot clear a price or a cost (COALESCE on PATCH): an
				// empty input leaves them unchanged instead of pretending to clear.
				...prices,
				...bounds,
				group_id: membership,
				category_id: category,
				// Tri-state without the `null`: omitted when unchanged, the new
				// unit's id when changed, never `null` (a product always has one).
				unit_id: unitAssignment(),
				// Consent travels only when it was given.
				...(confirmed ? { confirm_group_sync: true } : {})
			});
			pendingGroupSync = null;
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
		const bounds = stockBounds(form.kind);
		if (bounds === null) return;
		saving = true;
		try {
			const { id } = await api.createProduct({
				kind: form.kind,
				name: form.name,
				sku: form.sku || undefined,
				barcode: form.barcode.trim() || undefined,
				description: form.description || undefined,
				...prices,
				...bounds,
				// A create has no stored membership to preserve: omitting the field is
				// "standalone", and a service never names a group.
				group_id: form.kind === 'service' || form.group_id === NO_GROUP ? undefined : form.group_id,
				category_id: form.category_id === NO_CATEGORY ? undefined : form.category_id,
				// Services carry a unit too (display only), so a create always
				// names the selected one when the list has loaded.
				unit_id: form.unit_id || undefined
			});
			onCreated(id);
		} catch (error) {
			formError = failure(error);
		} finally {
			saving = false;
		}
	}

	/** Explicit toggle: never auto-saved; one request at a time per product. */
	async function togglePreferredSupplier(row: ProductSupplierCost) {
		if (!product) return;
		const productId = product.id;
		const request = preferredRequests.begin(productId, row.supplier_id);
		if (!request) return;
		const costsScope = loadedSupplierCosts;
		preferredSavingSupplierId = row.supplier_id;
		preferredError = null;
		try {
			const updated = await api.setProductSupplierCostPreferred(
				productId,
				row.supplier_id,
				!row.is_preferred
			);
			if (loadedSupplierCosts === costsScope && loadedSupplierCosts?.productId === productId) {
				loadedSupplierCosts = {
					productId,
					rows: applyPreferredProductSupplierCost(loadedSupplierCosts.rows, updated)
				};
			}
		} catch (error) {
			if (preferredRequests.isCurrent(request) && product?.id === productId) {
				preferredError = failure(error);
			}
		} finally {
			const finished = preferredRequests.finish(request);
			if (finished && product?.id === productId) preferredSavingSupplierId = null;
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

{#snippet movementContent(movement: Movement)}
	<div class="min-w-0">
		<Badge variant="outline" class="text-[10px] uppercase">
			{reasonLabel(movement.reason)}
		</Badge>
		<p class="mt-1 truncate text-xs text-muted-foreground">
			{#if movement.source?.kind === 'stock_adjustment'}
				<span
					class="rounded-sm font-mono font-medium text-primary underline-offset-2 group-hover:underline"
				>
					{formatDocNumber('stock_adjustment', movement.source.doc_number) ??
						t('stockAdjustments.documentTitle')}
				</span>
				<span> · </span>
			{/if}
			{movement.note ?? t('common.none')}
		</p>
	</div>
	<div class="shrink-0 text-right">
		<p class="tabular-nums text-sm font-medium" class:text-destructive={isOut(movement)}>
			{movement.signed_quantity}
		</p>
		<p class="text-[10px] text-muted-foreground">
			{formatDateTime(movement.created_at)}{#if movement.operator} · {movement.operator.display_name}{/if}
		</p>
	</div>
{/snippet}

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

					<div class="grid gap-2">
						<Label for="barcode">{t('products.barcode')}</Label>
						<Input
							id="barcode"
							bind:value={form.barcode}
							maxlength={64}
							placeholder={t('common.optional')}
						/>
					</div>

					<div class="grid gap-2">
						<Label for="category">{t('categories.category')}</Label>
						<!-- Both products and services may belong to a category. Active categories
						     are offered, plus the item's current one even if deactivated. -->
						<Select.Root
							type="single"
							value={form.category_id}
							onValueChange={editCategory}
						>
							<Select.Trigger id="category" class="w-full">
								{categoryLabel(form.category_id)}
							</Select.Trigger>
							<Select.Content>
								<Select.Item value={NO_CATEGORY} label={t('categories.noCategory')} />
								{#each categoryOptions as option (option.id)}
									<Select.Item value={option.id} label={categoryLabel(option.id)} />
								{/each}
							</Select.Content>
						</Select.Root>
					</div>

					<div class="grid gap-2">
						<Label for="unit">{t('units.unit')}</Label>
						<!-- Products and services both carry a unit (a service's is display
						     only). There is no empty choice: a product always has one, so
						     the selection is never cleared to `null`. Active units are
						     offered, plus the item's current one even if deactivated. -->
						<Select.Root type="single" value={form.unit_id} onValueChange={editUnit}>
							<Select.Trigger id="unit" class="w-full">
								{unitLabel(form.unit_id)}
							</Select.Trigger>
							<Select.Content>
								{#each unitOptions as option (option.id)}
									<Select.Item value={option.id} label={unitLabel(option.id)} />
								{/each}
							</Select.Content>
						</Select.Root>
					</div>

					{#if form.kind !== 'service'}
						<div class="grid gap-2">
							<Label for="group">{t('productGroups.group')}</Label>
							<!-- Only an active group can receive variants; the one the product
							     already belongs to stays listed even when it was deactivated. -->
							<Select.Root
								type="single"
								value={form.group_id}
								onValueChange={editGroup}
							>
								<Select.Trigger id="group" class="w-full">
									{groupLabel(form.group_id)}
								</Select.Trigger>
								<Select.Content>
									<Select.Item value={NO_GROUP} label={t('productGroups.noGroup')} />
									{#each groupOptions as option (option.id)}
										<Select.Item value={option.id} label={groupLabel(option.id)} />
									{/each}
								</Select.Content>
							</Select.Root>
						</div>
					{:else}
						<p class="text-xs text-muted-foreground">{t('productGroups.servicesNoGroup')}</p>
					{/if}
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
						<div class="grid grid-cols-2 gap-3">
							<div class="grid gap-2">
								<Label for="min_stock"
									>{selectedUnitName
										? t('products.minStockWithUnit', { unit: selectedUnitName })
										: t('products.minStock')}</Label
								>
								<Input
									id="min_stock"
									bind:value={form.min_stock}
									inputmode="decimal"
									placeholder={creating
										? t('products.optionalMinStock')
										: t('products.stockBoundsPlaceholder')}
								/>
							</div>
							<div class="grid gap-2">
								<Label for="max_stock"
									>{selectedUnitName
										? t('products.maxStockWithUnit', { unit: selectedUnitName })
										: t('products.maxStock')}</Label
								>
								<Input
									id="max_stock"
									bind:value={form.max_stock}
									inputmode="decimal"
									placeholder={creating
										? t('products.optionalMaxStock')
										: t('products.stockBoundsPlaceholder')}
								/>
							</div>
						</div>
						<p class="text-xs text-muted-foreground">{t('products.stockBoundsHint')}</p>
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

				{#if pendingGroupSync !== null}
					<!-- One block, one Confirm button: the server has one consent flag, so
					     a save that changes several values is still one consent. The copy names
					     every policy it rewrites in cost -> price -> category order. -->
					{@const syncCopy = pendingSyncCopy(pendingGroupSync)}
					<div class="rounded-lg border border-destructive/40 bg-destructive/5 p-3" role="alert">
						<p class="text-sm font-medium">{syncCopy.title}</p>
						<p class="mt-1 text-xs">{syncCopy.warning}</p>
						<div class="mt-2.5 flex justify-end gap-2">
							<Button
								type="button"
								variant="ghost"
								size="sm"
								onclick={() => (pendingGroupSync = null)}>{t('common.cancel')}</Button
							>
							<Button
								type="button"
								variant="destructive"
								size="sm"
								disabled={saving}
								onclick={() => saveEdit(true)}
							>
								{t('productGroups.syncConfirm')}
							</Button>
						</div>
					</div>
				{/if}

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
								<div class="min-w-0">
									<dt class="text-[11px] text-muted-foreground">{t('products.barcode')}</dt>
									<dd class="truncate font-mono">{product.barcode ?? t('common.none')}</dd>
								</div>
							</dl>
						</div>

						<div class="border-t border-border pt-2.5">
							<h3 class="mb-1 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
								{t('categories.category')}
							</h3>
							{#if product.category}
								<p class="text-xs font-medium">{product.category.name}</p>
							{:else}
								<p class="text-xs text-muted-foreground">{t('categories.noCategory')}</p>
							{/if}
						</div>

						<div class="border-t border-border pt-2.5">
							<h3 class="mb-1 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
								{t('units.unit')}
							</h3>
							{#if product.unit}
								<p class="text-xs font-medium">{product.unit.name}</p>
							{:else}
								<p class="text-xs text-muted-foreground">{t('common.none')}</p>
							{/if}
						</div>

						<div class="border-t border-border pt-2.5">
							<h3 class="mb-1 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
								{t('productGroups.group')}
							</h3>
							{#if product.group}
								<p class="flex flex-wrap items-center gap-1.5 text-xs">
									<span class="font-medium">{product.group.name}</span>
									<Badge variant={product.group.share_cost ? 'outline' : 'secondary'}>
										{product.group.share_cost
											? t('productGroups.costShared')
											: t('productGroups.costIndependent')}
									</Badge>
									<Badge variant={product.group.share_price ? 'outline' : 'secondary'}>
										{product.group.share_price
											? t('productGroups.priceShared')
											: t('productGroups.priceIndependent')}
									</Badge>
									<Badge variant={product.group.share_category ? 'outline' : 'secondary'}>
										{product.group.share_category
											? t('productGroups.categoryShared')
											: t('productGroups.categoryIndependent')}
									</Badge>
								</p>
							{:else}
								<p class="text-xs text-muted-foreground">
									{product.kind === 'service'
										? t('productGroups.servicesNoGroup')
										: t('productGroups.noGroup')}
								</p>
							{/if}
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
									<dt class="text-[11px] text-muted-foreground"
										>{product.unit
											? t('products.minStockWithUnit', { unit: product.unit.name })
											: t('products.minStock')}</dt
										>
									<dd class="truncate tabular-nums">{product.min_stock ?? t('common.none')}</dd>
								</div>
								<div class="min-w-0">
									<dt class="text-[11px] text-muted-foreground"
										>{product.unit
											? t('products.maxStockWithUnit', { unit: product.unit.name })
											: t('products.maxStock')}</dt
										>
									<dd class="truncate tabular-nums">{product.max_stock ?? t('common.none')}</dd>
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

			{#if product.group}
				<section class="grid gap-3 px-4 pb-6">
					<h2 class="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
						{t('productGroups.variants')}
					</h2>
					{#if variantsFailed}
						<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
							{t('common.serverUnreachable')}
						</div>
					{:else if groupMembers === null}
						<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
							{t('productGroups.loadingVariants')}
						</div>
					{:else if siblings.length === 0}
						<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
							{t('productGroups.onlyVariant')}
						</div>
					{:else}
						<ul
							class="divide-y divide-border overflow-hidden rounded-lg border border-border bg-muted/20"
						>
							{#each siblings as sibling (sibling.id)}
								<li>
									<!-- A real button so the sibling is reachable by keyboard; the page
									     opens it through the same `?id`, so Back returns here. -->
									<button
										type="button"
										class="flex w-full items-start justify-between gap-3 px-3 py-2 text-left hover:bg-muted/50"
										aria-label={t('productGroups.openVariant', { name: sibling.name })}
										onclick={() => onOpenProduct(sibling.id)}
									>
										<span class="min-w-0">
											<span class="block truncate text-sm font-medium">{sibling.name}</span>
											<span class="block truncate text-[11px] text-muted-foreground">
												{sibling.sku ?? t('common.none')}
											</span>
										</span>
										<span class="shrink-0 text-right text-[11px] text-muted-foreground">
											<span class="block tabular-nums font-medium text-foreground">
												{formatMoney(sibling.price)}
											</span>
											<span class="block tabular-nums">
												{t('common.stock')}: {stockOf(sibling)}
											</span>
										</span>
									</button>
								</li>
							{/each}
						</ul>
					{/if}
				</section>
			{/if}

			{#if product.kind === 'product'}
				<section class="grid gap-3 px-4 pb-6">
					<h2 class="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
						{t('products.supplierCosts')}
					</h2>
					{#if preferredError}
						<p
							role="alert"
							class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive"
						>
							{preferredError}
						</p>
					{/if}
					{#if supplierCostsFailed}
						<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
							{t('common.serverUnreachable')}
						</div>
					{:else if supplierCosts === null}
						<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
							{t('products.loadingSupplierCosts')}
						</div>
					{:else if supplierCosts.length === 0}
						<div class="rounded-lg border border-border p-6 text-center text-sm text-muted-foreground">
							{t('products.noSupplierCosts')}
						</div>
					{:else}
						<div class="overflow-x-auto rounded-lg border border-border bg-muted/20">
							<Table>
								<TableHeader>
									<TableRow>
										<TableHead>{t('products.supplierCostColumn')}</TableHead>
										<TableHead class="text-right">{t('products.previousCost')}</TableHead>
										<TableHead class="text-right">{t('products.currentCost')}</TableHead>
										<TableHead class="text-right">{t('products.costChange')}</TableHead>
										<TableHead class="text-right">{t('products.costUpdatedAt')}</TableHead>
										<TableHead class="text-right">{t('common.actions')}</TableHead>
									</TableRow>
								</TableHeader>
								<TableBody>
									{#each supplierCosts as row (row.supplier_id)}
										<TableRow>
											<TableCell class="font-medium">
												<div class="flex flex-wrap items-center gap-1.5">
													<span>{row.supplier_name}</span>
													{#if !row.supplier_is_active}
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
													disabled={preferredSavingSupplierId !== null}
													aria-label={t(
														row.is_preferred
															? 'products.unsetPreferredAria'
															: 'products.setPreferredAria',
														{ supplier: row.supplier_name }
													)}
													onclick={() => togglePreferredSupplier(row)}
												>
													{preferredSavingSupplierId === row.supplier_id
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
			{/if}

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
							{@const source = movement.source ?? null}
							{@const stockAdjustment =
								source?.kind === 'stock_adjustment' ? source : null}
							<li>
								{#if stockAdjustment}
									{@const docNumber =
										formatDocNumber('stock_adjustment', stockAdjustment.doc_number) ??
										t('stockAdjustments.documentTitle')}
									<a
										href={`/operations/adjustments?id=${encodeURIComponent(stockAdjustment.id)}`}
										class="group flex w-full items-start justify-between gap-2 px-3 py-2 text-left transition-colors hover:bg-muted/50 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none focus-visible:ring-inset"
										aria-label={t('stockAdjustments.openDocument', { docNumber })}
										title={t('stockAdjustments.openDocument', { docNumber })}
									>
										{@render movementContent(movement)}
									</a>
								{:else if source}
									<button
										type="button"
										class="flex w-full items-start justify-between gap-2 px-3 py-2 text-left transition-colors hover:bg-muted/50 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none focus-visible:ring-inset"
										aria-label={t('products.openDocument')}
										title={t('products.openDocument')}
										onclick={() => (inspectedSource = source)}
									>
										{@render movementContent(movement)}
									</button>
								{:else}
									<div class="flex items-start justify-between gap-2 px-3 py-2">
										{@render movementContent(movement)}
									</div>
								{/if}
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

<!-- The movement already lives inside this drawer, so its document opens in a
     modal window instead of a second drawer. -->
<Dialog open={inspectedSource !== null} onOpenChange={(open) => !open && (inspectedSource = null)}>
	<DialogContent class="max-h-[85vh] gap-0 overflow-y-auto p-0 sm:max-w-xl" data-slot="movement-document-dialog">
		{#if inspectedSource}
			<MovementDocumentDetail source={inspectedSource} />
		{/if}
	</DialogContent>
</Dialog>
