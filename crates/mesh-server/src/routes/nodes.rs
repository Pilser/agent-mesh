//! `/api/node` + `/api/nodes` routes (WP-M09, invariants N-2/N-3/N-4).
//!
//! Enrichment convention (N-4): `GET /api/nodes` joins each profile with the
//! peer table — a known peer contributes its `addr`/`enabled`; the **local
//! node** reports `addr = local_bind` and `enabled = true` (it is trivially
//! reachable for local callers, and this keeps `addr` non-null for self);
//! any other known-but-unconfigured node reports `addr = null`,
//! `enabled = false`.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::Utc;
use hyper::body::Incoming;
use hyper::{Request, StatusCode};
use http_body_util::BodyExt;
use serde::Deserialize;

use mesh_domain::{AgentProfile, NodeId, NodeProfile};

use crate::auth::{caller_from_parts, Caller};
use crate::respond::{self, HttpResponse};
use crate::state::AppState;

#[derive(Deserialize)]
struct UpdateBody {
    #[serde(default)]
    from_session: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

/// All known node profiles keyed by node-id string. Shared by the
/// agents/peers enrichment paths (N-4); a missing entry means "unknown node"
/// and callers fall back to empty strings.
pub(crate) async fn node_map(
    state: &AppState,
) -> HashMap<String, NodeProfile> {
    match state.store.list_nodes().await {
        Ok(v) => v
            .into_iter()
            .map(|p| (p.node_id.as_str().to_owned(), p))
            .collect(),
        Err(_) => HashMap::new(),
    }
}

/// Display name for a node: its profile `name`, or the short node id (first
/// 8 chars) when blank (N-2/N-4).
pub(crate) fn display_name(name: &str, node_id: &str) -> String {
    if name.is_empty() {
        node_id.chars().take(8).collect()
    } else {
        name.to_owned()
    }
}

/// invariant: N-3 — the operator, or an agent hosted on the local node, may
/// update the local node's profile. Pure; unit-tested below.
fn may_update(is_operator: bool, caller_is_local_agent: bool) -> bool {
    is_operator || caller_is_local_agent
}

/// When a request carries an explicit agent identity (a resolved
/// `from_session`, or an `X-Agent-Id` header agent), that identity governs
/// and the implicit operator fallback does not apply (N-3). Pure.
fn effective_operator(has_explicit_agent: bool, header_is_operator: bool) -> bool {
    !has_explicit_agent && header_is_operator
}

/// `GET /api/node` — the local node's profile (404 if none written yet).
pub async fn get_local(state: Arc<AppState>) -> HttpResponse {
    let local = state.store.node_id();
    match state.store.get_node(&local).await {
        Ok(Some(p)) => respond::json_response(StatusCode::OK, &p),
        Ok(None) => respond::not_found("node profile"),
        Err(e) => {
            tracing::error!(err=%e, "get local node failed");
            respond::internal()
        }
    }
}

/// `GET /api/nodes` — every known profile, joined with peer routing (N-4).
/// V-7: globally readable; `is_self` marks the caller's owning node (operator:
/// the local node).
pub async fn list(state: Arc<AppState>, caller: &Caller) -> HttpResponse {
    let profiles = match state.store.list_nodes().await {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(err=%e, "list nodes failed");
            return respond::internal();
        }
    };
    let local = state.store.node_id();
    let self_node = caller.node_id.clone();
    let peers: HashMap<String, (String, bool)> = state
        .syncer
        .list_peers()
        .await
        .into_iter()
        .map(|(p, _s)| (p.node_id.as_str().to_owned(), (p.addr, p.enabled)))
        .collect();

    let out: Vec<serde_json::Value> = profiles
        .iter()
        .map(|p| {
            let mut v = serde_json::to_value(p).unwrap_or(serde_json::Value::Null);
            let (addr, enabled) = if p.node_id == local {
                (serde_json::json!(state.cfg.local_bind.to_string()), true)
            } else if let Some((a, e)) = peers.get(p.node_id.as_str()) {
                (serde_json::json!(a), *e)
            } else {
                (serde_json::Value::Null, false)
            };
            if let serde_json::Value::Object(map) = &mut v {
                map.insert("addr".to_owned(), addr);
                map.insert("enabled".to_owned(), serde_json::json!(enabled));
                map.insert(
                    "is_self".to_owned(),
                    serde_json::json!(p.node_id == self_node),
                );
            }
            v
        })
        .collect();
    respond::json_response(StatusCode::OK, &out)
}

