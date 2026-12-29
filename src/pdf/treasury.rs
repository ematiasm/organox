//! Treasury PDF payload builders and renderers: operational payments, customer
//! receipts, and supplier payments.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::customer_accounts::model::ReceiptDetail;
use crate::customers::model::Customer;
use crate::payments::operational_reads::{OperationalPaymentDetail, OperationalPaymentTender};
use crate::pdf::commercial::{
    build_a4_commercial_payload, clean_field, meta_row, payment_direction_label,
    payment_kind_label, quantity_with_unit, render_commercial_a4, tender_line,
};
use crate::pdf::debit_notes::format_unpaid_share_percent;
use crate::pdf::format::{DocNumberKind, format_datetime, format_doc_number, format_money};
use crate::pdf::http::{PdfContext, PdfFormat};
use crate::pdf::i18n::PdfWatermark;
use crate::pdf::world::{PdfError, render_pdf};
use crate::supplier_accounts::model::SupplierPaymentLogItem;
use crate::suppliers::model::Supplier;

fn clean_owned(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
}

fn datetime(context: &PdfContext, value: DateTime<Utc>) -> String {
    format_datetime(
        value,
        context.locale,
        &context.timezone,
        context.time_format,
    )
}

fn push_reversal_meta(
    meta: &mut Vec<Value>,
    context: &PdfContext,
    is_reversed: bool,
    reversed_at: Option<DateTime<Utc>>,
    reversal_reason: &Option<String>,
) {
    if !is_reversed {
        return;
    }
    let labels = context.labels();
    if let Some(reversed_at) = reversed_at {
        meta.push(meta_row(
            labels.reversed_at(),
            datetime(context, reversed_at),
        ));
    }
    if let Some(reason) = clean_field(reversal_reason) {
        meta.push(meta_row(labels.reversal_reason(), reason));
    }
}

async fn render_document(
    context: &PdfContext,
    payload: &Value,
    format: PdfFormat,
) -> Result<Vec<u8>, PdfError> {
    match format {
        PdfFormat::A4 => render_commercial_a4(context, payload).await,
        PdfFormat::Ticket80 => {
            let payload_json = serde_json::to_string(payload)
                .map_err(|err| PdfError::InvalidPayload(err.to_string()))?;
            render_pdf(
                "/templates/_base_ticket80.typ",
                &payload_json,
                context.letterhead.logo.clone(),
            )
            .await
        }
    }
}

