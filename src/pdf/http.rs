//! Shared HTTP query contract and response helpers for `/pdf` endpoints.

use axum::body::Body;
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::Response;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::{IntoParams, ToSchema};

use crate::business_profile::model::PublicLetterhead;
use crate::error::AppError;
use crate::settings::model::{AppLocale, AppTimeFormat};
use crate::settings::repository as settings_repository;

/// Paper format for a generated PDF document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PdfFormat {
    A4,
    Ticket80,
}

impl PdfFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            PdfFormat::A4 => "a4",
            PdfFormat::Ticket80 => "ticket80",
        }
    }
}

/// Browser handling of the generated PDF response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PdfDisposition {
    Inline,
    Attachment,
}

impl PdfDisposition {
    pub fn as_str(self) -> &'static str {
        match self {
            PdfDisposition::Inline => "inline",
            PdfDisposition::Attachment => "attachment",
        }
    }
}

/// Common query parameters accepted by every `/pdf` endpoint.
#[derive(Debug, Default, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PdfQuery {
    /// Paper format: `a4` (default) or `ticket80`.
    pub format: Option<PdfFormat>,
    /// Response disposition: `inline` (default) or `attachment`.
    pub disposition: Option<PdfDisposition>,
    /// Document language override: `en` or `es` (defaults to store settings).
    pub lang: Option<AppLocale>,
}

impl PdfQuery {
    pub fn format(&self) -> PdfFormat {
        self.format.unwrap_or(PdfFormat::A4)
    }

    pub fn disposition(&self) -> PdfDisposition {
        self.disposition.unwrap_or(PdfDisposition::Inline)
    }
}

/// Settings and public letterhead shared by PDF document builders.
#[derive(Debug, Clone)]
pub struct PdfContext {
    pub letterhead: PublicLetterhead,
    pub locale: AppLocale,
    pub timezone: String,
    pub time_format: AppTimeFormat,
}

impl PdfContext {
    pub fn labels(&self) -> crate::pdf::i18n::PdfLabels {
        crate::pdf::i18n::PdfLabels::new(self.locale)
    }
}

/// Sanitize a document number into a safe ASCII PDF filename ending in `.pdf`.
pub fn sanitize_pdf_filename(doc_number: &str) -> String {
    let mut sanitized = String::new();
    let mut last_was_dot = false;
    for ch in doc_number.trim().chars() {
        match ch {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => {
                sanitized.push(ch);
                last_was_dot = false;
            }
            '.' if !sanitized.is_empty() && !last_was_dot => {
                sanitized.push('.');
                last_was_dot = true;
            }
            _ => {}
        }
    }
    let trimmed = sanitized.trim_matches('.');
    let base = if trimmed.is_empty() {
        "document"
    } else if trimmed.len() > 4 && trimmed[trimmed.len() - 4..].eq_ignore_ascii_case(".pdf") {
        &trimmed[..trimmed.len() - 4]
    } else {
        trimmed
    };
    let base = if base.is_empty() { "document" } else { base };
    format!("{base}.pdf")
}

/// Build the HTTP response carrying a generated PDF with the contract headers.
pub fn pdf_response(bytes: Vec<u8>, filename: &str, disposition: PdfDisposition) -> Response {
    let safe_filename = sanitize_pdf_filename(filename);
    let content_disposition = format!("{}; filename=\"{}\"", disposition.as_str(), safe_filename);
    let fallback_disposition = match disposition {
        PdfDisposition::Inline => "inline; filename=\"document.pdf\"",
        PdfDisposition::Attachment => "attachment; filename=\"document.pdf\"",
    };

    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/pdf"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&content_disposition)
            .unwrap_or_else(|_| HeaderValue::from_static(fallback_disposition)),
    );
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

