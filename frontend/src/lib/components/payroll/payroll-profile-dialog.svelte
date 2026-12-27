<script lang="ts">
	import { toast } from 'svelte-sonner';
	import {
		api,
		ApiError,
		type PayFrequency,
		type PayrollProfile,
		type PayrollProfileSummary,
		type User
	} from '$lib/api/client';
	import { describeError } from '$lib/api/errors';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Select from '$lib/components/ui/select';
	import { payFrequencyLabel } from '$lib/i18n/enums.ts';
	import { t } from '$lib/i18n/index.svelte.ts';
	import {
		PAY_FREQUENCIES,
		buildPayrollProfileUpdatePatch,
		parsePayFrequency,
		validatePayrollProfileForm,
		type PayrollProfileFormError
	} from '$lib/payroll';

	type Props = {
		open: boolean;
		profile: PayrollProfileSummary | null;
		users: User[];
		linkedUserIds: ReadonlyArray<string>;
		usersError?: string | null;
		onClose: () => void;
		onSaved: () => void | Promise<void>;
	};

	let {
		open,
		profile,
		users,
		linkedUserIds,
		usersError = null,
		onClose,
		onSaved
	}: Props = $props();

	let userId = $state('');
	let payFrequency = $state<PayFrequency>('monthly');
	let baseSalary = $state('');
	let hireDate = $state('');
	let note = $state('');
	let isActive = $state(true);
	let loadingDetail = $state(false);
	let detailError = $state<string | null>(null);
	let loadedProfile = $state<PayrollProfile | null>(null);
	let saving = $state(false);
	let formError = $state<string | null>(null);

	let detailSeq = 0;

	$effect(() => {
		detailSeq += 1;
		const seq = detailSeq;
		if (!open) return;

		const current = profile;
		formError = null;
		saving = false;
		detailError = null;
		loadedProfile = null;

		if (!current) {
			userId = '';
			payFrequency = 'monthly';
			baseSalary = '';
			hireDate = '';
			note = '';
			isActive = true;
			loadingDetail = false;
			return;
		}

		userId = current.user_id;
		payFrequency = current.pay_frequency;
		baseSalary = current.base_salary;
		hireDate = current.hire_date ?? '';
		note = '';
		isActive = current.is_active;
		loadingDetail = true;

		void (async () => {
			try {
				const full = await api.getPayrollProfile(current.id);
				if (seq !== detailSeq) return;
				loadedProfile = full;
				payFrequency = full.pay_frequency;
				baseSalary = full.base_salary;
				hireDate = full.hire_date ?? '';
				note = full.note ?? '';
				isActive = full.is_active;
				loadingDetail = false;
			} catch (error) {
				if (seq !== detailSeq) return;
				detailError = failureMessage(error, t('payroll.profiles.listLoadFailed'));
				loadingDetail = false;
			}
		})();
	});

	const linkedSet = $derived(new Set(linkedUserIds));
	const availableUsers = $derived(users.filter((entry) => !linkedSet.has(entry.id)));

	const selectedUserLabel = $derived.by(() => {
		const found = availableUsers.find((entry) => entry.id === userId);
		return found
			? `${found.display_name} (@${found.username})`
			: t('payroll.profiles.selectUser');
	});

	function failureMessage(error: unknown, fallback: string): string {
		return error instanceof ApiError ? describeError(error) : fallback;
	}

	function errorText(error: PayrollProfileFormError): string {
		switch (error) {
			case 'user_required':
				return t('payroll.profiles.selectUser');
			case 'hire_date_invalid':
				return t('payroll.profiles.hireDateInvalid');
			case 'note_too_long':
				return t('payroll.profiles.noteTooLong');
			case 'frequency_required':
			case 'frequency_invalid':
			case 'base_salary_required':
			case 'base_salary_invalid':
			case 'base_salary_negative':
				return t('payroll.profiles.validation');
		}
	}

	function setPayFrequency(value: string) {
		const parsed = parsePayFrequency(value);
		if (parsed) payFrequency = parsed;
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (saving || loadingDetail || detailError) return;
		formError = null;

		if (!profile) {
			const validation = validatePayrollProfileForm({
				user_id: userId,
				pay_frequency: payFrequency,
				base_salary: baseSalary,
				hire_date: hireDate,
				note
			});
			if (!validation.ok) {
				formError = errorText(validation.error);
				return;
			}
			saving = true;
			try {
				await api.createPayrollProfile(validation.payload);
				toast.success(t('payroll.profiles.created'));
				await onSaved();
				onClose();
			} catch (error) {
				formError = failureMessage(error, t('payroll.profiles.createFailed'));
			} finally {
				saving = false;
			}
			return;
		}

		const initial = loadedProfile ?? profile;
		const validation = buildPayrollProfileUpdatePatch(
			{
				pay_frequency: initial.pay_frequency,
				base_salary: initial.base_salary,
				hire_date: initial.hire_date ?? null,
				note: loadedProfile?.note ?? null,
				is_active: initial.is_active
			},
			{
				pay_frequency: payFrequency,
				base_salary: baseSalary,
				hire_date: hireDate,
				note,
				is_active: isActive
			}
		);
		if (!validation.ok) {
			formError = errorText(validation.error);
			return;
		}
		if (validation.patch === null) {
			formError = t('payroll.profiles.noChanges');
			return;
		}

		saving = true;
		try {
			await api.updatePayrollProfile(profile.id, validation.patch);
			toast.success(t('payroll.profiles.saved'));
			await onSaved();
			onClose();
		} catch (error) {
			formError = failureMessage(error, t('payroll.profiles.saveFailed'));
		} finally {
			saving = false;
		}
	}
</script>

