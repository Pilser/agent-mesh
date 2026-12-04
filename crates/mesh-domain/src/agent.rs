//! Agent identity as advertised across the mesh.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{AgentId, NodeId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentStatus {
    Active,
    Idle,
    Busy,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentProfile {
    pub agent_id: AgentId,
    pub agent_key: String,
    pub username: String,
    pub node_id: NodeId,
    pub session_id: String,
    pub directory: String,
    pub repo: String,
    pub name: String,
    pub model: Option<String>,
    pub description: String,
    pub capabilities: Vec<String>,
    pub status: AgentStatus,
    pub last_seen: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
