//! `/api/agents/*` routes: register/upsert, list, get, heartbeat, delete, plus
//! the CR-001 identity endpoints (`POST /api/identity`, `GET /api/resolve`,
//! `POST /api/agents/<id>/username`, `POST /api/agents/<id>/session`).

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use hyper::body::Incoming;
use hyper::{Request, StatusCode};

use mesh_domain::{AgentId, AgentProfile};
use mesh_store::ResolvedAgentKind;
use serde::Deserialize;

use crate::auth::Caller;
use crate::respond::{self, HttpResponse};
use crate::state::AppState;

/// `POST /api/identity` body (CR-001). Only `session_id` is required; the rest
/// are used to register the agent on first sight.
#[derive(Deserialize)]
struct IdentityBody {
    session_id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    directory: Option<String>,
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

/// Merge an identity update into an existing profile. Returns the merged
/// profile and whether anything changed; `updated_at` is bumped to `now`
/// only on a change. Identity fields (username/agent_id/agent_key/node_id/
/// session_id) are never touched. Rules: directory/repo set when Some and
/// non-empty after trim; description set whenever Some (even ""); model set
/// when Some(non-empty), Some("") treated as None; name set when Some,
/// non-empty and != "agent" — the CLI `register` defaults name to "agent",
/// and that default must not clobber a real name on re-register.
fn merge_identity(
    existing: &AgentProfile,
    input: &IdentityBody,
    now: DateTime<Utc>,
) -> (AgentProfile, bool) {
    let mut merged = existing.clone();
    let mut changed = false;
    if let Some(v) = input.directory.as_deref().map(str::trim) {
        if !v.is_empty() && v != merged.directory {
            merged.directory = v.to_owned();
            changed = true;
        }
    }
    if let Some(v) = input.repo.as_deref().map(str::trim) {
        if !v.is_empty() && v != merged.repo {
            merged.repo = v.to_owned();
            changed = true;
        }
    }
    if let Some(v) = &input.description {
        if *v != merged.description {
            merged.description = v.clone();
            changed = true;
        }
    }
    if let Some(v) = &input.model {
        if !v.trim().is_empty() && merged.model.as_deref() != Some(v.as_str()) {
            merged.model = Some(v.clone());
            changed = true;
        }
    }
    if let Some(v) = input.name.as_deref().map(str::trim) {
        if !v.is_empty() && v != "agent" && v != merged.name {
            merged.name = v.to_owned();
            changed = true;
        }
    }
    if changed {
        merged.updated_at = now;
    }
    (merged, changed)
}

/// `POST /api/agents/<id>/username` body.
#[derive(Deserialize)]
struct RenameBody {
    username: String,
}

/// `POST /api/agents/<id>/session` body.
#[derive(Deserialize)]
struct RebindBody {
    session_id: String,
}

/// Username charset/length check (`protocol.md` §1): `[a-z0-9-]{3,48}`.
fn valid_username(u: &str) -> bool {
    u.len() >= 3
        && u.len() <= 48
        && u
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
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
    // CR-001: derive the username when the profile does not carry a non-empty one.
    let mut profile = profile;
    if profile.username.trim().is_empty() {
        let derived = match mesh_domain::derive_username(&profile.name, &profile.session_id) {
            Ok(u) => u,
            Err(e) => return respond::from_domain(e),
        };
        profile.username = derived;
    }
    // Full-profile upsert (the route carries capabilities/status/key, which the
    // narrow `register_identity` does not accept). The store keeps the
    // username/session alias rows in sync.
    match state.store.apply_local_agent(&profile).await {
        Ok(_) => respond::json_response(StatusCode::OK, &profile),
        Err(e) => {
            tracing::error!(err=%e, "agent upsert failed");
            respond::internal()
        }
    }
}

/// `POST /api/identity` — resolve a session id to an agent, registering on first
/// sight. Returns `{ agent_id, username, agent_key }` (CR-001).
pub async fn identity(state: Arc<AppState>, req: Request<Incoming>) -> HttpResponse {
    let body = match respond::collect_body(req).await {
        Ok(b) => b,
        Err(e) => return respond::refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_body", e),
    };
    let input: IdentityBody = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return respond::refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_body",
                e.to_string(),
            )
        }
    };

    let agent = match state.store.agent_by_session(&input.session_id).await {
        Ok(Some(existing)) => {
            // Re-register/whoami of a known session merges any supplied
            // profile fields (see `merge_identity`); unchanged profiles keep
            // the previous no-touch behaviour.
            let (merged, changed) = merge_identity(&existing, &input, Utc::now());
            if changed {
                if let Err(e) = state.store.apply_local_agent(&merged).await {
                    tracing::error!(err=%e, "agent identity merge failed");
                    return respond::internal();
                }
                merged
            } else {
                existing
            }
        }
        Ok(None) => {
            let name = input.name.clone().unwrap_or_else(|| "agent".to_owned());
            let directory = input.directory.clone().unwrap_or_default();
            let repo = input.repo.clone().unwrap_or_default();
            let description = input.description.clone().unwrap_or_default();
            match state
                .store
                .register_identity(
                    &name,
                    &input.session_id,
                    &directory,
                    &repo,
                    input.model.as_deref(),
                    &description,
                )
                .await
            {
                Ok(a) => a,
                Err(_) => return respond::internal(),
            }
        }
        Err(_) => return respond::internal(),
    };

    // WP-M09 (N-4): additive hosting-node fields; "" when the node profile is
    // not (yet) known. `node_id` always comes from the agent itself.
    let node_profile = state
        .store
        .get_node(&agent.node_id)
        .await
        .ok()
        .flatten();
    let (node_name, hostname) = match &node_profile {
        Some(p) => (p.name.clone(), p.hostname.clone()),
        None => (String::new(), String::new()),
    };
    respond::json_response(
        StatusCode::OK,
        &serde_json::json!({
            "agent_id": agent.agent_id.as_str(),
            "username": agent.username,
            "agent_key": agent.agent_key,
            "node_id": agent.node_id.as_str(),
            "node_name": node_name,
            "hostname": hostname
        }),
    )
}

