//! Auth helpers: the peer bearer check (A-2) and local caller resolution.
//!
//! The local API authenticates by loopback binding; the peer API requires the
//! `MESH_SECRET` bearer on every request. `[Caller]` models the acting entity
//! for a local request: a registered agent (via `X-Agent-Id`) or, by default,
//! the reserved operator.

use hyper::Request;

use mesh_domain::{AgentId, AgentProfile, NodeId, Sender};
use mesh_store::MeshStore;

use crate::state::{AppState, OPERATOR_AGENT_ID};

/// The acting identity for a local API request.
#[derive(Debug, Clone)]
pub struct Caller {
    pub agent_id: AgentId,
    pub agent_key: String,
    pub node_id: NodeId,
    /// True when the request is the human operator (the UI).
    pub is_operator: bool,
}

/// `Authorization: Bearer <secret>` exact match (A-2). Anything else fails.
pub fn peer_authorized<B>(req: &Request<B>, secret: &str) -> bool {
    let expected = format!("Bearer {secret}");
    req.headers()
        .get(hyper::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(|value| value == expected)
        .unwrap_or(false)
}

/// Resolve the caller for a local request. An `X-Agent-Id` header naming a
/// registered agent resolves to that agent; otherwise the caller is the
/// reserved operator (`agent_operator`). This is the one place the operator
/// identity is produced.
pub async fn caller_for<B>(req: &Request<B>, state: &AppState) -> Caller {
    caller_from_headers(req.headers(), state).await
}

/// Same resolution as [`caller_for`], from pre-split request parts. Used where
/// the body is consumed first (the request cannot be re-read).
pub async fn caller_from_parts(
    parts: &hyper::http::request::Parts,
    state: &AppState,
) -> Caller {
    caller_from_headers(&parts.headers, state).await
}

async fn caller_from_headers(headers: &hyper::HeaderMap, state: &AppState) -> Caller {
    if let Some(raw) = headers.get("x-agent-id").and_then(|v| v.to_str().ok()) {
        let id = AgentId::new(raw);
        if let Ok(Some(a)) = state.store.get_agent(&id).await {
            return Caller {
                agent_id: a.agent_id,
                agent_key: a.agent_key,
                node_id: a.node_id,
                is_operator: false,
            };
        }
    }
    Caller {
        agent_id: AgentId::new(OPERATOR_AGENT_ID),
        agent_key: format!("operator@{}", state.store.node_id()),
        node_id: state.store.node_id(),
        is_operator: true,
    }
}

/// Whether an agent id is the reserved operator (D-5: never delivered to).
pub fn is_operator(id: &AgentId) -> bool {
    id.as_str() == OPERATOR_AGENT_ID
}

/// Node display label: the node profile's `name`, or the short node id (first
/// 8 chars) when the name is blank or no profile exists.
pub(crate) async fn node_display_name(store: &MeshStore, node_id: &NodeId) -> String {
    let name = match store.get_node(node_id).await.ok().flatten() {
        Some(p) => p.name,
        None => String::new(),
    };
    crate::routes::nodes::display_name(&name, node_id.as_str())
}

/// Build a message sender enriched from an agent profile and its hosting node
/// profile. `username`/`name`/`repo` come from the agent; `node_name` from the
/// node (short-id fallback when absent or blank).
pub(crate) async fn sender_from_profile(store: &MeshStore, agent: &AgentProfile) -> Sender {
    Sender {
        agent_id: agent.agent_id.clone(),
        agent_key: agent.agent_key.clone(),
        node_id: agent.node_id.clone(),
        username: agent.username.clone(),
        name: agent.name.clone(),
        repo: agent.repo.clone(),
        node_name: node_display_name(store, &agent.node_id).await,
    }
}

/// Build the reserved operator sender for the local node.
pub(crate) async fn sender_operator(store: &MeshStore) -> Sender {
    let node_id = store.node_id();
    let node_name = node_display_name(store, &node_id).await;
    Sender {
        agent_id: AgentId::new(OPERATOR_AGENT_ID),
        agent_key: format!("operator@{}", node_id),
        node_id,
        username: "operator".to_owned(),
        name: "Operator".to_owned(),
        repo: String::new(),
        node_name,
    }
}

/// Resolve a stored agent by id into an enriched sender. The operator id is
/// always rendered as the reserved operator identity.
pub(crate) async fn sender_by_agent_id(store: &MeshStore, id: &AgentId) -> Option<Sender> {
    if is_operator(id) {
        return Some(sender_operator(store).await);
    }
    let agent = store.get_agent(id).await.ok().flatten()?;
    Some(sender_from_profile(store, &agent).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mesh_domain::{AgentId, NodeId};

    type Req = hyper::Request<()>;

    // invariant: A-2 — the bearer comparison is an exact, whole-string match.
    #[test]
    fn peer_tokens_must_match_exactly() {
        let req = Req::builder()
            .header("authorization", "Bearer s3cret")
            .body(())
            .unwrap();
        assert!(peer_authorized(&req, "s3cret"));
        assert!(!peer_authorized(&req, "other"));
        // A prefix of the secret fails (no starts_with semantics).
        assert!(!peer_authorized(&req, "s3c"));
        let bare = Req::builder()
            .header("authorization", "s3cret")
            .body(())
            .unwrap();
        assert!(!peer_authorized(&bare, "s3cret"));
    }

    #[test]
    fn operator_id_is_reserved_literal() {
        let op = AgentId::new(OPERATOR_AGENT_ID);
        assert!(is_operator(&op));
        assert!(!is_operator(&AgentId::mint()));
    }

    #[test]
    fn operator_literal_is_stable() {
        let _n = NodeId::mint();
        assert_eq!(OPERATOR_AGENT_ID, "agent_operator");
    }

    #[tokio::test]
    async fn sender_enrichment_fills_profile_and_node_fields() {
        use chrono::Utc;
        use mesh_domain::{AgentStatus, NodeProfile};

        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "mesh-server-auth-{}-{}",
            std::process::id(),
            NodeId::mint().as_str()
        ));
        let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
        let local = store.node_id();
        let now = Utc::now();
        store
            .apply_local_node(&NodeProfile {
                node_id: local.clone(),
                name: "workstation".into(),
                description: String::new(),
                hostname: "ws".into(),
                os_user: "operator".into(),
                updated_at: now,
            })
            .await
            .unwrap();
        let profile = AgentProfile {
            agent_id: AgentId::new("ag_test"),
            agent_key: "builder@agent-mesh".into(),
            username: "builder-1234".into(),
            node_id: local.clone(),
            session_id: "ses_1234".into(),
            directory: "/tmp".into(),
            repo: "agent-mesh".into(),
            name: "Builder".into(),
            model: None,
            description: String::new(),
            capabilities: Vec::new(),
            status: AgentStatus::Active,
            last_seen: now,
            updated_at: now,
        };

        let sender = sender_from_profile(&store, &profile).await;
        assert_eq!(sender.username, "builder-1234");
        assert_eq!(sender.name, "Builder");
        assert_eq!(sender.repo, "agent-mesh");
        assert_eq!(sender.node_name, "workstation");

        let op = sender_operator(&store).await;
        assert_eq!(op.username, "operator");
        assert_eq!(op.name, "Operator");
        assert_eq!(op.repo, "");
        assert_eq!(op.node_name, "workstation");

        let remote = NodeId::new("12345678-aaaa-bbbb");
        assert_eq!(node_display_name(&store, &remote).await, "12345678");
    }
}
