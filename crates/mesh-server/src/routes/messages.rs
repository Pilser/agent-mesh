//! `/api/messages*` routes: send (the send path from WP-M05), query, get one,
//! and the operator inbox `/api/replies`.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use hyper::body::Incoming;
use hyper::{Request, StatusCode};

use mesh_domain::{
    validate_body_size, validate_class_target, validate_payload_size, AgentId, Envelope,
    MessageClass, MsgId, Sender,
};
use mesh_store::MsgFilter;
use serde::Deserialize;

use crate::auth::{caller_for, is_operator};
use crate::respond::{self, HttpResponse};
use crate::state::{AppState, OPERATOR_AGENT_ID};
use crate::wake::WakeDecision;

/// The client-supplied part of a send. Server-set fields (`id`, `sender`,
/// `created_at`, `origin_node`) are simply not part of this shape, so any
/// client value for them is ignored by serde (A-3).
///
/// CR-001 adds `from_session` (the sender's OpenCode session id) and `to`
/// (an agent_id / username / session / `all`). `recipient`/`channel` remain
/// accepted for the UI and older clients.
#[derive(Deserialize)]
struct SendBody {
    class: MessageClass,
    recipient: Option<AgentId>,
    channel: Option<String>,
    body: String,
    #[serde(default)]
    payload: Option<serde_json::Value>,
    #[serde(default)]
    silent: bool,
    #[serde(default)]
    from_session: Option<String>,
    #[serde(default)]
    to: Option<String>,
}

