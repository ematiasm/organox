//! Domain types for the store business profile.

use chrono::{DateTime, Utc};

/// Persisted business profile as stored in the singleton row.
///
/// Every profile field is optional: a store that has not filled its profile
/// yet stores `None` everywhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusinessProfile {
    pub trade_name: Option<String>,
    pub legal_name: Option<String>,
    pub address: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub tax_id: Option<String>,
    pub document_footer: Option<String>,
    pub bank_name: Option<String>,
    pub bank_account: Option<String>,
    pub bank_account_holder: Option<String>,
    pub bank_note: Option<String>,
    /// Whether a logo image is stored. Computed without selecting the
    /// image bytes, so profile reads never haul the blob along.
    pub has_logo: bool,
    pub updated_at: DateTime<Utc>,
}

/// Validated profile fields ready to persist (the row without `updated_at`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BusinessProfileData {
    pub trade_name: Option<String>,
    pub legal_name: Option<String>,
    pub address: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub tax_id: Option<String>,
    pub document_footer: Option<String>,
    pub bank_name: Option<String>,
    pub bank_account: Option<String>,
    pub bank_account_holder: Option<String>,
    pub bank_note: Option<String>,
}

impl BusinessProfileData {
    /// Whether every field is absent (an untouched empty profile).
    pub fn is_empty(&self) -> bool {
        self.trade_name.is_none()
            && self.legal_name.is_none()
            && self.address.is_none()
            && self.phone.is_none()
            && self.email.is_none()
            && self.tax_id.is_none()
            && self.document_footer.is_none()
            && self.bank_name.is_none()
            && self.bank_account.is_none()
            && self.bank_account_holder.is_none()
            && self.bank_note.is_none()
    }
}

/// Stored business logo image: raw bytes plus the canonical MIME type
/// detected from the bytes when they were uploaded (never client-supplied).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredLogo {
    pub data: Vec<u8>,
    pub content_type: String,
}

/// Public business letterhead safe to render on generated PDF documents.
///
/// Deliberately excludes every owner-only bank column: the projection is the
/// single boundary document generation reads through, so bank details can
/// never leak into a PDF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicLetterhead {
    pub trade_name: Option<String>,
    pub legal_name: Option<String>,
    pub address: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub tax_id: Option<String>,
    pub document_footer: Option<String>,
    pub logo: Option<StoredLogo>,
}

impl From<&BusinessProfile> for BusinessProfileData {
    fn from(profile: &BusinessProfile) -> Self {
        Self {
            trade_name: profile.trade_name.clone(),
            legal_name: profile.legal_name.clone(),
            address: profile.address.clone(),
            phone: profile.phone.clone(),
            email: profile.email.clone(),
            tax_id: profile.tax_id.clone(),
            document_footer: profile.document_footer.clone(),
            bank_name: profile.bank_name.clone(),
            bank_account: profile.bank_account.clone(),
            bank_account_holder: profile.bank_account_holder.clone(),
            bank_note: profile.bank_note.clone(),
        }
    }
}
