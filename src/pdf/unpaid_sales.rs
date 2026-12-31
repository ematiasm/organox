//! Customer unpaid sales summary PDF payload builder and renderer.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::customer_accounts::model::{CustomerUnpaidSalesSummary, UnpaidSaleDetail};
use crate::pdf::commercial::{labels_payload, letterhead_payload, quantity_with_unit};
use crate::pdf::debit_notes::format_unpaid_share_percent;
use crate::pdf::format::{
    DocNumberKind, format_date, format_datetime, format_doc_number, format_money, format_quantity,
};
use crate::pdf::http::{PdfContext, PdfFormat};
use crate::pdf::world::{PdfError, logo_path_for_content_type, render_pdf};

fn clean_field(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
}

fn sale_heading(sale: &UnpaidSaleDetail, context: &PdfContext) -> String {
    let labels = context.labels();
    match sale.doc_number {
        Some(number) => format_doc_number(DocNumberKind::Sale, number, context.locale),
        None => labels.sale().to_string(),
    }
}

fn debit_notes_payload(sale: &UnpaidSaleDetail, context: &PdfContext) -> Vec<Value> {
    let labels = context.labels();
    let locale = context.locale;
    sale.debit_notes
        .iter()
        .map(|note| {
            let doc_number = format_doc_number(DocNumberKind::DebitNote, note.doc_number, locale);
            let created_at = format_datetime(
                note.created_at,
                locale,
                &context.timezone,
                context.time_format,
            );
            let items: Vec<String> = note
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
                "title": format!("{doc_number} — {created_at}"),
                "detail": format!(
                    "{}: {} — {}: {}",
                    labels.unpaid_share(),
                    format_unpaid_share_percent(note.unpaid_ratio, locale),
                    labels.total(),
                    format_money(note.total, locale),
                ),
                "items": items,
            })
        })
        .collect()
}

fn sale_totals_payload(sale: &UnpaidSaleDetail, context: &PdfContext) -> Vec<Value> {
    let locale = context.locale;
    let labels = context.labels();
    let mut totals = vec![json!({
        "label": labels.charged(),
        "value": format_money(sale.charged, locale),
        "bold": false,
    })];
    if sale.cancelled > Decimal::ZERO {
        totals.push(json!({
            "label": labels.credited(),
            "value": format_money(sale.cancelled, locale),
            "bold": false,
        }));
    }
    if sale.allocated > Decimal::ZERO {
        totals.push(json!({
            "label": labels.paid(),
            "value": format_money(sale.allocated, locale),
            "bold": false,
        }));
    }
    totals.push(json!({
        "label": labels.balance_due(),
        "value": format_money(sale.outstanding, locale),
        "bold": true,
    }));
    totals
}

