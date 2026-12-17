//! `/api/messages*` routes: send (the send path from WP-M05, WP-M12 scoped),
//! query, get one, and the operator inbox `/api/replies`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, SecondsFormat, Utc};
use hyper::body::Incoming;
use hyper::{Request, StatusCode};

use mesh_domain::{
    validate_body_size, validate_class_target, validate_payload_size, AgentId, Envelope,
    MessageClass, MsgId,
};
use mesh_store::MsgFilter;
use serde::Deserialize;

use crate::auth::{
    caller_for, is_operator, sender_by_agent_id, sender_from_profile, sender_operator, Caller,
};
use crate::respond::{self, HttpResponse};
use crate::state::{AppState, OPERATOR_AGENT_ID};
use crate::wake::WakeDecision;

/// Default and hard-cap page sizes for `GET /api/messages` (V-5).
const DEFAULT_LIMIT: usize = 5;
const MAX_LIMIT: usize = 100;

/// The client-supplied part of a send (WP-M12). Every message names a
/// `channel`; `dm` carries one or more `recipients`, while `broadcast` and
/// `notification` forbid them. Legacy `recipient`/`to` keys are not part of
/// this shape and are ignored by serde. Server-set fields (`id`, `sender`,
/// `created_at`, `origin_node`) are simply not accepted (A-3).
#[derive(Deserialize)]
struct SendBody {
    class: MessageClass,
    channel: String,
    #[serde(default)]
    recipients: Vec<AgentId>,
    body: String,
    #[serde(default)]
    payload: Option<serde_json::Value>,
    #[serde(default)]
    silent: bool,
    #[serde(default)]
    from_session: Option<String>,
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

    // A-4: validate fully (all 4xx) before any store write. Class rules
    // enforce a valid slug, dm recipients non-empty/unique, and empty
    // recipients for broadcast/notification (plus required payload).
    if let Err(e) = validate_body_size(&input.body) {
        return respond::from_domain(e);
    }
    if let Some(p) = &input.payload {
        if let Err(e) = validate_payload_size(p) {
            return respond::from_domain(e);
        }
    }
    if let Err(e) = validate_class_target(
        input.class,
        &input.channel,
        &input.recipients,
        input.payload.as_ref(),
    ) {
        return respond::from_domain(e);
    }

    // The channel must exist and not be deleted (V-1/V-3).
    let channel_obj = match state.store.channel_by_slug(&input.channel).await {
        Ok(Some(ch)) => ch,
        Ok(None) => return respond::not_found(&format!("channel '{}'", input.channel)),
        Err(_) => return respond::internal(),
    };

