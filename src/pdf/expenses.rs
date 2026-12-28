//! Expense A4 PDF payload builder and renderer.

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::expenses::model::{Expense, ExpenseDocumentType, ExpenseStatus};
use crate::pdf::commercial::{
    build_a4_commercial_payload, clean_field, meta_row, payment_kind_label, render_commercial_a4,
    tender_line,
};
use crate::pdf::format::{
    DocNumberKind, format_date, format_datetime, format_doc_number, format_money,
};
use crate::pdf::http::PdfContext;
use crate::pdf::i18n::{PdfLabels, PdfWatermark};
use crate::pdf::world::PdfError;

fn status_label(status: ExpenseStatus, labels: PdfLabels) -> &'static str {
    match status {
        ExpenseStatus::Pending => labels.expense_status_pending(),
        ExpenseStatus::Partial => labels.expense_status_partial(),
        ExpenseStatus::Paid => labels.expense_status_paid(),
        ExpenseStatus::Voided => labels.expense_status_voided(),
    }
}

fn document_type_label(document_type: ExpenseDocumentType, labels: PdfLabels) -> &'static str {
    match document_type {
        ExpenseDocumentType::Invoice => labels.document_type_invoice(),
        ExpenseDocumentType::Receipt => labels.document_type_receipt(),
        ExpenseDocumentType::Ticket => labels.document_type_ticket(),
        ExpenseDocumentType::TaxBill => labels.document_type_tax_bill(),
        ExpenseDocumentType::Other => labels.document_type_other(),
    }
}

