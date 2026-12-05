/**
 * The catalog searcher both flows share (odd/tasks/shared-searchers.md, T1).
 *
 * The point of sale searches the group-aware catalog and the purchase draft
 * searches it too, so the debounce pace, the in-flight sequence guard and the
 * "the answer is only current while its term is on screen" rule live here once
 * instead of once per screen.
 *
 * A search goes through the server's catalog search (`GET /api/v1/products/
 * search`), so one request answers with the matching items and, for a group
 * hit, every active equivalent. The result rows are the screen's business:
 * this module never decides how a hit is rendered.
 */

import { api, type CatalogItem } from './api/client.ts';
import { PICKER_DEBOUNCE_MS } from './picker.ts';

/** How many hits one catalog search asks for. */
export const CATALOG_SEARCH_LIMIT = 24;

export interface CatalogSearchOptions {
	/** Turns a failed request into the message the screen shows. */
	describeError: (error: unknown) => string;
	limit?: number;
}

export interface CatalogSearch {
	/** The raw text in the box. */
	readonly term: string;
	/** The term compared against an answer, trimmed. */
	readonly wanted: string;
	/** The hits still answering the term on screen; null while they land. */
	readonly settled: readonly CatalogItem[] | null;
	readonly error: string | null;
	readonly pending: boolean;
	/** Follow the box, at the shared pace. */
	onInput(value: string): void;
	/** Search now, for a box that cannot wait for the debounce. */
	run(value: string): Promise<readonly CatalogItem[] | null>;
	/** Drop the term and any in-flight answer. */
	reset(): void;
}

export function createCatalogSearch(options: CatalogSearchOptions): CatalogSearch {
	const limit = options.limit ?? CATALOG_SEARCH_LIMIT;

	let term = $state('');
	let answer = $state<{ term: string; rows: readonly CatalogItem[] } | null>(null);
	let error = $state<string | null>(null);
	let pending = $state(false);
	/** A response for a term no longer on screen is dropped, never rendered. */
	let seq = 0;
	let timer: ReturnType<typeof setTimeout> | undefined;

	const wanted = $derived(term.trim());
	const settled = $derived(answer !== null && answer.term === wanted ? answer.rows : null);

	async function run(value: string): Promise<readonly CatalogItem[] | null> {
		const asked = value.trim();
		if (!asked) return null;
		clearTimeout(timer);
		const mine = ++seq;
		pending = true;
		try {
			const found = await api.searchCatalog({ search: asked, limit });
			if (mine !== seq) return null;
			answer = { term: asked, rows: found.items };
			error = null;
			return found.items;
		} catch (e) {
			if (mine !== seq) return null;
			answer = null;
			error = options.describeError(e);
			return null;
		} finally {
			if (mine === seq) pending = false;
		}
	}

	function onInput(value: string) {
		term = value;
		clearTimeout(timer);
		const asked = value.trim();
		if (!asked) {
			// Drop an in-flight answer for a term that is no longer on screen.
			seq += 1;
			answer = null;
			error = null;
			pending = false;
			return;
		}
		timer = setTimeout(() => void run(asked), PICKER_DEBOUNCE_MS);
	}

	function reset() {
		clearTimeout(timer);
		seq += 1;
		term = '';
		answer = null;
		error = null;
		pending = false;
	}

	return {
		get term() {
			return term;
		},
		get wanted() {
			return wanted;
		},
		get settled() {
			return settled;
		},
		get error() {
			return error;
		},
		get pending() {
			return pending;
		},
		onInput,
		run,
		reset
	};
}
