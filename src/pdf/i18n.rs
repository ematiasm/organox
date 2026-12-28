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
}
