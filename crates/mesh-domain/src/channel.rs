//! Channel metadata (WP-M12: every message belongs to a channel). The slug is
//! validated, never rewritten.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{AgentId, ChannelId};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    pub id: ChannelId,
    pub slug: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub rules: String,
    pub creator_agent: AgentId,
    pub created_at: DateTime<Utc>,
    pub archived: bool,
    pub deleted: bool,
    pub updated_at: DateTime<Utc>,
}
