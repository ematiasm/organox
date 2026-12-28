//! Payroll settlement A4 PDF payload builder and renderer.

use chrono::{DateTime, NaiveDate, Utc};
use serde_json::Value;

use crate::payroll::model::{
    PayrollSettlement, PayrollSettlementItemKind, PayrollSettlementStatus,
};
use crate::pdf::commercial::{
    build_a4_commercial_payload, clean_field, clean_owned, meta_row, payment_kind_label,
    render_commercial_a4, signature_entry, tender_line, with_signatures,
};
use crate::pdf::format::{
    DocNumberKind, format_date, format_datetime, format_doc_number, format_money,
};
use crate::pdf::http::PdfContext;
use crate::pdf::i18n::{PdfLabels, PdfWatermark};
use crate::pdf::world::PdfError;

fn status_label(status: PayrollSettlementStatus, labels: PdfLabels) -> &'static str {
    match status {
        PayrollSettlementStatus::Pending => labels.payroll_status_pending(),
        PayrollSettlementStatus::Partial => labels.payroll_status_partial(),
        PayrollSettlementStatus::Paid => labels.payroll_status_paid(),
        PayrollSettlementStatus::Voided => labels.payroll_status_voided(),
    }
}

fn datetime(context: &PdfContext, value: DateTime<Utc>) -> String {
    format_datetime(
        value,
        context.locale,
        &context.timezone,
        context.time_format,
    )
}

fn date(value: NaiveDate, context: &PdfContext) -> String {
    format_date(value, context.locale)
}

/// Build the pre-formatted, localized JSON payload for a payroll settlement.
pub fn build_payroll_settlement_payload(
    settlement: &PayrollSettlement,
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Value {
    let labels = context.labels();
    let locale = labels.locale();

    let mut meta = vec![
        meta_row(labels.employee(), settlement.display_name.clone()),
        meta_row(labels.username(), settlement.username.clone()),
        meta_row(
            labels.period_start(),
            date(settlement.period_start, context),
        ),
        meta_row(labels.period_end(), date(settlement.period_end, context)),
        meta_row(
            labels.settlement_date(),
            date(settlement.settlement_date, context),
        ),
    ];
    if let Some(due_date) = settlement.due_date {
        meta.push(meta_row(labels.due_date(), date(due_date, context)));
    }
    if let Some(operator) = settlement
        .operator
        .as_ref()
        .map(|actor| actor.display_name.clone())
        .and_then(|name| clean_owned(Some(&name)))
    {
        meta.push(meta_row(labels.operator(), operator));
    }
    if let Some(note) = clean_field(&settlement.note) {
        meta.push(meta_row(labels.note(), note));
    }
    if settlement.is_voided || settlement.status == PayrollSettlementStatus::Voided {
        if let Some(voided_at) = settlement.voided_at {
            meta.push(meta_row(labels.voided_at(), datetime(context, voided_at)));
        }
        if let Some(reason) = clean_field(&settlement.void_reason) {
            meta.push(meta_row(labels.void_reason(), reason));
        }
    }

    let mut body = vec![format!(
        "{}: {}",
        labels.base_amount(),
        format_money(settlement.base_amount, locale)
    )];

    let additions: Vec<_> = settlement
        .items
        .iter()
        .filter(|item| item.kind == PayrollSettlementItemKind::Addition)
        .collect();
    if !additions.is_empty() {
        body.push(format!("{}:", labels.additions()));
        for item in additions {
            body.push(format!(
                "{}: {}",
                item.label.trim(),
                format_money(item.amount, locale)
            ));
        }
    }
    body.push(format!(
        "{}: {}",
        labels.additions_total(),
        format_money(settlement.additions_total, locale)
    ));

    let deductions: Vec<_> = settlement
        .items
        .iter()
        .filter(|item| item.kind == PayrollSettlementItemKind::Deduction)
        .collect();
    if !deductions.is_empty() {
        body.push(format!("{}:", labels.deductions()));
        for item in deductions {
            body.push(format!(
                "{}: {}",
                item.label.trim(),
                format_money(item.amount, locale)
            ));
        }
    }
    body.push(format!(
        "{}: {}",
        labels.deductions_total(),
        format_money(settlement.deductions_total, locale)
    ));

    body.push(format!(
        "{}: {}",
        labels.net_total(),
        format_money(settlement.net_total, locale)
    ));
    body.push(format!(
        "{}: {}",
        labels.paid(),
        format_money(settlement.paid_total, locale)
    ));
    body.push(format!(
        "{}: {}",
        labels.outstanding(),
        format_money(settlement.outstanding_total, locale)
    ));

    if !settlement.payments.is_empty() {
        body.push(format!("{}:", labels.payments()));
        for payment in &settlement.payments {
            let state = if payment.is_reversed {
                labels.payment_status_reversed()
            } else {
                labels.payment_status_active()
            };
            body.push(format!(
                "{}: {} — {}: {} — {}: {} — {}: {}",
                labels.payment_document(),
                format_doc_number(DocNumberKind::Payment, payment.doc_number, locale),
                labels.kind(),
                payment_kind_label(payment.kind, labels),
                labels.amount(),
                format_money(payment.total, locale),
                labels.status(),
                state
            ));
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
                        datetime(context, reversed_at)
                    ));
                }
                if let Some(reason) = clean_field(&payment.reversal_reason) {
                    body.push(format!("{}: {}", labels.reversal_reason(), reason));
                }
            }
        }
    }

    if !settlement.allocations.is_empty() {
        body.push(format!("{}:", labels.allocations()));
        for allocation in &settlement.allocations {
            let source = match allocation.payment_doc_number {
                Some(number) => format!(
                    "{} {}",
                    labels.payment(),
                    format_doc_number(DocNumberKind::Payment, number, locale)
                ),
                None => labels.advance_credit().to_string(),
            };
            let state = if allocation.is_active && !allocation.is_reversed {
                labels.allocation_active()
            } else {
                labels.allocation_reversed()
            };
            let mut line = format!(
                "{} — {}: {} — {}: {} — {}: {}",
                labels.allocation(),
                labels.source(),
                source,
                labels.amount(),
                format_money(allocation.amount, locale),
                labels.status(),
                state
            );
            if let Some(reversed_at) = allocation.reversed_at {
                line.push_str(&format!(
                    " — {}: {}",
                    labels.reversed_at(),
                    datetime(context, reversed_at)
                ));
            }
            body.push(line);
        }
    }

    let doc_number = format_doc_number(
        DocNumberKind::PayrollSettlement,
        settlement.doc_number,
        locale,
    );
    let status = status_label(settlement.status, labels);
    let watermark = (settlement.is_voided || settlement.status == PayrollSettlementStatus::Voided)
        .then_some(PdfWatermark::Void);

    let payload = build_a4_commercial_payload(
        labels.payroll_settlement_title(),
        Some(doc_number),
        status,
        watermark,
        context,
        now,
        meta,
        Vec::new(),
        Vec::new(),
        body,
    );

    let employer_name = clean_field(&context.letterhead.trade_name)
        .or_else(|| clean_field(&context.letterhead.legal_name));
    let employee_name = clean_owned(Some(&settlement.display_name));
    with_signatures(
        payload,
        vec![
            signature_entry(labels.employer_signature(), employer_name),
            signature_entry(labels.employee_signature(), employee_name),
        ],
    )
}

