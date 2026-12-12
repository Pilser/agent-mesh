//! `/api/peers`, `/api/sync/status`, `/api/health`, and the `/peer/*` routes.

use std::collections::HashMap;
use std::sync::Arc;

use hyper::body::Incoming;
use hyper::{Request, StatusCode};

use mesh_domain::{NodeId, OpId};
use mesh_sync::Peer;
use serde::Deserialize;

use crate::respond::{self, HttpResponse};
use crate::state::{AppState, VERSION};

pub async fn health(state: Arc<AppState>, _query: &HashMap<String, String>) -> HttpResponse {
    let peers = state.syncer.list_peers().await.len();
    let uptime = state.started_at.elapsed().as_secs();
    // WP-M09 (N-4): local profile fields; empty strings when no profile yet.
    // node_name falls back to the short node id when the name is blank (N-2).
    let local = state.store.node_id();
    let profile = state.store.get_node(&local).await.ok().flatten();
    let (node_name, hostname, os_user) = match &profile {
        Some(p) => (
            crate::routes::nodes::display_name(&p.name, local.as_str()),
            p.hostname.clone(),
            p.os_user.clone(),
        ),
        None => (
            crate::routes::nodes::display_name("", local.as_str()),
            String::new(),
            String::new(),
        ),
    };
    respond::json_response(
        StatusCode::OK,
        &serde_json::json!({
            "status": "ok",
            "node_id": state.store.node_id(),
            "node_name": node_name,
            "hostname": hostname,
            "os_user": os_user,
            "version": VERSION,
            "peers": peers,
            "uptime_s": uptime,
        }),
    )
}

pub async fn list(state: Arc<AppState>) -> HttpResponse {
    // WP-M09 (N-4): additive profile enrichment; "" fallbacks for unknown nodes.
    let profiles = crate::routes::nodes::node_map(state.as_ref()).await;
    let peers: Vec<_> = state
        .syncer
        .list_peers()
        .await
        .into_iter()
        .map(|(p, s)| {
            let prof = profiles.get(p.node_id.as_str());
            serde_json::json!({
                "node_id": p.node_id,
                "addr": p.addr,
                "enabled": p.enabled,
                "node_name": prof.map(|x| x.name.clone()).unwrap_or_default(),
                "hostname": prof.map(|x| x.hostname.clone()).unwrap_or_default(),
                "os_user": prof.map(|x| x.os_user.clone()).unwrap_or_default(),
                "description": prof.map(|x| x.description.clone()).unwrap_or_default(),
                "watermark": s.watermark.map(|w| w.as_str().to_owned()),
                "backoff_ms": s.backoff_ms,
                "last_error": s.last_error,
                "last_success": s.last_success,
                "last_attempt": s.last_attempt,
            })
        })
        .collect();
    respond::json_response(StatusCode::OK, &peers)
}

#[derive(Deserialize)]
struct AddPeer {
    node_id: String,
    addr: String,
}

pub async fn add(state: Arc<AppState>, req: Request<Incoming>) -> HttpResponse {
    let body = match respond::collect_body(req).await {
        Ok(b) => b,
        Err(e) => return respond::refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_body", e),
    };
    let input: AddPeer = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return respond::refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_body",
                e.to_string(),
            )
        }
    };
    state
        .syncer
        .add_peer(Peer {
            node_id: NodeId::new(input.node_id),
            addr: input.addr,
            enabled: true,
        })
        .await;
    respond::json_response(
        StatusCode::OK,
        &serde_json::json!({ "status": "added" }),
    )
}

pub async fn remove(state: Arc<AppState>, node_id: &str) -> HttpResponse {
    let id = NodeId::new(node_id);
    state.syncer.remove_peer(&id).await;
    respond::json_response(
        StatusCode::OK,
        &serde_json::json!({ "status": "removed" }),
    )
}

