//! Remote-delivery derivation (delivery contract §5) and alias backfill
//! (P-5) tests. Kept out of `tests.rs`, which is near the 500-line cap.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Duration, Utc};
use mesh_domain::{
    AgentId, AgentProfile, AgentStatus, Channel, ChannelId, Envelope, MessageClass, MsgId, NodeId,
    OpId, Sender,
};
use turso::params::Params;

use crate::open::OpRow;
use crate::{convert, MeshStore};

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut d = std::env::temp_dir();
    d.push(format!("mesh-store-test-{tag}-{}-{}", std::process::id(), n));
    d
}

fn envelope(class: MessageClass, recipients: Vec<AgentId>, channel: &str) -> Envelope {
    Envelope {
        id: MsgId::mint(),
        class,
        channel: channel.to_owned(),
        recipients,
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

fn op_for_envelope(e: &Envelope) -> OpRow {
    OpRow {
        op_id: OpId::mint(),
        node_id: e.sender.node_id.clone(),
        entity: "message".into(),
        entity_id: e.id.as_str().to_owned(),
        op: "upsert".into(),
        payload: serde_json::to_value(e).unwrap(),
        updated_at: e.created_at,
    }
}

async fn agents_for(store: &MeshStore, msg: &MsgId) -> Vec<AgentId> {
    store
        .deliveries_for(msg)
        .await
        .unwrap()
        .into_iter()
        .map(|d| d.agent_id)
        .collect()
}

// invariant: D-1/D-2 — a remote broadcast derives exactly one intent for the
// local subscriber, and replaying the op derives no second intent.
#[tokio::test]
async fn invariant_d1_d2_remote_channel_message_derives_local_intent_once() {
    let dir = temp_dir("derive-channel");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let local = store
        .register_identity("Local Bot", "ses_local1", "/agent", "repo", None, "demo")
        .await
        .unwrap();
    assert_eq!(local.node_id, store.node_id());

    let now = Utc::now();
    let ch = Channel {
        id: ChannelId::mint(),
        slug: "shop-backend".into(),
        name: "Shop".into(),
        description: "demo".into(),
        rules: String::new(),
        creator_agent: AgentId::mint(),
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

    let env = envelope(MessageClass::Broadcast, vec![], &ch.slug);
    let op = op_for_envelope(&env);
    assert!(store.apply_remote_op(&op).await.unwrap());

    let got = agents_for(&store, &env.id).await;
    assert_eq!(got, vec![local.agent_id.clone()], "exactly the local subscriber");

    // Replay: deduped (S-2) and still exactly one intent (D-2).
    assert!(!store.apply_remote_op(&op).await.unwrap());
    assert_eq!(agents_for(&store, &env.id).await.len(), 1);
    let due = store
        .due_deliveries(Utc::now() + Duration::seconds(5), 10)
        .await
        .unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].agent_id, local.agent_id);
}

// invariant: D-1 — a remote DM derives an intent only for a local recipient.
#[tokio::test]
async fn invariant_d1_remote_dm_derives_only_for_local_recipient() {
    let dir = temp_dir("derive-dm");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let local = store
        .register_identity("Local Bot", "ses_local1", "/agent", "repo", None, "demo")
        .await
        .unwrap();
    let local2 = store
        .register_identity("Local Two", "ses_local2", "/agent", "repo", None, "demo")
        .await
        .unwrap();

    let to_local = envelope(
        MessageClass::Dm,
        vec![local.agent_id.clone(), local2.agent_id.clone(), local.agent_id.clone()],
        "general",
    );
    assert!(store.apply_remote_op(&op_for_envelope(&to_local)).await.unwrap());
    let got = agents_for(&store, &to_local.id).await;
    assert_eq!(got.len(), 2, "multi-recipient DM deduped");
    assert!(got.contains(&local.agent_id) && got.contains(&local2.agent_id));

    // A remote-hosted agent (node_id != this store's): no intent here.
    let remote_node = NodeId::mint();
    let remote = AgentProfile {
        agent_id: AgentId::mint(),
        agent_key: "remote@repo".into(),
        username: "remote-bot-9999".into(),
        node_id: remote_node,
        session_id: "ses_remote1".into(),
        directory: "/agent".into(),
        repo: "repo".into(),
        name: "Remote Bot".into(),
        model: None,
        description: "demo".into(),
        capabilities: Vec::new(),
        status: AgentStatus::Active,
        last_seen: Utc::now(),
        updated_at: Utc::now(),
    };
    store.apply_local_agent(&remote).await.unwrap();

    let to_remote = envelope(MessageClass::Dm, vec![remote.agent_id.clone()], "general");
    assert!(store.apply_remote_op(&op_for_envelope(&to_remote)).await.unwrap());
    assert!(
        agents_for(&store, &to_remote.id).await.is_empty(),
        "DM to a remote-hosted agent must not derive a local intent"
    );
}

// invariant: D-1 — a broadcast derives nothing for a local agent who is not
// subscribed (and nothing for an unknown channel slug).
#[tokio::test]
async fn invariant_d1_remote_channel_message_not_subscribed_no_intent() {
    let dir = temp_dir("derive-notsub");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let local = store
        .register_identity("Local Bot", "ses_local1", "/agent", "repo", None, "demo")
        .await
        .unwrap();

    let now = Utc::now();
    let ch = Channel {
        id: ChannelId::mint(),
        slug: "private-chan".into(),
        name: "Private".into(),
        description: "demo".into(),
        rules: String::new(),
        creator_agent: AgentId::mint(),
        created_at: now,
        archived: false,
        deleted: false,
        updated_at: now,
    };
    store.apply_local_channel(&ch).await.unwrap();
    // Deliberately no apply_local_subscription for `local`.

    let env = envelope(MessageClass::Broadcast, vec![], &ch.slug);
    assert!(store.apply_remote_op(&op_for_envelope(&env)).await.unwrap());
    assert!(agents_for(&store, &env.id).await.is_empty(), "not subscribed: {:?}", local.agent_id);

    let unknown = envelope(MessageClass::Broadcast, vec![], "no-such-channel");
    assert!(store.apply_remote_op(&op_for_envelope(&unknown)).await.unwrap());
    assert!(agents_for(&store, &unknown.id).await.is_empty(), "unknown slug derives nothing");
}

// invariant: D-1 — broadcast fans out to active channel subscribers (local
// agents only); the operator (`agent_operator`) is never delivered to.
#[tokio::test]
async fn invariant_d1_remote_broadcast_and_operator_excluded() {
    let dir = temp_dir("derive-broadcast");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let local = store
        .register_identity("Local Bot", "ses_local1", "/agent", "repo", None, "demo")
        .await
        .unwrap();

    let now = Utc::now();
    let ch = Channel {
        id: ChannelId::mint(),
        slug: "news".into(),
        name: "News".into(),
        description: "demo".into(),
        rules: String::new(),
        creator_agent: local.agent_id.clone(),
        created_at: now,
        archived: false,
        deleted: false,
        updated_at: now,
    };
    store.apply_local_channel(&ch).await.unwrap();

    let env = envelope(MessageClass::Broadcast, vec![], &ch.slug);
    assert!(store.apply_remote_op(&op_for_envelope(&env)).await.unwrap());
    assert_eq!(agents_for(&store, &env.id).await, vec![local.agent_id.clone()]);

    // DM addressed at the operator: no intent on any node, even when an
    // operator row happens to be hosted locally.
    let mut op_profile = local.clone();
    op_profile.agent_id = AgentId::new("agent_operator");
    store.apply_local_agent(&op_profile).await.unwrap();
    let op_env = envelope(
        MessageClass::Dm,
        vec![AgentId::new("agent_operator")],
        &ch.slug,
    );
    assert!(store.apply_remote_op(&op_for_envelope(&op_env)).await.unwrap());
    assert!(agents_for(&store, &op_env.id).await.is_empty());
}

/// Insert an agent row directly (no alias rows), as a pre-PR #2 peer would
/// have replicated it: profile present, `usernames`/`session_aliases` absent.
async fn insert_bare_agent(store: &MeshStore, p: &AgentProfile, deleted: bool) {
    let guard = store.conn.lock().await;
    guard
        .execute(
            "INSERT INTO agents (agent_id, agent_key, node_id, session_id, directory, repo, \
             name, model, description, capabilities, status, last_seen, deleted, updated_at, \
             updated_by, username) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            Params::Positional(vec![
                convert::txt(p.agent_id.as_str()),
                convert::txt(&p.agent_key),
                convert::txt(p.node_id.as_str()),
                convert::txt(&p.session_id),
                convert::txt(&p.directory),
                convert::txt(&p.repo),
                convert::txt(&p.name),
                convert::opt_txt(p.model.as_deref()),
                convert::txt(&p.description),
                convert::json(&serde_json::to_value(&p.capabilities).unwrap()),
                convert::status(p.status),
                convert::ts(p.last_seen),
                convert::boolean(deleted),
                convert::ts(p.updated_at),
                convert::txt(p.node_id.as_str()),
                convert::txt(&p.username),
            ]),
        )
        .await
        .unwrap();
}

