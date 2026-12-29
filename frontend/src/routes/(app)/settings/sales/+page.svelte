<script lang="ts">
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import {
		api,
		ApiError,
		type UnpaidSalePriceUpdateDirection,
		type UnpaidSalePriceUpdateTiming
	} from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import type { MessagesKey } from '$lib/i18n/en.ts';
	import { t } from '$lib/i18n/index.svelte.ts';
	import { setAppSettings } from '$lib/settings.svelte.ts';

	let { data } = $props();

	// The policy lives in the owner-only store settings: managers do not see
	// the nav item, and a direct visit explains why instead of offering a
	// form whose save would be rejected. The server enforces it regardless.
	const isOwner = $derived(data.user.role === 'owner');

	// --- Allow sales without stock ---
	let savedStock = $state(untrack(() => data.settings.allow_out_of_stock_sales));
	let allowOutOfStock = $state(untrack(() => data.settings.allow_out_of_stock_sales));
	let savingStock = $state(false);
	let stockError = $state<string | null>(null);

	let stockDirty = $derived(allowOutOfStock !== savedStock);

	async function submitStock(event: SubmitEvent) {
		event.preventDefault();
		if (!stockDirty || savingStock) return;

		stockError = null;
		savingStock = true;
		try {
			const updated = await api.updateSettings({
				allow_out_of_stock_sales: allowOutOfStock
			});
			savedStock = updated.allow_out_of_stock_sales;
			allowOutOfStock = updated.allow_out_of_stock_sales;
			setAppSettings(updated);
			toast.success(t('salesSettings.saved'));
		} catch (err) {
			if (err instanceof ApiError) {
				stockError = err.problem?.detail ?? t('salesSettings.saveFailed');
			} else {
				stockError = t('salesSettings.saveFailed');
			}
		} finally {
			savingStock = false;
		}
	}

	// --- Unpaid sale price updates ---
	const TIMING_OPTIONS: {
		value: UnpaidSalePriceUpdateTiming;
		labelKey: MessagesKey;
		hintKey: MessagesKey;
	}[] = [
		{
			value: 'immediately',
			labelKey: 'salesSettings.unpaidPriceUpdates.timingImmediately',
			hintKey: 'salesSettings.unpaidPriceUpdates.timingImmediatelyHint'
		},
		{
			value: 'after_due_date',
			labelKey: 'salesSettings.unpaidPriceUpdates.timingAfterDueDate',
			hintKey: 'salesSettings.unpaidPriceUpdates.timingAfterDueDateHint'
		}
	];

	const DIRECTION_OPTIONS: {
		value: UnpaidSalePriceUpdateDirection;
		labelKey: MessagesKey;
		hintKey: MessagesKey;
	}[] = [
		{
			value: 'up_only',
			labelKey: 'salesSettings.unpaidPriceUpdates.directionUpOnly',
			hintKey: 'salesSettings.unpaidPriceUpdates.directionUpOnlyHint'
		},
		{
			value: 'both',
			labelKey: 'salesSettings.unpaidPriceUpdates.directionBoth',
			hintKey: 'salesSettings.unpaidPriceUpdates.directionBothHint'
		}
	];

	let savedPrice = $state(
		untrack(() => ({
			enabled: data.settings.unpaid_sale_price_update_enabled,
			timing: data.settings.unpaid_sale_price_update_timing,
			direction: data.settings.unpaid_sale_price_update_direction,
			allowWaive: data.settings.unpaid_sale_price_update_allow_waive
		}))
	);
	let priceEnabled = $state(
		untrack(() => data.settings.unpaid_sale_price_update_enabled)
	);
	let priceTiming = $state<UnpaidSalePriceUpdateTiming>(
		untrack(() => data.settings.unpaid_sale_price_update_timing)
	);
	let priceDirection = $state<UnpaidSalePriceUpdateDirection>(
		untrack(() => data.settings.unpaid_sale_price_update_direction)
	);
	let priceAllowWaive = $state(
		untrack(() => data.settings.unpaid_sale_price_update_allow_waive)
	);
	let savingPrice = $state(false);
	let priceError = $state<string | null>(null);

	let priceDirty = $derived(
		priceEnabled !== savedPrice.enabled ||
			priceTiming !== savedPrice.timing ||
			priceDirection !== savedPrice.direction ||
			priceAllowWaive !== savedPrice.allowWaive
	);

	async function submitPrice(event: SubmitEvent) {
		event.preventDefault();
		if (!priceDirty || savingPrice) return;

		priceError = null;
		savingPrice = true;
		try {
			const updated = await api.updateSettings({
				unpaid_sale_price_update_enabled: priceEnabled,
				unpaid_sale_price_update_timing: priceTiming,
				unpaid_sale_price_update_direction: priceDirection,
				unpaid_sale_price_update_allow_waive: priceAllowWaive
			});
			savedPrice = {
				enabled: updated.unpaid_sale_price_update_enabled,
				timing: updated.unpaid_sale_price_update_timing,
				direction: updated.unpaid_sale_price_update_direction,
				allowWaive: updated.unpaid_sale_price_update_allow_waive
			};
			priceEnabled = updated.unpaid_sale_price_update_enabled;
			priceTiming = updated.unpaid_sale_price_update_timing;
			priceDirection = updated.unpaid_sale_price_update_direction;
			priceAllowWaive = updated.unpaid_sale_price_update_allow_waive;
			setAppSettings(updated);
			toast.success(t('salesSettings.unpaidPriceUpdates.saved'));
		} catch (err) {
			if (err instanceof ApiError) {
				priceError =
					err.problem?.detail ?? t('salesSettings.unpaidPriceUpdates.saveFailed');
			} else {
				priceError = t('salesSettings.unpaidPriceUpdates.saveFailed');
			}
		} finally {
			savingPrice = false;
		}
	}
