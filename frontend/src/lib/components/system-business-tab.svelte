<script lang="ts">
	import { toast } from 'svelte-sonner';
	import {
		api,
		ApiError,
		type BusinessProfile,
		type UpdateBusinessProfileRequest
	} from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import { t } from '$lib/i18n/index.svelte.ts';

	interface Props {
		profile: BusinessProfile;
		onSaved?: (next: BusinessProfile) => void;
	}

	let { profile, onSaved }: Props = $props();

	let saved = $state<BusinessProfile>({ updated_at: '' });
	let tradeName = $state('');
	let legalName = $state('');
	let address = $state('');
	let phone = $state('');
	let email = $state('');
	let taxId = $state('');
	let bankName = $state('');
	let bankAccount = $state('');
	let bankAccountHolder = $state('');
	let bankNote = $state('');
	let saving = $state(false);
	let error = $state<string | null>(null);

	function syncFrom(next: BusinessProfile) {
		saved = next;
		tradeName = next.trade_name ?? '';
		legalName = next.legal_name ?? '';
		address = next.address ?? '';
		phone = next.phone ?? '';
		email = next.email ?? '';
		taxId = next.tax_id ?? '';
		bankName = next.bank_name ?? '';
		bankAccount = next.bank_account ?? '';
		bankAccountHolder = next.bank_account_holder ?? '';
		bankNote = next.bank_note ?? '';
	}

	// Sync local form state whenever the server snapshot changes (initial mount or reload).
	$effect(() => {
		if (
			(profile.trade_name ?? '') !== (saved.trade_name ?? '') ||
			(profile.legal_name ?? '') !== (saved.legal_name ?? '') ||
			(profile.address ?? '') !== (saved.address ?? '') ||
			(profile.phone ?? '') !== (saved.phone ?? '') ||
			(profile.email ?? '') !== (saved.email ?? '') ||
			(profile.tax_id ?? '') !== (saved.tax_id ?? '') ||
			(profile.bank_name ?? '') !== (saved.bank_name ?? '') ||
			(profile.bank_account ?? '') !== (saved.bank_account ?? '') ||
			(profile.bank_account_holder ?? '') !== (saved.bank_account_holder ?? '') ||
			(profile.bank_note ?? '') !== (saved.bank_note ?? '') ||
			profile.updated_at !== saved.updated_at
		) {
			syncFrom(profile);
		}
	});

	let dirty = $derived(
		tradeName !== (saved.trade_name ?? '') ||
			legalName !== (saved.legal_name ?? '') ||
			address !== (saved.address ?? '') ||
			phone !== (saved.phone ?? '') ||
			email !== (saved.email ?? '') ||
			taxId !== (saved.tax_id ?? '') ||
			bankName !== (saved.bank_name ?? '') ||
			bankAccount !== (saved.bank_account ?? '') ||
			bankAccountHolder !== (saved.bank_account_holder ?? '') ||
			bankNote !== (saved.bank_note ?? '')
	);

	/** Trimmed value for a dirty field, or `null` to clear it when blank. */
	function patchValue(value: string): string | null {
		const trimmed = value.trim();
		return trimmed ? trimmed : null;
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (!dirty || saving) return;

		error = null;
		saving = true;
		try {
			// Only dirty fields travel: omitted keeps the stored value, while a
			// blank dirty field sends `null` so the server clears it.
			const patch: UpdateBusinessProfileRequest = {};
			if (tradeName !== (saved.trade_name ?? '')) patch.trade_name = patchValue(tradeName);
			if (legalName !== (saved.legal_name ?? '')) patch.legal_name = patchValue(legalName);
			if (address !== (saved.address ?? '')) patch.address = patchValue(address);
			if (phone !== (saved.phone ?? '')) patch.phone = patchValue(phone);
			if (email !== (saved.email ?? '')) patch.email = patchValue(email);
			if (taxId !== (saved.tax_id ?? '')) patch.tax_id = patchValue(taxId);
			if (bankName !== (saved.bank_name ?? '')) patch.bank_name = patchValue(bankName);
			if (bankAccount !== (saved.bank_account ?? ''))
				patch.bank_account = patchValue(bankAccount);
			if (bankAccountHolder !== (saved.bank_account_holder ?? ''))
				patch.bank_account_holder = patchValue(bankAccountHolder);
			if (bankNote !== (saved.bank_note ?? '')) patch.bank_note = patchValue(bankNote);

			const updated = await api.updateBusinessProfile(patch);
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
		<div class="flex flex-col gap-4">
			<h3 class="text-sm font-semibold tracking-tight">{t('system.business.identity')}</h3>

			<div class="flex flex-col gap-1.5">
				<Label for="business-trade-name">{t('system.business.tradeName')}</Label>
				<Input
					id="business-trade-name"
					type="text"
					bind:value={tradeName}
					maxlength={200}
					disabled={saving}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="business-legal-name">{t('system.business.legalName')}</Label>
				<Input
					id="business-legal-name"
					type="text"
					bind:value={legalName}
					maxlength={200}
					disabled={saving}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="business-tax-id">{t('system.business.taxId')}</Label>
				<Input
					id="business-tax-id"
					type="text"
					bind:value={taxId}
					maxlength={32}
					disabled={saving}
				/>
			</div>
		</div>

		<div class="flex flex-col gap-4">
			<h3 class="text-sm font-semibold tracking-tight">{t('system.business.contact')}</h3>

			<div class="flex flex-col gap-1.5">
				<Label for="business-address">{t('system.business.address')}</Label>
				<Input
					id="business-address"
					type="text"
					bind:value={address}
					maxlength={500}
					disabled={saving}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="business-phone">{t('system.business.phone')}</Label>
				<Input
					id="business-phone"
					type="tel"
					bind:value={phone}
					maxlength={40}
					disabled={saving}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="business-email">{t('system.business.email')}</Label>
				<Input
					id="business-email"
					type="email"
					bind:value={email}
					maxlength={254}
					disabled={saving}
				/>
			</div>
		</div>

		<div class="flex flex-col gap-4">
			<h3 class="text-sm font-semibold tracking-tight">{t('system.business.bank')}</h3>

			<div class="flex flex-col gap-1.5">
				<Label for="business-bank-name">{t('system.business.bankName')}</Label>
				<Input
					id="business-bank-name"
					type="text"
					bind:value={bankName}
					maxlength={120}
					disabled={saving}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="business-bank-account">{t('system.business.bankAccount')}</Label>
				<Input
					id="business-bank-account"
					type="text"
					bind:value={bankAccount}
					maxlength={64}
					disabled={saving}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="business-bank-account-holder"
					>{t('system.business.bankAccountHolder')}</Label
				>
				<Input
					id="business-bank-account-holder"
					type="text"
					bind:value={bankAccountHolder}
					maxlength={200}
					disabled={saving}
				/>
			</div>

			<div class="flex flex-col gap-1.5">
				<Label for="business-bank-note">{t('system.business.bankNote')}</Label>
				<Input
					id="business-bank-note"
					type="text"
					bind:value={bankNote}
					maxlength={500}
					disabled={saving}
				/>
			</div>
		</div>

		<div class="flex justify-end">
			<Button type="submit" disabled={saving || !dirty}>
				{saving ? t('system.business.saving') : t('system.business.save')}
			</Button>
		</div>
	</form>
</section>
