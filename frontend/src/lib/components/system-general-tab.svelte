<script lang="ts">
	import { toast } from 'svelte-sonner';
	import { api, ApiError, type AppLocale, type AppSettings, type AppTimeFormat } from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import { Label } from '$lib/components/ui/label';
	import TimezoneCombobox from '$lib/components/timezone-combobox.svelte';
	import { listSupportedTimezones } from '$lib/dates.ts';
	import { setLocale, t } from '$lib/i18n/index.svelte.ts';
	import { setAppSettings } from '$lib/settings.svelte.ts';

	interface Props {
		settings: AppSettings;
		onSaved?: (next: AppSettings) => void;
	}

	let { settings, onSaved }: Props = $props();

	let saved = $state<AppSettings>({
		timezone: 'UTC',
		locale: 'en',
		time_format: 'auto',
		allow_out_of_stock_sales: false,
		order_supplier_fallback: 'last_supplier',
		unpaid_sale_price_update_enabled: false,
		unpaid_sale_price_update_timing: 'immediately',
		unpaid_sale_price_update_direction: 'up_only',
		unpaid_sale_price_update_allow_waive: true,
		updated_at: ''
	});
	let timezone = $state('UTC');
	let locale = $state<AppLocale>('en');
	let timeFormat = $state<AppTimeFormat>('auto');
	let saving = $state(false);
	let error = $state<string | null>(null);

	// Sync local form state whenever the server snapshot changes (initial mount or reload).
	$effect(() => {
		if (
			settings.timezone !== saved.timezone ||
			settings.locale !== saved.locale ||
			settings.time_format !== saved.time_format ||
			settings.updated_at !== saved.updated_at
		) {
			saved = settings;
			timezone = settings.timezone;
			locale = settings.locale;
			timeFormat = settings.time_format;
		}
	});

	let allTimezones = $derived(listSupportedTimezones(timezone));

	let dirty = $derived(
		timezone !== saved.timezone || locale !== saved.locale || timeFormat !== saved.time_format
	);

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (!dirty || saving) return;

		error = null;
		saving = true;
		try {
			const patch = {
				...(timezone !== saved.timezone ? { timezone } : {}),
				...(locale !== saved.locale ? { locale } : {}),
				...(timeFormat !== saved.time_format ? { time_format: timeFormat } : {})
			};
			const updated = await api.updateSettings(patch);
			saved = updated;
			timezone = updated.timezone;
			locale = updated.locale;
			timeFormat = updated.time_format;
			setAppSettings(updated);
			// Only a language change replaces the operator's session choice; saving the
			// timezone or the hour format must not switch the UI language.
			if ('locale' in patch) setLocale(updated.locale);
			toast.success(t('system.general.saved'));
			onSaved?.(updated);
		} catch (err) {
			if (err instanceof ApiError) {
				error = err.problem?.detail ?? t('system.general.saveFailed');
			} else {
				error = t('system.general.saveFailed');
			}
		} finally {
			saving = false;
		}
	}
</script>

<section class="max-w-lg rounded-lg border border-border bg-card p-6">
	<h2 class="text-base font-semibold tracking-tight">{t('system.general.title')}</h2>
	<p class="mt-1 mb-5 text-sm text-muted-foreground">
		{t('system.general.description')}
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
			<Label for="system-timezone">{t('system.general.timezone')}</Label>
			<TimezoneCombobox
				id="system-timezone"
				bind:value={timezone}
				timezones={allTimezones}
				disabled={saving}
				searchPlaceholder={t('system.general.timezoneFilter')}
			/>
		</div>

		<div class="flex flex-col gap-1.5">
			<Label for="system-locale">{t('system.general.locale')}</Label>
			<select
				id="system-locale"
				bind:value={locale}
				disabled={saving}
				class="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs transition-colors focus-visible:ring-1 focus-visible:ring-ring focus-visible:outline-none"
			>
				<option value="en">{t('system.general.localeOptions.en')}</option>
				<option value="es">{t('system.general.localeOptions.es')}</option>
			</select>
		</div>

		<div class="flex flex-col gap-1.5">
			<Label for="system-time-format">{t('system.general.timeFormat')}</Label>
			<select
				id="system-time-format"
				bind:value={timeFormat}
				disabled={saving}
				class="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs transition-colors focus-visible:ring-1 focus-visible:ring-ring focus-visible:outline-none"
			>
				<option value="auto">{t('system.general.timeFormatOptions.auto')}</option>
				<option value="h12">{t('system.general.timeFormatOptions.h12')}</option>
				<option value="h23">{t('system.general.timeFormatOptions.h23')}</option>
			</select>
			<p class="text-xs text-muted-foreground">{t('system.general.timeFormatHint')}</p>
		</div>

		<div class="mt-2 flex justify-end">
			<Button type="submit" disabled={saving || !dirty}>
				{saving ? t('system.general.saving') : t('system.general.save')}
			</Button>
		</div>
	</form>
</section>
