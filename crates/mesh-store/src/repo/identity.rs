//! WP-M03 / CR-001 — identity v2 repo. Usernames and session aliases resolve
//! to a stable `agent_id`. `"primary"` is quoted everywhere because PRIMARY is
//! a SQLite keyword.

use chrono::{DateTime, Utc};
use mesh_domain::{
    agent_key, derive_username, validate_username, AgentId, AgentProfile, AgentStatus, DomainError,
};
use tokio::sync::MutexGuard;
use turso::params::Params;
use turso::{Connection, Value};

use crate::open::MeshStore;
use crate::repo::agents::AGENT_SELECT;
use crate::{convert, StoreError};

/// What a handle resolved through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedAgentKind {
    AgentId,
    Username,
    Session,
}

/// The agent a handle (`agent_id`, username, or session id) resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAgent {
    pub agent_id: AgentId,
    pub kind: ResolvedAgentKind,
}

/// Upsert the current (`current=1`) username row for an agent. Idempotent:
/// re-running with the same username keeps one row.
const USERNAME_UPSERT: &str = r#"
INSERT INTO usernames (username, agent_id, current, created_at, updated_at, updated_by)
VALUES (?1, ?2, 1, ?3, ?3, ?4)
ON CONFLICT(username) DO UPDATE SET
  agent_id = excluded.agent_id,
  current = 1,
  updated_at = excluded.updated_at,
  updated_by = excluded.updated_by
"#;

/// Upsert the session alias as the agent's primary session.
const SESSION_PRIMARY_UPSERT: &str = r#"
INSERT INTO session_aliases (session_id, agent_id, "primary", created_at, updated_at, updated_by)
VALUES (?1, ?2, 1, ?3, ?3, ?4)
ON CONFLICT(session_id) DO UPDATE SET
  agent_id = excluded.agent_id,
  "primary" = 1,
  updated_at = excluded.updated_at,
  updated_by = excluded.updated_by
"#;

fn domain_err(e: DomainError) -> StoreError {
    StoreError::Decode(format!("invalid username: {e}"))
}

/// Read the first column of the first row as text (or None).
async fn query_text(
    conn: &MutexGuard<'_, Connection>,
    sql: &str,
    params: Vec<Value>,
) -> Result<Option<String>, StoreError> {
    let mut rows = conn
        .query(sql, Params::Positional(params))
        .await
        .map_err(StoreError::db)?;
    if let Some(row) = rows.next().await.map_err(StoreError::db)? {
        Ok(Some(convert::text(
            &row.get_value(0).map_err(StoreError::db)?,
        )?))
    } else {
        Ok(None)
    }
}

/// Upsert the current username row given an already-held guard.
async fn upsert_username_row(
    conn: &MutexGuard<'_, Connection>,
    agent_id: &AgentId,
    username: &str,
    now: DateTime<Utc>,
    updated_by: &str,
) -> Result<(), StoreError> {
    conn.execute(
        USERNAME_UPSERT,
        Params::Positional(vec![
            convert::txt(username),
            convert::txt(agent_id.as_str()),
            convert::ts(now),
            convert::txt(updated_by),
        ]),
    )
    .await
    .map_err(StoreError::db)?;
    Ok(())
}

/// Upsert the current username row, acquiring the store lock itself.
pub(crate) async fn upsert_username_current(
    store: &MeshStore,
    agent_id: &AgentId,
    username: &str,
    now: DateTime<Utc>,
    updated_by: &str,
) -> Result<(), StoreError> {
    let guard = store.lock().await;
    upsert_username_row(&guard, agent_id, username, now, updated_by).await
}

/// Is a username already present anywhere (current or retired)?
async fn username_taken(
    conn: &MutexGuard<'_, Connection>,
    username: &str,
) -> Result<bool, StoreError> {
    Ok(query_text(
        conn,
        "SELECT username FROM usernames WHERE username = ?1",
        vec![convert::txt(username)],
    )
    .await?
    .is_some())
}

