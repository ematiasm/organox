//! Single integration-test binary for every test module except `config`.
//!
//! `tests/config.rs` stays its own `[[test]]` target because it mutates
//! process-global environment variables; running it beside `#[sqlx::test]`
//! in one process would race with `DATABASE_URL` reads. Every other test file
//! is declared here instead of being discovered as its own crate, so Cargo
//! compiles and links one integration binary rather than one per file.
//! `autotests = false` in `Cargo.toml` makes these explicit targets the only
//! test targets; `tests/e2e_workflow.rs` guards that no test file is orphaned.

mod common;

mod account_operations;
mod account_reads;
mod auth;
mod business_profile;
mod catalog;
mod contracts;
mod credit_notes;
mod customer_accounts;
mod customers;
mod db_invariants;
mod debit_notes;
mod debit_notes_pricing;
mod deploy;
mod e2e_workflow;
mod expense_categories;
mod expenses;
mod expenses_schema;
mod health;
mod http_errors;
mod http_limits;
mod ledger_aggregate_precision;
mod ledger_double_entry;
mod openapi;
mod payments;
mod payroll_payments;
mod payroll_payments_shared;
mod payroll_profiles;
mod payroll_schema;
mod payroll_settlements;
mod pdf_commercial;
mod pdf_debit_notes;
mod pdf_payroll;
mod pdf_sales;
mod pdf_treasury_expenses;
mod purchase_cost_updates;
mod purchase_orders;
mod purchase_orders_schema;
mod purchase_returns;
mod purchases;
mod ratelimit;
mod receipts;
mod reversal_reads;
mod reversals_credit_notes;
mod reversals_ledger;
mod reversals_payments;
mod reversals_purchase_returns;
mod sales;
mod schema_baseline;
mod security;
mod settings;
mod stock_adjustments;
mod supplier_accounts;
mod supplier_accounts_ledger;
mod supplier_costs;
mod suppliers;
