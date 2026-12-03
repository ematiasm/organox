import { api, type Receivables } from '$lib/api/client';
import { PAGE_SIZE, agingPageData, parseAgingQuery } from '$lib/components/account-aging-report';

// `ssr = false` is inherited from the private layout's +layout.ts.
export async function load({ url }: { url: URL }) {
	const { page, offset, search } = parseAgingQuery(url);

	// The box queries the server, so a match on page 3 is found from page 1;
	// `items_total` and every total describe the matching report.
	const report: Receivables = await api.getReceivables({
		limit: PAGE_SIZE,
		offset,
		search: search || undefined
	});
	return agingPageData(report, { page, offset, search });
}
