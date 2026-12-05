//! Auth helpers: the peer bearer check (A-2) and local caller resolution.
//!
//! The local API authenticates by loopback binding; the peer API requires the
//! `MESH_SECRET` bearer on every request. `[Caller]` models the acting entity
//! for a local request: a registered agent (via `X-Agent-Id`) or, by default,
//! the reserved operator.

use hyper::Request;

use mesh_domain::{AgentId, NodeId};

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
}
