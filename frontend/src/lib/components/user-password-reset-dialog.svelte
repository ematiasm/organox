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
		onClose
	}: { open: boolean; user: User | null; onClose: () => void } = $props();

	let newPassword = $state('');
	let saving = $state(false);
	let formError = $state<string | null>(null);
	let reset = $state(false);

	// A reset dialog is reused for each row: clear the previous target's input,
	// error and success before it opens for another user.
	$effect(() => {
		if (!open) return;
		user?.id;
		newPassword = '';
		formError = null;
		reset = false;
	});

	function describeError(error: unknown): string {
		if (error instanceof ApiError && error.problem) return error.problem.detail;
		return t('users.resetFailed');
	}

	async function submit() {
		if (!user) return;
		saving = true;
		formError = null;
		try {
			await api.resetUserPassword(user.id, { new_password: newPassword });
			reset = true;
			newPassword = '';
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
			<Dialog.Title>{t('users.resetPassword')}</Dialog.Title>
			<Dialog.Description>
				{t('users.resetDescription', { name: user?.display_name ?? t('users.thisUser') })}
			</Dialog.Description>
		</Dialog.Header>

		{#if reset}
			<div role="status" class="rounded-md border border-border p-3 text-sm">
				{t('users.resetDone', { name: user?.display_name ?? t('users.thisUser') })}
			</div>
			<Dialog.Footer>
				<Button onclick={onClose}>{t('users.done')}</Button>
			</Dialog.Footer>
		{:else}
			<form
				class="grid gap-4"
				onsubmit={(event) => {
					event.preventDefault();
					submit();
				}}
			>
				<div class="grid gap-2">
					<Label for="reset-password">{t('users.newPassword')}</Label>
					<Input
						id="reset-password"
						type="password"
						autocomplete="new-password"
						bind:value={newPassword}
						required
					/>
				</div>
				{#if formError}
					<p role="alert" class="text-sm text-destructive">{formError}</p>
				{/if}
				<Dialog.Footer>
					<Button type="button" variant="outline" onclick={onClose}>{t('common.cancel')}</Button>
					<Button type="submit" disabled={saving}>
						{saving ? t('users.resetting') : t('users.resetPassword')}
					</Button>
				</Dialog.Footer>
			</form>
		{/if}
	</Dialog.Content>
</Dialog.Root>
