//! Sale PDF payload builder and renderer.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::pdf::format::{
    DocNumberKind, format_date, format_datetime, format_doc_number, format_money, format_quantity,
};
use crate::pdf::http::{PdfContext, PdfFormat};
use crate::pdf::world::{PdfError, logo_path_for_content_type, render_pdf};
use crate::sales::model::{Sale, SaleStatus};

fn clean_owned(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
}

fn clean_field(value: &Option<String>) -> Option<String> {
    clean_owned(value.as_deref())
}

fn sale_status_label(status: SaleStatus, labels: crate::pdf::PdfLabels) -> &'static str {
    match status {
        SaleStatus::Draft => labels.sale_draft(),
        SaleStatus::Completed => labels.sale_completed(),
    }
}

/// Build the pre-formatted, localized JSON payload rendered by the sale
/// A4 and 80mm templates.
pub fn build_sale_payload(
    sale: &Sale,
    context: &PdfContext,
    format: PdfFormat,
    now: DateTime<Utc>,
) -> Value {
    let locale = context.locale;
    let labels = context.labels();

    let doc_number = sale
        .doc_number
        .map(|number| format_doc_number(DocNumberKind::Sale, number, locale));
    let status_label = sale_status_label(sale.status, labels);
    let completed_at = format_datetime(
        sale.completed_at.unwrap_or(sale.created_at),
        locale,
        &context.timezone,
        context.time_format,
    );
    let due_date = sale.due_date.map(|date| format_date(date, locale));
    let customer =
        clean_field(&sale.customer_name).unwrap_or_else(|| labels.walk_in_customer().to_string());
    let customer_tax_id = clean_field(&sale.customer_tax_id);
    let operator = sale
        .operator
        .as_ref()
        .map(|actor| actor.display_name.clone())
        .and_then(|name| clean_owned(Some(&name)));

    let items: Vec<Value> = sale
        .items
        .iter()
        .map(|item| {
            let quantity = format_quantity(item.quantity, locale);
            let unit = item.unit_code.trim();
            let quantity_unit = if unit.is_empty() {
                quantity.clone()
            } else {
                format!("{quantity} {unit}")
            };
            json!({
                "name": item.product_name,
                "sku": clean_field(&item.product_sku),
                "quantity": quantity,
                "unit": item.unit_code,
                "quantity_unit": quantity_unit,
                "unit_price": format_money(item.unit_price, locale),
                "subtotal": format_money(item.subtotal(), locale),
            })
        })
        .collect();

    let payments: Vec<Value> = sale
        .payments
        .iter()
        .map(|payment| {
            let mut value = json!({
                "method": payment.payment_method_name,
                "amount": format_money(payment.amount, locale),
                "reference_number": clean_field(&payment.reference_number),
                "note": clean_field(&payment.note),
            });
            if format == PdfFormat::A4 {
                value["wallet"] = json!(payment.wallet_name);
            }
            value
        })
        .collect();

    let on_account_amount = sale.on_account();
    let on_account =
        (on_account_amount > Decimal::ZERO).then(|| format_money(on_account_amount, locale));
    let payment_doc_number = sale
        .payment_doc_number
        .map(|number| format_doc_number(DocNumberKind::Payment, number, locale));

    let mut meta = vec![json!({
        "label": labels.customer(),
        "value": customer,
    })];
    if let Some(tax_id) = &customer_tax_id {
        meta.push(json!({
            "label": labels.tax_id(),
            "value": tax_id,
        }));
    }
    if let Some(operator) = &operator {
        meta.push(json!({
            "label": labels.operator(),
            "value": operator,
        }));
    }
    meta.push(json!({
        "label": labels.date(),
        "value": completed_at,
    }));
    if let Some(due_date) = &due_date {
        meta.push(json!({
            "label": labels.due_date(),
            "value": due_date,
        }));
    }

    let columns = vec![
        json!({"label": labels.item(), "align": "left"}),
        json!({"label": labels.sku(), "align": "left"}),
        json!({"label": labels.qty(), "align": "right"}),
        json!({"label": labels.unit_price(), "align": "right"}),
        json!({"label": labels.subtotal(), "align": "right"}),
    ];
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

    let mut summary_lines = vec![format!(
        "{}: {}",
        labels.total(),
        format_money(sale.total(), locale)
    )];
    for payment in &sale.payments {
        let mut line = match format {
            PdfFormat::A4 => format!(
                "{}: {} — {}: {} — {}",
                labels.payment(),
                payment.payment_method_name,
                labels.wallet(),
                payment.wallet_name,
                format_money(payment.amount, locale)
            ),
            PdfFormat::Ticket80 => format!(
                "{}: {} — {}",
                labels.payment(),
                payment.payment_method_name,
                format_money(payment.amount, locale)
            ),
        };
        if let Some(reference) = clean_field(&payment.reference_number) {
            line.push_str(&format!(" — {}: {}", labels.reference(), reference));
        }
        if let Some(note) = clean_field(&payment.note) {
            line.push_str(&format!(" — {}: {}", labels.note(), note));
        }
        summary_lines.push(line);
    }
    if let Some(amount) = &on_account {
        summary_lines.push(format!("{}: {}", labels.on_account(), amount));
    }
    if let Some(document) = &payment_doc_number {
        summary_lines.push(format!("{}: {}", labels.payment_document(), document));
    }

    let emitted_at = format_datetime(now, locale, &context.timezone, context.time_format);
    let logo_path = context
        .letterhead
        .logo
        .as_ref()
        .map(|logo| logo_path_for_content_type(&logo.content_type));

    let letterhead = &context.letterhead;
    let mut payload = json!({
        "locale": locale.as_str(),
        "title": labels.sale_title(),
        "doc_number": doc_number,
        "status": status_label,
        "standard_notice": labels.footer_notice(),
        "emitted_at": emitted_at,
        "logo_path": logo_path,
        "labels": {
            "page": labels.page(),
            "issued": labels.issued(),
            "tax_id": labels.tax_id(),
            "customer": labels.customer(),
            "operator": labels.operator(),
            "date": labels.date(),
            "due_date": labels.due_date(),
            "status": labels.status(),
            "item": labels.item(),
            "sku": labels.sku(),
            "qty": labels.qty(),
            "unit_price": labels.unit_price(),
            "subtotal": labels.subtotal(),
            "total": labels.total(),
            "payment": labels.payment(),
            "on_account": labels.on_account(),
            "note": labels.note(),
            "reference": labels.reference(),
            "wallet": labels.wallet(),
            "doc_number": labels.doc_number(),
            "payment_document": labels.payment_document(),
        },
        "letterhead": {
            "trade_name": &letterhead.trade_name,
            "legal_name": &letterhead.legal_name,
            "address": &letterhead.address,
            "phone": &letterhead.phone,
            "email": &letterhead.email,
            "tax_id": &letterhead.tax_id,
            "document_footer": &letterhead.document_footer,
        },
        "meta": meta,
        "sale": {
            "customer": customer,
            "customer_tax_id": customer_tax_id,
            "operator": operator,
            "completed_at": completed_at,
            "due_date": due_date,
            "items": items,
            "total": format_money(sale.total(), locale),
            "payments": payments,
            "on_account": on_account,
            "payment_doc_number": payment_doc_number,
            "summary": summary_lines,
        },
    });

    match format {
        PdfFormat::A4 => {
            payload["table"] = json!({
                "columns": columns,
                "rows": rows,
            });
            payload["body"] = json!(summary_lines);
        }
        PdfFormat::Ticket80 => {}
    }

    payload
}

