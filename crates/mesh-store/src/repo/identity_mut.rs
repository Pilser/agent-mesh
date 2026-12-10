//! WP-M03 / CR-001 — mutating identity operations (`rename_agent`,
//! `rebind_session`). Each mutation appends op-log rows through the same
//! connection guard as the table writes, so alias / identity changes replicate
//! across nodes (S-1). Ops are appended only when a write actually changed rows
//! (S-3: an LWW-losing or no-op write logs nothing).

use chrono::Utc;
use mesh_domain::{validate_username, AgentId, AgentProfile};
use turso::params::Params;

use crate::open::MeshStore;
use crate::repo::agents::agent_under_guard;
use crate::repo::identity::{
    domain_err, query_text, upsert_username_row, SESSION_PRIMARY_UPSERT,
};
use crate::repo::oplog::append_ops;
use crate::{convert, StoreError};

impl MeshStore {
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

        // Read the current profile before mutating so peers receive a complete,
        // updated AgentProfile (the "agent" op payload). Under the same guard.
        let mut profile = agent_under_guard(&guard, id)
            .await?
            .ok_or_else(|| StoreError::NotFound(id.as_str().to_owned()))?;

        // Capture the handles that will be retired (usually just one).
        let mut old_handles = Vec::new();
        {
            let mut rows = guard
                .query(
                    "SELECT username FROM usernames WHERE agent_id = ?1 AND current = 1",
                    Params::Positional(vec![convert::txt(id.as_str())]),
                )
                .await
                .map_err(StoreError::db)?;
            while let Some(row) = rows.next().await.map_err(StoreError::db)? {
                old_handles.push(convert::text(&row.get_value(0).map_err(StoreError::db)?)?);
            }
        }

        // Retire all current usernames for this agent.
        let retired = guard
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

        // Build the replication ops. Retire ops only for handles actually
        // retired (S-3: a no-op write logs nothing).
        let mut ops = Vec::new();
        if retired > 0 {
            for old in &old_handles {
                if old == new_username {
                    continue;
                }
                ops.push((
                    "username".to_string(),
                    old.clone(),
                    serde_json::json!({
                        "agent_id": id.as_str(),
                        "username": old,
                        "current": false,
                        "updated_at": now,
                    }),
                    now,
                ));
            }
        }
        ops.push((
            "username".to_string(),
            new_username.to_string(),
            serde_json::json!({
                "agent_id": id.as_str(),
                "username": new_username,
                "current": true,
                "updated_at": now,
            }),
            now,
        ));
        profile.username = new_username.to_string();
        profile.updated_at = now;
        ops.push((
            "agent".to_string(),
            id.as_str().to_string(),
            serde_json::to_value(&profile)?,
            now,
        ));
        append_ops(self, &guard, ops).await?;
        drop(guard);

        Ok(profile)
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

        // Read the current profile before mutating so peers receive a complete,
        // updated AgentProfile (the "agent" op payload).
        let mut profile = agent_under_guard(&guard, id)
            .await?
            .ok_or_else(|| StoreError::NotFound(id.as_str().to_owned()))?;

        // Capture the sessions that will be demoted (usually just one).
        let mut old_sessions = Vec::new();
        {
            let mut rows = guard
                .query(
                    "SELECT session_id FROM session_aliases WHERE agent_id = ?1 AND \"primary\" = 1",
                    Params::Positional(vec![convert::txt(id.as_str())]),
                )
                .await
                .map_err(StoreError::db)?;
            while let Some(row) = rows.next().await.map_err(StoreError::db)? {
                old_sessions.push(convert::text(&row.get_value(0).map_err(StoreError::db)?)?);
            }
        }

        // Demote all sessions for this agent.
        let demoted = guard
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

        // Build the replication ops. Demote ops only for sessions actually
        // demoted (S-3: a no-op write logs nothing).
        let mut ops = Vec::new();
        if demoted > 0 {
            for old in &old_sessions {
                if old == new_session {
                    continue;
                }
                ops.push((
                    "session".to_string(),
                    old.clone(),
                    serde_json::json!({
                        "agent_id": id.as_str(),
                        "session_id": old,
                        "primary": false,
                        "updated_at": now,
                    }),
                    now,
                ));
            }
        }
        ops.push((
            "session".to_string(),
            new_session.to_string(),
            serde_json::json!({
                "agent_id": id.as_str(),
                "session_id": new_session,
                "primary": true,
                "updated_at": now,
            }),
            now,
        ));
        profile.session_id = new_session.to_string();
        profile.updated_at = now;
        ops.push((
            "agent".to_string(),
            id.as_str().to_string(),
            serde_json::to_value(&profile)?,
            now,
        ));
        append_ops(self, &guard, ops).await?;
        drop(guard);

        Ok(())
    }
}
