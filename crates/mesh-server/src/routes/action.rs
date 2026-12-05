//! CR-002 routes: `POST /api/wake` and `POST /api/interrupt`. Both resolve
//! target and caller, apply node policy, and act through `WakeManager`.
//!
//! Invariants: W-1 (a sender cannot force a wake past policy), I-1 (an
//! interrupt on an idle session yields `interrupted:false`, not an error),
//! I-2 (every interrupt appends an auditable `notification` to the target).

use std::sync::Arc;

use chrono::Utc;
use hyper::body::Incoming;
use hyper::{Request, StatusCode};
use http_body_util::BodyExt;

use mesh_domain::{AgentId, AgentProfile, Envelope, MessageClass, MsgId, Sender};
use mesh_opencode::Outcome;
use serde::Deserialize;

use crate::auth::{caller_from_parts, is_operator};
use crate::respond::{self, HttpResponse};
use crate::state::AppState;
use crate::wake::WakeDecision;

#[derive(Deserialize)]
struct WakeBody {
    target: String,
    #[serde(default)]
    from_session: Option<String>,
    #[serde(default)]
    class: Option<String>,
    /// Optional task text handed to the headless run. Without it the run has
    /// nothing to do, so a wake should normally carry one.
    #[serde(default)]
    prompt: Option<String>,
}

