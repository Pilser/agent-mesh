//! WP-M02 — replication: applying remote ops (dedup + LWW) and reading the op
//! log. Remote applies persist the *received* op row verbatim only when they
//! win LWW; they never re-mint an op.

use chrono::{DateTime, Utc};
use mesh_domain::{AgentId, AgentProfile, Channel, ChannelId, Envelope, NodeProfile, OpId};
use serde::Deserialize;
use turso::params::Params;
use turso::{Connection, Value};

use crate::open::{op_insert, remote_apply, MeshStore, OpRow, OPLOG_INSERT};
use crate::repo::agents::{agent_params, AGENT_UPSERT};
use crate::repo::channels::{channel_params, CHANNEL_UPSERT};
use crate::repo::nodes::{node_params, NODE_UPSERT};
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

const DELETE_NODE: &str = r#"
UPDATE nodes SET deleted = 1, updated_at = ?2, updated_by = ?3
WHERE node_id = ?1 AND updated_at < ?2
"#;

const REDACT_MESSAGE: &str = r#"
UPDATE messages SET redacted = 1, body = NULL
WHERE id = ?1 AND redacted = 0
"#;

/// Remote (LWW-guarded) upsert of one username row. `created_at` is set once
/// on insert and left untouched on conflict. The LWW guard compares
/// `updated_at` then `updated_by` (the author node id), mirroring the
/// contract's deterministic tiebreak.
const USERNAME_REMOTE_UPSERT: &str = r#"
INSERT INTO usernames (username, agent_id, current, created_at, updated_at, updated_by)
VALUES (?1, ?2, ?3, ?4, ?4, ?5)
ON CONFLICT(username) DO UPDATE SET
  agent_id = excluded.agent_id,
  current = excluded.current,
  updated_at = excluded.updated_at,
  updated_by = excluded.updated_by
WHERE usernames.updated_at < excluded.updated_at
   OR (usernames.updated_at = excluded.updated_at AND usernames.updated_by < excluded.updated_by)
"#;

/// Remote (LWW-guarded) upsert of one session alias row.
const SESSION_REMOTE_UPSERT: &str = r#"
INSERT INTO session_aliases (session_id, agent_id, "primary", created_at, updated_at, updated_by)
VALUES (?1, ?2, ?3, ?4, ?4, ?5)
ON CONFLICT(session_id) DO UPDATE SET
  agent_id = excluded.agent_id,
  "primary" = excluded."primary",
  updated_at = excluded.updated_at,
  updated_by = excluded.updated_by
WHERE session_aliases.updated_at < excluded.updated_at
   OR (session_aliases.updated_at = excluded.updated_at AND session_aliases.updated_by < excluded.updated_by)
"#;

#[derive(Deserialize)]
struct RemoteSub {
    agent_id: AgentId,
    channel_id: ChannelId,
    subscribed_at: DateTime<Utc>,
    deleted: bool,
}

/// Payload of a `"username"` op: one `usernames` row.
#[derive(Deserialize)]
struct RemoteUsername {
    agent_id: AgentId,
    username: String,
    current: bool,
    updated_at: DateTime<Utc>,
}