/// Load the public letterhead and general settings needed to render a PDF.
pub async fn resolve_pdf_context(
    pool: &PgPool,
    lang_override: Option<AppLocale>,
) -> Result<PdfContext, AppError> {
    let letterhead = crate::business_profile::service::load_public_letterhead(pool)
        .await
        .map_err(AppError::from)?;
    let settings = settings_repository::get(pool).await.map_err(|err| {
        tracing::error!(error = %err, "failed to load settings for PDF context");
        AppError::Internal(err.to_string())
    })?;
    Ok(PdfContext {
        letterhead,
        locale: lang_override.unwrap_or(settings.locale),
        timezone: settings.timezone,
        time_format: settings.time_format,
    })
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderMap;

    use super::*;

    #[test]
    fn sanitize_preserves_safe_document_numbers() {
        assert_eq!(sanitize_pdf_filename("V-42"), "V-42.pdf");
        assert_eq!(sanitize_pdf_filename("INV_2026.01"), "INV_2026.01.pdf");
        assert_eq!(sanitize_pdf_filename("  S-7  "), "S-7.pdf");
    }

    #[test]
    fn sanitize_strips_traversal_quotes_crlf_and_invalid_chars() {
        let dirty = "../../etc/passwd\r\n\"evil\"; foo\\bar";
        let cleaned = sanitize_pdf_filename(dirty);
        assert_eq!(cleaned, "etcpasswdevilfoobar.pdf");
        assert!(cleaned.ends_with(".pdf"));
        assert!(
            cleaned
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        );
        assert!(!cleaned.contains(".."));
        assert!(!cleaned.contains('/'));
        assert!(!cleaned.contains('\\'));
        assert!(!cleaned.contains('"'));
        assert!(!cleaned.contains('\r'));
        assert!(!cleaned.contains('\n'));
    }

    #[test]
    fn sanitize_falls_back_when_nothing_safe_remains() {
        assert_eq!(sanitize_pdf_filename(""), "document.pdf");
        assert_eq!(sanitize_pdf_filename("   \r\n/\".."), "document.pdf");
        assert_eq!(sanitize_pdf_filename("ñandú"), "and.pdf");
    }

    #[test]
    fn pdf_response_sets_contract_headers_for_inline_and_attachment() {
        let inline = pdf_response(b"%PDF-1.4".to_vec(), "V-42.pdf", PdfDisposition::Inline);
        assert_eq!(inline.status(), StatusCode::OK);
        assert_headers(
            inline.headers(),
            "application/pdf",
            "inline; filename=\"V-42.pdf\"",
            "nosniff",
            "private, no-store",
        );

        let attachment = pdf_response(b"%PDF-1.4".to_vec(), "S-9.pdf", PdfDisposition::Attachment);
        assert_headers(
            attachment.headers(),
            "application/pdf",
            "attachment; filename=\"S-9.pdf\"",
            "nosniff",
            "private, no-store",
        );
    }

    #[test]
    fn pdf_response_sanitizes_dirty_filenames() {
        let response = pdf_response(
            b"%PDF-1.4".to_vec(),
            "V 42\r\n\"evil\".pdf",
            PdfDisposition::Attachment,
        );
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_DISPOSITION)
                .and_then(|value| value.to_str().ok()),
            Some("attachment; filename=\"V42evil.pdf\"")
        );
    }

    #[test]
    fn query_enums_default_to_a4_inline_and_parse_locale() {
        let query = PdfQuery::default();
        assert_eq!(query.format(), PdfFormat::A4);
        assert_eq!(query.disposition(), PdfDisposition::Inline);

        let parsed: PdfQuery =
            serde_json::from_str(r#"{"format":"ticket80","disposition":"attachment","lang":"es"}"#)
                .expect("valid query");
        assert_eq!(parsed.format(), PdfFormat::Ticket80);
        assert_eq!(parsed.disposition(), PdfDisposition::Attachment);
        assert_eq!(parsed.lang, Some(AppLocale::Es));
    }

    fn assert_headers(
        headers: &HeaderMap,
        content_type: &str,
        content_disposition: &str,
        nosniff: &str,
        cache_control: &str,
    ) {
        assert_eq!(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some(content_type)
        );
        assert_eq!(
            headers
                .get(header::CONTENT_DISPOSITION)
                .and_then(|value| value.to_str().ok()),
            Some(content_disposition)
        );
        assert_eq!(
            headers
                .get("x-content-type-options")
                .and_then(|value| value.to_str().ok()),
            Some(nosniff)
        );
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some(cache_control)
        );
    }
}