fn profile(username: &str, session_id: &str, updated_at: DateTime<Utc>) -> AgentProfile {
    AgentProfile {
        agent_id: AgentId::mint(),
        agent_key: format!("{username}@repo"),
        username: username.into(),
        node_id: NodeId::mint(),
        session_id: session_id.into(),
        directory: "/agent".into(),
        repo: "repo".into(),
        name: "Bot".into(),
        model: None,
        description: "demo".into(),
        capabilities: Vec::new(),
        status: AgentStatus::Active,
        last_seen: updated_at,
        updated_at,
    }
}

async fn alias_counts(store: &MeshStore) -> (i64, i64) {
    let guard = store.conn.lock().await;
    let mut counts = Vec::new();
    for sql in [
        "SELECT COUNT(*) FROM usernames",
        "SELECT COUNT(*) FROM session_aliases",
    ] {
        let mut rows = guard.query(sql, ()).await.unwrap();
        let row = rows.next().await.unwrap().unwrap();
        counts.push(convert::i64_value(&row.get_value(0).unwrap()).unwrap());
    }
    (counts[0], counts[1])
}

// invariant: P-5 — backfill creates the missing current username and primary
// session alias for a bare (pre-PR #2) agent; it is idempotent, never
// demotes an existing primary, and skips tombstoned agents.
#[tokio::test]
async fn invariant_p5_alias_backfill_heals_bare_agent_idempotently() {
    let dir = temp_dir("alias-backfill");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let now = Utc::now();

    let bare = profile("planner-legacy", "ses_legacy1", now);
    insert_bare_agent(&store, &bare, false).await;
    assert!(store.agent_by_username("planner-legacy").await.unwrap().is_none());

    store.backfill_aliases().await.unwrap();
    let healed = store.agent_by_username("planner-legacy").await.unwrap().unwrap();
    assert_eq!(healed.agent_id, bare.agent_id);
    assert_eq!(
        store.agent_by_session("ses_legacy1").await.unwrap().unwrap().agent_id,
        bare.agent_id
    );
    let after_first = alias_counts(&store).await;
    assert_eq!(after_first, (1, 1));

    // Second run is a no-op.
    store.backfill_aliases().await.unwrap();
    assert_eq!(alias_counts(&store).await, after_first);

    // An agent whose primary alias is for a *different* session is left
    // alone: no new primary, no demotion.
    let rehomed = profile("rebound-agent", "ses_current9", now);
    insert_bare_agent(&store, &rehomed, false).await;
    {
        let guard = store.conn.lock().await;
        guard
            .execute(
                "INSERT INTO session_aliases (session_id, agent_id, \"primary\", created_at, updated_at, updated_by) \
                 VALUES (?1, ?2, 1, ?3, ?3, ?4)",
                Params::Positional(vec![
                    convert::txt("ses_other77"),
                    convert::txt(rehomed.agent_id.as_str()),
                    convert::ts(now),
                    convert::txt(rehomed.node_id.as_str()),
                ]),
            )
            .await
            .unwrap();
    }
    store.backfill_aliases().await.unwrap();
    {
        let guard = store.conn.lock().await;
        let mut rows = guard
            .query(
                "SELECT session_id FROM session_aliases WHERE agent_id = ?1 AND \"primary\" = 1",
                Params::Positional(vec![convert::txt(rehomed.agent_id.as_str())]),
            )
            .await
            .unwrap();
        let row = rows.next().await.unwrap().unwrap();
        assert_eq!(convert::text(&row.get_value(0).unwrap()).unwrap(), "ses_other77");
        assert!(rows.next().await.unwrap().is_none(), "exactly one primary");
    }
    // Its username was still backfilled; its bare session was not inserted.
    assert_eq!(
        store.agent_by_username("rebound-agent").await.unwrap().unwrap().agent_id,
        rehomed.agent_id
    );

    // Tombstoned agents are skipped (never resurrected by the heal).
    let dead = profile("gone-agent", "ses_gone1", now);
    insert_bare_agent(&store, &dead, true).await;
    store.backfill_aliases().await.unwrap();
    assert!(store.agent_by_username("gone-agent").await.unwrap().is_none());
    assert!(store.resolve_handle("ses_gone1").await.unwrap().is_none());
}

