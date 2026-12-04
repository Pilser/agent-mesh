//! WP-M08 — convergence scenarios (S-1..S-5).
//!
//! These build two real `MeshStore`s in temp dirs and exchange ops through a
//! real `mesh-sync` `Syncer` + `ReqwestTransport` against a loopback fake peer
//! server (`fakes::peer_server`). That exercises the production pull-drain and
//! apply path end to end over the real HTTP wire.

use chrono::Utc;
use mesh_domain::{AgentId, MessageClass, NodeId, OpId};
use mesh_store::OpRow;

use crate::fakes::peer_server::FakePeerServer;
use crate::nodes::{agent, channel, envelope_msg, open_store};
use crate::tempdir::TempDir;
use crate::Check;

/// Pull every op `peer_node` has (per the peer server at `url`) into `store`
/// and return how many applied. Uses the real `Syncer::sync_once` + drain.
async fn sync_from(store: &mesh_store::MeshStore, peer_node: &NodeId, url: &str, secret: &str) -> usize {
    let peer = mesh_sync::Peer {
        node_id: peer_node.clone(),
        addr: url.to_owned(),
        enabled: true,
    };
    let syncer = mesh_sync::Syncer::new(store.clone(), secret.to_owned());
    syncer.sync_once(&peer).await.expect("sync_once")
}

// invariant: S-1 — two nodes that have exchanged all ops hold identical tables.
async fn s1_converges() -> Check {
    let name = "S-1 two nodes converge to identical entity tables";
    let dir = TempDir::new("s1");
    let a = open_store(&dir, "a").await;
    let b = open_store(&dir, "b").await;
    let a_id = a.node_id();
    let b_id = b.node_id();

    let aa = AgentId::mint();
    let bb = AgentId::mint();
    a.apply_local_agent(&agent(&aa, &a_id, "al@r")).await.unwrap();
    b.apply_local_agent(&agent(&bb, &b_id, "bob@r")).await.unwrap();

    let ch = channel("shared", &aa, &a_id);
    a.apply_local_channel(&ch).await.unwrap();
    a.apply_local_subscription(&bb, &ch.id).await.unwrap();

    // A posts to the shared channel.
    let m = envelope_msg(&a_id, &aa, MessageClass::Channel, Some("shared".to_owned()), None);
    a.insert_local_message(&m).await.unwrap();

    // Exchange all ops: B pulls from A, then A pulls from B.
    let fake_a = FakePeerServer::start(a.clone(), "sec").await;
    let applied = sync_from(&b, &a_id, &fake_a.url(), "sec").await;
    let fake_b = FakePeerServer::start(b.clone(), "sec").await;
    sync_from(&a, &b_id, &fake_b.url(), "sec").await;

    let pa = a.list_agents().await.unwrap();
    let pb = b.list_agents().await.unwrap();
    let ca = a.list_channels().await.unwrap();
    let cb = b.list_channels().await.unwrap();
    let ma = a.messages(Default::default()).await.unwrap();
    let mb = b.messages(Default::default()).await.unwrap();

    let ok = applied >= 1
        && pa == pb
        && ca == cb
        && ma == mb
        && mb.iter().any(|e| e.id == m.id);
    Check::new(
        name,
        ok,
        Some(format!(
            "applied {applied}: agents {} vs {}, channels {} vs {}, msgs {} vs {}",
            pa.len(),
            pb.len(),
            ca.len(),
            cb.len(),
            ma.len(),
            mb.len()
        )),
    )
}

// invariant: S-2 — applying the same op twice changes nothing the second time.
async fn s2_replay_idempotent() -> Check {
    let name = "S-2 applying the same ops twice changes nothing";
    let dir = TempDir::new("s2");
    let a = open_store(&dir, "a").await;
    let b = open_store(&dir, "b").await;
    let a_id = a.node_id();
    let b_id = b.node_id();
    let aa = AgentId::mint();
    let bb = AgentId::mint();
    a.apply_local_agent(&agent(&aa, &a_id, "al@r")).await.unwrap();
    b.apply_local_agent(&agent(&bb, &b_id, "bob@r")).await.unwrap();
    let ch = channel("c", &aa, &a_id);
    a.apply_local_channel(&ch).await.unwrap();
    let m = envelope_msg(&a_id, &aa, MessageClass::Channel, Some("c".to_owned()), None);
    a.insert_local_message(&m).await.unwrap();

    let fake = FakePeerServer::start(a.clone(), "sec").await;
    sync_from(&b, &a_id, &fake.url(), "sec").await;

    // Replay every op A ever wrote into B.
    let ops = a.ops_since(None, 1_000_000).await.unwrap();
    let mut re_applied = 0usize;
    for op in &ops {
        if b.apply_remote_op(op).await.unwrap() {
            re_applied += 1;
        }
    }
    let mb = b.messages(Default::default()).await.unwrap();
    let ok = re_applied == 0 && mb.len() == 1;
    Check::new(
        name,
        ok,
        Some(format!("re-applied {re_applied}, messages {}", mb.len())),
    )
}

