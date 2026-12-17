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
use crate::{convert, MeshStore, MsgFilter, ResolvedAgentKind, StoreError};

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

fn op_for_username(
    agent: &AgentId,
    username: &str,
    current: bool,
    updated_at: DateTime<Utc>,
    op_id: OpId,
) -> OpRow {
    OpRow {
        op_id,
        node_id: NodeId::mint(),
        entity: "username".into(),
        entity_id: username.to_string(),
        op: "upsert".into(),
        payload: serde_json::json!({
            "agent_id": agent.as_str(),
            "username": username,
            "current": current,
            "updated_at": updated_at,
        }),
        updated_at,
    }
}

fn op_for_session(
    agent: &AgentId,
    session_id: &str,
    primary: bool,
    updated_at: DateTime<Utc>,
    op_id: OpId,
) -> OpRow {
    OpRow {
        op_id,
        node_id: NodeId::mint(),
        entity: "session".into(),
        entity_id: session_id.to_string(),
        op: "upsert".into(),
        payload: serde_json::json!({
            "agent_id": agent.as_str(),
            "session_id": session_id,
            "primary": primary,
            "updated_at": updated_at,
        }),
        updated_at,
    }
}

fn envelope() -> Envelope {
    Envelope {
        id: MsgId::mint(),
        class: MessageClass::Dm,
        channel: "general".into(),
        recipients: vec![AgentId::mint()],
        sender: Sender {
            agent_id: AgentId::mint(),
            agent_key: "agent@repo".into(),
            node_id: NodeId::mint(),
            username: "agent".into(),
            name: "Agent".into(),
            repo: "repo".into(),
            node_name: "node".into(),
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
        assert_eq!(convert::i64_value(&row.get_value(0).unwrap()).unwrap(), 5);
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

async fn register(store: &MeshStore, name: &str, session: &str) -> mesh_domain::AgentProfile {
    store
        .register_identity(name, session, "/agent", "repo", None, "demo agent")
        .await
        .unwrap()
}

// register_identity is idempotent by session id: re-registering the same
// session returns the same agent and does not mint a duplicate.
#[tokio::test]
async fn invariant_identity_register_idempotent_by_session() {
    let dir = temp_dir("identity-reg");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

    let a = register(&store, "Planner Bot", "ses_abc12345").await;
    let a2 = register(&store, "Planner Bot", "ses_abc12345").await;

    assert_eq!(a.agent_id, a2.agent_id, "same session must resolve to same agent");
    assert_eq!(a.username, a2.username, "handle must be stable");
    assert!(a.username.starts_with("planner-bot-"), "derived handle: {}", a.username);
    assert_eq!(store.agent_by_session("ses_abc12345").await.unwrap().unwrap().agent_id, a.agent_id);
}

// invariant: P-5 — rename then resolve the old username still returns the same
// agent (old handle is retained as a retired alias).
#[tokio::test]
async fn invariant_p5_rename_keeps_old_username_resolving() {
    let dir = temp_dir("identity-p5");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

    let a = register(&store, "Planner Bot", "ses_abc12345").await;
    store.rename_agent(&a.agent_id, "planner-renamed").await.unwrap();

    let old = store.resolve_handle(&a.username).await.unwrap().unwrap();
    assert_eq!(old.agent_id, a.agent_id, "old username must still resolve");
    assert_eq!(old.kind, ResolvedAgentKind::Username);

    let new = store.resolve_handle("planner-renamed").await.unwrap().unwrap();
    assert_eq!(new.agent_id, a.agent_id);
    assert_eq!(new.kind, ResolvedAgentKind::Username);

    let by_username = store.agent_by_username(&a.username).await.unwrap().unwrap();
    assert_eq!(by_username.agent_id, a.agent_id);
    let current = store.agent_by_username("planner-renamed").await.unwrap().unwrap();
    assert_eq!(current.agent_id, a.agent_id);
    assert_eq!(current.username, "planner-renamed");
}

// invariant: P-6 — rebind session then resolve the old session still returns the
// same agent (old session is retained as a secondary alias).
#[tokio::test]
async fn invariant_p6_rebind_keeps_old_session_resolving() {
    let dir = temp_dir("identity-p6");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

    let a = register(&store, "Planner Bot", "ses_abc12345").await;
    store.rebind_session(&a.agent_id, "ses_new45678").await.unwrap();

    let old = store.resolve_handle("ses_abc12345").await.unwrap().unwrap();
    assert_eq!(old.agent_id, a.agent_id, "old session must still resolve");
    assert_eq!(old.kind, ResolvedAgentKind::Session);

    let new = store.resolve_handle("ses_new45678").await.unwrap().unwrap();
    assert_eq!(new.agent_id, a.agent_id);
    assert_eq!(new.kind, ResolvedAgentKind::Session);

    let primary = store.agent_by_session("ses_new45678").await.unwrap().unwrap();
    assert_eq!(primary.agent_id, a.agent_id);
    assert_eq!(primary.session_id, "ses_new45678");
}

// invariant: P-7 — renaming to another agent's current username is refused.
#[tokio::test]
async fn invariant_p7_rename_to_taken_current_username_conflicts() {
    let dir = temp_dir("identity-p7");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

    let a = register(&store, "Alpha", "ses_abc12345").await;
    let b = register(&store, "Beta", "ses_xyz78901").await;

    let err = store.rename_agent(&a.agent_id, &b.username).await.unwrap_err();
    assert!(matches!(err, StoreError::Conflict(c) if c == "username_taken"));

    // The rename must not have happened.
    assert_eq!(
        store.agent_by_username(&b.username).await.unwrap().unwrap().agent_id,
        b.agent_id
    );
}

// invariant: S-3 — a replicated alias op with an older updated_at loses LWW:
// the row is unchanged and the op is not re-logged.
#[tokio::test]
async fn invariant_s3_older_alias_op_loses() {
    let dir = temp_dir("s3-alias");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let agent = AgentId::mint();
    let now = Utc::now();

    let op_new = op_for_username(&agent, "planner-lead", true, now, OpId::mint());
    assert!(store.apply_remote_op(&op_new).await.unwrap());

    let older_at = now - Duration::hours(1);
    let op_old = op_for_username(&agent, "planner-lead", false, older_at, OpId::mint());
    assert!(
        !store.apply_remote_op(&op_old).await.unwrap(),
        "older alias op must lose LWW"
    );

    // Not re-logged, and the row is still the newer (current=1) value.
    assert_eq!(store.ops_since(None, 100).await.unwrap().len(), 1);
    let guard = store.conn.lock().await;
    let mut rows = guard
        .query(
            "SELECT current FROM usernames WHERE username = ?1",
            Params::Positional(vec![convert::txt("planner-lead")]),
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    assert_eq!(convert::i64_value(&row.get_value(0).unwrap()).unwrap(), 1);
    drop(guard);
}

// invariant: P-5 — replicate a username retirement + new handle; both resolve
// to the same agent_id.
#[tokio::test]
async fn invariant_p5_remote_username_ops_resolve_old_and_new() {
    let dir = temp_dir("p5-remote");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let agent = AgentId::mint();
    let now = Utc::now();

    let op_old = op_for_username(&agent, "planner-bot-1111", true, now, OpId::mint());
    assert!(store.apply_remote_op(&op_old).await.unwrap());
    let later = now + Duration::seconds(1);
    let op_retire = op_for_username(&agent, "planner-bot-1111", false, later, OpId::mint());
    let op_new = op_for_username(&agent, "planner-lead", true, later, OpId::mint());
    assert!(store.apply_remote_op(&op_retire).await.unwrap());
    assert!(store.apply_remote_op(&op_new).await.unwrap());

    let old = store.resolve_handle("planner-bot-1111").await.unwrap().unwrap();
    assert_eq!(old.agent_id, agent, "retired handle must still resolve");
    let new = store.resolve_handle("planner-lead").await.unwrap().unwrap();
    assert_eq!(new.agent_id, agent, "current handle must resolve");
}

// invariant: P-6 — replicate a session demotion + new primary; the old session
// still resolves to the same agent.
#[tokio::test]
async fn invariant_p6_remote_session_ops_resolve_old() {
    let dir = temp_dir("p6-remote");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let agent = AgentId::mint();
    let now = Utc::now();

    let op_p = op_for_session(&agent, "ses_abc12345", true, now, OpId::mint());
    assert!(store.apply_remote_op(&op_p).await.unwrap());
    let later = now + Duration::seconds(1);
    let op_demote = op_for_session(&agent, "ses_abc12345", false, later, OpId::mint());
    let op_new = op_for_session(&agent, "ses_new45678", true, later, OpId::mint());
    assert!(store.apply_remote_op(&op_demote).await.unwrap());
    assert!(store.apply_remote_op(&op_new).await.unwrap());

    let old = store.resolve_handle("ses_abc12345").await.unwrap().unwrap();
    assert_eq!(old.agent_id, agent, "old session must still resolve");
}

// invariant: S-2 — applying the same alias op twice is a no-op the second time
// (dedup by op_id).
#[tokio::test]
async fn invariant_s2_alias_op_dedup() {
    let dir = temp_dir("s2-alias");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let agent = AgentId::mint();
    let op = op_for_username(&agent, "planner-lead", true, Utc::now(), OpId::mint());

    assert!(store.apply_remote_op(&op).await.unwrap());
    assert!(!store.apply_remote_op(&op).await.unwrap(), "second apply must be deduped");
    assert_eq!(store.ops_since(None, 100).await.unwrap().len(), 1);
}

// register_identity (create path) appends agent + username + session ops.
#[tokio::test]
async fn invariant_register_appends_agent_username_session_ops() {
    let dir = temp_dir("reg-ops");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let a = register(&store, "Planner Bot", "ses_abc12345").await;

    let ops = store.ops_since(None, 100).await.unwrap();
    let entities: Vec<&str> = ops.iter().map(|o| o.entity.as_str()).collect();
    assert!(entities.contains(&"agent"), "entities={entities:?}");
    assert!(entities.contains(&"username"), "entities={entities:?}");
    assert!(entities.contains(&"session"), "entities={entities:?}");

    let agent_op = ops.iter().find(|o| o.entity == "agent").unwrap();
    let p: mesh_domain::AgentProfile = serde_json::from_value(agent_op.payload.clone()).unwrap();
    assert_eq!(p.username, a.username);
    assert_eq!(p.session_id, "ses_abc12345");
}
