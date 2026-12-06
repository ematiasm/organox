//! General store settings (business timezone and default locale).
//!
//! Single-tenant configuration persisted in the singleton `app_settings` table.
//! Any authenticated user can read settings so the frontend formats dates and
//! applies the store default locale; only `owner` can modify them.

pub mod handlers;
pub mod model;
pub mod repository;
pub mod service;
