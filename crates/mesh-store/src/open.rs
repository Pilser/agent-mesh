//! WP-M02 — the connection, pragmas, and the shared row/filter types.
//!
//! The `MeshStore` owns exactly one `turso::Connection`, wrapped in a
//! `Arc<tokio::sync::Mutex<…>>`. Turso forbids a second connection on the
//! same file, so we never call `Database::connect()` more than once and never
//! clone a connection; we clone the store instead.

use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use mesh_domain::{AgentId, DeliveryState, MessageClass, MsgId, NodeId, OpId};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use turso::params::Params;
use turso::{Builder, Connection, Value};

use crate::{convert, migrate, StoreError};

/// A single immutable op-log row. This is the unit of sync; `mesh-sync`
/// imports it. Serde field names are frozen by `docs/contracts/sync.md`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpRow {
    pub op_id: OpId,
    pub node_id: NodeId,
    pub entity: String,
    pub entity_id: String,
    pub op: String,
    pub payload: serde_json::Value,
    pub updated_at: DateTime<Utc>,
}

/// A local-only delivery intent. `deliveries` is never synced and carries no
/// `node_id`.
#[derive(Debug, Clone)]
pub struct DeliveryRow {
    pub message_id: MsgId,
    pub agent_id: AgentId,
    pub state: DeliveryState,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub next_at: DateTime<Utc>,
}

/// Read filter for `messages`. All fields are optional; `limit` 0 means
/// unlimited.
#[derive(Debug, Clone, Default)]
pub struct MsgFilter {
    pub channel: Option<String>,
    pub recipient: Option<AgentId>,
    pub class: Option<MessageClass>,
    pub since: Option<DateTime<Utc>>,
    pub limit: usize,
}

/// The store. Clone it — never connect twice.
#[derive(Clone)]
pub struct MeshStore {
    pub(crate) node_id: NodeId,
    pub(crate) conn: Arc<Mutex<Connection>>,
}

/// Append the op-log row. `applied_at` is local-only diagnostic state.
pub(crate) const OPLOG_INSERT: &str = r#"
INSERT INTO op_log (op_id, node_id, entity, entity_id, op, payload, updated_at, applied_at)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
"#;

/// Build parameter tuple for an op-log append.
pub(crate) fn op_insert(
    op_id: &OpId,
    node_id: &NodeId,
    entity: &str,
    entity_id: &str,
    op: &str,
    payload: &str,
    updated_at: DateTime<Utc>,
) -> Vec<Value> {
    vec![
        convert::txt(op_id.as_str()),
        convert::txt(node_id.as_str()),
        convert::txt(entity),
        convert::txt(entity_id),
        convert::txt(op),
        convert::txt(payload),
        convert::ts(updated_at),
        convert::ts(Utc::now()),
    ]
}

/// Run a guarded LWW DML and, only if it changed a row, append an op — both
/// under the same connection guard. Returns whether a row changed.
pub(crate) async fn apply_lww(
    conn: &tokio::sync::MutexGuard<'_, Connection>,
    sql: &str,
    params: Vec<Value>,
    op: Vec<Value>,
) -> Result<bool, StoreError> {
    let n = conn
        .execute(sql, Params::Positional(params))
        .await
        .map_err(StoreError::db)?;
    if n == 0 {
        return Ok(false);
    }
    conn.execute(OPLOG_INSERT, Params::Positional(op))
        .await
        .map_err(StoreError::db)?;
    Ok(true)
}

/// Apply a replicated op: guarded LWW DML, then persist the *received* op row
/// verbatim (no re-minting) only if a row changed. This is how the peer keeps
/// the full log it has seen, which is what makes `op_id` dedup idempotent.
pub(crate) async fn remote_apply(
    conn: &tokio::sync::MutexGuard<'_, Connection>,
    sql: &str,
    params: Vec<Value>,
    op: &OpRow,
) -> Result<bool, StoreError> {
    let n = conn
        .execute(sql, Params::Positional(params))
        .await
        .map_err(StoreError::db)?;
    if n == 0 {
        return Ok(false);
    }
    let payload = op.payload.to_string();
    conn.execute(
        OPLOG_INSERT,
        Params::Positional(op_insert(
            &op.op_id,
            &op.node_id,
            &op.entity,
            &op.entity_id,
            &op.op,
            &payload,
            op.updated_at,
        )),
    )
    .await
    .map_err(StoreError::db)?;
    Ok(true)
}

/// Read the node identity, minting one on first open.
async fn ensure_node_id(conn: &Connection) -> Result<NodeId, StoreError> {
    let mut rows = conn
        .query("SELECT node_id FROM node_identity", ())
        .await
        .map_err(StoreError::db)?;
    if let Some(row) = rows.next().await.map_err(StoreError::db)? {
        return convert::node_id(&row.get_value(0).map_err(StoreError::db)?);
    }
    let id = NodeId::mint();
    conn.execute(
        "INSERT INTO node_identity (node_id, created_at) VALUES (?1, ?2)",
        Params::Positional(vec![convert::txt(id.as_str()), convert::ts(Utc::now())]),
    )
    .await
    .map_err(StoreError::db)?;
    Ok(id)
}

impl MeshStore {
    /// Open (or create) the store at `path`. Creates parent directories,
    /// applies pragmas before any table exists, migrates, and reads the node
    /// identity. Exactly one connection is created.
    pub async fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let db = Builder::new_local(
            path.to_str()
                .ok_or_else(|| {
                    StoreError::Io(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "non-UTF8 database path",
                    ))
                })?,
        )
        .build()
        .await
        .map_err(StoreError::db)?;
        let conn = db.connect().map_err(StoreError::db)?;

        // Pragmas, drained via `query` (never `execute`), before the first
        // table so page_size takes effect on a fresh file.
        for sql in [
            "PRAGMA page_size = 8192",
            "PRAGMA journal_mode = WAL",
            "PRAGMA synchronous = FULL",
        ] {
            migrate::drain_query(&conn, sql).await?;
        }
        migrate::migrate(&conn).await?;

        let node_id = ensure_node_id(&conn).await?;
        Ok(Self {
            node_id,
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// This node's stable identity.
    pub fn node_id(&self) -> NodeId {
        self.node_id.clone()
    }

    /// Acquire the single connection guard.
    pub(crate) async fn lock(&self) -> tokio::sync::MutexGuard<'_, Connection> {
        self.conn.lock().await
    }

    /// Build the op-log parameter tuple for a local write: a freshly minted
    /// op id, this node as author, and `applied_at` now.
    pub(crate) fn local_op(
        &self,
        entity: &str,
        entity_id: &str,
        op: &str,
        payload: serde_json::Value,
        updated_at: DateTime<Utc>,
    ) -> Vec<Value> {
        op_insert(
            &OpId::mint(),
            &self.node_id,
            entity,
            entity_id,
            op,
            &payload.to_string(),
            updated_at,
        )
    }
}
