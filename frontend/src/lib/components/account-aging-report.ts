// Shared query parsing, page math and types for the receivables and payables
// aging reports: both routes clamp the same `page`/`search` URL parameters
// against the same page size and answer with the same page envelope. The party
// copy itself is not shared; each route passes its own config to
// `account-aging-report.svelte`.
export const PAGE_SIZE = 50;

export type AgingTotals = {
	days_0_30: string;
	days_31_60: string;
	days_61_90: string;
	days_90_plus: string;
};

// One report row. The party's id and name are reached through the config so
// `customer_id`/`customer_name` and `supplier_id`/`supplier_name` never meet.
export type AgingRow = {
	aging: AgingTotals;
	available_credit: string;
	balance: string;
	is_active: boolean;
	outstanding_total: string;
	tax_id?: string | null;
};

export type AgingReport<Row extends AgingRow = AgingRow> = {
	aging: AgingTotals;
	items: Row[];
	items_total?: number | null;
	total_available_credit: string;
	total_balance: string;
	total_outstanding: string;
};

// What `+page.ts` hands to the page for either report.
export type AgingPageData<Row extends AgingRow = AgingRow> = {
	report: AgingReport<Row>;
	page: number;
	limit: number;
	offset: number;
	search: string;
	total: number;
	lastPage: number;
};

export type AgingKind = 'receivables' | 'payables';

// Party-specific copy, routes and row accessors the report renders.
export type AgingPartyConfig<Row extends AgingRow = AgingRow> = {
	kind: AgingKind;
	// Route of this report; pager and search URLs are built on it.
	route: string;
	// The page <h1>.
	title: string;
	// Line under the <h1>.
	subtitle: string;
	searchPlaceholder: string;
	// Copy when the report has nothing to show.
	empty: string;
	// Plural party noun for the out-of-range page message.
	partyPlural: string;
	// First table column header.
	partyHead: string;
	// Route of the party's detail page.
	detailRoute: string;
	entityId: (row: Row) => string;
	entityName: (row: Row) => string;
};

export type AgingQuery = {
	page: number;
	offset: number;
	search: string;
};

export function parseAgingQuery(url: URL): AgingQuery {
	const rawPage = Number(url.searchParams.get('page') ?? '1');
	const page = Number.isFinite(rawPage) && rawPage >= 1 ? Math.trunc(rawPage) : 1;
	return {
		page,
		offset: (page - 1) * PAGE_SIZE,
		search: url.searchParams.get('search')?.trim() ?? ''
	};
}

export function agingPageData<Row extends AgingRow>(
	report: AgingReport<Row>,
	{ page, offset, search }: AgingQuery
): AgingPageData<Row> {
	const total = report.items_total ?? 0;
	return {
		report,
		page,
		limit: PAGE_SIZE,
		offset,
		search,
		total,
		lastPage: Math.max(1, Math.ceil(total / PAGE_SIZE))
	};
}
