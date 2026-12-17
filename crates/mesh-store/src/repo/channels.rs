//! WP-M02 — channel repo. LWW upsert + op append. A channel create also writes
//! the creator subscription (same logical change), so a channel never exists
//! without its creator subscribed — this is the correlation rule from
//! `docs/contracts/protocol.md` §4.

use mesh_domain::Channel;
use turso::params::Params;
use turso::Value;

use crate::open::{apply_lww, MeshStore};
use crate::repo::subscriptions::{sub_params, SUB_UPSERT};
use crate::{convert, StoreError};

pub(crate) const CHANNEL_UPSERT: &str = r#"
INSERT INTO channels (id, slug, name, description, creator_agent, created_at,
                      archived, deleted, updated_at, updated_by, rules)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
ON CONFLICT(id) DO UPDATE SET
  slug = excluded.slug,
  name = excluded.name,
  description = excluded.description,
  creator_agent = excluded.creator_agent,
  created_at = excluded.created_at,
  archived = excluded.archived,
  deleted = excluded.deleted,
  updated_at = excluded.updated_at,
  updated_by = excluded.updated_by,
  rules = excluded.rules
WHERE channels.updated_at < excluded.updated_at
   OR (channels.updated_at = excluded.updated_at AND channels.updated_by < excluded.updated_by)
"#;

const CHANNEL_SELECT: &str = r#"
SELECT id, slug, name, description, creator_agent, created_at, archived, deleted, updated_at, rules
FROM channels
"#;

pub(crate) fn channel_params(c: &Channel, node_id: &str) -> Vec<Value> {
    vec![
        convert::txt(c.id.as_str()),
        convert::txt(&c.slug),
        convert::txt(&c.name),
        convert::txt(&c.description),
        convert::txt(c.creator_agent.as_str()),
        convert::ts(c.created_at),
        convert::boolean(c.archived),
        convert::boolean(c.deleted),
        convert::ts(c.updated_at),
        convert::txt(node_id),
        convert::txt(&c.rules),
    ]
}

impl MeshStore {
    /// Local channel upsert. Also writes the creator subscription, idempotent.
    pub async fn apply_local_channel(&self, c: &Channel) -> Result<bool, StoreError> {
        let payload = serde_json::to_value(c)?;
        let changed = apply_lww(
            &self.lock().await,
            CHANNEL_UPSERT,
            channel_params(c, self.node_id.as_str()),
            self.local_op("channel", c.id.as_str(), "upsert", payload, c.updated_at),
        )
        .await?;

        // Creator subscription: same logical change. Idempotent; heals a
        // channel that lost its creator sub to a crash.
        let sub_payload = serde_json::json!({
            "agent_id": c.creator_agent.as_str(),
            "channel_id": c.id.as_str(),
            "subscribed_at": c.created_at,
            "deleted": false,
        });
        let entity_id = format!("{}:{}", c.creator_agent.as_str(), c.id.as_str());
        apply_lww(
            &self.lock().await,
            SUB_UPSERT,
            sub_params(&c.creator_agent, &c.id, c.created_at, false, c.updated_at, self.node_id.as_str()),
            self.local_op("subscription", &entity_id, "upsert", sub_payload, c.updated_at),
        )
        .await?;

        Ok(changed)
    }

    pub async fn channel_by_slug(&self, slug: &str) -> Result<Option<Channel>, StoreError> {
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                &format!("{CHANNEL_SELECT} WHERE slug = ?1 AND deleted = 0"),
                Params::Positional(vec![convert::txt(slug)]),
            )
            .await
            .map_err(StoreError::db)?;
        match rows.next().await.map_err(StoreError::db)? {
            Some(row) => Ok(Some(convert::channel(&row)?)),
            None => Ok(None),
        }
    }

    pub async fn list_channels(&self) -> Result<Vec<Channel>, StoreError> {
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                &format!("{CHANNEL_SELECT} WHERE deleted = 0 ORDER BY slug"),
                (),
            )
            .await
            .map_err(StoreError::db)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(StoreError::db)? {
            out.push(convert::channel(&row)?);
        }
        Ok(out)
    }
}
