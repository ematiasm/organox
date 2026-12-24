<script lang="ts">
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { api, ApiError, type OrderSupplierFallback } from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import type { MessagesKey } from '$lib/i18n/en.ts';
	import { t } from '$lib/i18n/index.svelte.ts';
	import { setAppSettings } from '$lib/settings.svelte.ts';

	let { data } = $props();

	// The policy lives in the owner-only store settings: managers do not see
	// the nav item, and a direct visit explains why instead of offering a
	// form whose save would be rejected. The server enforces it regardless.
	const isOwner = $derived(data.user.role === 'owner');

	const FALLBACK_OPTIONS: {
		value: OrderSupplierFallback;
		labelKey: MessagesKey;
		descriptionKey: MessagesKey;
	}[] = [
		{
			value: 'last_supplier',
			labelKey: 'ordersSettings.modes.lastSupplier',
			descriptionKey: 'ordersSettings.modes.lastSupplierHint'
		},
		{
			value: 'lowest_cost',
			labelKey: 'ordersSettings.modes.lowestCost',
			descriptionKey: 'ordersSettings.modes.lowestCostHint'
		},
		{
			value: 'manual',
			labelKey: 'ordersSettings.modes.manual',
			descriptionKey: 'ordersSettings.modes.manualHint'
		}
	];

	let saved = $state(untrack(() => data.settings.order_supplier_fallback));
	let selected = $state<OrderSupplierFallback>(
		untrack(() => data.settings.order_supplier_fallback)
	);
	let saving = $state(false);
	let error = $state<string | null>(null);

	let dirty = $derived(selected !== saved);

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (!dirty || saving) return;

		error = null;
		saving = true;
		try {
			const updated = await api.updateSettings({
				order_supplier_fallback: selected
			});
			saved = updated.order_supplier_fallback;
			selected = updated.order_supplier_fallback;
			setAppSettings(updated);
			toast.success(t('ordersSettings.saved'));
		} catch (err) {
			if (err instanceof ApiError) {
				error = err.problem?.detail ?? t('ordersSettings.saveFailed');
			} else {
				error = t('ordersSettings.saveFailed');
			}
		} finally {
			saving = false;
		}
	}
</script>

<h1 class="text-xl font-semibold tracking-tight">{t('ordersSettings.title')}</h1>
<p class="mt-1 mb-5 text-sm text-muted-foreground">
	{t('ordersSettings.description')}
</p>

{#if !isOwner}
	<p class="text-sm text-muted-foreground">{t('ordersSettings.ownerOnly')}</p>
{:else}
	<section class="max-w-lg rounded-lg border border-border bg-card p-6">
		<fieldset>
			<legend class="text-base font-semibold tracking-tight">
				{t('ordersSettings.fallbackTitle')}
			</legend>
			<p class="mt-1 mb-5 text-sm text-muted-foreground">
				{t('ordersSettings.fallbackHint')}
			</p>

			{#if error}
				<p
					role="alert"
					class="mb-4 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
				>
					{error}
				</p>
			{/if}

			<form onsubmit={submit} class="flex flex-col gap-4">
				<div class="grid gap-2">
					{#each FALLBACK_OPTIONS as option (option.value)}
						<label
							class="flex cursor-pointer items-start gap-3 rounded-md border border-border p-3 has-checked:border-primary has-checked:bg-muted/40"
						>
							<input
								type="radio"
								name="order_supplier_fallback"
								value={option.value}
								bind:group={selected}
								disabled={saving}
								class="mt-0.5 size-4 accent-primary"
							/>
							<span class="grid gap-0.5">
								<span class="text-sm font-medium">{t(option.labelKey)}</span>
								<span class="text-xs text-muted-foreground">{t(option.descriptionKey)}</span>
							</span>
						</label>
					{/each}
				</div>

				<div class="mt-2 flex justify-end">
					<Button type="submit" disabled={saving || !dirty}>
						{saving ? t('ordersSettings.saving') : t('ordersSettings.save')}
					</Button>
				</div>
			</form>
		</fieldset>
	</section>
{/if}
