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
use crate::state::{AppState, OPERATOR_AGENT_ID};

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

/// Pure SSE filter decision, unit-testable without a live socket.
///
/// - `dm`: to the caller, or to the operator when the caller *is* the operator.
/// - `channel`: the caller must be subscribed to the channel (`subscribed`
///   carries the subscriber id set for that channel).
/// - `broadcast`/`notification`: always visible.
pub fn sse_matches_pure(
    env: &Envelope,
    caller: &Caller,
    subscribed: Option<&HashSet<AgentId>>,
) -> bool {
    match env.class {
        MessageClass::Dm => {
            if env.recipient.as_ref() == Some(&caller.agent_id) {
                return true;
            }
            if caller.is_operator {
                return env
                    .recipient
                    .as_ref()
                    .map(|r| r.as_str() == OPERATOR_AGENT_ID)
                    .unwrap_or(false);
            }
            false
        }
        MessageClass::Channel => subscribed
            .map(|s| s.contains(&caller.agent_id))
            .unwrap_or(false),
        MessageClass::Broadcast | MessageClass::Notification => true,
    }
}

/// The async wrapper that computes the subscriber set for a channel message.
async fn sse_matches(env: &Envelope, caller: &Caller, store: &MeshStore) -> bool {
    if env.class != MessageClass::Channel {
        return sse_matches_pure(env, caller, None);
    }
    let Some(slug) = &env.channel else {
        return false;
    };
    let Ok(Some(ch)) = store.channel_by_slug(slug).await else {
        return false;
    };
    let Ok(subs) = store.subscribers(&ch.id.as_str()).await else {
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

    fn env(class: MessageClass, recipient: Option<&str>, channel: Option<&str>) -> Envelope {
        Envelope {
            id: MsgId::mint(),
            class,
            channel: channel.map(str::to_owned),
            recipient: recipient.map(AgentId::new),
            sender: Sender {
                agent_id: AgentId::new("a"),
                agent_key: "a@repo".into(),
                node_id: NodeId::mint(),
            },
            body: "hi".into(),
            payload: None,
            silent: false,
            created_at: Utc::now(),
            origin_node: NodeId::mint(),
        }
    }

    #[test]
    fn dm_goes_to_recipient_only() {
        let c = caller("bob", false);
        assert!(sse_matches_pure(&env(MessageClass::Dm, Some("bob"), None), &c, None));
        assert!(!sse_matches_pure(&env(MessageClass::Dm, Some("alice"), None), &c, None));
    }

    // invariant: operator replies are seen only by the operator (UI).
    #[test]
    fn operator_replies_go_to_operator_only() {
        let op = caller(OPERATOR_AGENT_ID, true);
        let agent = caller("bob", false);
        let reply = env(MessageClass::Dm, Some(OPERATOR_AGENT_ID), Some("chan"));
        assert!(sse_matches_pure(&reply, &op, None));
        assert!(!sse_matches_pure(&reply, &agent, None));
    }

    #[test]
    fn channel_requires_subscription() {
        let c = caller("bob", false);
        let mut subs = HashSet::new();
        subs.insert(AgentId::new("bob"));
        let msg = env(MessageClass::Channel, None, Some("shop"));
        assert!(sse_matches_pure(&msg, &c, Some(&subs)));
        let mut other = HashSet::new();
        other.insert(AgentId::new("alice"));
        assert!(!sse_matches_pure(&msg, &c, Some(&other)));
    }

    #[test]
    fn broadcast_and_notification_always_visible() {
        let c = caller("bob", false);
        assert!(sse_matches_pure(&env(MessageClass::Broadcast, None, None), &c, None));
        assert!(sse_matches_pure(&env(MessageClass::Notification, None, None), &c, None));
    }
}