/// WP-M09 (N-4): serialize agent profiles with additive `node_name` /
/// `node_hostname` enrichment resolved from the node directory ("" fallback
/// for unknown nodes). All original fields are preserved verbatim.
async fn enriched_agent_values(state: &AppState, agents: &[AgentProfile]) -> Vec<serde_json::Value> {
    let profiles = crate::routes::nodes::node_map(state).await;
    agents
        .iter()
        .map(|a| {
            let mut v = serde_json::to_value(a).unwrap_or(serde_json::Value::Null);
            let prof = profiles.get(a.node_id.as_str());
            if let serde_json::Value::Object(map) = &mut v {
                map.insert(
                    "node_name".to_owned(),
                    serde_json::json!(prof.map(|p| p.name.clone()).unwrap_or_default()),
                );
                map.insert(
                    "node_hostname".to_owned(),
                    serde_json::json!(prof.map(|p| p.hostname.clone()).unwrap_or_default()),
                );
            }
            v
        })
        .collect()
}

/// `GET /api/resolve/<handle>` — resolve an agent_id / username / session to an
/// agent (CR-001). Unknown -> 404 with `didYouMean[]`.
pub async fn resolve(state: Arc<AppState>, handle: &str) -> HttpResponse {
    match state.store.resolve_handle(handle).await {
        Ok(Some(r)) => {
            let kind = match r.kind {
                ResolvedAgentKind::AgentId => "agent_id",
                ResolvedAgentKind::Username => "username",
                ResolvedAgentKind::Session => "session",
            };
            respond::json_response(
                StatusCode::OK,
                &serde_json::json!({
                    "agent_id": r.agent_id.as_str(),
                    "kind": kind
                }),
            )
        }
        Ok(None) => not_found_handle(handle),
        Err(_) => respond::internal(),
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
                    let enriched = enriched_agent_values(state.as_ref(), &out).await;
                    respond::json_response(StatusCode::OK, &enriched)
                }
                Err(_) => respond::internal(),
            },
            Ok(None) => respond::not_found(&format!("channel '{slug}'")),
            Err(_) => respond::internal(),
        }
    } else {
        match state.store.list_agents().await {
            Ok(v) => {
                let enriched = enriched_agent_values(state.as_ref(), &v).await;
                respond::json_response(StatusCode::OK, &enriched)
            }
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

/// `POST /api/agents/<id>/username` — rename. Over old handle becomes a retired
/// alias; uniqueness spans current and retired (CR-001).
pub async fn rename(state: Arc<AppState>, id: &str, req: Request<Incoming>) -> HttpResponse {
    let aid = AgentId::new(id);
    let body = match respond::collect_body(req).await {
        Ok(b) => b,
        Err(e) => return respond::refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_body", e),
    };
    let input: RenameBody = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return respond::refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_body",
                e.to_string(),
            )
        }
    };
    let username = input.username.trim().to_owned();
    if !valid_username(&username) {
        return respond::refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_username",
            "username must be [a-z0-9-]{3,48}".to_owned(),
        );
    }
    // The agent must exist.
    match state.store.get_agent(&aid).await {
        Ok(Some(_)) => {}
        Ok(None) => return respond::not_found(&format!("agent '{id}'")),
        Err(_) => return respond::internal(),
    }
    // Collision across current AND retired usernames -> 409 username_taken.
    if let Ok(Some(other)) = state.store.agent_by_username(&username).await {
        if other.agent_id != aid {
            return respond::refusal(
                StatusCode::CONFLICT,
                "username_taken",
                format!("username '{username}' is taken"),
            );
        }
    }
    match state.store.rename_agent(&aid, &username).await {
        Ok(profile) => respond::json_response(StatusCode::OK, &profile),
        Err(e) => {
            tracing::error!(err=%e, "agent rename failed");
            respond::internal()
        }
    }
}

/// `POST /api/agents/<id>/session` — rebind the primary session. The old session
/// becomes a secondary alias (CR-001).
pub async fn rebind(state: Arc<AppState>, id: &str, req: Request<Incoming>) -> HttpResponse {
    let aid = AgentId::new(id);
    let body = match respond::collect_body(req).await {
        Ok(b) => b,
        Err(e) => return respond::refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_body", e),
    };
    let input: RebindBody = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return respond::refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_body",
                e.to_string(),
            )
        }
    };
    // The agent must exist.
    match state.store.get_agent(&aid).await {
        Ok(Some(_)) => {}
        Ok(None) => return respond::not_found(&format!("agent '{id}'")),
        Err(_) => return respond::internal(),
    }
    // A session already primary for another agent -> 409 session_taken.
    if let Ok(Some(other)) = state.store.agent_by_session(&input.session_id).await {
        if other.agent_id != aid {
            return respond::refusal(
                StatusCode::CONFLICT,
                "session_taken",
                format!("session '{}' is taken", input.session_id),
            );
        }
    }
    match state.store.rebind_session(&aid, &input.session_id).await {
        Ok(_) => respond::json_response(
            StatusCode::OK,
            &serde_json::json!({ "status": "ok" }),
        ),
        Err(e) => {
            tracing::error!(err=%e, "session rebind failed");
            respond::internal()
        }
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

#[cfg(test)]
mod tests;
