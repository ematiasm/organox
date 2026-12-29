//! Purchase A4 PDF payload builder and renderer.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::pdf::commercial::{
    build_a4_commercial_payload, clean_field, meta_row, quantity_with_unit, render_commercial_a4,
};
use crate::pdf::format::{DocNumberKind, format_date, format_doc_number, format_money};
use crate::pdf::http::PdfContext;
use crate::pdf::world::PdfError;
use crate::purchases::model::{Purchase, PurchaseStatus};

fn status_label(status: PurchaseStatus, labels: crate::pdf::PdfLabels) -> &'static str {
    match status {
        PurchaseStatus::Draft => labels.status_draft(),
        PurchaseStatus::Completed => labels.status_completed(),
    }
}

/// Build the pre-formatted, localized JSON payload rendered by the commercial
/// A4 template for a purchase.
pub fn build_purchase_payload(
    purchase: &Purchase,
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Value {
    let labels = context.labels();
    let locale = labels.locale();
    let doc_number = purchase
        .doc_number
        .map(|number| format_doc_number(DocNumberKind::Purchase, number, locale));

    let mut meta = Vec::new();
    if let Some(supplier) = clean_field(&purchase.supplier_name) {
        meta.push(meta_row(labels.supplier(), supplier));
    }
    if let Some(tax_id) = clean_field(&purchase.supplier_tax_id) {
        meta.push(meta_row(labels.tax_id(), tax_id));
    }
    if let Some(operator) = purchase
        .operator
        .as_ref()
        .map(|actor| actor.display_name.clone())
        .and_then(|name| clean_field(&Some(name)))
    {
        meta.push(meta_row(labels.operator(), operator));
    }
    meta.push(meta_row(
        labels.purchase_date(),
        format_date(purchase.purchase_date, locale),
    ));
    if let Some(due_date) = purchase.due_date {
        meta.push(meta_row(labels.due_date(), format_date(due_date, locale)));
    }
    if let Some(reference) = clean_field(&purchase.external_reference) {
        meta.push(meta_row(labels.external_reference(), reference));
    }

    let columns = vec![
        json!({"label": labels.item(), "align": "left"}),
        json!({"label": labels.sku(), "align": "left"}),
        json!({"label": labels.qty(), "align": "right"}),
        json!({"label": labels.unit_cost(), "align": "right"}),
        json!({"label": labels.subtotal(), "align": "right"}),
    ];
    let rows: Vec<Value> = purchase
        .items
        .iter()
        .map(|item| {
            json!([
                item.product_name,
                clean_field(&item.product_sku).unwrap_or_default(),
                quantity_with_unit(item.quantity, &item.unit_code, labels),
                format_money(item.unit_cost, locale),
                format_money(item.subtotal(), locale),
            ])
        })
        .collect();

    let mut body = vec![format!(
        "{}: {}",
        labels.total(),
        format_money(purchase.total(), locale)
    )];
    for payment in &purchase.payments {
        let mut line = format!(
            "{}: {} — {}: {} — {}",
            labels.payment(),
            payment.payment_method_name,
            labels.wallet(),
            payment.wallet_name,
            format_money(payment.amount, locale)
        );
        if let Some(reference) = clean_field(&payment.reference_number) {
            line.push_str(&format!(" — {}: {}", labels.reference(), reference));
        }
        if let Some(note) = clean_field(&payment.note) {
            line.push_str(&format!(" — {}: {}", labels.note(), note));
        }
        body.push(line);
    }
    let on_account = purchase.on_account();
    if on_account > Decimal::ZERO {
        body.push(format!(
            "{}: {}",
            labels.on_account(),
            format_money(on_account, locale)
        ));
    }
    if let Some(number) = purchase.payment_doc_number {
        body.push(format!(
            "{}: {}",
            labels.payment_document(),
            format_doc_number(DocNumberKind::Payment, number, locale)
        ));
    }
    if let Some(note) = clean_field(&purchase.note) {
        body.push(format!("{}: {}", labels.note(), note));
    }

    build_a4_commercial_payload(
        labels.purchase_title(),
        doc_number,
        status_label(purchase.status, labels),
        None,
        context,
        now,
        meta,
        columns,
        rows,
        body,
    )
}

/// Render a completed purchase PDF using the shared commercial A4 template.
pub async fn render_purchase_pdf(
    purchase: &Purchase,
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Result<Vec<u8>, PdfError> {
    let payload = build_purchase_payload(purchase, context, now);
    render_commercial_a4(context, &payload).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::ActorRef;
    use crate::business_profile::model::PublicLetterhead;
    use crate::pdf::test_support::{
        assert_pdf_bbox_within_page, collapse_pdf_text, pdf_text_if_available,
    };
    use crate::purchases::model::{PurchaseItem, PurchasePayment};
    use crate::settings::model::{AppLocale, AppTimeFormat};
    use chrono::{NaiveDate, TimeZone};
    use rust_decimal_macros::dec;
    use uuid::Uuid;

    fn sample_purchase() -> Purchase {
        let created = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        Purchase {
            id: Uuid::now_v7(),
            status: PurchaseStatus::Completed,
            doc_number: Some(108),
            items: vec![PurchaseItem {
                id: Uuid::now_v7(),
                product_id: Uuid::now_v7(),
                product_name: "Flour".to_string(),
                product_sku: Some("FLO-1".to_string()),
                unit_code: "kg".to_string(),
                catalog_cost: Some(dec!(120.00)),
                quantity: dec!(2.5),
                unit_cost: dec!(125.50),
            }],
            frozen_total: Some(dec!(313.75)),
            supplier_id: Some(Uuid::now_v7()),
            supplier_name: Some("Mill".to_string()),
            supplier_tax_id: Some("30-70999888-1".to_string()),
            purchase_date: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            due_date: Some(NaiveDate::from_ymd_opt(2026, 4, 10).unwrap()),
            note: Some("Weekly order".to_string()),
            external_reference: Some("INV-9".to_string()),
            created_by: Uuid::now_v7(),
            created_at: created,
            completed_at: Some(created),
            operator: Some(ActorRef {
                id: Uuid::now_v7(),
                display_name: "Store Owner".to_string(),
            }),
            payments: vec![PurchasePayment {
                payment_method_id: Uuid::now_v7(),
                payment_method_name: "Transfer".to_string(),
                wallet_id: Uuid::now_v7(),
                wallet_name: "Bank".to_string(),
                amount: dec!(200.00),
                reference_number: Some("TRF-1".to_string()),
                note: Some("Paid".to_string()),
            }],
            payment_id: Some(Uuid::now_v7()),
            payment_doc_number: Some(12),
        }
    }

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

    #[test]
    fn a4_payload_contains_supplier_items_totals_and_details() {
        let purchase = sample_purchase();
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let payload = build_purchase_payload(&purchase, &context(AppLocale::En), now);

        assert_eq!(payload["title"], "Purchase");
        assert_eq!(payload["doc_number"], "P-108");
        assert_eq!(payload["status"], "Completed");
        assert!(payload.get("watermark").is_none());
        assert_eq!(
            payload["standard_notice"],
            "Internal document — Not a tax invoice"
        );
        assert_eq!(payload["letterhead"]["trade_name"], "Corner Store");
        assert!(payload["letterhead"].get("bank_name").is_none());

        assert_eq!(payload["meta"][0]["label"], "Supplier");
        assert_eq!(payload["meta"][0]["value"], "Mill");
        assert!(
            payload["meta"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["label"] == "External reference" && row["value"] == "INV-9")
        );
        assert_eq!(payload["table"]["rows"][0][0], "Flour");
        assert_eq!(payload["table"]["rows"][0][1], "FLO-1");
        assert_eq!(payload["table"]["rows"][0][2], "2.5 kg");
        assert_eq!(payload["table"]["rows"][0][3], "125.50");
        assert_eq!(payload["table"]["rows"][0][4], "313.75");

        let body = payload["body"].as_array().unwrap();
        assert_eq!(body[0], "Total: 313.75");
        assert_eq!(
            body[1],
            "Payment: Transfer — Wallet: Bank — 200.00 — Reference: TRF-1 — Note: Paid"
        );
        assert_eq!(body[2], "On account: 113.75");
        assert_eq!(body[3], "Payment document: PAY-12");
        assert_eq!(body[4], "Note: Weekly order");
    }

    #[test]
    fn spanish_payload_localizes_labels_and_number() {
        let purchase = sample_purchase();
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let payload = build_purchase_payload(&purchase, &context(AppLocale::Es), now);
        assert_eq!(payload["title"], "Compra");
        assert_eq!(payload["doc_number"], "C-108");
        assert_eq!(payload["status"], "Completada");
        assert_eq!(payload["meta"][0]["label"], "Proveedor");
        assert_eq!(payload["table"]["columns"][3]["label"], "Costo unitario");
        assert_eq!(
            payload["standard_notice"],
            "Comprobante interno — No válido como factura"
        );
    }

    #[tokio::test]
    async fn renders_commercial_a4_pdf() {
        let purchase = sample_purchase();
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let bytes = render_purchase_pdf(&purchase, &context(AppLocale::En), now)
            .await
            .expect("rendered purchase pdf");
        assert!(bytes.starts_with(b"%PDF-"));
        assert!(bytes.len() > 1_000);
    }

    #[tokio::test]
    async fn renders_long_unbroken_text_inside_the_page_and_normalizes_tabs() {
        let mut purchase = sample_purchase();
        let long_supplier = "S".repeat(200);
        let long_reference = "R".repeat(120);
        let long_name = "P".repeat(200);
        let long_sku = "K".repeat(64);
        let long_note = "N".repeat(500);
        let long_payment_reference = "X".repeat(120);
        let long_payment_note = "M".repeat(500);
        purchase.supplier_name = Some(long_supplier.clone());
        purchase.supplier_tax_id = Some("T".repeat(32));
        purchase.external_reference = Some(long_reference.clone());
        purchase.note = Some(long_note.clone());
        purchase.items[0].product_name = format!("{long_name} doble\tdoble\ty tab");
        purchase.items[0].product_sku = Some(long_sku.clone());
        purchase.payments[0].reference_number = Some(long_payment_reference.clone());
        purchase.payments[0].note = Some(long_payment_note.clone());

        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let bytes = render_purchase_pdf(&purchase, &context(AppLocale::En), now)
            .await
            .expect("rendered long purchase pdf");
        assert_pdf_bbox_within_page(&bytes);

        if let Some(text) = pdf_text_if_available(&bytes) {
            assert!(
                !text.contains('\u{200b}'),
                "PDF text must not contain zero-width characters"
            );
            assert!(
                !text.contains('\u{00ad}'),
                "PDF text must not contain soft hyphens"
            );
            let collapsed = collapse_pdf_text(&text);
            for (label, expected) in [
                ("supplier", &long_supplier),
                ("external reference", &long_reference),
                ("product name", &long_name),
                ("sku", &long_sku),
                ("purchase note", &long_note),
                ("payment reference", &long_payment_reference),
                ("payment note", &long_payment_note),
            ] {
                assert!(
                    collapsed.contains(expected),
                    "purchase PDF must render the complete {label}"
                );
            }
            let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                normalized.contains("doble doble y tab"),
                "tab characters must render as spaces, got: {normalized}"
            );
        }
    }
}
