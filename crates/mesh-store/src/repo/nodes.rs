//! WP-M09 — node profile repo. LWW upsert + op append, mirroring
//! `repo/channels.rs`. A node's profile replicates as a `"node"` op whose
//! payload is the flat `NodeProfile` fields; see the N-1 owner guard in
//! `repo/oplog.rs`.

use mesh_domain::{NodeId, NodeProfile};
use turso::params::Params;
use turso::Value;

use crate::open::{apply_lww, MeshStore};
use crate::{convert, StoreError};

pub(crate) const NODE_UPSERT: &str = r#"
INSERT INTO nodes (node_id, name, description, hostname, os_user, updated_at,
                   updated_by, deleted)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
ON CONFLICT(node_id) DO UPDATE SET
  name = excluded.name,
  description = excluded.description,
  hostname = excluded.hostname,
  os_user = excluded.os_user,
  updated_at = excluded.updated_at,
  updated_by = excluded.updated_by,
  deleted = excluded.deleted
WHERE nodes.updated_at < excluded.updated_at
   OR (nodes.updated_at = excluded.updated_at AND nodes.updated_by < excluded.updated_by)
"#;

const NODE_SELECT: &str = r#"
SELECT node_id, name, description, hostname, os_user, updated_at
FROM nodes
"#;

pub(crate) fn node_params(p: &NodeProfile, node_id: &str) -> Vec<Value> {
    vec![
        convert::txt(p.node_id.as_str()),
        convert::txt(&p.name),
        convert::txt(&p.description),
        convert::txt(&p.hostname),
        convert::txt(&p.os_user),
        convert::ts(p.updated_at),
        convert::txt(node_id),
        convert::boolean(false),
    ]
}

impl MeshStore {
    /// Local node profile upsert. Appends a local `"node"` op via `local_op`
    /// under the same LWW guard as `apply_local_channel`. Blank
    /// name/description are allowed (N-2) and round-trip verbatim.
    pub async fn apply_local_node(&self, profile: &NodeProfile) -> Result<(), StoreError> {
        let payload = serde_json::to_value(profile)?;
        apply_lww(
            &self.lock().await,
            NODE_UPSERT,
            node_params(profile, self.node_id.as_str()),
            self.local_op(
                "node",
                profile.node_id.as_str(),
                "upsert",
                payload,
                profile.updated_at,
            ),
        )
        .await?;
        Ok(())
    }