impl MeshStore {
    /// Register (or resolve) an agent by its OpenCode session id.
    ///
    /// If the session is already known, the existing agent is returned with its
    /// `last_seen`/`status` touched and the session made primary. Otherwise a
    /// new agent is minted with a derived (deduped) username.
    pub async fn register_identity(
        &self,
        name: &str,
        session_id: &str,
        directory: &str,
        repo: &str,
        model: Option<&str>,
        description: &str,
    ) -> Result<AgentProfile, StoreError> {
        // Resolution: does this session already belong to an agent?
        let guard = self.lock().await;
        let existing = query_text(
            &guard,
            "SELECT agent_id FROM session_aliases WHERE session_id = ?1",
            vec![convert::txt(session_id)],
        )
        .await?;
        drop(guard);

        if let Some(agent_id) = existing {
            let agent_id = AgentId::new(agent_id);
            let now = Utc::now();
            let updated_by = self.node_id.as_str();
            let guard = self.lock().await;
            // Make this session primary (demote all others for this agent).
            guard
                .execute(
                    "UPDATE session_aliases SET \"primary\" = 0, updated_at = ?1, updated_by = ?2 WHERE agent_id = ?3",
                    Params::Positional(vec![convert::ts(now), convert::txt(updated_by), convert::txt(agent_id.as_str())]),
                )
                .await
                .map_err(StoreError::db)?;
            guard
                .execute(
                    "UPDATE session_aliases SET \"primary\" = 1, updated_at = ?1, updated_by = ?2 WHERE session_id = ?3",
                    Params::Positional(vec![convert::ts(now), convert::txt(updated_by), convert::txt(session_id)]),
                )
                .await
                .map_err(StoreError::db)?;
            // Touch the agent: alive and active.
            guard
                .execute(
                    "UPDATE agents SET last_seen = ?1, status = 'active', updated_at = ?1 WHERE agent_id = ?2",
                    Params::Positional(vec![convert::ts(now), convert::txt(agent_id.as_str())]),
                )
                .await
                .map_err(StoreError::db)?;
            drop(guard);
            return self
                .get_agent(&agent_id)
                .await?
                .ok_or_else(|| StoreError::NotFound(agent_id.as_str().to_owned()));
        }

        // Create path.
        let agent_id = AgentId::mint();
        let key = agent_key(name, repo);
        let base = derive_username(name, session_id).map_err(domain_err)?;

        // Find a free username: base, then base-2, base-3, ...
        let mut username = base.clone();
        let mut n = 2u32;
        let guard = self.lock().await;
        while username_taken(&guard, &username).await? {
            username = format!("{base}-{n}");
            n += 1;
        }
        drop(guard);

        let now = Utc::now();
        let profile = AgentProfile {
            agent_id: agent_id.clone(),
            agent_key: key,
            username: username.clone(),
            node_id: self.node_id.clone(),
            session_id: session_id.to_owned(),
            directory: directory.to_owned(),
            repo: repo.to_owned(),
            name: name.to_owned(),
            model: model.map(ToOwned::to_owned),
            description: description.to_owned(),
            capabilities: Vec::new(),
            status: AgentStatus::Active,
            last_seen: now,
            updated_at: now,
        };

        self.apply_local_agent(&profile).await?;

        let guard = self.lock().await;
        guard
            .execute(
                SESSION_PRIMARY_UPSERT,
                Params::Positional(vec![
                    convert::txt(session_id),
                    convert::txt(agent_id.as_str()),
                    convert::ts(now),
                    convert::txt(self.node_id.as_str()),
                ]),
            )
            .await
            .map_err(StoreError::db)?;
        drop(guard);

        Ok(profile)
    }

    /// Resolve a handle to an agent id, in this order: existing `agent_id`,
    /// username (current or retired), session (primary or secondary).
    pub async fn resolve_handle(&self, handle: &str) -> Result<Option<ResolvedAgent>, StoreError> {
        let guard = self.lock().await;

        if let Some(id) = query_text(
            &guard,
            "SELECT agent_id FROM agents WHERE agent_id = ?1 AND deleted = 0",
            vec![convert::txt(handle)],
        )
        .await?
        {
            return Ok(Some(ResolvedAgent {
                agent_id: AgentId::new(id),
                kind: ResolvedAgentKind::AgentId,
            }));
        }

        if let Some(id) = query_text(
            &guard,
            "SELECT agent_id FROM usernames WHERE username = ?1",
            vec![convert::txt(handle)],
        )
        .await?
        {
            return Ok(Some(ResolvedAgent {
                agent_id: AgentId::new(id),
                kind: ResolvedAgentKind::Username,
            }));
        }

        if let Some(id) = query_text(
            &guard,
            "SELECT agent_id FROM session_aliases WHERE session_id = ?1",
            vec![convert::txt(handle)],
        )
        .await?
        {
            return Ok(Some(ResolvedAgent {
                agent_id: AgentId::new(id),
                kind: ResolvedAgentKind::Session,
            }));
        }

        Ok(None)
    }