/// Render a completed sale PDF for the requested paper format.
pub async fn render_sale_pdf(
    sale: &Sale,
    context: &PdfContext,
    format: PdfFormat,
    now: DateTime<Utc>,
) -> Result<Vec<u8>, PdfError> {
    let payload = build_sale_payload(sale, context, format, now);
    let payload_json =
        serde_json::to_string(&payload).map_err(|err| PdfError::InvalidPayload(err.to_string()))?;
    let template = match format {
        PdfFormat::A4 => "/templates/sale_a4.typ",
        PdfFormat::Ticket80 => "/templates/sale_ticket80.typ",
    };
    render_pdf(template, &payload_json, context.letterhead.logo.clone()).await
}

#[cfg(test)]
mod tests {
    use chrono::{NaiveDate, TimeZone};
    use rust_decimal_macros::dec;
    use uuid::Uuid;

    use super::*;
    use crate::auth::ActorRef;
    use crate::business_profile::model::PublicLetterhead;
    use crate::catalog::model::ProductUnitSummary;
    use crate::sales::model::{SaleItem, SalePayment};
    use crate::settings::model::{AppLocale, AppTimeFormat};

    fn sample_sale() -> Sale {
        let created = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        Sale {
            id: Uuid::now_v7(),
            status: SaleStatus::Completed,
            doc_number: Some(42),
            items: vec![SaleItem {
                id: Uuid::now_v7(),
                product_id: Uuid::now_v7(),
                product_name: "Flour".to_string(),
                product_sku: Some("FLO-1".to_string()),
                unit_code: "kg".to_string(),
                unit: ProductUnitSummary {
                    id: Uuid::now_v7(),
                    code: "kg".to_string(),
                    name: "Kilogram".to_string(),
                    allows_fractional: true,
                },
                quantity: dec!(2.5),
                unit_price: dec!(100.00),
            }],
            frozen_total: Some(dec!(250.00)),
            created_by: Uuid::now_v7(),
            created_at: created,
            completed_at: Some(created),
            customer_id: Some(Uuid::now_v7()),
            customer_name: Some("Ana Pérez".to_string()),
            customer_tax_id: Some("30-70999888-1".to_string()),
            due_date: Some(NaiveDate::from_ymd_opt(2026, 4, 15).unwrap()),
            operator: Some(ActorRef {
                id: Uuid::now_v7(),
                display_name: "Store Owner".to_string(),
            }),
            payments: vec![
                SalePayment {
                    payment_method_id: Uuid::now_v7(),
                    payment_method_name: "Cash".to_string(),
                    wallet_id: Uuid::now_v7(),
                    wallet_name: "Caja".to_string(),
                    amount: dec!(150.00),
                    reference_number: Some("TX-1".to_string()),
                    note: Some("First tender".to_string()),
                },
                SalePayment {
                    payment_method_id: Uuid::now_v7(),
                    payment_method_name: "Card".to_string(),
                    wallet_id: Uuid::now_v7(),
                    wallet_name: "Banco".to_string(),
                    amount: dec!(40.00),
                    reference_number: None,
                    note: None,
                },
            ],
            payment_id: Some(Uuid::now_v7()),
            payment_doc_number: Some(12),
        }
    }