/// Build the pre-formatted, localized JSON payload for an operational payment.
pub fn build_operational_payment_payload(
    payment: &OperationalPaymentDetail,
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Value {
    let labels = context.labels();
    let locale = labels.locale();
    let mut meta = vec![
        meta_row(labels.kind(), payment_kind_label(payment.kind, labels)),
        meta_row(
            labels.direction(),
            payment_direction_label(payment.direction, labels),
        ),
    ];
    if let Some(customer) = clean_field(&payment.customer_name) {
        meta.push(meta_row(labels.customer(), customer));
    }
    if let Some(supplier) = clean_field(&payment.supplier_name) {
        meta.push(meta_row(labels.supplier(), supplier));
    }
    if let Some(employee) = clean_field(&payment.employee_name) {
        meta.push(meta_row(labels.employee(), employee));
    }
    if let Some(number) = payment.sale_doc_number {
        meta.push(meta_row(
            labels.sale(),
            format_doc_number(DocNumberKind::Sale, number, locale),
        ));
    }
    if let Some(number) = payment.purchase_doc_number {
        meta.push(meta_row(
            labels.purchase(),
            format_doc_number(DocNumberKind::Purchase, number, locale),
        ));
    }
    if let Some(number) = payment.credit_note_doc_number {
        meta.push(meta_row(
            labels.credit_note_title(),
            format_doc_number(DocNumberKind::CreditNote, number, locale),
        ));
    }
    if let Some(number) = payment.purchase_return_doc_number {
        meta.push(meta_row(
            labels.purchase_return_title(),
            format_doc_number(DocNumberKind::PurchaseReturn, number, locale),
        ));
    }
    if let Some(number) = payment.expense_doc_number {
        meta.push(meta_row(
            labels.expense_title(),
            format_doc_number(DocNumberKind::Expense, number, locale),
        ));
    }
    if let Some(number) = payment.payroll_settlement_doc_number {
        meta.push(meta_row(
            labels.payroll_settlement_title(),
            format_doc_number(DocNumberKind::PayrollSettlement, number, locale),
        ));
    }
    if let Some(operator) = payment
        .operator
        .as_ref()
        .map(|actor| actor.display_name.clone())
        .and_then(|name| clean_owned(Some(&name)))
    {
        meta.push(meta_row(labels.operator(), operator));
    }
    meta.push(meta_row(
        labels.date(),
        datetime(context, payment.created_at),
    ));
    if let Some(note) = clean_field(&payment.note) {
        meta.push(meta_row(labels.note(), note));
    }
    push_reversal_meta(
        &mut meta,
        context,
        payment.is_reversed,
        payment.reversed_at,
        &payment.reversal_reason,
    );

    let mut body = vec![format!(
        "{}: {}",
        labels.total(),
        format_money(payment.total, locale)
    )];
    for tender in &payment.tenders {
        body.push(tender_line(
            labels,
            &tender.payment_method_name,
            &tender.wallet_name,
            tender.amount,
            tender.reference_number.as_deref(),
            tender.note.as_deref(),
        ));
    }

    let doc_number = format_doc_number(DocNumberKind::Payment, payment.doc_number, locale);
    let status = if payment.is_reversed {
        labels.status_reversed()
    } else {
        labels.status_recorded()
    };
    let watermark = payment.is_reversed.then_some(PdfWatermark::Reversed);

    build_a4_commercial_payload(
        labels.payment_title(),
        Some(doc_number),
        status,
        watermark,
        context,
        now,
        meta,
        Vec::new(),
        Vec::new(),
        body,
    )
}

/// Render an operational payment PDF (A4 only).
pub async fn render_operational_payment_pdf(
    payment: &OperationalPaymentDetail,
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Result<Vec<u8>, PdfError> {
    let payload = build_operational_payment_payload(payment, context, now);
    render_commercial_a4(context, &payload).await
}

/// Build the pre-formatted, localized JSON payload for a customer receipt.
pub fn build_customer_receipt_payload(
    detail: &ReceiptDetail,
    customer: &Customer,
    tenders: &[OperationalPaymentTender],
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Value {
    let receipt = &detail.receipt;
    let labels = context.labels();
    let locale = labels.locale();
    let mut meta = vec![meta_row(labels.customer(), customer.name.clone())];
    if let Some(tax_id) = clean_field(&customer.tax_id) {
        meta.push(meta_row(labels.tax_id(), tax_id));
    }
    meta.push(meta_row(
        labels.available_credit(),
        format_money(customer.available_credit, locale),
    ));
    if let Some(operator) = receipt
        .operator
        .as_ref()
        .map(|actor| actor.display_name.clone())
        .and_then(|name| clean_owned(Some(&name)))
    {
        meta.push(meta_row(labels.operator(), operator));
    }
    meta.push(meta_row(
        labels.date(),
        datetime(context, receipt.created_at),
    ));
    if let Some(reference) = clean_field(&receipt.reference_number) {
        meta.push(meta_row(labels.reference(), reference));
    }
    if let Some(note) = clean_field(&receipt.note) {
        meta.push(meta_row(labels.note(), note));
    }
    push_reversal_meta(
        &mut meta,
        context,
        receipt.is_reversed,
        receipt.reversed_at,
        &receipt.reversal_reason,
    );

    let columns = vec![
        json!({"label": labels.sale(), "align": "left"}),
        json!({"label": labels.amount(), "align": "right"}),
    ];
    let rows: Vec<Value> = detail
        .allocations
        .iter()
        .map(|allocation| {
            let sale = allocation
                .sale_doc_number
                .map(|number| format_doc_number(DocNumberKind::Sale, number, locale))
                .unwrap_or_else(|| format!("sale-{}", allocation.sale_id));
            let label = allocation
                .debit_note_doc_number
                .map(|number| {
                    format!(
                        "{} ({})",
                        format_doc_number(DocNumberKind::DebitNote, number, locale),
                        sale
                    )
                })
                .unwrap_or(sale);
            json!([label, format_money(allocation.amount, locale)])
        })
        .collect();

    let mut body = vec![
        format!(
            "{}: {}",
            labels.amount(),
            format_money(receipt.amount, locale)
        ),
        format!(
            "{}: {}",
            labels.allocated(),
            format_money(receipt.allocated_total, locale)
        ),
    ];
    for tender in tenders {
        body.push(tender_line(
            labels,
            &tender.payment_method_name,
            &tender.wallet_name,
            tender.amount,
            tender.reference_number.as_deref(),
            tender.note.as_deref(),
        ));
    }

    let doc_number = receipt
        .doc_number
        .map(|number| format_doc_number(DocNumberKind::Payment, number, locale))
        .unwrap_or_else(|| format!("receipt-{}", receipt.entry_id));
    let status = if receipt.is_reversed {
        labels.status_reversed()
    } else {
        labels.status_recorded()
    };
    let watermark = receipt.is_reversed.then_some(PdfWatermark::Reversed);

    let mut payload = build_a4_commercial_payload(
        labels.customer_receipt_title(),
        Some(doc_number),
        status,
        watermark,
        context,
        now,
        meta,
        columns,
        rows,
        body,
    );

    if !detail.price_adjustments.is_empty() {
        let entries: Vec<Value> = detail
            .price_adjustments
            .iter()
            .map(|adjustment| {
                let debit_note =
                    format_doc_number(DocNumberKind::DebitNote, adjustment.doc_number, locale);
                let sale = adjustment
                    .sale_doc_number
                    .map(|number| format_doc_number(DocNumberKind::Sale, number, locale))
                    .unwrap_or_else(|| format!("sale-{}", adjustment.sale_id));
                let items: Vec<String> = adjustment
                    .items
                    .iter()
                    .map(|item| {
                        format!(
                            "{} — {} — {} → {} — {}: {}",
                            item.product_name,
                            quantity_with_unit(item.net_quantity, &item.unit_code, labels),
                            format_money(item.previous_unit_price, locale),
                            format_money(item.new_unit_price, locale),
                            labels.delta(),
                            format_money(item.delta_amount, locale),
                        )
                    })
                    .collect();
                json!({
                    "title": format!("{debit_note} ({sale})"),
                    "detail": format!(
                        "{}: {} — {}: {}",
                        labels.unpaid_share(),
                        format_unpaid_share_percent(adjustment.unpaid_ratio, locale),
                        labels.total(),
                        format_money(adjustment.total, locale),
                    ),
                    "items": items,
                })
            })
            .collect();
        payload["price_updates"] = json!({
            "title": labels.price_update_breakdown(),
            "entries": entries,
        });
    }

    payload
}

/// Render a customer receipt PDF for the requested paper format.
pub async fn render_customer_receipt_pdf(
    detail: &ReceiptDetail,
    customer: &Customer,
    tenders: &[OperationalPaymentTender],
    context: &PdfContext,
    format: PdfFormat,
    now: DateTime<Utc>,
) -> Result<Vec<u8>, PdfError> {
    let payload = build_customer_receipt_payload(detail, customer, tenders, context, now);
    render_document(context, &payload, format).await
}

/// Build the pre-formatted, localized JSON payload for a supplier payment.
pub fn build_supplier_payment_payload(
    payment: &SupplierPaymentLogItem,
    supplier: &Supplier,
    tenders: &[OperationalPaymentTender],
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Value {
    let labels = context.labels();
    let locale = labels.locale();
    let mut meta = vec![meta_row(labels.supplier(), supplier.name.clone())];
    if let Some(tax_id) = clean_field(&supplier.tax_id) {
        meta.push(meta_row(labels.tax_id(), tax_id));
    }
    if let Some(operator) = payment
        .operator
        .as_ref()
        .map(|actor| actor.display_name.clone())
        .and_then(|name| clean_owned(Some(&name)))
    {
        meta.push(meta_row(labels.operator(), operator));
    }
    meta.push(meta_row(
        labels.date(),
        datetime(context, payment.created_at),
    ));
    if let Some(reference) = clean_field(&payment.reference_number) {
        meta.push(meta_row(labels.reference(), reference));
    }
    if let Some(note) = clean_field(&payment.note) {
        meta.push(meta_row(labels.note(), note));
    }
    push_reversal_meta(
        &mut meta,
        context,
        payment.is_reversed,
        payment.reversed_at,
        &payment.reversal_reason,
    );

    let columns = vec![
        json!({"label": labels.purchase(), "align": "left"}),
        json!({"label": labels.amount(), "align": "right"}),
    ];
    let rows: Vec<Value> = payment
        .allocations
        .iter()
        .map(|allocation| {
            let purchase = allocation
                .purchase_doc_number
                .map(|number| format_doc_number(DocNumberKind::Purchase, number, locale))
                .unwrap_or_else(|| format!("purchase-{}", allocation.purchase_id));
            json!([purchase, format_money(allocation.amount, locale)])
        })
        .collect();

    let mut body = vec![
        format!(
            "{}: {}",
            labels.amount(),
            format_money(payment.amount, locale)
        ),
        format!(
            "{}: {}",
            labels.allocated(),
            format_money(payment.allocated_total, locale)
        ),
    ];
    for tender in tenders {
        body.push(tender_line(
            labels,
            &tender.payment_method_name,
            &tender.wallet_name,
            tender.amount,
            tender.reference_number.as_deref(),
            tender.note.as_deref(),
        ));
    }

    let doc_number = payment
        .doc_number
        .map(|number| format_doc_number(DocNumberKind::Payment, number, locale))
        .unwrap_or_else(|| format!("payment-{}", payment.entry_id));
    let status = if payment.is_reversed {
        labels.status_reversed()
    } else {
        labels.status_recorded()
    };
    let watermark = payment.is_reversed.then_some(PdfWatermark::Reversed);

    build_a4_commercial_payload(
        labels.supplier_payment_title(),
        Some(doc_number),
        status,
        watermark,
        context,
        now,
        meta,
        columns,
        rows,
        body,
    )
}

/// Render a supplier payment PDF (A4 only).
pub async fn render_supplier_payment_pdf(
    payment: &SupplierPaymentLogItem,
    supplier: &Supplier,
    tenders: &[OperationalPaymentTender],
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Result<Vec<u8>, PdfError> {
    let payload = build_supplier_payment_payload(payment, supplier, tenders, context, now);
    render_commercial_a4(context, &payload).await
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::process::{Command, Stdio};

    use chrono::TimeZone;
    use rust_decimal_macros::dec;
    use uuid::Uuid;

    use super::*;
    use crate::auth::ActorRef;
    use crate::business_profile::model::PublicLetterhead;
    use crate::customer_accounts::model::{
        ReceiptAllocationDetail, ReceiptLogAllocation, ReceiptLogItem, ReceiptPriceAdjustment,
        ReceiptPriceAdjustmentItem,
    };
    use crate::payments::operational::{OperationalPaymentKind, PaymentDirection};
    use crate::settings::model::{AppLocale, AppTimeFormat};
    use crate::supplier_accounts::model::SupplierPaymentLogAllocation;

    fn context(locale: AppLocale) -> PdfContext {
        PdfContext {
            letterhead: PublicLetterhead {
                trade_name: Some("Corner Store".to_string()),
                legal_name: None,
                address: None,
                phone: None,
                email: None,
                tax_id: None,
                document_footer: Some("Thanks".to_string()),
                logo: None,
            },
            locale,
            timezone: "UTC".to_string(),
            time_format: AppTimeFormat::Auto,
        }
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap()
    }

    fn meta_value(payload: &Value, label: &str) -> Option<String> {
        payload["meta"]
            .as_array()
            .expect("meta array")
            .iter()
            .find(|entry| entry["label"] == label)
            .and_then(|entry| entry["value"].as_str().map(ToOwned::to_owned))
    }

    fn spaced_footer_300() -> String {
        let prefix = "FOOTER-START ";
        let suffix = " FOOTER-END";
        let filler_len = 300 - prefix.len() - suffix.len();
        let mut filler = String::new();
        let chunk = "word ";
        while filler.len() + chunk.len() <= filler_len {
            filler.push_str(chunk);
        }
        while filler.len() < filler_len {
            filler.push('x');
        }
        let footer = format!("{prefix}{filler}{suffix}");
        assert_eq!(footer.chars().count(), 300);
        footer
    }

    fn long_name(label: &str) -> String {
        format!("{label} {}", "Very Long Counterparty Name ".repeat(8))
    }

    fn pdf_command_stdout(pdf_bytes: &[u8], args: &[&str]) -> Option<Vec<u8>> {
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

    fn pdf_text_if_available(pdf_bytes: &[u8]) -> Option<String> {
        let stdout = pdf_command_stdout(pdf_bytes, &["-raw", "-", "-"])?;
        String::from_utf8(stdout).ok()
    }

    fn collapse_pdf_text(text: &str) -> String {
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

    fn assert_pdf_bbox_within_page(pdf_bytes: &[u8]) {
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

    fn sample_tender() -> OperationalPaymentTender {
        OperationalPaymentTender {
            id: Uuid::now_v7(),
            line_no: 1,
            payment_method_id: Uuid::now_v7(),
            payment_method_name: "Bank Transfer".to_string(),
            wallet_id: Uuid::now_v7(),
            wallet_name: "Bank".to_string(),
            amount: dec!(150.00),
            reference_number: Some("TRF-5".to_string()),
            note: Some("First transfer".to_string()),
            created_at: now(),
        }
    }

    fn sample_payment() -> OperationalPaymentDetail {
        OperationalPaymentDetail {
            id: Uuid::now_v7(),
            doc_number: 12,
            kind: OperationalPaymentKind::CustomerReceipt,
            direction: PaymentDirection::Inflow,
            total: dec!(150.00),
            journal_entry_id: Uuid::now_v7(),
            customer_id: Some(Uuid::now_v7()),
            customer_name: Some("Ana Pérez".to_string()),
            supplier_id: None,
            supplier_name: None,
            sale_id: Some(Uuid::now_v7()),
            sale_doc_number: Some(42),
            purchase_id: None,
            purchase_doc_number: None,
            credit_note_id: None,
            credit_note_doc_number: None,
            purchase_return_id: None,
            purchase_return_doc_number: None,
            expense_id: None,
            expense_doc_number: None,
            payroll_profile_id: None,
            employee_name: None,
            payroll_settlement_id: None,
            payroll_settlement_doc_number: None,
            note: Some("First collection".to_string()),
            is_reversed: false,
            reversal_entry_id: None,
            reversed_at: None,
            reversal_reason: None,
            operator: Some(ActorRef {
                id: Uuid::now_v7(),
                display_name: "Store Owner".to_string(),
            }),
            created_at: now(),
            tenders: vec![sample_tender()],
        }
    }

    fn sample_customer(available_credit: rust_decimal::Decimal) -> Customer {
        Customer {
            id: Uuid::now_v7(),
            name: "Ana Pérez".to_string(),
            tax_id: Some("30-70999888-1".to_string()),
            email: None,
            phone: None,
            is_active: true,
            credit_limit: None,
            payment_term_days: None,
            balance: dec!(50.00),
            available_credit,
            created_at: now(),
            updated_at: now(),
        }
    }

    fn sample_receipt() -> ReceiptLogItem {
        ReceiptLogItem {
            entry_id: Uuid::now_v7(),
            wallet_movement_id: Uuid::now_v7(),
            operational_payment_id: Some(Uuid::now_v7()),
            doc_number: Some(7),
            wallet_id: Uuid::now_v7(),
            payment_method_id: Some(Uuid::now_v7()),
            amount: dec!(150.00),
            allocated_total: dec!(100.00),
            allocations: vec![ReceiptLogAllocation {
                sale_id: Uuid::now_v7(),
                sale_doc_number: Some(42),
                amount: dec!(100.00),
                created_at: now(),
            }],
            reference_number: Some("TRF-5".to_string()),
            note: Some("Partial collection".to_string()),
            is_reversed: false,
            reversal_entry_id: None,
            reversed_at: None,
            reversal_reason: None,
            created_by: Uuid::now_v7(),
            operator: Some(ActorRef {
                id: Uuid::now_v7(),
                display_name: "Cashier".to_string(),
            }),
            created_at: now(),
        }
    }

    fn sample_receipt_detail() -> ReceiptDetail {
        let receipt = sample_receipt();
        let allocations = receipt
            .allocations
            .iter()
            .map(|allocation| ReceiptAllocationDetail {
                sale_id: allocation.sale_id,
                sale_doc_number: allocation.sale_doc_number,
                debit_note_id: None,
                debit_note_doc_number: None,
                amount: allocation.amount,
                created_at: allocation.created_at,
            })
            .collect();
        ReceiptDetail {
            receipt,
            allocations,
            price_adjustments: Vec::new(),
        }
    }

    fn sample_supplier() -> Supplier {
        Supplier {
            id: Uuid::now_v7(),
            name: "Mill Co".to_string(),
            tax_id: Some("30-55511122-3".to_string()),
            email: None,
            phone: None,
            is_active: true,
            credit_limit: None,
            payment_term_days: None,
            balance: dec!(0.00),
            available_credit: dec!(0.00),
            created_at: now(),
            updated_at: now(),
        }
    }

    fn sample_supplier_payment() -> SupplierPaymentLogItem {
        SupplierPaymentLogItem {
            entry_id: Uuid::now_v7(),
            wallet_movement_id: Uuid::now_v7(),
            operational_payment_id: Some(Uuid::now_v7()),
            doc_number: Some(9),
            wallet_id: Uuid::now_v7(),
            payment_method_id: Some(Uuid::now_v7()),
            amount: dec!(230.00),
            allocated_total: dec!(220.00),
            allocations: vec![
                SupplierPaymentLogAllocation {
                    purchase_id: Uuid::now_v7(),
                    purchase_doc_number: Some(108),
                    amount: dec!(200.00),
                    created_at: now(),
                },
                SupplierPaymentLogAllocation {
                    purchase_id: Uuid::now_v7(),
                    purchase_doc_number: Some(109),
                    amount: dec!(20.00),
                    created_at: now(),
                },
            ],
            reference_number: Some("WIRE-1".to_string()),
            note: Some("Wire payment".to_string()),
            is_reversed: false,
            reversal_entry_id: None,
            reversed_at: None,
            reversal_reason: None,
            created_by: Uuid::now_v7(),
            operator: Some(ActorRef {
                id: Uuid::now_v7(),
                display_name: "Store Owner".to_string(),
            }),
            created_at: now(),
        }
    }

    #[test]
    fn operational_payment_payload_contains_details_and_tender_lines() {
        let payment = sample_payment();
        let payload = build_operational_payment_payload(&payment, &context(AppLocale::En), now());

        assert_eq!(payload["title"], "Payment");
        assert_eq!(payload["doc_number"], "PAY-12");
        assert_eq!(payload["status"], "Recorded");
        assert!(payload.get("watermark").is_none());
        assert_eq!(
            payload["standard_notice"],
            "Internal document — Not a tax invoice"
        );
        assert_eq!(
            meta_value(&payload, "Kind").as_deref(),
            Some("Customer receipt")
        );
        assert_eq!(meta_value(&payload, "Direction").as_deref(), Some("Inflow"));
        assert_eq!(
            meta_value(&payload, "Customer").as_deref(),
            Some("Ana Pérez")
        );
        assert_eq!(meta_value(&payload, "Sale").as_deref(), Some("S-42"));
        assert_eq!(
            meta_value(&payload, "Operator").as_deref(),
            Some("Store Owner")
        );
        assert_eq!(
            meta_value(&payload, "Date").as_deref(),
            Some("3/5/24, 1:05 PM")
        );
        assert_eq!(
            meta_value(&payload, "Note").as_deref(),
            Some("First collection")
        );
        assert_eq!(payload["body"][0], "Total: 150.00");
        assert_eq!(
            payload["body"][1],
            "Payment: Bank Transfer — Wallet: Bank — 150.00 — Reference: TRF-5 — Note: First transfer"
        );
        assert_eq!(payload["table"]["columns"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn operational_payment_payload_localizes_and_watermarks_reversal() {
        let mut payment = sample_payment();
        payment.kind = OperationalPaymentKind::SupplierPayment;
        payment.direction = PaymentDirection::Outflow;
        payment.customer_id = None;
        payment.customer_name = None;
        payment.sale_id = None;
        payment.sale_doc_number = None;
        payment.supplier_id = Some(Uuid::now_v7());
        payment.supplier_name = Some("Mill Co".to_string());
        payment.is_reversed = true;
        payment.reversal_entry_id = Some(Uuid::now_v7());
        payment.reversed_at = Some(now());
        payment.reversal_reason = Some("Paid twice".to_string());

        let payload = build_operational_payment_payload(&payment, &context(AppLocale::Es), now());

        assert_eq!(payload["title"], "Pago");
        assert_eq!(payload["doc_number"], "PAG-12");
        assert_eq!(payload["status"], "Revertida");
        assert_eq!(payload["watermark"], "REVERTIDO");
        assert_eq!(
            payload["standard_notice"],
            "Comprobante interno — No válido como factura"
        );
        assert_eq!(
            meta_value(&payload, "Tipo").as_deref(),
            Some("Pago a proveedor")
        );
        assert_eq!(meta_value(&payload, "Dirección").as_deref(), Some("Egreso"));
        assert_eq!(
            meta_value(&payload, "Proveedor").as_deref(),
            Some("Mill Co")
        );
        assert_eq!(
            meta_value(&payload, "Motivo de reversión").as_deref(),
            Some("Paid twice")
        );
        assert!(meta_value(&payload, "Revertido el").is_some());
        assert_eq!(payload["body"][0], "Total: 150,00");
    }

    #[test]
    fn operational_payment_payload_never_renders_redacted_fields() {
        let mut payment = sample_payment();
        payment.kind = OperationalPaymentKind::EmployeePayment;
        payment.direction = PaymentDirection::Outflow;
        payment.customer_id = None;
        payment.customer_name = None;
        payment.sale_id = None;
        payment.sale_doc_number = None;
        payment.payroll_profile_id = None;
        payment.employee_name = None;
        payment.payroll_settlement_id = None;
        payment.payroll_settlement_doc_number = None;
        payment.note = None;
        payment.reversal_reason = None;
        payment.is_reversed = true;
        payment.reversed_at = Some(now());
        payment.tenders = vec![OperationalPaymentTender {
            reference_number: None,
            note: None,
            ..sample_tender()
        }];

        let payload = build_operational_payment_payload(&payment, &context(AppLocale::En), now());
        let serialized = serde_json::to_string(&payload).unwrap();

        assert!(!serialized.contains("Ana Pérez"));
        assert!(!serialized.contains("First collection"));
        assert!(!serialized.contains("TRF-5"));
        assert!(!serialized.contains("First transfer"));
        assert!(meta_value(&payload, "Employee").is_none());
        assert!(meta_value(&payload, "Payroll settlement").is_none());
        assert_eq!(payload["watermark"], "REVERSED");
        assert_eq!(
            payload["body"][1],
            "Payment: Bank Transfer — Wallet: Bank — 150.00"
        );
    }

    #[test]
    fn customer_receipt_payload_contains_identity_credit_allocations_and_tenders() {
        let receipt = sample_receipt_detail();
        let customer = sample_customer(dec!(50.00));
        let tenders = vec![sample_tender()];
        let payload = build_customer_receipt_payload(
            &receipt,
            &customer,
            &tenders,
            &context(AppLocale::En),
            now(),
        );

        assert_eq!(payload["title"], "Customer receipt");
        assert_eq!(payload["doc_number"], "PAY-7");
        assert_eq!(payload["status"], "Recorded");
        assert!(payload.get("watermark").is_none());
        assert_eq!(
            meta_value(&payload, "Customer").as_deref(),
            Some("Ana Pérez")
        );
        assert_eq!(
            meta_value(&payload, "Tax ID").as_deref(),
            Some("30-70999888-1")
        );
        assert_eq!(
            meta_value(&payload, "Available credit").as_deref(),
            Some("50.00")
        );
        assert_eq!(payload["table"]["rows"][0][0], "S-42");
        assert_eq!(payload["table"]["rows"][0][1], "100.00");
        assert_eq!(payload["body"][0], "Amount: 150.00");
        assert_eq!(payload["body"][1], "Allocated: 100.00");
        assert_eq!(
            payload["body"][2],
            "Payment: Bank Transfer — Wallet: Bank — 150.00 — Reference: TRF-5 — Note: First transfer"
        );
    }

    #[test]
    fn customer_receipt_payload_localizes_and_watermarks_reversal() {
        let mut receipt = sample_receipt_detail();
        receipt.receipt.is_reversed = true;
        receipt.receipt.reversal_entry_id = Some(Uuid::now_v7());
        receipt.receipt.reversed_at = Some(now());
        receipt.receipt.reversal_reason = Some("Wrong customer".to_string());
        let customer = sample_customer(dec!(50.00));
        let tenders = vec![sample_tender()];
        let payload = build_customer_receipt_payload(
            &receipt,
            &customer,
            &tenders,
            &context(AppLocale::Es),
            now(),
        );

        assert_eq!(payload["title"], "Cobro a cliente");
        assert_eq!(payload["doc_number"], "PAG-7");
        assert_eq!(payload["status"], "Revertida");
        assert_eq!(payload["watermark"], "REVERTIDO");
        assert_eq!(
            meta_value(&payload, "Crédito disponible").as_deref(),
            Some("50,00")
        );
        assert_eq!(
            meta_value(&payload, "Motivo de reversión").as_deref(),
            Some("Wrong customer")
        );
        assert_eq!(payload["table"]["columns"][0]["label"], "Venta");
        assert_eq!(payload["body"][0], "Importe: 150,00");
        assert_eq!(payload["body"][1], "Asignado: 100,00");
    }

    #[test]
    fn supplier_payment_payload_contains_supplier_allocations_and_tenders() {
        let payment = sample_supplier_payment();
        let supplier = sample_supplier();
        let tenders = vec![sample_tender()];
        let payload = build_supplier_payment_payload(
            &payment,
            &supplier,
            &tenders,
            &context(AppLocale::En),
            now(),
        );

        assert_eq!(payload["title"], "Supplier payment");
        assert_eq!(payload["doc_number"], "PAY-9");
        assert_eq!(payload["status"], "Recorded");
        assert_eq!(meta_value(&payload, "Supplier").as_deref(), Some("Mill Co"));
        assert_eq!(
            meta_value(&payload, "Tax ID").as_deref(),
            Some("30-55511122-3")
        );
        assert_eq!(meta_value(&payload, "Reference").as_deref(), Some("WIRE-1"));
        assert_eq!(payload["table"]["columns"][0]["label"], "Purchase");
        assert_eq!(payload["table"]["rows"][0][0], "P-108");
        assert_eq!(payload["table"]["rows"][0][1], "200.00");
        assert_eq!(payload["table"]["rows"][1][0], "P-109");
        assert_eq!(payload["table"]["rows"][1][1], "20.00");
        assert_eq!(payload["body"][0], "Amount: 230.00");
        assert_eq!(payload["body"][1], "Allocated: 220.00");
        assert_eq!(
            payload["body"][2],
            "Payment: Bank Transfer — Wallet: Bank — 150.00 — Reference: TRF-5 — Note: First transfer"
        );
    }

    #[test]
    fn supplier_payment_payload_localizes_and_watermarks_reversal() {
        let mut payment = sample_supplier_payment();
        payment.is_reversed = true;
        payment.reversal_entry_id = Some(Uuid::now_v7());
        payment.reversed_at = Some(now());
        payment.reversal_reason = Some("Duplicate wire".to_string());
        let supplier = sample_supplier();
        let tenders = vec![sample_tender()];
        let payload = build_supplier_payment_payload(
            &payment,
            &supplier,
            &tenders,
            &context(AppLocale::Es),
            now(),
        );

        assert_eq!(payload["title"], "Pago a proveedor");
        assert_eq!(payload["doc_number"], "PAG-9");
        assert_eq!(payload["status"], "Revertida");
        assert_eq!(payload["watermark"], "REVERTIDO");
        assert_eq!(payload["table"]["columns"][0]["label"], "Compra");
        assert_eq!(
            meta_value(&payload, "Motivo de reversión").as_deref(),
            Some("Duplicate wire")
        );
    }

    #[test]
    fn customer_receipt_payload_formats_debit_note_allocations_and_price_breakdown() {
        let mut detail = sample_receipt_detail();
        let dn_sale_id = detail.receipt.allocations[0].sale_id;
        let dn_sale_doc = detail.receipt.allocations[0].sale_doc_number;
        detail.allocations = vec![
            ReceiptAllocationDetail {
                sale_id: dn_sale_id,
                sale_doc_number: dn_sale_doc,
                debit_note_id: None,
                debit_note_doc_number: None,
                amount: dec!(100.00),
                created_at: now(),
            },
            ReceiptAllocationDetail {
                sale_id: dn_sale_id,
                sale_doc_number: dn_sale_doc,
                debit_note_id: Some(Uuid::now_v7()),
                debit_note_doc_number: Some(3),
                amount: dec!(30.00),
                created_at: now(),
            },
        ];
        detail.price_adjustments = vec![ReceiptPriceAdjustment {
            id: Uuid::now_v7(),
            doc_number: 3,
            sale_id: dn_sale_id,
            sale_doc_number: dn_sale_doc,
            unpaid_ratio: dec!(0.500000),
            total: dec!(40.00),
            items: vec![ReceiptPriceAdjustmentItem {
                product_name: "Bags".to_string(),
                sku: Some("BAG-1".to_string()),
                unit_code: "unit".to_string(),
                net_quantity: dec!(2),
                previous_unit_price: dec!(100.00),
                new_unit_price: dec!(120.00),
                delta_amount: dec!(40.00),
            }],
        }];
        let customer = sample_customer(dec!(50.00));
        let tenders = vec![sample_tender()];
        let payload = build_customer_receipt_payload(
            &detail,
            &customer,
            &tenders,
            &context(AppLocale::En),
            now(),
        );

        assert_eq!(payload["table"]["rows"][0][0], "S-42");
        assert_eq!(payload["table"]["rows"][1][0], "DN-3 (S-42)");
        assert_eq!(payload["price_updates"]["title"], "Price updates breakdown");
        let entry = &payload["price_updates"]["entries"][0];
        assert_eq!(entry["title"], "DN-3 (S-42)");
        assert_eq!(entry["detail"], "Unpaid share: 50% — Total: 40.00");
        assert_eq!(
            entry["items"][0],
            "Bags — 2 unit — 100.00 → 120.00 — Delta: 40.00"
        );
    }

    #[tokio::test]
    async fn renders_treasury_pdfs_for_a4_and_ticket80() {
        let tenders = vec![sample_tender()];
        let receipt = sample_receipt_detail();
        let customer = sample_customer(dec!(50.00));
        let a4 = render_customer_receipt_pdf(
            &receipt,
            &customer,
            &tenders,
            &context(AppLocale::En),
            PdfFormat::A4,
            now(),
        )
        .await
        .expect("a4 receipt pdf");
        let ticket = render_customer_receipt_pdf(
            &receipt,
            &customer,
            &tenders,
            &context(AppLocale::Es),
            PdfFormat::Ticket80,
            now(),
        )
        .await
        .expect("ticket receipt pdf");
        assert!(a4.starts_with(b"%PDF-"));
        assert!(ticket.starts_with(b"%PDF-"));
        assert_ne!(a4, ticket);

        let payment = sample_payment();
        let payment_pdf = render_operational_payment_pdf(&payment, &context(AppLocale::En), now())
            .await
            .expect("payment pdf");
        assert!(payment_pdf.starts_with(b"%PDF-"));

        let supplier_payment = sample_supplier_payment();
        let supplier_pdf = render_supplier_payment_pdf(
            &supplier_payment,
            &sample_supplier(),
            &tenders,
            &context(AppLocale::En),
            now(),
        )
        .await
        .expect("supplier payment pdf");
        assert!(supplier_pdf.starts_with(b"%PDF-"));
    }

    #[tokio::test]
    async fn treasury_layout_handles_long_names_many_allocations_and_300_char_footer() {
        let mut rich_context = context(AppLocale::En);
        rich_context.letterhead.trade_name = Some(long_name("Corner Store"));
        let footer = spaced_footer_300();
        let collapsed_footer = collapse_pdf_text(&footer);
        rich_context.letterhead.document_footer = Some(footer);

        let long_tenders: Vec<OperationalPaymentTender> = (1..=3)
            .map(|index| OperationalPaymentTender {
                id: Uuid::now_v7(),
                line_no: index,
                payment_method_id: Uuid::now_v7(),
                payment_method_name: long_name(&format!("Method {index}")),
                wallet_id: Uuid::now_v7(),
                wallet_name: long_name(&format!("Wallet {index}")),
                amount: dec!(75.00),
                reference_number: Some(format!("LONG-REFERENCE-{index}")),
                note: Some(format!(
                    "Long tender note {index} {}",
                    "descriptive text ".repeat(4)
                )),
                created_at: now(),
            })
            .collect();

        let mut receipt = sample_receipt_detail();
        receipt.receipt.is_reversed = true;
        receipt.receipt.reversal_entry_id = Some(Uuid::now_v7());
        receipt.receipt.reversed_at = Some(now());
        receipt.receipt.reversal_reason = Some("Reversed after customer request".to_string());
        receipt.receipt.amount = dec!(250.00);
        receipt.receipt.allocated_total = dec!(200.00);
        receipt.allocations = (0..8)
            .map(|index| ReceiptAllocationDetail {
                sale_id: Uuid::now_v7(),
                sale_doc_number: Some(1000 + index),
                debit_note_id: None,
                debit_note_doc_number: None,
                amount: dec!(25.00),
                created_at: now(),
            })
            .collect();
        let mut customer = sample_customer(dec!(50.00));
        customer.name = long_name("Customer");

        let receipt_a4 = render_customer_receipt_pdf(
            &receipt,
            &customer,
            &long_tenders,
            &rich_context,
            PdfFormat::A4,
            now(),
        )
        .await
        .expect("long receipt a4");
        let receipt_ticket = render_customer_receipt_pdf(
            &receipt,
            &customer,
            &long_tenders,
            &rich_context,
            PdfFormat::Ticket80,
            now(),
        )
        .await
        .expect("long receipt ticket80");
        assert!(receipt_a4.starts_with(b"%PDF-"));
        assert!(receipt_ticket.starts_with(b"%PDF-"));
        for bytes in [&receipt_a4, &receipt_ticket] {
            if let Some(text) = pdf_text_if_available(bytes) {
                let collapsed = collapse_pdf_text(&text);
                assert!(
                    collapsed.contains(&collapsed_footer),
                    "receipt PDF must render the complete 300-char footer"
                );
                assert!(
                    text.contains("REVERSED"),
                    "receipt PDF must render the reversal watermark"
                );
                for index in 0..8 {
                    assert!(
                        text.contains(&format!("S-{}", 1000 + index)),
                        "receipt PDF must render every allocation"
                    );
                }
            }
            assert_pdf_bbox_within_page(bytes);
        }

        let mut supplier_payment = sample_supplier_payment();
        supplier_payment.is_reversed = true;
        supplier_payment.reversal_entry_id = Some(Uuid::now_v7());
        supplier_payment.reversed_at = Some(now());
        supplier_payment.reversal_reason = Some("Reversed duplicate wire".to_string());
        supplier_payment.amount = dec!(230.00);
        supplier_payment.allocated_total = dec!(160.00);
        supplier_payment.reference_number = Some("LONG-WIRE-REFERENCE".to_string());
        supplier_payment.note = Some(format!(
            "Long supplier payment note {}",
            "descriptive text ".repeat(6)
        ));
        supplier_payment.allocations = (0..8)
            .map(|index| SupplierPaymentLogAllocation {
                purchase_id: Uuid::now_v7(),
                purchase_doc_number: Some(2000 + index),
                amount: dec!(20.00),
                created_at: now(),
            })
            .collect();
        let mut supplier = sample_supplier();
        supplier.name = long_name("Supplier");
        let supplier_pdf = render_supplier_payment_pdf(
            &supplier_payment,
            &supplier,
            &long_tenders,
            &rich_context,
            now(),
        )
        .await
        .expect("long supplier payment a4");
        assert!(supplier_pdf.starts_with(b"%PDF-"));
        if let Some(text) = pdf_text_if_available(&supplier_pdf) {
            let collapsed = collapse_pdf_text(&text);
            assert!(
                collapsed.contains(&collapsed_footer),
                "supplier payment PDF must render the complete 300-char footer"
            );
            assert!(
                text.contains("REVERSED"),
                "supplier payment PDF must render the reversal watermark"
            );
            for index in 0..8 {
                assert!(
                    text.contains(&format!("P-{}", 2000 + index)),
                    "supplier payment PDF must render every allocation"
                );
            }
        }
        assert_pdf_bbox_within_page(&supplier_pdf);

        let mut payment = sample_payment();
        payment.is_reversed = true;
        payment.reversal_entry_id = Some(Uuid::now_v7());
        payment.reversed_at = Some(now());
        payment.reversal_reason = Some("Reversed after review".to_string());
        payment.customer_name = Some(long_name("Customer"));
        payment.note = Some(format!(
            "Long operational payment note {}",
            "descriptive text ".repeat(6)
        ));
        payment.tenders = long_tenders;
        let payment_pdf = render_operational_payment_pdf(&payment, &rich_context, now())
            .await
            .expect("long operational payment a4");
        assert!(payment_pdf.starts_with(b"%PDF-"));
        if let Some(text) = pdf_text_if_available(&payment_pdf) {
            let collapsed = collapse_pdf_text(&text);
            assert!(
                collapsed.contains(&collapsed_footer),
                "operational payment PDF must render the complete 300-char footer"
            );
            assert!(
                text.contains("REVERSED"),
                "operational payment PDF must render the reversal watermark"
            );
            assert!(
                text.contains("S-42"),
                "operational payment PDF must render its linked sale reference"
            );
        }
        assert_pdf_bbox_within_page(&payment_pdf);
    }
}
