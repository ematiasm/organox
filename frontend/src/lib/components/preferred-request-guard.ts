/**
 * Guards the preferred-supplier toggle against overlapping or stale requests.
 *
 * Each drawer allows one in-flight toggle per product (product drawer) or per
 * supplier (supplier drawer). The pending row id survives a close/reopen so a
 * reopened drawer still shows the saving marker and cannot start a second
 * request; only the owning token may finish or clear that state.
 */

export type PreferredRequestToken = {
	entityId: string;
	rowId: string;
	requestId: number;
};

export class PreferredRequestGuard {
	#nextRequestId = 0;
	#pending = new Map<string, PreferredRequestToken>();

	begin(entityId: string, rowId: string): PreferredRequestToken | null {
		if (this.#pending.has(entityId)) return null;
		const token = { entityId, rowId, requestId: ++this.#nextRequestId };
		this.#pending.set(entityId, token);
		return token;
	}

	pendingRowId(entityId: string): string | null {
		return this.#pending.get(entityId)?.rowId ?? null;
	}

	isCurrent(token: PreferredRequestToken): boolean {
		return this.#pending.get(token.entityId)?.requestId === token.requestId;
	}

	finish(token: PreferredRequestToken): boolean {
		if (!this.isCurrent(token)) return false;
		this.#pending.delete(token.entityId);
		return true;
	}
}
