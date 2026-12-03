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
		title: 'Receivables',
		subtitle:
			"Customers with an open balance or unapplied credit. Aging is measured from each sale's completion date.",
		searchPlaceholder: 'Search by customer or document…',
		empty: 'No customers with an open balance or available credit.',
		partyPlural: 'customers',
		partyHead: 'Customer',
		detailRoute: '/customers',
		entityId: (row) => row.customer_id,
		entityName: (row) => row.customer_name
	};
</script>

<AccountAgingReport {data} {config} />
