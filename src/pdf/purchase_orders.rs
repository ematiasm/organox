//! Purchase-order A4 PDF payload builder and renderer.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::pdf::commercial::{
    build_a4_commercial_payload, clean_field, meta_row, quantity_with_unit, render_commercial_a4,
};
use crate::pdf::format::{DocNumberKind, format_datetime, format_doc_number, format_money};
use crate::pdf::http::PdfContext;
use crate::pdf::i18n::PdfWatermark;
use crate::pdf::world::PdfError;
use crate::purchase_orders::model::{PurchaseOrder, PurchaseOrderStatus};

fn status_label(status: PurchaseOrderStatus, labels: crate::pdf::PdfLabels) -> &'static str {
    match status {
        PurchaseOrderStatus::Draft => labels.status_draft(),
        PurchaseOrderStatus::Confirmed => labels.status_confirmed(),
        PurchaseOrderStatus::Converted => labels.status_converted(),
        PurchaseOrderStatus::Cancelled => labels.status_cancelled(),
    }
}

/// Build the pre-formatted, localized JSON payload rendered by the commercial
/// A4 template for a purchase order.
pub fn build_purchase_order_payload(
    order: &PurchaseOrder,
    operator: Option<&str>,
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Value {
    let labels = context.labels();
    let locale = labels.locale();
    let doc_number = order
        .doc_number
        .map(|number| format_doc_number(DocNumberKind::PurchaseOrder, number, locale));
    let watermark = match order.status {
        PurchaseOrderStatus::Cancelled => Some(PdfWatermark::Cancelled),
        _ => None,
    };

    let mut meta = Vec::new();
    if let Some(supplier) = clean_field(&order.supplier_name) {
        meta.push(meta_row(labels.supplier(), supplier));
    }
    if let Some(tax_id) = clean_field(&order.supplier_tax_id) {
        meta.push(meta_row(labels.tax_id(), tax_id));
    }
    if let Some(name) = operator
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
    {
        meta.push(meta_row(labels.operator(), name));
    }
    meta.push(meta_row(
        labels.date(),
        format_datetime(
            order.created_at,
            locale,
            &context.timezone,
            context.time_format,
        ),
    ));
    if let Some(confirmed_at) = order.confirmed_at {
        meta.push(meta_row(
            labels.confirmed_at(),
            format_datetime(confirmed_at, locale, &context.timezone, context.time_format),
        ));
    }
    if let Some(cancelled_at) = order.cancelled_at {
        meta.push(meta_row(
            labels.cancelled_at(),
            format_datetime(cancelled_at, locale, &context.timezone, context.time_format),
        ));
    }
    if let Some(converted_at) = order.converted_at {
        meta.push(meta_row(
            labels.converted_at(),
            format_datetime(converted_at, locale, &context.timezone, context.time_format),
        ));
    }

    let columns = vec![
        json!({"label": labels.item(), "align": "left"}),
        json!({"label": labels.sku(), "align": "left"}),
        json!({"label": labels.ordered_qty(), "align": "right"}),
        json!({"label": labels.unit_cost(), "align": "right"}),
        json!({"label": labels.subtotal(), "align": "right"}),
    ];
    let rows: Vec<Value> = order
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
        format_money(order.total, locale)
    )];
    if let Some(note) = clean_field(&order.note) {
        body.push(format!("{}: {}", labels.note(), note));
    }

    build_a4_commercial_payload(
        labels.purchase_order_title(),
        doc_number,
        status_label(order.status, labels),
        watermark,
        context,
        now,
        meta,
        columns,
        rows,
        body,
    )
}

/// Render a purchase order PDF using the shared commercial A4 template.
pub async fn render_purchase_order_pdf(
    order: &PurchaseOrder,
    operator: Option<&str>,
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Result<Vec<u8>, PdfError> {
    let payload = build_purchase_order_payload(order, operator, context, now);
    render_commercial_a4(context, &payload).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::business_profile::model::PublicLetterhead;
    use crate::purchase_orders::model::PurchaseOrderItem;
    use crate::settings::model::{AppLocale, AppTimeFormat};
    use chrono::TimeZone;
    use rust_decimal_macros::dec;
    use uuid::Uuid;

    fn sample_order(status: PurchaseOrderStatus) -> PurchaseOrder {
        let created = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        PurchaseOrder {
            id: Uuid::now_v7(),
            status,
            doc_number: Some(42),
            supplier_id: Uuid::now_v7(),
            supplier_name: Some("Mill".to_string()),
            supplier_tax_id: Some("30-70999888-1".to_string()),
            total: dec!(220.50),
            note: Some("Deliver Friday".to_string()),
            items: vec![PurchaseOrderItem {
                id: Uuid::now_v7(),
                product_id: Uuid::now_v7(),
                product_name: "Flour".to_string(),
                product_sku: Some("FLO-1".to_string()),
                unit_code: "kg".to_string(),
                quantity: dec!(2),
                unit_cost: dec!(110.25),
            }],
            created_by: Uuid::now_v7(),
            confirmed_by: Some(Uuid::now_v7()),
            cancelled_by: None,
            created_at: created,
            updated_at: created,
            confirmed_at: Some(created),
            cancelled_at: None,
            converted_at: None,
            purchase_id: None,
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
                document_footer: None,
                logo: None,
            },
            locale,
            timezone: "UTC".to_string(),
            time_format: AppTimeFormat::Auto,
        }
    }

    #[test]
    fn confirmed_payload_contains_order_details_without_watermark() {
        let order = sample_order(PurchaseOrderStatus::Confirmed);
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let payload =
            build_purchase_order_payload(&order, Some("Store Owner"), &context(AppLocale::En), now);

        assert_eq!(payload["title"], "Purchase order");
        assert_eq!(payload["doc_number"], "#42");
        assert_eq!(payload["status"], "Confirmed");
        assert!(payload.get("watermark").is_none());
        assert_eq!(payload["meta"][0]["value"], "Mill");
        assert!(
            payload["meta"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["label"] == "Operator" && row["value"] == "Store Owner")
        );
        assert_eq!(payload["table"]["columns"][2]["label"], "Ordered qty");
        assert_eq!(payload["table"]["rows"][0][2], "2 kg");
        assert_eq!(payload["table"]["rows"][0][3], "110.25");
        assert_eq!(payload["table"]["rows"][0][4], "220.50");
        assert_eq!(payload["body"][0], "Total: 220.50");
        assert_eq!(payload["body"][1], "Note: Deliver Friday");
    }

    #[test]
    fn cancelled_payload_carries_localized_watermark_and_spanish_number() {
        let order = sample_order(PurchaseOrderStatus::Cancelled);
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let payload = build_purchase_order_payload(&order, None, &context(AppLocale::Es), now);
        assert_eq!(payload["title"], "Pedido de compra");
        assert_eq!(payload["doc_number"], "N.º 42");
        assert_eq!(payload["status"], "Cancelado");
        assert_eq!(payload["watermark"], "CANCELADO");
        assert_eq!(payload["table"]["columns"][2]["label"], "Cant. pedida");
    }

    #[tokio::test]
    async fn renders_commercial_a4_pdf() {
        let order = sample_order(PurchaseOrderStatus::Confirmed);
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let bytes =
            render_purchase_order_pdf(&order, Some("Store Owner"), &context(AppLocale::En), now)
                .await
                .expect("rendered purchase order pdf");
        assert!(bytes.starts_with(b"%PDF-"));
    }
}
