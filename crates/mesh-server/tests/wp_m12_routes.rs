//! WP-M12 route tests (part 1): send validation/membership, channel cards,
//! agent discovery.

mod wp_m12_common;

use mesh_domain::AgentId;
use serde_json::json;
use wp_m12_common::*;

#[tokio::test]
async fn send_membership_and_class_validation() {
    let store = open_store("send").await;
    let node = store.node_id();
    let alice = agent(&store, "alice", &node).await;
    let bob = agent(&store, "bob", &node).await;
    let general = channel(&store, "general", &alice.agent_id).await;
    let live = boot(store.clone()).await;
    let client = reqwest::Client::new();
    let url = format!("{}/api/messages", live.url);

    // Broadcast into the channel: sender member succeeds, recipients empty.
    let (s, env) = post(
        &client,
        &url,
        Some(&alice.agent_id),
        json!({"class":"broadcast","channel":"general","body":"hi"}),
    )
    .await;
    assert_eq!(s, 201, "{env}");
    assert_eq!(env["channel"], "general");
    assert_eq!(env["recipients"], json!([]));

    // Non-member sender is refused 403 not_member and writes nothing.
    let before = store.messages(Default::default()).await.unwrap().len();
    let (s, err) = post(
        &client,
        &url,
        Some(&bob.agent_id),
        json!({"class":"broadcast","channel":"general","body":"nope"}),
    )
    .await;
    assert_eq!(s, 403);
    assert_eq!(err["error"]["code"], "not_member");
    assert_eq!(store.messages(Default::default()).await.unwrap().len(), before);

    // DM recipient must be an active member of the channel.
    let (s, err) = post(
        &client,
        &url,
        Some(&alice.agent_id),
        json!({"class":"dm","channel":"general","recipients":[bob.agent_id.as_str()],"body":"nope"}),
    )
    .await;
    assert_eq!(s, 403, "{err}");
    assert_eq!(err["error"]["code"], "not_member");
    assert_eq!(store.messages(Default::default()).await.unwrap().len(), before);

    // After subscribing, the DM is accepted.
    subscribe(&store, &bob.agent_id, &general).await;
    let (s, env) = post(
        &client,
        &url,
        Some(&alice.agent_id),
        json!({"class":"dm","channel":"general","recipients":[bob.agent_id.as_str()],"body":"ok"}),
    )
    .await;
    assert_eq!(s, 201, "{env}");
    assert_eq!(env["class"], "dm");
    assert_eq!(env["recipients"], json!([bob.agent_id.as_str()]));

    // Missing channel and removed legacy class are 422.
    let (s, _) = post(
        &client,
        &url,
        Some(&alice.agent_id),
        json!({"class":"broadcast","body":"x"}),
    )
    .await;
    assert_eq!(s, 422);
    let (s, _) = post(
        &client,
        &url,
        Some(&alice.agent_id),
        json!({"class":"channel","channel":"general","body":"x"}),
    )
    .await;
    assert_eq!(s, 422);

    // DM to a non-existent agent is 403 not_member.
    let missing = AgentId::mint();
    let (s, err) = post(
        &client,
        &url,
        Some(&alice.agent_id),
        json!({"class":"dm","channel":"general","recipients":[missing.as_str()],"body":"x"}),
    )
    .await;
    assert_eq!(s, 403, "{err}");
    assert_eq!(err["error"]["code"], "not_member");
    live.handle.abort();
}

#[tokio::test]
async fn channels_visibility_and_minimal_cards() {
    let store = open_store("channels").await;
    let node = store.node_id();
    let alice = agent(&store, "alice", &node).await;
    let bob = agent(&store, "bob", &node).await;
    let carol = agent(&store, "carol", &node).await;
    let general = channel(&store, "general", &alice.agent_id).await;
    let secret = channel(&store, "secret", &bob.agent_id).await;
    subscribe(&store, &bob.agent_id, &general).await;
    let live = boot(store.clone()).await;
    let client = reqwest::Client::new();

    let (s, list) = get(
        &client,
        &format!("{}/api/channels", live.url),
        Some(&bob.agent_id),
    )
    .await;
    assert_eq!(s, 200);
    let arr = list.as_array().unwrap();
    assert_eq!(arr.len(), 2);
    assert!(arr.iter().all(|c| c.get("slug").is_some()
        && c.get("name").is_some()
        && c.get("description").is_some()
        && c.get("creator_agent").is_none()));
    let slugs: Vec<&str> = arr.iter().map(|c| c["slug"].as_str().unwrap()).collect();
    assert!(slugs.contains(&"general") && slugs.contains(&"secret"));

    let (s, _) = get(
        &client,
        &format!("{}/api/channels/general", live.url),
        Some(&carol.agent_id),
    )
    .await;
    assert_eq!(s, 403);

    let (s, body) = get(
        &client,
        &format!("{}/api/channels/secret", live.url),
        Some(&bob.agent_id),
    )
    .await;
    assert_eq!(s, 200);
    assert!(body["channel"].is_object());
    assert_eq!(body["subscriber_count"].as_u64(), Some(1));

    // Operator sees full channel objects for every channel.
    let (s, all) = get(&client, &format!("{}/api/channels", live.url), None).await;
    assert_eq!(s, 200);
    let all = all.as_array().unwrap();
    assert_eq!(all.len(), 2);
    assert!(all[0].get("creator_agent").is_some());
    let _ = secret;
    live.handle.abort();
}

#[tokio::test]
async fn agents_visibility_scopes_to_shared_channels() {
    let store = open_store("agents").await;
    let node = store.node_id();
    let alice = agent(&store, "alice", &node).await;
    let bob = agent(&store, "bob", &node).await;
    let carol = agent(&store, "carol", &node).await;
    let general = channel(&store, "general", &alice.agent_id).await;
    let own = channel(&store, "carol-own", &carol.agent_id).await;
    subscribe(&store, &bob.agent_id, &general).await;
    let live = boot(store.clone()).await;
    let client = reqwest::Client::new();

    let (s, list) = get(
        &client,
        &format!("{}/api/agents", live.url),
        Some(&alice.agent_id),
    )
    .await;
    assert_eq!(s, 200);
    let ids: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["agent_id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&alice.agent_id.as_str()));
    assert!(ids.contains(&bob.agent_id.as_str()));
    assert!(!ids.contains(&carol.agent_id.as_str()));

    let (s, _) = get(
        &client,
        &format!("{}/api/agents/{}", live.url, carol.agent_id.as_str()),
        Some(&alice.agent_id),
    )
    .await;
    assert_eq!(s, 404);

    let (s, _) = get(
        &client,
        &format!("{}/api/agents?channel=carol-own", live.url),
        Some(&alice.agent_id),
    )
    .await;
    assert_eq!(s, 403);
    let (s, members) = get(
        &client,
        &format!("{}/api/agents?channel=carol-own", live.url),
        Some(&carol.agent_id),
    )
    .await;
    assert_eq!(s, 200);
    let members = members.as_array().unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0]["agent_id"], carol.agent_id.as_str());

    // Operator still sees every agent.
    let (s, all) = get(&client, &format!("{}/api/agents", live.url), None).await;
    assert_eq!(s, 200);
    assert_eq!(all.as_array().unwrap().len(), 3);
    let _ = own;
    live.handle.abort();
}
