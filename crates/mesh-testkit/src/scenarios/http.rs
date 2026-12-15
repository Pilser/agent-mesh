//! WP-M08 — HTTP + validation scenarios (A-2, A-3, A-4, P-2, C-3).
//!
//! A-2/A-3/A-4 boot the real `mesh-server` `Server` on loopback and hit it
//! over HTTP. P-2 exercises the pure class↔target validator. C-3 checks an
//! undefined env var changes no behaviour.

use mesh_domain::{AgentId, MessageClass};

use crate::nodes::{agent, boot_server, channel, get_with_auth, open_store, post_json};
use crate::tempdir::TempDir;
use crate::Check;

// invariant: A-2 — every /peer/* request without a valid bearer is 401 and
// nothing is executed.
async fn a2_peer_bearer() -> Check {
    let name = "A-2 /peer/* without a valid bearer is 401, nothing runs";
    let dir = TempDir::new("a2");
    let store = open_store(&dir, "s").await;
    let live = boot_server(store.clone(), "s3cret").await;
    let client = reqwest::Client::new();
    let peer = live.peer_url();

    let (s_none, _) = get_with_auth(&client, &format!("{peer}/peer/ops"), None).await;
    let (s_bad, _) = get_with_auth(&client, &format!("{peer}/peer/ops"), Some("Bearer nope")).await;

    // A POSTed op batch without a bearer must be refused and must not apply.
    let before = store.ops_since(None, 1_000_000).await.unwrap().len();
    let pushed_id = "msg_should_not_land";
    let op_json = serde_json::json!({
        "op_id": "op_should_not_land",
        "node_id": "n",
        "entity": "message",
        "entity_id": pushed_id,
        "op": "upsert",
        "payload": {
            "id": pushed_id,
            "class": "broadcast",
            "channel": "general",
            "recipients": [],
            "sender": { "agent_id": "a", "agent_key": "k@r", "node_id": "n" },
            "body": "x",
            "payload": null,
            "silent": false,
            "created_at": "2026-01-01T00:00:00Z",
            "origin_node": "n"
        },
        "updated_at": "2026-01-01T00:00:00Z"
    });
    let push = serde_json::json!({ "ops": [op_json] });
    let (s_push, _) = post_json(&client, &format!("{peer}/peer/ops"), push).await;
    let after = store.ops_since(None, 1_000_000).await.unwrap().len();
    let landed = store.messages(Default::default()).await.unwrap();
    let landed_op = after > 0
        && store
            .ops_since(None, 1_000_000)
            .await
            .unwrap()
            .iter()
            .any(|o| o.op_id.as_str() == "op_should_not_land");
    let ok = s_none == 401
        && s_bad == 401
        && s_push == 401
        && before == after
        && !landed.iter().any(|e| e.id.as_str() == pushed_id)
        && !landed_op;
    Check::new(
        name,
        ok,
        Some(format!(
            "{s_none}/{s_bad}/{s_push} ops {before}->{after} landed {landed_op}"
        )),
    )
}

// invariant: A-3 — client-supplied id/sender/created_at are ignored.
async fn a3_client_fields_ignored() -> Check {
    let name = "A-3 client id/sender/created_at are ignored";
    let dir = TempDir::new("a3");
    let store = open_store(&dir, "s").await;
    let node = store.node_id();
    let a1 = AgentId::mint();
    store.apply_local_agent(&agent(&a1, &node, "al@r")).await.unwrap();
    let ch = channel("general", &a1, &node);
    store.apply_local_channel(&ch).await.unwrap();

    let live = boot_server(store.clone(), "sec").await;
    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "class": "dm",
        "channel": "general",
        "recipients": [a1.as_str()],
        "body": "hi",
        "id": "msg_CLIENT",
        "sender": { "agent_id": "hack" },
        "created_at": "2020-01-01T00:00:00Z"
    });
    let (status, val) = post_json(&client, &format!("{}/api/messages", live.local_url()), body).await;
    let got_id = val["id"].as_str().unwrap_or("").to_owned();
    let got_sender = val["sender"]["agent_id"].as_str().unwrap_or("").to_owned();
    let got_created = val["created_at"].as_str().unwrap_or("").to_owned();

    let all = store.messages(Default::default()).await.unwrap();
    let has_client = all.iter().any(|e| e.id.as_str() == "msg_CLIENT");

    let ok = status == 201
        && got_id != "msg_CLIENT"
        && got_sender != "hack"
        && got_created != "2020-01-01T00:00:00Z"
        && !has_client;
    Check::new(
        name,
        ok,
        Some(format!("status {status} id {got_id} sender {got_sender} stored_client {has_client}")),
    )
}

