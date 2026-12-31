//! Public account management, Google OIDC login, temporary 24h guest
//! sessions, Ed25519 API key minting and deposits for Xynthex (ADR 0019), and
//! the access to its admin panel (ADR 0033).

pub mod admin;
pub mod admin_changes;
pub mod admin_db;
mod admin_venue;
pub mod db;
pub mod openapi;
pub mod server;
