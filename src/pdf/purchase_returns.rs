//! Purchase-return A4 PDF payload builder and renderer.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::pdf::commercial::{
    build_a4_commercial_payload, clean_field, meta_row, quantity_with_unit, render_commercial_a4,
};
use crate::pdf::format::{DocNumberKind, format_datetime, format_doc_number, format_money};
use crate::pdf::http::PdfContext;
use crate::pdf::i18n::PdfWatermark;
use crate::pdf::world::PdfError;
use crate::purchase_returns::model::PurchaseReturnDetail;
use crate::purchases::model::Purchase;

/// Build the pre-formatted, localized JSON payload rendered by the commercial
/// A4 template for a purchase return and its parent purchase reference.
pub fn build_purchase_return_payload(
    detail: &PurchaseReturnDetail,
    parent_purchase: &Purchase,
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Value {
    let labels = context.labels();
    let locale = labels.locale();
    let ret = &detail.ret;
    let is_reversed = ret.is_reversed;

    let purchase_reference = parent_purchase
        .doc_number
        .map(|number| format_doc_number(DocNumberKind::Purchase, number, locale))
        .unwrap_or_else(|| format!("purchase-{}", parent_purchase.id));

    let mut meta = vec![meta_row(labels.purchase(), purchase_reference)];
    if let Some(supplier) = clean_field(&parent_purchase.supplier_name) {
        meta.push(meta_row(labels.supplier(), supplier));
    }
    if let Some(tax_id) = clean_field(&parent_purchase.supplier_tax_id) {
        meta.push(meta_row(labels.tax_id(), tax_id));
    }
    if let Some(operator) = ret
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
            ret.created_at,
            locale,
            &context.timezone,
            context.time_format,
        ),
    ));
    if is_reversed {
        if let Some(reversed_at) = ret.reversed_at {
            meta.push(meta_row(
                labels.reversed_at(),
                format_datetime(reversed_at, locale, &context.timezone, context.time_format),
            ));
        }
        if let Some(reason) = clean_field(&ret.reversal_reason) {
            meta.push(meta_row(labels.reversal_reason(), reason));
        }
    }

    let columns = vec![
        json!({"label": labels.item(), "align": "left"}),
        json!({"label": labels.sku(), "align": "left"}),
        json!({"label": labels.qty(), "align": "right"}),
        json!({"label": labels.unit_cost(), "align": "right"}),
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
                format_money(item.unit_cost, locale),
                format_money(item.subtotal(), locale),
            ])
        })
        .collect();

    let mut body = vec![
        format!("{}: {}", labels.total(), format_money(ret.total, locale)),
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
    if let Some(number) = ret.payment_doc_number {
        body.push(format!(
            "{}: {}",
            labels.payment_document(),
            format_doc_number(DocNumberKind::Payment, number, locale)
        ));
    }
    if let Some(reason) = clean_field(&ret.reason) {
        body.push(format!("{}: {}", labels.reason(), reason));
    }

    let doc_number = format_doc_number(DocNumberKind::PurchaseReturn, ret.doc_number, locale);
    let status = if is_reversed {
        labels.status_reversed()
    } else {
        labels.status_issued()
    };
    let watermark = is_reversed.then_some(PdfWatermark::Reversed);

    build_a4_commercial_payload(
        labels.purchase_return_title(),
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

/// Render a purchase return PDF using the shared commercial A4 template.
pub async fn render_purchase_return_pdf(
    detail: &PurchaseReturnDetail,
    parent_purchase: &Purchase,
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Result<Vec<u8>, PdfError> {
    let payload = build_purchase_return_payload(detail, parent_purchase, context, now);
    render_commercial_a4(context, &payload).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::ActorRef;
    use crate::business_profile::model::PublicLetterhead;
    use crate::purchase_returns::model::{
        PurchaseReturn, PurchaseReturnItem, PurchaseReturnRefund, SurplusMode,
    };
    use crate::purchases::model::PurchaseStatus;
    use crate::settings::model::{AppLocale, AppTimeFormat};
    use chrono::{NaiveDate, TimeZone};
    use rust_decimal_macros::dec;
    use uuid::Uuid;

    fn sample_parent_purchase() -> Purchase {
        let created = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        Purchase {
            id: Uuid::now_v7(),
            status: PurchaseStatus::Completed,
            doc_number: Some(108),
            items: vec![],
            frozen_total: Some(dec!(502.00)),
            supplier_id: Some(Uuid::now_v7()),
            supplier_name: Some("Mill".to_string()),
            supplier_tax_id: Some("30-70999888-1".to_string()),
            purchase_date: NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            due_date: None,
            note: None,
            external_reference: None,
            created_by: Uuid::now_v7(),
            created_at: created,
            completed_at: Some(created),
            operator: None,
            payments: vec![],
            payment_id: None,
            payment_doc_number: None,
        }
    }

    fn sample_detail(reversed: bool) -> PurchaseReturnDetail {
        let created = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        PurchaseReturnDetail {
            ret: PurchaseReturn {
                id: Uuid::now_v7(),
                doc_number: 3,
                purchase_id: Uuid::now_v7(),
                total: dec!(502.00),
                surplus_mode: SurplusMode::WalletRefund,
                reason: Some("Wrong quality".to_string()),
                payment_id: Some(Uuid::now_v7()),
                payment_doc_number: Some(12),
                is_reversed: reversed,
                reversal_entry_id: reversed.then(Uuid::now_v7),
                reversed_at: reversed.then_some(created),
                reversal_reason: reversed.then(|| "Supplier refused".to_string()),
                created_by: Uuid::now_v7(),
                created_at: created,
                operator: Some(ActorRef {
                    id: Uuid::now_v7(),
                    display_name: "Store Owner".to_string(),
                }),
            },
            debt_cancelled: dec!(202.00),
            credit_granted: dec!(0.00),
            items: vec![PurchaseReturnItem {
                id: Uuid::now_v7(),
                product_id: Uuid::now_v7(),
                product_name: "Flour".to_string(),
                product_sku: Some("FLO-1".to_string()),
                unit_code: "kg".to_string(),
                quantity: dec!(4),
                unit_cost: dec!(125.50),
            }],
            refunds: vec![PurchaseReturnRefund {
                wallet_id: Uuid::now_v7(),
                wallet_name: "Bank".to_string(),
                payment_method_id: Uuid::now_v7(),
                payment_method_name: "Transfer".to_string(),
                amount: dec!(300.00),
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
    fn active_payload_contains_parent_purchase_items_and_refunds() {
        let detail = sample_detail(false);
        let purchase = sample_parent_purchase();
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let payload =
            build_purchase_return_payload(&detail, &purchase, &context(AppLocale::En), now);

        assert_eq!(payload["title"], "Purchase return");
        assert_eq!(payload["doc_number"], "PR-3");
        assert_eq!(payload["status"], "Issued");
        assert!(payload.get("watermark").is_none());
        let meta = payload["meta"].as_array().unwrap();
        assert!(
            meta.iter()
                .any(|row| row["label"] == "Purchase" && row["value"] == "P-108")
        );
        assert!(
            meta.iter()
                .any(|row| row["label"] == "Supplier" && row["value"] == "Mill")
        );
        assert_eq!(payload["table"]["rows"][0][0], "Flour");
        assert_eq!(payload["table"]["rows"][0][2], "4 kg");
        assert_eq!(payload["table"]["rows"][0][3], "125.50");
        assert_eq!(payload["table"]["rows"][0][4], "502.00");
        let body = payload["body"].as_array().unwrap();
        assert_eq!(body[0], "Total: 502.00");
        assert_eq!(body[1], "Debt cancelled: 202.00");
        assert_eq!(body[2], "Credit granted: 0.00");
        assert_eq!(body[3], "Refund: Transfer — Wallet: Bank — 300.00");
        assert_eq!(body[4], "Payment document: PAY-12");
        assert_eq!(body[5], "Reason: Wrong quality");
    }

    #[test]
    fn reversed_payload_carries_localized_watermark_and_reversal_info() {
        let detail = sample_detail(true);
        let purchase = sample_parent_purchase();
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let payload =
            build_purchase_return_payload(&detail, &purchase, &context(AppLocale::Es), now);

        assert_eq!(payload["title"], "Devolución de compra");
        assert_eq!(payload["doc_number"], "DP-3");
        assert_eq!(payload["status"], "Revertida");
        assert_eq!(payload["watermark"], "REVERTIDO");
        let meta = payload["meta"].as_array().unwrap();
        assert!(
            meta.iter()
                .any(|row| row["label"] == "Motivo de reversión"
                    && row["value"] == "Supplier refused")
        );
    }

    #[tokio::test]
    async fn renders_commercial_a4_pdf() {
        let detail = sample_detail(false);
        let purchase = sample_parent_purchase();
        let now = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();
        let bytes = render_purchase_return_pdf(&detail, &purchase, &context(AppLocale::En), now)
            .await
            .expect("rendered purchase return pdf");
        assert!(bytes.starts_with(b"%PDF-"));
    }
}
