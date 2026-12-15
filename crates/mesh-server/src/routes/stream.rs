//! `/api/stream` — SSE of new messages. A broadcast is fanned out on every
//! applied message; each connection filters to what the caller can see.

use std::collections::HashSet;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::{Body, Frame};
use hyper::{Response, StatusCode};
use tokio::sync::mpsc;

use mesh_domain::{AgentId, Envelope, MessageClass};
use mesh_store::MeshStore;

use crate::auth::Caller;
use crate::respond::HttpResponse;
use crate::state::AppState;

pub async fn handle(state: Arc<AppState>, caller: &Caller) -> HttpResponse {
    let mut rx = state.broadcast.subscribe();
    let (tx, rx_body) = mpsc::channel::<Bytes>(16);
    let caller = caller.clone();

    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(env) => {
                    if sse_matches(&env, &caller, &state.store).await {
                        let mut data = String::from("event: message\ndata: ");
                        data.push_str(&serde_json::to_string(&env).unwrap_or_default());
                        data.push_str("\n\n");
                        if tx.send(Bytes::from(data)).await.is_err() {
                            break;
                        }
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    Response::builder()
        .status(StatusCode::OK)
        .header(hyper::header::CONTENT_TYPE, "text/event-stream")
        .header(hyper::header::CACHE_CONTROL, "no-cache")
        .body(SseBody::new(rx_body).boxed_unsync())
        .unwrap_or_else(|_| crate::respond::internal())
}

/// Pure SSE filter decision, unit-testable without a live socket. `subscribed`
/// carries the subscriber id set for `env.channel`.
///
/// - Operator sees every message (UI).
/// - Agent caller must be an active subscriber of `env.channel`; `dm` then
///   requires caller to be sender or a recipient, while `broadcast` and
///   `notification` are visible to every channel member.
pub fn sse_matches_pure(
    env: &Envelope,
    caller: &Caller,
    subscribed: Option<&HashSet<AgentId>>,
) -> bool {
    if caller.is_operator {
        return true;
    }
    let member = subscribed
        .map(|s| s.contains(&caller.agent_id))
        .unwrap_or(false);
    if !member {
        return false;
    }
    match env.class {
        MessageClass::Dm => {
            env.sender.agent_id == caller.agent_id || env.recipients.contains(&caller.agent_id)
        }
        MessageClass::Broadcast | MessageClass::Notification => true,
    }
}

/// The async wrapper that computes the subscriber set for `env.channel`.
async fn sse_matches(env: &Envelope, caller: &Caller, store: &MeshStore) -> bool {
    if caller.is_operator {
        return true;
    }
    let Ok(Some(ch)) = store.channel_by_slug(&env.channel).await else {
        return false;
    };
    let Ok(subs) = store.subscribers(ch.id.as_str()).await else {
        return false;
    };
    let set: HashSet<AgentId> = subs.into_iter().collect();
    sse_matches_pure(env, caller, Some(&set))
}

/// A streaming response body fed by an `mpsc` channel. `tokio` mpsc receivers
/// are `Unpin`, so `Pin::get_mut` is available without `unsafe`.
struct SseBody {
    rx: mpsc::Receiver<Bytes>,
}

impl SseBody {
    fn new(rx: mpsc::Receiver<Bytes>) -> Self {
        Self { rx }
    }
}

impl Body for SseBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.get_mut().rx.poll_recv(cx) {
            Poll::Ready(Some(b)) => Poll::Ready(Some(Ok(Frame::data(b)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::OPERATOR_AGENT_ID;
    use chrono::Utc;
    use mesh_domain::{MsgId, NodeId, Sender};

    fn caller(agent_id: &str, operator: bool) -> Caller {
        Caller {
            agent_id: AgentId::new(agent_id),
            agent_key: format!("{agent_id}@repo"),
            node_id: NodeId::mint(),
            is_operator: operator,
        }
    }

    fn env(class: MessageClass, recipients: Vec<&str>, channel: &str) -> Envelope {
        Envelope {
            id: MsgId::mint(),
            class,
            channel: channel.to_owned(),
            recipients: recipients.into_iter().map(AgentId::new).collect(),
            sender: Sender {
                agent_id: AgentId::new("a"),
                agent_key: "a@repo".into(),
                node_id: NodeId::mint(),
                username: "a-1234".into(),
                name: "Agent A".into(),
                repo: "repo".into(),
                node_name: "node-a".into(),
            },
            body: "hi".into(),
            payload: None,
            silent: false,
            created_at: Utc::now(),
            origin_node: NodeId::mint(),
        }
    }

    #[test]
    fn dm_goes_to_sender_and_recipient_only_when_member() {
        let c = caller("bob", false);
        let mut subs = HashSet::new();
        subs.insert(AgentId::new("bob"));
        assert!(sse_matches_pure(
            &env(MessageClass::Dm, vec!["bob"], "chan"),
            &c,
            Some(&subs)
        ));
        let mut only_alice = HashSet::new();
        only_alice.insert(AgentId::new("alice"));
        assert!(!sse_matches_pure(
            &env(MessageClass::Dm, vec!["alice"], "chan"),
            &c,
            Some(&only_alice)
        ));
        // Membership is required even for the recipient.
        assert!(!sse_matches_pure(
            &env(MessageClass::Dm, vec!["bob"], "chan"),
            &c,
            Some(&only_alice)
        ));
    }

    // invariant: operator sees every message (UI).
    #[test]
    fn operator_sees_everything() {
        let op = caller(OPERATOR_AGENT_ID, true);
        let agent = caller("bob", false);
        let mut subs = HashSet::new();
        subs.insert(AgentId::new("alice"));
        let reply = env(MessageClass::Dm, vec![OPERATOR_AGENT_ID], "chan");
        assert!(sse_matches_pure(&reply, &op, None));
        assert!(!sse_matches_pure(&reply, &agent, Some(&subs)));
    }

    #[test]
    fn channel_scoped_classes_require_subscription() {
        let c = caller("bob", false);
        let mut subs = HashSet::new();
        subs.insert(AgentId::new("bob"));
        let msg = env(MessageClass::Broadcast, vec![], "shop");
        assert!(sse_matches_pure(&msg, &c, Some(&subs)));
        let mut other = HashSet::new();
        other.insert(AgentId::new("alice"));
        assert!(!sse_matches_pure(&msg, &c, Some(&other)));
        assert!(!sse_matches_pure(&msg, &c, None));
    }

    #[test]
    fn broadcast_and_notification_visible_to_members() {
        let c = caller("bob", false);
        let mut subs = HashSet::new();
        subs.insert(AgentId::new("bob"));
        assert!(sse_matches_pure(
            &env(MessageClass::Broadcast, vec![], "chan"),
            &c,
            Some(&subs)
        ));
        assert!(sse_matches_pure(
            &env(MessageClass::Notification, vec![], "chan"),
            &c,
            Some(&subs)
        ));
    }
}
