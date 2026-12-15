//! WP-M08 — delivery scenarios (D-1, D-2, D-3, D-4, D-5, C-4).
//!
//! D-4 / C-4 / D-3 drive the real `mesh-opencode` `DeliveryClient` against the
//! loopback fake OpenCode server. D-1 / D-5 drive the real server's send route
//! and assert on the store's delivery table.

use chrono::Utc;
use hyper::StatusCode;
use mesh_domain::{AgentId, DeliveryState, Envelope, MessageClass, MsgId, NodeId, Sender};
use mesh_opencode::{DeliveryClient, DeliveryTarget};

use crate::fakes::opencode::FakeOpenCode;
use crate::nodes::{agent, boot_server, channel, open_store, post_json};
use crate::tempdir::TempDir;
use crate::Check;

fn envelope_for(silent: bool) -> Envelope {
    let node = NodeId::mint();
    let sender = AgentId::mint();
    Envelope {
        id: MsgId::mint(),
        class: MessageClass::Broadcast,
        channel: "general".to_owned(),
        recipients: Vec::new(),
        sender: Sender {
            agent_id: sender.clone(),
            agent_key: "a@r".to_owned(),
            node_id: node.clone(),
            username: "a".to_owned(),
            name: "Agent A".to_owned(),
            repo: "r".to_owned(),
            node_name: "node".to_owned(),
        },
        body: "deploy ok".to_owned(),
        payload: Some(serde_json::json!({ "event": "deploy.finished" })),
        silent,
        created_at: Utc::now(),
        origin_node: node,
    }
}

fn target(port: u16) -> DeliveryTarget {
    DeliveryTarget {
        session_id: "ses_1".to_owned(),
        port,
        username: "opencode".to_owned(),
        password: None,
        directory: "/tmp".to_owned(),
    }
}

// invariant: D-4 — a silent message is never delivered with delivery:"wake".
async fn d4_silent_is_queue() -> Check {
    let name = "D-4 silent message is delivered as \"queue\"";
    let fake = FakeOpenCode::start(StatusCode::OK).await;
    let env = envelope_for(true);
    let client = DeliveryClient::new();
    let out = client.deliver(&env, &target(fake.port())).await;
    let recs = fake.requests().await;
    let delivered = recs.first().map(|r| r.body.clone()).unwrap_or_default();
    let parsed: serde_json::Value = serde_json::from_str(&delivered).unwrap_or(serde_json::Value::Null);
    let delivery = parsed["delivery"].as_str().unwrap_or("").to_owned();

    let ok = matches!(out, mesh_opencode::Outcome::Admitted { .. })
        && parsed["text"].as_str().is_some()
        && delivery == "queue"
        && delivery != "wake";
    Check::new(name, ok, Some(format!("delivery={delivery:?} outcome={out:?}")))
}

// invariant: C-4 — password unset means no Authorization header is sent.
async fn c4_no_auth_without_password() -> Check {
    let name = "C-4 no auth header when password is unset";
    let fake = FakeOpenCode::start(StatusCode::OK).await;
    let env = envelope_for(false);
    let client = DeliveryClient::new();
    let _ = client.deliver(&env, &target(fake.port())).await;
    let recs = fake.requests().await;
    let auth = recs.first().and_then(|r| r.auth.clone());
    let ok = auth.is_none() && recs.len() == 1;
    Check::new(name, ok, Some(format!("auth={auth:?} posts={}", recs.len())))
}

// invariant: D-3 — admitted is set only on a 2xx; anything else is Failed.
async fn d3_admitted_only_on_2xx() -> Check {
    let name = "D-3 admitted only on 2xx (and one POST per deliver)";
    let client = DeliveryClient::new();

    let ok200 = FakeOpenCode::start(StatusCode::OK).await;
    let env = envelope_for(false);
    let a = client.deliver(&env, &target(ok200.port())).await;
    let one_post = ok200.requests().await.len() == 1;
    let admitted = matches!(a, mesh_opencode::Outcome::Admitted { status: 200 });

    let err500 = FakeOpenCode::start(StatusCode::INTERNAL_SERVER_ERROR).await;
    let e = client.deliver(&env, &target(err500.port())).await;
    let failed500 = matches!(e, mesh_opencode::Outcome::Failed { status: Some(500), .. });

    // A closed port -> transport error -> Failed with no status.
    let dead_port = crate::nodes::reserve_port().await;
    let t = client.deliver(&env, &target(dead_port)).await;
    let transport_fail = matches!(t, mesh_opencode::Outcome::Failed { status: None, .. });

    let ok = admitted && one_post && failed500 && transport_fail;
    Check::new(name, ok, Some(format!("2xx:{:?} 500:{:?} refused:{:?}", a, e, t)))
}