/// Build the pre-formatted, localized JSON payload rendered by the unpaid-sales
/// A4 and 80mm templates.
pub fn build_unpaid_sales_payload(
    summary: &CustomerUnpaidSalesSummary,
    context: &PdfContext,
    format: PdfFormat,
    now: DateTime<Utc>,
) -> Value {
    let locale = context.locale;
    let labels = context.labels();

    let mut meta = vec![json!({
        "label": labels.customer(),
        "value": summary.customer_name,
    })];
    if let Some(tax_id) = clean_field(&summary.customer_tax_id) {
        meta.push(json!({
            "label": labels.tax_id(),
            "value": tax_id,
        }));
    }
    meta.push(json!({
        "label": labels.unpaid_sales_count(),
        "value": summary.sales.len().to_string(),
    }));
    meta.push(json!({
        "label": labels.total_due(),
        "value": format_money(summary.outstanding_total, locale),
    }));

    let columns = vec![
        json!({"label": labels.item(), "align": "left"}),
        json!({"label": labels.sku(), "align": "left"}),
        json!({"label": labels.qty(), "align": "right"}),
        json!({"label": labels.unit_price(), "align": "right"}),
        json!({"label": labels.subtotal(), "align": "right"}),
    ];

    let sales: Vec<Value> = summary
        .sales
        .iter()
        .map(|sale| {
            let heading = sale_heading(sale, context);
            let date = format_datetime(
                sale.completed_at,
                locale,
                &context.timezone,
                context.time_format,
            );
            let due_date_line = sale
                .due_date
                .map(|due| format!("{}: {}", labels.due_date(), format_date(due, locale)));
            let totals = sale_totals_payload(sale, context);
            let debit_notes = debit_notes_payload(sale, context);
            let debit_notes_title = labels.price_update_breakdown();

            match format {
                PdfFormat::A4 => {
                    let rows: Vec<Value> = sale
                        .items
                        .iter()
                        .map(|item| {
                            let quantity = format_quantity(item.quantity, locale);
                            let unit = item.unit_code.trim();
                            let quantity_unit = if unit.is_empty() {
                                quantity
                            } else {
                                format!("{quantity} {unit}")
                            };
                            json!([
                                item.product_name,
                                clean_field(&item.product_sku).unwrap_or_default(),
                                quantity_unit,
                                format_money(item.unit_price, locale),
                                format_money(item.subtotal(), locale),
                            ])
                        })
                        .collect();
                    json!({
                        "heading": heading,
                        "date": date,
                        "due_date_line": due_date_line,
                        "table": {
                            "columns": columns,
                            "rows": rows,
                        },
                        "debit_notes_title": debit_notes_title,
                        "debit_notes": debit_notes,
                        "totals": totals,
                    })
                }
                PdfFormat::Ticket80 => {
                    let items: Vec<Value> = sale
                        .items
                        .iter()
                        .map(|item| {
                            let quantity = format_quantity(item.quantity, locale);
                            let unit = item.unit_code.trim();
                            let quantity_unit = if unit.is_empty() {
                                quantity
                            } else {
                                format!("{quantity} {unit}")
                            };
                            json!({
                                "name": item.product_name,
                                "sku": clean_field(&item.product_sku),
                                "quantity_unit": quantity_unit,
                                "unit_price": format_money(item.unit_price, locale),
                                "subtotal": format_money(item.subtotal(), locale),
                            })
                        })
                        .collect();
                    json!({
                        "heading": heading,
                        "date": date,
                        "due_date_line": due_date_line,
                        "items": items,
                        "debit_notes_title": debit_notes_title,
                        "debit_notes": debit_notes,
                        "totals": totals,
                    })
                }
            }
        })
        .collect();

    let mut payload = json!({
        "locale": locale.as_str(),
        "title": labels.unpaid_sales_summary_title(),
        "doc_number": Value::Null,
        "status": Value::Null,
        "watermark": Value::Null,
        "standard_notice": labels.footer_notice(),
        "emitted_at": format_datetime(now, locale, &context.timezone, context.time_format),
        "labels": labels_payload(labels),
        "letterhead": letterhead_payload(context),
        "meta": meta,
        "unpaid_sales": {
            "empty_message": labels.no_unpaid_sales(),
            "sales": sales,
            "grand_total_label": labels.total_due(),
            "grand_total": format_money(summary.outstanding_total, locale),
        },
    });

    if let Some(logo) = &context.letterhead.logo {
        payload["logo_path"] = json!(logo_path_for_content_type(&logo.content_type));
    }

    payload
}

/// Render a customer's unpaid sales summary as an A4 document or 80mm ticket.
pub async fn render_unpaid_sales_pdf(
    summary: &CustomerUnpaidSalesSummary,
    context: &PdfContext,
    format: PdfFormat,
    now: DateTime<Utc>,
) -> Result<Vec<u8>, PdfError> {
    let payload = build_unpaid_sales_payload(summary, context, format, now);
    let payload_json =
        serde_json::to_string(&payload).map_err(|err| PdfError::InvalidPayload(err.to_string()))?;
    let template = match format {
        PdfFormat::A4 => "/templates/unpaid_sales_a4.typ",
        PdfFormat::Ticket80 => "/templates/unpaid_sales_ticket80.typ",
    };
    render_pdf(template, &payload_json, context.letterhead.logo.clone()).await
}

#[cfg(test)]
mod tests {
    use chrono::{NaiveDate, TimeZone};
    use rust_decimal_macros::dec;
    use uuid::Uuid;

    use super::*;
    use crate::business_profile::model::PublicLetterhead;
    use crate::customer_accounts::model::{
        ReceiptPriceAdjustmentItem, UnpaidSaleDebitNote, UnpaidSaleItem,
    };
    use crate::pdf::test_support::{assert_pdf_bbox_within_page, pdf_text_if_available};
    use crate::settings::model::{AppLocale, AppTimeFormat};

