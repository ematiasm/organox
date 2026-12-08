/**
 * The product-group rules the catalog drawer asks before it saves a cost or a
 * category (odd/tasks/product-groups.md, T6, S15/S23;
 * odd/tasks/product-group-shared-category.md, T2, S5/S7).
 *
 * A group with `share_cost = true` owns one cost and a group with
 * `share_category = true` owns one category, so editing a variant's cost or
 * category rewrites its siblings too. The server refuses an unconfirmed edit
 * with `409`; the drawer warns first, and this predicate is the warning's only
 * source, so the code under test is the code that runs.
 */

/** The two values a group can own for all of its members. */
export type GroupSyncPolicy = 'cost' | 'category';

/** What the drawer knows about the save when the operator submits it. */
export type GroupSyncCheck = {
	/** The group's `share_cost` policy; `null` when the product has no group. */
	shareCost: boolean | null | undefined;
	/** The group's `share_category` policy; `null` when the product has no group. */
	shareCategory: boolean | null | undefined;
	/** How many other variants the group has; `null` while that is unknown. */
	siblingCount: number | null;
	/** The cost the product stores right now, or `null` when it has none. */
	storedCost: string | null;
	/** The cost the request names; `undefined` when the edit leaves it alone. */
	nextCost: string | undefined;
	/** The category the product stores right now, or `null` when it has none. */
	storedCategory: string | null;
	/** The category the request names; `undefined` when the edit leaves it alone,
	 * `null` when it clears it (a category, unlike a cost, can be cleared). */
	nextCategory: string | null | undefined;
	/** Whether the save keeps the product in the group it is in. */
	staysInGroup: boolean;
	/** Whether the operator already consented to rewriting the siblings. */
	confirmed: boolean;
};

/** The warning the drawer shows: which policies spread, and over how many siblings. */
export type GroupSyncPending = {
	/** The policies this save propagates; the cost comes first when both change, and
	 * a single answer covers both because one consent covers the whole save. */
	policies: GroupSyncPolicy[];
	/** The variants other than the edited one that the save rewrites. */
	siblings: number;
};

/** A cost the request names and the row does not already carry. */
function costChanges(check: GroupSyncCheck): boolean {
	if (check.shareCost !== true) return false;
	if (check.nextCost === undefined) return false;
	return check.storedCost === null || Number(check.nextCost) !== Number(check.storedCost);
}

/** A category the request names and the row does not already carry. */
function categoryChanges(check: GroupSyncCheck): boolean {
	if (check.shareCategory !== true) return false;
	if (check.nextCategory === undefined) return false;
	return check.nextCategory !== check.storedCategory;
}

/**
 * The siblings the operator must confirm, or `null` when no confirmation is
 * needed.
 *
 * An unknown count is not a reason to ask: a guess is worse than letting the
 * server be the guard, and its `409` names the real number. An unchanged value
 * is not an edit, and a membership change is not a propagation. One consent
 * covers both policies, because the server has one `confirm_group_sync` flag,
 * so a save that changes both values answers once naming both: the operator
 * must see that confirming rewrites the cost *and* the category, and the cost
 * comes first because it is the one that also moves a sale price.
 */
export function groupSyncConfirmation(check: GroupSyncCheck): GroupSyncPending | null {
	if (check.confirmed) return null;
	if (!check.staysInGroup) return null;

	const siblings = check.siblingCount !== null && check.siblingCount > 0 ? check.siblingCount : null;
	if (siblings === null) return null;

	const policies: GroupSyncPolicy[] = [];
	if (costChanges(check)) policies.push('cost');
	if (categoryChanges(check)) policies.push('category');
	return policies.length > 0 ? { policies, siblings } : null;
}
