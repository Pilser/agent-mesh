//! WP-M02 / delivery contract §5 — deriving local delivery intents when a
//! remote message op is applied. Runs under the guard already held by
//! `apply_remote_op`, so it must not re-lock or call the locking `MeshStore`
//! read methods (`channel_by_slug`, `subscribers`, `list_agents`,
//! `enqueue_delivery`); it queries `conn` directly and enqueues through
//! `enqueue_under_guard`.

use mesh_domain::{AgentId, Envelope, MessageClass};
use tokio::sync::MutexGuard;
use turso::params::Params;
use turso::Connection;

use crate::open::MeshStore;
use crate::repo::deliveries::enqueue_under_guard;
use crate::{convert, StoreError};

/// Reserved operator identity (delivery contract §1: never delivered to).
/// There is no store/domain precedent for this literal — `grep` over
/// mesh-store finds none — so this mirrors `mesh-server`'s
/// `state::OPERATOR_AGENT_ID` (`"agent_operator"`), the one place the
/// literal is defined today.
pub(crate) const OPERATOR_AGENT_ID: &str = "agent_operator";

fn is_operator(id: &AgentId) -> bool {
    id.as_str() == OPERATOR_AGENT_ID
}

/// Derive delivery intents for a just-applied remote message (D-1/D-2).
/// Caller must only invoke this when `remote_apply` returned `applied`:
/// replay / dedup / LWW-loss (`applied=false`) derives nothing.
pub(crate) async fn derive_remote_deliveries(
    store: &MeshStore,
    conn: &MutexGuard<'_, Connection>,
    env: &Envelope,
) -> Result<(), StoreError> {
    let candidates = recipient_set(conn, env).await?;
    for agent_id in candidates {
        // invariant: D-2 — fan-out never echoes a message back to its sender;
        // explicit targets to self (DM, Notification with recipient) still work.
        if is_fanout(env) && agent_id == env.sender.agent_id {
            continue;
        }
        // invariant: D-1 — the operator is never delivered to (contract §1).
        if is_operator(&agent_id) {
            continue;
        }
        // invariant: D-1 — only the node hosting the agent delivers.
        if !is_local_agent(conn, store, &agent_id).await? {
            continue;
        }
        enqueue_under_guard(conn, &env.id, &agent_id).await?;
    }
    Ok(())
}

/// Whether the envelope fans out to a computed set of recipients rather than
/// an explicit target. Fan-out classes never echo back to their own sender.
fn is_fanout(env: &Envelope) -> bool {
    match env.class {
        MessageClass::Channel | MessageClass::Broadcast => true,
        MessageClass::Notification => env.recipient.is_none(),
        MessageClass::Dm => false,
    }
}

/// Is `agent_id` a live agent hosted on this node?
async fn is_local_agent(
    conn: &MutexGuard<'_, Connection>,
    store: &MeshStore,
    agent_id: &AgentId,
) -> Result<bool, StoreError> {
    let mut rows = conn
        .query(
            "SELECT node_id, deleted FROM agents WHERE agent_id = ?1",
            Params::Positional(vec![convert::txt(agent_id.as_str())]),
        )
        .await
        .map_err(StoreError::db)?;
    match rows.next().await.map_err(StoreError::db)? {
        Some(row) => {
            let node = convert::node_id(&row.get_value(0).map_err(StoreError::db)?)?;
            let deleted = convert::bool_value(&row.get_value(1).map_err(StoreError::db)?)?;
            Ok(!deleted && node == store.node_id())
        }
        None => Ok(false),
    }
}

/// Recipient set from the envelope, mirroring `resolve_targets` in
/// `mesh-server`'s message routes (the local send path).
async fn recipient_set(
    conn: &MutexGuard<'_, Connection>,
    env: &Envelope,
) -> Result<Vec<AgentId>, StoreError> {
    match env.class {
        MessageClass::Dm => Ok(env.recipient.iter().cloned().collect()),
        MessageClass::Channel => match env.channel.as_deref() {
            Some(slug) => channel_subscribers(conn, slug).await,
            None => Ok(Vec::new()),
        },
        MessageClass::Broadcast => all_agents(conn).await,
        MessageClass::Notification => {
            if let Some(r) = &env.recipient {
                Ok(vec![r.clone()])
            } else if let Some(slug) = env.channel.as_deref() {
                channel_subscribers(conn, slug).await
            } else {
                all_agents(conn).await
            }
        }
    }
}

/// Subscribers of the channel with `slug` (unknown slug → none), read under
/// the held guard. Mirrors `channel_by_slug` + `subscribers` (both exclude
/// deleted rows: channels via `deleted = 0`, subscriptions likewise).
async fn channel_subscribers(
    conn: &MutexGuard<'_, Connection>,
    slug: &str,
) -> Result<Vec<AgentId>, StoreError> {
    let mut rows = conn
        .query(
            "SELECT id FROM channels WHERE slug = ?1 AND deleted = 0",
            Params::Positional(vec![convert::txt(slug)]),
        )
        .await
        .map_err(StoreError::db)?;
    let Some(row) = rows.next().await.map_err(StoreError::db)? else {
        return Ok(Vec::new());
    };
    let channel_id = convert::channel_id(&row.get_value(0).map_err(StoreError::db)?)?;
    drop(rows);

    let mut rows = conn
        .query(
            "SELECT agent_id FROM subscriptions WHERE channel_id = ?1 AND deleted = 0",
            Params::Positional(vec![convert::txt(channel_id.as_str())]),
        )
        .await
        .map_err(StoreError::db)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.map_err(StoreError::db)? {
        out.push(convert::subscription_agent(&row)?);
    }
    Ok(out)
}

/// All live agents (mirrors `list_agents`, which filters `deleted = 0`).
async fn all_agents(
    conn: &MutexGuard<'_, Connection>,
) -> Result<Vec<AgentId>, StoreError> {
    let mut rows = conn
        .query(
            "SELECT agent_id FROM agents WHERE deleted = 0",
            Params::Positional(vec![]),
        )
        .await
        .map_err(StoreError::db)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.map_err(StoreError::db)? {
        out.push(convert::agent_id(&row.get_value(0).map_err(StoreError::db)?)?);
    }
    Ok(out)
}
