//! Debit notes: append-only price updates for unpaid customer sales.
//!
//! The pricing module owns the pure proportional revaluation math and the
//! read-only preview loaders backed by the live ledger and catalog. The
//! repository and service modules emit and reverse the numbered documents.

pub mod handlers;
pub mod model;
pub mod pricing;
pub mod repository;
pub mod service;