pub async fn sync_status(state: Arc<AppState>) -> HttpResponse {
    let peers: Vec<_> = state
        .syncer
        .list_peers()
        .await
        .into_iter()
        .map(|(p, s)| {
            serde_json::json!({
                "node_id": p.node_id,
                "addr": p.addr,
                "enabled": p.enabled,
                "watermark": s.watermark.map(|w| w.as_str().to_owned()),
                "backoff_ms": s.backoff_ms,
                "last_error": s.last_error,
                "last_success": s.last_success,
                "last_attempt": s.last_attempt,
            })
        })
        .collect();
    respond::json_response(StatusCode::OK, &peers)
}

/// `GET /peer/hello`: handshake with our advertised address.
pub async fn hello(state: Arc<AppState>, _query: &HashMap<String, String>) -> HttpResponse {
    let me = state
        .cfg
        .peer_bind
        .or(Some(state.cfg.local_bind))
        .map(|a| a.to_string());
    respond::json_response(
        StatusCode::OK,
        &serde_json::json!({
            "node_id": state.store.node_id(),
            "version": VERSION,
            "me": me,
        }),
    )
}

/// `GET /peer/ops?since=&limit=`: pull ops (s `.md §5).
pub async fn ops_get(state: Arc<AppState>, query: &HashMap<String, String>) -> HttpResponse {
    let since = query.get("since").map(OpId::new);
    let limit = query
        .get("limit")
        .and_then(|l| l.parse().ok())
        .unwrap_or(500)
        .min(2000);
    match state.store.ops_since(since.as_ref(), limit).await {
        Ok(ops) => {
            let next = ops.last().map(|o| o.op_id.clone());
            respond::json_response(
                StatusCode::OK,
                &serde_json::json!({ "ops": ops, "next": next }),
            )
        }
        Err(e) => {
            tracing::error!(err=%e, "ops_since failed");
            respond::internal()
        }
    }
}

/// `POST /peer/ops`: push ops. Applies each; dedups/LWW losers count as
/// skipped.
pub async fn ops_post(state: Arc<AppState>, req: Request<Incoming>) -> HttpResponse {
    let body = match respond::collect_body(req).await {
        Ok(b) => b,
        Err(e) => return respond::refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_body", e),
    };
    #[derive(Deserialize)]
    struct Push {
        ops: Vec<mesh_store::OpRow>,
    }
    let input: Push = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return respond::refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_body",
                e.to_string(),
            )
        }
    };
    let mut applied = 0usize;
    let mut skipped = 0usize;
    for op in input.ops {
        match state.store.apply_remote_op(&op).await {
            Ok(true) => applied += 1,
            Ok(false) => skipped += 1,
            Err(e) => {
                tracing::error!(err=%e, op=%op.op_id, "apply remote op failed");
                return respond::internal();
            }
        }
    }
    respond::json_response(
        StatusCode::OK,
        &serde_json::json!({ "applied": applied, "skipped": skipped }),
    )
}

/// `GET /peer/snapshot`: full entity tables for TTL recovery. The store
/// exposes no tombstone read, so those are omitted (documented deviation).
pub async fn snapshot(state: Arc<AppState>) -> HttpResponse {
    let agents = match state.store.list_agents().await {
        Ok(v) => v,
        Err(_) => return respond::internal(),
    };
    let channels = match state.store.list_channels().await {
        Ok(v) => v,
        Err(_) => return respond::internal(),
    };
    let mut subscriptions = Vec::new();
    for ch in &channels {
        match state.store.subscribers(&ch.id.as_str()).await {
            Ok(subs) => {
                for agent in subs {
                    subscriptions.push(serde_json::json!({
                        "agent_id": agent,
                        "channel_id": ch.id,
                    }));
                }
            }
            Err(_) => return respond::internal(),
        }
    }
    let messages = match state.store.messages(mesh_store::MsgFilter::default()).await {
        Ok(v) => v,
        Err(_) => return respond::internal(),
    };
    let nodes = match state.store.list_nodes().await {
        Ok(v) => v,
        Err(_) => return respond::internal(),
    };
    respond::json_response(
        StatusCode::OK,
        &serde_json::json!({
            "agents": agents,
            "channels": channels,
            "subscriptions": subscriptions,
            "messages": messages,
            "nodes": nodes,
        }),
    )
}
