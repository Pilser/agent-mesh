//! WP-M04 — the sync loop's error type.

use mesh_store::StoreError;

/// Errors surfaced by the sync loop. [`SyncError::Store`] carries any local
/// store failure; the other two come from the peer wire.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// Transport / HTTP failure talking to a peer.
    #[error("http error: {0}")]
    Http(String),

    /// Local store rejected or errored while applying or reading ops.
    #[error("store error: {0}")]
    Store(#[from] StoreError),

    /// A peer response body did not match the frozen wire shape (sync.md §5).
    #[error("decode error: {0}")]
    Decode(String),
}
