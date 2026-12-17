//! WP-M12 — message visibility and history pagination tests (V-1/V-2/V-5).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Duration, Utc};
use mesh_domain::{
    AgentId, AgentProfile, Channel, ChannelId, Envelope, MessageClass, MsgId, NodeId, Sender,
};
use turso::params::Params;

use crate::{convert, MeshStore, MsgFilter};

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut d = std::env::temp_dir();
    d.push(format!("mesh-store-test-{tag}-{}-{}", std::process::id(), n));
    d
}

async fn agent(store: &MeshStore, name: &str, session: &str) -> AgentProfile {
    store
        .register_identity(name, session, "/agent", "repo", None, "demo")
        .await
        .unwrap()
}

async fn make_channel(store: &MeshStore, slug: &str, creator: &AgentProfile) -> Channel {
    let now = Utc::now();
    let ch = Channel {
        id: ChannelId::mint(),
        slug: slug.into(),
        name: slug.into(),
        description: "demo".into(),
        rules: String::new(),
        creator_agent: creator.agent_id.clone(),
        created_at: now,
        archived: false,
        deleted: false,
        updated_at: now,
    };
    store.apply_local_channel(&ch).await.unwrap();
    ch
}

fn msg(
    class: MessageClass,
    channel: &str,
    sender: &AgentProfile,
    recipients: Vec<AgentId>,
    at: DateTime<Utc>,
) -> Envelope {
    let payload = if class == MessageClass::Notification {
        Some(serde_json::json!({"event": "ping"}))
    } else {
        None
    };
    Envelope {
        id: MsgId::mint(),
        class,
        channel: channel.to_owned(),
        recipients,
        sender: Sender {
            agent_id: sender.agent_id.clone(),
            agent_key: sender.agent_key.clone(),
            node_id: sender.node_id.clone(),
            username: sender.username.clone(),
            name: sender.name.clone(),
            repo: sender.repo.clone(),
            node_name: "node".into(),
        },
        body: format!("msg at {at}"),
        payload,
        silent: false,
        created_at: at,
        origin_node: NodeId::mint(),
    }
}

async fn set_sub_deleted(
    store: &MeshStore,
    agent: &AgentId,
    channel_id: &ChannelId,
    deleted: bool,
) {
    let guard = store.conn.lock().await;
    guard
        .execute(
            "UPDATE subscriptions SET deleted = ?1 WHERE agent_id = ?2 AND channel_id = ?3",
            Params::Positional(vec![
                convert::boolean(deleted),
                convert::txt(agent.as_str()),
                convert::txt(channel_id.as_str()),
            ]),
        )
        .await
        .unwrap();
}

async fn visible_ids(
    store: &MeshStore,
    caller: Option<&AgentId>,
    filter: MsgFilter,
) -> Vec<MsgId> {
    store
        .messages_visible(caller, filter)
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.id)
        .collect()
}

#[tokio::test]
async fn visibility_respects_channel_membership_and_class_rules() {
    let dir = temp_dir("visibility");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let sender = agent(&store, "Sender", "ses_send1").await;
    let recipient = agent(&store, "Recipient", "ses_recv1").await;
    let member = agent(&store, "Member", "ses_memb1").await;
    let outsider = agent(&store, "Outsider", "ses_out1").await;

    let ch = make_channel(&store, "general", &sender).await;
    store.apply_local_subscription(&recipient.agent_id, &ch.id).await.unwrap();
    store.apply_local_subscription(&member.agent_id, &ch.id).await.unwrap();

    let base = DateTime::from_timestamp_micros(Utc::now().timestamp_micros()).unwrap();
    let dm = msg(MessageClass::Dm, "general", &sender, vec![recipient.agent_id.clone()], base + Duration::seconds(1));
    let bcast = msg(MessageClass::Broadcast, "general", &sender, vec![], base + Duration::seconds(2));
    let note = msg(MessageClass::Notification, "general", &sender, vec![], base + Duration::seconds(3));
    for e in [&dm, &bcast, &note] {
        assert!(store.insert_local_message(e).await.unwrap());
    }

    let filter = MsgFilter { channel: Some("general".into()), ..Default::default() };
    assert_eq!(
        visible_ids(&store, Some(&sender.agent_id), filter.clone()).await,
        vec![note.id.clone(), bcast.id.clone(), dm.id.clone()],
        "sender sees own history newest-first"
    );
    assert_eq!(
        visible_ids(&store, Some(&recipient.agent_id), filter.clone()).await,
        vec![note.id.clone(), bcast.id.clone(), dm.id.clone()],
        "recipient sees broadcast/notification + own DM"
    );
    assert_eq!(
        visible_ids(&store, Some(&member.agent_id), filter.clone()).await,
        vec![note.id.clone(), bcast.id.clone()],
        "non-recipient member cannot see DM"
    );
    assert!(visible_ids(&store, Some(&outsider.agent_id), filter.clone()).await.is_empty());
    assert_eq!(
        visible_ids(&store, None, filter).await,
        vec![note.id, bcast.id, dm.id],
        "operator sees all"
    );

    assert!(store.is_subscribed(&sender.agent_id, "general").await.unwrap());
    assert!(!store.is_subscribed(&outsider.agent_id, "general").await.unwrap());
}

