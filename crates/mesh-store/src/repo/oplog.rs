//! WP-M02 — replication: applying remote ops (dedup + LWW) and reading the op
//! log. Remote applies persist the *received* op row verbatim only when they
//! win LWW; they never re-mint an op.

use chrono::{DateTime, Utc};
use mesh_domain::{AgentId, AgentProfile, Channel, ChannelId, Envelope, OpId};
use serde::Deserialize;
use turso::params::Params;
use turso::{Connection, Value};

use crate::open::{op_insert, remote_apply, MeshStore, OpRow, OPLOG_INSERT};
use crate::repo::agents::{agent_params, AGENT_UPSERT};
use crate::repo::channels::{channel_params, CHANNEL_UPSERT};
use crate::repo::messages::{message_params, MESSAGE_INSERT};
use crate::repo::subscriptions::{sub_params, SUB_UPSERT};
use crate::{convert, StoreError};

const TOMBSTONE_UPSERT: &str = r#"
INSERT INTO tombstones (entity, entity_id, deleted_at, updated_at)
VALUES (?1, ?2, ?3, ?4)
ON CONFLICT(entity, entity_id) DO UPDATE SET
  deleted_at = excluded.deleted_at,
  updated_at = excluded.updated_at
WHERE tombstones.updated_at < excluded.updated_at
"#;

const DELETE_AGENT: &str = r#"
UPDATE agents SET deleted = 1, updated_at = ?2, updated_by = ?3
WHERE agent_id = ?1 AND updated_at < ?2
"#;

const DELETE_CHANNEL: &str = r#"
UPDATE channels SET deleted = 1, updated_at = ?2, updated_by = ?3
WHERE id = ?1 AND updated_at < ?2
"#;

const REDACT_MESSAGE: &str = r#"
UPDATE messages SET redacted = 1, body = NULL
WHERE id = ?1 AND redacted = 0
"#;

#[derive(Deserialize)]
struct RemoteSub {
    agent_id: AgentId,
    channel_id: ChannelId,
    subscribed_at: DateTime<Utc>,
    deleted: bool,
}

impl MeshStore {
    /// Apply an op received from a peer.
    ///
    /// Returns false when the op is already known (dedup by `op_id`) or when
    /// LWW loses. No op is logged in either case.
    pub async fn apply_remote_op(&self, op: &OpRow) -> Result<bool, StoreError> {
        let guard = self.lock().await;
        let conn = &guard;

        // Idempotency: skip if this op_id was already applied.
        let mut dup = conn
            .query(
                "SELECT 1 FROM op_log WHERE op_id = ?1",
                Params::Positional(vec![convert::txt(op.op_id.as_str())]),
            )
            .await
            .map_err(StoreError::db)?;
        if dup.next().await.map_err(StoreError::db)?.is_some() {
            return Ok(false);
        }

        match op.entity.as_str() {
            "agent" => {
                let p: AgentProfile = serde_json::from_value(op.payload.clone())?;
                remote_apply(conn, AGENT_UPSERT, agent_params(&p, op.node_id.as_str()), op).await
            }
            "channel" => {
                let c: Channel = serde_json::from_value(op.payload.clone())?;
                remote_apply(conn, CHANNEL_UPSERT, channel_params(&c, op.node_id.as_str()), op).await
            }
            "subscription" => {
                let s: RemoteSub = serde_json::from_value(op.payload.clone())?;
                remote_apply(
                    conn,
                    SUB_UPSERT,
                    sub_params(
                        &s.agent_id,
                        &s.channel_id,
                        s.subscribed_at,
                        s.deleted,
                        op.updated_at,
                        op.node_id.as_str(),
                    ),
                    op,
                )
                .await
            }
            "message" => {
                let e: Envelope = serde_json::from_value(op.payload.clone())?;
                remote_apply(conn, MESSAGE_INSERT, message_params(&e, op.node_id.as_str())?, op).await
            }
            "tombstone" => self.apply_remote_tombstone(conn, op).await,
            other => Err(StoreError::Unsupported(format!("entity {other}"))),
        }
    }

