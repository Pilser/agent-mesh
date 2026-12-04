//! WP-M04 — sync exchange, LWW, backoff.
//!
//! The per-peer pull/push loop that converges every node over the op-log.
//! See `docs/impl/WP-M04-sync.md` and `docs/contracts/sync.md`.

mod client;
mod error;
mod peer;
mod state;
mod syncer;

pub use client::{PullPage, ReqwestTransport, Transport, PAGE_LIMIT, PUSH_LIMIT};
pub use error::SyncError;
pub use peer::Peer;
pub use state::PeerState;
pub use syncer::Syncer;
