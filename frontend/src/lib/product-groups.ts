/**
 * The product-group rule the catalog drawer asks before it saves a cost
 * (odd/tasks/product-groups.md, T6, S15/S23).
 *
 * A group with `share_cost = true` owns one cost, so editing a variant's cost
 * rewrites its siblings too. The server refuses an unconfirmed edit with `409`;
 * the drawer warns first, and this predicate is the warning's only source, so
 * the code under test is the code that runs.
 */

/** What the drawer knows about the save when the operator submits it. */
export type GroupSyncCheck = {
	/** The group's `share_cost` policy; `null` when the product has no group. */
	shareCost: boolean | null | undefined;
	/** How many other variants the group has; `null` while that is unknown. */
	siblingCount: number | null;
	/** The cost the product stores right now, or `null` when it has none. */
	storedCost: string | null;
	/** The cost the request names; `undefined` when the edit leaves it alone. */
	nextCost: string | undefined;
	/** Whether the save keeps the product in the group it is in. */
	staysInGroup: boolean;
	/** Whether the operator already consented to rewriting the siblings. */
	confirmed: boolean;
};

/**
 * The sibling count the operator must confirm, or `null` when no confirmation
 * is needed.
 *
 * An unknown count is not a reason to ask: a guess is worse than letting the
 * server be the guard, and its `409` names the real number. An unchanged cost is
 * not an edit, and a membership change is not a propagation.
 */
export function groupSyncConfirmation(check: GroupSyncCheck): number | null {
	if (check.confirmed) return null;
	if (!check.staysInGroup) return null;
	if (check.shareCost !== true) return null;

	const costChanged =
		check.nextCost !== undefined &&
		(check.storedCost === null || Number(check.nextCost) !== Number(check.storedCost));
	if (!costChanged) return null;

	if (check.siblingCount === null || check.siblingCount <= 0) return null;
	return check.siblingCount;
}
