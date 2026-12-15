//! WP-M12 route tests (part 2): history pagination/visibility, node
//! `is_self`, unsubscribe semantics.

mod wp_m12_common;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use mesh_domain::{MessageClass, NodeId, NodeProfile};
use serde_json::json;
use wp_m12_common::*;

#[tokio::test]
async fn history_visibility_pagination_and_single_get() {
    let store = open_store("feed").await;
    let node = store.node_id();
    let alice = agent(&store, "alice", &node).await;
    let bob = agent(&store, "bob", &node).await;
    let carol = agent(&store, "carol", &node).await;
    let general = channel(&store, "general", &alice.agent_id).await;
    let other = channel(&store, "other", &carol.agent_id).await;
    subscribe(&store, &bob.agent_id, &general).await;

    let base = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    for i in 0..6u64 {
        let env = msg_env(
            MessageClass::Broadcast,
            "general",
            Vec::new(),
            &alice,
            base + ChronoDuration::seconds(i as i64),
        );
        store.insert_local_message(&env).await.unwrap();
    }
    let dm = msg_env(
        MessageClass::Dm,
        "general",
        vec![bob.agent_id.clone()],
        &alice,
        base + ChronoDuration::seconds(10),
    );
    store.insert_local_message(&dm).await.unwrap();
    let other_msg = msg_env(
        MessageClass::Broadcast,
        "other",
        Vec::new(),
        &carol,
        base + ChronoDuration::seconds(11),
    );
    store.insert_local_message(&other_msg).await.unwrap();
    let _ = other;

    let live = boot(store.clone()).await;
    let client = reqwest::Client::new();
    let url = format!("{}/api/messages?channel=general", live.url);

    let (s, page1) = get(&client, &url, Some(&alice.agent_id)).await;
    assert_eq!(s, 200);
    let msgs = page1["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 5);
    assert_eq!(msgs[0]["class"], "dm");
    assert_eq!(msgs[0]["id"], dm.id.as_str());
    let next = page1["next"].as_str().unwrap().to_owned();
    let cursor = DateTime::parse_from_rfc3339(&next)
        .unwrap()
        .with_timezone(&Utc);
    let fifth = DateTime::parse_from_rfc3339(msgs[4]["created_at"].as_str().unwrap())
        .unwrap()
        .with_timezone(&Utc);
    assert_eq!(cursor, fifth);

    let page2_url = format!("{url}&before={next}");
    let (s, page2) = get(&client, &page2_url, Some(&alice.agent_id)).await;
    assert_eq!(s, 200);
    let msgs2 = page2["messages"].as_array().unwrap();
    assert_eq!(msgs2.len(), 2);
    assert!(page2["next"].is_null());

    // Non-member querying the channel gets an empty list (no leak).
    let (s, hidden) = get(&client, &url, Some(&carol.agent_id)).await;
    assert_eq!(s, 200);
    assert_eq!(hidden["messages"].as_array().unwrap().len(), 0);

    // Indirect DM/get visibility: outsider 404, visible participant 200.
    let dm_url = format!("{}/api/messages/{}", live.url, dm.id.as_str());
    let (s, _) = get(&client, &dm_url, Some(&carol.agent_id)).await;
    assert_eq!(s, 404);
    let (s, visible) = get(&client, &dm_url, Some(&bob.agent_id)).await;
    assert_eq!(s, 200);
    assert_eq!(visible["message"]["id"], dm.id.as_str());

    // Query parse errors are 422; over-cap limit is clamped not rejected.
    let (s, _) = get(
        &client,
        &format!("{}/api/messages?limit=abc", live.url),
        Some(&alice.agent_id),
    )
    .await;
    assert_eq!(s, 422);
    let (s, all_visible) = get(
        &client,
        &format!("{url}&limit=500"),
        Some(&alice.agent_id),
    )
    .await;
    assert_eq!(s, 200);
    assert_eq!(all_visible["messages"].as_array().unwrap().len(), 7);
    assert!(all_visible["next"].is_null());
    live.handle.abort();
}

#[tokio::test]
async fn nodes_is_self_follows_caller_owning_node() {
    let store = open_store("nodes").await;
    let local = store.node_id();
    let remote = NodeId::mint();
    let now = Utc::now();
    for (id, name) in [(&local, "local-box"), (&remote, "remote-box")] {
        store
            .apply_local_node(&NodeProfile {
                node_id: id.clone(),
                name: name.to_owned(),
                description: String::new(),
                hostname: String::new(),
                os_user: String::new(),
                updated_at: now,
            })
            .await
            .unwrap();
    }
    let local_agent = agent(&store, "local-agent", &local).await;
    let remote_agent = agent(&store, "remote-agent", &remote).await;
    let live = boot(store.clone()).await;
    let client = reqwest::Client::new();
    let url = format!("{}/api/nodes", live.url);

    let check = |val: &serde_json::Value, want_local: bool, want_remote: bool| {
        let arr = val.as_array().unwrap();
        let l = arr.iter().find(|n| n["node_id"] == local.as_str()).unwrap();
        let r = arr
            .iter()
            .find(|n| n["node_id"] == remote.as_str())
            .unwrap();
        assert_eq!(l["is_self"].as_bool(), Some(want_local));
        assert_eq!(r["is_self"].as_bool(), Some(want_remote));
    };
    let (s, v) = get(&client, &url, None).await;
    assert_eq!(s, 200);
    check(&v, true, false);
    let (_, v) = get(&client, &url, Some(&local_agent.agent_id)).await;
    check(&v, true, false);
    let (_, v) = get(&client, &url, Some(&remote_agent.agent_id)).await;
    check(&v, false, true);
    live.handle.abort();
}

#[tokio::test]
async fn unsubscribe_hides_history_and_blocks_sending() {
    let store = open_store("unsub").await;
    let node = store.node_id();
    let alice = agent(&store, "alice", &node).await;
    let bob = agent(&store, "bob", &node).await;
    let general = channel(&store, "general", &alice.agent_id).await;
    subscribe(&store, &bob.agent_id, &general).await;
    let live = boot(store.clone()).await;
    let client = reqwest::Client::new();
    let msg_url = format!("{}/api/messages", live.url);

    let (s, env) = post(
        &client,
        &msg_url,
        Some(&bob.agent_id),
        json!({"class":"broadcast","channel":"general","body":"before leave"}),
    )
    .await;
    assert_eq!(s, 201, "{env}");
    let msg_id = env["id"].as_str().unwrap().to_owned();

    let ch_url = format!("{}/api/channels/general", live.url);
    let (s, body) = post(
        &client,
        &format!("{ch_url}/unsubscribe"),
        Some(&bob.agent_id),
        json!({}),
    )
    .await;
    assert_eq!(s, 200, "{body}");

    let (s, err) = post(
        &client,
        &msg_url,
        Some(&bob.agent_id),
        json!({"class":"broadcast","channel":"general","body":"after leave"}),
    )
    .await;
    assert_eq!(s, 403, "{err}");
    assert_eq!(err["error"]["code"], "not_member");

    let (s, feed) = get(
        &client,
        &format!("{}/api/messages?channel=general", live.url),
        Some(&bob.agent_id),
    )
    .await;
    assert_eq!(s, 200);
    assert_eq!(feed["messages"].as_array().unwrap().len(), 0);
    let (s, _) = get(
        &client,
        &format!("{}/api/messages/{}", live.url, msg_id),
        Some(&bob.agent_id),
    )
    .await;
    assert_eq!(s, 404);

    // Alice still sees history; re-subscribe restores Bob's listing.
    let (s, afeed) = get(
        &client,
        &format!("{}/api/messages?channel=general", live.url),
        Some(&alice.agent_id),
    )
    .await;
    assert_eq!(s, 200);
    assert_eq!(afeed["messages"].as_array().unwrap().len(), 1);

    let (s, _) = post(
        &client,
        &format!("{ch_url}/subscribe"),
        Some(&bob.agent_id),
        json!({}),
    )
    .await;
    assert_eq!(s, 200);
    let (s, feed) = get(
        &client,
        &format!("{}/api/messages?channel=general", live.url),
        Some(&bob.agent_id),
    )
    .await;
    assert_eq!(s, 200);
    assert_eq!(feed["messages"].as_array().unwrap().len(), 1);
    live.handle.abort();
}
