//! Spawn execution on the target node (WP-M10): session create, registration,
//! birth-channel subscription, bootstrap prompt, audit DM (SP-1..SP-4).

use std::sync::Arc;

use chrono::Utc;
use hyper::StatusCode;

use mesh_domain::{Channel, Envelope, MessageClass, MsgId, Sender, SessionId};
use mesh_opencode::{CreateSessionRequest, DeliveryTarget, Outcome, SessionLocation};

use super::{
    outcome_error, parse_model_ref, spawn_requester_allowed, validate_directory,
    validate_spawn_fields, CreatorRef, SpawnBody,
};
use crate::respond::{self, HttpResponse};
use crate::routes::nodes::display_name;
use crate::state::AppState;
use crate::wake::WakeDecision;

/// The bootstrap prompt: who it is, who spawned it, its birth channel, its
/// task, and the literal session id (SP-3).
pub(super) fn bootstrap_prompt(
    name: &str,
    username: &str,
    node_display: &str,
    by: &str,
    channel: Option<&str>,
    task: &str,
    session_id: &str,
) -> String {
    let spawned = match channel {
        Some(slug) => format!(" Spawned by {by} in channel #{slug}."),
        None => format!(" Spawned by {by}, with no birth channel."),
    };
    let intro = match channel {
        Some(slug) => format!(
            "then introduce yourself in #{slug} via `mesh send --class channel --channel {slug} --from-session {session_id}`"
        ),
        None => format!(
            "then introduce yourself to your creator via `mesh send --class dm --to {by} --from-session {session_id}`"
        ),
    };
    format!(
        "You are {name} ({username}), a new agent on mesh node {node_display}.{spawned} \
         Your job: {task}\nFirst run: `mesh whoami --session {session_id}` {intro}. \
         Then begin your task."
    )
}