pub async fn send(state: Arc<AppState>, req: Request<Incoming>) -> HttpResponse {
    let fallback_caller = caller_for(&req, state.as_ref()).await;
    let body = match respond::collect_body(req).await {
        Ok(b) => b,
        Err(e) => return respond::refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_body", e),
    };
    let input: SendBody = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return respond::refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_body",
                e.to_string(),
            )
        }
    };

    // A-4: validate fully (all 4xx) before any store write. These checks are
    // pure; recipient/channel resolution below are reads, not writes.
    if let Err(e) = validate_body_size(&input.body) {
        return respond::from_domain(e);
    }
    if let Some(p) = &input.payload {
        if let Err(e) = validate_payload_size(p) {
            return respond::from_domain(e);
        }
    }
    if let Some(ch) = &input.channel {
        if let Err(e) = mesh_domain::validate_slug(ch) {
            return respond::from_domain(e);
        }
    }
    // Class↔target rules. When `to` supplies the target, it satisfies the
    // `dm` recipient requirement; the other rules are unchanged. `to` never
    // targets a channel message (those fan out to subscribers via `channel`).
    if input.to.is_some() && input.class != MessageClass::Dm {
        if input.class == MessageClass::Channel {
            return respond::refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_target",
                "channel messages target subscribers via 'channel', not 'to'".to_owned(),
            );
        }
        if let Err(e) = validate_class_target(
            input.class,
            input.channel.as_deref(),
            None,
            input.payload.as_ref(),
        ) {
            return respond::from_domain(e);
        }
    } else if input.to.is_none() {
        if let Err(e) = validate_class_target(
            input.class,
            input.channel.as_deref(),
            input.recipient.as_ref(),
            input.payload.as_ref(),
        ) {
            return respond::from_domain(e);
        }
    }

    // Sender resolution (P-4): `from_session` proves the sender; the agent is
    // resolved (and registered on first sight). A client-supplied `sender` is
    // never read — the shape above has no such field.
    let sender = if let Some(sid) = &input.from_session {
        let agent = match state.store.agent_by_session(sid).await {
            Ok(Some(a)) => a,
            Ok(None) => match state
                .store
                .register_identity("agent", sid, "", "", None, "")
                .await
            {
                Ok(a) => a,
                Err(_) => return respond::internal(),
            },
            Err(_) => return respond::internal(),
        };
        Sender {
            agent_id: agent.agent_id.clone(),
            agent_key: agent.agent_key.clone(),
            node_id: agent.node_id.clone(),
        }
    } else {
        // Fall back to X-Agent-Id / operator (UI + older clients).
        Sender {
            agent_id: fallback_caller.agent_id.clone(),
            agent_key: fallback_caller.agent_key.clone(),
            node_id: fallback_caller.node_id.clone(),
        }
    };

    // Resolve the recipient set (reads only). On any 4xx we return before the
    // first write.
    let (recipients, env_recipient) =
        match resolve_targets(&state, input.class, input.channel.as_deref(), input.recipient.clone(), input.to.as_deref())
            .await
        {
            Ok(r) => r,
            Err(r) => return r,
        };

    // Server mints id/created_at/origin_node; sender is always the resolved
    // agent, never client-supplied (A-3, P-3/P-4).
    let now = Utc::now();
    let env = Envelope {
        id: MsgId::mint(),
        class: input.class,
        channel: input.channel,
        recipient: env_recipient,
        sender,
        body: input.body,
        payload: input.payload,
        silent: input.silent,
        created_at: now,
        origin_node: state.store.node_id(),
    };

    if let Err(e) = state.store.insert_local_message(&env).await {
        tracing::error!(err=%e, "insert message failed");
        return respond::internal();
    }

    // Enqueue a delivery intent per local, non-operator recipient (D-1, D-5).
    let self_node = state.store.node_id();
    for agent_id in &recipients {
        if is_operator(agent_id) {
            continue;
        }
        if let Ok(Some(agent)) = state.store.get_agent(agent_id).await {
            if agent.node_id == self_node {
                if let Err(e) = state.store.enqueue_delivery(&env.id, agent_id).await {
                    tracing::warn!(err=%e, %agent_id, "enqueue delivery failed");
                }
            }
        }
    }

    // CR-002: node-policy wake hook. If the envelope requests a wake
    // (`payload.wake == true`) or the class auto-wakes, ask the manager to
    // start a headless run for each local recipient. Policy gating lives in
    // `WakeManager`; a skipped wake is logged, never blocking the response.
    if state.cfg.wake_enabled {
        let class_auto = state
            .cfg
            .wake_classes
            .iter()
            .any(|c| *c == class_name(env.class));
        let wake_requested = env
            .payload
            .as_ref()
            .and_then(|p| p.get("wake"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if wake_requested || class_auto {
            let sender_id = env.sender.agent_id.clone();
            // The delivered message IS the task: hand its body to the headless
            // run, otherwise a wake would be an idle turn that does nothing.
            let prompt = env.body.as_str();
            for agent_id in &recipients {
                if is_operator(agent_id) {
                    continue;
                }
                if let Ok(Some(target)) = state.store.get_agent(agent_id).await {
                    // Only local recipients wake here (mirrors enqueue loop).
                    if target.node_id == self_node {
                        match state.wake.try_start_with(&target, &sender_id, Some(prompt)) {
                            WakeDecision::Started => {}
                            WakeDecision::Skipped(reason) => {
                                tracing::info!(%agent_id, reason, "wake skipped");
                            }
                        }
                    }
                }
            }
        }
    }

    // Fire-and-forget sync push; then fan out to SSE connections.
    state.syncer.notify_local_write();
    let _ = state.broadcast.send(env.clone());

    respond::json_response(StatusCode::CREATED, &env)
}

/// Whether `to=all` is allowed for a class (`protocol.md` §1): only broadcast
/// and notification fan out to every agent.
fn all_target_allowed(class: MessageClass) -> bool {
    !matches!(class, MessageClass::Dm)
}

/// The wire class word, used by the CR-002 wake-class policy.
fn class_name(class: MessageClass) -> &'static str {
    match class {
        MessageClass::Dm => "dm",
        MessageClass::Channel => "channel",
        MessageClass::Broadcast => "broadcast",
        MessageClass::Notification => "notification",
    }
}

/// The frozen 404 for an unknown address, carrying an empty `didYouMean` list.
fn not_found_handle(handle: &str) -> HttpResponse {
    respond::json_response(
        StatusCode::NOT_FOUND,
        &serde_json::json!({
            "error": {
                "code": "not_found",
                "message": format!("unknown address '{}'", handle),
                "didYouMean": []
            }
        }),
    )
}

