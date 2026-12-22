import { api, ApiError } from '$lib/api/client';

/**
 * The read endpoint is the screen's only source of truth: it reports the
 * charged lines, what is still returnable and every note already issued. An
 * unknown sale is a not-found state, not an empty return form.
 */
export async function load({ params, url }: { params: { id: string }; url: URL }) {
	const focusedNoteId = url.searchParams.get('note') || null;
	try {
		const credits = await api.saleCreditNotes(params.id);
		return {
			saleId: params.id,
			credits,
			notFound: credits.items.length === 0,
			focusedNoteId
		};
	} catch (error) {
		if (error instanceof ApiError && error.status === 404) {
			return { saleId: params.id, credits: null, notFound: true, focusedNoteId };
		}
		throw error;
	}
}
