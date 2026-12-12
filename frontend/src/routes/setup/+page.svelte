<script lang="ts">
	import {
		api,
		ApiError,
		type AppLocale,
		type UpdateBusinessProfileRequest
	} from '$lib/api/client';
	import {
		businessPatchFromValues,
		emptyBusinessValues,
		type BusinessValues
	} from '$lib/business-profile-fields.ts';
	import BusinessProfileFields from '$lib/components/business-profile-fields.svelte';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import LocaleToggle from '$lib/components/locale-toggle.svelte';
	import ThemeToggle from '$lib/components/theme-toggle.svelte';
	import TimezoneCombobox from '$lib/components/timezone-combobox.svelte';
	import { detectBrowserTimezone, listSupportedTimezones } from '$lib/dates.ts';
	import { currentLocale, setLocale, t, tp } from '$lib/i18n/index.svelte.ts';

	const allTimezones = listSupportedTimezones();

	let username = $state('');
	let displayName = $state('');
	let email = $state('');
	let password = $state('');
	let confirmPassword = $state('');
	let timezone = $state(detectBrowserTimezone(allTimezones));
	let selectedLocale = $state<AppLocale>(currentLocale());
	// Card 2 is configuration only, saved after the account exists: blank
	// fields are omitted from the PATCH, and skipping sends nothing at all.
	let businessValues = $state<BusinessValues>(emptyBusinessValues());
	let error = $state<string | null>(null);
	let loading = $state(false);
	// Card 1 creates the owner account; card 2 configures the business.
	let step = $state<1 | 2>(1);

	// Keep the form's locale select aligned when the header toggle is clicked.
	$effect(() => {
		selectedLocale = currentLocale();
	});

	function handleLocaleChange(event: Event) {
		const value = (event.currentTarget as HTMLSelectElement).value as AppLocale;
		selectedLocale = value;
		setLocale(value);
	}

	// Card 1: create the owner account (and its session). The business
	// profile is deliberately not sent here; card 2 saves it once the
	// session cookie from this response authenticates the PATCH.
	async function createOwner(event: SubmitEvent) {
		event.preventDefault();
		error = null;

		if (password !== confirmPassword) {
			error = t('setup.mismatch');
			return;
		}

		loading = true;
		try {
			await api.setup({
				username,
				display_name: displayName,
				email: email.trim() ? email.trim() : null,
				password,
				timezone,
				locale: selectedLocale
			});
			setLocale(selectedLocale);
			step = 2;
		} catch (err) {
			if (err instanceof ApiError) {
				if (err.status === 409) {
					window.location.replace('/login');
					return;
				}
				if (err.isRateLimited) {
					error =
						err.retryAfter !== null
							? tp('errors.rateLimitedWithWait', err.retryAfter)
							: t('errors.rateLimited');
					return;
				}
				// The backend's `detail` stays in English by design (S10).
				error = err.problem?.detail ?? t('setup.failed');
			} else {
				error = t('errors.network');
			}
		} finally {
			loading = false;
		}
	}

	// Card 2: persist whatever was typed (blank fields stay untouched on the
	// still-empty profile), then enter the app. A failure here leaves the
	// account created and the typed values in place to retry or skip.
	async function saveBusiness(event: SubmitEvent) {
		event.preventDefault();
		error = null;

		const patch = businessPatchFromValues(emptyBusinessValues(), businessValues);
		if (Object.keys(patch).length === 0) {
			window.location.href = '/products';
			return;
		}

		loading = true;
		try {
			// The patch is built by field key; those keys are exactly the request's fields.
			await api.updateBusinessProfile(patch as UpdateBusinessProfileRequest);
			window.location.href = '/products';
		} catch (err) {
			if (err instanceof ApiError) {
				error = err.problem?.detail ?? t('system.business.saveFailed');
			} else {
				error = t('errors.network');
			}
		} finally {
			loading = false;
		}
	}

	// Skipping makes no request: the account already exists and the empty
	// profile can be completed later in System → Business.
	function skipBusiness() {
		window.location.href = '/products';
	}
</script>

