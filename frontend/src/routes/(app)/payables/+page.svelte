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
		title: 'Payables',
		subtitle:
			"Suppliers with an open balance or unapplied credit. Aging is measured from each purchase's completion date.",
		searchPlaceholder: 'Search by supplier or document…',
		empty: 'No suppliers with an open balance or available credit.',
		partyPlural: 'suppliers',
		partyHead: 'Supplier',
		detailRoute: '/suppliers',
		entityId: (row) => row.supplier_id,
		entityName: (row) => row.supplier_name
	};
</script>

<AccountAgingReport {data} {config} />
