//! WP-M02 — subscription repo. Subscriptions LWW on their composite key.

use chrono::{DateTime, Utc};
use mesh_domain::{AgentId, ChannelId};
use turso::params::Params;
use turso::Value;

use crate::open::{apply_lww, MeshStore};
use crate::{convert, StoreError};

pub(crate) const SUB_UPSERT: &str = r#"
INSERT INTO subscriptions (agent_id, channel_id, subscribed_at, deleted, updated_at, updated_by)
VALUES (?1, ?2, ?3, ?4, ?5, ?6)
ON CONFLICT(agent_id, channel_id) DO UPDATE SET
  subscribed_at = excluded.subscribed_at,
  deleted = excluded.deleted,
  updated_at = excluded.updated_at,
  updated_by = excluded.updated_by
WHERE subscriptions.updated_at < excluded.updated_at
   OR (subscriptions.updated_at = excluded.updated_at AND subscriptions.updated_by < excluded.updated_by)
"#;

/// Parameter tuple for a subscription upsert.
pub(crate) fn sub_params(
    agent: &AgentId,
    channel: &ChannelId,
    subscribed_at: DateTime<Utc>,
    deleted: bool,
    updated_at: DateTime<Utc>,
    updated_by: &str,
) -> Vec<Value> {
    vec![
        convert::txt(agent.as_str()),
        convert::txt(channel.as_str()),
        convert::ts(subscribed_at),
        convert::boolean(deleted),
        convert::ts(updated_at),
        convert::txt(updated_by),
    ]
}

impl MeshStore {
    /// Local subscribe (idempotent, LWW). Returns true if the row changed.
    pub async fn apply_local_subscription(
        &self,
        agent: &AgentId,
        ch: &ChannelId,
    ) -> Result<bool, StoreError> {
        let now = Utc::now();
        let entity_id = format!("{}:{}", agent.as_str(), ch.as_str());
        let payload = serde_json::json!({
            "agent_id": agent.as_str(),
            "channel_id": ch.as_str(),
            "subscribed_at": now,
            "deleted": false,
        });
        apply_lww(
            &self.lock().await,
            SUB_UPSERT,
            sub_params(agent, ch, now, false, now, self.node_id.as_str()),
            self.local_op("subscription", &entity_id, "upsert", payload, now),
        )
        .await
    }

    /// Agent ids subscribed to a channel (by channel id). Excludes deleted subs.
    pub async fn subscribers(&self, channel: &str) -> Result<Vec<AgentId>, StoreError> {
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                "SELECT agent_id FROM subscriptions WHERE channel_id = ?1 AND deleted = 0",
                Params::Positional(vec![convert::txt(channel)]),
            )
            .await
            .map_err(StoreError::db)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(StoreError::db)? {
            out.push(convert::subscription_agent(&row)?);
        }
        Ok(out)
    }
}