    fn sample_debit_note() -> UnpaidSaleDebitNote {
        UnpaidSaleDebitNote {
            id: Uuid::now_v7(),
            doc_number: 3,
            created_at: Utc.with_ymd_and_hms(2026, 3, 6, 9, 30, 0).unwrap(),
            unpaid_ratio: dec!(1),
            total: dec!(40.00),
            items: vec![ReceiptPriceAdjustmentItem {
                product_name: "ExtraLongArtisanSourdoughBatch".to_string(),
                sku: Some("FLO-1".to_string()),
                unit_code: "kg".to_string(),
                net_quantity: dec!(2.5),
                previous_unit_price: dec!(100.00),
                new_unit_price: dec!(116.00),
                delta_amount: dec!(40.00),
            }],
        }
    }

    fn sample_summary() -> CustomerUnpaidSalesSummary {
        let first_at = Utc.with_ymd_and_hms(2026, 3, 5, 13, 5, 0).unwrap();
        let second_at = Utc.with_ymd_and_hms(2026, 3, 12, 16, 30, 0).unwrap();
        CustomerUnpaidSalesSummary {
            customer_id: Uuid::now_v7(),
            customer_name: "Ana Pérez".to_string(),
            customer_tax_id: Some("30-70999888-1".to_string()),
            outstanding_total: dec!(325.00),
            sales: vec![
                UnpaidSaleDetail {
                    sale_id: Uuid::now_v7(),
                    doc_number: Some(42),
                    completed_at: first_at,
                    due_date: Some(NaiveDate::from_ymd_opt(2026, 4, 15).unwrap()),
                    charged: dec!(250.00),
                    cancelled: dec!(25.00),
                    allocated: dec!(50.00),
                    outstanding: dec!(175.00),
                    items: vec![UnpaidSaleItem {
                        id: Uuid::now_v7(),
                        product_id: Uuid::now_v7(),
                        product_name: "Flour".to_string(),
                        product_sku: Some("FLO-1".to_string()),
                        unit_code: "kg".to_string(),
                        quantity: dec!(2.5),
                        unit_price: dec!(100.00),
                    }],
                    debit_notes: vec![sample_debit_note()],
                },
                UnpaidSaleDetail {
                    sale_id: Uuid::now_v7(),
                    doc_number: Some(47),
                    completed_at: second_at,
                    due_date: None,
                    charged: dec!(150.00),
                    cancelled: Decimal::ZERO,
                    allocated: Decimal::ZERO,
                    outstanding: dec!(150.00),
                    items: vec![UnpaidSaleItem {
                        id: Uuid::now_v7(),
                        product_id: Uuid::now_v7(),
                        product_name: "Olive Oil".to_string(),
                        product_sku: None,
                        unit_code: "u".to_string(),
                        quantity: dec!(3),
                        unit_price: dec!(50.00),
                    }],
                    debit_notes: Vec::new(),
                },
            ],
        }
    }

    fn context(locale: AppLocale) -> PdfContext {
        PdfContext {
            letterhead: PublicLetterhead {
                trade_name: Some("Corner Store".to_string()),
                legal_name: Some("Corner Store LLC".to_string()),
                address: Some("123 Main St".to_string()),
                phone: Some("+1 555 0100".to_string()),
                email: Some("store@example.com".to_string()),
                tax_id: Some("TAX-PUBLIC-1".to_string()),
                document_footer: Some("Thank you".to_string()),
                logo: None,
            },
            locale,
            timezone: "UTC".to_string(),
            time_format: AppTimeFormat::Auto,
        }
    }

