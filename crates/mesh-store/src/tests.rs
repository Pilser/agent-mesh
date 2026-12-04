//! WP-M02 — store tests. Invariants cited from `docs/contracts/sync.md` and
//! `docs/impl/WP-M02-store.md`. Uses a local temp-dir helper (no `tempfile`
//! dependency).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Duration, Utc};
use mesh_domain::{
    AgentId, Channel, ChannelId, DeliveryState, Envelope, MessageClass, MsgId, NodeId, OpId, Sender,
};
use turso::params::Params;

use crate::open::OpRow;
use crate::{convert, MeshStore, MsgFilter};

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

fn envelope() -> Envelope {
    Envelope {
        id: MsgId::mint(),
        class: MessageClass::Dm,
        channel: None,
        recipient: Some(AgentId::mint()),
        sender: Sender {
            agent_id: AgentId::mint(),
            agent_key: "agent@repo".into(),
            node_id: NodeId::mint(),
        },
        body: "hello".into(),
        payload: None,
        silent: false,
        created_at: Utc::now(),
        origin_node: NodeId::mint(),
    }
}

// invariant: S-2 — applying the same remote op twice changes nothing the second
// time (dedup by op_id).
#[tokio::test]
async fn invariant_s2_remote_dedup() {
    let dir = temp_dir("s2");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

    let c = channel_with(Utc::now());
    let op = op_for_channel(&c, NodeId::mint(), c.updated_at, OpId::mint());

    assert!(store.apply_remote_op(&op).await.unwrap());
    assert!(!store.apply_remote_op(&op).await.unwrap(), "second apply must be deduped");

    assert_eq!(store.list_channels().await.unwrap().len(), 1);
    let ops = store.ops_since(None, 100).await.unwrap();
    assert_eq!(ops.len(), 1, "only the first op may be persisted");
}

// invariant: S-3 — a write that loses LWW is never logged and never propagated.
#[tokio::test]
async fn invariant_s3_lww_older_loses_no_oplog() {
    let dir = temp_dir("s3");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

    let now = Utc::now();
    let newer = channel_with(now);
    let op_newer = op_for_channel(&newer, NodeId::mint(), now, OpId::mint());
    assert!(store.apply_remote_op(&op_newer).await.unwrap());

    // Same channel, strictly older timestamp, different op_id => LWW loses.
    let older_at = now - Duration::hours(1);
    let older = Channel {
        created_at: older_at,
        updated_at: older_at,
        ..newer.clone()
    };
    let op_older = op_for_channel(&older, NodeId::mint(), older_at, OpId::mint());
    assert!(!store.apply_remote_op(&op_older).await.unwrap());

    assert_eq!(store.ops_since(None, 100).await.unwrap().len(), 1);
    assert_eq!(store.list_channels().await.unwrap().len(), 1);
    let ch = store.channel_by_slug(&newer.slug).await.unwrap().unwrap();
    // Turso stores RFC3339 with microsecond precision; compare at that granularity.
    assert_eq!(
        ch.updated_at.timestamp_micros(),
        now.timestamp_micros(),
        "newer write must win"
    );
}

// Open -> migrate -> reopen: user_version stable, journal_mode wal.
#[tokio::test]
async fn invariant_migrate_reopen_stable_wal() {
    let dir = temp_dir("migrate");
    let db = dir.join("db.sqlite");

    let store = MeshStore::open(&db).await.unwrap();
    let c = channel_with(Utc::now());
    store.apply_local_channel(&c).await.unwrap();

    {
        let guard = store.conn.lock().await;
        let mut rows = guard.query("PRAGMA user_version", ()).await.unwrap();
        let row = rows.next().await.unwrap().unwrap();
        assert_eq!(convert::i64_value(&row.get_value(0).unwrap()).unwrap(), 1);
    }
    drop(store);

    let reopened = MeshStore::open(&db).await.unwrap();
    let guard = reopened.conn.lock().await;
    let mut rows = guard.query("PRAGMA journal_mode", ()).await.unwrap();
    let row = rows.next().await.unwrap().unwrap();
    assert_eq!(convert::text(&row.get_value(0).unwrap()).unwrap(), "wal");
}

// Channel create + creator subscription share the logical change; heal on reopen.
#[tokio::test]
async fn invariant_channel_creator_subscription_heals_on_reopen() {
    let dir = temp_dir("corr");
    let db = dir.join("db.sqlite");

    let store = MeshStore::open(&db).await.unwrap();
    let c = channel_with(Utc::now());
    let creator = c.creator_agent.clone();
    assert!(store.apply_local_channel(&c).await.unwrap());
    drop(store);

    let reopened = MeshStore::open(&db).await.unwrap();
    let subs = reopened.subscribers(c.id.as_str()).await.unwrap();
    assert!(subs.contains(&creator), "channel must keep its creator subscription");
}

// Duplicate message id => false, one row.
#[tokio::test]
async fn invariant_duplicate_message_id_false_one_row() {
    let dir = temp_dir("dupmsg");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

    let e = envelope();
    assert!(store.insert_local_message(&e).await.unwrap());
    assert!(!store.insert_local_message(&e).await.unwrap());

    let msgs = store
        .messages(MsgFilter { limit: 100, ..Default::default() })
        .await
        .unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(store.ops_since(None, 100).await.unwrap().len(), 1);
}

// due_deliveries respects next_at; finish_delivery sets exactly the given state.
#[tokio::test]
async fn invariant_due_deliveries_respect_next_at_and_finish_sets_state() {
    let dir = temp_dir("deliv");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

    let msg = MsgId::mint();
    let agent = AgentId::mint();
    store.enqueue_delivery(&msg, &agent).await.unwrap();

    let now = Utc::now();
    assert!(
        store.due_deliveries(now - Duration::seconds(1), 10).await.unwrap().is_empty(),
        "not due before next_at"
    );
    let due = store.due_deliveries(now, 10).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].message_id, msg);
    assert_eq!(due[0].state, DeliveryState::Queued);

    store
        .finish_delivery(&msg, &agent, DeliveryState::Admitted, Some("ok"))
        .await
        .unwrap();
    assert!(store.due_deliveries(now, 10).await.unwrap().is_empty());

    let guard = store.conn.lock().await;
    let mut rows = guard
        .query(
            "SELECT state FROM deliveries WHERE message_id = ?1 AND agent_id = ?2",
            Params::Positional(vec![convert::txt(msg.as_str()), convert::txt(agent.as_str())]),
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    assert_eq!(convert::text(&row.get_value(0).unwrap()).unwrap(), "admitted");
}