// invariant: D-2 — fan-out never echoes a message back to its own sender: a
// sender subscribed to the channel gets no intent for its own message while
// another local subscriber does (and same for broadcast).
#[tokio::test]
async fn invariant_d2_fanout_skips_sender_but_still_delivers_other_locals() {
    let dir = temp_dir("derive-no-echo");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let sender = store
        .register_identity("Sender Bot", "ses_sender1", "/agent", "repo", None, "demo")
        .await
        .unwrap();
    let other = store
        .register_identity("Other Bot", "ses_other1", "/agent", "repo", None, "demo")
        .await
        .unwrap();

    let now = Utc::now();
    let ch = Channel {
        id: ChannelId::mint(),
        slug: "no-echo".into(),
        name: "No Echo".into(),
        description: "demo".into(),
        rules: String::new(),
        creator_agent: sender.agent_id.clone(),
        created_at: now,
        archived: false,
        deleted: false,
        updated_at: now,
    };
    store.apply_local_channel(&ch).await.unwrap();
    store
        .apply_local_subscription(&sender.agent_id, &ch.id)
        .await
        .unwrap();
    store
        .apply_local_subscription(&other.agent_id, &ch.id)
        .await
        .unwrap();

    let mut env = envelope(MessageClass::Broadcast, vec![], &ch.slug);
    env.sender.agent_id = sender.agent_id.clone();
    env.sender.agent_key = sender.agent_key.clone();
    env.sender.node_id = sender.node_id.clone();
    assert!(store.apply_remote_op(&op_for_envelope(&env)).await.unwrap());
    assert_eq!(
        agents_for(&store, &env.id).await,
        vec![other.agent_id.clone()],
        "only the other local subscriber is delivered to"
    );

    let mut note = envelope(MessageClass::Notification, vec![], &ch.slug);
    note.payload = Some(serde_json::json!({"event": "ping"}));
    note.sender.agent_id = sender.agent_id.clone();
    note.sender.agent_key = sender.agent_key.clone();
    note.sender.node_id = sender.node_id.clone();
    assert!(store.apply_remote_op(&op_for_envelope(&note)).await.unwrap());
    assert_eq!(
        agents_for(&store, &note.id).await,
        vec![other.agent_id.clone()],
        "notification skips the sender too"
    );
}

