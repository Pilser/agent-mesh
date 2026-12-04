//! `/api/agents/*` routes: register/upsert, list, get, heartbeat, delete.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::Utc;
use hyper::body::Incoming;
use hyper::{Request, StatusCode};

use mesh_domain::{AgentId, AgentProfile};

use crate::auth::Caller;
use crate::respond::{self, HttpResponse};
use crate::state::AppState;

pub async fn register(state: Arc<AppState>, req: Request<Incoming>) -> HttpResponse {
    let body = match respond::collect_body(req).await {
        Ok(b) => b,
        Err(e) => return respond::refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_body", e),
    };
    let profile: AgentProfile = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(e) => {
            return respond::refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_body",
                e.to_string(),
            )
        }
    };
    if let Err(e) = mesh_domain::validate_agent_key(&profile.agent_key) {
        return respond::from_domain(e);
    }
    match state.store.apply_local_agent(&profile).await {
        Ok(_) => respond::json_response(StatusCode::OK, &profile),
        Err(e) => {
            tracing::error!(err=%e, "agent upsert failed");
            respond::internal()
        }
    }
}

pub async fn list(state: Arc<AppState>, query: &HashMap<String, String>) -> HttpResponse {
    if let Some(slug) = query.get("channel") {
        match state.store.channel_by_slug(slug).await {
            Ok(Some(ch)) => match state.store.subscribers(&ch.id.as_str()).await {
                Ok(subs) => {
                    let mut out = Vec::new();
                    for sid in subs {
                        if let Ok(Some(a)) = state.store.get_agent(&sid).await {
                            out.push(a);
                        }
                    }
                    respond::json_response(StatusCode::OK, &out)
                }
                Err(_) => respond::internal(),
            },
            Ok(None) => respond::not_found(&format!("channel '{slug}'")),
            Err(_) => respond::internal(),
        }
    } else {
        match state.store.list_agents().await {
            Ok(v) => respond::json_response(StatusCode::OK, &v),
            Err(_) => respond::internal(),
        }
    }
}

pub async fn get(state: Arc<AppState>, id: &str) -> HttpResponse {
    let aid = AgentId::new(id);
    match state.store.get_agent(&aid).await {
        Ok(Some(a)) => respond::json_response(StatusCode::OK, &a),
        Ok(None) => respond::not_found(&format!("agent '{id}'")),
        Err(_) => respond::internal(),
    }
}

pub async fn heartbeat(state: Arc<AppState>, id: &str) -> HttpResponse {
    let aid = AgentId::new(id);
    let now = Utc::now();
    match state.store.get_agent(&aid).await {
        Ok(Some(mut a)) => {
            a.last_seen = now;
            a.updated_at = now;
            match state.store.apply_local_agent(&a).await {
                Ok(_) => respond::json_response(StatusCode::OK, &a),
                Err(_) => respond::internal(),
            }
        }
        Ok(None) => respond::not_found(&format!("agent '{id}'")),
        Err(_) => respond::internal(),
    }
}

pub async fn delete(state: Arc<AppState>, caller: &Caller, id: &str) -> HttpResponse {
    let aid = AgentId::new(id);
    match state.store.get_agent(&aid).await {
        Ok(Some(a)) => {
            // Tombstone is owner-node-only. The operator (UI) may delete any
            // local agent; an agent may delete only itself.
            if !caller.is_operator && a.node_id != state.store.node_id() {
                return respond::refusal(
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    "only the owner node may tombstone this agent".to_owned(),
                );
            }
            match state.store.tombstone("agent", id, Utc::now()).await {
                Ok(true) => respond::json_response(
                    StatusCode::OK,
                    &serde_json::json!({ "status": "deleted" }),
                ),
                Ok(false) => respond::not_found(&format!("agent '{id}'")),
                Err(_) => respond::internal(),
            }
        }
        Ok(None) => respond::not_found(&format!("agent '{id}'")),
        Err(_) => respond::internal(),
    }
}
