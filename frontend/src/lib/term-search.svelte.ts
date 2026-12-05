/**
 * The one debounced term searcher (odd/tasks/searcher-followups.md, T1 #216).
 *
 * Both pickers and the point of sale need the same three rules — follow the box
 * at a shared pace, drop an answer whose term left the screen, and keep the
 * failure text next to the rows — so the rules live here once. What differs is
 * only the fetch: a catalogue search, a customer registry, a supplier registry.
 */

import { currentRows, type PickerAnswer } from './picker.ts';

/** The pace every searcher keeps, the one the catalog box always used. */
export const TERM_SEARCH_DEBOUNCE_MS = 250;

export interface TermSearchOptions<T> {
	/** One request for one trimmed term. */
	fetchTerm: (term: string) => Promise<readonly T[]>;
	/** Turns a failed request into the message the screen shows. */
	describeError: (error: unknown) => string;
	/**
	 * Whether an empty box asks for its first page instead of rendering nothing.
	 * A panel that opens on the first page wants `true`; a field that waits for
	 * a term wants `false`.
	 */
	loadEmpty?: boolean;
}

export interface TermSearch<T> {
	/** The raw text in the box. */
	readonly term: string;
	/** The term compared against an answer, trimmed. */
	readonly wanted: string;
	/** The rows still answering the term on screen; null while they land. */
	readonly settled: readonly T[] | null;
	readonly error: string | null;
	readonly pending: boolean;
	/** Follow the box, at the shared pace. */
	onInput(value: string): void;
	/** Search now, for a box that cannot wait for the debounce. */
	run(value: string): Promise<readonly T[] | null>;
	/** Search the term on screen again, empty box included when allowed. */
	reload(): Promise<readonly T[] | null>;
	/** Drop the term and any in-flight answer. */
	reset(): void;
}

export function createTermSearch<T>(options: TermSearchOptions<T>): TermSearch<T> {
	let term = $state('');
	let answer = $state<PickerAnswer<T> | null>(null);
	let error = $state<string | null>(null);
	let pending = $state(false);
	/** A response for a term no longer on screen is dropped, never rendered. */
	let seq = 0;
	let timer: ReturnType<typeof setTimeout> | undefined;

	const wanted = $derived(term.trim());
	// The stale-answer rule lives in `picker.ts`, where `node --test` can pin it.
	const settled = $derived.by(() => {
		const rows = currentRows(wanted, answer);
		return answer !== null && answer.term === wanted ? rows : null;
	});

	async function run(value: string): Promise<readonly T[] | null> {
		const asked = value.trim();
		if (!asked && !options.loadEmpty) return null;
		clearTimeout(timer);
		const mine = ++seq;
		pending = true;
		try {
			const rows = await options.fetchTerm(asked);
			if (mine !== seq) return null;
			answer = { term: asked, rows };
			error = null;
			return rows;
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
		if (!asked && !options.loadEmpty) {
			// Drop an in-flight answer for a term that is no longer on screen.
			seq += 1;
			answer = null;
			error = null;
			pending = false;
			return;
		}
		timer = setTimeout(() => void run(asked), TERM_SEARCH_DEBOUNCE_MS);
	}

	function reload() {
		return run(term);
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
		reload,
		reset
	};
}