<main class="flex min-h-screen items-center justify-center p-4">
	{#if step === 1}
		<div class="w-full max-w-md rounded-lg border border-border bg-card p-8">
			<div class="mb-1 flex items-start justify-between gap-2">
				<h1 class="text-lg font-semibold tracking-tight">{t('setup.title')}</h1>
				<div class="flex items-center gap-1">
					<ThemeToggle />
					<LocaleToggle class="justify-start" />
				</div>
			</div>
			<p class="mb-6 text-sm text-muted-foreground">
				{t('setup.subtitle')}
			</p>

			{#if error}
				<p
					role="alert"
					class="mb-4 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
				>
					{error}
				</p>
			{/if}

			<form onsubmit={createOwner} class="flex flex-col gap-4">
				<div class="flex flex-col gap-1.5">
					<Label for="setup-username">{t('setup.username')}</Label>
					<Input
						id="setup-username"
						type="text"
						bind:value={username}
						autocomplete="username"
						required
					/>
				</div>

				<div class="flex flex-col gap-1.5">
					<Label for="setup-display-name">{t('setup.displayName')}</Label>
					<Input
						id="setup-display-name"
						type="text"
						bind:value={displayName}
						autocomplete="name"
						required
					/>
				</div>

				<div class="flex flex-col gap-1.5">
					<Label for="setup-email">{t('setup.emailOptional')}</Label>
					<Input id="setup-email" type="email" bind:value={email} autocomplete="email" />
				</div>

				<div class="flex flex-col gap-1.5">
					<Label for="setup-password">{t('setup.password')}</Label>
					<Input
						id="setup-password"
						type="password"
						bind:value={password}
						autocomplete="new-password"
						minlength={12}
						required
					/>
					<p class="text-xs text-muted-foreground">{t('setup.minLength')}</p>
				</div>

				<div class="flex flex-col gap-1.5">
					<Label for="setup-confirm-password">{t('setup.confirm')}</Label>
					<Input
						id="setup-confirm-password"
						type="password"
						bind:value={confirmPassword}
						autocomplete="new-password"
						minlength={12}
						required
					/>
				</div>

				<div class="flex flex-col gap-1.5">
					<Label for="setup-timezone">{t('setup.timezone')}</Label>
					<TimezoneCombobox
						id="setup-timezone"
						bind:value={timezone}
						timezones={allTimezones}
						disabled={loading}
						searchPlaceholder={t('setup.timezoneFilter')}
					/>
					<p class="text-xs text-muted-foreground">{t('setup.timezoneHint')}</p>
				</div>

				<div class="flex flex-col gap-1.5">
					<Label for="setup-locale">{t('setup.locale')}</Label>
					<select
						id="setup-locale"
						value={selectedLocale}
						onchange={handleLocaleChange}
						class="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs transition-colors focus-visible:ring-1 focus-visible:ring-ring focus-visible:outline-none"
					>
						<option value="en">{t('system.general.localeOptions.en')}</option>
						<option value="es">{t('system.general.localeOptions.es')}</option>
					</select>
				</div>

				<Button type="submit" disabled={loading} class="mt-2">
					{loading ? t('setup.submitting') : t('setup.submit')}
				</Button>
			</form>
		</div>
	{:else}
		<div class="w-full max-w-md rounded-lg border border-border bg-card p-8">
			<h1 class="mb-1 text-lg font-semibold tracking-tight">{t('system.business.title')}</h1>
			<p class="mb-6 text-sm text-muted-foreground">
				{t('setup.businessHint')}
			</p>

			{#if error}
				<p
					role="alert"
					class="mb-4 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
				>
					{error}
				</p>
			{/if}

			<form onsubmit={saveBusiness} class="flex flex-col gap-4">
				<BusinessProfileFields bind:values={businessValues} disabled={loading} />

				<div class="mt-2 flex items-center justify-end gap-2">
					<Button type="button" variant="outline" disabled={loading} onclick={skipBusiness}>
						{t('setup.skipBusiness')}
					</Button>
					<Button type="submit" disabled={loading}>
						{loading ? t('setup.submitting') : t('setup.saveBusiness')}
					</Button>
				</div>
			</form>
		</div>
	{/if}
</main>
