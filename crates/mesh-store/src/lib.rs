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
pub use repo::identity::{ResolvedAgent, ResolvedAgentKind};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_channel_rules;
#[cfg(test)]
mod tests_derivation;
#[cfg(test)]
mod tests_legacy_ops;
#[cfg(test)]
mod tests_migration;
#[cfg(test)]
mod tests_retry;
#[cfg(test)]
mod tests_visibility;
