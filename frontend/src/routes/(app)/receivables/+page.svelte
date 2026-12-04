<script lang="ts">
	import type { Receivables } from '$lib/api/client';
	import AccountAgingReport from '$lib/components/account-aging-report.svelte';
	import type { AgingPartyConfig } from '$lib/components/account-aging-report';

	type ReceivableRow = Receivables['items'][number];

	let { data } = $props();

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
</script>

<AccountAgingReport {data} {config} />
