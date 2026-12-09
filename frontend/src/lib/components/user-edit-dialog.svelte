<script lang="ts">
	import { api, ApiError, type User } from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import { t } from '$lib/i18n/index.svelte.ts';

	let {
		open,
		user,
		onClose,
		onSaved
	}: {
		open: boolean;
		user: User | null;
		onClose: () => void;
		onSaved: () => void | Promise<void>;
	} = $props();

	let displayName = $state('');
	let email = $state('');
	let saving = $state(false);
	let formError = $state<string | null>(null);

	$effect(() => {
		if (!open || !user) return;
		displayName = user.display_name;
		email = user.email ?? '';
		formError = null;
	});

	function describeError(error: unknown): string {
		if (error instanceof ApiError && error.problem) return error.problem.detail;
		return t('users.editFailed');
	}

	async function submit() {
		if (!user) return;
		formError = null;
		saving = true;
		try {
			await api.updateUser(user.id, {
				display_name: displayName,
				email: email.trim() ? email.trim() : null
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
			<Dialog.Title>{t('users.editTitle')}</Dialog.Title>
			<Dialog.Description>
				{t('users.editDescription', { username: user?.username ?? '' })}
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
				<Label for="edit-user-display-name">{t('users.displayName')}</Label>
				<Input
					id="edit-user-display-name"
					type="text"
					autocomplete="off"
					bind:value={displayName}
					required
				/>
			</div>

			<div class="grid gap-2">
				<Label for="edit-user-email">{t('users.emailOptional')}</Label>
				<Input id="edit-user-email" type="email" autocomplete="off" bind:value={email} />
			</div>

			{#if formError}
				<p role="alert" class="text-sm text-destructive">{formError}</p>
			{/if}

			<Dialog.Footer>
				<Button type="button" variant="outline" onclick={onClose}>{t('common.cancel')}</Button>
				<Button type="submit" disabled={saving}>
					{saving ? t('users.saving') : t('common.save')}
				</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
