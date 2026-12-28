import type { BusinessProfile } from '$lib/api/client';
import type { MessagesKey } from '$lib/i18n/en.ts';

export type BusinessFieldKey =
	| 'trade_name'
	| 'legal_name'
	| 'address'
	| 'phone'
	| 'email'
	| 'tax_id'
	| 'document_footer'
	| 'bank_name'
	| 'bank_account'
	| 'bank_account_holder'
	| 'bank_note';

export type BusinessValues = Record<BusinessFieldKey, string>;

export type BusinessFieldSectionId = 'identity' | 'contact' | 'bank' | 'documents';

export interface BusinessFieldDescriptor {
	key: BusinessFieldKey;
	labelKey: MessagesKey;
	helperKey?: MessagesKey;
	section: BusinessFieldSectionId;
	inputType: 'text' | 'email' | 'tel';
	maxLength: number;
}

export interface BusinessFieldSectionDescriptor {
	id: BusinessFieldSectionId;
	labelKey: MessagesKey;
}

/**
 * The eleven business-profile fields in the order and grouping the forms
 * render them: identity, contact, bank details, then document settings. This
 * is the single definition both the System business tab and first-run setup
 * render from.
 */
export const BUSINESS_FIELDS: BusinessFieldDescriptor[] = [
	{
		key: 'trade_name',
		labelKey: 'system.business.tradeName',
		section: 'identity',
		inputType: 'text',
		maxLength: 200
	},
	{
		key: 'legal_name',
		labelKey: 'system.business.legalName',
		section: 'identity',
		inputType: 'text',
		maxLength: 200
	},
	{
		key: 'tax_id',
		labelKey: 'system.business.taxId',
		section: 'identity',
		inputType: 'text',
		maxLength: 32
	},
	{
		key: 'address',
		labelKey: 'system.business.address',
		section: 'contact',
		inputType: 'text',
		maxLength: 500
	},
	{
		key: 'phone',
		labelKey: 'system.business.phone',
		section: 'contact',
		inputType: 'tel',
		maxLength: 40
	},
	{
		key: 'email',
		labelKey: 'system.business.email',
		section: 'contact',
		inputType: 'email',
		maxLength: 254
	},
	{
		key: 'bank_name',
		labelKey: 'system.business.bankName',
		section: 'bank',
		inputType: 'text',
		maxLength: 120
	},
	{
		key: 'bank_account',
		labelKey: 'system.business.bankAccount',
		section: 'bank',
		inputType: 'text',
		maxLength: 64
	},
	{
		key: 'bank_account_holder',
		labelKey: 'system.business.bankAccountHolder',
		section: 'bank',
		inputType: 'text',
		maxLength: 200
	},
	{
		key: 'bank_note',
		labelKey: 'system.business.bankNote',
		section: 'bank',
		inputType: 'text',
		maxLength: 500
	},
	{
		key: 'document_footer',
		labelKey: 'system.business.documentFooter',
		helperKey: 'system.business.documentFooterHint',
		section: 'documents',
		inputType: 'text',
		maxLength: 300
	}
];

export const BUSINESS_FIELD_SECTIONS: BusinessFieldSectionDescriptor[] = [
	{ id: 'identity', labelKey: 'system.business.identity' },
	{ id: 'contact', labelKey: 'system.business.contact' },
	{ id: 'bank', labelKey: 'system.business.bank' },
	{ id: 'documents', labelKey: 'system.business.documents' }
];

/** Blank values for every business field (a new or not-yet-filled profile). */
export function emptyBusinessValues(): BusinessValues {
	return Object.fromEntries(BUSINESS_FIELDS.map((field) => [field.key, ''])) as BusinessValues;
}

/** Form values for a stored profile: a `null` field reads as blank. */
export function businessValuesFromProfile(profile: BusinessProfile): BusinessValues {
	const values = emptyBusinessValues();
	for (const field of BUSINESS_FIELDS) {
		values[field.key] = profile[field.key] ?? '';
	}
	return values;
}

/**
 * Tri-state PATCH body: only fields whose raw string changed travel, as their
 * trimmed value, or `null` when blank after trimming so the server clears it.
 */
export function businessPatchFromValues(
	saved: BusinessValues,
	current: BusinessValues
): Record<string, string | null> {
	const patch: Record<string, string | null> = {};
	for (const field of BUSINESS_FIELDS) {
		if (current[field.key] !== saved[field.key]) {
			const trimmed = current[field.key].trim();
			patch[field.key] = trimmed ? trimmed : null;
		}
	}
	return patch;
}
