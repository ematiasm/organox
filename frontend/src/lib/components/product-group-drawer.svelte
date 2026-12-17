<script lang="ts">
	import { api, ApiError, type Category, type ProductGroup } from '$lib/api/client';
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
	import { normalizeDecimalInput } from '$lib/money';
	import { t } from '$lib/i18n/index.svelte.ts';

	/** The select value for "name no unifying category": the members keep theirs. */
	const NO_UNIFYING = 'none';

	let {
		open,
		group,
		onClose,
		onSaved
	}: {
		/** The drawer is URL state of the groups panel: Back closes it and a link to a
		 * group is shareable, exactly like the product, supplier and customer drawers. */
		open: boolean;
		/** `null` creates a group; a row edits that one. */
		group: ProductGroup | null;
		onClose: () => void;
		/** A write landed: the page invalidates its load data. */
		onSaved: () => Promise<void>;
	} = $props();

	let name = $state('');
	let description = $state('');
	let shareCost = $state(false);
	let sharePrice = $state(false);
	let shareCategory = $state(false);
	let isActive = $state(true);
	/** The optional unifying cost: only meaningful while the policy is on. */
	let cost = $state('');
	/** The optional unifying sale price: only meaningful while the policy is on. */
	let price = $state('');
	/** The optional unifying category: only meaningful while that policy is on. */
	let categoryId = $state(NO_UNIFYING);
	/** The categories the selector offers: active ones only, since a group cannot
	 * hand an inactive category to its members. */
	let categories = $state<Category[]>([]);
	let categoriesError = $state<string | null>(null);
	let saving = $state(false);
	let formError = $state<string | null>(null);

	// Never carry a previous attempt (or its error) into the next open.
	$effect(() => {
		open && group?.id;
		if (!open) return;
		name = group?.name ?? '';
		description = group?.description ?? '';
		shareCost = group?.share_cost ?? false;
		sharePrice = group?.share_price ?? false;
		shareCategory = group?.share_category ?? false;
		isActive = group?.is_active ?? true;
		cost = '';
		price = '';
		categoryId = NO_UNIFYING;
		formError = null;
	});

	// The unifying candidate is chosen from the active categories. The drawer owns
	// the fetch because the groups panel does not: nothing else in it names a
	// category. Only the edit mode asks for one (a new group has no members to
	// unify, so the field is hidden and nothing is sent), and every open reloads
	// the list: a category created or deactivated elsewhere must reach this
	// selector, since a deactivated one left in it answers 422 on save.
	$effect(() => {
		if (!open || !group) return;
		categoriesError = null;
		// Drop the previous list while the reload is in flight: the stale entry is
		// exactly what the operator must not pick.
		categories = [];
		let cancelled = false;
		api
			.listCategories({ limit: 200 })
			.then((list) => {
				if (!cancelled) categories = list.items.filter((category) => category.is_active);
			})
			.catch(() => {
				if (!cancelled) categoriesError = t('productGroups.categoriesLoadFailed');
			});
		return () => {
			cancelled = true;
		};
	});

	/** The server is the only validator; its `problem.detail` is the message. */
	function failure(error: unknown): string {
		if (error instanceof ApiError) {
			return error.problem?.detail ?? t('common.serverRejected', { status: error.status });
		}
		return t('common.serverUnreachable');
	}

	/**
	 * The unifying cost the request names, canonicalized to a dot decimal.
	 *
	 * Empty means "no cost": the group keeps the cost its members already agree
	 * on, and the server answers 422 when they do not agree. `null` means the
	 * operator typed something that is not a two-decimal amount, so nothing is
	 * sent. A cost never travels with the policy off: that pair is a 422. A new
	 * group has no members to unify, so it never travels either.
	 */
	function unifyingCost(): string | undefined | null {
		if (!group) return undefined;
		if (!shareCost || !cost.trim()) return undefined;
		const normalized = normalizeDecimalInput(cost, 2);
		if (normalized === null) {
			formError = t('validation.decimal', { decimals: 2 });
			return null;
		}
		return normalized;
	}

	/**
	 * The unifying sale price the request names, canonicalized to a dot decimal.
	 *
	 * Empty means "no price": the group keeps the price its members already agree
	 * on, and the server answers 422 when they do not agree. `null` means the
	 * operator typed something that is not a two-decimal amount, so nothing is
	 * sent. A price never travels with the policy off: that pair is a 422. A new
	 * group has no members to unify, so it never travels either.
	 */
	function unifyingPrice(): string | undefined | null {
		if (!group) return undefined;
		if (!sharePrice || !price.trim()) return undefined;
		const normalized = normalizeDecimalInput(price, 2);
		if (normalized === null) {
			formError = t('validation.decimal', { decimals: 2 });
			return null;
		}
		return normalized;
	}

	/**
	 * The unifying category the request names, or `undefined` for "no category".
	 *
	 * Empty means the group keeps the category its members already agree on, and
	 * the server answers 422 when they do not agree. A category never travels
	 * with the policy off: that pair is a 422, and a new group has no members to
	 * unify, so it never travels there either.
	 */
	function unifyingCategory(): string | undefined {
		if (!group) return undefined;
		if (!shareCategory || categoryId === NO_UNIFYING) return undefined;
		return categoryId;
	}

	async function submit() {
		formError = null;
		const parsedCost = unifyingCost();
		if (parsedCost === null) return;
		const parsedPrice = unifyingPrice();
		if (parsedPrice === null) return;
		const parsedCategory = unifyingCategory();
		saving = true;
		try {
			if (group) {
				await api.updateProductGroup(group.id, {
					name,
					description: description || undefined,
					share_cost: shareCost,
					share_price: sharePrice,
					share_category: shareCategory,
					is_active: isActive,
					...(parsedCost === undefined ? {} : { cost: parsedCost }),
					...(parsedPrice === undefined ? {} : { price: parsedPrice }),
					...(parsedCategory === undefined ? {} : { category_id: parsedCategory })
				});
			} else {
				// A new group has no members to unify, so it carries the policy alone.
				await api.createProductGroup({
					name,
					description: description || undefined,
					share_cost: shareCost,
					share_price: sharePrice,
					share_category: shareCategory
				});
			}
			await onSaved();
			onClose();
		} catch (error) {
			formError = failure(error);
		} finally {
			saving = false;
		}
	}
