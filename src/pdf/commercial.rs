//! Shared payload scaffolding for A4 commercial documents (purchases,
//! purchase orders, credit notes, and purchase returns).

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::payments::operational::{OperationalPaymentKind, PaymentDirection};
use crate::pdf::http::PdfContext;
use crate::pdf::i18n::{PdfLabels, PdfWatermark};
use crate::pdf::world::{PdfError, logo_path_for_content_type, render_pdf};

pub(crate) const COMMERCIAL_A4_TEMPLATE: &str = "/templates/commercial_a4.typ";

pub(crate) fn clean_owned(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
}

pub(crate) fn clean_field(value: &Option<String>) -> Option<String> {
    clean_owned(value.as_deref())
}

pub(crate) fn quantity_with_unit(quantity: Decimal, unit_code: &str, labels: PdfLabels) -> String {
    let quantity = crate::pdf::format_quantity(quantity, labels.locale());
    let unit = unit_code.trim();
    if unit.is_empty() {
        quantity
    } else {
        format!("{quantity} {unit}")
    }
}

pub(crate) fn letterhead_payload(context: &PdfContext) -> Value {
    let letterhead = &context.letterhead;
    // Only the public projection is serialized here: no bank_* field exists on
    // PublicLetterhead, so private banking data can never reach the template.
    json!({
        "trade_name": &letterhead.trade_name,
        "legal_name": &letterhead.legal_name,
        "address": &letterhead.address,
        "phone": &letterhead.phone,
        "email": &letterhead.email,
        "tax_id": &letterhead.tax_id,
        "document_footer": &letterhead.document_footer,
    })
}

pub(crate) fn labels_payload(labels: PdfLabels) -> Value {
    json!({
        "page": labels.page(),
        "issued": labels.issued(),
        "tax_id": labels.tax_id(),
        "customer": labels.customer(),
        "supplier": labels.supplier(),
        "operator": labels.operator(),
        "date": labels.date(),
        "due_date": labels.due_date(),
        "purchase_date": labels.purchase_date(),
        "status": labels.status(),
        "doc_number": labels.doc_number(),
        "item": labels.item(),
        "sku": labels.sku(),
        "qty": labels.qty(),
        "ordered_qty": labels.ordered_qty(),
        "unit_price": labels.unit_price(),
        "unit_cost": labels.unit_cost(),
        "subtotal": labels.subtotal(),
        "total": labels.total(),
        "payment": labels.payment(),
        "on_account": labels.on_account(),
        "note": labels.note(),
        "reference": labels.reference(),
        "wallet": labels.wallet(),
        "payment_document": labels.payment_document(),
        "external_reference": labels.external_reference(),
        "sale": labels.sale(),
        "purchase": labels.purchase(),
        "reason": labels.reason(),
        "debt_cancelled": labels.debt_cancelled(),
        "credit_granted": labels.credit_granted(),
        "refund": labels.refund(),
        "reversed_at": labels.reversed_at(),
        "reversal_reason": labels.reversal_reason(),
        "confirmed_at": labels.confirmed_at(),
        "cancelled_at": labels.cancelled_at(),
        "converted_at": labels.converted_at(),
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_a4_commercial_payload(
    title: &str,
    doc_number: Option<String>,
    status: &str,
    watermark: Option<PdfWatermark>,
    context: &PdfContext,
    now: DateTime<Utc>,
    meta: Vec<Value>,
    columns: Vec<Value>,
    rows: Vec<Value>,
    body: Vec<String>,
) -> Value {
    let labels = context.labels();
    let emitted_at =
        crate::pdf::format_datetime(now, labels.locale(), &context.timezone, context.time_format);
    let logo_path = context
        .letterhead
        .logo
        .as_ref()
        .map(|logo| logo_path_for_content_type(&logo.content_type));

    let mut payload = json!({
        "locale": labels.locale().as_str(),
        "title": title,
        "doc_number": doc_number,
        "status": status,
        "standard_notice": labels.footer_notice(),
        "emitted_at": emitted_at,
        "logo_path": logo_path,
        "labels": labels_payload(labels),
        "letterhead": letterhead_payload(context),
        "meta": meta,
        "table": {
            "columns": columns,
            "rows": rows,
        },
        "body": body,
    });

    if let Some(mark) = watermark {
        payload["watermark"] = json!(labels.watermark(mark));
    }

    payload
}

pub(crate) fn tender_line(
    labels: PdfLabels,
    method: &str,
    wallet: &str,
    amount: Decimal,
    reference: Option<&str>,
    note: Option<&str>,
) -> String {
    let locale = labels.locale();
    let mut line = format!(
        "{}: {} — {}: {} — {}",
        labels.payment(),
        method,
        labels.wallet(),
        wallet,
        crate::pdf::format_money(amount, locale)
    );
    if let Some(reference) = clean_owned(reference) {
        line.push_str(&format!(" — {}: {}", labels.reference(), reference));
    }
    if let Some(note) = clean_owned(note) {
        line.push_str(&format!(" — {}: {}", labels.note(), note));
    }
    line
}

pub(crate) fn payment_kind_label(kind: OperationalPaymentKind, labels: PdfLabels) -> &'static str {
    match kind {
        OperationalPaymentKind::SalePayment => labels.payment_kind_sale_payment(),
        OperationalPaymentKind::PurchasePayment => labels.payment_kind_purchase_payment(),
        OperationalPaymentKind::CustomerReceipt => labels.payment_kind_customer_receipt(),
        OperationalPaymentKind::SupplierPayment => labels.payment_kind_supplier_payment(),
        OperationalPaymentKind::CreditNoteRefund => labels.payment_kind_credit_note_refund(),
        OperationalPaymentKind::PurchaseReturnRefund => {
            labels.payment_kind_purchase_return_refund()
        }
        OperationalPaymentKind::CustomerCreditRefund => {
            labels.payment_kind_customer_credit_refund()
        }
        OperationalPaymentKind::SupplierCreditRefund => {
            labels.payment_kind_supplier_credit_refund()
        }
        OperationalPaymentKind::ExpensePayment => labels.payment_kind_expense_payment(),
        OperationalPaymentKind::EmployeePayment => labels.payment_kind_employee_payment(),
    }
}

pub(crate) fn payment_direction_label(
    direction: PaymentDirection,
    labels: PdfLabels,
) -> &'static str {
    match direction {
        PaymentDirection::Inflow => labels.direction_inflow(),
        PaymentDirection::Outflow => labels.direction_outflow(),
    }
}

pub(crate) fn meta_row(label: &str, value: impl Into<String>) -> Value {
    json!({
        "label": label,
        "value": value.into(),
    })
}

pub(crate) fn signature_entry(label: &str, name: Option<String>) -> Value {
    json!({
        "label": label,
        "name": name,
    })
}

/// Attach optional signature areas to an A4 commercial payload.
pub(crate) fn with_signatures(mut payload: Value, signatures: Vec<Value>) -> Value {
    if !signatures.is_empty() {
        payload["signatures"] = Value::Array(signatures);
    }
    payload
}

pub(crate) async fn render_commercial_a4(
    context: &PdfContext,
    payload: &Value,
) -> Result<Vec<u8>, PdfError> {
    let payload_json =
        serde_json::to_string(payload).map_err(|err| PdfError::InvalidPayload(err.to_string()))?;
    render_pdf(
        COMMERCIAL_A4_TEMPLATE,
        &payload_json,
        context.letterhead.logo.clone(),
    )
    .await
}
