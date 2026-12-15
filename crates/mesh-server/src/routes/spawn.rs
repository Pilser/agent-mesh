//! WP-M10 spawn routes: `POST /api/spawn` (local) and `POST /peer/spawn`.
//!
//! The target node always executes locally (D-1): session create, registration,
//! birth-channel subscription, bootstrap prompt, audit DM. A local request for
//! a remote node is forwarded to that node's peer API with the asserted creator.
//!
//! Invariants: SP-1 (top-level session, required directory, verified return),
//! SP-2 (node spawn policy, default on; target re-checks on a peer forward),
//! SP-3 (registered + subscribed before the bootstrap prompt), SP-4 (a failure
//! after session creation deletes the session; a refusal writes nothing).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::{Request, StatusCode};
use serde::Deserialize;

use mesh_domain::{AgentId, AgentProfile, NodeId, NodeProfile};
use mesh_opencode::{Outcome, SessionModelRef};

use crate::auth::caller_from_parts;
use crate::respond::{self, HttpResponse};
use crate::state::AppState;

mod audit;
mod execute;

use execute::execute_spawn;

#[derive(Debug, Clone, Deserialize)]
struct SpawnBody {
    #[serde(default)]
    from_session: Option<String>,
    name: String,
    task: String,
    directory: String,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    model: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PeerCreator {
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    /// Additive: the creator's home node, forwarded by the home node so the
    /// target can decide audit-delivery ownership. Absent = target-local.
    #[serde(default)]
    node_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PeerSpawnBody {
    #[serde(default)]
    from_session: Option<String>,
    name: String,
    task: String,
    directory: String,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    model: Option<String>,
    creator: PeerCreator,
}

impl PeerSpawnBody {
    fn into_spawn(self) -> SpawnBody {
        SpawnBody {
            from_session: self.from_session,
            name: self.name,
            task: self.task,
            directory: self.directory,
            channel: self.channel,
            node: self.node,
            agent: self.agent,
            model: self.model,
        }
    }
}

/// The asserted (or resolved) creator. `agent_id: None` is the operator.
#[derive(Debug, Clone)]
struct CreatorRef {
    agent_id: Option<AgentId>,
    username: Option<String>,
    session_id: Option<String>,
    node_id: NodeId,
}

// invariant: SP-2 — operator always passes; an empty list allows any
// identified creator (any of agent_id/session_id/username present) but
// denies a creator with no identity at all; otherwise agent_id, session
// id, or username may match.
fn spawn_requester_allowed(
    list: &[String],
    agent_id: Option<&str>,
    session_id: Option<&str>,
    username: Option<&str>,
    is_operator: bool,
) -> bool {
    if is_operator {
        return true;
    }
    if list.is_empty() {
        return agent_id.is_some() || session_id.is_some() || username.is_some();
    }
    list.iter().any(|e| {
        agent_id == Some(e.as_str())
            || session_id == Some(e.as_str())
            || username == Some(e.as_str())
    })
}

/// `provider/model` split on the first `/`. No slash (or an empty half) is
/// `None` for OpenCode, but the caller keeps the raw string for the profile.
fn parse_model_ref(s: &str) -> Option<SessionModelRef> {
    let (provider, id) = s.split_once('/')?;
    if provider.trim().is_empty() || id.trim().is_empty() {
        return None;
    }
    Some(SessionModelRef {
        id: id.to_owned(),
        provider_id: provider.to_owned(),
        variant: None,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum ResolveErr {
    Unknown(String),
    Ambiguous(Vec<String>),
}

/// Resolve a node by id, else by unique exact name. Id wins over name.
fn resolve_node(nodes: &[NodeProfile], want: &str) -> Result<NodeId, ResolveErr> {
    if let Some(p) = nodes.iter().find(|p| p.node_id.as_str() == want) {
        return Ok(p.node_id.clone());
    }
    let by_name: Vec<&NodeProfile> = nodes.iter().filter(|p| p.name == want).collect();
    match by_name.len() {
        1 => Ok(by_name[0].node_id.clone()),
        0 => Err(ResolveErr::Unknown(want.to_owned())),
        _ => Err(ResolveErr::Ambiguous(
            by_name
                .iter()
                .map(|p| p.node_id.as_str().to_owned())
                .collect(),
        )),
    }
}

/// SP-1/decision 2: absolute, existing directory on this (target) node.
fn validate_directory(s: &str) -> Result<PathBuf, String> {
    let p = Path::new(s);
    if !p.is_absolute() {
        return Err(format!("directory must be absolute: {s}"));
    }
    if !p.exists() {
        return Err(format!("directory does not exist: {s}"));
    }
    if !p.is_dir() {
        return Err(format!("directory is not a directory: {s}"));
    }
    Ok(p.to_path_buf())
}

/// A-4: empty/whitespace-only `name` or `task` is refused before anything
/// is created (before the slot check and session creation in execute_spawn).
fn validate_spawn_fields(name: &str, task: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("name must not be empty".to_owned());
    }
    if task.trim().is_empty() {
        return Err("task must not be empty".to_owned());
    }
    Ok(())
}

fn outcome_error(o: &Outcome) -> String {
    match o {
        Outcome::Failed { error, .. } => error.clone(),
        Outcome::Admitted { status } => format!("unexpected admitted outcome ({status})"),
    }
}

pub async fn spawn(state: Arc<AppState>, req: Request<Incoming>) -> HttpResponse {
    let (parts, bytes) = match split_request(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body: SpawnBody = match decode(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let creator_profile = resolve_requester(&state, &parts, &body.from_session).await;
    let creator = creator_ref_local(&state, creator_profile.as_ref());

    let local = state.store.node_id();
    let target = match &body.node {
        Some(want) if !want.trim().is_empty() => {
            if want == local.as_str() {
                local.clone()
            } else {
                let nodes = match state.store.list_nodes().await {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::error!(err=%e, "spawn: list nodes failed");
                        return respond::internal();
                    }
                };
                match resolve_node(&nodes, want) {
                    Ok(id) => id,
                    Err(ResolveErr::Unknown(w)) => {
                        return respond::json_response(
                            StatusCode::NOT_FOUND,
                            &serde_json::json!({
                                "error": {
                                    "code": "not_found",
                                    "message": format!("unknown node '{w}'"),
                                    "didYouMean": []
                                }
                            }),
                        )
                    }
                    Err(ResolveErr::Ambiguous(ids)) => {
                        return respond::refusal(
                            StatusCode::CONFLICT,
                            "ambiguous_node",
                            format!(
                                "node name '{want}' matches multiple nodes: {}",
                                ids.join(", ")
                            ),
                        )
                    }
                }
            }
        }
        _ => creator.node_id.clone(),
    };

    if target == local {
        return execute_spawn(&state, &creator, &body).await;
    }
    forward_spawn(&state, &creator, &body, &target).await
}

/// Forward a spawn to the target node's peer API, passing its JSON
/// response/status through verbatim (the target applied its own SP-2 policy).
async fn forward_spawn(
    state: &Arc<AppState>,
    creator: &CreatorRef,
    body: &SpawnBody,
    target: &NodeId,
) -> HttpResponse {
    let Some(secret) = state.cfg.secret.clone() else {
        return respond::refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "peer_secret_not_configured",
            "peer secret not configured".to_owned(),
        );
    };
    let peer = state
        .syncer
        .list_peers()
        .await
        .into_iter()
        .find(|(p, _)| &p.node_id == target);
    let Some((peer, _)) = peer else {
        return respond::refusal(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("no peer configured for node '{target}'"),
        );
    };
    let url = format!("{}/peer/spawn", peer.addr.trim_end_matches('/'));
    let payload = serde_json::json!({
        "from_session": body.from_session,
        "name": body.name,
        "task": body.task,
        "directory": body.directory,
        "channel": body.channel,
        "node": body.node,
        "agent": body.agent,
        "model": body.model,
        "creator": {
            "agent_id": creator.agent_id.as_ref().map(|a| a.as_str()),
            "username": creator.username,
            "session_id": creator.session_id,
            "node_id": creator.node_id.as_str(),
        },
    });
    let http = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let resp = match http
        .post(&url)
        .header("Authorization", format!("Bearer {secret}"))
        .json(&payload)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return respond::refusal(
                StatusCode::BAD_GATEWAY,
                "spawn_failed",
                format!("peer spawn forward failed: {e}"),
            )
        }
    };
    let status =
        StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let bytes = match resp.bytes().await {
        Ok(b) => b,
        Err(e) => {
            return respond::refusal(
                StatusCode::BAD_GATEWAY,
                "spawn_failed",
                format!("peer spawn response read failed: {e}"),
            )
        }
    };
    match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(v) => respond::json_response(status, &v),
        Err(_) => respond::refusal(
            status,
            "spawn_failed",
            format!(
                "peer spawn returned non-JSON response: {}",
                String::from_utf8_lossy(&bytes)
            ),
        ),
    }
}

/// `POST /peer/spawn` — bearer already checked by the router (A-2). The
/// asserted creator is judged by this node's own policy inside execute_spawn.
pub async fn peer_spawn(state: Arc<AppState>, req: Request<Incoming>) -> HttpResponse {
    let (_parts, bytes) = match split_request(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body: PeerSpawnBody = match decode(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let local = state.store.node_id();
    let c = &body.creator;
    let agent_id = c
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != crate::state::OPERATOR_AGENT_ID)
        .map(AgentId::new);
    let node_id = c
        .node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(NodeId::new)
        .unwrap_or_else(|| local.clone());
    let creator = CreatorRef {
        agent_id,
        username: c.username.clone(),
        session_id: c.session_id.clone(),
        node_id,
    };
    execute_spawn(&state, &creator, &body.into_spawn()).await
}

fn creator_ref_local(state: &Arc<AppState>, profile: Option<&AgentProfile>) -> CreatorRef {
    match profile {
        Some(a) => CreatorRef {
            agent_id: Some(a.agent_id.clone()),
            username: Some(a.username.clone()),
            session_id: Some(a.session_id.clone()),
            node_id: a.node_id.clone(),
        },
        None => CreatorRef {
            agent_id: None,
            username: None,
            session_id: None,
            node_id: state.store.node_id(),
        },
    }
}

/// Resolve the creator like action.rs: `from_session` wins, else header
/// caller; `None` is the operator.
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
    let caller = caller_from_parts(parts, state.as_ref()).await;
    if caller.is_operator {
        None
    } else {
        state.store.get_agent(&caller.agent_id).await.ok().flatten()
    }
}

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
mod tests;