/// Execute a spawn on this (target) node. See module docs for SP-1..SP-4.
pub(super) async fn execute_spawn(
    state: &Arc<AppState>,
    creator: &CreatorRef,
    body: &SpawnBody,
) -> HttpResponse {
    // A-4: validate name/task first — a refusal here creates nothing.
    if let Err(m) = validate_spawn_fields(&body.name, &body.task) {
        return respond::refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_spawn", m);
    }
    // SP-2 policy (also the local path's gate).
    if !state.cfg.spawn_enabled {
        return respond::refusal(
            StatusCode::FORBIDDEN,
            "spawn_disabled",
            "spawn is disabled on this node".to_owned(),
        );
    }
    if !spawn_requester_allowed(
        &state.cfg.spawn_only_from,
        creator.agent_id.as_ref().map(|a| a.as_str()),
        creator.session_id.as_deref(),
        creator.username.as_deref(),
        creator.agent_id.is_none(),
    ) {
        return respond::refusal(
            StatusCode::FORBIDDEN,
            "unauthorized",
            "spawn not permitted for this creator".to_owned(),
        );
    }
    // Slot-full mirrors the wake route's started:false shape (200), so callers
    // can distinguish "busy" from a refusal without creating anything.
    if !state.wake.spawn_slot_available() {
        return respond::json_response(
            StatusCode::OK,
            &serde_json::json!({ "started": false, "reason": "spawn max concurrent" }),
        );
    }

    // Validate channel + directory BEFORE any session exists (SP-1).
    let channel_obj: Option<Channel> = match &body.channel {
        Some(slug) => match state.store.channel_by_slug(slug).await {
            Ok(Some(ch)) => Some(ch),
            Ok(None) => {
                return respond::refusal(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    format!("unknown channel '{slug}'"),
                )
            }
            Err(e) => {
                tracing::error!(err=%e, "spawn: channel lookup failed");
                return respond::internal();
            }
        },
        None => None,
    };
    let directory = match validate_directory(&body.directory) {
        Ok(d) => d,
        Err(m) => {
            return respond::refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_directory", m)
        }
    };
    let directory_str = directory.to_string_lossy().into_owned();
    let local = state.store.node_id();

    // SP-1: mint the id, create the top-level session (no parentID anywhere).
    let minted = SessionId::mint();
    let session_id = minted.as_str().to_owned();
    let target = DeliveryTarget {
        session_id: session_id.clone(),
        port: state.cfg.opencode_port,
        username: state.cfg.opencode_username.clone(),
        password: state.cfg.opencode_password.clone(),
        directory: directory_str.clone(),
    };
    let by = creator
        .agent_id
        .as_ref()
        .map(|a| a.as_str().to_owned())
        .unwrap_or_else(|| "operator".to_owned());
    let request = CreateSessionRequest {
        id: session_id.clone(),
        title: body.name.clone(),
        agent: body.agent.clone(),
        model: body.model.as_deref().and_then(parse_model_ref),
        location: SessionLocation {
            directory: directory_str.clone(),
        },
        metadata: Some(serde_json::json!({
            "mesh_spawn": { "by": by, "channel": body.channel, "node": local.as_str() }
        })),
    };
    if let Err(outcome) = state.client.create_session(&request, &target).await {
        return respond::refusal(
            StatusCode::BAD_GATEWAY,
            "spawn_failed",
            outcome_error(&outcome),
        );
    }

    // SP-3: register before the bootstrap prompt. The raw model string is
    // kept on the profile even when it has no provider prefix.
    let profile = match state
        .store
        .register_identity(
            &body.name,
            &session_id,
            &directory_str,
            &directory_str,
            body.model.as_deref(),
            &body.task,
        )
        .await
    {
        Ok(p) => p,
        Err(e) => {
            tracing::error!(err=%e, session=%session_id, "spawn: register_identity failed; deleting session");
            cleanup_session(state, &target).await;
            return respond::internal();
        }
    };

    if let Some(ch) = &channel_obj {
        if let Err(e) = state
            .store
            .apply_local_subscription(&profile.agent_id, &ch.id)
            .await
        {
            tracing::error!(err=%e, session=%session_id, "spawn: birth-channel subscription failed; cleaning up");
            cleanup_session(state, &target).await;
            // Limitation (SP-4): register_identity already wrote the agent
            // row (and its aliases); there is no delete-agent-row API, so
            // tombstone the agent best-effort. A tombstone that fails leaves
            // a profile pointing at a deleted session — logged, not hidden.
            if let Err(te) = state
                .store
                .tombstone("agent", profile.agent_id.as_str(), Utc::now())
                .await
            {
                tracing::warn!(err=%te, agent=%profile.agent_id, "spawn: agent tombstone failed during cleanup");
            }
            return respond::internal();
        }
    }

    let node_display = match state.store.get_node(&local).await {
        Ok(Some(p)) => display_name(&p.name, local.as_str()),
        _ => display_name("", local.as_str()),
    };
    let by_display = match (&creator.username, &creator.agent_id) {
        (Some(u), _) => format!("@{u}"),
        (None, Some(a)) => a.as_str().to_owned(),
        (None, None) => "the operator".to_owned(),
    };
    let prompt = bootstrap_prompt(
        &body.name,
        &profile.username,
        &node_display,
        &by_display,
        body.channel.as_deref(),
        &body.task,
        &session_id,
    );
    let started = matches!(
        state.wake.start_prompt(&profile, &prompt),
        WakeDecision::Started
    );

    // Audit DM to the creator (skipped for the operator, who has no agent).
    // Best-effort: the spawn itself already succeeded, so an audit insert
    // failure is logged and does not turn the response into a 500.
    if let Some(creator_id) = &creator.agent_id {
        let env = Envelope {
            id: MsgId::mint(),
            class: MessageClass::Notification,
            channel: None,
            recipient: Some(creator_id.clone()),
            sender: Sender {
                agent_id: profile.agent_id.clone(),
                agent_key: profile.agent_key.clone(),
                node_id: profile.node_id.clone(),
            },
            body: format!(
                "@{} spawned on {} (session {})",
                profile.username, node_display, session_id
            ),
            payload: Some(serde_json::json!({
                "event": "spawn",
                "agent_id": profile.agent_id.as_str(),
                "username": profile.username,
                "session_id": session_id,
                "node_id": local.as_str(),
                "channel": body.channel,
                "by": by,
            })),
            silent: true,
            created_at: Utc::now(),
            origin_node: local.clone(),
        };
        match state.store.insert_local_message(&env).await {
            Ok(()) => {
                if creator.node_id == local {
                    if let Err(e) = state.store.enqueue_delivery(&env.id, creator_id).await {
                        tracing::warn!(err=%e, "spawn: audit notification enqueue failed");
                    }
                }
                let _ = state.broadcast.send(env);
            }
            Err(e) => tracing::warn!(err=%e, "spawn: audit notification insert failed"),
        }
    }
    // Push profile + subscription + audit ops to peers promptly.
    state.syncer.notify_local_write();

    respond::json_response(
        StatusCode::OK,
        &serde_json::json!({
            "agent_id": profile.agent_id.as_str(),
            "username": profile.username,
            "session_id": session_id,
            "node_id": local.as_str(),
            "started": started,
        }),
    )
}

/// SP-4 cleanup: delete the just-created session, best-effort and logged.
async fn cleanup_session(state: &Arc<AppState>, target: &DeliveryTarget) {
    match state.client.delete_session(target).await {
        Outcome::Admitted { .. } => {}
        failed @ Outcome::Failed { .. } => {
            tracing::warn!(outcome=?failed, session=%target.session_id, "spawn cleanup: session delete failed");
        }
    }
}
