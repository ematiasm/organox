//! Locale-aware formatting of money, quantities, dates and timestamps for PDFs.

use chrono::{DateTime, Datelike, NaiveDate, Timelike, Utc};
use chrono_tz::Tz;
use rust_decimal::Decimal;

use crate::settings::model::{AppLocale, AppTimeFormat};

fn thousands_separator(locale: AppLocale) -> char {
    match locale {
        AppLocale::En => ',',
        AppLocale::Es => '.',
    }
}

fn decimal_separator(locale: AppLocale) -> char {
    match locale {
        AppLocale::En => '.',
        AppLocale::Es => ',',
    }
}

fn group_digits(digits: &str, separator: char) -> String {
    let len = digits.len();
    if len <= 3 {
        return digits.to_string();
    }
    let mut grouped = String::with_capacity(len + len / 3);
    let first = len % 3;
    if first != 0 {
        grouped.push_str(&digits[..first]);
        grouped.push(separator);
    }
    let mut index = first;
    while index < len {
        grouped.push_str(&digits[index..index + 3]);
        index += 3;
        if index < len {
            grouped.push(separator);
        }
    }
    grouped
}

fn absolute_after_scale(value: Decimal, scale: u32) -> (bool, Decimal) {
    let truncated = value.trunc_with_scale(scale);
    let negative = truncated.is_sign_negative() && !truncated.is_zero();
    let absolute = if negative { -truncated } else { truncated };
    (negative, absolute)
}

/// Format a monetary amount for display in a PDF.
///
/// Matches `formatMoney` in `frontend/src/lib/i18n/core.ts` (`en-US` / `es-AR`):
/// grouped thousands, exactly two decimals, a leading minus for negatives and
/// no currency symbol (`1,500.50`, `-25.00` in English; `1.500,50`, `-25,00`
/// in Spanish). Extra decimals are truncated to two, matching the frontend
/// display rule.
pub fn format_money(value: Decimal, locale: AppLocale) -> String {
    let (negative, absolute) = absolute_after_scale(value, 2);
    let rendered = format!("{absolute:.2}");
    let (whole, fraction) = rendered.split_once('.').unwrap_or((&rendered, "00"));
    let grouped = group_digits(whole, thousands_separator(locale));
    let decimal = decimal_separator(locale);
    let sign = if negative { "-" } else { "" };
    format!("{sign}{grouped}{decimal}{fraction}")
}

/// Operational document kinds that carry a sequential display number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocNumberKind {
    Sale,
    Purchase,
    CreditNote,
    DebitNote,
    PurchaseReturn,
    StockAdjustment,
    Payment,
    Expense,
    PayrollSettlement,
    PurchaseOrder,
}

/// Format a positive sequential document number with the localized prefix and
/// zero-padding rules from `frontend/src/lib/i18n/core.ts`. Purchase orders
/// follow their own UI label convention (`#42` in English, `N.º 42` in
/// Spanish) because they do not use a letter prefix.
pub fn format_doc_number(kind: DocNumberKind, number: i64, locale: AppLocale) -> String {
    if kind == DocNumberKind::PurchaseOrder {
        return match locale {
            AppLocale::En => format!("#{number}"),
            AppLocale::Es => format!("N.º {number}"),
        };
    }

    let (prefix, width) = match (locale, kind) {
        (AppLocale::En, DocNumberKind::Sale) => ("S-", 0),
        (AppLocale::En, DocNumberKind::Purchase) => ("P-", 0),
        (AppLocale::En, DocNumberKind::CreditNote) => ("CN-", 0),
        (AppLocale::En, DocNumberKind::DebitNote) => ("DN-", 0),
        (AppLocale::En, DocNumberKind::PurchaseReturn) => ("PR-", 0),
        (AppLocale::En, DocNumberKind::StockAdjustment) => ("ADJ-", 0),
        (AppLocale::En, DocNumberKind::Payment) => ("PAY-", 0),
        (AppLocale::En, DocNumberKind::Expense) => ("EXP-", 6),
        (AppLocale::En, DocNumberKind::PayrollSettlement) => ("PAY-", 6),
        (AppLocale::Es, DocNumberKind::Sale) => ("V-", 0),
        (AppLocale::Es, DocNumberKind::Purchase) => ("C-", 0),
        (AppLocale::Es, DocNumberKind::CreditNote) => ("NC-", 0),
        (AppLocale::Es, DocNumberKind::DebitNote) => ("ND-", 0),
        (AppLocale::Es, DocNumberKind::PurchaseReturn) => ("DP-", 0),
        (AppLocale::Es, DocNumberKind::StockAdjustment) => ("AJ-", 0),
        (AppLocale::Es, DocNumberKind::Payment) => ("PAG-", 0),
        (AppLocale::Es, DocNumberKind::Expense) => ("EXP-", 6),
        (AppLocale::Es, DocNumberKind::PayrollSettlement) => ("PAY-", 6),
        (_, DocNumberKind::PurchaseOrder) => unreachable!("handled above"),
    };

    let digits = if width > 0 {
        let raw = number.to_string();
        format!("{raw:0>width$}")
    } else {
        number.to_string()
    };
    format!("{prefix}{digits}")
}

