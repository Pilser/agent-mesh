//! WP-M12 / V-6 — schema v4 migration tests: fresh DB shape and v3 wipe.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use turso::params::Params;
use turso::Builder;

use crate::{convert, migrate, schema, MeshStore};

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut d = std::env::temp_dir();
    d.push(format!("mesh-store-test-{tag}-{}-{}", std::process::id(), n));
    d
}

async fn columns(store: &MeshStore, table: &str) -> Vec<String> {
    let guard = store.conn.lock().await;
    let mut rows = guard
        .query(&format!("PRAGMA table_info({table})"), ())
        .await
        .unwrap();
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        out.push(convert::text(&row.get_value(1).unwrap()).unwrap());
    }
    out
}

async fn count(store: &MeshStore, table: &str) -> i64 {
    let guard = store.conn.lock().await;
    let mut rows = guard
        .query(&format!("SELECT COUNT(*) FROM {table}"), ())
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    convert::i64_value(&row.get_value(0).unwrap()).unwrap()
}

async fn user_version(store: &MeshStore) -> i64 {
    let guard = store.conn.lock().await;
    let mut rows = guard.query("PRAGMA user_version", ()).await.unwrap();
    let row = rows.next().await.unwrap().unwrap();
    convert::i64_value(&row.get_value(0).unwrap()).unwrap()
}

#[tokio::test]
async fn invariant_v6_fresh_db_has_recipients_column_and_version_4() {
    let dir = temp_dir("v4-fresh");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

    assert_eq!(user_version(&store).await, 4);
    let cols = columns(&store, "messages").await;
    assert!(cols.contains(&"recipients".to_owned()), "cols={cols:?}");
    assert!(cols.contains(&"channel".to_owned()), "cols={cols:?}");
    assert!(!cols.contains(&"recipient".to_owned()), "legacy column must be gone");
    assert_eq!(count(&store, "messages").await, 0);
    assert_eq!(count(&store, "deliveries").await, 0);
}

#[tokio::test]
async fn invariant_v6_migration_from_v3_wipes_legacy_messages_and_deliveries() {
    let dir = temp_dir("v4-migrate");
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("db.sqlite");

    {
        let db = Builder::new_local(db_path.to_str().unwrap()).build().await.unwrap();
        let conn = db.connect().unwrap();
        conn.execute_batch(schema::MIGRATION_V1).await.unwrap();
        conn.execute_batch(schema::MIGRATION_V2).await.unwrap();
        conn.execute_batch(schema::MIGRATION_V3).await.unwrap();

        // Legacy rows written under the v3 messages/deliveries shape.
        conn.execute(
            "INSERT INTO messages (id, class, channel, recipient, sender, body, payload, \
             silent, created_at, origin_node, redacted, updated_by) \
             VALUES ('msg_legacy', 'channel', 'general', NULL, '{}', 'old body', NULL, 0, \
             '2026-01-01T00:00:00.000000Z', 'node-a', 0, 'node-a')",
            Params::Positional(vec![]),
        )
        .await
        .unwrap();
        conn.execute(
            "INSERT INTO deliveries (message_id, agent_id, state, attempts, last_error, next_at, updated_at) \
             VALUES ('msg_legacy', 'agent-a', 'queued', 0, NULL, '2026-01-01T00:00:00.000000Z', \
             '2026-01-01T00:00:00.000000Z')",
            Params::Positional(vec![]),
        )
        .await
        .unwrap();
        // Non-message state must survive v4.
        conn.execute(
            "INSERT INTO channels (id, slug, name, description, creator_agent, created_at, \
             archived, deleted, updated_at, updated_by) \
             VALUES ('chan_legacy', 'general', 'General', 'demo', 'agent-a', \
             '2026-01-01T00:00:00.000000Z', 0, 0, '2026-01-01T00:00:00.000000Z', 'node-a')",
            Params::Positional(vec![]),
        )
        .await
        .unwrap();
        migrate::drain_query(&conn, "PRAGMA user_version = 3").await.unwrap();
    }

    let store = MeshStore::open(&db_path).await.unwrap();
    assert_eq!(user_version(&store).await, 4);
    assert_eq!(count(&store, "messages").await, 0, "legacy messages wiped");
    assert_eq!(count(&store, "deliveries").await, 0, "delivery intents wiped");
    assert_eq!(count(&store, "channels").await, 1, "channels preserved");

    let cols = columns(&store, "messages").await;
    assert!(cols.contains(&"recipients".to_owned()), "cols={cols:?}");
    assert!(!cols.contains(&"recipient".to_owned()), "legacy column must be gone");
}
