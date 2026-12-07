<script lang="ts">
	import { goto, invalidateAll } from '$app/navigation';
	import SystemGeneralTab from '$lib/components/system-general-tab.svelte';
	import SystemUsersTab from '$lib/components/system-users-tab.svelte';
	import { Tabs, TabsContent, TabsList, TabsTrigger } from '$lib/components/ui/tabs';
	import { t } from '$lib/i18n/index.svelte.ts';

	let { data } = $props();

	let activeTab = $state<'general' | 'users'>('users');

	function handleTabChange(next: string) {
		if (next === 'general') {
			goto('/system');
			return;
		}
		activeTab = 'users';
	}
</script>

<div class="mb-4">
	<h1>{t('system.title')}</h1>
	<p class="mt-1 text-sm text-muted-foreground">{t('system.subtitle')}</p>
</div>

{#if !data.canManage}
	<p class="error" role="alert">
		{t('users.ownerOnly')}
	</p>
{:else}
	<Tabs value={activeTab} onValueChange={handleTabChange}>
		<TabsList class="mb-4">
			<TabsTrigger value="general">{t('system.tabs.general')}</TabsTrigger>
			<TabsTrigger value="users">{t('system.tabs.users')}</TabsTrigger>
		</TabsList>

		<TabsContent value="general">
			<SystemGeneralTab settings={data.settings} onSaved={() => invalidateAll()} />
		</TabsContent>

		<TabsContent value="users">
			<SystemUsersTab users={data.users} currentUserId={data.currentUserId} />
		</TabsContent>
	</Tabs>
{/if}
