//! WP-M12 channel-scoped internal audit DMs for spawn/bootstrap outcomes.
//! Audits never use a global notification: they ride a shared active channel
//! between the spawned agent and the creator, or are skipped and logged.

use std::sync::Arc;

use chrono::Utc;

use mesh_domain::{AgentId, Envelope, MessageClass, MsgId, NodeId, Sender};

use crate::state::AppState;

/// Pick the channel for an internal audit DM: the birth channel when both
/// agents are active members, else a shared active channel; `None` when no
/// shared channel exists (the audit is then skipped, never global).
pub(super) async fn pick_audit_channel(
    state: &AppState,
    sender: &AgentId,
    creator: &AgentId,
    birth_channel: Option<&str>,
) -> Option<String> {
    if let Some(slug) = birth_channel {
        let sender_ok = matches!(state.store.is_subscribed(sender, slug).await, Ok(true));
        let creator_ok = matches!(state.store.is_subscribed(creator, slug).await, Ok(true));
        if sender_ok && creator_ok {
            return Some(slug.to_owned());
        }
    }
    match state.store.find_shared_channel(sender, creator).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(err=%e, "spawn: shared channel lookup failed");
            None
        }
    }
}

/// The creator audit DM for a failed/interrupted bootstrap turn: a silent `Dm`
/// inside a shared channel from the spawned agent, inserted locally and
/// enqueued for delivery only when the creator is on this node (mirrors the
/// spawn audit DM). Best-effort: logged, never propagated.
#[allow(clippy::too_many_arguments)]
pub(super) async fn notify_bootstrap_failure(
    state: &Arc<AppState>,
    creator_id: &AgentId,
    creator_node: NodeId,
    spawned: &Sender,
    username: &str,
    session_id: &str,
    birth_channel: &Option<String>,
    outcome: &str,
) {
    let local = state.store.node_id();
    let Some(channel) = pick_audit_channel(
        state,
        &spawned.agent_id,
        creator_id,
        birth_channel.as_deref(),
    )
    .await
    else {
        tracing::warn!(
            agent = %spawned.agent_id,
            creator = %creator_id,
            session = %session_id,
            "spawn bootstrap: audit DM skipped: no shared channel"
        );
        return;
    };
    let env = Envelope {
        id: MsgId::mint(),
        class: MessageClass::Dm,
        channel,
        recipients: vec![creator_id.clone()],
        sender: spawned.clone(),
        body: format!(
            "bootstrap for @{username} ({session_id}) ended with outcome '{outcome}' — \
             the agent was created and registered but its first turn did not complete \
             (check model/quota/provider on that node). Spawn audit only; the agent \
             remains available for wake/send once its model works."
        ),
        payload: Some(serde_json::json!({
            "event": "spawn_bootstrap_outcome",
            "outcome": outcome,
            "agent_id": spawned.agent_id.as_str(),
            "session_id": session_id,
            "channel": birth_channel,
        })),
        silent: true,
        created_at: Utc::now(),
        origin_node: local.clone(),
    };
    match state.store.insert_local_message(&env).await {
        Ok(_) => {
            if creator_node == local {
                if let Err(e) = state.store.enqueue_delivery(&env.id, creator_id).await {
                    tracing::warn!(err=%e, session=%session_id, "spawn bootstrap: outcome DM enqueue failed");
                }
            }
            state.syncer.notify_local_write();
            let _ = state.broadcast.send(env);
        }
        Err(e) => {
            tracing::warn!(err=%e, session=%session_id, "spawn bootstrap: outcome DM insert failed")
        }
    }
}

