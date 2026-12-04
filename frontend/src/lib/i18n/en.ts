/**
 * English UI catalog. This file declares the shape every catalog must have:
 * `es.ts` is checked against `Messages`, and `MessagesKey` rejects an unknown
 * key at compile time, so a missing or extra key fails `svelte-check` instead
 * of surfacing as a blank label in the browser.
 *
 * Keys are dotted paths in the domain groups. A plural pair is `key_one` /
 * `key_other` and is read through `tp()`, never by concatenating an `'s'`.
 * A status word that inflects for gender in Spanish belongs to its domain
 * group (`products.active`); `enums.active` covers masculine nouns only.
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
		no: 'No',
		name: 'Name',
		type: 'Type',
		document: 'Document',
		email: 'Email',
		phone: 'Phone',
		balance: 'Balance',
		creditLimit: 'Credit limit',
		status: 'Status',
		identification: 'Identification',
		pricing: 'Pricing',
		stock: 'Stock',
		description: 'Description',
		includeInactive: 'Include deactivated',
		previous: 'Previous',
		next: 'Next',
		pageOf: 'Page {page} of {total}',
		activate: 'Activate',
		deactivate: 'Deactivate',
		confirmDeactivation: 'Confirm deactivation',
		activating: 'Activating…',
		deactivating: 'Deactivating…',
		saving: 'Saving…',
		unlimited: 'Unlimited',
		cashOnly: '{amount} (cash only)',
		created: 'Created',
		updated: 'Updated',
		serverValidates: 'The server validates every field; its answer is the error message.',
		serverRejected: 'The server rejected the change (HTTP {status}).',
		serverUnreachable: 'Could not reach the server. Try again.'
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
		active: 'Active',
		inactive: 'Inactive',
		role: {
			owner: 'Owner',
			manager: 'Manager'
		},
		productKind: {
			product: 'Product',
			service: 'Service'
		},
		movementReason: {
			purchase: 'Purchase',
			sale: 'Sale',
			return: 'Return',
			purchaseReturn: 'Purchase return',
			adjustment: 'Adjustment',
			loss: 'Loss'
		},
		walletMovementKind: {
			salePayment: 'Sale payment',
			saleRefund: 'Sale refund',
			accountPayment: 'Account payment',
			creditRefund: 'Credit refund',
			purchasePayment: 'Purchase payment',
			purchaseRefund: 'Purchase refund',
			supplierAccountPayment: 'Supplier account payment',
			supplierCreditRefund: 'Supplier credit refund',
			expense: 'Expense',
			adjustmentIn: 'Adjustment in',
			adjustmentOut: 'Adjustment out'
		}
	},
	validation: {
		decimal:
			'Enter digits only, with one "." or "," as the decimal separator, no thousands separator, and at most {decimals} decimals.'
	},
	products: {
		title: 'Products',
		new: 'New product',
		create: 'Create product',
		edit: 'Edit product',
		searchPlaceholder: 'Search by name…',
		emptySearch: 'No products match “{term}”.',
		empty: 'No products have been added yet.',
		total_one: '{count} product',
		total_other: '{count} products',
		range_one: '{from}–{to} of {count} product',
		range_other: '{from}–{to} of {count} products',
		sku: 'SKU',
		cost: 'Cost',
		price: 'Price',
		salePrice: 'Sale price',
		markup: 'Markup',
		markupPercent: 'Markup %',
		minStock: 'Min stock',
		optionalMinStock: 'Optional low-stock threshold',
		low: 'low',
		pricingHint:
			'Cost, sale price and markup stay in sync: type in any of them and the other two follow.',
		costRequired: 'A cost is required: a percentage of nothing is not a price.',
		servicesNoStock: 'Services do not track stock.',
		details: 'Product details',
		lastPurchase: 'Last purchase',
		differs: 'differs',
		onHand: 'On hand',
		createdUpdated: 'Created {created} · Updated {updated}',
		movements: 'Stock movements',
		noMovements: 'No movements recorded yet.',
		movementsTruncated:
			'Newest first. The endpoint returns up to 50; older movements may exist.',
		notFound: 'Product not found',
		notFoundDescription: 'This product does not exist. The link may be stale.'
	},
	customers: {
		title: 'Customers',
		new: 'New customer',
		create: 'Create customer',
		edit: 'Edit customer',
		searchPlaceholder: 'Search by name or document…',
		emptySearch: 'No customers match “{term}”.',
		empty: 'No customers have been added yet.',
		total_one: '{count} customer',
		total_other: '{count} customers',
		range_one: '{from}–{to} of {count} customer',
		range_other: '{from}–{to} of {count} customers',
		details: 'Customer details',
		creditLimitHint: 'Leave empty for no limit; enter 0 for cash only.',
		creditLimitPlaceholder: 'Unlimited (leave empty)',
		notFound: 'Customer not found',
		notFoundDescription: 'This customer does not exist. The link may be stale.'
	},
	suppliers: {
		title: 'Suppliers',
		new: 'New supplier',
		create: 'Create supplier',
		edit: 'Edit supplier',
		searchPlaceholder: 'Search by name or document…',
		emptySearch: 'No suppliers match “{term}”.',
		empty: 'No suppliers have been added yet.',
		total_one: '{count} supplier',
		total_other: '{count} suppliers',
		range_one: '{from}–{to} of {count} supplier',
		range_other: '{from}–{to} of {count} suppliers',
		details: 'Supplier details',
		creditLimitHint: 'Leave empty for no limit; enter 0 for cash only.',
		creditLimitPlaceholder: 'Unlimited (leave empty)',
		notFound: 'Supplier not found',
		notFoundDescription: 'This supplier does not exist. The link may be stale.'
	},
	payments: {
		title: 'Payments',
		description:
			'Wallets hold the money; a payment method says which wallet a charge pays into. Rows are deactivated, never deleted, so the ledger stays readable.',
		wallets: 'Wallets',
		walletTotal_one: '{count} wallet',
		walletTotal_other: '{count} wallets',
		newWallet: 'New wallet',
		walletPlaceholder: 'e.g. Cash box',
		walletName: 'Wallet name',
		saveName: 'Save name',
		createWallet: 'Create wallet',
		walletsEmpty: 'No wallets yet. Create one above, then add a payment method that pays into it.',
		inactiveWallet: '{name} (inactive)',
		rename: 'Rename',
		movements: 'Movements',
		hideMovements: 'Hide movements',
		recentMovements: 'Recent movements',
		newestFirstUpTo: 'Newest first · up to {limit}',
		loadingMovements: 'Loading movements…',
		noMovements: 'No movements recorded yet.',
		movementsTruncated:
			'Newest first. The endpoint returns up to {limit}; older movements may exist.',
		kind: 'Kind',
		amount: 'Amount',
		noteOptional: 'Note (optional)',
		recordMovement: 'Record movement',
		saleOnly: 'Sale payments enter a wallet by charging a sale, not by hand.',
		methods: 'Payment methods',
		methodTotal_one: '{count} method',
		methodTotal_other: '{count} methods',
		newMethod: 'New method',
		methodPlaceholder: 'e.g. Card',
		paysInto: 'Pays into',
		selectWallet: 'Select a wallet',
		createMethod: 'Create method',
		methodsEmpty: 'No payment methods yet. Create one above; it needs a wallet to pay into.',
		methodName: 'Method name',
		methodsNote:
			'Methods are deactivated rather than deleted; deactivating only stops new charges. Past movements keep the wallet they reached.',
		walletCreateFailed: 'Could not create the wallet.',
		walletRenameFailed: 'Could not rename the wallet.',
		walletStatusFailed: 'Could not change the wallet status.',
		movementsLoadFailed: 'Could not load the wallet movements.',
		movementRecordFailed: 'Could not record the movement.',
		methodCreateFailed: 'Could not create the payment method.',
		methodUpdateFailed: 'Could not update the payment method.',
		methodStatusFailed: 'Could not change the payment method status.'
	},
	users: {
		title: 'Users',
		new: 'New user',
		create: 'Create user',
		creating: 'Creating…',
		empty: 'No users have been added yet.',
		ownerOnly: 'Only the owner role can manage users.',
		role: 'Role',
		password: 'Password',
		confirmPassword: 'Confirm password',
		newPassword: 'New password',
		mismatch: 'Passwords do not match.',
		createDescription:
			'Create an account for an owner or manager. Passwords require at least 12 characters.',
		createFailed: 'Could not create the user. Check your connection and try again.',
		resetPassword: 'Reset password',
		resetPasswordFor: 'Reset password for {email}',
		resetDescription:
			'Set a new password for {email}. The owner does not need the current password.',
		thisUser: 'this user',
		resetDone:
			'Password reset for {email}. All sessions of that user were ended; if it was your own account, this session stays signed in.',
		resetting: 'Resetting…',
		resetFailed: 'Could not reset the password. Check your connection and try again.',
		done: 'Done',
		total_one: '{count} user',
		total_other: '{count} users'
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
