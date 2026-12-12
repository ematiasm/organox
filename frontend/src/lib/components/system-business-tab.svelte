<script lang="ts">
	import { toast } from 'svelte-sonner';
	import {
		api,
		ApiError,
		type BusinessProfile,
		type UpdateBusinessProfileRequest
	} from '$lib/api/client';
	import {
		BUSINESS_FIELDS,
		businessPatchFromValues,
		businessValuesFromProfile,
		emptyBusinessValues,
		type BusinessValues
	} from '$lib/business-profile-fields.ts';
	import BusinessProfileFields from '$lib/components/business-profile-fields.svelte';
	import { Button } from '$lib/components/ui/button';
	import { t } from '$lib/i18n/index.svelte.ts';

	interface Props {
		profile: BusinessProfile;
		onSaved?: (next: BusinessProfile) => void;
	}

	let { profile, onSaved }: Props = $props();

	let saved = $state<BusinessValues>(emptyBusinessValues());
	let values = $state<BusinessValues>(emptyBusinessValues());
	let saving = $state(false);
	let error = $state<string | null>(null);

	function syncFrom(next: BusinessProfile) {
		const snapshot = businessValuesFromProfile(next);
		saved = snapshot;
		values = { ...snapshot };
	}

	// Sync local form state whenever the server snapshot changes (initial mount or reload).
	$effect(() => {
		const next = businessValuesFromProfile(profile);
		if (BUSINESS_FIELDS.some((field) => next[field.key] !== saved[field.key])) {
			saved = next;
			values = { ...next };
		}
	});

	let dirty = $derived(
		BUSINESS_FIELDS.some((field) => values[field.key] !== saved[field.key])
	);

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (!dirty || saving) return;

		error = null;
		saving = true;
		try {
			// Only dirty fields travel: omitted keeps the stored value, while a
			// blank dirty field sends `null` so the server clears it.
			const patch = businessPatchFromValues(saved, values);
			// The patch is built by field key; those keys are exactly the request's fields.
			const updated = await api.updateBusinessProfile(patch as UpdateBusinessProfileRequest);
			syncFrom(updated);
			toast.success(t('system.business.saved'));
			onSaved?.(updated);
		} catch (err) {
			if (err instanceof ApiError) {
				error = err.problem?.detail ?? t('system.business.saveFailed');
			} else {
				error = t('system.business.saveFailed');
			}
		} finally {
			saving = false;
		}
	}
</script>

<section class="max-w-lg rounded-lg border border-border bg-card p-6">
	<h2 class="text-base font-semibold tracking-tight">{t('system.business.title')}</h2>
	<p class="mt-1 mb-5 text-sm text-muted-foreground">
		{t('system.business.description')}
	</p>

	{#if error}
		<p
			role="alert"
			class="mb-4 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
		>
			{error}
		</p>
	{/if}

	<form onsubmit={submit} class="flex flex-col gap-6">
		<BusinessProfileFields bind:values disabled={saving} />

		<div class="flex justify-end">
			<Button type="submit" disabled={saving || !dirty}>
				{saving ? t('system.business.saving') : t('system.business.save')}
			</Button>
		</div>
	</form>
</section>
