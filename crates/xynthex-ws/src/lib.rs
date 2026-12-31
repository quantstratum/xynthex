//! The WS and REST edge of the gateway (X-M4 plan XM4-14;
//! `docs/design/gateway.md` 13.2 to 13.4, 13.7, 13.8.1 to 13.8.3): market
//! data subscriptions with snapshots and sequenced deltas, and queries,
//! served from the hub's released feed views.
//!
//! An edge crate (plan section 2, edge rules 1 to 5): it brings its own
//! runtime (tokio) and HTTP and WS stack (axum), reads the hub through its
//! request inbox and the connections' bounded outbound queues, and pushes
//! nothing to ingress: a subscription or a query is edge state (D6), so a
//! run's hashes are the same with any number of subscribers (I13, I23).
//! Order entry and account views over WS are XM4-15.

pub mod account;
pub mod config;
pub mod economics;
pub mod fills_history;
pub mod funding;
pub mod greeks;
pub mod limits;
pub mod openapi;
pub mod order_conn;
pub mod orders;
pub mod reasons;
pub mod render;
pub mod server;
pub mod session;
pub mod status;
pub mod venue_state;
pub mod view;
pub mod wire;
pub mod wire_orders;

pub use config::{RestOrders, Role, Tokens, WsConfig};
pub use funding::FundingTerms;
pub use server::{
    HubPort, OrderPort, RosterRefused, RunControl, RunControlRefused, StartError, WsServer,
};
pub use session::{Action, RunInfo, Session, SessionConfig};
pub use status::{Phase, RunClock, RunState, RunView};
