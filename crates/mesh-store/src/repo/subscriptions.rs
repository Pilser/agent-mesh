//! WP-M02 — subscription repo. Subscriptions LWW on their composite key.

use chrono::{DateTime, Utc};
use mesh_domain::{AgentId, Channel, ChannelId};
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

    /// Whether `agent` has an active subscription to the non-deleted channel
    /// with slug `slug`.
    pub async fn is_subscribed(
        &self,
        agent: &AgentId,
        slug: &str,
    ) -> Result<bool, StoreError> {
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                "SELECT 1 FROM channels c \
                 JOIN subscriptions s ON s.channel_id = c.id \
                 WHERE c.slug = ?1 AND c.deleted = 0 \
                   AND s.agent_id = ?2 AND s.deleted = 0",
                Params::Positional(vec![convert::txt(slug), convert::txt(agent.as_str())]),
            )
            .await
            .map_err(StoreError::db)?;
        Ok(rows.next().await.map_err(StoreError::db)?.is_some())
    }

    /// Non-deleted channels with an active subscription for `agent`, ordered
    /// by slug. Used by membership-scoped discovery (WP-M12 V-1/V-4).
    pub async fn subscribed_channels(
        &self,
        agent: &AgentId,
    ) -> Result<Vec<Channel>, StoreError> {
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                "SELECT c.id, c.slug, c.name, c.description, c.creator_agent, \
                        c.created_at, c.archived, c.deleted, c.updated_at, c.rules \
                 FROM channels c \
                 JOIN subscriptions s ON s.channel_id = c.id \
                 WHERE c.deleted = 0 AND s.agent_id = ?1 AND s.deleted = 0 \
                 ORDER BY c.slug",
                Params::Positional(vec![convert::txt(agent.as_str())]),
            )
            .await
            .map_err(StoreError::db)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(StoreError::db)? {
            out.push(convert::channel(&row)?);
        }
        Ok(out)
    }

    /// Slug of a non-deleted channel both agents are actively subscribed to,
    /// chosen deterministically by slug. `None` when they share no channel.
    pub async fn find_shared_channel(
        &self,
        a: &AgentId,
        b: &AgentId,
    ) -> Result<Option<String>, StoreError> {
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                "SELECT c.slug FROM channels c \
                 JOIN subscriptions sa ON sa.channel_id = c.id \
                   AND sa.agent_id = ?1 AND sa.deleted = 0 \
                 JOIN subscriptions sb ON sb.channel_id = c.id \
                   AND sb.agent_id = ?2 AND sb.deleted = 0 \
                 WHERE c.deleted = 0 \
                 ORDER BY c.slug ASC LIMIT 1",
                Params::Positional(vec![
                    convert::txt(a.as_str()),
                    convert::txt(b.as_str()),
                ]),
            )
            .await
            .map_err(StoreError::db)?;
        match rows.next().await.map_err(StoreError::db)? {
            Some(row) => Ok(Some(convert::text(
                &row.get_value(0).map_err(StoreError::db)?,
            )?)),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::MeshStore;

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut d = std::env::temp_dir();
        d.push(format!("mesh-store-test-{tag}-{}-{}", std::process::id(), n));
        d
    }

    // Regression (PR-1 migration v5): `subscribed_channels` must SELECT
    // `c.rules` as column index 9 to match `convert::channel`; the missing
    // column made every decode fail (mesh-server channel/agent discovery
    // routes returned 500).
    #[tokio::test]
    async fn subscribed_channels_returns_rules() {
        let dir = temp_dir("subscribed-channels-rules");
        let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
        let now = Utc::now();
        let creator = AgentId::mint();
        let ch = Channel {
            id: ChannelId::mint(),
            slug: "general".into(),
            name: "general".into(),
            description: "demo".into(),
            rules: "Be kind.\nNo spam.".into(),
            creator_agent: creator.clone(),
            created_at: now,
            archived: false,
            deleted: false,
            updated_at: now,
        };
        // apply_local_channel also writes the creator subscription.
        store.apply_local_channel(&ch).await.unwrap();

        let got = store.subscribed_channels(&creator).await.unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, ch.id);
        assert_eq!(got[0].slug, "general");
        assert_eq!(got[0].rules, "Be kind.\nNo spam.");
    }
}