/// Format a quantity with at most three decimals and no trailing zeros.
pub fn format_quantity(value: Decimal, locale: AppLocale) -> String {
    let (negative, absolute) = absolute_after_scale(value, 3);
    let rendered = format!("{absolute:.3}");
    let (whole, fraction) = rendered.split_once('.').unwrap_or((&rendered, "000"));
    let fraction = fraction.trim_end_matches('0');
    let grouped = group_digits(whole, thousands_separator(locale));
    let sign = if negative { "-" } else { "" };
    if fraction.is_empty() {
        format!("{sign}{grouped}")
    } else {
        let decimal = decimal_separator(locale);
        format!("{sign}{grouped}{decimal}{fraction}")
    }
}

fn english_month_short(month: u32) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "",
    }
}

fn spanish_month_short(month: u32) -> &'static str {
    match month {
        1 => "ene",
        2 => "feb",
        3 => "mar",
        4 => "abr",
        5 => "may",
        6 => "jun",
        7 => "jul",
        8 => "ago",
        9 => "sept",
        10 => "oct",
        11 => "nov",
        12 => "dic",
        _ => "",
    }
}

fn effective_time_format(locale: AppLocale, time_format: AppTimeFormat) -> AppTimeFormat {
    match time_format {
        AppTimeFormat::Auto => match locale {
            AppLocale::En => AppTimeFormat::H12,
            AppLocale::Es => AppTimeFormat::H23,
        },
        explicit => explicit,
    }
}

fn format_time(hour: u32, minute: u32, locale: AppLocale, time_format: AppTimeFormat) -> String {
    match effective_time_format(locale, time_format) {
        AppTimeFormat::H23 => format!("{hour:02}:{minute:02}"),
        AppTimeFormat::Auto | AppTimeFormat::H12 => {
            let hour12 = if hour.is_multiple_of(12) {
                12
            } else {
                hour % 12
            };
            let suffix = match (locale, hour < 12) {
                (AppLocale::En, true) => "AM",
                (AppLocale::En, false) => "PM",
                (AppLocale::Es, true) => "a. m.",
                (AppLocale::Es, false) => "p. m.",
            };
            format!("{hour12}:{minute:02} {suffix}")
        }
    }
}

/// Format a UTC instant in the configured IANA timezone and locale
/// (`en-US` / `es-AR`) short date + short time convention.
///
/// An unrecognized timezone falls back to UTC.
pub fn format_datetime(
    value: DateTime<Utc>,
    locale: AppLocale,
    timezone: &str,
    time_format: AppTimeFormat,
) -> String {
    let tz = timezone.trim().parse::<Tz>().unwrap_or(chrono_tz::UTC);
    let local = value.with_timezone(&tz);
    let year = local.year().rem_euclid(100);
    let time = format_time(local.hour(), local.minute(), locale, time_format);
    match locale {
        AppLocale::En => format!("{}/{}/{year:02}, {time}", local.month(), local.day()),
        AppLocale::Es => format!("{}/{}/{year:02}, {time}", local.day(), local.month()),
    }
}

