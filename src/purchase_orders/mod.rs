//! Purchase orders (Pedidos): generated drafts pending confirmation and 1:1
//! conversion to purchases.

pub mod handlers;
pub mod model;
pub mod repository;
pub mod service;

pub use model::{PurchaseOrder, PurchaseOrderStatus, SupplierResolutionReason};
