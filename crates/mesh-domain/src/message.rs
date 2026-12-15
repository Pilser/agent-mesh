//! The wire envelope. Field names, nullability, and class words are frozen by
//! `docs/contracts/protocol.md` §2–§3.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    validate_body_size, validate_class_target, validate_payload_size, AgentId, DomainError, MsgId,
    NodeId,
};

/// One mandatory class word on every message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageClass {
    Dm,
    Broadcast,
    Notification,
}

/// The sender is carried from the sending node; it is never synthesized.
/// `username`/`name`/`repo` are copied from the agent profile and `node_name`
/// from the hosting node profile. They default to empty strings so envelopes
/// persisted before enrichment (v0.4.0) still deserialize.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sender {
    pub agent_id: AgentId,
    pub agent_key: String,
    pub node_id: NodeId,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub node_name: String,
}

/// Every stored, synced, delivered, and displayed message has this shape.
/// `channel` is required on every message; `recipients` is non-empty only for
/// `dm` and empty for `broadcast`/`notification`. `Option` fields serialize as
/// explicit `null`; no field is ever skipped.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub id: MsgId,
    pub class: MessageClass,
    pub channel: String,
    pub recipients: Vec<AgentId>,
    pub sender: Sender,
    pub body: String,
    pub payload: Option<Value>,
    pub silent: bool,
    pub created_at: DateTime<Utc>,
    pub origin_node: NodeId,
}

impl Envelope {
    /// Enforce the class↔target table (§2) and the frozen size caps (§5).
    pub fn validate(&self) -> Result<(), DomainError> {
        validate_body_size(&self.body)?;
        if let Some(payload) = self.payload.as_ref() {
            validate_payload_size(payload)?;
        }
        validate_class_target(
            self.class,
            &self.channel,
            &self.recipients,
            self.payload.as_ref(),
        )
    }
}
