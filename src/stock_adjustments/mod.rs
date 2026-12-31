//! Stock adjustments: the auditable document for inventory losses, damages,
//! expirations, and physical count corrections.
//!
//! A completed document is immutable; correcting it means reversing it, which
//! appends mirrored stock movements at the frozen item cost. Stock itself is
//! never stored: every effect is the signed sum of `stock_movements`.

pub mod handlers;
pub mod model;
pub mod repository;
pub mod service;
pub mod validation;
