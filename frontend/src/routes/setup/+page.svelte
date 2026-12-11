<script lang="ts">
	import { api, ApiError, type AppLocale } from '$lib/api/client';
	import {
		BUSINESS_FIELDS,
		emptyBusinessValues,
		type BusinessValues
	} from '$lib/business-profile-fields.ts';
	import BusinessProfileFields from '$lib/components/business-profile-fields.svelte';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import LocaleToggle from '$lib/components/locale-toggle.svelte';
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
	// Optional business profile: blank fields are omitted from the setup request.
	// The contact email travels as `business_email` because `email` is the owner's.
	let businessValues = $state<BusinessValues>(emptyBusinessValues());
	let error = $state<string | null>(null);
	let loading = $state(false);

	// Keep the form's locale select aligned when the header toggle is clicked.
	$effect(() => {
		selectedLocale = currentLocale();
	});

	function handleLocaleChange(event: Event) {
		const value = (event.currentTarget as HTMLSelectElement).value as AppLocale;
		selectedLocale = value;
		setLocale(value);
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		error = null;

		if (password !== confirmPassword) {
			error = t('setup.mismatch');
			return;
		}

		// Only non-blank business fields travel, trimmed; the contact email is
		// named `business_email` on the wire because `email` is the owner's.
		const businessExtras: Record<string, string> = {};
		for (const field of BUSINESS_FIELDS) {
			const trimmed = businessValues[field.key].trim();
			if (trimmed) {
				businessExtras[field.key === 'email' ? 'business_email' : field.key] = trimmed;
			}
		}

		loading = true;
		try {
			await api.setup({
				username,
				display_name: displayName,
				email: email.trim() ? email.trim() : null,
				password,
				timezone,
				locale: selectedLocale,
				...businessExtras
			});
			setLocale(selectedLocale);
			window.location.href = '/products';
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
</script>

<main class="flex min-h-screen items-center justify-center p-4">
	<div class="w-full max-w-md rounded-lg border border-border bg-card p-8">
		<div class="mb-1 flex items-start justify-between gap-2">
			<h1 class="text-lg font-semibold tracking-tight">{t('setup.title')}</h1>
			<LocaleToggle class="justify-start" />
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

		<form onsubmit={submit} class="flex flex-col gap-4">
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

			<p class="mt-2 border-t border-border pt-4 text-sm font-semibold tracking-tight">
				{t('system.business.title')}
			</p>

			<BusinessProfileFields bind:values={businessValues} />

			<Button type="submit" disabled={loading} class="mt-2">
				{loading ? t('setup.submitting') : t('setup.submit')}
			</Button>
		</form>
	</div>
</main>