</script>

<h1 class="text-xl font-semibold tracking-tight">{t('salesSettings.title')}</h1>
<p class="mt-1 mb-5 text-sm text-muted-foreground">
	{t('salesSettings.description')}
</p>

{#if !isOwner}
	<p class="text-sm text-muted-foreground">{t('salesSettings.ownerOnly')}</p>
{:else}
	<div class="grid max-w-lg gap-5">
		<section class="rounded-lg border border-border bg-card p-6">
			<h2 class="text-base font-semibold tracking-tight">
				{t('salesSettings.allowOutOfStock')}
			</h2>
			<p class="mt-1 mb-5 text-sm text-muted-foreground">
				{t('salesSettings.allowOutOfStockHint')}
			</p>

			{#if stockError}
				<p
					role="alert"
					class="mb-4 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
				>
					{stockError}
				</p>
			{/if}

			<form onsubmit={submitStock} class="flex flex-col gap-4">
				<label class="flex items-center gap-2 text-sm">
					<input
						type="checkbox"
						class="size-4 accent-primary"
						bind:checked={allowOutOfStock}
						disabled={savingStock}
					/>
					{t('salesSettings.allowOutOfStock')}
				</label>

				<div class="mt-2 flex justify-end">
					<Button type="submit" disabled={savingStock || !stockDirty}>
						{savingStock ? t('salesSettings.saving') : t('salesSettings.save')}
					</Button>
				</div>
			</form>
		</section>

		<section class="rounded-lg border border-border bg-card p-6">
			<h2 class="text-base font-semibold tracking-tight">
				{t('salesSettings.unpaidPriceUpdates.title')}
			</h2>
			<p class="mt-1 mb-5 text-sm text-muted-foreground">
				{t('salesSettings.unpaidPriceUpdates.description')}
			</p>

			{#if priceError}
				<p
					role="alert"
					class="mb-4 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
				>
					{priceError}
				</p>
			{/if}

			<form onsubmit={submitPrice} class="flex flex-col gap-5">
				<label class="flex items-start gap-2 text-sm">
					<input
						type="checkbox"
						class="mt-0.5 size-4 accent-primary"
						bind:checked={priceEnabled}
						disabled={savingPrice}
					/>
					<span class="grid gap-0.5">
						<span class="font-medium">{t('salesSettings.unpaidPriceUpdates.enabled')}</span>
						<span class="text-xs text-muted-foreground">
							{t('salesSettings.unpaidPriceUpdates.enabledHint')}
						</span>
					</span>
				</label>

				<div
					class={priceEnabled ? 'grid gap-5' : 'grid gap-5 opacity-60'}
					aria-disabled={!priceEnabled}
				>
					{#if !priceEnabled}
						<p class="text-xs text-muted-foreground">
							{t('salesSettings.unpaidPriceUpdates.disabledOptions')}
						</p>
					{/if}

					<fieldset class="grid gap-2" disabled={savingPrice || !priceEnabled}>
						<legend class="text-sm font-medium">
							{t('salesSettings.unpaidPriceUpdates.timing')}
						</legend>
						<p class="mb-1 text-xs text-muted-foreground">
							{t('salesSettings.unpaidPriceUpdates.timingHint')}
						</p>
						{#each TIMING_OPTIONS as option (option.value)}
							<label
								class="flex cursor-pointer items-start gap-3 rounded-md border border-border p-3 has-checked:border-primary has-checked:bg-muted/40"
							>
								<input
									type="radio"
									name="unpaid_sale_price_update_timing"
									value={option.value}
									bind:group={priceTiming}
									disabled={savingPrice || !priceEnabled}
									class="mt-0.5 size-4 accent-primary"
								/>
								<span class="grid gap-0.5">
									<span class="text-sm font-medium">{t(option.labelKey)}</span>
									<span class="text-xs text-muted-foreground">{t(option.hintKey)}</span>
								</span>
							</label>
						{/each}
					</fieldset>

					<fieldset class="grid gap-2" disabled={savingPrice || !priceEnabled}>
						<legend class="text-sm font-medium">
							{t('salesSettings.unpaidPriceUpdates.direction')}
						</legend>
						<p class="mb-1 text-xs text-muted-foreground">
							{t('salesSettings.unpaidPriceUpdates.directionHint')}
						</p>
						{#each DIRECTION_OPTIONS as option (option.value)}
							<label
								class="flex cursor-pointer items-start gap-3 rounded-md border border-border p-3 has-checked:border-primary has-checked:bg-muted/40"
							>
								<input
									type="radio"
									name="unpaid_sale_price_update_direction"
									value={option.value}
									bind:group={priceDirection}
									disabled={savingPrice || !priceEnabled}
									class="mt-0.5 size-4 accent-primary"
								/>
								<span class="grid gap-0.5">
									<span class="text-sm font-medium">{t(option.labelKey)}</span>
									<span class="text-xs text-muted-foreground">{t(option.hintKey)}</span>
								</span>
							</label>
						{/each}
					</fieldset>

					<label class="flex items-start gap-2 text-sm">
						<input
							type="checkbox"
							class="mt-0.5 size-4 accent-primary"
							bind:checked={priceAllowWaive}
							disabled={savingPrice || !priceEnabled}
						/>
						<span class="grid gap-0.5">
							<span class="font-medium">
								{t('salesSettings.unpaidPriceUpdates.allowWaive')}
							</span>
							<span class="text-xs text-muted-foreground">
								{t('salesSettings.unpaidPriceUpdates.allowWaiveHint')}
							</span>
						</span>
					</label>
				</div>

				<div class="mt-2 flex justify-end">
					<Button type="submit" disabled={savingPrice || !priceDirty}>
						{savingPrice
							? t('salesSettings.unpaidPriceUpdates.saving')
							: t('salesSettings.unpaidPriceUpdates.save')}
					</Button>
				</div>
			</form>
		</section>
	</div>
{/if}
