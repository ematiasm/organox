<script lang="ts">
	import { goto, invalidateAll } from '$app/navigation';
	import SystemBusinessTab from '$lib/components/system-business-tab.svelte';
	import SystemGeneralTab from '$lib/components/system-general-tab.svelte';
	import SystemUsersTab from '$lib/components/system-users-tab.svelte';
	import { Tabs, TabsContent, TabsList, TabsTrigger } from '$lib/components/ui/tabs';
	import { t } from '$lib/i18n/index.svelte.ts';

	let { data } = $props();

	let activeTab = $state<'general' | 'business' | 'users'>('general');

	$effect(() => {
		activeTab =
			data.initialTab === 'business' || data.initialTab === 'users'
				? data.initialTab
				: 'general';
	});

	function handleTabChange(next: string) {
		const tab = next === 'business' ? 'business' : next === 'users' ? 'users' : 'general';
		activeTab = tab;
		const target =
			tab === 'business'
				? '/system?tab=business'
				: tab === 'users'
					? '/system?tab=users'
					: '/system';
		goto(target, { replaceState: true });
	}
</script>

<div class="mb-4">
	<h1>{t('system.title')}</h1>
	<p class="mt-1 text-sm text-muted-foreground">{t('system.subtitle')}</p>
</div>

{#if !data.canManage}
	<p class="error" role="alert">
		{t('system.ownerOnly')}
	</p>
{:else}
	<Tabs value={activeTab} onValueChange={handleTabChange}>
		<TabsList class="mb-4">
			<TabsTrigger value="general">{t('system.tabs.general')}</TabsTrigger>
			<TabsTrigger value="business">{t('system.tabs.business')}</TabsTrigger>
			<TabsTrigger value="users">{t('system.tabs.users')}</TabsTrigger>
		</TabsList>

		<TabsContent value="general">
			<SystemGeneralTab settings={data.settings} onSaved={() => invalidateAll()} />
		</TabsContent>

		{#if data.business}
			<TabsContent value="business">
				<SystemBusinessTab profile={data.business} onSaved={() => invalidateAll()} />
			</TabsContent>
		{/if}

		<TabsContent value="users">
			<SystemUsersTab users={data.users} currentUserId={data.currentUserId} />
		</TabsContent>
	</Tabs>
{/if}
