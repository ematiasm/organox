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
	import {
		BUSINESS_LOGO_ACCEPT,
		BUSINESS_LOGO_PATH,
		downscaleLogo,
		isAcceptedLogoType,
		notifyBusinessLogoChanged
	} from '$lib/business-logo.ts';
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

	// Logo state is independent of the text form: uploads apply immediately
	// (no Save click), and `logoVersion` busts the preview cache after one.
	let logoVersion = $state(0);
	let logoBusy = $state(false);
	let logoError = $state<string | null>(null);
	let logoBroken = $state(false);
	let logoSrc = $derived(`${BUSINESS_LOGO_PATH}?v=${logoVersion}`);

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

	// Re-read the profile after a logo change so `has_logo` (which drives the
	// preview and Remove button) matches the server. A refresh failure only
	// delays that sync to the next load; the logo operation already succeeded.
	async function refreshProfile() {
		try {
			const fresh = await api.getBusinessProfile();
			onSaved?.(fresh);
		} catch {
			// Intentionally swallowed: see the note above.
		}
	}

	function logoFailure(err: unknown): string {
		return err instanceof ApiError
			? (err.problem?.detail ?? t('system.business.logoSaveFailed'))
			: t('system.business.logoSaveFailed');
	}

	async function onLogoSelected(event: Event) {
		const input = event.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		input.value = '';
		if (!file || logoBusy) return;
		if (!isAcceptedLogoType(file.type)) {
			logoError = t('system.business.logoInvalidType');
			return;
		}
		logoBusy = true;
		logoError = null;
		try {
			const scaled = await downscaleLogo(file);
			await api.uploadBusinessLogo(scaled);
			logoVersion += 1;
			logoBroken = false;
			notifyBusinessLogoChanged();
			toast.success(t('system.business.logoSaved'));
			await refreshProfile();
		} catch (err) {
			logoError = logoFailure(err);
		} finally {
			logoBusy = false;
		}
	}

	async function removeLogo() {
		if (logoBusy) return;
		logoBusy = true;
		logoError = null;
		try {
			await api.deleteBusinessLogo();
			logoVersion += 1;
			logoBroken = false;
			notifyBusinessLogoChanged();
			toast.success(t('system.business.logoRemoved'));
			await refreshProfile();
		} catch (err) {
			logoError = logoFailure(err);
		} finally {
			logoBusy = false;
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

	<div class="mb-6">
		<h3 class="text-sm font-semibold tracking-tight">{t('system.business.logoTitle')}</h3>
		<p class="mt-1 mb-3 text-sm text-muted-foreground">{t('system.business.logoHint')}</p>
		<div class="flex items-center gap-4">
			{#if profile.has_logo && !logoBroken}
				<img
					src={logoSrc}
					alt={t('system.business.logoAlt')}
					class="h-14 w-14 flex-none rounded-md border border-border object-cover"
					onerror={() => (logoBroken = true)}
				/>
			{:else}
				<div
					aria-hidden="true"
					class="grid h-14 w-14 flex-none place-items-center rounded-md bg-primary text-lg font-bold text-primary-foreground"
				>
					A
				</div>
			{/if}
			<div class="flex flex-wrap items-center gap-2">
				<label
					class="inline-flex h-9 cursor-pointer items-center rounded-md border border-input bg-background px-3 text-sm font-medium shadow-xs hover:bg-accent hover:text-accent-foreground focus-within:ring-2 focus-within:ring-ring"
					class:opacity-50={logoBusy}
				>
					<input
						type="file"
						accept={BUSINESS_LOGO_ACCEPT}
						class="sr-only"
						disabled={logoBusy}
						onchange={onLogoSelected}
					/>
					{logoBusy ? t('system.business.logoUploading') : t('system.business.logoChoose')}
				</label>
				{#if profile.has_logo}
					<Button type="button" variant="outline" disabled={logoBusy} onclick={removeLogo}>
						{t('system.business.logoRemove')}
					</Button>
				{/if}
			</div>
		</div>
		{#if !profile.has_logo}
			<p class="mt-2 text-xs text-muted-foreground">{t('system.business.logoNone')}</p>
		{/if}
		{#if logoError}
			<p
				role="alert"
				class="mt-3 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
			>
				{logoError}
			</p>
		{/if}
	</div>

	<form onsubmit={submit} class="flex flex-col gap-6">
		<BusinessProfileFields bind:values disabled={saving} />

		<div class="flex justify-end">
			<Button type="submit" disabled={saving || !dirty}>
				{saving ? t('system.business.saving') : t('system.business.save')}
			</Button>
		</div>
	</form>
</section>
