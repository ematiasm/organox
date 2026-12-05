/**
 * The searcher logic both flows share, kept out of the Svelte components so
 * `node --test` can pin it (odd/tasks/shared-searchers.md, T1).
 *
 * A picker asks the server for one term at a time and renders only the answer
 * that still answers the term on screen: a slow reply for an older keystroke
 * must never replace the newer list. The rows carry what the operator
 * recognises — a name plus its document, a product plus its SKU and stock.
 */

/** The pace every searcher keeps, the one the catalog box already used. */
export const PICKER_DEBOUNCE_MS = 250;

/** How many candidates one search asks for. */
export const PICKER_LIMIT = 20;

/** One selectable line of a picker panel. */
export interface PickerRow {
	id: string;
	label: string;
	/** The document or the SKU: what tells two same-named records apart. */
	detail: string | null;
	/** Raw stock as the API sends it; `null` for a party or a service. */
	stock: string | null;
}

/** A landed search, tagged with the term it answers. */
export interface PickerAnswer<T> {
	term: string;
	rows: readonly T[];
}

/**
 * The rows to render for the term currently in the box.
 *
 * A superseded answer and a missing answer render nothing: the panel shows its
 * own state instead of stale candidates. An empty box is a term like any other,
 * so it shows the first page the panel asked for when it opened.
 */
export function currentRows<T>(term: string, answer: PickerAnswer<T> | null): readonly T[] {
	if (answer === null || answer.term !== term.trim()) return [];
	return answer.rows;
}

/** Rows for a customer or supplier list: the name, then the document. */
export function partyPickerRows(
	parties: readonly { id: string; name: string; tax_id?: string | null }[]
): PickerRow[] {
	return parties.map((party) => ({
		id: party.id,
		label: party.name,
		detail: party.tax_id ?? null,
		stock: null
	}));
}

/** Rows for a product list: the name, then the SKU and the stock. */
export function productPickerRows(
	products: readonly { id: string; name: string; sku?: string | null; stock?: string | null }[]
): PickerRow[] {
	return products.map((product) => ({
		id: product.id,
		label: product.name,
		detail: product.sku ?? null,
		stock: product.stock ?? null
	}));
}

/**
 * Where the keyboard highlight lands after one arrow key.
 *
 * Nothing highlighted walks into the list from the matching end, and both ends
 * wrap so a held arrow never sticks.
 */
export function moveHighlight(index: number, delta: number, count: number): number {
	if (count <= 0) return -1;
	if (index < 0) return delta > 0 ? 0 : count - 1;
	return (((index + delta) % count) + count) % count;
}