    fn context(locale: AppLocale, time_format: AppTimeFormat) -> PdfContext {
        PdfContext {
            letterhead: PublicLetterhead {
                trade_name: Some("Corner Store".to_string()),
                legal_name: Some("Corner Store LLC".to_string()),
                address: Some("123 Main St".to_string()),
                phone: Some("+1 555 0100".to_string()),
                email: Some("store@example.com".to_string()),
                tax_id: Some("TAX-PUBLIC-1".to_string()),
                document_footer: Some("Thanks for your purchase".to_string()),
                logo: None,
            },
            locale,
            timezone: "UTC".to_string(),
            time_format,
        }
    }

    #[test]
    fn a4_payload_contains_public_letterhead_and_sale_details() {
        let sale = sample_sale();
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let payload = build_sale_payload(
            &sale,
            &context(AppLocale::En, AppTimeFormat::Auto),
            PdfFormat::A4,
            now,
        );

        assert_eq!(payload["doc_number"], "S-42");
        assert_eq!(payload["title"], "Sale");
        assert_eq!(payload["status"], "Completed");
        assert_eq!(
            payload["standard_notice"],
            "Internal document — Not a tax invoice"
        );
        assert_eq!(payload["emitted_at"], "3/5/24, 1:05 PM");
        assert_eq!(payload["letterhead"]["trade_name"], "Corner Store");
        assert_eq!(
            payload["letterhead"]["document_footer"],
            "Thanks for your purchase"
        );
        assert_eq!(payload["letterhead"]["tax_id"], "TAX-PUBLIC-1");

        let meta = payload["meta"].as_array().expect("meta array");
        let meta_value = |label: &str| {
            meta.iter()
                .find(|entry| entry["label"] == label)
                .map(|entry| entry["value"].as_str().unwrap().to_string())
        };
        assert_eq!(meta_value("Customer").as_deref(), Some("Ana Pérez"));
        assert_eq!(meta_value("Tax ID").as_deref(), Some("30-70999888-1"));
        assert_eq!(meta_value("Operator").as_deref(), Some("Store Owner"));
        assert_eq!(meta_value("Date").as_deref(), Some("3/5/24, 1:05 PM"));
        assert_eq!(meta_value("Due date").as_deref(), Some("Apr 15, 2026"));

        assert_eq!(payload["table"]["rows"][0][0], "Flour");
        assert_eq!(payload["table"]["rows"][0][1], "FLO-1");
        assert_eq!(payload["table"]["rows"][0][2], "2.5 kg");
        assert_eq!(payload["table"]["rows"][0][3], "100.00");
        assert_eq!(payload["table"]["rows"][0][4], "250.00");

        let body = payload["body"].as_array().expect("body lines");
        assert_eq!(body[0], "Total: 250.00");
        assert_eq!(
            body[1],
            "Payment: Cash — Wallet: Caja — 150.00 — Reference: TX-1 — Note: First tender"
        );
        assert_eq!(body[2], "Payment: Card — Wallet: Banco — 40.00");
        assert_eq!(body[3], "On account: 60.00");
        assert_eq!(body[4], "Payment document: PAY-12");

        assert_eq!(payload["sale"]["customer"], "Ana Pérez");
        assert_eq!(payload["sale"]["customer_tax_id"], "30-70999888-1");
        assert_eq!(payload["sale"]["payments"][0]["wallet"], "Caja");
    }

