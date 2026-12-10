<script lang="ts">
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { api, ApiError } from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import { t } from '$lib/i18n/index.svelte.ts';
	import { setAppSettings } from '$lib/settings.svelte.ts';

	let { data } = $props();

	// The policy lives in the owner-only store settings: managers do not see
	// the nav item, and a direct visit explains why instead of offering a
	// form whose save would be rejected. The server enforces it regardless.
	const isOwner = $derived(data.user.role === 'owner');

	let saved = $state(untrack(() => data.settings.allow_out_of_stock_sales));
	let allowOutOfStock = $state(untrack(() => data.settings.allow_out_of_stock_sales));
	let saving = $state(false);
	let error = $state<string | null>(null);

	let dirty = $derived(allowOutOfStock !== saved);

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (!dirty || saving) return;

		error = null;
		saving = true;
		try {
			const updated = await api.updateSettings({
				allow_out_of_stock_sales: allowOutOfStock
			});
			saved = updated.allow_out_of_stock_sales;
			allowOutOfStock = updated.allow_out_of_stock_sales;
			setAppSettings(updated);
			toast.success(t('salesSettings.saved'));
		} catch (err) {
			if (err instanceof ApiError) {
				error = err.problem?.detail ?? t('salesSettings.saveFailed');
			} else {
				error = t('salesSettings.saveFailed');
			}
		} finally {
			saving = false;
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
	<section class="max-w-lg rounded-lg border border-border bg-card p-6">
		<h2 class="text-base font-semibold tracking-tight">{t('salesSettings.allowOutOfStock')}</h2>
		<p class="mt-1 mb-5 text-sm text-muted-foreground">
			{t('salesSettings.allowOutOfStockHint')}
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
			<label class="flex items-center gap-2 text-sm">
				<input
					type="checkbox"
					class="size-4 accent-primary"
					bind:checked={allowOutOfStock}
					disabled={saving}
				/>
				{t('salesSettings.allowOutOfStock')}
			</label>

			<div class="mt-2 flex justify-end">
				<Button type="submit" disabled={saving || !dirty}>
					{saving ? t('salesSettings.saving') : t('salesSettings.save')}
				</Button>
			</div>
		</form>
	</section>
{/if}
