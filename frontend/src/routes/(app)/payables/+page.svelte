<script lang="ts">
	import type { Payables } from '$lib/api/client';
	import AccountAgingReport from '$lib/components/account-aging-report.svelte';
	import type { AgingPartyConfig } from '$lib/components/account-aging-report';

	type PayableRow = Payables['items'][number];

	let { data } = $props();

	// Everything party-specific lives in this config; the shared component owns
	// the rest of the report.
	const config: AgingPartyConfig<PayableRow> = {
		kind: 'payables',
		route: '/payables',
		title: 'reports.payables.title',
		subtitle: 'reports.payables.subtitle',
		searchPlaceholder: 'reports.payables.searchPlaceholder',
		empty: 'reports.payables.empty',
		partyPlural: 'reports.payables.partyPlural',
		partyHead: 'reports.payables.partyHead',
		detailRoute: '/suppliers',
		entityId: (row) => row.supplier_id,
		entityName: (row) => row.supplier_name
	};
</script>

<AccountAgingReport {data} {config} />