#[derive(Deserialize)]
struct InterruptBody {
    target: String,
    #[serde(default)]
    from_session: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

/// `POST /api/wake` — policy-gated headless wake.
pub async fn wake(state: Arc<AppState>, req: Request<Incoming>) -> HttpResponse {
    let (parts, bytes) = match split_request(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body: WakeBody = match decode(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let requester = resolve_requester(&state, &parts, &body.from_session).await;

    let profile = match resolve_profile(&state, &body.target).await {
        Ok(p) => p,
        Err(r) => return r,
    };

    // Class gate (node policy, W-1): a requested class must be auto-wake
    // eligible. Absent class is allowed (the caller is not specifying one).
    if let Some(class) = &body.class {
        if !state.cfg.wake_classes.iter().any(|c| c == class) {
            return started_response(false, "class not allowed");
        }
    }

    if !state.wake.requester_allowed(requester.as_ref()) {
        return started_response(false, "sender not permitted");
    }
    let requester_id = requester
        .as_ref()
        .map(|a| a.agent_id.clone())
        .unwrap_or_else(|| mesh_domain::AgentId::new("agent_operator"));
    match state.wake.try_start_with(&profile, &requester_id, body.prompt.as_deref()) {
        WakeDecision::Started => started_response(true, ""),
        WakeDecision::Skipped(reason) => started_response(false, reason),
    }
}

/// `POST /api/interrupt` — stop a stuck target, appending an audit notification.
pub async fn interrupt(state: Arc<AppState>, req: Request<Incoming>) -> HttpResponse {
    let (parts, bytes) = match split_request(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body: InterruptBody = match decode(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let requester = resolve_requester(&state, &parts, &body.from_session).await;

    let profile = match resolve_profile(&state, &body.target).await {
        Ok(p) => p,
        Err(r) => return r,
    };

    // Policy gate: operator/UI always allowed; otherwise the allow-list
    // (agent_id, session id, or username).
    if !interrupt_requester_allowed(&requester, &state.cfg.interrupt_only_from) {
        return respond::refusal(
            StatusCode::FORBIDDEN,
            "unauthorized",
            "interrupt not permitted".to_owned(),
        );
    }
    let requester_id = requester
        .as_ref()
        .map(|a| a.agent_id.clone())
        .unwrap_or_else(|| mesh_domain::AgentId::new("agent_operator"));

    // I-1: an idle session is not an error — we just report interrupted:false.
    let delivery = state.wake.delivery_target(&profile);
    let idle = state.client.is_idle(&delivery).await;
    let interrupted = interrupted_from(idle, &state.wake.interrupt(&profile).await);

    // I-2: append the auditable notification addressed to the target.
    if let Err(r) = append_interrupt_notification(
        &state,
        &requester_id,
        &profile,
        body.reason.as_deref(),
        interrupted,
    )
    .await
    {
        return r;
    }

    respond::json_response(
        StatusCode::OK,
        &serde_json::json!({ "interrupted": interrupted }),
    )
}

/// I-1: derivation of the wire `interrupted` boolean. Pure; unit-tested.
/// I-1: an idle session is not an error — report `interrupted:false`.
/// `is_idle` is `Option` (None = unknown); unknown means attempt the interrupt.
fn interrupted_from(idle: Option<bool>, outcome: &Outcome) -> bool {
    if idle == Some(true) {
        false
    } else {
        matches!(outcome, Outcome::Admitted { .. })
    }
}

/// I-2: the audit notification payload shape. Pure; unit-tested.
fn interrupt_payload(by: &str, reason: Option<&str>, interrupted: bool) -> serde_json::Value {
    serde_json::json!({
        "event": "interrupt",
        "by": by,
        "reason": reason,
        "interrupted": interrupted,
    })
}

async fn append_interrupt_notification(
    state: &Arc<AppState>,
    by: &AgentId,
    target: &AgentProfile,
    reason: Option<&str>,
    interrupted: bool,
) -> Result<(), HttpResponse> {
    let sender = sender_for(state, by).await;
    let env = Envelope {
        id: MsgId::mint(),
        class: MessageClass::Notification,
        channel: None,
        recipient: Some(target.agent_id.clone()),
        sender,
        body: String::new(),
        payload: Some(interrupt_payload(by.as_str(), reason, interrupted)),
        silent: true,
        created_at: Utc::now(),
        origin_node: state.store.node_id(),
    };

    // Same insert + sync path as messages::send.
    if let Err(e) = state.store.insert_local_message(&env).await {
        tracing::error!(err=%e, "interrupt notification insert failed");
        return Err(respond::internal());
    }
    if state.store.node_id() == target.node_id {
        if let Err(e) = state.store.enqueue_delivery(&env.id, &target.agent_id).await {
            tracing::warn!(err=%e, "interrupt notification enqueue failed");
        }
    }
    state.syncer.notify_local_write();
    let _ = state.broadcast.send(env.clone());
    Ok(())
}

fn started_response(started: bool, reason: &str) -> HttpResponse {
    respond::json_response(
        StatusCode::OK,
        &serde_json::json!({ "started": started, "reason": reason }),
    )
}

/// Resolve the acting agent id: `from_session` wins when it resolves, else the
/// caller (operator/UI).
async fn resolve_requester(
    state: &Arc<AppState>,
    parts: &hyper::http::request::Parts,
    from_session: &Option<String>,
) -> Option<AgentProfile> {
    if let Some(sid) = from_session {
        if !sid.trim().is_empty() {
            if let Ok(Some(a)) = state.store.agent_by_session(sid).await {
                return Some(a);
            }
        }
    }
    // Header-named agent, if any.
    let caller = caller_from_parts(parts, state.as_ref()).await;
    if caller.is_operator {
        None
    } else {
        state.store.get_agent(&caller.agent_id).await.ok().flatten()
    }
}

/// Interrupt allow-list: agent_id, session id, or username; None = operator.
fn interrupt_requester_allowed(requester: &Option<AgentProfile>, list: &[String]) -> bool {
    match requester {
        None => true,
        Some(a) => {
            if list.is_empty() {
                return false;
            }
            list.iter().any(|e| {
                e == a.agent_id.as_str() || e == &a.session_id || e == &a.username
            })
        }
    }
}

/// Resolve a handle to a full agent profile (404 + didYouMean for unknown).
async fn resolve_profile(state: &Arc<AppState>, handle: &str) -> Result<AgentProfile, HttpResponse> {
    let resolved = match state.store.resolve_handle(handle).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return Err(respond::json_response(
                StatusCode::NOT_FOUND,
                &serde_json::json!({
                    "error": {
                        "code": "not_found",
                        "message": format!("unknown address '{handle}'"),
                        "didYouMean": []
                    }
                }),
            ))
        }
        Err(_) => return Err(respond::internal()),
    };
    match state.store.get_agent(&resolved.agent_id).await {
        Ok(Some(p)) => Ok(p),
        _ => Err(respond::internal()),
    }
}

async fn sender_for(state: &Arc<AppState>, agent_id: &AgentId) -> Sender {
    if is_operator(agent_id) {
        Sender {
            agent_id: agent_id.clone(),
            agent_key: format!("operator@{}", state.store.node_id()),
            node_id: state.store.node_id(),
        }
    } else if let Ok(Some(a)) = state.store.get_agent(agent_id).await {
        Sender {
            agent_id: a.agent_id,
            agent_key: a.agent_key,
            node_id: a.node_id,
        }
    } else {
        Sender {
            agent_id: agent_id.clone(),
            agent_key: "unknown".to_owned(),
            node_id: state.store.node_id(),
        }
    }
}

/// Split a request into its head (kept for identity) and raw body bytes, so the
/// caller can resolve the requester from headers and then parse the body.
async fn split_request(
    req: Request<Incoming>,
) -> Result<(hyper::http::request::Parts, hyper::body::Bytes), HttpResponse> {
    let (parts, body) = req.into_parts();
    let bytes = match body.collect().await {
        Ok(c) => c.to_bytes(),
        Err(e) => {
            return Err(respond::refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_body",
                e.to_string(),
            ))
        }
    };
    Ok((parts, bytes))
}

fn decode<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<T, HttpResponse> {
    serde_json::from_slice(bytes).map_err(|e| {
        respond::refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_body",
            e.to_string(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mesh_opencode::Outcome;

    // invariant: I-1 — an interrupt on an idle target yields false, not an
    // error; a live, admitted interrupt yields true.
    #[test]
    fn i1_idle_is_false_not_error() {
        assert!(!interrupted_from(Some(true), &Outcome::Admitted { status: 200 }));
        assert!(interrupted_from(Some(false), &Outcome::Admitted { status: 200 }));
        assert!(!interrupted_from(Some(false), &Outcome::Failed { status: None, error: "x".into() }));
    }

    // invariant: I-2 — the audit notification payload records event/by/reason/
    // interrupted.
    #[test]
    fn i2_interrupt_payload_shape() {
        let p = interrupt_payload("ag_1", Some("stuck"), true);
        assert_eq!(p["event"], "interrupt");
        assert_eq!(p["by"], "ag_1");
        assert_eq!(p["reason"], "stuck");
        assert_eq!(p["interrupted"], true);
        let p2 = interrupt_payload("ag_2", None, false);
        assert!(p2["reason"].is_null());
        assert_eq!(p2["interrupted"], false);
    }
}
