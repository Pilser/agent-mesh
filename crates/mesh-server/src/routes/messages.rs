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

/// The client-supplied part of a send. Server-set fields (`id`, `sender`,
/// `created_at`, `origin_node`) are simply not part of this shape, so any
/// client value for them is ignored by serde (A-3).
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
}

pub async fn send(state: Arc<AppState>, req: Request<Incoming>) -> HttpResponse {
    let caller = caller_for(&req, state.as_ref()).await;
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
    if let Err(e) = validate_class_target(
        input.class,
        input.channel.as_deref(),
        input.recipient.as_ref(),
        input.payload.as_ref(),
    ) {
        return respond::from_domain(e);
    }
    if let Some(ch) = &input.channel {
        if let Err(e) = mesh_domain::validate_slug(ch) {
            return respond::from_domain(e);
        }
    }

    // Resolve the recipient set (reads only). On any 4xx we return before the
    // first write.
    let recipients = match resolve_recipients(&state, input.class, input.channel.as_deref(), input.recipient.clone()).await {
        Ok(r) => r,
        Err(r) => return r,
    };

    // Server mints id/created_at/origin_node; sender is the caller's (A-3).
    let now = Utc::now();
    let env = Envelope {
        id: MsgId::mint(),
        class: input.class,
        channel: input.channel,
        recipient: input.recipient,
        sender: Sender {
            agent_id: caller.agent_id.clone(),
            agent_key: caller.agent_key.clone(),
            node_id: caller.node_id.clone(),
        },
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

    // Fire-and-forget sync push; then fan out to SSE connections.
    state.syncer.notify_local_write();
    let _ = state.broadcast.send(env.clone());

    respond::json_response(StatusCode::CREATED, &env)
}

/// Resolve the recipient `AgentId` set for a class. Read-only; every 4xx here
/// happens before any write (A-4).
async fn resolve_recipients(
    state: &Arc<AppState>,
    class: MessageClass,
    channel: Option<&str>,
    recipient: Option<AgentId>,
) -> Result<Vec<AgentId>, HttpResponse> {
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
                Ok(Some(_)) => Ok(vec![r]),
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
                    .map_err(|_| respond::internal()),
                Ok(None) => Err(respond::not_found(&format!("channel '{slug}'"))),
                Err(_) => Err(respond::internal()),
            }
        }
        MessageClass::Broadcast => state
            .store
            .list_agents()
            .await
            .map(|a| a.into_iter().map(|x| x.agent_id).collect())
            .map_err(|_| respond::internal()),
        MessageClass::Notification => {
            if let Some(r) = recipient {
                return Ok(vec![r]);
            }
            if let Some(slug) = channel {
                match state.store.channel_by_slug(slug).await {
                    Ok(Some(ch)) => state
                        .store
                        .subscribers(&ch.id.as_str())
                        .await
                        .map_err(|_| respond::internal()),
                    Ok(None) => Err(respond::not_found(&format!("channel '{slug}'"))),
                    Err(_) => Err(respond::internal()),
                }
            } else {
                state
                    .store
                    .list_agents()
                    .await
                    .map(|a| a.into_iter().map(|x| x.agent_id).collect())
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
    match state.store.messages(MsgFilter::default()).await {
        Ok(all) => match all.into_iter().find(|e| e.id.as_str() == id) {
            Some(env) => respond::json_response(StatusCode::OK, &env),
            None => respond::not_found(&format!("message '{id}'")),
        },
        Err(_) => respond::internal(),
    }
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
}
