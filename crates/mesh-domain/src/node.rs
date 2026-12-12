//! Node profile as advertised across the mesh (WP-M09).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::NodeId;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeProfile {
    pub node_id: NodeId,
    pub name: String,
    pub description: String,
    pub hostname: String,
    pub os_user: String,
    pub updated_at: DateTime<Utc>,
}