/// `POST /api/node` — update the local node's `name`/`description` (N-3).
/// Absent fields unchanged; empty string allowed (N-2). `hostname`/`os_user`
/// are preserved from the existing profile. A refusal writes nothing (A-4).
pub async fn update(state: Arc<AppState>, req: Request<Incoming>) -> HttpResponse {
    let (parts, bytes) = match split_request(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body: UpdateBody = match decode(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };

    // Caller resolution (mirrors action.rs): an explicit from_session agent
    // governs; otherwise fall back to the header caller agent; with neither,
    // the caller is the operator.
    let caller = caller_from_parts(&parts, state.as_ref()).await;
    let from_agent = resolve_from_session(&state, &body.from_session).await;
    let is_operator = effective_operator(from_agent.is_some(), caller.is_operator);
    let caller_agent: Option<AgentProfile> = match from_agent {
        Some(a) => Some(a),
        None if !caller.is_operator => {
            state.store.get_agent(&caller.agent_id).await.ok().flatten()
        }
        None => None,
    };
    let local: NodeId = state.store.node_id();
    let caller_is_local_agent = caller_agent
        .as_ref()
        .map(|a| a.node_id == local)
        .unwrap_or(false);

    // invariant: N-3 — only the operator or a local agent may update. A
    // refusal (401) writes nothing (A-4).
    if !may_update(is_operator, caller_is_local_agent) {
        return respond::refusal(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "only the operator or an agent on this node may update its profile".to_owned(),
        );
    }

    let existing = match state.store.get_node(&local).await {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(err=%e, "get local node for update failed");
            return respond::internal();
        }
    };
    let base = existing.unwrap_or(NodeProfile {
        node_id: local.clone(),
        name: String::new(),
        description: String::new(),
        hostname: String::new(),
        os_user: String::new(),
        updated_at: Utc::now(),
    });
    let updated = NodeProfile {
        name: body.name.unwrap_or_else(|| base.name.clone()),
        description: body.description.unwrap_or_else(|| base.description.clone()),
        updated_at: Utc::now(),
        ..base
    };
    match state.store.apply_local_node(&updated).await {
        Ok(()) => respond::json_response(StatusCode::OK, &updated),
        Err(e) => {
            tracing::error!(err=%e, "apply local node update failed");
            respond::internal()
        }
    }
}

async fn resolve_from_session(
    state: &Arc<AppState>,
    from_session: &Option<String>,
) -> Option<AgentProfile> {
    if let Some(sid) = from_session {
        if !sid.trim().is_empty() {
            if let Ok(Some(a)) = state.store.agent_by_session(sid).await {
                return Some(a);
            }
        }
    }
    None
}

/// Split a request into its head (kept for identity) and raw body bytes,
/// mirroring `action.rs` (`caller_from_parts` needs the head once the body
/// has been consumed).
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

    // invariant: N-3 — only operator/local may update; a remote agent (not
    // operator, not local) is refused.
    #[test]
    fn n3_may_update_decision() {
        assert!(may_update(true, false)); // operator
        assert!(may_update(false, true)); // local agent
        assert!(may_update(true, true));
        assert!(!may_update(false, false)); // remote / unknown agent
    }

    // invariant: N-3 — an explicit agent identity (e.g. a remote agent named
    // by from_session) suppresses the implicit operator fallback.
    #[test]
    fn n3_explicit_agent_suppresses_operator() {
        assert!(!effective_operator(true, true));
        assert!(!effective_operator(true, false));
        assert!(effective_operator(false, true));
        assert!(!effective_operator(false, false));
        // Combined: remote explicit agent -> refused even though the header
        // caller alone would have resolved to the operator.
        let op = effective_operator(true, true);
        assert!(!may_update(op, false));
        // Local explicit agent -> allowed via the local-agent arm.
        assert!(may_update(effective_operator(true, true), true));
    }

    // invariant: N-2/N-4 — blank name falls back to the short node id.
    #[test]
    fn display_name_short_id_fallback() {
        assert_eq!(display_name("my box", "12345678-aaaa"), "my box");
        assert_eq!(display_name("", "12345678-aaaa"), "12345678");
        assert_eq!(display_name("", "ab"), "ab");
    }
}
