//! Debit-note A4 and 80mm PDF payload builder and renderer for unpaid-sale
//! price updates.

use chrono::{DateTime, Utc};
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::{Value, json};

use crate::debit_notes::model::{DebitNoteDetail, DebitNoteTriggerSource};
use crate::pdf::commercial::{
    build_a4_commercial_payload, clean_field, clean_owned, meta_row, quantity_with_unit,
};
use crate::pdf::format::{
    DocNumberKind, format_datetime, format_doc_number, format_money, format_quantity,
};
use crate::pdf::http::{PdfContext, PdfFormat};
use crate::pdf::i18n::{PdfLabels, PdfWatermark};
use crate::pdf::world::{PdfError, render_pdf};
use crate::settings::model::AppLocale;

fn trigger_source_label(source: DebitNoteTriggerSource, labels: PdfLabels) -> &'static str {
    match source {
        DebitNoteTriggerSource::Receipt => labels.trigger_source_receipt(),
        DebitNoteTriggerSource::ManualCustomer => labels.trigger_source_manual_customer(),
        DebitNoteTriggerSource::ManualBatch => labels.trigger_source_manual_batch(),
    }
}

/// Render the unpaid share ratio (for example `0.5`) as a locale-aware
/// percentage (`50%` / `50%`, `33.33%` / `33,33%`).
pub(crate) fn format_unpaid_share_percent(ratio: Decimal, locale: AppLocale) -> String {
    let percent = (ratio * Decimal::from(100))
        .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
    format!("{}%", format_quantity(percent, locale))
}

/// Build the pre-formatted, localized JSON payload rendered by the debit-note
/// templates.
pub fn build_debit_note_payload(
    detail: &DebitNoteDetail,
    context: &PdfContext,
    format: PdfFormat,
    now: DateTime<Utc>,
) -> Value {
    let labels = context.labels();
    let locale = labels.locale();
    let note = &detail.note;
    let is_reversed = note.is_reversed;

    let sale_reference = note
        .sale_doc_number
        .map(|number| format_doc_number(DocNumberKind::Sale, number, locale))
        .unwrap_or_else(|| format!("sale-{}", note.sale_id));
    let customer = clean_owned(Some(&note.customer_name))
        .unwrap_or_else(|| labels.walk_in_customer().to_string());

    let mut meta = vec![
        meta_row(labels.origin_sale(), sale_reference),
        meta_row(labels.customer(), customer),
    ];
    if let Some(tax_id) = clean_field(&note.customer_tax_id) {
        meta.push(meta_row(labels.tax_id(), tax_id));
    }
    if let Some(operator) = note
        .operator
        .as_ref()
        .map(|actor| actor.display_name.clone())
        .and_then(|name| clean_owned(Some(&name)))
    {
        meta.push(meta_row(labels.operator(), operator));
    }
    meta.push(meta_row(
        labels.date(),
        format_datetime(
            note.created_at,
            locale,
            &context.timezone,
            context.time_format,
        ),
    ));
    meta.push(meta_row(
        labels.trigger_source(),
        trigger_source_label(note.trigger_source, labels),
    ));
    meta.push(meta_row(
        labels.unpaid_share(),
        format_unpaid_share_percent(note.unpaid_ratio, locale),
    ));
    if let Some(note_text) = clean_field(&note.note) {
        meta.push(meta_row(labels.note(), note_text));
    }
    if is_reversed {
        if let Some(reversed_at) = note.reversed_at {
            meta.push(meta_row(
                labels.reversed_at(),
                format_datetime(reversed_at, locale, &context.timezone, context.time_format),
            ));
        }
        if let Some(reason) = clean_field(&note.reversal_reason) {
            meta.push(meta_row(labels.reversal_reason(), reason));
        }
    }

    let columns = vec![
        json!({"label": labels.item(), "align": "left"}),
        json!({"label": labels.sku(), "align": "left"}),
        json!({"label": labels.qty(), "align": "right"}),
        json!({"label": labels.previous_price(), "align": "right"}),
        json!({"label": labels.new_price(), "align": "right"}),
        json!({"label": labels.delta(), "align": "right"}),
    ];
    let rows: Vec<Value> = detail
        .items
        .iter()
        .map(|item| {
            json!([
                item.product_name,
                clean_field(&item.sku).unwrap_or_default(),
                quantity_with_unit(item.net_quantity, &item.unit_code, labels),
                format_money(item.previous_unit_price, locale),
                format_money(item.new_unit_price, locale),
                format_money(item.delta_amount, locale),
            ])
        })
        .collect();

    let summary = vec![format!(
        "{}: {}",
        labels.total(),
        format_money(note.total, locale)
    )];
    let ticket_items: Vec<Value> = detail
        .items
        .iter()
        .map(|item| {
            json!({
                "name": item.product_name,
                "sku": clean_field(&item.sku),
                "quantity_unit": quantity_with_unit(item.net_quantity, &item.unit_code, labels),
                "previous_unit_price": format_money(item.previous_unit_price, locale),
                "new_unit_price": format_money(item.new_unit_price, locale),
                "delta_amount": format_money(item.delta_amount, locale),
            })
        })
        .collect();

    let doc_number = format_doc_number(DocNumberKind::DebitNote, note.doc_number, locale);
    let status = if is_reversed {
        labels.status_reversed()
    } else {
        labels.status_issued()
    };
    let watermark = is_reversed.then_some(PdfWatermark::Reversed);

    let mut payload = build_a4_commercial_payload(
        labels.debit_note_title(),
        Some(doc_number),
        status,
        watermark,
        context,
        now,
        meta,
        columns,
        rows,
        summary.clone(),
    );

    if format == PdfFormat::Ticket80
        && let Some(object) = payload.as_object_mut()
    {
        object.remove("table");
        object.remove("body");
        object.insert(
            "debit_note".to_string(),
            json!({
                "items": ticket_items,
                "summary": summary,
            }),
        );
    }

    payload
}

