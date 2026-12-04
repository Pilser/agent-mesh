//! WP-M02 — Turso replica + op-log.
//!
//! The node's local mesh state: agents, channels, subscriptions, messages, the
//! op-log that syncs them, and local-only delivery intents. See
//! `docs/impl/WP-M02-store.md`.

mod convert;
mod error;
mod migrate;
mod open;
mod repo;
mod schema;

pub use error::StoreError;
pub use open::{DeliveryRow, MeshStore, MsgFilter, OpRow};

#[cfg(test)]
mod tests;