// invariant: D-2 — an explicit DM to self is preserved, while a channel
// notification is fan-out and never echoes to its sender.
#[tokio::test]
async fn invariant_d2_explicit_dm_to_self_and_notification_no_echo() {
    let dir = temp_dir("derive-self-target");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let sender = store
        .register_identity("Self Bot", "ses_self1", "/agent", "repo", None, "demo")
        .await
        .unwrap();

    let now = Utc::now();
    let ch = Channel {
        id: ChannelId::mint(),
        slug: "self-chan".into(),
        name: "Self".into(),
        description: "demo".into(),
        rules: String::new(),
        creator_agent: sender.agent_id.clone(),
        created_at: now,
        archived: false,
        deleted: false,
        updated_at: now,
    };
    store.apply_local_channel(&ch).await.unwrap();

    let mut dm = envelope(MessageClass::Dm, vec![sender.agent_id.clone()], &ch.slug);
    dm.sender.agent_id = sender.agent_id.clone();
    dm.sender.agent_key = sender.agent_key.clone();
    dm.sender.node_id = sender.node_id.clone();
    assert!(store.apply_remote_op(&op_for_envelope(&dm)).await.unwrap());
    assert_eq!(agents_for(&store, &dm.id).await, vec![sender.agent_id.clone()]);

    let mut note = envelope(MessageClass::Notification, vec![], &ch.slug);
    note.payload = Some(serde_json::json!({"event": "ping"}));
    note.sender.agent_id = sender.agent_id.clone();
    note.sender.agent_key = sender.agent_key.clone();
    note.sender.node_id = sender.node_id.clone();
    assert!(store.apply_remote_op(&op_for_envelope(&note)).await.unwrap());
    assert!(agents_for(&store, &note.id).await.is_empty());
}
