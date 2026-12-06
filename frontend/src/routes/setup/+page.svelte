<script lang="ts">
	import { api, ApiError, type AppLocale } from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import LocaleToggle from '$lib/components/locale-toggle.svelte';
	import { detectBrowserTimezone, listSupportedTimezones } from '$lib/dates.ts';
	import { currentLocale, setLocale, t, tp } from '$lib/i18n/index.svelte.ts';

	const allTimezones = listSupportedTimezones();

	let email = $state('');
	let password = $state('');
	let confirmPassword = $state('');
	let timezone = $state(detectBrowserTimezone(allTimezones));
	let tzFilter = $state('');
	let selectedLocale = $state<AppLocale>(currentLocale());
	let error = $state<string | null>(null);
	let loading = $state(false);

	// Keep the form's locale select aligned when the header toggle is clicked.
	$effect(() => {
		selectedLocale = currentLocale();
	});

	let filteredTimezones = $derived.by(() => {
		const needle = tzFilter.trim().toLowerCase();
		if (!needle) return allTimezones;
		const matches = allTimezones.filter((tz) => tz.toLowerCase().includes(needle));
		return matches.includes(timezone) ? matches : [timezone, ...matches];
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

		loading = true;
		try {
			await api.setup({
				email,
				password,
				timezone,
				locale: selectedLocale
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
				<Label for="setup-email">{t('setup.email')}</Label>
				<Input
					id="setup-email"
					type="email"
					bind:value={email}
					autocomplete="username"
					required
				/>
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
				<Input
					id="setup-timezone-filter"
					type="search"
					bind:value={tzFilter}
					placeholder={t('setup.timezoneFilter')}
					aria-label={t('setup.timezoneFilter')}
				/>
				<select
					id="setup-timezone"
					bind:value={timezone}
					class="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs transition-colors focus-visible:ring-1 focus-visible:ring-ring focus-visible:outline-none"
				>
					{#each filteredTimezones as tz (tz)}
						<option value={tz}>{tz}</option>
					{/each}
				</select>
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
</main>
