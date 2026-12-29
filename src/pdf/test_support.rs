//! Shared test-only helpers that inspect rendered PDFs with `pdftotext`.

use std::io::Write;
use std::process::{Command, Stdio};

pub(crate) fn pdf_command_stdout(pdf_bytes: &[u8], args: &[&str]) -> Option<Vec<u8>> {
    let mut child = Command::new("pdftotext")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(pdf_bytes).ok()?;
    }
    let output = child.wait_with_output().ok()?;
    output.status.success().then_some(output.stdout)
}

pub(crate) fn pdf_text_if_available(pdf_bytes: &[u8]) -> Option<String> {
    let stdout = pdf_command_stdout(pdf_bytes, &["-raw", "-", "-"])?;
    String::from_utf8(stdout).ok()
}

pub(crate) fn collapse_pdf_text(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

fn bbox_attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=\"");
    let start = attrs.find(&needle)? + needle.len();
    let end = attrs[start..].find('"')? + start;
    Some(&attrs[start..end])
}

fn bbox_number(attrs: &str, name: &str) -> f64 {
    bbox_attr(attrs, name)
        .expect("bbox attribute must be present")
        .parse::<f64>()
        .expect("bbox attribute must be numeric")
}

type BboxPage = (f64, f64, Vec<(f64, f64, f64, f64)>);

fn bbox_pages_if_available(pdf_bytes: &[u8]) -> Option<Vec<BboxPage>> {
    let stdout = pdf_command_stdout(pdf_bytes, &["-bbox", "-", "-"])?;
    let xml = String::from_utf8(stdout).ok()?;
    let mut pages = Vec::new();
    let mut rest = xml.as_str();
    while let Some(page_idx) = rest.find("<page ") {
        rest = &rest[page_idx + 6..];
        let header_end = rest.find('>').expect("bbox page tag end");
        let header = &rest[..header_end];
        let width = bbox_number(header, "width");
        let height = bbox_number(header, "height");
        let after_header = &rest[header_end + 1..];
        let page_end = after_header.find("</page>").expect("bbox page close");
        let content = &after_header[..page_end];
        rest = &after_header[page_end + 7..];

        let mut words = Vec::new();
        let mut word_rest = content;
        while let Some(word_idx) = word_rest.find("<word ") {
            word_rest = &word_rest[word_idx + 6..];
            let word_end = word_rest.find('>').expect("bbox word tag end");
            let attrs = &word_rest[..word_end];
            words.push((
                bbox_number(attrs, "xMin"),
                bbox_number(attrs, "yMin"),
                bbox_number(attrs, "xMax"),
                bbox_number(attrs, "yMax"),
            ));
            let close = word_rest.find("</word>").expect("bbox word close");
            word_rest = &word_rest[close + 7..];
        }
        pages.push((width, height, words));
    }
    Some(pages)
}

pub(crate) fn assert_pdf_bbox_within_page(pdf_bytes: &[u8]) {
    let Some(pages) = bbox_pages_if_available(pdf_bytes) else {
        return;
    };
    assert!(!pages.is_empty(), "PDF must contain at least one page");
    for (width, height, words) in pages {
        assert!(width > 0.0, "PDF page width must be positive");
        assert!(height > 0.0, "PDF page height must be positive");
        assert!(!words.is_empty(), "PDF page must contain text words");
        for (xmin, ymin, xmax, ymax) in words {
            assert!(
                xmin >= -0.5,
                "PDF text must stay within the page horizontally"
            );
            assert!(
                ymin >= -0.5,
                "PDF text must stay within the page vertically"
            );
            assert!(
                xmax <= width + 0.5,
                "PDF text must stay within the page horizontally"
            );
            assert!(
                ymax <= height + 0.5,
                "PDF text must stay within the page vertically"
            );
        }
    }
}
