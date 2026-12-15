//! Delivery receipts: when a delivery for a remote sender reaches a terminal
//! state (`admitted` or `dead-lettered`), append a `dm` inside the original
//! message's channel back to that sender (WP-M12: no global notifications).
//! Transient `retrying` failures do not emit receipts.
//! The receipt is itself a normal synced message; the sender's node derives
//! its delivery intent on apply. Receipts are suppressed for local senders
//! (they can query `GET /api/messages/<id>` deliveries), for receipt messages
//! themselves, and when the original sender is no longer an active member of
//! the channel.

use std::sync::Arc;

use chrono::Utc;
use mesh_domain::{AgentId, AgentProfile, Envelope, MessageClass, MsgId, Sender};

use crate::auth::{is_operator, sender_from_profile};
use crate::state::AppState;

/// Payload for a delivery receipt notification. Pure; unit-tested.
pub(crate) fn receipt_payload(
    in_reply_to: &MsgId,
    recipient_agent: &AgentId,
    state: &str,
    attempts: i64,
    error: Option<&str>,
) -> serde_json::Value {
    serde_json::json!({
        "event": "delivery_receipt",
        "in_reply_to": in_reply_to.as_str(),
        "recipient_agent": recipient_agent.as_str(),
        "state": state,
        "attempts": attempts,
        "error": error,
    })
}

/// Human-readable receipt body. Errors add the attempt count and reason.
/// Pure; unit-tested.
pub(crate) fn receipt_body(
    msg_id: &MsgId,
    username: &str,
    state: &str,
    attempts: i64,
    error: Option<&str>,
) -> String {
    let base = format!(
        "delivery receipt: message {} to @{} -> {}",
        msg_id.as_str(),
        username,
        state
    );
    match error {
        Some(err) => format!("{base} (attempts {attempts}: {err})"),
        None => base,
    }
}

/// Whether a delivery outcome should produce a receipt back to the sender.
/// Only remote, non-operator senders of non-receipt messages get one.
pub(crate) fn should_receipt(
    origin_is_remote: bool,
    sender_is_operator: bool,
    is_receipt: bool,
) -> bool {
    origin_is_remote && !sender_is_operator && !is_receipt
}

/// Whether `env` is itself a delivery receipt (suppresses receipt-of-receipt).
pub(crate) fn is_receipt_env(env: &Envelope) -> bool {
    env.payload
        .as_ref()
        .and_then(|p| p.get("event"))
        .and_then(|v| v.as_str())
        == Some("delivery_receipt")
}

async fn receipt_sender(state: &AppState, target: &AgentProfile) -> Sender {
    let agent = state
        .store
        .get_agent(&target.agent_id)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| target.clone());
    sender_from_profile(&state.store, &agent).await
}

/// Append and broadcast a delivery receipt for a terminal outcome (`admitted`
/// or `dead-lettered`) when the rules allow it. Failures are logged and never
/// affect the delivery itself.
pub(crate) async fn maybe_send_receipt(
    state: &Arc<AppState>,
    env: &Envelope,
    target: &AgentProfile,
    state_str: &str,
    attempts: i64,
    last_error: Option<&str>,
) {
    let local_node = state.store.node_id();
    let origin_is_remote = env.sender.node_id != local_node;
    if !should_receipt(
        origin_is_remote,
        is_operator(&env.sender.agent_id),
        is_receipt_env(env),
    ) {
        return;
    }
    // V-1/V-2: never send a receipt into a channel the original sender has
    // unsubscribed from; it would be invisible to them and violate membership.
    match state.store.is_subscribed(&env.sender.agent_id, &env.channel).await {
        Ok(true) => {}
        Ok(false) => {
            tracing::debug!(
                msg = %env.id,
                channel = %env.channel,
                sender = %env.sender.agent_id,
                "delivery receipt skipped: sender no longer subscribed"
            );
            return;
        }
        Err(e) => {
            tracing::warn!(err=%e, msg = %env.id, "delivery receipt membership check failed");
            return;
        }
    }
    let sender = receipt_sender(state, target).await;
    let receipt = Envelope {
        id: MsgId::mint(),
        class: MessageClass::Dm,
        channel: env.channel.clone(),
        recipients: vec![env.sender.agent_id.clone()],
        sender,
        body: receipt_body(&env.id, &target.username, state_str, attempts, last_error),
        payload: Some(receipt_payload(
            &env.id,
            &target.agent_id,
            state_str,
            attempts,
            last_error,
        )),
        silent: true,
        created_at: Utc::now(),
        origin_node: local_node,
    };
    match state.store.insert_local_message(&receipt).await {
        Ok(_) => {
            state.syncer.notify_local_write();
            let _ = state.broadcast.send(receipt);
        }
        Err(e) => tracing::warn!(err=%e, msg = %env.id, "delivery receipt insert failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mesh_domain::NodeId;
    use serde_json::json;

    fn envelope(payload: Option<serde_json::Value>) -> Envelope {
        Envelope {
            id: MsgId::mint(),
            class: MessageClass::Broadcast,
            channel: "general".into(),
            recipients: Vec::new(),
            sender: Sender {
                agent_id: AgentId::new("ag_sender"),
                agent_key: "sender".into(),
                node_id: NodeId::new("n_remote"),
                username: "sender".into(),
                name: "Sender".into(),
                repo: "repo".into(),
                node_name: "remote-node".into(),
            },
            body: String::new(),
            payload,
            silent: true,
            created_at: Utc::now(),
            origin_node: NodeId::new("n_remote"),
        }
    }

    #[test]
    fn receipt_payload_shape() {
        let msg = MsgId::new("msg_1");
        let agent = AgentId::new("ag_target");
        let p = receipt_payload(&msg, &agent, "admitted", 1, None);
        assert_eq!(p["event"], "delivery_receipt");
        assert_eq!(p["in_reply_to"], "msg_1");
        assert_eq!(p["recipient_agent"], "ag_target");
        assert_eq!(p["state"], "admitted");
        assert_eq!(p["attempts"], 1);
        assert!(p["error"].is_null());

        let failed = receipt_payload(&msg, &agent, "dead-lettered", 2, Some("bad session"));
        assert_eq!(failed["state"], "dead-lettered");
        assert_eq!(failed["attempts"], 2);
        assert_eq!(failed["error"], "bad session");
    }

    #[test]
    fn receipt_body_includes_error_only_for_failures() {
        let msg = MsgId::new("msg_2");
        assert_eq!(
            receipt_body(&msg, "alice", "admitted", 1, None),
            "delivery receipt: message msg_2 to @alice -> admitted"
        );
        assert_eq!(
            receipt_body(&msg, "alice", "dead-lettered", 2, Some("connection refused")),
            "delivery receipt: message msg_2 to @alice -> dead-lettered (attempts 2: connection refused)"
        );
    }

    #[test]
    fn should_receipt_requires_remote_non_operator_non_receipt() {
        assert!(should_receipt(true, false, false));
        assert!(!should_receipt(false, false, false));
        assert!(!should_receipt(true, true, false));
        assert!(!should_receipt(true, false, true));
        assert!(!should_receipt(false, true, false));
    }

    #[test]
    fn detects_receipt_payload() {
        assert!(is_receipt_env(&envelope(Some(json!({"event": "delivery_receipt"})))));
        assert!(!is_receipt_env(&envelope(Some(json!({"event": "interrupt"})))));
        assert!(!is_receipt_env(&envelope(None)));
    }
}