</script>

<Sheet {open} onOpenChange={(o) => !o && onClose()}>
	<SheetContent side="right" class="overflow-y-auto sm:max-w-md">
		<SheetHeader class="border-b border-border">
			<SheetTitle>{group ? t('productGroups.edit') : t('productGroups.new')}</SheetTitle>
			<SheetDescription>
				{group ? t('productGroups.editDescription') : t('productGroups.createDescription')}
			</SheetDescription>
		</SheetHeader>

		<form
			class="grid gap-4 px-4 pb-6"
			onsubmit={(event) => {
				event.preventDefault();
				submit();
			}}
		>
			<div class="grid gap-2">
				<Label for="group-name">{t('common.name')}</Label>
				<Input id="group-name" bind:value={name} required maxlength={200} />
			</div>

			<div class="grid gap-2">
				<Label for="group-description">{t('common.description')}</Label>
				<!-- Empty leaves the description as it is on edit (the API COALESCEs
				     rather than clearing) and omits it on create. -->
				<textarea
					id="group-description"
					bind:value={description}
					rows="3"
					placeholder={t('common.optional')}
					class="flex min-h-20 w-full rounded-md border border-input bg-transparent px-3 py-2
						text-sm shadow-xs placeholder:text-muted-foreground focus-visible:outline-none
						focus-visible:ring-2 focus-visible:ring-ring/50"
				></textarea>
			</div>

			<div class="grid gap-2">
				<label class="flex items-center gap-2 text-sm">
					<input
						type="checkbox"
						class="size-4 accent-primary"
						bind:checked={shareCost}
					/>
					{t('productGroups.shareCost')}
				</label>
				<p class="text-xs text-muted-foreground">{t('productGroups.shareCostHint')}</p>
			</div>

			{#if shareCost && group}
				<div class="grid gap-2">
					<Label for="group-cost">{t('productGroups.unifyingCost')}</Label>
					<Input
						id="group-cost"
						bind:value={cost}
						inputmode="decimal"
						placeholder={t('common.optional')}
					/>
					<p class="text-xs text-muted-foreground">{t('productGroups.unifyingCostHint')}</p>
				</div>
			{/if}

			<div class="grid gap-2">
				<label class="flex items-center gap-2 text-sm">
					<input
						type="checkbox"
						class="size-4 accent-primary"
						bind:checked={sharePrice}
					/>
					{t('productGroups.sharePrice')}
				</label>
				<p class="text-xs text-muted-foreground">{t('productGroups.sharePriceHint')}</p>
			</div>

			{#if sharePrice && group}
				<div class="grid gap-2">
					<Label for="group-price">{t('productGroups.unifyingPrice')}</Label>
					<Input
						id="group-price"
						bind:value={price}
						inputmode="decimal"
						placeholder={t('common.optional')}
					/>
					<p class="text-xs text-muted-foreground">{t('productGroups.unifyingPriceHint')}</p>
				</div>
			{/if}

			<div class="grid gap-2">
				<label class="flex items-center gap-2 text-sm">
					<input
						type="checkbox"
						class="size-4 accent-primary"
						bind:checked={shareCategory}
					/>
					{t('productGroups.shareCategory')}
				</label>
				<p class="text-xs text-muted-foreground">{t('productGroups.shareCategoryHint')}</p>
			</div>

			{#if shareCategory && group}
				<div class="grid gap-2">
					<Label for="group-category">{t('productGroups.unifyingCategory')}</Label>
					<!-- The group carries the policy, never the category: leaving this as
					     it is keeps whatever category its members already agree on. -->
					<Select.Root type="single" bind:value={categoryId}>
						<Select.Trigger id="group-category" class="w-full">
							{categoryId === NO_UNIFYING
								? t('productGroups.unifyingCategoryKeep')
								: (categories.find((category) => category.id === categoryId)?.name ??
									t('categories.noCategory'))}
						</Select.Trigger>
						<Select.Content>
							<Select.Item
								value={NO_UNIFYING}
								label={t('productGroups.unifyingCategoryKeep')}
							/>
							{#each categories as category (category.id)}
								<Select.Item value={category.id} label={category.name} />
							{/each}
						</Select.Content>
					</Select.Root>
					<p class="text-xs text-muted-foreground">{t('productGroups.unifyingCategoryHint')}</p>
				</div>
			{/if}

			{#if categoriesError}
				<!-- The selector is the only place a matching server category can be
				     chosen, so its failure is stated instead of hidden: without the list a
				     divergent group cannot be unified from here. -->
				<div
					class="rounded-lg border border-border p-3 text-center text-sm text-muted-foreground"
					role="alert"
				>
					{categoriesError}
				</div>
			{/if}

			{#if group}
				<div class="grid gap-2">
					<label class="flex items-center gap-2 text-sm">
						<input
							type="checkbox"
							class="size-4 accent-primary"
							bind:checked={isActive}
						/>
						{t('enums.active')}
					</label>
					<p class="text-xs text-muted-foreground">{t('productGroups.activeHint')}</p>
				</div>
			{/if}

			{#if formError}
				<p role="alert" class="text-sm text-destructive">{formError}</p>
			{/if}

			<div class="flex justify-end gap-2">
				<Button type="button" variant="outline" onclick={onClose}>{t('common.cancel')}</Button>
				<Button type="submit" disabled={saving}>
					{saving ? t('common.saving') : group ? t('common.save') : t('productGroups.create')}
				</Button>
			</div>
		</form>
	</SheetContent>
</Sheet>