/// Format a calendar date using the locale's short month convention.
pub fn format_date(value: NaiveDate, locale: AppLocale) -> String {
    let month = value.month();
    match locale {
        AppLocale::En => format!(
            "{} {}, {}",
            english_month_short(month),
            value.day(),
            value.year()
        ),
        AppLocale::Es => format!(
            "{} de {} de {}",
            value.day(),
            spanish_month_short(month),
            value.year()
        ),
    }
}

#[cfg(test)]
mod tests {
    use chrono::{NaiveDate, TimeZone, Utc};
    use rust_decimal::Decimal;
    use std::str::FromStr;

    use super::*;

    fn dec(raw: &str) -> Decimal {
        Decimal::from_str(raw).expect("valid decimal")
    }

    #[test]
    fn money_matches_core_format_without_currency_symbol() {
        assert_eq!(format_money(dec("1500.50"), AppLocale::En), "1,500.50");
        assert_eq!(
            format_money(dec("1234567.89"), AppLocale::En),
            "1,234,567.89"
        );
        assert_eq!(format_money(dec("-25.00"), AppLocale::En), "-25.00");
        assert_eq!(format_money(dec("0"), AppLocale::En), "0.00");
        assert_eq!(format_money(dec("10.999"), AppLocale::En), "10.99");

        assert_eq!(format_money(dec("1500.50"), AppLocale::Es), "1.500,50");
        assert_eq!(
            format_money(dec("1234567.89"), AppLocale::Es),
            "1.234.567,89"
        );
        assert_eq!(format_money(dec("-25.00"), AppLocale::Es), "-25,00");
        assert_eq!(format_money(dec("0"), AppLocale::Es), "0,00");
        assert_eq!(format_money(dec("-0.50"), AppLocale::Es), "-0,50");
    }

    #[test]
    fn doc_number_uses_localized_prefixes_and_widths() {
        let en = |kind, number| format_doc_number(kind, number, AppLocale::En);
        let es = |kind, number| format_doc_number(kind, number, AppLocale::Es);

        assert_eq!(en(DocNumberKind::Sale, 42), "S-42");
        assert_eq!(es(DocNumberKind::Sale, 42), "V-42");
        assert_eq!(en(DocNumberKind::Purchase, 108), "P-108");
        assert_eq!(es(DocNumberKind::Purchase, 108), "C-108");
        assert_eq!(en(DocNumberKind::CreditNote, 7), "CN-7");
        assert_eq!(es(DocNumberKind::CreditNote, 7), "NC-7");
        assert_eq!(en(DocNumberKind::DebitNote, 3), "DN-3");
        assert_eq!(es(DocNumberKind::DebitNote, 3), "ND-3");
        assert_eq!(en(DocNumberKind::PurchaseReturn, 3), "PR-3");
        assert_eq!(es(DocNumberKind::PurchaseReturn, 3), "DP-3");
        assert_eq!(en(DocNumberKind::StockAdjustment, 5), "ADJ-5");
        assert_eq!(es(DocNumberKind::StockAdjustment, 5), "AJ-5");
        assert_eq!(en(DocNumberKind::Payment, 12), "PAY-12");
        assert_eq!(es(DocNumberKind::Payment, 12), "PAG-12");
        assert_eq!(en(DocNumberKind::Expense, 1), "EXP-000001");
        assert_eq!(es(DocNumberKind::Expense, 42), "EXP-000042");
        assert_eq!(en(DocNumberKind::Expense, 1234567), "EXP-1234567");
        assert_eq!(en(DocNumberKind::PayrollSettlement, 1), "PAY-000001");
        assert_eq!(es(DocNumberKind::PayrollSettlement, 42), "PAY-000042");
        assert_eq!(en(DocNumberKind::PurchaseOrder, 42), "#42");
        assert_eq!(es(DocNumberKind::PurchaseOrder, 42), "N.º 42");
    }

