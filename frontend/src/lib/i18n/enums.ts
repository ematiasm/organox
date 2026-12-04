import type { MessagesKey } from './en.ts';

/**
 * Wire value to label key. The wire value is never translated: it is what the
 * API exchanges and what the database stores, so only the label a human reads
 * comes from the catalog. A domain registers its own map here the first time a
 * screen needs it, instead of repeating a ternary at every call site.
 */
export const ROLE_LABEL = {
	owner: 'enums.role.owner',
	manager: 'enums.role.manager'
} as const satisfies Record<string, MessagesKey>;

/** The label key for a wire value, or `null` when the catalog has none. */
export function labelKey(map: Record<string, MessagesKey>, value: string): MessagesKey | null {
	return map[value] ?? null;
}
