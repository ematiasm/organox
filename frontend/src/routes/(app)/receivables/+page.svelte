<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import type { Receivables } from '$lib/api/client';
	import AccountAgingReport from '$lib/components/account-aging-report.svelte';
	import type { AgingPartyConfig } from '$lib/components/account-aging-report';
	import ReceivablesPriceUpdateDialog from '$lib/components/receivables-price-update-dialog.svelte';
	import { Button } from '$lib/components/ui/button';
	import { t } from '$lib/i18n/index.svelte.ts';
	import { currentSettings } from '$lib/settings.svelte.ts';

	type ReceivableRow = Receivables['items'][number];

	let { data } = $props();

	const isOwner = $derived(data.user.role === 'owner');
	const priceUpdatesEnabled = $derived(
		currentSettings().unpaid_sale_price_update_enabled
	);
	let priceUpdateDialogOpen = $state(false);

	// Everything party-specific lives in this config; the shared component owns
	// the rest of the report.
	const config: AgingPartyConfig<ReceivableRow> = {
		kind: 'receivables',
		route: '/receivables',
		title: 'reports.receivables.title',
		subtitle: 'reports.receivables.subtitle',
		searchPlaceholder: 'reports.receivables.searchPlaceholder',
		empty: 'reports.receivables.empty',
		partyPlural: 'reports.receivables.partyPlural',
		partyHead: 'reports.receivables.partyHead',
		detailRoute: '/customers',
		entityId: (row) => row.customer_id,
		entityName: (row) => row.customer_name
	};

	async function refreshReport() {
		await invalidateAll();
	}
</script>

<AccountAgingReport {data} {config}>
	{#snippet headerActions()}
		{#if isOwner && priceUpdatesEnabled}
			<Button size="sm" onclick={() => (priceUpdateDialogOpen = true)}>
				{t('reports.receivables.priceUpdates.action')}
			</Button>
		{/if}
	{/snippet}
</AccountAgingReport>

<ReceivablesPriceUpdateDialog
	open={priceUpdateDialogOpen}
	onClose={() => (priceUpdateDialogOpen = false)}
	onApplied={refreshReport}
/>
