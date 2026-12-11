<script lang="ts">
	import { api, ApiError, type AppLocale } from '$lib/api/client';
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
	let businessTradeName = $state('');
	let businessLegalName = $state('');
	let businessAddress = $state('');
	let businessPhone = $state('');
	let businessEmail = $state('');
	let businessTaxId = $state('');
	let businessBankName = $state('');
	let businessBankAccount = $state('');
	let businessBankAccountHolder = $state('');
	let businessBankNote = $state('');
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

		loading = true;
		try {
			await api.setup({
				username,
				display_name: displayName,
				email: email.trim() ? email.trim() : null,
				password,
				timezone,
				locale: selectedLocale,
				...(businessTradeName.trim() ? { trade_name: businessTradeName.trim() } : {}),
				...(businessLegalName.trim() ? { legal_name: businessLegalName.trim() } : {}),
				...(businessAddress.trim() ? { address: businessAddress.trim() } : {}),
				...(businessPhone.trim() ? { phone: businessPhone.trim() } : {}),
				...(businessEmail.trim() ? { business_email: businessEmail.trim() } : {}),
				...(businessTaxId.trim() ? { tax_id: businessTaxId.trim() } : {}),
				...(businessBankName.trim() ? { bank_name: businessBankName.trim() } : {}),
				...(businessBankAccount.trim() ? { bank_account: businessBankAccount.trim() } : {}),
				...(businessBankAccountHolder.trim()
					? { bank_account_holder: businessBankAccountHolder.trim() }
					: {}),
				...(businessBankNote.trim() ? { bank_note: businessBankNote.trim() } : {})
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

			<div class="flex flex-col gap-1.5">
				<Label for="setup-business-trade-name">{t('system.business.tradeName')}</Label>
				<Input
					id="setup-business-trade-name"
					type="text"
					bind:value={businessTradeName}
					maxlength={200}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="setup-business-legal-name">{t('system.business.legalName')}</Label>
				<Input
					id="setup-business-legal-name"
					type="text"
					bind:value={businessLegalName}
					maxlength={200}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="setup-business-address">{t('system.business.address')}</Label>
				<Input
					id="setup-business-address"
					type="text"
					bind:value={businessAddress}
					maxlength={500}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="setup-business-phone">{t('system.business.phone')}</Label>
				<Input
					id="setup-business-phone"
					type="tel"
					bind:value={businessPhone}
					maxlength={40}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="setup-business-email">{t('system.business.email')}</Label>
				<Input
					id="setup-business-email"
					type="email"
					bind:value={businessEmail}
					maxlength={254}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="setup-business-tax-id">{t('system.business.taxId')}</Label>
				<Input
					id="setup-business-tax-id"
					type="text"
					bind:value={businessTaxId}
					maxlength={32}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="setup-business-bank-name">{t('system.business.bankName')}</Label>
				<Input
					id="setup-business-bank-name"
					type="text"
					bind:value={businessBankName}
					maxlength={120}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="setup-business-bank-account">{t('system.business.bankAccount')}</Label>
				<Input
					id="setup-business-bank-account"
					type="text"
					bind:value={businessBankAccount}
					maxlength={64}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="setup-business-bank-account-holder"
					>{t('system.business.bankAccountHolder')}</Label
				>
				<Input
					id="setup-business-bank-account-holder"
					type="text"
					bind:value={businessBankAccountHolder}
					maxlength={200}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="setup-business-bank-note">{t('system.business.bankNote')}</Label>
				<Input
					id="setup-business-bank-note"
					type="text"
					bind:value={businessBankNote}
					maxlength={500}
				/>
			</div>

			<Button type="submit" disabled={loading} class="mt-2">
				{loading ? t('setup.submitting') : t('setup.submit')}
			</Button>
		</form>
	</div>
</main>
