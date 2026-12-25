//! Operating expenses module: categories, documents, payments, and outflows
//! summary. Expenses are separate from merchandise purchases.

pub mod handlers;
pub mod model;
pub mod repository;
pub mod service;
pub mod validation;

pub use model::ExpenseCategory;