    // V-2: every DM recipient must be an existing non-deleted agent AND an
    // active member of the channel. Refuse before any write (A-4).
    if input.class == MessageClass::Dm {
        let active: HashSet<AgentId> = match state.store.list_agents().await {
            Ok(v) => v.into_iter().map(|a| a.agent_id).collect(),
            Err(_) => return respond::internal(),
        };
        for r in &input.recipients {
            let subscribed = active.contains(r)
                && matches!(
                    state.store.is_subscribed(r, &input.channel).await,
                    Ok(true)
                );
            if !subscribed {
                return respond::refusal(
                    StatusCode::FORBIDDEN,
                    "not_member",
                    format!(
                        "agent '{}' is not subscribed to channel '{}'",
                        r.as_str(),
                        input.channel
                    ),
                );
            }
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
        sender_from_profile(&state.store, &agent).await
    } else {
        // Fall back to X-Agent-Id / operator (UI + older clients).
        match sender_by_agent_id(&state.store, &fallback_caller.agent_id).await {
            Some(sender) => sender,
            None => sender_operator(&state.store).await,
        }
    };

    // V-1: an agent sender must be an active channel member; operator excepted.
    if !is_operator(&sender.agent_id) {
        match state.store.is_subscribed(&sender.agent_id, &input.channel).await {
            Ok(true) => {}
            Ok(false) => return respond::not_member(&input.channel),
            Err(_) => return respond::internal(),
        }
    }

    // Delivery/wake targets: dm -> explicit recipients; broadcast/notification
    // -> active subscribers of the channel.
    let delivery_targets = match input.class {
        MessageClass::Dm => input.recipients.clone(),
        MessageClass::Broadcast | MessageClass::Notification => {
            match state.store.subscribers(channel_obj.id.as_str()).await {
                Ok(v) => v,
                Err(_) => return respond::internal(),
            }
        }
    };

    // Server mints id/created_at/origin_node; sender is always the resolved
    // agent, never client-supplied (A-3, P-3/P-4).
    let now = Utc::now();
    let env = Envelope {
        id: MsgId::mint(),
        class: input.class,
        channel: input.channel,
        recipients: input.recipients,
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

    // Enqueue a delivery intent per local, non-operator, non-self target
    // (D-1, D-5; no self-echo or self-wake for any class). Local recipients
    // successfully enqueued are tracked: steer delivery will wake their
    // session, so the headless wake hook below must skip them (a wake run
    // would duplicate the message, unlabeled).
    let self_node = state.store.node_id();
    let mut enqueued: HashSet<AgentId> = HashSet::new();
    for agent_id in &delivery_targets {
        if is_operator(agent_id) || skip_self_echo(&env.sender.agent_id, agent_id) {
            continue;
        }
        if let Ok(Some(agent)) = state.store.get_agent(agent_id).await {
            if agent.node_id == self_node {
                match state.store.enqueue_delivery(&env.id, agent_id).await {
                    Ok(_) => {
                        enqueued.insert(agent_id.clone());
                    }
                    Err(e) => {
                        tracing::warn!(err=%e, %agent_id, "enqueue delivery failed");
                    }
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
            // Duplicate-wake fix: skip local recipients already enqueued
            // above (their steer delivery wakes the session). Only local
            // recipients NOT enqueued (e.g. enqueue error) still wake.
            for agent_id in wake_targets(&delivery_targets, &enqueued) {
                if is_operator(agent_id) || skip_self_echo(&sender_id, agent_id) {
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

    // Channel rules (best-effort, never fails the send): `@username`
    // mentions in the body trigger a rules dm to each tagged member.
    crate::routes::rules::send_rules_to_mentions(&state, &env).await;

    respond::json_response(StatusCode::CREATED, &env)
}

/// The wire class word, used by the CR-002 wake-class policy.
fn class_name(class: MessageClass) -> &'static str {
    match class {
        MessageClass::Dm => "dm",
        MessageClass::Broadcast => "broadcast",
        MessageClass::Notification => "notification",
    }
}

/// No delivery/wake echoes back to the sender, for any class (WP-M12 D-2).
fn skip_self_echo(sender: &AgentId, agent: &AgentId) -> bool {
    agent == sender
}

/// Wake targets after the duplicate-wake fix: every delivery target except
/// those already successfully enqueued for local steer delivery (steer
/// wakes the session; a headless wake run would duplicate the message
/// unlabeled). Pure; unit-tested.
fn wake_targets<'a>(targets: &'a [AgentId], enqueued: &HashSet<AgentId>) -> Vec<&'a AgentId> {
    targets
        .iter()
        .filter(|a| !enqueued.contains(*a))
        .collect()
}

/// Parse the history query string into a store filter (`limit` set to
/// `limit + 1` for cursor detection) and the effective page limit. Query
/// parse errors are 422 `invalid_body`.
fn parse_list_query(query: &HashMap<String, String>) -> Result<(MsgFilter, usize), String> {
    let class = match query.get("class").map(String::as_str) {
        None => None,
        Some("dm") => Some(MessageClass::Dm),
        Some("broadcast") => Some(MessageClass::Broadcast),
        Some("notification") => Some(MessageClass::Notification),
        Some(other) => {
            return Err(format!(
                "invalid 'class': '{other}' (expected dm, broadcast, or notification)"
            ))
        }
    };
    let since = parse_ts(query, "since")?;
    let before = parse_ts(query, "before")?;
    let limit = match query.get("limit") {
        None => DEFAULT_LIMIT,
        Some(raw) => {
            let n: usize = raw
                .parse()
                .map_err(|_| format!("invalid 'limit': '{raw}'"))?;
            n.clamp(1, MAX_LIMIT)
        }
    };
    let filter = MsgFilter {
        channel: query.get("channel").cloned(),
        class,
        since,
        before,
        limit: limit + 1,
    };
    Ok((filter, limit))
}

fn parse_ts(query: &HashMap<String, String>, key: &str) -> Result<Option<DateTime<Utc>>, String> {
    match query.get(key) {
        None => Ok(None),
        Some(raw) => DateTime::parse_from_rfc3339(raw)
            .map(|d| Some(d.with_timezone(&Utc)))
            .map_err(|e| format!("invalid '{key}': {e}")),
    }
}

pub async fn list(
    state: Arc<AppState>,
    caller: &Caller,
    query: &HashMap<String, String>,
) -> HttpResponse {
    let (filter, limit) = match parse_list_query(query) {
        Ok(v) => v,
        Err(msg) => return respond::refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_body", msg),
    };
    let caller_opt = if caller.is_operator {
        None
    } else {
        Some(caller.agent_id.clone())
    };
    let mut rows = match state
        .store
        .messages_visible(caller_opt.as_ref(), filter)
        .await
    {
        Ok(v) => v,
        Err(_) => return respond::internal(),
    };
    let next = if rows.len() > limit {
        rows.truncate(limit);
        rows.last().map(|e| {
            e.created_at
                .to_rfc3339_opts(SecondsFormat::Micros, true)
        })
    } else {
        None
    };
    respond::json_response(
        StatusCode::OK,
        &serde_json::json!({ "messages": rows, "next": next }),
    )
}

pub async fn get(state: Arc<AppState>, caller: &Caller, id: &str) -> HttpResponse {
    let mid = MsgId::new(id);
    let caller_opt = if caller.is_operator {
        None
    } else {
        Some(caller.agent_id.clone())
    };
    let found = match state.store.message_visible(caller_opt.as_ref(), &mid).await {
        Ok(Some(env)) => env,
        Ok(None) => return respond::not_found(&format!("message '{id}'")),
        Err(_) => return respond::internal(),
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
        &serde_json::json!({ "message": found, "deliveries": deliveries }),
    )
}

/// Operator inbox: DMs whose `recipients` include `agent_operator`, newest
/// first. Each envelope carries `sender.agent_id`/`agent_key`, which the UI
/// uses to label which agent replied. (`D-5`: never enqueued for delivery.)
pub async fn replies(state: Arc<AppState>, query: &HashMap<String, String>) -> HttpResponse {
    let since = match parse_ts(query, "since") {
        Ok(v) => v,
        Err(msg) => return respond::refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_body", msg),
    };
    let limit = match query.get("limit") {
        None => 100,
        Some(raw) => match raw.parse::<usize>() {
            Ok(n) => n,
            Err(_) => {
                return respond::refusal(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid_body",
                    format!("invalid 'limit': '{raw}'"),
                )
            }
        },
    };
    let op_id = AgentId::new(OPERATOR_AGENT_ID);
    let filter = MsgFilter {
        channel: None,
        class: Some(MessageClass::Dm),
        since,
        before: None,
        limit: 0,
    };
    match state.store.messages(filter).await {
        Ok(all) => {
            let mut v: Vec<Envelope> = all
                .into_iter()
                .filter(|e| e.recipients.contains(&op_id))
                .collect();
            v.truncate(limit);
            respond::json_response(StatusCode::OK, &v)
        }
        Err(_) => respond::internal(),
    }
}

#[cfg(test)]
mod tests;