/// Resolve the recipient `AgentId` set and the envelope `recipient` (the single
/// resolved target) for a send. Read-only; every 4xx here happens before any
/// write (A-4). When `to` is present it takes precedence over the legacy
/// `recipient`/`channel` keys (CR-001).
async fn resolve_targets(
    state: &Arc<AppState>,
    class: MessageClass,
    channel: Option<&str>,
    recipient: Option<AgentId>,
    to: Option<&str>,
) -> Result<(Vec<AgentId>, Option<AgentId>), HttpResponse> {
    if let Some(target) = to {
        if target == "all" {
            if !all_target_allowed(class) {
                return Err(respond::refusal(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid_target",
                    "to=all is not allowed for dm".to_owned(),
                ));
            }
            return match state.store.list_agents().await {
                Ok(agents) => Ok((agents.into_iter().map(|a| a.agent_id).collect(), None)),
                Err(_) => Err(respond::internal()),
            };
        }
        // Single handle: agent_id / username / session.
        return match state.store.resolve_handle(target).await {
            Ok(Some(r)) => Ok((vec![r.agent_id.clone()], Some(r.agent_id))),
            Ok(None) => Err(not_found_handle(target)),
            Err(_) => Err(respond::internal()),
        };
    }

    // Legacy recipient/channel path (UI + older clients).
    match class {
        MessageClass::Dm => {
            let r = match recipient {
                Some(r) => r,
                None => {
                    return Err(respond::refusal(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "invalid_target",
                        "dm requires recipient".to_owned(),
                    ))
                }
            };
            match state.store.get_agent(&r).await {
                Ok(Some(_)) => Ok((vec![r.clone()], Some(r))),
                Ok(None) => Err(respond::not_found("recipient agent")),
                Err(_) => Err(respond::internal()),
            }
        }
        MessageClass::Channel => {
            let slug = match channel {
                Some(s) => s,
                None => {
                    return Err(respond::refusal(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "invalid_target",
                        "channel requires slug".to_owned(),
                    ))
                }
            };
            match state.store.channel_by_slug(slug).await {
                Ok(Some(ch)) => state
                    .store
                    .subscribers(&ch.id.as_str())
                    .await
                    .map(|v| (v, None))
                    .map_err(|_| respond::internal()),
                Ok(None) => Err(respond::not_found(&format!("channel '{slug}'"))),
                Err(_) => Err(respond::internal()),
            }
        }
        MessageClass::Broadcast => state
            .store
            .list_agents()
            .await
            .map(|a| (a.into_iter().map(|x| x.agent_id).collect(), None))
            .map_err(|_| respond::internal()),
        MessageClass::Notification => {
            if let Some(r) = recipient {
                return Ok((vec![r.clone()], Some(r)));
            }
            if let Some(slug) = channel {
                match state.store.channel_by_slug(slug).await {
                    Ok(Some(ch)) => state
                        .store
                        .subscribers(&ch.id.as_str())
                        .await
                        .map(|v| (v, None))
                        .map_err(|_| respond::internal()),
                    Ok(None) => Err(respond::not_found(&format!("channel '{slug}'"))),
                    Err(_) => Err(respond::internal()),
                }
            } else {
                state
                    .store
                    .list_agents()
                    .await
                    .map(|a| (a.into_iter().map(|x| x.agent_id).collect(), None))
                    .map_err(|_| respond::internal())
            }
        }
    }
}

pub async fn list(state: Arc<AppState>, query: &HashMap<String, String>) -> HttpResponse {
    let filter = MsgFilter {
        channel: query.get("channel").cloned(),
        recipient: query.get("recipient").map(AgentId::new),
        class: query
            .get("class")
            .and_then(|c| serde_json::from_str::<MessageClass>(c).ok()),
        since: parse_since(query),
        limit: query
            .get("limit")
            .and_then(|l| l.parse().ok())
            .unwrap_or(0),
    };
    match state.store.messages(filter).await {
        Ok(v) => respond::json_response(StatusCode::OK, &v),
        Err(_) => respond::internal(),
    }
}

