<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { api, ApiError, type User } from '$lib/api/client';
	import UserCreateDialog from '$lib/components/user-create-dialog.svelte';
	import UserEditDialog from '$lib/components/user-edit-dialog.svelte';
	import UserPasswordResetDialog from '$lib/components/user-password-reset-dialog.svelte';
	import { Badge } from '$lib/components/ui/badge';
	import { Button } from '$lib/components/ui/button';
	import { ROLE_LABEL, labelKey } from '$lib/i18n/enums.ts';
	import { t, tp } from '$lib/i18n/index.svelte.ts';
	import KeyRoundIcon from '@lucide/svelte/icons/key-round';
	import PencilIcon from '@lucide/svelte/icons/pencil';
	import UserCheckIcon from '@lucide/svelte/icons/user-check';
	import UserMinusIcon from '@lucide/svelte/icons/user-minus';
	import UserPlusIcon from '@lucide/svelte/icons/user-plus';
	import {
		Table,
		TableBody,
		TableCell,
		TableHead,
		TableHeader,
		TableRow
	} from '$lib/components/ui/table';

	interface Props {
		users: User[];
		currentUserId?: string;
	}

	let { users, currentUserId }: Props = $props();

	let counter = $derived(tp('users.total', users.length));

	let createOpen = $state(false);
	let editTarget = $state<User | null>(null);
	let editOpen = $state(false);
	let resetTarget = $state<User | null>(null);
	let resetOpen = $state(false);
	let statusBusyId = $state<string | null>(null);
	let statusError = $state<string | null>(null);

	function openEdit(user: User) {
		editTarget = user;
		editOpen = true;
	}

	function openReset(user: User) {
		resetTarget = user;
		resetOpen = true;
	}

	async function toggleActive(user: User) {
		statusError = null;
		statusBusyId = user.id;
		try {
			await api.updateUser(user.id, { is_active: !user.is_active });
			await invalidateAll();
		} catch (error) {
			statusError =
				error instanceof ApiError && error.problem
					? error.problem.detail
					: t('users.statusFailed');
		} finally {
			statusBusyId = null;
		}
	}
</script>

<div class="mb-4 flex items-center justify-between gap-4">
	<h2 class="text-base font-semibold tracking-tight">{t('users.title')}</h2>
	<Button size="sm" onclick={() => (createOpen = true)}>
		<UserPlusIcon />
		{t('users.new')}
	</Button>
</div>

{#if statusError}
	<p
		role="alert"
		class="mb-4 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
	>
		{statusError}
	</p>
{/if}

{#if users.length === 0}
	<div class="rounded-lg border border-border p-10 text-center text-sm text-muted-foreground">
		{t('users.empty')}
	</div>
{:else}
	<div class="overflow-hidden rounded-lg border border-border">
		<Table>
			<TableHeader>
				<TableRow>
					<TableHead>{t('common.name')}</TableHead>
					<TableHead>{t('users.username')}</TableHead>
					<TableHead>{t('common.email')}</TableHead>
					<TableHead>{t('users.role')}</TableHead>
					<TableHead>{t('common.status')}</TableHead>
					<TableHead class="text-right">{t('common.actions')}</TableHead>
				</TableRow>
			</TableHeader>
			<TableBody>
				{#each users as user (user.id)}
					<TableRow class={user.is_active ? '' : 'opacity-60'}>
						<TableCell class="font-medium">{user.display_name}</TableCell>
						<TableCell class="font-mono text-xs text-muted-foreground">@{user.username}</TableCell>
						<TableCell class="text-sm text-muted-foreground">
							{user.email ?? t('common.none')}
						</TableCell>
						<TableCell>
							<Badge variant="outline">
								{t(labelKey(ROLE_LABEL, user.role) ?? 'enums.role.manager')}
							</Badge>
						</TableCell>
						<TableCell>
							<Badge variant={user.is_active ? 'secondary' : 'outline'}>
								{user.is_active ? t('users.active') : t('users.inactive')}
							</Badge>
						</TableCell>
						<TableCell class="text-right">
							<div class="inline-flex items-center justify-end gap-1.5">
								<Button variant="outline" size="sm" onclick={() => openEdit(user)}>
									<PencilIcon />
									{t('users.edit')}
								</Button>
								<Button
									variant="outline"
									size="sm"
									aria-label={t('users.resetPasswordFor', { name: user.display_name })}
									onclick={() => openReset(user)}
								>
									<KeyRoundIcon />
									{t('users.resetPassword')}
								</Button>
								{#if user.id !== currentUserId}
									<Button
										variant="outline"
										size="sm"
										disabled={statusBusyId === user.id}
										onclick={() => toggleActive(user)}
									>
										{#if user.is_active}
											<UserMinusIcon />
											{t('users.deactivate')}
										{:else}
											<UserCheckIcon />
											{t('users.activate')}
										{/if}
									</Button>
								{/if}
							</div>
						</TableCell>
					</TableRow>
				{/each}
			</TableBody>
		</Table>
	</div>
{/if}

<div class="mt-3 text-sm text-muted-foreground">{counter}</div>

<UserCreateDialog
	open={createOpen}
	onClose={() => (createOpen = false)}
	onSaved={() => invalidateAll()}
/>
<UserEditDialog
	open={editOpen}
	user={editTarget}
	onClose={() => (editOpen = false)}
	onSaved={() => invalidateAll()}
/>
<UserPasswordResetDialog open={resetOpen} user={resetTarget} onClose={() => (resetOpen = false)} />