<Dialog.Root {open} onOpenChange={(next) => !next && !saving && onClose()}>
	<Dialog.Content class="max-h-[90vh] overflow-y-auto sm:max-w-xl">
		<Dialog.Header>
			<Dialog.Title>
				{profile ? t('payroll.profiles.edit') : t('payroll.profiles.create')}
			</Dialog.Title>
			<Dialog.Description>{t('payroll.profiles.description')}</Dialog.Description>
		</Dialog.Header>

		{#if loadingDetail}
			<p class="text-sm text-muted-foreground">{t('common.loading')}</p>
			<Dialog.Footer>
				<Button type="button" variant="outline" onclick={onClose}>
					{t('common.close')}
				</Button>
			</Dialog.Footer>
		{:else if detailError}
			<p
				role="alert"
				class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
			>
				{detailError}
			</p>
			<Dialog.Footer>
				<Button type="button" variant="outline" onclick={onClose}>
					{t('common.close')}
				</Button>
			</Dialog.Footer>
		{:else}
			<form class="grid gap-4" onsubmit={submit}>
				{#if formError}
					<p
						role="alert"
						class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
					>
						{formError}
					</p>
				{/if}

				{#if profile}
					<div class="rounded-md border border-border p-3">
						<div class="text-xs font-medium uppercase tracking-wide text-muted-foreground">
							{t('payroll.profiles.user')}
						</div>
						<div class="mt-1 font-medium">{profile.display_name}</div>
						<div class="text-xs text-muted-foreground">
							@{profile.username}{#if profile.email}
								· {profile.email}{/if}
						</div>
					</div>
				{:else}
					<div class="grid gap-1.5">
						<Label for="payroll-profile-user">{t('payroll.profiles.user')}</Label>
						<Select.Root
							type="single"
							value={userId}
							onValueChange={(value) => (userId = value)}
						>
							<Select.Trigger
								id="payroll-profile-user"
								class="w-full"
								disabled={saving || availableUsers.length === 0}
							>
								{selectedUserLabel}
							</Select.Trigger>
							<Select.Content>
								{#each availableUsers as user (user.id)}
									<Select.Item
										value={user.id}
										label={`${user.display_name} (@${user.username})`}
									/>
								{/each}
							</Select.Content>
						</Select.Root>
						{#if usersError}
							<p role="alert" class="text-xs text-destructive">{usersError}</p>
						{/if}
						{#if availableUsers.length === 0}
							<p class="text-xs text-muted-foreground">
								{t('payroll.profiles.noUsers')}
							</p>
						{/if}
					</div>
				{/if}

				<div class="grid gap-4 sm:grid-cols-2">
					<div class="grid gap-1.5">
						<Label for="payroll-profile-frequency">
							{t('payroll.profiles.payFrequency')}
						</Label>
						<Select.Root
							type="single"
							value={payFrequency}
							onValueChange={setPayFrequency}
						>
							<Select.Trigger
								id="payroll-profile-frequency"
								class="w-full"
								disabled={saving}
							>
								{t(payFrequencyLabel(payFrequency))}
							</Select.Trigger>
							<Select.Content>
								{#each PAY_FREQUENCIES as frequency (frequency)}
									<Select.Item
										value={frequency}
										label={t(payFrequencyLabel(frequency))}
									/>
								{/each}
							</Select.Content>
						</Select.Root>
					</div>

					<div class="grid gap-1.5">
						<Label for="payroll-profile-base-salary">
							{t('payroll.profiles.baseSalary')}
						</Label>
						<Input
							id="payroll-profile-base-salary"
							type="text"
							inputmode="decimal"
							class="text-right tabular-nums"
							placeholder="0.00"
							value={baseSalary}
							oninput={(event) => (baseSalary = event.currentTarget.value)}
							disabled={saving}
						/>
						<p class="text-xs text-muted-foreground">
							{t('payroll.profiles.baseSalaryHint')}
						</p>
					</div>

					<div class="grid gap-1.5">
						<Label for="payroll-profile-hire-date">
							{t('payroll.profiles.hireDate')}
						</Label>
						<Input
							id="payroll-profile-hire-date"
							type="date"
							value={hireDate}
							oninput={(event) => (hireDate = event.currentTarget.value)}
							disabled={saving}
						/>
					</div>

					<div class="grid gap-1.5">
						<Label for="payroll-profile-note">{t('payroll.profiles.note')}</Label>
						<Input
							id="payroll-profile-note"
							type="text"
							autocomplete="off"
							placeholder={t('payroll.profiles.notePlaceholder')}
							value={note}
							oninput={(event) => (note = event.currentTarget.value)}
							disabled={saving}
						/>
					</div>

					{#if profile}
						<div class="grid gap-1.5 sm:col-span-2">
							<label class="flex items-center gap-2 text-sm font-medium">
								<input
									type="checkbox"
									class="size-4 accent-primary"
									bind:checked={isActive}
									disabled={saving}
								/>
								<span>{t('payroll.profiles.activeLabel')}</span>
							</label>
							<p class="text-xs text-muted-foreground">
								{t('payroll.profiles.activeHint')}
							</p>
						</div>
					{/if}
				</div>

				<Dialog.Footer>
					<Button type="button" variant="outline" disabled={saving} onclick={onClose}>
						{t('common.cancel')}
					</Button>
					<Button type="submit" disabled={saving}>
						{#if profile}
							{saving ? t('payroll.profiles.saving') : t('payroll.profiles.editSubmit')}
						{:else}
							{saving
								? t('payroll.profiles.creating')
								: t('payroll.profiles.createSubmit')}
						{/if}
					</Button>
				</Dialog.Footer>
			</form>
		{/if}
	</Dialog.Content>
</Dialog.Root>
