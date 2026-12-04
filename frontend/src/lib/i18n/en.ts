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
	errors: {
		unauthorized: 'Your session ended. Sign in again.',
		forbidden: 'You do not have permission to do that.',
		notFound: 'That record no longer exists.',
		rateLimited: 'Too many attempts. Wait a few minutes.',
		rateLimitedWithWait_one: 'Too many attempts. Try again in {count} second.',
		rateLimitedWithWait_other: 'Too many attempts. Try again in {count} seconds.',
		server: 'The server could not complete the request. Try again.',
		request: 'The request failed. Try again.',
		network: 'Could not connect to the server.'
	},
	login: {
		title: 'Administration',
		subtitle: 'Sign in with your account.',
		email: 'Email',
		password: 'Password',
		submit: 'Sign in',
		submitting: 'Signing in…',
		failed: 'Could not sign in.'
	},
	setup: {
		title: 'Initial setup',
		subtitle: 'Create the first owner account to start using the app.',
		email: 'Email',
		password: 'Password',
		confirm: 'Confirm password',
		minLength: 'Minimum 12 characters.',
		submit: 'Create owner account',
		submitting: 'Creating account…',
		mismatch: 'Passwords do not match.',
		failed: 'Could not complete initial setup.'
	},
	enums: {
		role: {
			owner: 'Owner',
			manager: 'Manager'
		}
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
