<script lang="ts">
	import { api, ApiError, type Role } from '$lib/api/client';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Select from '$lib/components/ui/select';

	let {
		open,
		onClose,
		onSaved
	}: { open: boolean; onClose: () => void; onSaved: () => void | Promise<void> } = $props();

	let email = $state('');
	let role = $state<Role>('manager');
	let password = $state('');
	let confirmPassword = $state('');
	let saving = $state(false);
	let formError = $state<string | null>(null);

	$effect(() => {
		if (!open) return;
		email = '';
		role = 'manager';
		password = '';
		confirmPassword = '';
		formError = null;
	});

	function describeError(error: unknown): string {
		if (error instanceof ApiError && error.problem) return error.problem.detail;
		return 'Could not create the user. Check your connection and try again.';
	}

	async function submit() {
		formError = null;
		if (password !== confirmPassword) {
			formError = 'Passwords do not match.';
			return;
		}

		saving = true;
		try {
			await api.createUser({ email, password, role });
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
			<Dialog.Title>New user</Dialog.Title>
			<Dialog.Description>
				Create an account for an owner or manager. Passwords require at least 12 characters.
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
				<Label for="create-user-email">Email</Label>
				<Input
					id="create-user-email"
					type="email"
					autocomplete="off"
					bind:value={email}
					required
				/>
			</div>

			<div class="grid gap-2">
				<Label for="create-user-role">Role</Label>
				<Select.Root type="single" bind:value={role}>
					<Select.Trigger id="create-user-role" class="w-full">
						{role === 'owner' ? 'Owner' : 'Manager'}
					</Select.Trigger>
					<Select.Content>
						<Select.Item value="manager" label="Manager" />
						<Select.Item value="owner" label="Owner" />
					</Select.Content>
				</Select.Root>
			</div>

			<div class="grid gap-2">
				<Label for="create-user-password">Password</Label>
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
				<Label for="create-user-confirm-password">Confirm password</Label>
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
				<Button type="button" variant="outline" onclick={onClose}>Cancel</Button>
				<Button type="submit" disabled={saving}>
					{saving ? 'Creating…' : 'Create user'}
				</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
