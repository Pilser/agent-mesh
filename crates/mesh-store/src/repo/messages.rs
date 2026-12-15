//! WP-M02 / WP-M12 — message repo. Messages are append-only: id is identity,
//! no LWW, no edits. Duplicate id => no row changed => false, no op logged.
//! Reads are newest-first with channel-scoped visibility for agent callers.

use std::collections::HashSet;

use mesh_domain::{AgentId, Envelope, MessageClass, MsgId};
use tokio::sync::MutexGuard;
use turso::params::Params;
use turso::{Connection, Value};

use crate::open::{apply_lww, MeshStore, MsgFilter};
use crate::{convert, StoreError};

pub(crate) const MESSAGE_INSERT: &str = r#"
INSERT INTO messages (id, class, channel, recipients, sender, body, payload,
                      silent, created_at, origin_node, redacted, updated_by)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, ?11)
ON CONFLICT(id) DO NOTHING
"#;

const MESSAGE_SELECT: &str = r#"
SELECT id, class, channel, recipients, sender, body, payload, silent, created_at, origin_node
FROM messages
"#;

pub(crate) fn message_params(e: &Envelope, updated_by: &str) -> Result<Vec<Value>, StoreError> {
    Ok(vec![
        convert::txt(e.id.as_str()),
        convert::class(e.class),
        convert::txt(&e.channel),
        convert::txt(serde_json::to_string(&e.recipients)?),
        convert::txt(&serde_json::to_string(&e.sender)?),
        convert::txt(&e.body),
        convert::opt_json(e.payload.as_ref()),
        convert::boolean(e.silent),
        convert::ts(e.created_at),
        convert::txt(e.origin_node.as_str()),
        convert::txt(updated_by),
    ])
}

impl MeshStore {
    /// Insert a local message. Returns false on duplicate id.
    pub async fn insert_local_message(&self, e: &Envelope) -> Result<bool, StoreError> {
        let params = message_params(e, self.node_id.as_str())?;
        let payload = serde_json::to_value(e)?;
        apply_lww(
            &self.lock().await,
            MESSAGE_INSERT,
            params,
            self.local_op("message", e.id.as_str(), "upsert", payload, e.created_at),
        )
        .await
    }

    /// Read messages matching a filter without visibility filtering (operator
    /// / internal callers). `limit` 0 means no limit; newest-first.
    pub async fn messages(&self, filter: MsgFilter) -> Result<Vec<Envelope>, StoreError> {
        let guard = self.lock().await;
        query_messages(&guard, &filter, None).await
    }

    /// Read messages visible to `caller`, newest-first. `None` is the operator
    /// (all messages, no membership filter). For an agent caller a message is
    /// visible only when the caller has an active subscription to its channel
    /// and, for `dm`, is the sender or one of the recipients. SQL filters run
    /// before visibility; `filter.limit` is applied after visibility.
    pub async fn messages_visible(
        &self,
        caller: Option<&AgentId>,
        filter: MsgFilter,
    ) -> Result<Vec<Envelope>, StoreError> {
        let guard = self.lock().await;
        query_messages(&guard, &filter, caller).await
    }

    /// Read one message with the same visibility rules as
    /// [`MeshStore::messages_visible`]. `None` is the operator; an agent
    /// caller sees only visible messages (`Ok(None)` otherwise).
    pub async fn message_visible(
        &self,
        caller: Option<&AgentId>,
        id: &MsgId,
    ) -> Result<Option<Envelope>, StoreError> {
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                &format!("{MESSAGE_SELECT} WHERE id = ?1"),
                Params::Positional(vec![convert::txt(id.as_str())]),
            )
            .await
            .map_err(StoreError::db)?;
        let Some(row) = rows.next().await.map_err(StoreError::db)? else {
            return Ok(None);
        };
        let env = convert::envelope(&row)?;
        if let Some(agent) = caller {
            let slugs = subscribed_slugs(&guard, agent).await?;
            if !is_visible(agent, &env, &slugs) {
                return Ok(None);
            }
        }
        Ok(Some(env))
    }
}

async fn query_messages(
    conn: &MutexGuard<'_, Connection>,
    filter: &MsgFilter,
    caller: Option<&AgentId>,
) -> Result<Vec<Envelope>, StoreError> {
    let subscribed = match caller {
        Some(agent) => Some(subscribed_slugs(conn, agent).await?),
        None => None,
    };

    let mut sql = MESSAGE_SELECT.to_string();
    sql.push_str(" WHERE 1 = 1");
    let mut params: Vec<Value> = Vec::new();
    if let Some(ch) = &filter.channel {
        sql.push_str(" AND channel = ?");
        params.push(convert::txt(ch));
    }
    if let Some(cls) = filter.class {
        sql.push_str(" AND class = ?");
        params.push(convert::class(cls));
    }
    if let Some(since) = filter.since {
        sql.push_str(" AND created_at > ?");
        params.push(convert::ts(since));
    }
    if let Some(before) = filter.before {
        sql.push_str(" AND created_at < ?");
        params.push(convert::ts(before));
    }
    sql.push_str(" ORDER BY created_at DESC, id DESC");

    let mut rows = conn
        .query(&sql, Params::Positional(params))
        .await
        .map_err(StoreError::db)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.map_err(StoreError::db)? {
        let env = convert::envelope(&row)?;
        if let (Some(agent), Some(slugs)) = (caller, subscribed.as_ref()) {
            if !is_visible(agent, &env, slugs) {
                continue;
            }
        }
        out.push(env);
        if filter.limit > 0 && out.len() >= filter.limit {
            break;
        }
    }
    Ok(out)
}

/// V-1/V-2: an agent needs an active subscription to the message's channel,
/// and for a `dm` must also be the sender or a recipient.
fn is_visible(agent: &AgentId, env: &Envelope, subscribed_slugs: &HashSet<String>) -> bool {
    if !subscribed_slugs.contains(&env.channel) {
        return false;
    }
    match env.class {
        MessageClass::Dm => env.sender.agent_id == *agent || env.recipients.contains(agent),
        MessageClass::Broadcast | MessageClass::Notification => true,
    }
}

/// Active channel slugs for an agent (non-deleted channels and subscriptions).
async fn subscribed_slugs(
    conn: &MutexGuard<'_, Connection>,
    agent: &AgentId,
) -> Result<HashSet<String>, StoreError> {
    let mut rows = conn
        .query(
            "SELECT c.slug FROM channels c \
             JOIN subscriptions s ON s.channel_id = c.id \
             WHERE c.deleted = 0 AND s.agent_id = ?1 AND s.deleted = 0",
            Params::Positional(vec![convert::txt(agent.as_str())]),
        )
        .await
        .map_err(StoreError::db)?;
    let mut out = HashSet::new();
    while let Some(row) = rows.next().await.map_err(StoreError::db)? {
        out.insert(convert::text(&row.get_value(0).map_err(StoreError::db)?)?);
    }
    Ok(out)
}
