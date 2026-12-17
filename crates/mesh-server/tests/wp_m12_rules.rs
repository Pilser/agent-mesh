//! PR-2 channel-rules route tests: rules dm on create/subscribe (incl.
//! resubscribe), empty-rules skip, member-only patch + update
//! notification, mention-triggered rules dm, and the duplicate-wake
//! regression (exactly one delivery intent for a local dm; the wake
//! filter itself is covered by the `wake_targets` unit test in
//! `routes/messages/tests.rs`).

mod wp_m12_common;

use mesh_domain::{AgentId, MsgId};
use serde_json::{json, Value};
use wp_m12_common::*;

async fn patch_req(
    client: &reqwest::Client,
    url: &str,
    who: &AgentId,
    body: Value,
) -> (u16, Value) {
    let resp = client
        .patch(url)
        .header("X-Agent-Id", who.as_str())
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap_or(Value::Null))
}

async fn feed(client: &reqwest::Client, base: &str, who: &AgentId, slug: &str) -> Vec<Value> {
    let (s, v) = get(
        client,
        &format!("{base}/api/messages?channel={slug}&limit=100"),
        Some(who),
    )
    .await;
    assert_eq!(s, 200);
    v["messages"].as_array().unwrap().clone()
}

fn rules_dms<'a>(msgs: &'a [Value], reason: &str) -> Vec<&'a Value> {
    msgs.iter()
        .filter(|m| {
            m["class"] == "dm"
                && m["payload"]["event"] == "channel_rules"
                && m["payload"]["reason"] == reason
        })
        .collect()
}

#[tokio::test]
async fn create_with_rules_sends_creator_dm_empty_rules_none() {
    let store = open_store("rules-create").await;
    let node = store.node_id();
    let alice = agent(&store, "alice", &node).await;
    let live = boot(store.clone()).await;
    let client = reqwest::Client::new();

    let (s, ch) = post(
        &client,
        &format!("{}/api/channels", live.url),
        Some(&alice.agent_id),
        json!({"slug":"ruled","description":"d","rules":"be kind"}),
    )
    .await;
    assert_eq!(s, 201, "{ch}");
    assert_eq!(ch["rules"], "be kind");

    let msgs = feed(&client, &live.url, &alice.agent_id, "ruled").await;
    let dms = rules_dms(&msgs, "create");
    assert_eq!(dms.len(), 1, "{msgs:?}");
    assert!(dms[0]["body"].as_str().unwrap().contains("be kind"));
    assert_eq!(dms[0]["payload"]["rules"], "be kind");
    assert_eq!(dms[0]["sender"]["agent_id"], "agent_operator");

    // No rules at create -> no rules dm.
    let (s, ch) = post(
        &client,
        &format!("{}/api/channels", live.url),
        Some(&alice.agent_id),
        json!({"slug":"plain","description":"d"}),
    )
    .await;
    assert_eq!(s, 201, "{ch}");
    assert_eq!(ch["rules"], "");
    let msgs = feed(&client, &live.url, &alice.agent_id, "plain").await;
    assert!(msgs.iter().all(|m| m["payload"]["event"] != "channel_rules"), "{msgs:?}");
    live.handle.abort();
}