/// Payload of a `"session"` op: one `session_aliases` row.
#[derive(Deserialize)]
struct RemoteSession {
    agent_id: AgentId,
    session_id: String,
    primary: bool,
    updated_at: DateTime<Utc>,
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
                let applied =
                    remote_apply(conn, AGENT_UPSERT, agent_params(&p, op.node_id.as_str()), op)
                        .await?;
                // Mirror the profile's current handle / primary session into the
                // alias tables so `agents.username` / `agents.session_id` stay
                // consistent on peers (P-5 / P-6). Each mirror is LWW-guarded
                // so a newer alias op still wins.
                if applied {
                    mirror_agent_aliases(conn, &p, op).await?;
                }
                Ok(applied)
            }
            "channel" => {
                let c: Channel = serde_json::from_value(op.payload.clone())?;
                remote_apply(conn, CHANNEL_UPSERT, channel_params(&c, op.node_id.as_str()), op).await
            }
            "node" => {
                // invariant: N-1 — owner guard. A node profile applies only
                // when the op's author is the node itself; a spoofed remote
                // profile (op.node_id != entity_id) is never applied or
                // logged. The payload's own node_id must agree too.
                if op.node_id.as_str() != op.entity_id {
                    return Ok(false);
                }
                let p: NodeProfile = serde_json::from_value(op.payload.clone())?;
                if p.node_id.as_str() != op.entity_id {
                    return Ok(false);
                }
                remote_apply(conn, NODE_UPSERT, node_params(&p, op.node_id.as_str()), op).await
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
                // invariant: V-6 / S-2 — legacy pre-v4 message ops (removed
                // `channel` class, old `recipient` shape) and malformed
                // message payloads can still be replayed from peers' retained
                // `op_log`. Skip them at apply like a dedup hit: not inserted
                // into `messages`, no op logged, and sync drain continues.
                // Do not delete the peers' op_log rows (watermarks/paging).
                let e: Envelope = match serde_json::from_value(op.payload.clone()) {
                    Ok(e) => e,
                    Err(_) => return Ok(false),
                };
                let applied =
                    remote_apply(conn, MESSAGE_INSERT, message_params(&e, op.node_id.as_str())?, op)
                        .await?;
                // invariant: D-1/D-2 — derive this node's delivery intents
                // (delivery contract §5 step 5). Only on a fresh apply:
                // replay/LWW-loss derives nothing, and the enqueue itself is
                // idempotent on (message_id, agent_id).
                if applied {
                    crate::repo::derive::derive_remote_deliveries(self, conn, &e).await?;
                }
                Ok(applied)
            }
            "username" => {
                let u: RemoteUsername = serde_json::from_value(op.payload.clone())?;
                remote_apply(
                    conn,
                    USERNAME_REMOTE_UPSERT,
                    username_params(&u, op.node_id.as_str()),
                    op,
                )
                .await
            }
            "session" => {
                let s: RemoteSession = serde_json::from_value(op.payload.clone())?;
                remote_apply(
                    conn,
                    SESSION_REMOTE_UPSERT,
                    session_params(&s, op.node_id.as_str()),
                    op,
                )
                .await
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
            "node" => DELETE_NODE,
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
            "node" => (
                DELETE_NODE,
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

fn username_params(u: &RemoteUsername, node_id: &str) -> Vec<Value> {
    vec![
        convert::txt(&u.username),
        convert::txt(u.agent_id.as_str()),
        convert::boolean(u.current),
        convert::ts(u.updated_at),
        convert::txt(node_id),
    ]
}

fn session_params(s: &RemoteSession, node_id: &str) -> Vec<Value> {
    vec![
        convert::txt(&s.session_id),
        convert::txt(s.agent_id.as_str()),
        convert::boolean(s.primary),
        convert::ts(s.updated_at),
        convert::txt(node_id),
    ]
}

/// Mirror a replicated profile's current handle and primary session into the
/// alias rows, each LWW-guarded so a newer alias op is never overwritten
/// (S-3). Runs under the already-held guard, so it must not re-lock.
async fn mirror_agent_aliases(
    conn: &tokio::sync::MutexGuard<'_, Connection>,
    p: &AgentProfile,
    op: &OpRow,
) -> Result<(), StoreError> {
    conn.execute(
        USERNAME_REMOTE_UPSERT,
        Params::Positional(vec![
            convert::txt(&p.username),
            convert::txt(p.agent_id.as_str()),
            convert::boolean(true),
            convert::ts(p.updated_at),
            convert::txt(op.node_id.as_str()),
        ]),
    )
    .await
    .map_err(StoreError::db)?;
    conn.execute(
        SESSION_REMOTE_UPSERT,
        Params::Positional(vec![
            convert::txt(&p.session_id),
            convert::txt(p.agent_id.as_str()),
            convert::boolean(true),
            convert::ts(p.updated_at),
            convert::txt(op.node_id.as_str()),
        ]),
    )
    .await
    .map_err(StoreError::db)?;
    Ok(())
}

/// Append one or more local op rows under an already-held guard. Callers
/// must pass only ops that actually changed rows (S-3). Each op is freshly
/// minted by this node via `MeshStore::local_op`.
pub(crate) async fn append_ops(
    store: &MeshStore,
    conn: &tokio::sync::MutexGuard<'_, Connection>,
    ops: Vec<(String, String, serde_json::Value, DateTime<Utc>)>,
) -> Result<(), StoreError> {
    for (entity, entity_id, payload, updated_at) in ops {
        conn.execute(
            OPLOG_INSERT,
            Params::Positional(store.local_op(&entity, &entity_id, "upsert", payload, updated_at)),
        )
        .await
        .map_err(StoreError::db)?;
    }
    Ok(())
}
