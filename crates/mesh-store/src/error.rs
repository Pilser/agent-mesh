//! WP-M02 — typed errors.
//!
//! No `turso::` type escapes this crate: driver errors are flattened to a
//! string at the boundary so every public signature stays driver-agnostic.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    /// A driver/statement failure. The driver's type is deliberately not
    /// exposed in this variant so no `turso::` type enters a public signature.
    #[error("database error: {0}")]
    Db(String),

    /// The single connection guard could not be acquired.
    #[error("store connection lock unavailable")]
    Lock,

    /// A stored row could not be decoded into a domain type.
    #[error("decode error: {0}")]
    Decode(String),

    /// A JSON payload could not be encoded or decoded.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    /// I/O failure while opening or healing the database file.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// A replication op named an entity or operation this version cannot apply.
    #[error("unsupported entity/op: {0}")]
    Unsupported(String),

    /// A uniqueness/identity conflict (e.g. username or session already taken).
    #[error("conflict: {0}")]
    Conflict(String),

    /// A row that should exist after a write was not found on re-read.
    #[error("not found: {0}")]
    NotFound(String),
}

impl StoreError {
    pub(crate) fn db(e: impl std::fmt::Display) -> Self {
        Self::Db(e.to_string())
    }
}