// invariant: D-2 — the same message applied twice yields one delivery intent.
async fn d2_same_message_one_intent() -> Check {
    let name = "D-2 same message twice yields one delivery intent";
    let dir = TempDir::new("d2");
    let s = open_store(&dir, "s").await;
    let msg = MsgId::mint();
    let ag = AgentId::mint();
    s.enqueue_delivery(&msg, &ag).await.unwrap();
    s.enqueue_delivery(&msg, &ag).await.unwrap();
    let due = s.due_deliveries(Utc::now(), 100).await.unwrap();
    let ok = due.len() == 1 && due[0].state == DeliveryState::Queued;
    Check::new(name, ok, Some(format!("intents {}", due.len())))
}

// invariant: D-1 — a node delivers only to agents hosted on its own node.
// The real send route resolves the recipient and enqueues only when
// agent.node_id == self. A remote-hosted agent gets no local intent.
async fn d1_node_delivers_local_only() -> Check {
    let name = "D-1 node delivers only to its own agents";
    let dir = TempDir::new("d1");
    let store = open_store(&dir, "s").await;
    let node = store.node_id();
    let remote_node = NodeId::mint();
    let local = AgentId::mint();
    let remote = AgentId::mint();
    store.apply_local_agent(&agent(&local, &node, "loc@r")).await.unwrap();
    store.apply_local_agent(&agent(&remote, &remote_node, "rem@r")).await.unwrap();
    let ch = channel("general", &local, &node);
    store.apply_local_channel(&ch).await.unwrap();
    store.apply_local_subscription(&remote, &ch.id).await.unwrap();

    let live = boot_server(store.clone(), "sec").await;
    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "class": "dm",
        "channel": "general",
        "recipients": [remote.as_str()],
        "body": "hi"
    });
    let (status, val) = post_json(&client, &format!("{}/api/messages", live.local_url()), body).await;
    let msg_id = val["id"].as_str().unwrap_or("").to_owned();
    let due = store.due_deliveries(Utc::now(), 100).await.unwrap();
    let has_remote = due
        .iter()
        .any(|d| d.message_id.as_str() == msg_id && d.agent_id == remote);
    let ok = status == 201 && !has_remote;
    Check::new(name, ok, Some(format!("status {status} remote_intent {has_remote}")))
}

// invariant: D-5 — agent_operator produces no delivery intent.
async fn d5_operator_no_intent() -> Check {
    let name = "D-5 agent_operator gets no delivery intent";
    let dir = TempDir::new("d5");
    let store = open_store(&dir, "s").await;
    let node = store.node_id();
    let op_id = AgentId::new("agent_operator");
    store.apply_local_agent(&agent(&op_id, &node, "operator@n")).await.unwrap();
    let ch = channel("general", &op_id, &node);
    store.apply_local_channel(&ch).await.unwrap();

    let live = boot_server(store.clone(), "sec").await;
    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "class": "dm",
        "channel": "general",
        "recipients": [op_id.as_str()],
        "body": "reply"
    });
    let (status, val) = post_json(&client, &format!("{}/api/messages", live.local_url()), body).await;
    let msg_id = val["id"].as_str().unwrap_or("").to_owned();
    let due = store.due_deliveries(Utc::now(), 100).await.unwrap();
    let has_intent = due.iter().any(|d| d.message_id.as_str() == msg_id);
    let ok = status == 201 && !has_intent;
    Check::new(name, ok, Some(format!("status {status} intents {}", due.len())))
}

/// Run all delivery checks.
pub async fn run() -> Vec<Check> {
    vec![
        d4_silent_is_queue().await,
        c4_no_auth_without_password().await,
        d3_admitted_only_on_2xx().await,
        d2_same_message_one_intent().await,
        d1_node_delivers_local_only().await,
        d5_operator_no_intent().await,
    ]
}