#[tokio::test]
async fn subscribe_and_resubscribe_send_rules_dm_each_time() {
    let store = open_store("rules-subscribe").await;
    let node = store.node_id();
    let alice = agent(&store, "alice", &node).await;
    let bob = agent(&store, "bob", &node).await;
    let ruled = channel_with_rules(&store, "general", &alice.agent_id, "rule one").await;
    let plain = channel(&store, "plain", &alice.agent_id).await;
    let live = boot(store.clone()).await;
    let client = reqwest::Client::new();

    let sub = |slug: &str| format!("{}/api/channels/{slug}/subscribe", live.url);

    // First subscribe via HTTP -> one rules dm.
    let (s, v) = post(&client, &sub("general"), Some(&bob.agent_id), json!({})).await;
    assert_eq!(s, 200, "{v}");
    let msgs = feed(&client, &live.url, &bob.agent_id, "general").await;
    assert_eq!(rules_dms(&msgs, "subscribe").len(), 1, "{msgs:?}");

    // Already-subscribed no-op subscribe -> sends again.
    let (s, _) = post(&client, &sub("general"), Some(&bob.agent_id), json!({})).await;
    assert_eq!(s, 200);
    let msgs = feed(&client, &live.url, &bob.agent_id, "general").await;
    assert_eq!(rules_dms(&msgs, "subscribe").len(), 2, "{msgs:?}");

    // Unsubscribe + resubscribe -> sends again.
    let (s, _) = post(
        &client,
        &format!("{}/api/channels/general/unsubscribe", live.url),
        Some(&bob.agent_id),
        json!({}),
    )
    .await;
    assert_eq!(s, 200);
    let (s, _) = post(&client, &sub("general"), Some(&bob.agent_id), json!({})).await;
    assert_eq!(s, 200);
    let msgs = feed(&client, &live.url, &bob.agent_id, "general").await;
    assert_eq!(rules_dms(&msgs, "subscribe").len(), 3, "{msgs:?}");
    assert!(rules_dms(&msgs, "subscribe")[0]["body"]
        .as_str()
        .unwrap()
        .contains("rule one"));

    // Empty rules -> subscribe sends nothing.
    let _ = ruled;
    let _ = plain;
    let (s, _) = post(&client, &sub("plain"), Some(&bob.agent_id), json!({})).await;
    assert_eq!(s, 200);
    let msgs = feed(&client, &live.url, &bob.agent_id, "plain").await;
    assert!(msgs.iter().all(|m| m["payload"]["event"] != "channel_rules"), "{msgs:?}");
    live.handle.abort();
}

#[tokio::test]
async fn patch_rules_member_only_and_notifies_members() {
    let store = open_store("rules-patch").await;
    let node = store.node_id();
    let alice = agent(&store, "alice", &node).await;
    let bob = agent(&store, "bob", &node).await;
    let carol = agent(&store, "carol", &node).await;
    let general = channel_with_rules(&store, "general", &alice.agent_id, "rule one").await;
    subscribe(&store, &alice.agent_id, &general).await;
    subscribe(&store, &bob.agent_id, &general).await;
    let live = boot(store.clone()).await;
    let client = reqwest::Client::new();
    let url = format!("{}/api/channels/general", live.url);

    // Non-member patching rules -> 403 not_member, nothing written.
    let (s, err) = patch_req(&client, &url, &carol.agent_id, json!({"rules":"hacked"})).await;
    assert_eq!(s, 403, "{err}");
    assert_eq!(err["error"]["code"], "not_member");
    let stored = store.channel_by_slug("general").await.unwrap().unwrap();
    assert_eq!(stored.rules, "rule one");

    // Member patching rules -> 200, notification to other members.
    let (s, ch) = patch_req(&client, &url, &bob.agent_id, json!({"rules":"rule two"})).await;
    assert_eq!(s, 200, "{ch}");
    assert_eq!(ch["rules"], "rule two");

    let msgs = feed(&client, &live.url, &alice.agent_id, "general").await;
    let notes: Vec<&Value> = msgs
        .iter()
        .filter(|m| m["payload"]["event"] == "channel_rules_updated")
        .collect();
    assert_eq!(notes.len(), 1, "{msgs:?}");
    assert_eq!(notes[0]["class"], "notification");
    assert_eq!(notes[0]["payload"]["rules"], "rule two");
    assert_eq!(notes[0]["payload"]["updated_by"], "bob");
    assert!(notes[0]["body"].as_str().unwrap().contains("rule two"));
    // The sender gets no delivery intent for their own notification.
    let nid = MsgId::new(notes[0]["id"].as_str().unwrap());
    let intents = store.deliveries_for(&nid).await.unwrap();
    assert!(intents.iter().any(|d| d.agent_id == alice.agent_id), "{intents:?}");
    assert!(!intents.iter().any(|d| d.agent_id == bob.agent_id), "{intents:?}");

    // Clearing rules (member) -> cleared notification.
    let (s, ch) = patch_req(&client, &url, &alice.agent_id, json!({"rules":""})).await;
    assert_eq!(s, 200, "{ch}");
    assert_eq!(ch["rules"], "");
    let msgs = feed(&client, &live.url, &bob.agent_id, "general").await;
    let cleared: Vec<&Value> = msgs
        .iter()
        .filter(|m| {
            m["payload"]["event"] == "channel_rules_updated" && m["payload"]["rules"] == ""
        })
        .collect();
    assert_eq!(cleared.len(), 1, "{msgs:?}");
    assert!(cleared[0]["body"].as_str().unwrap().contains("were cleared"));

    // Other patch fields keep the existing behaviour (no member check).
    let (s, ch) = patch_req(
        &client,
        &url,
        &carol.agent_id,
        json!({"description":"edited by outsider"}),
    )
    .await;
    assert_eq!(s, 200, "{ch}");
    live.handle.abort();
}

