//! Minimal embedded Typst world and PDF compilation entry points.

use std::path::PathBuf;
use std::sync::LazyLock;

use typst::diag::{FileError, FileResult, SourceDiagnostic};
use typst::foundations::{Binding, Bytes, Dict, Str, Value};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt as _, World};
use typst_layout::PagedDocument;
use typst_pdf::PdfOptions;

use crate::business_profile::model::StoredLogo;

const COMMON_TYP: &str = include_str!("templates/_common.typ");
const BASE_A4_TYP: &str = include_str!("templates/_base_a4.typ");
const BASE_TICKET_TYP: &str = include_str!("templates/_base_ticket80.typ");

/// Bundled fonts parsed once from `typst_assets::fonts()`.
static FONTS: LazyLock<Vec<Font>> = LazyLock::new(|| {
    typst_assets::fonts()
        .flat_map(|data| Font::iter(Bytes::new(data)))
        .collect()
});

/// Font metadata matching [`FONTS`], cached once per process.
static FONT_BOOK: LazyLock<LazyHash<FontBook>> =
    LazyLock::new(|| LazyHash::new(FontBook::from_fonts(FONTS.iter())));

/// Base Typst standard library without request-specific inputs.
static BASE_LIBRARY: LazyLock<Library> = LazyLock::new(|| Library::builder().build());

#[derive(Debug, thiserror::Error)]
pub enum PdfError {
    #[error("unknown template {0:?}")]
    UnknownTemplate(String),
    #[error("invalid template path {0:?}")]
    InvalidTemplatePath(String),
    #[error("invalid PDF payload: {0}")]
    InvalidPayload(String),
    #[error("typst compilation failed: {0}")]
    Compilation(String),
    #[error("PDF export failed: {0}")]
    Export(String),
    #[error("PDF rendering task failed: {0}")]
    Task(String),
}

struct LogoAsset {
    path: &'static str,
    bytes: Bytes,
}

impl LogoAsset {
    fn from_stored(logo: StoredLogo) -> Self {
        let content_type = logo.content_type.trim().to_ascii_lowercase();
        let path = match content_type.as_str() {
            "image/jpeg" | "image/jpg" => "/logo.jpg",
            "image/webp" => "/logo.webp",
            _ => "/logo.png",
        };
        Self {
            path,
            bytes: Bytes::new(logo.data),
        }
    }

    fn matches_path(&self, vpath: &str) -> bool {
        vpath == self.path
            || vpath == "/logo"
            || matches!(vpath, "/logo.png" | "/logo.jpg" | "/logo.webp")
    }
}

fn template_source(vpath: &str) -> Option<&'static str> {
    match vpath {
        "/templates/_common.typ" => Some(COMMON_TYP),
        "/templates/_base_a4.typ" => Some(BASE_A4_TYP),
        "/templates/_base_ticket80.typ" => Some(BASE_TICKET_TYP),
        _ => None,
    }
}

fn normalize_template_path(raw: &str) -> Result<String, PdfError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\\') {
        return Err(PdfError::InvalidTemplatePath(raw.to_string()));
    }
    let rooted = if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    };
    if template_source(&rooted).is_some() {
        return Ok(rooted);
    }
    let candidate = format!("/templates/{}", rooted.trim_start_matches('/'));
    if template_source(&candidate).is_some() {
        return Ok(candidate);
    }
    Err(PdfError::UnknownTemplate(raw.to_string()))
}

fn library_with_payload(payload: &str) -> Library {
    let mut library = (*BASE_LIBRARY).clone();
    let mut scope = library.global.scope().clone();
    let mut inputs = Dict::new();
    inputs.insert(Str::from("payload"), Value::Str(Str::from(payload)));
    scope.bind(
        "sys".into(),
        Binding::detached(typst::foundations::sys::module(inputs)),
    );
    library.global = library.global.clone().with_scope(scope);
    library
}