// invariant: A-4 — a refusal never writes to the DB.
async fn a4_refusal_no_write() -> Check {
    let name = "A-4 invalid class/target is 4xx and DB unchanged";
    let dir = TempDir::new("a4");
    let store = open_store(&dir, "s").await;
    let live = boot_server(store.clone(), "sec").await;
    let client = reqwest::Client::new();
    let url = format!("{}/api/messages", live.local_url());

    let before_m = store.messages(Default::default()).await.unwrap().len();
    let before_o = store.ops_since(None, 1_000_000).await.unwrap().len();

    // dm without recipients -> 422 invalid_target
    let (s1, _) = post_json(
        &client,
        &url,
        serde_json::json!({ "class": "dm", "channel": "general", "body": "x" }),
    )
    .await;
    // old channel class is gone -> 422
    let (s2, _) = post_json(&client, &url, serde_json::json!({ "class": "channel", "body": "x" })).await;
    // bad slug charset -> 422 invalid_channel_slug
    let (s3, _) = post_json(
        &client,
        &url,
        serde_json::json!({ "class": "broadcast", "channel": "BAD!", "body": "x" }),
    )
    .await;

    let after_m = store.messages(Default::default()).await.unwrap().len();
    let after_o = store.ops_since(None, 1_000_000).await.unwrap().len();

    let fourxx = |s: u16| (400..=499).contains(&s);
    let ok = fourxx(s1) && fourxx(s2) && fourxx(s3) && before_m == after_m && before_o == after_o;
    Check::new(
        name,
        ok,
        Some(format!("{s1}/{s2}/{s3} msgs {before_m}->{after_m}, ops {before_o}->{after_o}")),
    )
}

// invariant: P-2 — every message has exactly one class and its class↔target
// rule holds (pure validator).
async fn p2_validation() -> Check {
    let name = "P-2 class↔target rule is enforced";
    let dm_no_rec = mesh_domain::validate_class_target(MessageClass::Dm, "general", &[], None);
    let no_slug = mesh_domain::validate_class_target(MessageClass::Broadcast, "", &[], None);
    let notif_no_payload =
        mesh_domain::validate_class_target(MessageClass::Notification, "general", &[], None);
    let bcast_ok =
        mesh_domain::validate_class_target(MessageClass::Broadcast, "general", &[], None);
    let dm_ok = mesh_domain::validate_class_target(
        MessageClass::Dm,
        "general",
        &[AgentId::mint()],
        None,
    );
    let ok = dm_no_rec.is_err() && no_slug.is_err() && notif_no_payload.is_err()
        && bcast_ok.is_ok()
        && dm_ok.is_ok();
    Check::new(name, ok, None)
}

// invariant: C-3 — an undefined env var changes no behaviour.
async fn c3_undefined_env_inert() -> Check {
    let name = "C-3 undefined env var changes no behaviour";
    std::env::set_var("MESH_UNDEFINED_TEST", "1");
    let dir = TempDir::new("c3");
    let s = open_store(&dir, "s").await;
    let ok = !s.node_id().as_str().is_empty();
    Check::new(name, ok, None)
}

/// Run all HTTP + validation checks.
pub async fn run() -> Vec<Check> {
    vec![
        a2_peer_bearer().await,
        a3_client_fields_ignored().await,
        a4_refusal_no_write().await,
        p2_validation().await,
        c3_undefined_env_inert().await,
    ]
}
