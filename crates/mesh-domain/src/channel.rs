//! Channel metadata. The slug is validated, never rewritten.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{AgentId, ChannelId};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    pub id: ChannelId,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub creator_agent: AgentId,
    pub created_at: DateTime<Utc>,
    pub archived: bool,
    pub deleted: bool,
    pub updated_at: DateTime<Utc>,
}