fn payload_with_logo(payload_json: &str, logo: Option<&LogoAsset>) -> Result<String, PdfError> {
    let mut value: serde_json::Value = serde_json::from_str(payload_json)
        .map_err(|err| PdfError::InvalidPayload(err.to_string()))?;
    let Some(object) = value.as_object_mut() else {
        return Err(PdfError::InvalidPayload(
            "payload must be a JSON object".to_string(),
        ));
    };
    match logo {
        Some(asset) => {
            object.insert(
                "logo_path".to_string(),
                serde_json::Value::String(asset.path.to_string()),
            );
        }
        None => {
            object.remove("logo_path");
        }
    }
    serde_json::to_string(&value).map_err(|err| PdfError::InvalidPayload(err.to_string()))
}

/// Minimal self-contained Typst world backed by embedded templates, fonts and
/// an optional in-memory logo file.
pub struct OrganoxWorld {
    main: FileId,
    library: LazyHash<Library>,
    logo: Option<LogoAsset>,
}

impl OrganoxWorld {
    fn new(
        template_path: &str,
        payload_json: &str,
        logo: Option<StoredLogo>,
    ) -> Result<Self, PdfError> {
        let normalized = normalize_template_path(template_path)?;
        let vpath = VirtualPath::new(&normalized)
            .map_err(|_| PdfError::InvalidTemplatePath(template_path.to_string()))?;
        let main = RootedPath::new(VirtualRoot::Project, vpath).intern();
        let logo = logo.map(LogoAsset::from_stored);
        let payload = payload_with_logo(payload_json, logo.as_ref())?;
        Ok(Self {
            main,
            library: LazyHash::new(library_with_payload(&payload)),
            logo,
        })
    }
}

impl World for OrganoxWorld {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &FONT_BOOK
    }

    fn main(&self) -> FileId {
        self.main
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if !matches!(id.root(), VirtualRoot::Project) {
            return Err(FileError::AccessDenied);
        }
        let vpath = id.vpath().get_with_slash();
        match template_source(vpath) {
            Some(text) => Ok(Source::new(id, text.to_string())),
            None => Err(FileError::NotFound(PathBuf::from(vpath))),
        }
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        if !matches!(id.root(), VirtualRoot::Project) {
            return Err(FileError::AccessDenied);
        }
        let vpath = id.vpath().get_with_slash();
        if let Some(text) = template_source(vpath) {
            return Ok(Bytes::from_string(text));
        }
        if let Some(logo) = &self.logo
            && logo.matches_path(vpath)
        {
            return Ok(logo.bytes.clone());
        }
        Err(FileError::NotFound(PathBuf::from(vpath)))
    }

    fn font(&self, index: usize) -> Option<Font> {
        FONTS.get(index).cloned()
    }

    fn today(
        &self,
        _offset: Option<typst::foundations::Duration>,
    ) -> Option<typst::foundations::Datetime> {
        None
    }
}

