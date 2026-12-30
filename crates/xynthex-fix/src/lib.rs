//! The FIX 4.4 order entry edge (`docs/design/gateway.md` 12; XM4-10:
//! sessions).
//!
//! - [`FixEdge`] holds the IronFix [`AcceptorRegistry`] with a
//!   [`SessionLookup`] that maps a CompID pair to its declared account
//!   ([`CompIdLookup`]), and runs one connection task per accepted socket
//!   ([`FixEdge::serve_connection`]) behind its own accept loop
//!   ([`FixEdge::run`]), which enforces `max_connections`.
//! - [`FixApp`] is the IronFix [`Application`]. Its `from_admin` checks a
//!   Logon (12.3): `141 = Y`, `MsgSeqNum` 1 and `HeartBtInt` in the
//!   engine's bounds before anything else; then `Username (553)` as the
//!   account and `Password (554)` against the account's secret through
//!   [`Credentials::authenticate`]; then the registry's logon, which pushes
//!   `SessionOpen`, and the wait for its pairing (bounded by `open_wait`).
//!   Only then is the Logon acknowledged. A refusal is answered by a
//!   `Logout` whose `Text (58)` is the S1 name, and nothing is pushed for
//!   a refusal before the registry's logon.
//! - Close, keyed by connection (12.3, review H2): the connection task owns
//!   a task-local context in which `from_admin` stores the accepted
//!   session. The task pushes at most one `SessionClose`: after
//!   `serve_stream` fails, only if the context holds an accepted open
//!   (`Disconnect`); after `wait_closed()`, with the reason mapped from
//!   `close_reason()`. `on_session_closed` never pushes.
//!
//! No `MessageStore` is attached: every connection starts at 1/1. No
//! credential reaches a record, the manifest or `diag/`: the proof of
//! authentication carries the account only.
//!
//! [`AcceptorRegistry`]: ironfix_engine::AcceptorRegistry
//! [`SessionLookup`]: ironfix_engine::SessionLookup
//! [`Application`]: ironfix_engine::Application
//! [`Credentials::authenticate`]: xynthex_gateway::auth::Credentials::authenticate

mod app;
pub mod definitions;
mod dictionary;
mod edge;
pub mod inbound;
pub mod numbers;
pub mod outbound;
mod pace;
mod unused;

pub use app::{Definitions, FixApp, Listing, ViewSource, close_reason_of};
pub use dictionary::{
    ACCOUNT_REPORT_REQ_ID, ACCOUNT_SEQ, CANCEL_ON_DISCONNECT, CASH_DECIMALS, DICTIONARY_XML,
    OCO_GROUP, OWNER_SESSION, TRIGGER_DIRECTION, TRIGGER_SOURCE, XYZ_QUANTUM, to_quickfix_xml,
    xynthex_fix44,
};
pub use edge::{
    CompIdLookup, ConnectionEnd, DEFAULT_MAX_HEARTBEAT_SECS, FixConfig, FixEdge, FixError, Listen,
};