    /// Rename an agent. The new username becomes current; the old one is kept
    /// as a retired alias (current=0) so it still resolves (P-5).
    pub async fn rename_agent(
        &self,
        id: &AgentId,
        new_username: &str,
    ) -> Result<AgentProfile, StoreError> {
        validate_username(new_username).map_err(domain_err)?;

        let guard = self.lock().await;
        // The handle must not belong to a *different* agent, current or retired
        // (CR-001: uniqueness spans current and retired usernames).
        if let Some(owner) = query_text(
            &guard,
            "SELECT agent_id FROM usernames WHERE username = ?1",
            vec![convert::txt(new_username)],
        )
        .await?
        {
            if owner != id.as_str() {
                return Err(StoreError::Conflict("username_taken".into()));
            }
        }

        let now = Utc::now();
        let updated_by = self.node_id.as_str();

        // Retire all current usernames for this agent.
        guard
            .execute(
                "UPDATE usernames SET current = 0, updated_at = ?1, updated_by = ?2 WHERE agent_id = ?3",
                Params::Positional(vec![convert::ts(now), convert::txt(updated_by), convert::txt(id.as_str())]),
            )
            .await
            .map_err(StoreError::db)?;
        upsert_username_row(&guard, id, new_username, now, updated_by).await?;

        // Denormalize into agents.
        guard
            .execute(
                "UPDATE agents SET username = ?1, updated_at = ?2, updated_by = ?3 WHERE agent_id = ?4",
                Params::Positional(vec![
                    convert::txt(new_username),
                    convert::ts(now),
                    convert::txt(updated_by),
                    convert::txt(id.as_str()),
                ]),
            )
            .await
            .map_err(StoreError::db)?;
        drop(guard);
        self.get_agent(id)
            .await?
            .ok_or_else(|| StoreError::NotFound(id.as_str().to_owned()))
    }

    /// Rebind an agent's primary session. Old sessions stay as secondary
    /// aliases (primary=0) so they still resolve (P-6).
    pub async fn rebind_session(&self, id: &AgentId, new_session: &str) -> Result<(), StoreError> {
        let guard = self.lock().await;
        // A session already owned by another agent cannot be taken.
        if let Some(owner) = query_text(
            &guard,
            "SELECT agent_id FROM session_aliases WHERE session_id = ?1",
            vec![convert::txt(new_session)],
        )
        .await?
        {
            if owner != id.as_str() {
                return Err(StoreError::Conflict("session_taken".into()));
            }
        }

        let now = Utc::now();
        let updated_by = self.node_id.as_str();

        // Demote all sessions for this agent.
        guard
            .execute(
                "UPDATE session_aliases SET \"primary\" = 0, updated_at = ?1, updated_by = ?2 WHERE agent_id = ?3",
                Params::Positional(vec![convert::ts(now), convert::txt(updated_by), convert::txt(id.as_str())]),
            )
            .await
            .map_err(StoreError::db)?;
        // Promote the new session.
        guard
            .execute(
                SESSION_PRIMARY_UPSERT,
                Params::Positional(vec![
                    convert::txt(new_session),
                    convert::txt(id.as_str()),
                    convert::ts(now),
                    convert::txt(updated_by),
                ]),
            )
            .await
            .map_err(StoreError::db)?;
        // Denormalize into agents.
        guard
            .execute(
                "UPDATE agents SET session_id = ?1, updated_at = ?2, updated_by = ?3 WHERE agent_id = ?4",
                Params::Positional(vec![
                    convert::txt(new_session),
                    convert::ts(now),
                    convert::txt(updated_by),
                    convert::txt(id.as_str()),
                ]),
            )
            .await
            .map_err(StoreError::db)?;
        Ok(())
    }

    /// Look up an agent by its current (denormalized) session id.
    pub async fn agent_by_session(&self, session: &str) -> Result<Option<AgentProfile>, StoreError> {
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                &format!("{AGENT_SELECT} WHERE session_id = ?1 AND deleted = 0"),
                Params::Positional(vec![convert::txt(session)]),
            )
            .await
            .map_err(StoreError::db)?;
        match rows.next().await.map_err(StoreError::db)? {
            Some(row) => Ok(Some(convert::agent(&row)?)),
            None => Ok(None),
        }
    }

    /// Look up an agent by a username (current or retired).
    pub async fn agent_by_username(
        &self,
        username: &str,
    ) -> Result<Option<AgentProfile>, StoreError> {
        let guard = self.lock().await;
        let id = query_text(
            &guard,
            "SELECT agent_id FROM usernames WHERE username = ?1",
            vec![convert::txt(username)],
        )
        .await?;
        drop(guard);
        match id {
            Some(id) => self.get_agent(&AgentId::new(id)).await,
            None => Ok(None),
        }
    }
}