fn diagnostic_text(errors: &[SourceDiagnostic]) -> String {
    errors
        .iter()
        .map(|diagnostic| {
            let mut text = diagnostic.message.to_string();
            for hint in &diagnostic.hints {
                text.push_str("; hint: ");
                text.push_str(hint.v.as_str());
            }
            text
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Compile a template and export it to PDF synchronously.
pub fn compile_pdf_sync(
    template_path: &str,
    payload_json: &str,
    logo: Option<StoredLogo>,
) -> Result<Vec<u8>, PdfError> {
    let world = OrganoxWorld::new(template_path, payload_json, logo)?;
    let warned = typst::compile::<PagedDocument>(&world);
    for warning in &warned.warnings {
        tracing::debug!(warning = %warning.message, "typst compilation warning");
    }
    let document = warned
        .output
        .map_err(|errors| PdfError::Compilation(diagnostic_text(&errors)))?;
    typst_pdf::pdf(&document, &PdfOptions::default())
        .map_err(|errors| PdfError::Export(diagnostic_text(&errors)))
}

/// Compile a template and export it to PDF on the blocking thread pool.
pub async fn render_pdf(
    template_path: &str,
    payload_json: &str,
    logo: Option<StoredLogo>,
) -> Result<Vec<u8>, PdfError> {
    let template_path = template_path.to_string();
    let payload_json = payload_json.to_string();
    tokio::task::spawn_blocking(move || compile_pdf_sync(&template_path, &payload_json, logo))
        .await
        .map_err(|err| PdfError::Task(err.to_string()))?
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD as BASE64;

    use super::*;
    use serde_json::json;
    use typst::layout::{Frame, FrameItem, Point};
    use typst_layout::Page;

    const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAIAQMAAAD+wSzIAAAAIGNIUk0AAHomAACAhAAA+gAAAIDoAAB1MAAA6mAAADqYAAAXcJy6UTwAAAADUExURcgeHhaI+J4AAAAHdElNRQfqDBsXDRcW9+GkAAAAJXRFWHRkYXRlOmNyZWF0ZQAyMDI2LTEyLTI3VDIzOjEzOjIzKzAwOjAwQ6u4NwAAACV0RVh0ZGF0ZTptb2RpZnkAMjAyNi0xMi0yN1QyMzoxMzoyMyswMDowMDL2AIsAAAAodEVYdGRhdGU6dGltZXN0YW1wADIwMjYtMTItMjdUMjM6MTM6MjMrMDA6MDBl4yFUAAAAC0lEQVQI12NgQAUAABAAAaHFIcEAAAAASUVORK5CYII=";
    const JPEG_B64: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAMCAgICAgMCAgIDAwMDBAYEBAQEBAgGBgUGCQgKCgkICQkKDA8MCgsOCwkJDRENDg8QEBEQCgwSExIQEw8QEBD/2wBDAQMDAwQDBAgEBAgQCwkLEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBD/wAARCAAIAAgDAREAAhEBAxEB/8QAFAABAAAAAAAAAAAAAAAAAAAACP/EABQQAQAAAAAAAAAAAAAAAAAAAAD/xAAVAQEBAAAAAAAAAAAAAAAAAAAHCP/EABQRAQAAAAAAAAAAAAAAAAAAAAD/2gAMAwEAAhEDEQA/AC0qMdP/2Q==";
    const WEBP_B64: &str =
        "UklGRjQAAABXRUJQVlA4ICgAAABwAQCdASoIAAgAAgA0JaACdAF1AAD+71EuuLmyIo/+Ur/43f7suYQA";

    fn payload(extra: serde_json::Value) -> String {
        let mut value = json!({
            "locale": "en",
            "title": "Sale",
            "doc_number": "S-42",
            "status": "Completed",
            "standard_notice": "Internal document — Not a tax invoice",
            "emitted_at": "3/5/26, 1:05 PM",
            "labels": {
                "page": "Page",
                "issued": "Issued",
                "tax_id": "Tax ID"
            },
            "letterhead": {
                "trade_name": "Corner Store",
                "legal_name": "Corner Store LLC",
                "address": "123 Main St",
                "phone": "+1 555 0100",
                "email": "store@example.com",
                "tax_id": "TAX-123",
                "document_footer": "Thanks for your purchase"
            },
            "meta": [
                {"label": "Customer", "value": "Jane Doe"},
                {"label": "Total", "value": "$1,500.50"}
            ],
            "table": {
                "columns": [
                    {"label": "Item", "align": "left"},
                    {"label": "Qty", "align": "right"},
                    {"label": "Subtotal", "align": "right"}
                ],
                "rows": [
                    ["Widget", "2", "$1,500.50"]
                ]
            },
            "body": ["Thank you for your business."]
        });
        if let (Some(target), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
            for (key, entry) in extra {
                target.insert(key.clone(), entry.clone());
            }
        }
        value.to_string()
    }

    fn logo(content_type: &str, encoded: &str) -> StoredLogo {
        StoredLogo {
            data: BASE64.decode(encoded).expect("valid test image"),
            content_type: content_type.to_string(),
        }
    }

    #[derive(Debug, Clone)]
    struct LayoutText {
        text: String,
        y_pt: f64,
        size_pt: f64,
        rotated: bool,
    }

    fn layout_pages(template: &str, payload_json: &str, logo: Option<StoredLogo>) -> Vec<Page> {
        let world = OrganoxWorld::new(template, payload_json, logo).expect("valid world");
        let warned = typst::compile::<PagedDocument>(&world);
        let document = warned
            .output
            .unwrap_or_else(|errors| panic!("compile {template}: {}", diagnostic_text(&errors)));
        document.pages().to_vec()
    }

    fn collect_frame_texts(
        frame: &Frame,
        origin: Point,
        rotated: bool,
        entries: &mut Vec<LayoutText>,
    ) {
        for (pos, item) in frame.items() {
            let at = origin + *pos;
            match item {
                FrameItem::Text(text) => entries.push(LayoutText {
                    text: text.text.to_string(),
                    y_pt: at.y.to_pt(),
                    size_pt: text.size.to_pt(),
                    rotated,
                }),
                FrameItem::Group(group) => {
                    let is_rotated =
                        rotated || !group.transform.kx.is_zero() || !group.transform.ky.is_zero();
                    let group_origin = at + Point::new(group.transform.tx, group.transform.ty);
                    collect_frame_texts(&group.frame, group_origin, is_rotated, entries);
                }
                _ => {}
            }
        }
    }

    fn extract_page_texts(page: &Page) -> Vec<LayoutText> {
        let mut entries = Vec::new();
        collect_frame_texts(&page.frame, Point::zero(), false, &mut entries);
        entries
    }

    fn page_text(entries: &[LayoutText]) -> String {
        entries
            .iter()
            .map(|entry| entry.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn assert_all_text_within_page(pages: &[Page]) {
        assert!(!pages.is_empty(), "document must have at least one page");
        for (index, page) in pages.iter().enumerate() {
            let page_height = page.frame.height().to_pt();
            let entries = extract_page_texts(page);
            assert!(
                !entries.is_empty(),
                "page {} must contain at least one text run",
                index + 1
            );
            for entry in entries {
                assert!(
                    entry.y_pt >= 0.0,
                    "page {} text {:?} starts above the page (y={:.2}pt)",
                    index + 1,
                    entry.text,
                    entry.y_pt
                );
                assert!(
                    entry.y_pt + entry.size_pt <= page_height + 0.5,
                    "page {} text {:?} overflows the page (bottom={:.2}pt, height={:.2}pt)",
                    index + 1,
                    entry.text,
                    entry.y_pt + entry.size_pt,
                    page_height
                );
            }
        }
    }

    fn frame_has_image(frame: &Frame) -> bool {
        frame.items().any(|(_, item)| match item {
            FrameItem::Image(..) => true,
            FrameItem::Group(group) => frame_has_image(&group.frame),
            _ => false,
        })
    }

    fn long_footer() -> String {
        let prefix = "FOOTER-START ";
        let suffix = " FOOTER-END";
        let filler = 300 - prefix.len() - suffix.len();
        let footer = format!("{prefix}{}{suffix}", "W".repeat(filler));
        assert_eq!(footer.chars().count(), 300);
        footer
    }

    #[test]
    fn a4_and_ticket_templates_produce_valid_pdfs() {
        for template in [
            "/templates/_base_a4.typ",
            "templates/_base_ticket80.typ",
            "_base_a4.typ",
        ] {
            let bytes = compile_pdf_sync(template, &payload(json!({})), None)
                .unwrap_or_else(|err| panic!("compile {template}: {err}"));
            assert!(
                bytes.starts_with(b"%PDF-"),
                "{template} must produce PDF magic bytes"
            );
            assert!(
                bytes.len() > 1_000,
                "{template} PDF looks unexpectedly tiny"
            );
        }
    }

    #[test]
    fn renders_watermark_and_custom_footer_variants() {
        let plain = compile_pdf_sync("/templates/_base_a4.typ", &payload(json!({})), None)
            .expect("plain a4");
        let watermarked = compile_pdf_sync(
            "/templates/_base_a4.typ",
            &payload(json!({"watermark": "VOID"})),
            None,
        )
        .expect("watermarked a4");
        assert!(watermarked.starts_with(b"%PDF-"));
        assert_ne!(plain, watermarked);

        let custom_footer = compile_pdf_sync(
            "/templates/_base_a4.typ",
            &payload(json!({"letterhead": {"trade_name": "Corner Store", "document_footer": "Custom footer text"}})),
            None,
        )
        .expect("custom footer a4");
        assert!(custom_footer.starts_with(b"%PDF-"));
        assert_ne!(plain, custom_footer);

        let ticket = compile_pdf_sync(
            "/templates/_base_ticket80.typ",
            &payload(json!({"watermark": "ANULADO", "locale": "es"})),
            None,
        )
        .expect("watermarked ticket80");
        assert!(ticket.starts_with(b"%PDF-"));
    }

    #[test]
    fn renders_png_jpeg_and_webp_logos() {
        let without_logo = compile_pdf_sync("/templates/_base_a4.typ", &payload(json!({})), None)
            .expect("without logo");

        for (content_type, encoded) in [
            ("image/png", PNG_B64),
            ("image/jpeg", JPEG_B64),
            ("image/webp", WEBP_B64),
        ] {
            let with_logo = compile_pdf_sync(
                "/templates/_base_a4.typ",
                &payload(json!({})),
                Some(logo(content_type, encoded)),
            )
            .unwrap_or_else(|err| panic!("compile with {content_type} logo: {err}"));
            assert!(
                with_logo.starts_with(b"%PDF-"),
                "{content_type} logo must produce a PDF"
            );
            assert_ne!(
                without_logo, with_logo,
                "{content_type} logo must change the output"
            );

            let ticket = compile_pdf_sync(
                "/templates/_base_ticket80.typ",
                &payload(json!({})),
                Some(logo(content_type, encoded)),
            )
            .unwrap_or_else(|err| panic!("compile ticket with {content_type} logo: {err}"));
            assert!(ticket.starts_with(b"%PDF-"));
        }
    }

    #[test]
    fn a4_custom_footer_stays_within_page() {
        let pages = layout_pages(
            "/templates/_base_a4.typ",
            &payload(json!({"document_footer": "Custom footer geometry check"})),
            None,
        );
        assert_eq!(pages.len(), 1);
        let text = page_text(&extract_page_texts(&pages[0]));
        assert!(text.contains("Internal document — Not a tax invoice"));
        assert!(text.contains("Custom footer geometry check"));
        assert!(text.contains("Issued: 3/5/26, 1:05 PM"));
        assert!(text.contains("Page 1 / 1"));
        assert_all_text_within_page(&pages);
    }

    #[test]
    fn long_document_footer_is_not_clipped() {
        let footer = long_footer();
        for template in ["/templates/_base_a4.typ", "/templates/_base_ticket80.typ"] {
            let pages = layout_pages(template, &payload(json!({"document_footer": footer})), None);
            let text = pages
                .iter()
                .map(|page| page_text(&extract_page_texts(page)))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                text.contains("FOOTER-START"),
                "{template} must render footer start"
            );
            assert!(
                text.contains("FOOTER-END"),
                "{template} must render footer end"
            );
            assert_all_text_within_page(&pages);
        }
    }

    #[test]
    fn a4_multipage_footer_keeps_page_numbers_inside_page() {
        let rows: Vec<serde_json::Value> = (0..160)
            .map(|index| json!(["Row item", index.to_string(), "$1.00"]))
            .collect();
        let table = json!({
            "columns": [
                {"label": "Item", "align": "left"},
                {"label": "Qty", "align": "right"},
                {"label": "Subtotal", "align": "right"}
            ],
            "rows": rows
        });
        let pages = layout_pages(
            "/templates/_base_a4.typ",
            &payload(json!({"table": table})),
            None,
        );
        assert!(pages.len() > 1, "160 rows must span multiple pages");
        let total = pages.len();
        for (index, page) in pages.iter().enumerate() {
            let text = page_text(&extract_page_texts(page));
            assert!(text.contains("Internal document — Not a tax invoice"));
            let page_label = format!("Page {} / {total}", index + 1);
            assert!(
                text.contains(&page_label),
                "page {} must contain {page_label:?}",
                index + 1
            );
        }
        assert_all_text_within_page(&pages);
    }

    #[test]
    fn ticket_footer_is_rendered_and_within_page() {
        let pages = layout_pages(
            "/templates/_base_ticket80.typ",
            &payload(json!({"document_footer": "Ticket footer geometry check"})),
            None,
        );
        assert_eq!(pages.len(), 1);
        let text = page_text(&extract_page_texts(&pages[0]));
        assert!(text.contains("Internal document — Not a tax invoice"));
        assert!(text.contains("Ticket footer geometry check"));
        assert!(text.contains("Issued: 3/5/26, 1:05 PM"));
        assert_all_text_within_page(&pages);
    }

    #[test]
    fn ticket_watermark_is_diagonal_and_within_page() {
        let pages = layout_pages(
            "/templates/_base_ticket80.typ",
            &payload(json!({"watermark": "VOID"})),
            None,
        );
        let entries = extract_page_texts(&pages[0]);
        assert!(
            entries.iter().any(|entry| entry.text.contains("VOID")),
            "ticket watermark text must be present"
        );
        assert!(
            entries
                .iter()
                .any(|entry| entry.text.contains("VOID") && entry.rotated),
            "ticket watermark must be rendered through a rotated transform"
        );
        assert_all_text_within_page(&pages);
    }

    #[test]
    fn logo_renders_even_without_letterhead_text() {
        let logo = logo("image/png", PNG_B64);
        let mut omitted: serde_json::Value =
            serde_json::from_str(&payload(json!({}))).expect("payload");
        omitted
            .as_object_mut()
            .expect("object")
            .remove("letterhead");
        let mut empty: serde_json::Value =
            serde_json::from_str(&payload(json!({}))).expect("payload");
        empty
            .as_object_mut()
            .expect("object")
            .insert("letterhead".to_string(), json!({}));

        for payload_json in [omitted.to_string(), empty.to_string()] {
            for template in ["/templates/_base_a4.typ", "/templates/_base_ticket80.typ"] {
                let pages = layout_pages(template, &payload_json, Some(logo.clone()));
                assert!(!pages.is_empty());
                assert!(
                    frame_has_image(&pages[0].frame),
                    "{template} must render the logo without letterhead text"
                );
                assert_all_text_within_page(&pages);
            }
        }
    }

    #[test]
    fn rejects_unknown_template_and_invalid_payload() {
        assert!(matches!(
            compile_pdf_sync("/templates/missing.typ", &payload(json!({})), None),
            Err(PdfError::UnknownTemplate(_))
        ));
        assert!(matches!(
            compile_pdf_sync("/templates/_base_a4.typ", "{not json", None),
            Err(PdfError::InvalidPayload(_))
        ));
    }

    #[tokio::test]
    async fn async_render_runs_through_spawn_blocking() {
        let bytes = render_pdf("/templates/_base_a4.typ", &payload(json!({})), None)
            .await
            .expect("async render");
        assert!(bytes.starts_with(b"%PDF-"));
    }
}
