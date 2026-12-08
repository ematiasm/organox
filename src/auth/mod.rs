//! Authentication and authorization.
//!
//! Layers, from the inside out:
//!   model      domain types (User, Role, ActorRef, PasswordHash)
//!   validation input rules (username, display_name, optional email, password length)
//!   password   argon2id hashing
//!   token      session tokens and their hashes
//!   repository SQL. The only place with queries
//!   service    use cases and policy
//!   cleanup    periodic purge of expired sessions and stale login attempts
//!   extract    `AuthUser`: the only way to identify the actor
//!   handlers   HTTP: DTOs and error translation

pub mod cleanup;
pub mod extract;
pub mod handlers;
pub mod model;
pub mod password;
pub mod repository;
pub mod service;
pub mod token;
pub mod validation;

pub use extract::AuthUser;
pub use model::{ActorRef, Role, User};
pub use token::SessionToken;
