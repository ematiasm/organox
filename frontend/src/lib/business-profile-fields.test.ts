import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import type { BusinessProfile } from './api/client.ts';
import { translate } from './i18n/core.ts';
import { en, type MessagesKey } from './i18n/en.ts';
import { es } from './i18n/es.ts';
import {
	BUSINESS_FIELDS,
	BUSINESS_FIELD_SECTIONS,
	businessPatchFromValues,
	businessValuesFromProfile,
	emptyBusinessValues
} from './business-profile-fields.ts';

function documentFooterField() {
	const field = BUSINESS_FIELDS.find((candidate) => candidate.key === 'document_footer');
	assert.ok(field, 'BUSINESS_FIELDS must include document_footer');
	return field;
}

describe('document_footer descriptor', () => {
	it('is bounded at 300 characters and grouped under documents', () => {
		const field = documentFooterField();
		assert.equal(field.maxLength, 300);
		assert.equal(field.section, 'documents');
		assert.equal(field.inputType, 'text');
		assert.equal(field.labelKey, 'system.business.documentFooter');
		assert.equal(field.helperKey, 'system.business.documentFooterHint');
	});

	it('resolves non-empty localized label, helper, and section keys', () => {
		const field = documentFooterField();
		const documentsSection = BUSINESS_FIELD_SECTIONS.find(
			(section) => section.id === 'documents'
		);
		assert.ok(documentsSection, 'missing documents section descriptor');
		assert.equal(documentsSection.labelKey, 'system.business.documents');

		const helperKey = field.helperKey;
		assert.ok(helperKey, 'document_footer must declare a helperKey');
		const keys: MessagesKey[] = [field.labelKey, helperKey, documentsSection.labelKey];
		for (const [locale, messages] of [
			['en', en],
			['es', es]
		] as const) {
			for (const key of keys) {
				const text: string = translate(messages, key);
				assert.ok(text.trim().length > 0, `${locale}.${key} must not be blank`);
			}
		}
	});
});

describe('business profile values', () => {
	it('includes document_footer in emptyBusinessValues', () => {
		const values = emptyBusinessValues();
		assert.equal(values.document_footer, '');
		assert.deepEqual(
			Object.keys(values).sort(),
			BUSINESS_FIELDS.map((field) => field.key).sort()
		);
	});

	it('reads a legacy profile without document_footer as blank', () => {
		const legacy = {
			trade_name: 'Almacen Don Jose',
			legal_name: null
		} as unknown as BusinessProfile;
		const values = businessValuesFromProfile(legacy);
		assert.equal(values.trade_name, 'Almacen Don Jose');
		assert.equal(values.legal_name, '');
		assert.equal(values.document_footer, '');
		assert.equal(values.bank_name, '');
	});

	it('reads an empty all-null profile with every field blank', () => {
		const empty = Object.fromEntries(
			BUSINESS_FIELDS.map((field) => [field.key, null])
		) as unknown as BusinessProfile;
		const values = businessValuesFromProfile(empty);
		assert.deepEqual(values, emptyBusinessValues());
	});
});

describe('businessPatchFromValues tri-state', () => {
	it('omits unchanged fields', () => {
		const saved = emptyBusinessValues();
		saved.document_footer = 'Gracias por su compra';
		const current = { ...saved };
		assert.deepEqual(businessPatchFromValues(saved, current), {});
	});

	it('sends trimmed updates for changed fields', () => {
		const saved = emptyBusinessValues();
		saved.document_footer = 'Old footer';
		const current = { ...saved, document_footer: '  New footer  ' };
		assert.deepEqual(businessPatchFromValues(saved, current), {
			document_footer: 'New footer'
		});
	});

	it('clears a changed blank or whitespace-only field to null', () => {
		const saved = emptyBusinessValues();
		saved.document_footer = 'Footer';
		const current = { ...saved, document_footer: '   ' };
		assert.deepEqual(businessPatchFromValues(saved, current), {
			document_footer: null
		});
	});
});
