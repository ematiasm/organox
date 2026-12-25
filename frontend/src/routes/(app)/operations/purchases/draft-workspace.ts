/**
 * Resolve the purchases workspace draft. `?draft=<id>` opens an explicitly
 * linked purchase draft; when that purchase is missing, invalid or no longer
 * a draft the caller receives an unavailable state instead of the operator's
 * manual draft. Without `?draft=` the manual draft opens as before.
 */

export type LinkedDraftUnavailableReason = 'invalid' | 'not_draft' | 'not_found';

export type LinkedDraftUnavailable = {
	requestedId: string;
	reason: LinkedDraftUnavailableReason;
};

export type WorkspaceDraftOutcome<TDraft extends { status: string }> =
	| { draft: TDraft; unavailable: null }
	| { draft: null; unavailable: LinkedDraftUnavailable };

export type WorkspaceDraftDeps<TDraft extends { status: string }> = {
	getPurchase(id: string): Promise<TDraft>;
	openManualDraft(): Promise<TDraft>;
	isInvalidRequest?(error: unknown): boolean;
	isNotFound?(error: unknown): boolean;
};

export async function resolveWorkspaceDraft<TDraft extends { status: string }>(
	rawRequestedDraft: string | null | undefined,
	deps: WorkspaceDraftDeps<TDraft>
): Promise<WorkspaceDraftOutcome<TDraft>> {
	const requestedId = rawRequestedDraft?.trim() ?? '';
	if (requestedId === '') {
		return { draft: await deps.openManualDraft(), unavailable: null };
	}

	try {
		const linked = await deps.getPurchase(requestedId);
		if (linked.status === 'draft') return { draft: linked, unavailable: null };
		return { draft: null, unavailable: { requestedId, reason: 'not_draft' } };
	} catch (error) {
		if (deps.isInvalidRequest?.(error)) {
			return { draft: null, unavailable: { requestedId, reason: 'invalid' } };
		}
		if (deps.isNotFound?.(error)) {
			return { draft: null, unavailable: { requestedId, reason: 'not_found' } };
		}
		throw error;
	}
}
