//! Channel `rules` (v5) — round-trip, old-payload decode, and LWW update
//! replication tests. Helpers mirror `tests.rs` (each test module is
//! self-contained).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Duration, Utc};
use mesh_domain::{AgentId, Channel, ChannelId, NodeId, OpId};

use crate::open::OpRow;
use crate::MeshStore;

/// A unique scratch directory per invocation.
fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut d = std::env::temp_dir();
    d.push(format!("mesh-store-test-{tag}-{}-{}", std::process::id(), n));
    d
}

fn channel_with(updated_at: DateTime<Utc>) -> Channel {
    static C: AtomicU64 = AtomicU64::new(0);
    let n = C.fetch_add(1, Ordering::Relaxed);
    Channel {
        id: ChannelId::mint(),
        slug: format!("chan-{n}"),
        name: "Demo".into(),
        description: "description".into(),
        rules: String::new(),
        creator_agent: AgentId::mint(),
        created_at: updated_at,
        archived: false,
        deleted: false,
        updated_at,
    }
}

fn op_for_channel(c: &Channel, node: NodeId, updated_at: DateTime<Utc>, op_id: OpId) -> OpRow {
    OpRow {
        op_id,
        node_id: node,
        entity: "channel".into(),
        entity_id: c.id.as_str().to_owned(),
        op: "upsert".into(),
        payload: serde_json::to_value(c).unwrap(),
        updated_at,
    }
}

// Channel `rules` round-trips through apply_local_channel / channel_by_slug
// and is carried in the local channel op payload.
#[tokio::test]
async fn invariant_channel_rules_round_trip_local() {
    let dir = temp_dir("chan-rules-local");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

    let mut c = channel_with(Utc::now());
    c.rules = "Be kind.\nNo spam.".into();
    assert!(store.apply_local_channel(&c).await.unwrap());

    let got = store.channel_by_slug(&c.slug).await.unwrap().unwrap();
    assert_eq!(got.id, c.id);
    assert_eq!(got.rules, "Be kind.\nNo spam.");

    let ops = store.ops_since(None, 100).await.unwrap();
    let chan_op = ops.iter().find(|o| o.entity == "channel").unwrap();
    assert_eq!(
        chan_op.payload.get("rules").and_then(|v| v.as_str()),
        Some("Be kind.\nNo spam."),
        "local channel op payload must carry rules"
    );
}

// Old channel payloads (pre-v5, no `rules` key) decode via the serde default
// and apply through apply_remote_op with rules = "".
#[tokio::test]
async fn invariant_channel_rules_old_payload_without_rules_decodes() {
    let dir = temp_dir("chan-rules-old");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

    let c = channel_with(Utc::now());
    let mut payload = serde_json::to_value(&c).unwrap();
    let _ = payload.as_object_mut().unwrap().remove("rules");
    let decoded: Channel = serde_json::from_value(payload.clone()).unwrap();
    assert_eq!(decoded.rules, "", "missing rules key must default to ''");

    let op = OpRow {
        op_id: OpId::mint(),
        node_id: NodeId::mint(),
        entity: "channel".into(),
        entity_id: c.id.as_str().to_owned(),
        op: "upsert".into(),
        payload,
        updated_at: c.updated_at,
    };
    assert!(store.apply_remote_op(&op).await.unwrap());
    let got = store.channel_by_slug(&c.slug).await.unwrap().unwrap();
    assert_eq!(got.rules, "");
}

// Updating `rules` is an ordinary LWW channel write: a newer remote op wins,
// an older one loses, and a newer local apply wins again (replication via
// the flat Channel payload, no oplog change).
#[tokio::test]
async fn invariant_channel_rules_update_newer_wins() {
    let dir = temp_dir("chan-rules-lww");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

    let now = Utc::now();
    let mut c = channel_with(now);
    c.rules = "v1 rules".into();
    assert!(store.apply_local_channel(&c).await.unwrap());

    // Newer remote rules win.
    let mut newer = c.clone();
    newer.rules = "v2 rules".into();
    newer.updated_at = now + Duration::seconds(1);
    let op_newer = op_for_channel(&newer, NodeId::mint(), newer.updated_at, OpId::mint());
    assert!(store.apply_remote_op(&op_newer).await.unwrap());
    assert_eq!(
        store.channel_by_slug(&c.slug).await.unwrap().unwrap().rules,
        "v2 rules"
    );

    // Older remote rules lose and are not logged.
    let mut older = c.clone();
    older.rules = "stale rules".into();
    older.updated_at = now;
    let op_older = op_for_channel(&older, NodeId::mint(), older.updated_at, OpId::mint());
    assert!(!store.apply_remote_op(&op_older).await.unwrap());
    assert_eq!(
        store.channel_by_slug(&c.slug).await.unwrap().unwrap().rules,
        "v2 rules"
    );

    // Newer local apply wins again and its op payload carries the new rules.
    let mut local_newer = newer.clone();
    local_newer.rules = "v3 local rules".into();
    local_newer.updated_at = now + Duration::seconds(2);
    assert!(store.apply_local_channel(&local_newer).await.unwrap());
    assert_eq!(
        store.channel_by_slug(&c.slug).await.unwrap().unwrap().rules,
        "v3 local rules"
    );
}
