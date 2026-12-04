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
	},
	nav: {
		main: 'Main navigation',
		brand: 'Store',
		brandSubtitle: 'Administration',
		expand: 'Expand',
		collapse: 'Collapse',
		expandMenu: 'Expand menu',
		collapseMenu: 'Collapse menu',
		account: 'Account',
		changePassword: 'Change password',
		signOut: 'Sign out',
		groups: {
			operations: 'Operations',
			catalog: 'Catalog',
			settings: 'Settings',
			system: 'System'
		},
		items: {
			sale: 'Sale',
			sales: 'Sales',
			purchases: 'Purchases',
			products: 'Products',
			customers: 'Customers',
			suppliers: 'Suppliers',
			receivables: 'Receivables',
			payables: 'Payables',
			movements: 'Movements',
			payments: 'Payments',
			users: 'Users'
		}
	},
	theme: {
		light: 'Light',
		dark: 'Dark',
		toLight: 'Switch to light theme',
		toDark: 'Switch to dark theme'
	},
	locale: {
		en: 'English',
		es: 'Spanish',
		switchTo: 'Switch to {language}'
	},
	password: {
		title: 'Change password',
		description: 'Your current session stays signed in. Other sessions will be ended.',
		current: 'Current password',
		next: 'New password',
		submit: 'Change password',
		saving: 'Changing…',
		done: 'Done',
		success: 'Password changed. This session stays signed in; other sessions were ended.',
		errorNetwork: 'Could not change the password. Check your connection and try again.',
		errorUnauthorized: 'The current password is incorrect.',
		errorValidation: 'The new password does not meet the requirements.',
		errorGeneric: 'Could not change the password. Try again.'
	}
};

/** Shape of every UI catalog. */
export type Messages = typeof en;

/** A key path into this catalog, e.g. `'common.save'`. */
export type MessagesKey = MessageKey<Messages>;

/** A plural pair path into this catalog, e.g. `'common.unit'`. */
export type MessagesPluralKey = PluralKey<Messages>;