pub async fn get(state: Arc<AppState>, id: &str) -> HttpResponse {
    let mid = MsgId::new(id);
    let found = match state.store.messages(MsgFilter::default()).await {
        Ok(all) => all.into_iter().find(|e| e.id == mid),
        Err(_) => return respond::internal(),
    };
    let Some(env) = found else {
        return respond::not_found(&format!("message '{id}'"));
    };
    // Expose delivery state so a sender can ask "did it land?".
    let deliveries = match state.store.deliveries_for(&mid).await {
        Ok(rows) => rows
            .into_iter()
            .map(|d| {
                serde_json::json!({
                    "agent_id": d.agent_id.as_str(),
                    "state": d.state.as_str(),
                    "attempts": d.attempts,
                    "last_error": d.last_error,
                })
            })
            .collect::<Vec<_>>(),
        Err(_) => Vec::new(),
    };
    respond::json_response(
        StatusCode::OK,
        &serde_json::json!({ "message": env, "deliveries": deliveries }),
    )
}

/// Operator inbox: messages where `recipient == agent_operator`, newest first.
/// Each envelope carries `sender.agent_id`/`agent_key`, which the UI uses to
/// label which agent replied. (`D-5`: these are never enqueued for delivery.)
pub async fn replies(state: Arc<AppState>, query: &HashMap<String, String>) -> HttpResponse {
    let filter = MsgFilter {
        recipient: Some(AgentId::new(OPERATOR_AGENT_ID)),
        channel: None,
        class: None,
        since: parse_since(query),
        limit: query
            .get("limit")
            .and_then(|l| l.parse().ok())
            .unwrap_or(100),
    };
    match state.store.messages(filter).await {
        Ok(mut v) => {
            v.reverse(); // store returns ascending; replies are newest-first
            respond::json_response(StatusCode::OK, &v)
        }
        Err(_) => respond::internal(),
    }
}

fn parse_since(query: &HashMap<String, String>) -> Option<DateTime<Utc>> {
    query
        .get("since")
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;

    // invariant: A-3 — a client-supplied `id`/`sender`/`created_at` is
    // ignored: the body parses, and only the server mints those fields.
    #[test]
    fn client_set_fields_are_ignored() {
        let j = r#"{
            "class": "dm",
            "recipient": "ag_1",
            "body": "hi",
            "id": "msg_client-supplied",
            "sender": { "agent_id": "hack" },
            "created_at": "2020-01-01T00:00:00Z"
        }"#;
        let sb: SendBody = serde_json::from_str(j).unwrap();
        assert_eq!(sb.class, MessageClass::Dm);
        assert_eq!(sb.body, "hi");
        assert_eq!(sb.recipient, Some(AgentId::new("ag_1")));
    }

    // invariant: P-4 — `from_session` is captured and proves the sender; a
    // client-supplied `sender` is ignored (the shape has no such field, so
    // serde drops it and the message still parses).
    #[test]
    fn sender_is_resolved_from_session_forged_sender_ignored() {
        let j = r#"{
            "class": "dm",
            "from_session": "ses_abcd1234",
            "to": "planner-3f2a",
            "body": "hi",
            "sender": { "agent_id": "hack" }
        }"#;
        let sb: SendBody = serde_json::from_str(j).unwrap();
        assert_eq!(sb.from_session.as_deref(), Some("ses_abcd1234"));
        assert_eq!(sb.to.as_deref(), Some("planner-3f2a"));
        assert!(sb.recipient.is_none());
        // Parsing succeeded despite the forged `sender`: it is not part of the
        // accepted shape, so the server never reads it (P-3/P-4).
    }

    // invariant: CR-001 — `to=all` is rejected for `dm` (only broadcast and
    // notification fan out to every agent).
    #[test]
    fn all_target_is_rejected_for_dm() {
        assert!(!all_target_allowed(MessageClass::Dm));
        assert!(all_target_allowed(MessageClass::Broadcast));
        assert!(all_target_allowed(MessageClass::Notification));
    }
}
