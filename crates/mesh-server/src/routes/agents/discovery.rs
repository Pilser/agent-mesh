//! Membership-scoped agent discovery (`GET /api/agents`, `GET /api/agents/<id>`),
//! WP-M12 V-4. Operator sees every active agent; an agent caller sees self plus
//! agents sharing at least one active channel.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use hyper::StatusCode;

use mesh_domain::{AgentId, AgentProfile};

use crate::auth::Caller;
use crate::respond::{self, HttpResponse};
use crate::state::AppState;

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

pub async fn list(
    state: Arc<AppState>,
    caller: &Caller,
    query: &HashMap<String, String>,
) -> HttpResponse {
    if let Some(slug) = query.get("channel") {
        let ch = match state.store.channel_by_slug(slug).await {
            Ok(Some(ch)) => ch,
            Ok(None) => return respond::not_found(&format!("channel '{slug}'")),
            Err(_) => return respond::internal(),
        };
        // V-1: an agent caller must be an active member to list members.
        if !caller.is_operator {
            match state.store.is_subscribed(&caller.agent_id, slug).await {
                Ok(true) => {}
                Ok(false) => return respond::not_member(slug),
                Err(_) => return respond::internal(),
            }
        }
        match state.store.subscribers(ch.id.as_str()).await {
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
        }
    } else if caller.is_operator {
        match state.store.list_agents().await {
            Ok(v) => {
                let enriched = enriched_agent_values(state.as_ref(), &v).await;
                respond::json_response(StatusCode::OK, &enriched)
            }
            Err(_) => respond::internal(),
        }
    } else {
        // V-4: an agent caller sees self + agents sharing >=1 active channel.
        let chans = match state.store.subscribed_channels(&caller.agent_id).await {
            Ok(v) => v,
            Err(_) => return respond::internal(),
        };
        let mut ids: HashSet<AgentId> = HashSet::new();
        ids.insert(caller.agent_id.clone());
        for ch in chans {
            match state.store.subscribers(ch.id.as_str()).await {
                Ok(subs) => ids.extend(subs),
                Err(_) => return respond::internal(),
            }
        }
        let all = match state.store.list_agents().await {
            Ok(v) => v,
            Err(_) => return respond::internal(),
        };
        let visible: Vec<AgentProfile> = all
            .into_iter()
            .filter(|a| ids.contains(&a.agent_id))
            .collect();
        let enriched = enriched_agent_values(state.as_ref(), &visible).await;
        respond::json_response(StatusCode::OK, &enriched)
    }
}

pub async fn get(state: Arc<AppState>, caller: &Caller, id: &str) -> HttpResponse {
    let aid = AgentId::new(id);
    match state.store.get_agent(&aid).await {
        Ok(Some(a)) => {
            if !caller.is_operator && a.agent_id != caller.agent_id {
                match state
                    .store
                    .find_shared_channel(&caller.agent_id, &a.agent_id)
                    .await
                {
                    Ok(Some(_)) => {}
                    Ok(None) => return respond::not_found(&format!("agent '{id}'")),
                    Err(_) => return respond::internal(),
                }
            }
            respond::json_response(StatusCode::OK, &a)
        }
        Ok(None) => respond::not_found(&format!("agent '{id}'")),
        Err(_) => respond::internal(),
    }
}

