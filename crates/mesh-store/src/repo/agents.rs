//! WP-M02 — agent repo. LWW upsert + op append.

use mesh_domain::{AgentId, AgentProfile};
use turso::{params::Params, Connection};

use crate::open::{apply_lww, MeshStore};
use crate::{convert, StoreError};

/// Upsert an agent. The `deleted` tombstone flag is deliberately untouched on
/// conflict so a profile write can never resurrect a deleted agent.
pub(crate) const AGENT_UPSERT: &str = r#"
INSERT INTO agents (agent_id, agent_key, node_id, session_id, directory, repo,
                    name, model, description, capabilities, status, last_seen,
                    deleted, updated_at, updated_by, username)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 0, ?13, ?14, ?15)
ON CONFLICT(agent_id) DO UPDATE SET
  agent_key = excluded.agent_key,
  node_id   = excluded.node_id,
  session_id = excluded.session_id,
  directory  = excluded.directory,
  repo       = excluded.repo,
  name       = excluded.name,
  model      = excluded.model,
  description = excluded.description,
  capabilities = excluded.capabilities,
  status     = excluded.status,
  last_seen  = excluded.last_seen,
  updated_at = excluded.updated_at,
  updated_by = excluded.updated_by,
  username   = excluded.username
WHERE agents.updated_at < excluded.updated_at
   OR (agents.updated_at = excluded.updated_at AND agents.updated_by < excluded.updated_by)
"#;

pub(crate) const AGENT_SELECT: &str = r#"
SELECT agent_id, agent_key, node_id, session_id, directory, repo, name, model,
       description, capabilities, status, last_seen, updated_at, username
FROM agents
"#;

/// Parameter tuple for an agent upsert.
pub(crate) fn agent_params(p: &AgentProfile, node_id: &str) -> Vec<turso::Value> {
    vec![
        convert::txt(p.agent_id.as_str()),
        convert::txt(&p.agent_key),
        convert::txt(p.node_id.as_str()),
        convert::txt(&p.session_id),
        convert::txt(&p.directory),
        convert::txt(&p.repo),
        convert::txt(&p.name),
        convert::opt_txt(p.model.as_deref()),
        convert::txt(&p.description),
        convert::json(&serde_json::to_value(&p.capabilities).unwrap_or(serde_json::Value::Null)),
        convert::status(p.status),
        convert::ts(p.last_seen),
        convert::ts(p.updated_at),
        convert::txt(node_id),
        convert::txt(&p.username),
    ]
}

/// Read an agent row under an already-held guard. Identical to
/// `MeshStore::get_agent` but takes the guard instead of acquiring it, so it
/// is safe to call while a store lock is already held (no deadlock).
pub(crate) async fn agent_under_guard(
    conn: &tokio::sync::MutexGuard<'_, Connection>,
    id: &AgentId,
) -> Result<Option<AgentProfile>, StoreError> {
    let mut rows = conn
        .query(
            &format!("{AGENT_SELECT} WHERE agent_id = ?1"),
            Params::Positional(vec![convert::txt(id.as_str())]),
        )
        .await
        .map_err(StoreError::db)?;
    match rows.next().await.map_err(StoreError::db)? {
        Some(row) => Ok(Some(convert::agent(&row)?)),
        None => Ok(None),
    }
}

impl MeshStore {
    /// Local agent upsert. Returns true only if the LWW guard wrote a row and
    /// an op was logged. Also upserts the agent's current username row
    /// (`current=1`, idempotent) so synced agents carry their handle.
    pub async fn apply_local_agent(&self, p: &AgentProfile) -> Result<bool, StoreError> {
        let params = agent_params(p, self.node_id.as_str());
        let payload = serde_json::to_value(p)?;
        let changed = apply_lww(
            &self.lock().await,
            AGENT_UPSERT,
            params,
            self.local_op("agent", p.agent_id.as_str(), "upsert", payload, p.updated_at),
        )
        .await?;
        crate::repo::identity::upsert_username_current(
            self,
            &p.agent_id,
            &p.username,
            p.updated_at,
            self.node_id.as_str(),
        )
        .await?;
        Ok(changed)
    }

    pub async fn get_agent(&self, id: &AgentId) -> Result<Option<AgentProfile>, StoreError> {
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                &format!("{AGENT_SELECT} WHERE agent_id = ?1"),
                Params::Positional(vec![convert::txt(id.as_str())]),
            )
            .await
            .map_err(StoreError::db)?;
        match rows.next().await.map_err(StoreError::db)? {
            Some(row) => Ok(Some(convert::agent(&row)?)),
            None => Ok(None),
        }
    }

    pub async fn list_agents(&self) -> Result<Vec<AgentProfile>, StoreError> {
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                &format!("{AGENT_SELECT} WHERE deleted = 0 ORDER BY agent_key"),
                (),
            )
            .await
            .map_err(StoreError::db)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(StoreError::db)? {
            out.push(convert::agent(&row)?);
        }
        Ok(out)
    }

    pub async fn find_agent_by_key(&self, key: &str) -> Result<Vec<AgentProfile>, StoreError> {
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                &format!("{AGENT_SELECT} WHERE agent_key = ?1 AND deleted = 0"),
                Params::Positional(vec![convert::txt(key)]),
            )
            .await
            .map_err(StoreError::db)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(StoreError::db)? {
            out.push(convert::agent(&row)?);
        }
        Ok(out)
    }
}