    #[test]
    fn ticket_payload_localizes_spanish_and_omits_a4_only_blocks() {
        let sale = sample_sale();
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let payload = build_sale_payload(
            &sale,
            &context(AppLocale::Es, AppTimeFormat::Auto),
            PdfFormat::Ticket80,
            now,
        );

        assert_eq!(payload["doc_number"], "V-42");
        assert_eq!(payload["title"], "Venta");
        assert_eq!(payload["status"], "Completada");
        assert_eq!(
            payload["standard_notice"],
            "Comprobante interno — No válido como factura"
        );
        assert_eq!(payload["emitted_at"], "5/3/24, 13:05");
        assert_eq!(payload["labels"]["customer"], "Cliente");
        assert!(payload.get("table").is_none());
        assert!(payload.get("body").is_none());

        assert_eq!(payload["sale"]["items"][0]["name"], "Flour");
        assert_eq!(payload["sale"]["items"][0]["unit"], "kg");
        assert_eq!(payload["sale"]["items"][0]["quantity_unit"], "2,5 kg");
        assert_eq!(payload["sale"]["items"][0]["unit_price"], "100,00");
        assert_eq!(payload["sale"]["items"][0]["subtotal"], "250,00");
        assert!(payload["sale"]["payments"][0].get("wallet").is_none());

        let summary = payload["sale"]["summary"]
            .as_array()
            .expect("summary lines");
        assert_eq!(summary[0], "Total: 250,00");
        assert_eq!(
            summary[1],
            "Pago: Cash — 150,00 — Referencia: TX-1 — Nota: First tender"
        );
        assert_eq!(summary[3], "En cuenta: 60,00");
        assert_eq!(summary[4], "Comprobante de pago: PAG-12");
    }

    #[tokio::test]
    async fn renders_a4_and_ticket_for_realistic_and_edge_sales() {
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let mut edge = sample_sale();
        edge.customer_name = None;
        edge.customer_tax_id = None;
        edge.due_date = None;
        edge.operator = None;
        edge.payment_id = None;
        edge.payment_doc_number = None;
        edge.payments.clear();
        edge.items[0].product_name = "Very long product description ".repeat(12);
        edge.items[0].product_sku = None;
        let real = sample_sale();

        for (sale, context) in [
            (real, context(AppLocale::En, AppTimeFormat::Auto)),
            (edge, context(AppLocale::Es, AppTimeFormat::H12)),
        ] {
            let a4 = render_sale_pdf(&sale, &context, PdfFormat::A4, now)
                .await
                .expect("a4 sale pdf");
            let ticket = render_sale_pdf(&sale, &context, PdfFormat::Ticket80, now)
                .await
                .expect("ticket80 sale pdf");
            assert!(a4.starts_with(b"%PDF-"));
            assert!(ticket.starts_with(b"%PDF-"));
            assert!(a4.len() > 1_000);
            assert!(ticket.len() > 1_000);
            assert_ne!(a4, ticket);
        }
    }

    #[test]
    fn edge_payload_uses_walk_in_customer_fallback() {
        let mut sale = sample_sale();
        sale.customer_name = None;
        sale.customer_tax_id = None;
        sale.due_date = None;
        let payload = build_sale_payload(
            &sale,
            &context(AppLocale::En, AppTimeFormat::Auto),
            PdfFormat::A4,
            Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap(),
        );
        assert_eq!(payload["sale"]["customer"], "Walk-in customer");
        assert!(payload["sale"]["customer_tax_id"].is_null());
        assert!(payload["sale"]["due_date"].is_null());
        let meta = payload["meta"].as_array().expect("meta array");
        assert!(
            !meta
                .iter()
                .any(|entry| entry["label"] == "Tax ID" || entry["label"] == "Due date"),
            "absent optional fields must not render empty rows"
        );
    }
}
