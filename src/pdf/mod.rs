//! Embedded Typst PDF generation and shared HTTP helpers.

pub mod commercial;
pub mod credit_notes;
pub mod debit_notes;
pub mod expenses;
pub mod format;
pub mod http;
pub mod i18n;
pub mod payroll_settlements;
pub mod purchase_orders;
pub mod purchase_returns;
pub mod purchases;
pub mod sales;
#[cfg(test)]
pub(crate) mod test_support;
pub mod treasury;
pub mod unpaid_sales;
pub mod world;

pub use format::{
    DocNumberKind, format_date, format_datetime, format_doc_number, format_money, format_quantity,
};
pub use http::{
    PdfContext, PdfDisposition, PdfFormat, PdfQuery, pdf_response, resolve_pdf_context,
    sanitize_pdf_filename,
};
pub use i18n::{PdfLabels, PdfWatermark};
pub use world::{PdfError, compile_pdf_sync, render_pdf};
