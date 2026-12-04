/**
 * English UI catalog. This file declares the shape every catalog must have:
 * `es.ts` is checked against `Messages`, and `MessagesKey` rejects an unknown
 * key at compile time, so a missing or extra key fails `svelte-check` instead
 * of surfacing as a blank label in the browser.
 *
 * Keys are dotted paths in the domain groups. A plural pair is `key_one` /
 * `key_other` and is read through `tp()`, never by concatenating an `'s'`.
 * Status words that inflect for gender in Spanish belong to their domain group
 * (`products.active`), not here.
 */

import type { MessageKey, PluralKey } from './core.ts';

export const en = {
	common: {
		save: 'Save changes',
		cancel: 'Cancel',
		close: 'Close',
		create: 'Create',
		edit: 'Edit',
		delete: 'Delete',
		confirm: 'Confirm',
		search: 'Search',
		clear: 'Clear',
		optional: 'Optional',
		unchangedWhenEmpty: 'Unchanged when empty',
		none: '—',
		loading: 'Loading…',
		actions: 'Actions',
		yes: 'Yes',
		no: 'No'
	}
};

/** Shape of every UI catalog. */
export type Messages = typeof en;

/** A key path into this catalog, e.g. `'common.save'`. */
export type MessagesKey = MessageKey<Messages>;

/** A plural pair path into this catalog, e.g. `'common.unit'`. */
export type MessagesPluralKey = PluralKey<Messages>;