/// Build the pre-formatted, localized JSON payload for an expense document.
pub fn build_expense_payload(expense: &Expense, context: &PdfContext, now: DateTime<Utc>) -> Value {
    let labels = context.labels();
    let locale = labels.locale();
    let mut meta = vec![
        meta_row(labels.category(), expense.category_name.clone()),
        meta_row(labels.payee(), expense.payee_name.clone()),
    ];
    if let Some(supplier) = clean_field(&expense.supplier_name) {
        meta.push(meta_row(labels.supplier(), supplier));
    }
    meta.push(meta_row(
        labels.document_type(),
        document_type_label(expense.document_type, labels),
    ));
    if let Some(reference) = clean_field(&expense.external_reference) {
        meta.push(meta_row(labels.external_reference(), reference));
    }
    meta.push(meta_row(labels.description(), expense.description.clone()));
    meta.push(meta_row(
        labels.expense_date(),
        format_date(expense.expense_date, locale),
    ));
    if let Some(due_date) = expense.due_date {
        meta.push(meta_row(labels.due_date(), format_date(due_date, locale)));
    }
    if let Some(operator) = expense
        .operator
        .as_ref()
        .map(|actor| actor.display_name.clone())
        .and_then(|name| {
            let trimmed = name.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
    {
        meta.push(meta_row(labels.operator(), operator));
    }
    if let Some(note) = clean_field(&expense.note) {
        meta.push(meta_row(labels.note(), note));
    }

    let mut body = vec![
        format!(
            "{}: {}",
            labels.total(),
            format_money(expense.total, locale)
        ),
        format!(
            "{}: {}",
            labels.paid(),
            format_money(expense.paid_total, locale)
        ),
        format!(
            "{}: {}",
            labels.outstanding(),
            format_money(expense.outstanding_total, locale)
        ),
    ];
    for payment in &expense.payments {
        let mut header = format!(
            "{}: {} — {}: {} — {}: {}",
            labels.payment_document(),
            format_doc_number(DocNumberKind::Payment, payment.doc_number, locale),
            labels.kind(),
            payment_kind_label(payment.kind, labels),
            labels.amount(),
            format_money(payment.total, locale)
        );
        if payment.is_reversed {
            header.push_str(&format!(
                " — {}: {}",
                labels.status(),
                labels.status_reversed()
            ));
        }
        body.push(header);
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
        if let Some(note) = clean_field(&payment.note) {
            body.push(format!("{}: {}", labels.note(), note));
        }
        if payment.is_reversed {
            if let Some(reversed_at) = payment.reversed_at {
                body.push(format!(
                    "{}: {}",
                    labels.reversed_at(),
                    format_datetime(reversed_at, locale, &context.timezone, context.time_format)
                ));
            }
            if let Some(reason) = clean_field(&payment.reversal_reason) {
                body.push(format!("{}: {}", labels.reversal_reason(), reason));
            }
        }
    }

    let doc_number = format_doc_number(DocNumberKind::Expense, expense.doc_number, locale);
    let status = status_label(expense.status, labels);
    let watermark = (expense.is_voided || expense.status == ExpenseStatus::Voided)
        .then_some(PdfWatermark::Void);

    build_a4_commercial_payload(
        labels.expense_title(),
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

/// Render an expense PDF using the A4 document layout.
pub async fn render_expense_pdf(
    expense: &Expense,
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Result<Vec<u8>, PdfError> {
    let payload = build_expense_payload(expense, context, now);
    render_commercial_a4(context, &payload).await
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use rust_decimal_macros::dec;
    use uuid::Uuid;

    use super::*;
    use crate::auth::ActorRef;
    use crate::business_profile::model::PublicLetterhead;
    use crate::expenses::model::{
        ExpenseDocumentType, ExpensePayment, ExpensePaymentTender, ExpenseStatus,
    };
    use crate::payments::operational::{OperationalPaymentKind, PaymentDirection};
    use crate::settings::model::{AppLocale, AppTimeFormat};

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

    fn sample_expense() -> Expense {
        Expense {
            id: Uuid::now_v7(),
            doc_number: 5,
            category_id: Uuid::now_v7(),
            category_name: "Utilities".to_string(),
            supplier_id: Some(Uuid::now_v7()),
            supplier_name: Some("Power Co".to_string()),
            payee_name: "Acme Utility".to_string(),
            document_type: ExpenseDocumentType::Invoice,
            external_reference: Some("INV-100".to_string()),
            description: "Monthly bill".to_string(),
            note: Some("Main office".to_string()),
            expense_date: chrono::NaiveDate::from_ymd_opt(2026, 2, 10).unwrap(),
            due_date: Some(chrono::NaiveDate::from_ymd_opt(2026, 2, 20).unwrap()),
            total: dec!(150.00),
            paid_total: dec!(40.00),
            outstanding_total: dec!(110.00),
            is_voided: false,
            status: ExpenseStatus::Partial,
            is_overdue: false,
            operator: Some(ActorRef {
                id: Uuid::now_v7(),
                display_name: "Store Owner".to_string(),
            }),
            created_at: now(),
            updated_at: now(),
            payments: vec![ExpensePayment {
                id: Uuid::now_v7(),
                doc_number: 12,
                kind: OperationalPaymentKind::ExpensePayment,
                direction: PaymentDirection::Outflow,
                total: dec!(40.00),
                journal_entry_id: Uuid::now_v7(),
                note: Some("Partial transfer".to_string()),
                is_reversed: false,
                reversal_entry_id: None,
                reversed_at: None,
                reversal_reason: None,
                operator: Some(ActorRef {
                    id: Uuid::now_v7(),
                    display_name: "Store Owner".to_string(),
                }),
                created_at: now(),
                tenders: vec![ExpensePaymentTender {
                    id: Uuid::now_v7(),
                    line_no: 1,
                    payment_method_id: Uuid::now_v7(),
                    payment_method_name: "Bank Transfer".to_string(),
                    wallet_id: Uuid::now_v7(),
                    wallet_name: "Bank".to_string(),
                    amount: dec!(40.00),
                    reference_number: Some("TRF-1".to_string()),
                    note: Some("First installment".to_string()),
                    created_at: now(),
                }],
            }],
        }
    }

    #[test]
    fn expense_payload_contains_category_payee_tenders_and_balances() {
        let expense = sample_expense();
        let payload = build_expense_payload(&expense, &context(AppLocale::En), now());

        assert_eq!(payload["title"], "Expense");
        assert_eq!(payload["doc_number"], "EXP-000005");
        assert_eq!(payload["status"], "Partially paid");
        assert!(payload.get("watermark").is_none());
        assert_eq!(
            meta_value(&payload, "Category").as_deref(),
            Some("Utilities")
        );
        assert_eq!(
            meta_value(&payload, "Payee").as_deref(),
            Some("Acme Utility")
        );
        assert_eq!(
            meta_value(&payload, "Supplier").as_deref(),
            Some("Power Co")
        );
        assert_eq!(
            meta_value(&payload, "Document type").as_deref(),
            Some("Invoice")
        );
        assert_eq!(
            meta_value(&payload, "External reference").as_deref(),
            Some("INV-100")
        );
        assert_eq!(
            meta_value(&payload, "Description").as_deref(),
            Some("Monthly bill")
        );
        assert_eq!(
            meta_value(&payload, "Expense date").as_deref(),
            Some("Feb 10, 2026")
        );
        assert_eq!(
            meta_value(&payload, "Due date").as_deref(),
            Some("Feb 20, 2026")
        );
        assert_eq!(
            meta_value(&payload, "Operator").as_deref(),
            Some("Store Owner")
        );
        assert_eq!(meta_value(&payload, "Note").as_deref(), Some("Main office"));

        let body = payload["body"].as_array().expect("body lines");
        assert_eq!(body[0], "Total: 150.00");
        assert_eq!(body[1], "Paid: 40.00");
        assert_eq!(body[2], "Outstanding: 110.00");
        assert_eq!(
            body[3],
            "Payment document: PAY-12 — Kind: Expense payment — Amount: 40.00"
        );
        assert_eq!(
            body[4],
            "Payment: Bank Transfer — Wallet: Bank — 40.00 — Reference: TRF-1 — Note: First installment"
        );
        assert_eq!(body[5], "Note: Partial transfer");
    }

    #[test]
    fn expense_payload_localizes_and_watermarks_void() {
        let mut expense = sample_expense();
        expense.status = ExpenseStatus::Voided;
        expense.is_voided = true;
        let payload = build_expense_payload(&expense, &context(AppLocale::Es), now());

        assert_eq!(payload["title"], "Gasto");
        assert_eq!(payload["doc_number"], "EXP-000005");
        assert_eq!(payload["status"], "Anulado");
        assert_eq!(payload["watermark"], "ANULADO");
        assert_eq!(
            payload["standard_notice"],
            "Comprobante interno — No válido como factura"
        );
        assert_eq!(
            meta_value(&payload, "Categoría").as_deref(),
            Some("Utilities")
        );
        assert_eq!(
            meta_value(&payload, "Beneficiario").as_deref(),
            Some("Acme Utility")
        );
        assert_eq!(
            meta_value(&payload, "Tipo de comprobante").as_deref(),
            Some("Factura")
        );
        assert_eq!(payload["body"][0], "Total: 150,00");
        assert_eq!(payload["body"][1], "Pagado: 40,00");
        assert_eq!(payload["body"][2], "Saldo pendiente: 110,00");
        assert_eq!(
            payload["body"][3],
            "Comprobante de pago: PAG-12 — Tipo: Pago de gasto — Importe: 40,00"
        );
    }

    #[test]
    fn expense_payload_marks_only_reversed_payments_with_localized_metadata() {
        let mut expense = sample_expense();
        let active = expense.payments.remove(0);
        let mut reversed = active.clone();
        reversed.doc_number = 13;
        reversed.is_reversed = true;
        reversed.reversed_at = Some(Utc.with_ymd_and_hms(2026, 2, 12, 15, 30, 0).unwrap());
        reversed.reversal_reason = Some("Duplicate charge".to_string());
        expense.payments = vec![active, reversed];

        let en = build_expense_payload(&expense, &context(AppLocale::En), now());
        let body = en["body"].as_array().expect("body lines");
        assert_eq!(
            body[3],
            "Payment document: PAY-12 — Kind: Expense payment — Amount: 40.00"
        );
        assert_eq!(
            body[6],
            "Payment document: PAY-13 — Kind: Expense payment — Amount: 40.00 — Status: Reversed"
        );
        assert_eq!(body[9], "Reversed at: 2/12/26, 3:30 PM");
        assert_eq!(body[10], "Reversal reason: Duplicate charge");

        let es = build_expense_payload(&expense, &context(AppLocale::Es), now());
        let body = es["body"].as_array().expect("body lines");
        assert_eq!(
            body[3],
            "Comprobante de pago: PAG-12 — Tipo: Pago de gasto — Importe: 40,00"
        );
        assert_eq!(
            body[6],
            "Comprobante de pago: PAG-13 — Tipo: Pago de gasto — Importe: 40,00 — Estado: Revertida"
        );
        assert_eq!(body[9], "Revertido el: 12/2/26, 15:30");
        assert_eq!(body[10], "Motivo de reversión: Duplicate charge");
    }

    #[tokio::test]
    async fn renders_expense_a4_pdf() {
        let expense = sample_expense();
        let bytes = render_expense_pdf(&expense, &context(AppLocale::En), now())
            .await
            .expect("expense pdf");
        assert!(bytes.starts_with(b"%PDF-"));
        assert!(bytes.len() > 1_000);
    }
}
