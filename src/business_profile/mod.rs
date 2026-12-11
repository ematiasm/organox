//! Store business profile (identity, contact and bank data).
//!
//! Single-tenant profile persisted in the singleton `business_profile` table.
//! Unlike general settings, every field here is owner-only to read and write:
//! the bank details must never leak to manager accounts through a shared
//! settings payload.

pub mod handlers;
pub mod model;
pub mod repository;
pub mod service;