    async fn apply_remote_tombstone(
        &self,
        conn: &tokio::sync::MutexGuard<'_, Connection>,
        op: &OpRow,
    ) -> Result<bool, StoreError> {
        let entity = payload_str(&op.payload, "entity");
        let entity_id = payload_str(&op.payload, "entity_id");
        let deleted_at = payload_ts(&op.payload, "deleted_at")?;

        let sql = match entity.as_str() {
            "agent" => DELETE_AGENT,
            "channel" => DELETE_CHANNEL,
            "message" => REDACT_MESSAGE,
            _ => return Err(StoreError::Unsupported(format!("entity {entity}"))),
        };
        let params = match entity.as_str() {
            "message" => vec![convert::txt(&entity_id)],
            _ => vec![
                convert::txt(&entity_id),
                convert::ts(deleted_at),
                convert::txt(op.node_id.as_str()),
            ],
        };

        let n = conn
            .execute(sql, Params::Positional(params))
            .await
            .map_err(StoreError::db)?;
        if n == 0 {
            return Ok(false);
        }
        conn.execute(
            TOMBSTONE_UPSERT,
            Params::Positional(vec![
                convert::txt(&entity),
                convert::txt(&entity_id),
                convert::ts(deleted_at),
                convert::ts(deleted_at),
            ]),
        )
        .await
        .map_err(StoreError::db)?;
        conn.execute(
            OPLOG_INSERT,
            Params::Positional(op_insert(
                &op.op_id,
                &op.node_id,
                &op.entity,
                &op.entity_id,
                &op.op,
                &op.payload.to_string(),
                op.updated_at,
            )),
        )
        .await
        .map_err(StoreError::db)?;
        Ok(true)
    }

    /// Read ops strictly newer than `since` (exclusive), ascending by `op_id`.
    pub async fn ops_since(
        &self,
        since: Option<&OpId>,
        limit: usize,
    ) -> Result<Vec<OpRow>, StoreError> {
        let since_v = match since {
            Some(s) => convert::txt(s.as_str()),
            None => Value::Null,
        };
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                "SELECT op_id, node_id, entity, entity_id, op, payload, updated_at \
                 FROM op_log \
                 WHERE (?1 IS NULL OR op_id > ?1) \
                 ORDER BY op_id ASC LIMIT ?2",
                Params::Positional(vec![since_v, convert::int(limit as i64)]),
            )
            .await
            .map_err(StoreError::db)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(StoreError::db)? {
            out.push(convert::op_row(&row)?);
        }
        Ok(out)
    }

    /// Tombstone an entity (local delete). Returns false if LWW lost or the
    /// entity was already deleted.
    pub async fn tombstone(
        &self,
        entity: &str,
        id: &str,
        deleted_at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let guard = self.lock().await;
        let conn = &guard;

        let (sql, params) = match entity {
            "agent" => (
                DELETE_AGENT,
                vec![
                    convert::txt(id),
                    convert::ts(deleted_at),
                    convert::txt(self.node_id.as_str()),
                ],
            ),
            "channel" => (
                DELETE_CHANNEL,
                vec![
                    convert::txt(id),
                    convert::ts(deleted_at),
                    convert::txt(self.node_id.as_str()),
                ],
            ),
            "message" => (REDACT_MESSAGE, vec![convert::txt(id)]),
            _ => return Err(StoreError::Unsupported(format!("entity {entity}"))),
        };

        let n = conn
            .execute(sql, Params::Positional(params))
            .await
            .map_err(StoreError::db)?;
        if n == 0 {
            return Ok(false);
        }
        conn.execute(
            TOMBSTONE_UPSERT,
            Params::Positional(vec![
                convert::txt(entity),
                convert::txt(id),
                convert::ts(deleted_at),
                convert::ts(deleted_at),
            ]),
        )
        .await
        .map_err(StoreError::db)?;

        let payload = serde_json::json!({
            "entity": entity,
            "entity_id": id,
            "deleted_at": deleted_at,
        });
        let op_word = if entity == "message" { "redact" } else { "delete" };
        conn.execute(
            OPLOG_INSERT,
            Params::Positional(self.local_op("tombstone", id, op_word, payload, deleted_at)),
        )
        .await
        .map_err(StoreError::db)?;
        Ok(true)
    }
}

fn payload_str(value: &serde_json::Value, key: &str) -> String {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
}

fn payload_ts(value: &serde_json::Value, key: &str) -> Result<DateTime<Utc>, StoreError> {
    let raw = payload_str(value, key);
    DateTime::parse_from_rfc3339(&raw)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| StoreError::Decode(format!("bad tombstone {key}: {raw:?}: {e}")))
}
