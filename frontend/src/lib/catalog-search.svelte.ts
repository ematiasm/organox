/**
 * The catalog searcher both flows share (odd/tasks/shared-searchers.md, T1;
 * odd/tasks/searcher-followups.md, T1 #216).
 *
 * A search goes through the server's catalog search (`GET /api/v1/products/
 * search`), so one request answers with the matching items and, for a group
 * hit, every active equivalent. The debounce, the in-flight sequence guard and
 * the "the answer is only current while its term is on screen" rule come from
 * `term-search.svelte.ts`, shared with the party picker; the rows are the
 * screen's business.
 */

import { api, type CatalogItem, type ProductKind } from './api/client.ts';
import { createTermSearch, type TermSearch } from './term-search.svelte.ts';

/** How many hits one catalog search asks for. */
export const CATALOG_SEARCH_LIMIT = 24;

export interface CatalogSearchOptions {
	/** Turns a failed request into the message the screen shows. */
	describeError: (error: unknown) => string;
	/**
	 * The catalogue's own filters (odd/tasks/searcher-followups.md, T4 #220), so a
	 * screen offers only what it can use. `kind: 'product'` keeps the groups and
	 * drops every standalone service; `includeInactive: false` is the server's
	 * default and is stated where silence would be ambiguous. Absent both, the
	 * search answers with everything active — what the point of sale wants.
	 */
	kind?: ProductKind;
	includeInactive?: boolean;
	limit?: number;
}

export type CatalogSearch = TermSearch<CatalogItem>;

export function createCatalogSearch(options: CatalogSearchOptions): CatalogSearch {
	const limit = options.limit ?? CATALOG_SEARCH_LIMIT;
	return createTermSearch<CatalogItem>({
		describeError: options.describeError,
		fetchTerm: async (term) => {
			const found = await api.searchCatalog({
				search: term,
				kind: options.kind,
				includeInactive: options.includeInactive,
				limit
			});
			return found.items;
		}
	});
}
