//! WP-M01 — domain types.
//!
//! Pure types only: ids, the envelope, message classes, channels, agents, and
//! validation. No I/O, no SQL, no HTTP. See `docs/impl/WP-M01-domain.md`.

mod agent;
mod channel;
mod delivery;
mod error;
mod ids;
mod message;
mod node;
mod validation;

#[cfg(test)]
mod tests;

pub use agent::{AgentProfile, AgentStatus};
pub use channel::Channel;
pub use delivery::DeliveryState;
pub use error::DomainError;
pub use ids::{AgentId, ChannelId, MsgId, NodeId, OpId, SessionId};
pub use message::{Envelope, MessageClass, Sender};
pub use node::NodeProfile;
pub use validation::{
    agent_key, derive_username, slug, validate_agent_key, validate_body_size, validate_class_target,
    validate_payload_size, validate_slug, validate_username,
};
