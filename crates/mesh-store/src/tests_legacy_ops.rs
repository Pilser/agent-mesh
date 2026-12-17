//! Legacy pre-v4 op compatibility at apply time. Kept out of `tests.rs`,
//! which is near the 500-line cap.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Utc};
use mesh_domain::{
    AgentId, Channel, ChannelId, Envelope, MessageClass, MsgId, NodeId, OpId, Sender,
};

use crate::open::OpRow;
use crate::{MeshStore, MsgFilter};

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut d = std::env::temp_dir();
    d.push(format!("mesh-store-test-{tag}-{}-{}", std::process::id(), n));
    d
}

fn valid_envelope(channel: &str) -> Envelope {
    Envelope {
        id: MsgId::mint(),
        class: MessageClass::Broadcast,
        channel: channel.to_owned(),
        recipients: Vec::new(),
        sender: Sender {
            agent_id: AgentId::mint(),
            agent_key: "remote@repo".into(),
            node_id: NodeId::mint(),
            username: "remote".into(),
            name: "Remote".into(),
            repo: "repo".into(),
            node_name: "remote-node".into(),
        },
        body: "hello".into(),
        payload: None,
        silent: false,
        created_at: Utc::now(),
        origin_node: NodeId::mint(),
    }
}

fn op_for_envelope(e: &Envelope, op_id: OpId) -> OpRow {
    OpRow {
        op_id,
        node_id: e.sender.node_id.clone(),
        entity: "message".into(),
        entity_id: e.id.as_str().to_owned(),
        op: "upsert".into(),
        payload: serde_json::to_value(e).unwrap(),
        updated_at: e.created_at,
    }
}

fn legacy_channel_op(msg_id: &MsgId, created_at: DateTime<Utc>) -> OpRow {
    OpRow {
        op_id: OpId::mint(),
        node_id: NodeId::mint(),
        entity: "message".into(),
        entity_id: msg_id.as_str().to_owned(),
        op: "upsert".into(),
        payload: serde_json::json!({
            "id": msg_id.as_str(),
            "class": "channel",
            "channel": "general",
            "recipient": null,
            "sender": {
                "agent_id": AgentId::mint().as_str(),
                "node_id": NodeId::mint().as_str()
            },
            "body": "legacy channel post",
            "payload": null,
            "silent": false,
            "created_at": created_at,
            "origin_node": NodeId::mint().as_str()
        }),
        updated_at: created_at,
    }
}

// invariant: V-6 / S-2 — a legacy pre-v4 message op (removed `channel` class,
// old `recipient` shape) replayed from an old peer is skipped with Ok(false),
// inserts/logs nothing, and does not poison the drain for later valid ops.
#[tokio::test]
async fn invariant_v6_legacy_channel_message_op_skipped_then_valid_applies() {
    let dir = temp_dir("legacy-op");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let local = store
        .register_identity("Local Bot", "ses_local1", "/agent", "repo", None, "demo")
        .await
        .unwrap();

    let now = Utc::now();
    let ch = Channel {
        id: ChannelId::mint(),
        slug: "general".into(),
        name: "General".into(),
        description: "demo".into(),
        rules: String::new(),
        creator_agent: local.agent_id.clone(),
        created_at: now,
        archived: false,
        deleted: false,
        updated_at: now,
    };
    store.apply_local_channel(&ch).await.unwrap();
    store
        .apply_local_subscription(&local.agent_id, &ch.id)
        .await
        .unwrap();

    let legacy_msg_id = MsgId::mint();
    let legacy = legacy_channel_op(&legacy_msg_id, now);
    let ops_before = store.ops_since(None, 1000).await.unwrap().len();

    assert!(!store.apply_remote_op(&legacy).await.unwrap(), "legacy op must be skipped");
    assert!(
        store.messages(MsgFilter::default()).await.unwrap().is_empty(),
        "no local message may be inserted for a legacy op"
    );
    assert!(
        store.deliveries_for(&legacy_msg_id).await.unwrap().is_empty(),
        "no delivery intent may be derived for a legacy op"
    );
    assert_eq!(
        store.ops_since(None, 1000).await.unwrap().len(),
        ops_before,
        "a skipped legacy op must not be logged"
    );

    // The subsequent valid new message op applies and derives normally.
    let valid_env = valid_envelope(&ch.slug);
    let valid_op = op_for_envelope(&valid_env, OpId::mint());
    assert!(store.apply_remote_op(&valid_op).await.unwrap(), "valid op must apply");
    let msgs = store.messages(MsgFilter::default()).await.unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].id, valid_env.id);
    let delivered: Vec<_> = store
        .deliveries_for(&valid_env.id)
        .await
        .unwrap()
        .into_iter()
        .map(|d| d.agent_id)
        .collect();
    assert_eq!(delivered, vec![local.agent_id.clone()]);

    // Replay of the valid op is still deduped (S-2).
    assert!(!store.apply_remote_op(&valid_op).await.unwrap());
    assert_eq!(store.messages(MsgFilter::default()).await.unwrap().len(), 1);
}

// invariant: V-6 / S-2 — a malformed message payload is skipped at apply
// (Ok(false)) without inserting a message, deriving deliveries, or logging.
#[tokio::test]
async fn invariant_v6_malformed_message_payload_skipped() {
    let dir = temp_dir("legacy-op-malformed");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

    let now = Utc::now();
    let op = OpRow {
        op_id: OpId::mint(),
        node_id: NodeId::mint(),
        entity: "message".into(),
        entity_id: "msg_malformed".into(),
        op: "upsert".into(),
        payload: serde_json::json!({"class": "channel", "channel": "general"}),
        updated_at: now,
    };

    assert!(!store.apply_remote_op(&op).await.unwrap());
    assert!(store.messages(MsgFilter::default()).await.unwrap().is_empty());
    assert!(store.ops_since(None, 100).await.unwrap().is_empty());
}