    pub async fn get_node(&self, id: &NodeId) -> Result<Option<NodeProfile>, StoreError> {
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                &format!("{NODE_SELECT} WHERE node_id = ?1 AND deleted = 0"),
                Params::Positional(vec![convert::txt(id.as_str())]),
            )
            .await
            .map_err(StoreError::db)?;
        match rows.next().await.map_err(StoreError::db)? {
            Some(row) => Ok(Some(convert::node(&row)?)),
            None => Ok(None),
        }
    }

    pub async fn list_nodes(&self) -> Result<Vec<NodeProfile>, StoreError> {
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                &format!("{NODE_SELECT} WHERE deleted = 0 ORDER BY node_id"),
                (),
            )
            .await
            .map_err(StoreError::db)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(StoreError::db)? {
            out.push(convert::node(&row)?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use chrono::{Duration, Utc};
    use mesh_domain::{NodeId, NodeProfile, OpId};

    use crate::open::OpRow;
    use crate::MeshStore;

    /// A unique scratch directory per invocation (mirrors `src/tests.rs`).
    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut d = std::env::temp_dir();
        d.push(format!("mesh-store-test-{tag}-{}-{}", std::process::id(), n));
        d
    }

    fn node_profile(node_id: NodeId, updated_at: chrono::DateTime<Utc>) -> NodeProfile {
        NodeProfile {
            node_id,
            name: "workstation".into(),
            description: "dev box".into(),
            hostname: "ws-01".into(),
            os_user: "operator".into(),
            updated_at,
        }
    }

    fn op_for_node(
        p: &NodeProfile,
        op_node: NodeId,
        entity_id: &str,
        op_id: OpId,
    ) -> OpRow {
        OpRow {
            op_id,
            node_id: op_node,
            entity: "node".into(),
            entity_id: entity_id.to_owned(),
            op: "upsert".into(),
            payload: serde_json::to_value(p).unwrap(),
            updated_at: p.updated_at,
        }
    }

    // invariant: N-2 — blank name/description are allowed and round-trip;
    // apply_local_node then get/list returns the profile.
    #[tokio::test]
    async fn node_local_round_trip() {
        let dir = temp_dir("node-roundtrip");
        let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

        let now = Utc::now();
        let mut blank = node_profile(store.node_id(), now);
        blank.name = String::new();
        blank.description = String::new();
        store.apply_local_node(&blank).await.unwrap();

        let got = store.get_node(&blank.node_id).await.unwrap().unwrap();
        assert_eq!(got.node_id, blank.node_id);
        assert_eq!(got.name, "");
        assert_eq!(got.description, "");
        assert_eq!(got.hostname, blank.hostname);
        assert_eq!(got.os_user, blank.os_user);
        // Turso stores RFC3339 with microsecond precision; compare likewise.
        assert_eq!(got.updated_at.timestamp_micros(), now.timestamp_micros());

        let nodes = store.list_nodes().await.unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].node_id, blank.node_id);
    }

    // invariant: N-1 — a remote node op from its owner (op.node_id ==
    // entity_id) applies.
    #[tokio::test]
    async fn node_remote_owner_op_applies() {
        let dir = temp_dir("node-owner");
        let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

        let owner = NodeId::mint();
        let p = node_profile(owner.clone(), Utc::now());
        let op = op_for_node(&p, owner.clone(), owner.as_str(), OpId::mint());
        assert!(store.apply_remote_op(&op).await.unwrap());

        let got = store.get_node(&owner).await.unwrap().unwrap();
        assert_eq!(got.name, p.name);
        assert_eq!(got.hostname, p.hostname);
    }

    // invariant: N-1 — a forged node op where op.node_id != entity_id is
    // not applied (and not logged).
    #[tokio::test]
    async fn node_forged_op_not_applied() {
        let dir = temp_dir("node-forged");
        let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

        let victim = NodeId::mint();
        let attacker = NodeId::mint();
        let p = node_profile(victim.clone(), Utc::now());
        let op = op_for_node(&p, attacker, victim.as_str(), OpId::mint());
        assert!(!store.apply_remote_op(&op).await.unwrap());

        assert!(store.get_node(&victim).await.unwrap().is_none());
        assert!(store.list_nodes().await.unwrap().is_empty());
        assert_eq!(store.ops_since(None, 100).await.unwrap().len(), 0);
    }

    // invariant: N-1 / S-2 — replaying the same owner node op twice is a
    // no-op the second time (dedup by op_id).
    #[tokio::test]
    async fn node_remote_op_replay_is_noop() {
        let dir = temp_dir("node-replay");
        let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

        let owner = NodeId::mint();
        let p = node_profile(owner.clone(), Utc::now());
        let op = op_for_node(&p, owner.clone(), owner.as_str(), OpId::mint());

        assert!(store.apply_remote_op(&op).await.unwrap());
        assert!(
            !store.apply_remote_op(&op).await.unwrap(),
            "second apply must be deduped"
        );

        assert_eq!(store.list_nodes().await.unwrap().len(), 1);
        assert_eq!(store.ops_since(None, 100).await.unwrap().len(), 1);

        // And a strictly newer owner op still wins LWW.
        let later = NodeProfile {
            updated_at: p.updated_at + Duration::hours(1),
            ..p.clone()
        };
        let op2 = op_for_node(&later, owner.clone(), owner.as_str(), OpId::mint());
        assert!(store.apply_remote_op(&op2).await.unwrap());
    }
}
