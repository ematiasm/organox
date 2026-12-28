//! Credit-note A4 PDF payload builder and renderer.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::credit_notes::model::CreditNoteDetail;
use crate::pdf::commercial::{
    build_a4_commercial_payload, clean_field, meta_row, quantity_with_unit, render_commercial_a4,
};
use crate::pdf::format::{DocNumberKind, format_datetime, format_doc_number, format_money};
use crate::pdf::http::PdfContext;
use crate::pdf::i18n::PdfWatermark;
use crate::pdf::world::PdfError;
use crate::sales::model::Sale;

/// Build the pre-formatted, localized JSON payload rendered by the commercial
/// A4 template for a credit note and its parent sale reference.
pub fn build_credit_note_payload(
    detail: &CreditNoteDetail,
    parent_sale: &Sale,
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Value {
    let labels = context.labels();
    let locale = labels.locale();
    let note = &detail.note;
    let is_reversed = note.is_reversed;

    let sale_reference = parent_sale
        .doc_number
        .map(|number| format_doc_number(DocNumberKind::Sale, number, locale))
        .unwrap_or_else(|| format!("sale-{}", parent_sale.id));
    let customer = clean_field(&parent_sale.customer_name)
        .unwrap_or_else(|| labels.walk_in_customer().to_string());

    let mut meta = vec![
        meta_row(labels.sale(), sale_reference),
        meta_row(labels.customer(), customer),
    ];
    if let Some(tax_id) = clean_field(&parent_sale.customer_tax_id) {
        meta.push(meta_row(labels.tax_id(), tax_id));
    }
    if let Some(operator) = note
        .operator
        .as_ref()
        .map(|actor| actor.display_name.clone())
        .and_then(|name| clean_field(&Some(name)))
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
        json!({"label": labels.unit_price(), "align": "right"}),
        json!({"label": labels.subtotal(), "align": "right"}),
    ];
    let rows: Vec<Value> = detail
        .items
        .iter()
        .map(|item| {
            json!([
                item.product_name,
                clean_field(&item.product_sku).unwrap_or_default(),
                quantity_with_unit(item.quantity, &item.unit_code, labels),
                format_money(item.unit_price, locale),
                format_money(item.subtotal(), locale),
            ])
        })
        .collect();

    let mut body = vec![
        format!("{}: {}", labels.total(), format_money(note.total, locale)),
        format!(
            "{}: {}",
            labels.debt_cancelled(),
            format_money(detail.debt_cancelled, locale)
        ),
        format!(
            "{}: {}",
            labels.credit_granted(),
            format_money(detail.credit_granted, locale)
        ),
    ];
    for refund in &detail.refunds {
        body.push(format!(
            "{}: {} — {}: {} — {}",
            labels.refund(),
            refund.payment_method_name,
            labels.wallet(),
            refund.wallet_name,
            format_money(refund.amount, locale)
        ));
    }
    if let Some(number) = note.payment_doc_number {
        body.push(format!(
            "{}: {}",
            labels.payment_document(),
            format_doc_number(DocNumberKind::Payment, number, locale)
        ));
    }
    if let Some(reason) = clean_field(&note.reason) {
        body.push(format!("{}: {}", labels.reason(), reason));
    }

    let doc_number = format_doc_number(DocNumberKind::CreditNote, note.doc_number, locale);
    let status = if is_reversed {
        labels.status_reversed()
    } else {
        labels.status_issued()
    };
    let watermark = is_reversed.then_some(PdfWatermark::Reversed);

    build_a4_commercial_payload(
        labels.credit_note_title(),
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

/// Render a credit note PDF using the shared commercial A4 template.
pub async fn render_credit_note_pdf(
    detail: &CreditNoteDetail,
    parent_sale: &Sale,
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Result<Vec<u8>, PdfError> {
    let payload = build_credit_note_payload(detail, parent_sale, context, now);
    render_commercial_a4(context, &payload).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::ActorRef;
    use crate::business_profile::model::PublicLetterhead;
    use crate::credit_notes::model::{
        CreditNote, CreditNoteItem, CreditNoteRefund, CreditNoteSurplusMode,
    };
    use crate::sales::model::SaleStatus;
    use crate::settings::model::{AppLocale, AppTimeFormat};
    use chrono::TimeZone;
    use rust_decimal_macros::dec;
    use uuid::Uuid;

    fn sample_parent_sale() -> Sale {
        let created = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        Sale {
            id: Uuid::now_v7(),
            status: SaleStatus::Completed,
            doc_number: Some(42),
            items: vec![],
            frozen_total: Some(dec!(200.00)),
            created_by: Uuid::now_v7(),
            created_at: created,
            completed_at: Some(created),
            customer_id: Some(Uuid::now_v7()),
            customer_name: Some("Ana Pérez".to_string()),
            customer_tax_id: Some("30-70999888-1".to_string()),
            due_date: None,
            operator: None,
            payments: vec![],
            payment_id: None,
            payment_doc_number: None,
        }
    }

    fn sample_detail(reversed: bool) -> CreditNoteDetail {
        let created = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        CreditNoteDetail {
            note: CreditNote {
                id: Uuid::now_v7(),
                doc_number: 7,
                sale_id: Uuid::now_v7(),
                surplus_mode: CreditNoteSurplusMode::WalletRefund,
                reason: Some("Damaged".to_string()),
                total: dec!(200.00),
                payment_id: Some(Uuid::now_v7()),
                payment_doc_number: Some(12),
                is_reversed: reversed,
                reversal_entry_id: reversed.then(Uuid::now_v7),
                reversed_at: reversed.then_some(created),
                reversal_reason: reversed.then(|| "Mistake".to_string()),
                created_by: Uuid::now_v7(),
                created_at: created,
                operator: Some(ActorRef {
                    id: Uuid::now_v7(),
                    display_name: "Store Owner".to_string(),
                }),
            },
            debt_cancelled: dec!(50.00),
            credit_granted: dec!(0.00),
            items: vec![CreditNoteItem {
                id: Uuid::now_v7(),
                product_id: Uuid::now_v7(),
                product_name: "Flour".to_string(),
                product_sku: Some("FLO-1".to_string()),
                unit_code: "kg".to_string(),
                quantity: dec!(2),
                unit_price: dec!(100.00),
            }],
            refunds: vec![CreditNoteRefund {
                wallet_id: Uuid::now_v7(),
                wallet_name: "Till".to_string(),
                payment_method_id: Uuid::now_v7(),
                payment_method_name: "Cash".to_string(),
                amount: dec!(150.00),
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
                document_footer: None,
                logo: None,
            },
            locale,
            timezone: "UTC".to_string(),
            time_format: AppTimeFormat::Auto,
        }
    }

    #[test]
    fn active_payload_contains_parent_sale_items_and_refunds() {
        let detail = sample_detail(false);
        let sale = sample_parent_sale();
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let payload = build_credit_note_payload(&detail, &sale, &context(AppLocale::En), now);

        assert_eq!(payload["title"], "Credit note");
        assert_eq!(payload["doc_number"], "CN-7");
        assert_eq!(payload["status"], "Issued");
        assert!(payload.get("watermark").is_none());
        let meta = payload["meta"].as_array().unwrap();
        assert!(
            meta.iter()
                .any(|row| row["label"] == "Sale" && row["value"] == "S-42")
        );
        assert!(
            meta.iter()
                .any(|row| row["label"] == "Customer" && row["value"] == "Ana Pérez")
        );
        assert_eq!(payload["table"]["rows"][0][0], "Flour");
        assert_eq!(payload["table"]["rows"][0][2], "2 kg");
        assert_eq!(payload["table"]["rows"][0][4], "200.00");
        let body = payload["body"].as_array().unwrap();
        assert_eq!(body[0], "Total: 200.00");
        assert_eq!(body[1], "Debt cancelled: 50.00");
        assert_eq!(body[2], "Credit granted: 0.00");
        assert_eq!(body[3], "Refund: Cash — Wallet: Till — 150.00");
        assert_eq!(body[4], "Payment document: PAY-12");
        assert_eq!(body[5], "Reason: Damaged");
    }

    #[test]
    fn reversed_payload_carries_localized_watermark_and_reversal_info() {
        let detail = sample_detail(true);
        let sale = sample_parent_sale();
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let payload = build_credit_note_payload(&detail, &sale, &context(AppLocale::Es), now);

        assert_eq!(payload["title"], "Nota de crédito");
        assert_eq!(payload["doc_number"], "NC-7");
        assert_eq!(payload["status"], "Revertida");
        assert_eq!(payload["watermark"], "REVERTIDO");
        let meta = payload["meta"].as_array().unwrap();
        assert!(
            meta.iter()
                .any(|row| row["label"] == "Motivo de reversión" && row["value"] == "Mistake")
        );
    }

    #[tokio::test]
    async fn renders_commercial_a4_pdf() {
        let detail = sample_detail(false);
        let sale = sample_parent_sale();
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let bytes = render_credit_note_pdf(&detail, &sale, &context(AppLocale::En), now)
            .await
            .expect("rendered credit note pdf");
        assert!(bytes.starts_with(b"%PDF-"));
    }
}
