//! Domain errors shared by every crate in the mesh.

use thiserror::Error;

/// Everything that can go wrong while validating or decoding a domain value.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DomainError {
    #[error("invalid slug: {0}")]
    InvalidSlug(String),

    #[error("{what} too large: {limit} byte limit exceeded")]
    TooLarge { what: String, limit: usize },

    #[error("invalid target for message class: {0}")]
    InvalidTarget(String),

    #[error("invalid agent key: {0}")]
    InvalidKey(String),

    #[error("decode error: {0}")]
    Decode(String),
}
