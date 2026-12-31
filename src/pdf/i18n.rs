//! Localized labels and notices used by generated PDF documents.

use crate::settings::model::AppLocale;

/// Localized watermark text for a voided, cancelled or reversed document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfWatermark {
    Void,
    Cancelled,
    Reversed,
}

/// Translated labels for shared PDF chrome (letterhead, tables, footer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfLabels {
    locale: AppLocale,
}

impl PdfLabels {
    pub fn new(locale: AppLocale) -> Self {
        Self { locale }
    }

    pub fn locale(&self) -> AppLocale {
        self.locale
    }

    fn pick(&self, en: &'static str, es: &'static str) -> &'static str {
        match self.locale {
            AppLocale::En => en,
            AppLocale::Es => es,
        }
    }

    /// Standard non-fiscal notice printed on every generated document.
    pub fn footer_notice(&self) -> &'static str {
        self.pick(
            "Internal document — Not a tax invoice",
            "Comprobante interno — No válido como factura",
        )
    }

    pub fn watermark(&self, watermark: PdfWatermark) -> &'static str {
        match watermark {
            PdfWatermark::Void => self.pick("VOID", "ANULADO"),
            PdfWatermark::Cancelled => self.pick("CANCELLED", "CANCELADO"),
            PdfWatermark::Reversed => self.pick("REVERSED", "REVERTIDO"),
        }
    }

    pub fn issued(&self) -> &'static str {
        self.pick("Issued", "Emitido")
    }

    pub fn page(&self) -> &'static str {
        self.pick("Page", "Página")
    }

    pub fn operator(&self) -> &'static str {
        self.pick("Operator", "Operador")
    }

    pub fn customer(&self) -> &'static str {
        self.pick("Customer", "Cliente")
    }

    pub fn supplier(&self) -> &'static str {
        self.pick("Supplier", "Proveedor")
    }

    pub fn tax_id(&self) -> &'static str {
        self.pick("Tax ID", "CUIT")
    }

    pub fn item(&self) -> &'static str {
        self.pick("Item", "Ítem")
    }

    pub fn sku(&self) -> &'static str {
        self.pick("SKU", "SKU")
    }

    pub fn qty(&self) -> &'static str {
        self.pick("Qty", "Cant.")
    }

    pub fn unit_price(&self) -> &'static str {
        self.pick("Unit Price", "Precio unitario")
    }

    pub fn subtotal(&self) -> &'static str {
        self.pick("Subtotal", "Subtotal")
    }

    pub fn total(&self) -> &'static str {
        self.pick("Total", "Total")
    }

    pub fn payment(&self) -> &'static str {
        self.pick("Payment", "Pago")
    }

    pub fn on_account(&self) -> &'static str {
        self.pick("On account", "En cuenta")
    }

    pub fn due_date(&self) -> &'static str {
        self.pick("Due date", "Vencimiento")
    }

    pub fn date(&self) -> &'static str {
        self.pick("Date", "Fecha")
    }

    pub fn status(&self) -> &'static str {
        self.pick("Status", "Estado")
    }

    pub fn doc_number(&self) -> &'static str {
        self.pick("Document", "Comprobante")
    }

    pub fn description(&self) -> &'static str {
        self.pick("Description", "Descripción")
    }

    pub fn amount(&self) -> &'static str {
        self.pick("Amount", "Importe")
    }

    pub fn credit(&self) -> &'static str {
        self.pick("Credit", "Crédito")
    }

    pub fn debit(&self) -> &'static str {
        self.pick("Debit", "Débito")
    }

    pub fn note(&self) -> &'static str {
        self.pick("Note", "Nota")
    }

    pub fn sale_title(&self) -> &'static str {
        self.pick("Sale", "Venta")
    }

    pub fn sale_draft(&self) -> &'static str {
        self.pick("Draft", "Borrador")
    }

    pub fn sale_completed(&self) -> &'static str {
        self.pick("Completed", "Completada")
    }

    pub fn walk_in_customer(&self) -> &'static str {
        self.pick("Walk-in customer", "Consumidor final")
    }

    pub fn reference(&self) -> &'static str {
        self.pick("Reference", "Referencia")
    }

    pub fn wallet(&self) -> &'static str {
        self.pick("Wallet", "Billetera")
    }

    pub fn payment_document(&self) -> &'static str {
        self.pick("Payment document", "Comprobante de pago")
    }

    pub fn purchase_title(&self) -> &'static str {
        self.pick("Purchase", "Compra")
    }

    pub fn purchase_order_title(&self) -> &'static str {
        self.pick("Purchase order", "Pedido de compra")
    }

    pub fn credit_note_title(&self) -> &'static str {
        self.pick("Credit note", "Nota de crédito")
    }

    pub fn debit_note_title(&self) -> &'static str {
        self.pick("Debit note", "Nota de débito")
    }

    pub fn origin_sale(&self) -> &'static str {
        self.pick("Origin sale", "Venta de origen")
    }

    pub fn trigger_source(&self) -> &'static str {
        self.pick("Trigger source", "Origen")
    }

    pub fn trigger_source_receipt(&self) -> &'static str {
        self.pick("Receipt collection", "Cobro")
    }

    pub fn trigger_source_manual_customer(&self) -> &'static str {
        self.pick("Manual (customer)", "Manual (cliente)")
    }

    pub fn trigger_source_manual_batch(&self) -> &'static str {
        self.pick("Manual (batch)", "Manual (lote)")
    }

    pub fn unpaid_share(&self) -> &'static str {
        self.pick("Unpaid share", "Parte impaga")
    }

    pub fn previous_price(&self) -> &'static str {
        self.pick("Previous price", "Precio anterior")
    }

    pub fn new_price(&self) -> &'static str {
        self.pick("New price", "Precio nuevo")
    }

    pub fn delta(&self) -> &'static str {
        self.pick("Delta", "Diferencia")
    }

    pub fn price_update_breakdown(&self) -> &'static str {
        self.pick(
            "Price updates breakdown",
            "Detalle de actualizaciones de precio",
        )
    }

    pub fn purchase_return_title(&self) -> &'static str {
        self.pick("Purchase return", "Devolución de compra")
    }

    pub fn status_draft(&self) -> &'static str {
        self.pick("Draft", "Borrador")
    }

    pub fn status_completed(&self) -> &'static str {
        self.pick("Completed", "Completada")
    }

    pub fn status_confirmed(&self) -> &'static str {
        self.pick("Confirmed", "Confirmado")
    }

    pub fn status_converted(&self) -> &'static str {
        self.pick("Converted", "Convertido")
    }

    pub fn status_cancelled(&self) -> &'static str {
        self.pick("Cancelled", "Cancelado")
    }

    pub fn status_issued(&self) -> &'static str {
        self.pick("Issued", "Emitida")
    }

    pub fn status_reversed(&self) -> &'static str {
        self.pick("Reversed", "Revertida")
    }

    pub fn purchase_date(&self) -> &'static str {
        self.pick("Purchase date", "Fecha de compra")
    }

    pub fn external_reference(&self) -> &'static str {
        self.pick("External reference", "Referencia externa")
    }

    pub fn ordered_qty(&self) -> &'static str {
        self.pick("Ordered qty", "Cant. pedida")
    }

    pub fn unit_cost(&self) -> &'static str {
        self.pick("Unit cost", "Costo unitario")
    }

    pub fn sale(&self) -> &'static str {
        self.pick("Sale", "Venta")
    }

    pub fn purchase(&self) -> &'static str {
        self.pick("Purchase", "Compra")
    }

    pub fn reason(&self) -> &'static str {
        self.pick("Reason", "Motivo")
    }

    pub fn debt_cancelled(&self) -> &'static str {
        self.pick("Debt cancelled", "Deuda cancelada")
    }

    pub fn credit_granted(&self) -> &'static str {
        self.pick("Credit granted", "Crédito otorgado")
    }

    pub fn refund(&self) -> &'static str {
        self.pick("Refund", "Reembolso")
    }

    pub fn reversed_at(&self) -> &'static str {
        self.pick("Reversed at", "Revertido el")
    }

    pub fn reversal_reason(&self) -> &'static str {
        self.pick("Reversal reason", "Motivo de reversión")
    }

    pub fn confirmed_at(&self) -> &'static str {
        self.pick("Confirmed at", "Confirmado el")
    }

    pub fn cancelled_at(&self) -> &'static str {
        self.pick("Cancelled at", "Cancelado el")
    }

    pub fn converted_at(&self) -> &'static str {
        self.pick("Converted at", "Convertido el")
    }

    pub fn payment_title(&self) -> &'static str {
        self.pick("Payment", "Pago")
    }

    pub fn customer_receipt_title(&self) -> &'static str {
        self.pick("Customer receipt", "Cobro a cliente")
    }

    pub fn supplier_payment_title(&self) -> &'static str {
        self.pick("Supplier payment", "Pago a proveedor")
    }

    pub fn expense_title(&self) -> &'static str {
        self.pick("Expense", "Gasto")
    }

    pub fn payroll_settlement_title(&self) -> &'static str {
        self.pick("Payroll settlement", "Liquidación de salarios")
    }

    pub fn status_recorded(&self) -> &'static str {
        self.pick("Recorded", "Registrado")
    }

    pub fn kind(&self) -> &'static str {
        self.pick("Kind", "Tipo")
    }

    pub fn direction(&self) -> &'static str {
        self.pick("Direction", "Dirección")
    }

    pub fn direction_inflow(&self) -> &'static str {
        self.pick("Inflow", "Ingreso")
    }

    pub fn direction_outflow(&self) -> &'static str {
        self.pick("Outflow", "Egreso")
    }

    pub fn employee(&self) -> &'static str {
        self.pick("Employee", "Empleado")
    }

    pub fn username(&self) -> &'static str {
        self.pick("Username", "Usuario")
    }

    pub fn period_start(&self) -> &'static str {
        self.pick("Period start", "Inicio del período")
    }

    pub fn period_end(&self) -> &'static str {
        self.pick("Period end", "Fin del período")
    }

    pub fn settlement_date(&self) -> &'static str {
        self.pick("Settlement date", "Fecha de liquidación")
    }

    pub fn base_amount(&self) -> &'static str {
        self.pick("Base amount", "Monto base")
    }

    pub fn additions(&self) -> &'static str {
        self.pick("Additions", "Adiciones")
    }

    pub fn deductions(&self) -> &'static str {
        self.pick("Deductions", "Deducciones")
    }

    pub fn additions_total(&self) -> &'static str {
        self.pick("Additions total", "Total de adiciones")
    }

    pub fn deductions_total(&self) -> &'static str {
        self.pick("Deductions total", "Total de deducciones")
    }

    pub fn net_total(&self) -> &'static str {
        self.pick("Net total", "Total neto")
    }

    pub fn payments(&self) -> &'static str {
        self.pick("Payments", "Pagos")
    }

    pub fn allocations(&self) -> &'static str {
        self.pick("Allocations", "Asignaciones")
    }

    pub fn allocation(&self) -> &'static str {
        self.pick("Allocation", "Asignación")
    }

    pub fn source(&self) -> &'static str {
        self.pick("Source", "Origen")
    }

    pub fn advance_credit(&self) -> &'static str {
        self.pick("Advance credit", "Crédito de adelanto")
    }

    pub fn allocation_active(&self) -> &'static str {
        self.pick("Active", "Activa")
    }

    pub fn allocation_reversed(&self) -> &'static str {
        self.pick("Reversed", "Revertida")
    }

    pub fn payment_status_active(&self) -> &'static str {
        self.pick("Active", "Activo")
    }

    pub fn payment_status_reversed(&self) -> &'static str {
        self.pick("Reversed", "Revertido")
    }

    pub fn payroll_status_pending(&self) -> &'static str {
        self.pick("Pending", "Pendiente")
    }

    pub fn payroll_status_partial(&self) -> &'static str {
        self.pick("Partial", "Parcial")
    }

    pub fn payroll_status_paid(&self) -> &'static str {
        self.pick("Paid", "Pagado")
    }

    pub fn payroll_status_voided(&self) -> &'static str {
        self.pick("Voided", "Anulado")
    }

    pub fn voided_at(&self) -> &'static str {
        self.pick("Voided at", "Anulado el")
    }

    pub fn void_reason(&self) -> &'static str {
        self.pick("Void reason", "Motivo de anulación")
    }

    pub fn employer_signature(&self) -> &'static str {
        self.pick("Employer signature", "Firma del empleador")
    }

    pub fn employee_signature(&self) -> &'static str {
        self.pick("Employee signature", "Firma del empleado")
    }

    pub fn available_credit(&self) -> &'static str {
        self.pick("Available credit", "Crédito disponible")
    }

    pub fn allocated(&self) -> &'static str {
        self.pick("Allocated", "Asignado")
    }

    pub fn category(&self) -> &'static str {
        self.pick("Category", "Categoría")
    }

    pub fn payee(&self) -> &'static str {
        self.pick("Payee", "Beneficiario")
    }

    pub fn document_type(&self) -> &'static str {
        self.pick("Document type", "Tipo de comprobante")
    }

    pub fn expense_date(&self) -> &'static str {
        self.pick("Expense date", "Fecha de gasto")
    }

    pub fn paid(&self) -> &'static str {
        self.pick("Paid", "Pagado")
    }

    pub fn outstanding(&self) -> &'static str {
        self.pick("Outstanding", "Saldo pendiente")
    }

    pub fn payment_kind_sale_payment(&self) -> &'static str {
        self.pick("Sale payment", "Pago de venta")
    }

    pub fn payment_kind_purchase_payment(&self) -> &'static str {
        self.pick("Purchase payment", "Pago de compra")
    }

    pub fn payment_kind_customer_receipt(&self) -> &'static str {
        self.pick("Customer receipt", "Cobro a cliente")
    }

    pub fn payment_kind_supplier_payment(&self) -> &'static str {
        self.pick("Supplier payment", "Pago a proveedor")
    }

    pub fn payment_kind_credit_note_refund(&self) -> &'static str {
        self.pick("Credit note refund", "Reembolso de nota de crédito")
    }

    pub fn payment_kind_purchase_return_refund(&self) -> &'static str {
        self.pick(
            "Purchase return refund",
            "Reembolso de devolución de compra",
        )
    }

    pub fn payment_kind_customer_credit_refund(&self) -> &'static str {
        self.pick("Customer credit refund", "Devolución de crédito a cliente")
    }

    pub fn payment_kind_supplier_credit_refund(&self) -> &'static str {
        self.pick(
            "Supplier credit refund",
            "Devolución de crédito de proveedor",
        )
    }

    pub fn payment_kind_expense_payment(&self) -> &'static str {
        self.pick("Expense payment", "Pago de gasto")
    }

    pub fn payment_kind_employee_payment(&self) -> &'static str {
        self.pick("Employee payment", "Pago a empleado")
    }

    pub fn expense_status_pending(&self) -> &'static str {
        self.pick("Pending", "Pendiente")
    }

    pub fn expense_status_partial(&self) -> &'static str {
        self.pick("Partially paid", "Pago parcial")
    }

    pub fn expense_status_paid(&self) -> &'static str {
        self.pick("Paid", "Pagado")
    }

    pub fn expense_status_voided(&self) -> &'static str {
        self.pick("Voided", "Anulado")
    }

    pub fn document_type_invoice(&self) -> &'static str {
        self.pick("Invoice", "Factura")
    }

    pub fn document_type_receipt(&self) -> &'static str {
        self.pick("Receipt", "Recibo")
    }

    pub fn document_type_ticket(&self) -> &'static str {
        self.pick("Ticket", "Ticket")
    }

    pub fn document_type_tax_bill(&self) -> &'static str {
        self.pick("Tax bill", "Comprobante fiscal")
    }

    pub fn document_type_other(&self) -> &'static str {
        self.pick("Other", "Otro")
    }

    pub fn unpaid_sales_summary_title(&self) -> &'static str {
        self.pick("Unpaid sales summary", "Resumen de ventas impagas")
    }

    pub fn unpaid_sales_count(&self) -> &'static str {
        self.pick("Unpaid sales", "Ventas impagas")
    }

    pub fn charged(&self) -> &'static str {
        self.pick("Charged", "Cargado")
    }

    pub fn credited(&self) -> &'static str {
        self.pick("Credited", "Acreditado")
    }

    pub fn balance_due(&self) -> &'static str {
        self.pick("Balance due", "Saldo pendiente")
    }

    pub fn total_due(&self) -> &'static str {
        self.pick("Total due", "Total adeudado")
    }

    pub fn no_unpaid_sales(&self) -> &'static str {
        self.pick("No unpaid sales.", "No hay ventas impagas.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_footer_notice_is_localized() {
        assert_eq!(
            PdfLabels::new(AppLocale::En).footer_notice(),
            "Internal document — Not a tax invoice"
        );
        assert_eq!(
            PdfLabels::new(AppLocale::Es).footer_notice(),
            "Comprobante interno — No válido como factura"
        );
    }

    #[test]
    fn watermark_text_is_localized() {
        let en = PdfLabels::new(AppLocale::En);
        assert_eq!(en.watermark(PdfWatermark::Void), "VOID");
        assert_eq!(en.watermark(PdfWatermark::Cancelled), "CANCELLED");
        assert_eq!(en.watermark(PdfWatermark::Reversed), "REVERSED");

        let es = PdfLabels::new(AppLocale::Es);
        assert_eq!(es.watermark(PdfWatermark::Void), "ANULADO");
        assert_eq!(es.watermark(PdfWatermark::Cancelled), "CANCELADO");
        assert_eq!(es.watermark(PdfWatermark::Reversed), "REVERTIDO");
    }

    #[test]
    fn shared_chrome_labels_are_localized() {
        let en = PdfLabels::new(AppLocale::En);
        let es = PdfLabels::new(AppLocale::Es);

        assert_eq!(en.page(), "Page");
        assert_eq!(es.page(), "Página");
        assert_eq!(en.issued(), "Issued");
        assert_eq!(es.issued(), "Emitido");
        assert_eq!(en.operator(), "Operator");
        assert_eq!(es.operator(), "Operador");
        assert_eq!(en.customer(), "Customer");
        assert_eq!(es.customer(), "Cliente");
        assert_eq!(en.tax_id(), "Tax ID");
        assert_eq!(es.tax_id(), "CUIT");
        assert_eq!(en.item(), "Item");
        assert_eq!(es.item(), "Ítem");
        assert_eq!(en.sku(), "SKU");
        assert_eq!(es.sku(), "SKU");
        assert_eq!(en.qty(), "Qty");
        assert_eq!(es.qty(), "Cant.");
        assert_eq!(en.unit_price(), "Unit Price");
        assert_eq!(es.unit_price(), "Precio unitario");
        assert_eq!(en.subtotal(), "Subtotal");
        assert_eq!(es.subtotal(), "Subtotal");
        assert_eq!(en.total(), "Total");
        assert_eq!(es.total(), "Total");
        assert_eq!(en.payment(), "Payment");
        assert_eq!(es.payment(), "Pago");
        assert_eq!(en.on_account(), "On account");
        assert_eq!(es.on_account(), "En cuenta");
        assert_eq!(en.due_date(), "Due date");
        assert_eq!(es.due_date(), "Vencimiento");
        assert_eq!(en.sale_title(), "Sale");
        assert_eq!(es.sale_title(), "Venta");
        assert_eq!(en.sale_draft(), "Draft");
        assert_eq!(es.sale_draft(), "Borrador");
        assert_eq!(en.sale_completed(), "Completed");
        assert_eq!(es.sale_completed(), "Completada");
        assert_eq!(en.walk_in_customer(), "Walk-in customer");
        assert_eq!(es.walk_in_customer(), "Consumidor final");
        assert_eq!(en.reference(), "Reference");
        assert_eq!(es.reference(), "Referencia");
        assert_eq!(en.wallet(), "Wallet");
        assert_eq!(es.wallet(), "Billetera");
        assert_eq!(en.payment_document(), "Payment document");
        assert_eq!(es.payment_document(), "Comprobante de pago");
    }

    #[test]
    fn treasury_and_expense_labels_are_localized() {
        let en = PdfLabels::new(AppLocale::En);
        let es = PdfLabels::new(AppLocale::Es);

        assert_eq!(en.payment_title(), "Payment");
        assert_eq!(es.payment_title(), "Pago");
        assert_eq!(en.customer_receipt_title(), "Customer receipt");
        assert_eq!(es.customer_receipt_title(), "Cobro a cliente");
        assert_eq!(en.supplier_payment_title(), "Supplier payment");
        assert_eq!(es.supplier_payment_title(), "Pago a proveedor");
        assert_eq!(en.expense_title(), "Expense");
        assert_eq!(es.expense_title(), "Gasto");
        assert_eq!(en.status_recorded(), "Recorded");
        assert_eq!(es.status_recorded(), "Registrado");
        assert_eq!(en.kind(), "Kind");
        assert_eq!(es.kind(), "Tipo");
        assert_eq!(en.direction(), "Direction");
        assert_eq!(es.direction(), "Dirección");
        assert_eq!(en.available_credit(), "Available credit");
        assert_eq!(es.available_credit(), "Crédito disponible");
        assert_eq!(en.payment_kind_customer_receipt(), "Customer receipt");
        assert_eq!(es.payment_kind_customer_receipt(), "Cobro a cliente");
        assert_eq!(en.payment_kind_expense_payment(), "Expense payment");
        assert_eq!(es.payment_kind_expense_payment(), "Pago de gasto");
        assert_eq!(en.expense_status_partial(), "Partially paid");
        assert_eq!(es.expense_status_partial(), "Pago parcial");
        assert_eq!(en.document_type_invoice(), "Invoice");
        assert_eq!(es.document_type_invoice(), "Factura");
    }

    #[test]
    fn debit_note_and_price_update_labels_are_localized() {
        let en = PdfLabels::new(AppLocale::En);
        let es = PdfLabels::new(AppLocale::Es);

        assert_eq!(en.debit_note_title(), "Debit note");
        assert_eq!(es.debit_note_title(), "Nota de débito");
        assert_eq!(en.origin_sale(), "Origin sale");
        assert_eq!(es.origin_sale(), "Venta de origen");
        assert_eq!(en.trigger_source(), "Trigger source");
        assert_eq!(es.trigger_source(), "Origen");
        assert_eq!(en.trigger_source_receipt(), "Receipt collection");
        assert_eq!(es.trigger_source_receipt(), "Cobro");
        assert_eq!(en.trigger_source_manual_customer(), "Manual (customer)");
        assert_eq!(es.trigger_source_manual_customer(), "Manual (cliente)");
        assert_eq!(en.trigger_source_manual_batch(), "Manual (batch)");
        assert_eq!(es.trigger_source_manual_batch(), "Manual (lote)");
        assert_eq!(en.unpaid_share(), "Unpaid share");
        assert_eq!(es.unpaid_share(), "Parte impaga");
        assert_eq!(en.previous_price(), "Previous price");
        assert_eq!(es.previous_price(), "Precio anterior");
        assert_eq!(en.new_price(), "New price");
        assert_eq!(es.new_price(), "Precio nuevo");
        assert_eq!(en.delta(), "Delta");
        assert_eq!(es.delta(), "Diferencia");
        assert_eq!(en.price_update_breakdown(), "Price updates breakdown");
        assert_eq!(
            es.price_update_breakdown(),
            "Detalle de actualizaciones de precio"
        );
    }

    #[test]
    fn payroll_labels_are_localized() {
        let en = PdfLabels::new(AppLocale::En);
        let es = PdfLabels::new(AppLocale::Es);

        assert_eq!(en.username(), "Username");
        assert_eq!(es.username(), "Usuario");
        assert_eq!(en.period_start(), "Period start");
        assert_eq!(es.period_start(), "Inicio del período");
        assert_eq!(en.base_amount(), "Base amount");
        assert_eq!(es.base_amount(), "Monto base");
        assert_eq!(en.additions(), "Additions");
        assert_eq!(es.additions(), "Adiciones");
        assert_eq!(en.deductions(), "Deductions");
        assert_eq!(es.deductions(), "Deducciones");
        assert_eq!(en.payroll_status_partial(), "Partial");
        assert_eq!(es.payroll_status_partial(), "Parcial");
        assert_eq!(en.employer_signature(), "Employer signature");
        assert_eq!(es.employer_signature(), "Firma del empleador");
        assert_eq!(en.employee_signature(), "Employee signature");
        assert_eq!(es.employee_signature(), "Firma del empleado");
    }

    #[test]
    fn unpaid_sales_labels_are_localized() {
        let en = PdfLabels::new(AppLocale::En);
        let es = PdfLabels::new(AppLocale::Es);

        assert_eq!(en.unpaid_sales_summary_title(), "Unpaid sales summary");
        assert_eq!(es.unpaid_sales_summary_title(), "Resumen de ventas impagas");
        assert_eq!(en.unpaid_sales_count(), "Unpaid sales");
        assert_eq!(es.unpaid_sales_count(), "Ventas impagas");
        assert_eq!(en.charged(), "Charged");
        assert_eq!(es.charged(), "Cargado");
        assert_eq!(en.credited(), "Credited");
        assert_eq!(es.credited(), "Acreditado");
        assert_eq!(en.paid(), "Paid");
        assert_eq!(es.paid(), "Pagado");
        assert_eq!(en.balance_due(), "Balance due");
        assert_eq!(es.balance_due(), "Saldo pendiente");
        assert_eq!(en.total_due(), "Total due");
        assert_eq!(es.total_due(), "Total adeudado");
        assert_eq!(en.no_unpaid_sales(), "No unpaid sales.");
        assert_eq!(es.no_unpaid_sales(), "No hay ventas impagas.");
    }
}