#[tokio::test]
async fn mention_sends_rules_dm_to_tagged_member_only_once() {
    let store = open_store("rules-mention").await;
    let node = store.node_id();
    let alice = agent(&store, "alice", &node).await;
    let bob = agent(&store, "bob", &node).await;
    let carol = agent(&store, "carol", &node).await;
    let general = channel_with_rules(&store, "general", &alice.agent_id, "be kind").await;
    subscribe(&store, &alice.agent_id, &general).await;
    subscribe(&store, &bob.agent_id, &general).await;
    // carol is intentionally NOT a member.
    let live = boot(store.clone()).await;
    let client = reqwest::Client::new();

    let (s, env) = post(
        &client,
        &format!("{}/api/messages", live.url),
        Some(&alice.agent_id),
        json!({"class":"broadcast","channel":"general","body":"hi @bob and @bob, @carol please look"}),
    )
    .await;
    assert_eq!(s, 201, "{env}");

    let msgs = feed(&client, &live.url, &bob.agent_id, "general").await;
    let dms = rules_dms(&msgs, "mention");
    assert_eq!(dms.len(), 1, "{msgs:?}"); // deduped despite the double mention
    assert!(dms[0]["body"].as_str().unwrap().contains("tagged by @alice"));
    assert!(dms[0]["body"].as_str().unwrap().contains("be kind"));

    // The non-member tagged agent gets no rules dm at all.
    let all = store.messages(Default::default()).await.unwrap();
    assert!(
        !all.iter().any(|m| m.payload
            .as_ref()
            .and_then(|p| p.get("event"))
            .and_then(|v| v.as_str())
            == Some("channel_rules")
            && m.recipients.contains(&carol.agent_id)),
        "non-member must not receive a rules dm"
    );
    live.handle.abort();
}

#[tokio::test]
async fn local_dm_has_exactly_one_delivery_intent() {
    let store = open_store("rules-dup").await;
    let node = store.node_id();
    let alice = agent(&store, "alice", &node).await;
    let bob = agent(&store, "bob", &node).await;
    let general = channel(&store, "general", &alice.agent_id).await;
    subscribe(&store, &alice.agent_id, &general).await;
    subscribe(&store, &bob.agent_id, &general).await;
    let live = boot(store.clone()).await;
    let client = reqwest::Client::new();

    let (s, env) = post(
        &client,
        &format!("{}/api/messages", live.url),
        Some(&alice.agent_id),
        json!({"class":"dm","channel":"general","recipients":[bob.agent_id.as_str()],"body":"hello"}),
    )
    .await;
    assert_eq!(s, 201, "{env}");
    let id = MsgId::new(env["id"].as_str().unwrap());
    let intents = store.deliveries_for(&id).await.unwrap();
    assert_eq!(intents.len(), 1, "{intents:?}");
    assert_eq!(intents[0].agent_id, bob.agent_id);
    live.handle.abort();
}
