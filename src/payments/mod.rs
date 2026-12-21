//! Payments: wallets, payment methods, and the ledger that connects them.
//!
//! Three tables, one idea: money has a place, and every movement says which
//! place it hit. Methods are configuration, wallets are destinations, and the
//! movement is the fact.

pub mod handlers;
pub mod model;
pub mod operational;
pub mod operational_reads;
pub mod repository;
pub mod reversals;
pub mod service;

pub use operational::{
    MAX_REFERENCE_NUMBER_LEN, MAX_TENDER_NOTE_LEN, NewOperationalPayment, NewPaymentTender,
    OperationalPaymentError, OperationalPaymentKind, ParsePaymentEnumError, PaymentDirection,
    PaymentTextError, RecordedOperationalPayment, RecordedPaymentTender,
    insert_operational_payment, normalize_reference_number, normalize_tender_note,
};