/// Render a debit note PDF for the requested paper format.
pub async fn render_debit_note_pdf(
    detail: &DebitNoteDetail,
    context: &PdfContext,
    format: PdfFormat,
    now: DateTime<Utc>,
) -> Result<Vec<u8>, PdfError> {
    let payload = build_debit_note_payload(detail, context, format, now);
    let payload_json =
        serde_json::to_string(&payload).map_err(|err| PdfError::InvalidPayload(err.to_string()))?;
    let template = match format {
        PdfFormat::A4 => "/templates/debit_note_a4.typ",
        PdfFormat::Ticket80 => "/templates/debit_note_ticket80.typ",
    };
    render_pdf(template, &payload_json, context.letterhead.logo.clone()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::ActorRef;
    use crate::business_profile::model::PublicLetterhead;
    use crate::debit_notes::model::{DebitNote, DebitNoteItem};
    use crate::settings::model::AppTimeFormat;
    use chrono::TimeZone;
    use rust_decimal_macros::dec;
    use uuid::Uuid;

    fn sample_detail(reversed: bool) -> DebitNoteDetail {
        let created = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        DebitNoteDetail {
            note: DebitNote {
                id: Uuid::now_v7(),
                doc_number: 3,
                sale_id: Uuid::now_v7(),
                sale_doc_number: Some(42),
                customer_id: Uuid::now_v7(),
                customer_name: "Ana Pérez".to_string(),
                customer_tax_id: Some("30-70999888-1".to_string()),
                total: dec!(40.00),
                unpaid_ratio: dec!(0.500000),
                baseline_basket_total: dec!(200.00),
                new_basket_total: dec!(240.00),
                trigger_source: DebitNoteTriggerSource::ManualCustomer,
                note: Some("Price update".to_string()),
                created_by: Uuid::now_v7(),
                created_at: created,
                is_reversed: reversed,
                reversal_entry_id: reversed.then(Uuid::now_v7),
                reversed_at: reversed.then_some(created),
                reversal_reason: reversed.then(|| "Mistake".to_string()),
                operator: Some(ActorRef {
                    id: Uuid::now_v7(),
                    display_name: "Store Owner".to_string(),
                }),
            },
            items: vec![DebitNoteItem {
                id: Uuid::now_v7(),
                sale_item_id: Uuid::now_v7(),
                product_id: Uuid::now_v7(),
                product_name: "Bags".to_string(),
                sku: Some("BAG-1".to_string()),
                unit_code: "unit".to_string(),
                net_quantity: dec!(2),
                previous_unit_price: dec!(100.00),
                new_unit_price: dec!(120.00),
                delta_amount: dec!(40.00),
            }],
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

    fn meta_value(payload: &Value, label: &str) -> Option<String> {
        payload["meta"]
            .as_array()
            .expect("meta array")
            .iter()
            .find(|entry| entry["label"] == label)
            .and_then(|entry| entry["value"].as_str().map(ToOwned::to_owned))
    }

    #[test]
    fn unpaid_share_percent_uses_locale_decimals_and_trims_trailing_zeros() {
        assert_eq!(format_unpaid_share_percent(dec!(1), AppLocale::En), "100%");
        assert_eq!(format_unpaid_share_percent(dec!(0.5), AppLocale::Es), "50%");
        assert_eq!(
            format_unpaid_share_percent(dec!(0.333333), AppLocale::En),
            "33.33%"
        );
        assert_eq!(
            format_unpaid_share_percent(dec!(0.333333), AppLocale::Es),
            "33,33%"
        );
    }

    #[test]
    fn active_payload_contains_sale_items_prices_and_unpaid_share() {
        let detail = sample_detail(false);
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let payload =
            build_debit_note_payload(&detail, &context(AppLocale::En), PdfFormat::A4, now);

        assert_eq!(payload["title"], "Debit note");
        assert_eq!(payload["doc_number"], "DN-3");
        assert_eq!(payload["status"], "Issued");
        assert!(payload.get("watermark").is_none());
        assert_eq!(meta_value(&payload, "Origin sale").as_deref(), Some("S-42"));
        assert_eq!(
            meta_value(&payload, "Customer").as_deref(),
            Some("Ana Pérez")
        );
        assert_eq!(
            meta_value(&payload, "Trigger source").as_deref(),
            Some("Manual (customer)")
        );
        assert_eq!(meta_value(&payload, "Unpaid share").as_deref(), Some("50%"));
        assert_eq!(payload["table"]["rows"][0][0], "Bags");
        assert_eq!(payload["table"]["rows"][0][1], "BAG-1");
        assert_eq!(payload["table"]["rows"][0][2], "2 unit");
        assert_eq!(payload["table"]["rows"][0][3], "100.00");
        assert_eq!(payload["table"]["rows"][0][4], "120.00");
        assert_eq!(payload["table"]["rows"][0][5], "40.00");
        assert_eq!(payload["body"][0], "Total: 40.00");
    }

    #[test]
    fn reversed_payload_carries_localized_watermark_and_reversal_info() {
        let detail = sample_detail(true);
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let payload =
            build_debit_note_payload(&detail, &context(AppLocale::Es), PdfFormat::A4, now);

        assert_eq!(payload["title"], "Nota de débito");
        assert_eq!(payload["doc_number"], "ND-3");
        assert_eq!(payload["status"], "Revertida");
        assert_eq!(payload["watermark"], "REVERTIDO");
        assert_eq!(
            meta_value(&payload, "Origen").as_deref(),
            Some("Manual (cliente)")
        );
        assert_eq!(meta_value(&payload, "Parte impaga").as_deref(), Some("50%"));
        assert_eq!(
            meta_value(&payload, "Motivo de reversión").as_deref(),
            Some("Mistake")
        );
    }

    #[tokio::test]
    async fn renders_debit_note_pdfs_for_a4_and_ticket80() {
        let detail = sample_detail(false);
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let a4 = render_debit_note_pdf(&detail, &context(AppLocale::En), PdfFormat::A4, now)
            .await
            .expect("a4 debit note pdf");
        let ticket =
            render_debit_note_pdf(&detail, &context(AppLocale::Es), PdfFormat::Ticket80, now)
                .await
                .expect("ticket80 debit note pdf");
        assert!(a4.starts_with(b"%PDF-"));
        assert!(ticket.starts_with(b"%PDF-"));
        assert_ne!(a4, ticket);
    }
}
