<script lang="ts">
	import { api, ApiError, type Role } from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Select from '$lib/components/ui/select';
	import { ROLE_LABEL, labelKey } from '$lib/i18n/enums.ts';
	import { t } from '$lib/i18n/index.svelte.ts';

	let {
		open,
		onClose,
		onSaved
	}: { open: boolean; onClose: () => void; onSaved: () => void | Promise<void> } = $props();

	let username = $state('');
	let displayName = $state('');
	let email = $state('');
	let role = $state<Role>('manager');
	let password = $state('');
	let confirmPassword = $state('');
	let saving = $state(false);
	let formError = $state<string | null>(null);

	$effect(() => {
		if (!open) return;
		username = '';
		displayName = '';
		email = '';
		role = 'manager';
		password = '';
		confirmPassword = '';
		formError = null;
	});

	function describeError(error: unknown): string {
		if (error instanceof ApiError && error.problem) return error.problem.detail;
		return t('users.createFailed');
	}

	async function submit() {
		formError = null;
		if (password !== confirmPassword) {
			formError = t('users.mismatch');
			return;
		}

		saving = true;
		try {
			await api.createUser({
				username,
				display_name: displayName,
				email: email.trim() ? email.trim() : null,
				password,
				role
			});
			await onSaved();
			onClose();
		} catch (error) {
			formError = describeError(error);
		} finally {
			saving = false;
		}
	}
</script>

<Dialog.Root {open} onOpenChange={(o) => !o && onClose()}>
	<Dialog.Content class="sm:max-w-md">
		<Dialog.Header>
			<Dialog.Title>{t('users.new')}</Dialog.Title>
			<Dialog.Description>
				{t('users.createDescription')}
			</Dialog.Description>
		</Dialog.Header>

		<form
			class="grid gap-4"
			onsubmit={(event) => {
				event.preventDefault();
				submit();
			}}
		>
			<div class="grid gap-2">
				<Label for="create-user-username">{t('users.username')}</Label>
				<Input
					id="create-user-username"
					type="text"
					autocomplete="off"
					bind:value={username}
					required
				/>
			</div>

			<div class="grid gap-2">
				<Label for="create-user-display-name">{t('users.displayName')}</Label>
				<Input
					id="create-user-display-name"
					type="text"
					autocomplete="off"
					bind:value={displayName}
					required
				/>
			</div>

			<div class="grid gap-2">
				<Label for="create-user-email">{t('users.emailOptional')}</Label>
				<Input id="create-user-email" type="email" autocomplete="off" bind:value={email} />
			</div>

			<div class="grid gap-2">
				<Label for="create-user-role">{t('users.role')}</Label>
				<Select.Root type="single" bind:value={role}>
					<Select.Trigger id="create-user-role" class="w-full">
						{t(labelKey(ROLE_LABEL, role) ?? 'enums.role.manager')}
					</Select.Trigger>
					<Select.Content>
						<Select.Item value="manager" label={t('enums.role.manager')} />
						<Select.Item value="owner" label={t('enums.role.owner')} />
					</Select.Content>
				</Select.Root>
			</div>

			<div class="grid gap-2">
				<Label for="create-user-password">{t('users.password')}</Label>
				<Input
					id="create-user-password"
					type="password"
					autocomplete="new-password"
					minlength={12}
					bind:value={password}
					required
				/>
			</div>

			<div class="grid gap-2">
				<Label for="create-user-confirm-password">{t('users.confirmPassword')}</Label>
				<Input
					id="create-user-confirm-password"
					type="password"
					autocomplete="new-password"
					minlength={12}
					bind:value={confirmPassword}
					required
				/>
			</div>

			{#if formError}
				<p role="alert" class="text-sm text-destructive">{formError}</p>
			{/if}

			<Dialog.Footer>
				<Button type="button" variant="outline" onclick={onClose}>{t('common.cancel')}</Button>
				<Button type="submit" disabled={saving}>
					{saving ? t('users.creating') : t('users.create')}
				</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