// invariant: S-3 — a write that loses LWW is never logged and newer wins.
async fn s3_lww_loser_not_logged() -> Check {
    let name = "S-3 LWW loser is not logged; newer write wins";
    let dir = TempDir::new("s3");
    let a = open_store(&dir, "a").await;
    let a_id = a.node_id();

    let ch = channel("c", &AgentId::mint(), &a_id);
    a.apply_local_channel(&ch).await.unwrap();

    // A strictly older upsert of the same channel (different op_id, peer node).
    let mut loser = ch.clone();
    loser.name = "loser".to_owned();
    loser.updated_at = ch.updated_at - chrono::Duration::hours(1);
    let loser_op = OpRow {
        op_id: OpId::mint(),
        node_id: NodeId::new("peer-x"),
        entity: "channel".to_owned(),
        entity_id: ch.id.as_str().to_owned(),
        op: "upsert".to_owned(),
        payload: serde_json::to_value(&loser).unwrap(),
        updated_at: loser.updated_at,
    };
    let applied = a.apply_remote_op(&loser_op).await.unwrap();
    let cur = a.channel_by_slug("c").await.unwrap();
    let known = a.ops_since(None, 1_000_000).await.unwrap();
    let logged = known.iter().any(|o| o.op_id == loser_op.op_id);

    let ok = !applied && !logged && cur.as_ref().map(|c| c.name == "c").unwrap_or(false);
    Check::new(
        name,
        ok,
        Some(format!(
            "applied:{applied} logged:{logged} name={:?}",
            cur.map(|c| c.name)
        )),
    )
}

// invariant: S-4 — a node offline for N minutes converges after one reconnect
// drain (modeled as a >page backlog converging in a single drain_pages run).
async fn s4_backlog_one_drain() -> Check {
    let name = "S-4 a large backlog drains in one reconnect drain";
    let dir = TempDir::new("s4");
    let a = open_store(&dir, "a").await;
    let b = open_store(&dir, "b").await;
    let a_id = a.node_id();
    let sender = AgentId::mint();

    // 550 broadcasts cross the 500-op page boundary: requires a multi-page drain.
    for _ in 0..550 {
        let m = envelope_msg(&a_id, &sender, MessageClass::Broadcast, None, None);
        a.insert_local_message(&m).await.unwrap();
    }

    let fake = FakePeerServer::start(a.clone(), "sec").await;
    let applied = sync_from(&b, &a_id, &fake.url(), "sec").await;
    let mb = b.messages(Default::default()).await.unwrap();

    let ok = applied == 550 && mb.len() == 550;
    Check::new(
        name,
        ok,
        Some(format!("applied {applied}, stored {}", mb.len())),
    )
}

// invariant: S-5 — a tombstone never kills a live entity on a peer that has not
// seen the tombstone (no premature GC).
async fn s5_tombstone_behind_peer() -> Check {
    let name = "S-5 tombstone keeps the entity alive on a behind peer";
    let dir = TempDir::new("s5");
    let a = open_store(&dir, "a").await;
    let b = open_store(&dir, "b").await;
    let a_id = a.node_id();
    let creator = AgentId::mint();

    let ch = channel("gem", &creator, &a_id);
    a.apply_local_channel(&ch).await.unwrap();

    let fake = FakePeerServer::start(a.clone(), "sec").await;
    sync_from(&b, &a_id, &fake.url(), "sec").await;
    let saw_before = b.channel_by_slug("gem").await.unwrap().is_some();

    // A deletes (tombstone). B has not synced the delete.
    a.tombstone("channel", ch.id.as_str(), Utc::now()).await.unwrap();
    let a_gone = a.channel_by_slug("gem").await.unwrap().is_none();
    let b_still = b.channel_by_slug("gem").await.unwrap().is_some();

    let ok = saw_before && a_gone && b_still;
    Check::new(
        name,
        ok,
        Some(format!("before:{saw_before} a_gone:{a_gone} b_still:{b_still}")),
    )
}

/// Run all convergence checks.
pub async fn run() -> Vec<Check> {
    vec![
        s1_converges().await,
        s2_replay_idempotent().await,
        s3_lww_loser_not_logged().await,
        s4_backlog_one_drain().await,
        s5_tombstone_behind_peer().await,
    ]
}