/// Render a payroll settlement PDF using the A4 document layout.
pub async fn render_payroll_settlement_pdf(
    settlement: &PayrollSettlement,
    context: &PdfContext,
    now: DateTime<Utc>,
) -> Result<Vec<u8>, PdfError> {
    let payload = build_payroll_settlement_payload(settlement, context, now);
    render_commercial_a4(context, &payload).await
}

#[cfg(test)]
mod tests {
    use chrono::{NaiveDate, TimeZone};
    use rust_decimal_macros::dec;
    use uuid::Uuid;

    use super::*;
    use crate::auth::ActorRef;
    use crate::business_profile::model::PublicLetterhead;
    use crate::payments::operational::{OperationalPaymentKind, PaymentDirection};
    use crate::payroll::model::{
        PayrollSettlementAllocation, PayrollSettlementItem, PayrollSettlementPayment,
        PayrollSettlementTender,
    };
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

    fn sample_settlement() -> PayrollSettlement {
        PayrollSettlement {
            id: Uuid::now_v7(),
            doc_number: 1,
            payroll_profile_id: Uuid::now_v7(),
            user_id: Uuid::now_v7(),
            username: "ana.worker".to_string(),
            display_name: "Ana Núñez".to_string(),
            period_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            period_end: NaiveDate::from_ymd_opt(2026, 1, 31).unwrap(),
            settlement_date: NaiveDate::from_ymd_opt(2026, 1, 31).unwrap(),
            due_date: Some(NaiveDate::from_ymd_opt(2026, 2, 5).unwrap()),
            base_amount: dec!(500.00),
            additions_total: dec!(100.00),
            deductions_total: dec!(50.00),
            net_total: dec!(550.00),
            paid_total: dec!(200.00),
            outstanding_total: dec!(350.00),
            status: PayrollSettlementStatus::Partial,
            is_voided: false,
            voided_at: None,
            void_reason: None,
            note: Some("January payroll".to_string()),
            items: vec![
                PayrollSettlementItem {
                    id: Uuid::now_v7(),
                    position: 1,
                    kind: PayrollSettlementItemKind::Addition,
                    label: "Overtime".to_string(),
                    amount: dec!(100.00),
                    created_at: now(),
                },
                PayrollSettlementItem {
                    id: Uuid::now_v7(),
                    position: 2,
                    kind: PayrollSettlementItemKind::Deduction,
                    label: "Tax withholding".to_string(),
                    amount: dec!(50.00),
                    created_at: now(),
                },
            ],
            payments: vec![
                PayrollSettlementPayment {
                    id: Uuid::now_v7(),
                    doc_number: 1,
                    kind: OperationalPaymentKind::EmployeePayment,
                    direction: PaymentDirection::Outflow,
                    total: dec!(200.00),
                    journal_entry_id: Uuid::now_v7(),
                    note: Some("Salary advance".to_string()),
                    is_reversed: false,
                    reversal_entry_id: None,
                    reversed_at: None,
                    reversal_reason: None,
                    operator: Some(ActorRef {
                        id: Uuid::now_v7(),
                        display_name: "Store Owner".to_string(),
                    }),
                    created_at: now(),
                    tenders: vec![PayrollSettlementTender {
                        id: Uuid::now_v7(),
                        line_no: 1,
                        payment_method_id: Uuid::now_v7(),
                        payment_method_name: "Bank Transfer".to_string(),
                        wallet_id: Uuid::now_v7(),
                        wallet_name: "Bank".to_string(),
                        amount: dec!(200.00),
                        reference_number: Some("TRF-1".to_string()),
                        note: Some("Advance leg".to_string()),
                        created_at: now(),
                    }],
                },
                PayrollSettlementPayment {
                    id: Uuid::now_v7(),
                    doc_number: 2,
                    kind: OperationalPaymentKind::EmployeePayment,
                    direction: PaymentDirection::Outflow,
                    total: dec!(150.00),
                    journal_entry_id: Uuid::now_v7(),
                    note: Some("Partial settlement payment".to_string()),
                    is_reversed: true,
                    reversal_entry_id: Some(Uuid::now_v7()),
                    reversed_at: Some(now()),
                    reversal_reason: Some("Duplicate payment".to_string()),
                    operator: Some(ActorRef {
                        id: Uuid::now_v7(),
                        display_name: "Store Owner".to_string(),
                    }),
                    created_at: now(),
                    tenders: vec![PayrollSettlementTender {
                        id: Uuid::now_v7(),
                        line_no: 1,
                        payment_method_id: Uuid::now_v7(),
                        payment_method_name: "Cash".to_string(),
                        wallet_id: Uuid::now_v7(),
                        wallet_name: "Till".to_string(),
                        amount: dec!(150.00),
                        reference_number: None,
                        note: None,
                        created_at: now(),
                    }],
                },
            ],
            allocations: vec![
                PayrollSettlementAllocation {
                    id: Uuid::now_v7(),
                    source_line_id: Uuid::now_v7(),
                    source_journal_entry_id: Uuid::now_v7(),
                    payment_id: Some(Uuid::now_v7()),
                    payment_doc_number: Some(1),
                    amount: dec!(200.00),
                    is_reversed: false,
                    is_active: true,
                    reversed_at: None,
                    created_at: now(),
                },
                PayrollSettlementAllocation {
                    id: Uuid::now_v7(),
                    source_line_id: Uuid::now_v7(),
                    source_journal_entry_id: Uuid::now_v7(),
                    payment_id: None,
                    payment_doc_number: None,
                    amount: dec!(50.00),
                    is_reversed: true,
                    is_active: false,
                    reversed_at: Some(now()),
                    created_at: now(),
                },
            ],
            operator: Some(ActorRef {
                id: Uuid::now_v7(),
                display_name: "Store Owner".to_string(),
            }),
            created_at: now(),
            updated_at: now(),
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
    fn payroll_settlement_payload_contains_employee_items_payments_and_allocations() {
        let settlement = sample_settlement();
        let payload = build_payroll_settlement_payload(&settlement, &context(AppLocale::En), now());

        assert_eq!(payload["title"], "Payroll settlement");
        assert_eq!(payload["doc_number"], "PAY-000001");
        assert_eq!(payload["status"], "Partial");
        assert!(payload.get("watermark").is_none());
        assert_eq!(
            meta_value(&payload, "Employee").as_deref(),
            Some("Ana Núñez")
        );
        assert_eq!(
            meta_value(&payload, "Username").as_deref(),
            Some("ana.worker")
        );
        assert_eq!(
            meta_value(&payload, "Period start").as_deref(),
            Some("Jan 1, 2026")
        );
        assert_eq!(
            meta_value(&payload, "Period end").as_deref(),
            Some("Jan 31, 2026")
        );
        assert_eq!(
            meta_value(&payload, "Settlement date").as_deref(),
            Some("Jan 31, 2026")
        );
        assert_eq!(
            meta_value(&payload, "Due date").as_deref(),
            Some("Feb 5, 2026")
        );
        assert_eq!(
            meta_value(&payload, "Note").as_deref(),
            Some("January payroll")
        );

        let body = payload["body"].as_array().expect("body lines");
        assert_eq!(body[0], "Base amount: 500.00");
        assert_eq!(body[1], "Additions:");
        assert_eq!(body[2], "Overtime: 100.00");
        assert_eq!(body[3], "Additions total: 100.00");
        assert_eq!(body[4], "Deductions:");
        assert_eq!(body[5], "Tax withholding: 50.00");
        assert_eq!(body[6], "Deductions total: 50.00");
        assert_eq!(body[7], "Net total: 550.00");
        assert_eq!(body[8], "Paid: 200.00");
        assert_eq!(body[9], "Outstanding: 350.00");
        assert_eq!(body[10], "Payments:");
        assert_eq!(
            body[11],
            "Payment document: PAY-1 — Kind: Employee payment — Amount: 200.00 — Status: Active"
        );
        assert_eq!(
            body[12],
            "Payment: Bank Transfer — Wallet: Bank — 200.00 — Reference: TRF-1 — Note: Advance leg"
        );
        assert_eq!(body[13], "Note: Salary advance");
        assert_eq!(
            body[14],
            "Payment document: PAY-2 — Kind: Employee payment — Amount: 150.00 — Status: Reversed"
        );
        assert_eq!(body[15], "Payment: Cash — Wallet: Till — 150.00");
        assert_eq!(body[16], "Note: Partial settlement payment");
        assert_eq!(body[17], "Reversed at: 3/5/24, 1:05 PM");
        assert_eq!(body[18], "Reversal reason: Duplicate payment");
        assert_eq!(body[19], "Allocations:");
        assert_eq!(
            body[20],
            "Allocation — Source: Payment PAY-1 — Amount: 200.00 — Status: Active"
        );
        assert_eq!(
            body[21],
            "Allocation — Source: Advance credit — Amount: 50.00 — Status: Reversed — Reversed at: 3/5/24, 1:05 PM"
        );

        let signatures = payload["signatures"].as_array().expect("signatures");
        assert_eq!(signatures[0]["label"], "Employer signature");
        assert_eq!(signatures[0]["name"], "Corner Store");
        assert_eq!(signatures[1]["label"], "Employee signature");
        assert_eq!(signatures[1]["name"], "Ana Núñez");
    }

    #[test]
    fn payroll_settlement_payload_localizes_and_watermarks_void() {
        let mut settlement = sample_settlement();
        settlement.status = PayrollSettlementStatus::Voided;
        settlement.is_voided = true;
        settlement.voided_at = Some(now());
        settlement.void_reason = Some("Entered by mistake".to_string());
        let payload = build_payroll_settlement_payload(&settlement, &context(AppLocale::Es), now());

        assert_eq!(payload["title"], "Liquidación de salarios");
        assert_eq!(payload["status"], "Anulado");
        assert_eq!(payload["watermark"], "ANULADO");
        assert_eq!(
            payload["standard_notice"],
            "Comprobante interno — No válido como factura"
        );
        assert_eq!(
            meta_value(&payload, "Empleado").as_deref(),
            Some("Ana Núñez")
        );
        assert_eq!(
            meta_value(&payload, "Usuario").as_deref(),
            Some("ana.worker")
        );
        assert_eq!(
            meta_value(&payload, "Motivo de anulación").as_deref(),
            Some("Entered by mistake")
        );
        assert_eq!(payload["body"][0], "Monto base: 500,00");
        assert_eq!(payload["body"][7], "Total neto: 550,00");
        assert_eq!(payload["body"][8], "Pagado: 200,00");
        assert_eq!(payload["body"][9], "Saldo pendiente: 350,00");
        assert_eq!(
            payload["body"][11],
            "Comprobante de pago: PAG-1 — Tipo: Pago a empleado — Importe: 200,00 — Estado: Activo"
        );
        assert_eq!(payload["signatures"][0]["label"], "Firma del empleador");
        assert_eq!(payload["signatures"][1]["label"], "Firma del empleado");
    }

    #[tokio::test]
    async fn renders_payroll_settlement_a4_pdf() {
        let settlement = sample_settlement();
        let bytes = render_payroll_settlement_pdf(&settlement, &context(AppLocale::En), now())
            .await
            .expect("payroll settlement pdf");
        assert!(bytes.starts_with(b"%PDF-"));
        assert!(bytes.len() > 1_000);
    }
}