    #[test]
    fn quantity_trims_trailing_zeros_and_uses_locale_decimals() {
        assert_eq!(format_quantity(dec("2.000"), AppLocale::En), "2");
        assert_eq!(format_quantity(dec("1.500"), AppLocale::En), "1.5");
        assert_eq!(format_quantity(dec("1.500"), AppLocale::Es), "1,5");
        assert_eq!(format_quantity(dec("1234.500"), AppLocale::En), "1,234.5");
        assert_eq!(format_quantity(dec("1234.500"), AppLocale::Es), "1.234,5");
        assert_eq!(format_quantity(dec("-2.500"), AppLocale::En), "-2.5");
        assert_eq!(format_quantity(dec("0.125"), AppLocale::Es), "0,125");
        assert_eq!(format_quantity(dec("0.100"), AppLocale::En), "0.1");
        assert_eq!(format_quantity(dec("0.000"), AppLocale::En), "0");
    }

    #[test]
    fn datetime_matches_intl_short_conventions_per_locale_and_hour_format() {
        let instant = Utc.with_ymd_and_hms(2024, 3, 5, 13, 5, 0).unwrap();

        assert_eq!(
            format_datetime(instant, AppLocale::En, "UTC", AppTimeFormat::Auto),
            "3/5/24, 1:05 PM"
        );
        assert_eq!(
            format_datetime(instant, AppLocale::En, "UTC", AppTimeFormat::H12),
            "3/5/24, 1:05 PM"
        );
        assert_eq!(
            format_datetime(instant, AppLocale::En, "UTC", AppTimeFormat::H23),
            "3/5/24, 13:05"
        );
        assert_eq!(
            format_datetime(instant, AppLocale::Es, "UTC", AppTimeFormat::Auto),
            "5/3/24, 13:05"
        );
        assert_ne!(
            format_datetime(instant, AppLocale::En, "UTC", AppTimeFormat::Auto),
            format_datetime(instant, AppLocale::Es, "UTC", AppTimeFormat::Auto),
            "Auto must follow each locale's natural hour cycle"
        );
        assert_eq!(
            format_datetime(instant, AppLocale::Es, "UTC", AppTimeFormat::H12),
            "5/3/24, 1:05 p. m."
        );
        assert_eq!(
            format_datetime(instant, AppLocale::Es, "UTC", AppTimeFormat::H23),
            "5/3/24, 13:05"
        );
    }

    #[test]
    fn datetime_pads_h23_hour_and_handles_midnight_and_noon() {
        let midnight = Utc.with_ymd_and_hms(2024, 3, 5, 0, 5, 0).unwrap();
        let noon = Utc.with_ymd_and_hms(2024, 3, 5, 12, 5, 0).unwrap();

        assert_eq!(
            format_datetime(midnight, AppLocale::En, "UTC", AppTimeFormat::H23),
            "3/5/24, 00:05"
        );
        assert_eq!(
            format_datetime(midnight, AppLocale::En, "UTC", AppTimeFormat::H12),
            "3/5/24, 12:05 AM"
        );
        assert_eq!(
            format_datetime(noon, AppLocale::Es, "UTC", AppTimeFormat::H12),
            "5/3/24, 12:05 p. m."
        );
    }

    #[test]
    fn datetime_converts_timezone_and_falls_back_to_utc_when_invalid() {
        let instant = Utc.with_ymd_and_hms(2024, 3, 5, 2, 30, 0).unwrap();

        assert_eq!(
            format_datetime(
                instant,
                AppLocale::En,
                "America/Argentina/Buenos_Aires",
                AppTimeFormat::H23,
            ),
            "3/4/24, 23:30"
        );
        assert_eq!(
            format_datetime(
                instant,
                AppLocale::Es,
                "America/Argentina/Buenos_Aires",
                AppTimeFormat::H12,
            ),
            "4/3/24, 11:30 p. m."
        );
        assert_eq!(
            format_datetime(instant, AppLocale::En, "Not/A_Zone", AppTimeFormat::H23),
            "3/5/24, 02:30"
        );
    }

    #[test]
    fn calendar_date_matches_locale_month_abbreviations() {
        let date = NaiveDate::from_ymd_opt(2026, 4, 15).unwrap();
        assert_eq!(format_date(date, AppLocale::En), "Apr 15, 2026");
        assert_eq!(format_date(date, AppLocale::Es), "15 de abr de 2026");

        let september = NaiveDate::from_ymd_opt(2026, 9, 5).unwrap();
        assert_eq!(format_date(september, AppLocale::En), "Sep 5, 2026");
        assert_eq!(format_date(september, AppLocale::Es), "5 de sept de 2026");
    }
}