    #[test]
    fn a4_payload_lists_sales_items_and_localized_totals() {
        let summary = sample_summary();
        let now = Utc.with_ymd_and_hms(2026, 3, 20, 10, 0, 0).unwrap();
        let payload =
            build_unpaid_sales_payload(&summary, &context(AppLocale::Es), PdfFormat::A4, now);

        assert_eq!(payload["title"], "Resumen de ventas impagas");
        assert_eq!(
            payload["unpaid_sales"]["grand_total_label"],
            "Total adeudado"
        );
        assert_eq!(payload["unpaid_sales"]["grand_total"], "325,00");
        let sales = payload["unpaid_sales"]["sales"].as_array().unwrap();
        assert_eq!(sales.len(), 2);
        assert_eq!(sales[0]["heading"], "V-42");
        assert_eq!(sales[0]["table"]["rows"][0][0], "Flour");
        assert_eq!(sales[0]["table"]["rows"][0][2], "2,5 kg");
        assert_eq!(sales[0]["totals"].as_array().unwrap().len(), 4);
        assert_eq!(sales[1]["heading"], "V-47");
        assert_eq!(sales[1]["totals"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn payload_lists_active_debit_notes_for_a4_and_ticket80_in_both_locales() {
        let summary = sample_summary();
        let now = Utc.with_ymd_and_hms(2026, 3, 20, 10, 0, 0).unwrap();

        for format in [PdfFormat::A4, PdfFormat::Ticket80] {
            let en = build_unpaid_sales_payload(&summary, &context(AppLocale::En), format, now);
            let en_sale = &en["unpaid_sales"]["sales"][0];
            assert_eq!(en_sale["debit_notes_title"], "Price updates breakdown");
            let en_notes = en_sale["debit_notes"].as_array().unwrap();
            assert_eq!(en_notes.len(), 1);
            assert_eq!(en_notes[0]["title"], "DN-3 — 3/6/26, 9:30 AM");
            assert_eq!(en_notes[0]["detail"], "Unpaid share: 100% — Total: 40.00");
            assert_eq!(
                en_notes[0]["items"][0],
                "ExtraLongArtisanSourdoughBatch — 2.5 kg — 100.00 → 116.00 — Delta: 40.00"
            );
            assert_eq!(en["unpaid_sales"]["sales"][1]["debit_notes"], json!([]));

            let es = build_unpaid_sales_payload(&summary, &context(AppLocale::Es), format, now);
            let es_sale = &es["unpaid_sales"]["sales"][0];
            assert_eq!(
                es_sale["debit_notes_title"],
                "Detalle de actualizaciones de precio"
            );
            let es_notes = es_sale["debit_notes"].as_array().unwrap();
            assert_eq!(es_notes.len(), 1);
            assert_eq!(es_notes[0]["title"], "ND-3 — 6/3/26, 09:30");
            assert_eq!(es_notes[0]["detail"], "Parte impaga: 100% — Total: 40,00");
            assert_eq!(
                es_notes[0]["items"][0],
                "ExtraLongArtisanSourdoughBatch — 2,5 kg — 100,00 → 116,00 — Diferencia: 40,00"
            );
        }
    }

    #[tokio::test]
    async fn renders_valid_a4_and_ticket80_pdfs_for_populated_and_empty_summaries() {
        let summary = sample_summary();
        let now = Utc.with_ymd_and_hms(2026, 3, 20, 10, 0, 0).unwrap();

        for (locale, expected_heading) in [(AppLocale::En, "S-42"), (AppLocale::Es, "V-42")] {
            for format in [PdfFormat::A4, PdfFormat::Ticket80] {
                let bytes = render_unpaid_sales_pdf(&summary, &context(locale), format, now)
                    .await
                    .expect("unpaid sales PDF should compile");
                assert!(bytes.starts_with(b"%PDF-"));
                assert_pdf_bbox_within_page(&bytes);
                if let Some(text) = pdf_text_if_available(&bytes) {
                    assert!(text.contains("Ana Pérez"), "missing customer name: {text}");
                    assert!(
                        text.contains(expected_heading),
                        "missing sale heading: {text}"
                    );
                    assert!(text.contains("Flour"), "missing product name: {text}");
                    assert!(text.contains("Olive Oil"), "missing second product: {text}");
                    assert!(
                        text.contains(if locale == AppLocale::En {
                            "DN-3"
                        } else {
                            "ND-3"
                        }),
                        "missing debit note title: {text}"
                    );
                    assert!(
                        text.contains(if locale == AppLocale::En {
                            "Price updates breakdown"
                        } else {
                            "Detalle de actualizaciones de precio"
                        }),
                        "missing debit note section heading: {text}"
                    );
                }
            }
        }

        let empty = CustomerUnpaidSalesSummary {
            customer_id: Uuid::now_v7(),
            customer_name: "Empty Customer".to_string(),
            customer_tax_id: None,
            outstanding_total: Decimal::ZERO,
            sales: Vec::new(),
        };
        for format in [PdfFormat::A4, PdfFormat::Ticket80] {
            let bytes = render_unpaid_sales_pdf(&empty, &context(AppLocale::En), format, now)
                .await
                .expect("empty unpaid sales PDF should compile");
            assert!(bytes.starts_with(b"%PDF-"));
            assert_pdf_bbox_within_page(&bytes);
            if let Some(text) = pdf_text_if_available(&bytes) {
                assert!(
                    text.contains("No unpaid sales."),
                    "missing empty notice: {text}"
                );
            }
        }
    }
}