#[tokio::test]
async fn unsubscribe_hides_history_for_members_and_senders_until_resubscribe() {
    let dir = temp_dir("visibility-unsub");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let sender = agent(&store, "Sender", "ses_send1").await;
    let member = agent(&store, "Member", "ses_memb1").await;

    let ch = make_channel(&store, "general", &sender).await;
    store.apply_local_subscription(&member.agent_id, &ch.id).await.unwrap();

    let base = DateTime::from_timestamp_micros(Utc::now().timestamp_micros()).unwrap();
    let dm = msg(MessageClass::Dm, "general", &sender, vec![member.agent_id.clone()], base + Duration::seconds(1));
    let bcast = msg(MessageClass::Broadcast, "general", &sender, vec![], base + Duration::seconds(2));
    store.insert_local_message(&dm).await.unwrap();
    store.insert_local_message(&bcast).await.unwrap();

    let filter = MsgFilter { channel: Some("general".into()), ..Default::default() };
    assert_eq!(visible_ids(&store, Some(&sender.agent_id), filter.clone()).await.len(), 2);
    assert_eq!(visible_ids(&store, Some(&member.agent_id), filter.clone()).await.len(), 2);

    // Unsubscribe the sender: even sender/recipient visibility is gated by
    // active channel membership; stored messages remain.
    set_sub_deleted(&store, &sender.agent_id, &ch.id, true).await;
    assert!(!store.is_subscribed(&sender.agent_id, "general").await.unwrap());
    assert!(visible_ids(&store, Some(&sender.agent_id), filter.clone()).await.is_empty());
    assert_eq!(visible_ids(&store, Some(&member.agent_id), filter.clone()).await.len(), 2);

    // Re-subscribe restores history.
    set_sub_deleted(&store, &sender.agent_id, &ch.id, false).await;
    assert_eq!(visible_ids(&store, Some(&sender.agent_id), filter).await.len(), 2);
}

#[tokio::test]
async fn pagination_applies_limit_after_visibility_with_before_since_and_class() {
    let dir = temp_dir("visibility-page");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();
    let sender = agent(&store, "Sender", "ses_send1").await;
    let recipient = agent(&store, "Recipient", "ses_recv1").await;
    let member = agent(&store, "Member", "ses_memb1").await;

    let ch = make_channel(&store, "general", &sender).await;
    store.apply_local_subscription(&recipient.agent_id, &ch.id).await.unwrap();
    store.apply_local_subscription(&member.agent_id, &ch.id).await.unwrap();

    let base = DateTime::from_timestamp_micros(Utc::now().timestamp_micros()).unwrap();
    let b1 = msg(MessageClass::Broadcast, "general", &sender, vec![], base + Duration::seconds(1));
    let dm1 = msg(MessageClass::Dm, "general", &sender, vec![recipient.agent_id.clone()], base + Duration::seconds(2));
    let dm2 = msg(MessageClass::Dm, "general", &sender, vec![recipient.agent_id.clone()], base + Duration::seconds(3));
    let b2 = msg(MessageClass::Broadcast, "general", &sender, vec![], base + Duration::seconds(4));
    for e in [&b1, &dm1, &dm2, &b2] {
        store.insert_local_message(e).await.unwrap();
    }

    // Member cannot see the newest two DMs; limit applies after visibility, so
    // limit 1 must still return the newest *visible* message (b2).
    let filter = MsgFilter { channel: Some("general".into()), limit: 1, ..Default::default() };
    assert_eq!(visible_ids(&store, Some(&member.agent_id), filter).await, vec![b2.id.clone()]);

    // Cursor `before` (exclusive) walks older visible messages.
    let before_b2 = MsgFilter {
        channel: Some("general".into()),
        before: Some(b2.created_at),
        limit: 1,
        ..Default::default()
    };
    assert_eq!(visible_ids(&store, Some(&member.agent_id), before_b2).await, vec![b1.id.clone()]);

    // `since` is exclusive; class filter narrows.
    let since_dm1 = MsgFilter {
        channel: Some("general".into()),
        since: Some(dm1.created_at),
        ..Default::default()
    };
    assert_eq!(
        visible_ids(&store, Some(&member.agent_id), since_dm1).await,
        vec![b2.id.clone()]
    );
    let only_dm = MsgFilter {
        channel: Some("general".into()),
        class: Some(MessageClass::Dm),
        ..Default::default()
    };
    assert!(visible_ids(&store, Some(&member.agent_id), only_dm).await.is_empty());

    // Limit over the full visible set for sender is exact (newest-first).
    let limit2 = MsgFilter { channel: Some("general".into()), limit: 2, ..Default::default() };
    assert_eq!(
        visible_ids(&store, Some(&sender.agent_id), limit2).await,
        vec![b2.id.clone(), dm2.id.clone()]
    );

    // Operator sees every row, including DMs between other agents.
    let op_filter = MsgFilter { channel: Some("general".into()), limit: 10, ..Default::default() };
    assert_eq!(
        visible_ids(&store, None, op_filter).await,
        vec![b2.id.clone(), dm2.id.clone(), dm1.id.clone(), b1.id.clone()]
    );
    // Channel filter excludes rows from other channels.
    let other = MsgFilter { channel: Some("other".into()), ..Default::default() };
    assert!(visible_ids(&store, None, other).await.is_empty());
}
