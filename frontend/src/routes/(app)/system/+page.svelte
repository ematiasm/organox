<script lang="ts">
	import { goto, invalidateAll } from '$app/navigation';
	import SystemBusinessTab from '$lib/components/system-business-tab.svelte';
	import SystemGeneralTab from '$lib/components/system-general-tab.svelte';
	import SystemUsersTab from '$lib/components/system-users-tab.svelte';
	import { Tabs, TabsContent, TabsList, TabsTrigger } from '$lib/components/ui/tabs';
	import { t } from '$lib/i18n/index.svelte.ts';
	import {
		SYSTEM_TAB_PATHS,
		systemTabFromParam,
		type SystemTab
	} from '$lib/system-tabs.ts';

	let { data } = $props();

	let activeTab = $state<SystemTab>('general');

	$effect(() => {
		activeTab = systemTabFromParam(data.initialTab);
	});

	function handleTabChange(next: string) {
		const tab = systemTabFromParam(next);
		activeTab = tab;
		goto(SYSTEM_TAB_PATHS[tab], { replaceState: true });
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
