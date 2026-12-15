//! Delivery retry scheduling tests. Kept in their own module so `tests.rs`
//! stays under the 500-line cap.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Duration, Utc};
use mesh_domain::{AgentId, DeliveryState, MsgId};

use crate::MeshStore;

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut d = std::env::temp_dir();
    d.push(format!("mesh-store-test-{tag}-{}-{}", std::process::id(), n));
    d
}

// invariant: D-2 — schedule_retry persists Retrying with a future next_at,
// bumps attempts and records the error; due_deliveries only returns it once
// next_at has passed.
#[tokio::test]
async fn invariant_d2_schedule_retry_sets_retrying_attempts_error_and_next_at() {
    let dir = temp_dir("retry");
    let store = MeshStore::open(&dir.join("db.sqlite")).await.unwrap();

    let msg = MsgId::mint();
    let agent = AgentId::mint();
    store.enqueue_delivery(&msg, &agent).await.unwrap();

    // `convert::ts` stores RFC 3339 with microsecond precision; normalize the
    // expected timestamps so full-precision `Utc::now()` round-trips equal.
    let now = DateTime::from_timestamp_micros(Utc::now().timestamp_micros()).unwrap();
    let next_at = now + Duration::seconds(60);
    store
        .schedule_retry(&msg, &agent, "temporary failure", next_at)
        .await
        .unwrap();

    assert!(
        store.due_deliveries(now + Duration::seconds(30), 10).await.unwrap().is_empty(),
        "not due before next_at"
    );

    let due = store
        .due_deliveries(next_at + Duration::seconds(1), 10)
        .await
        .unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].message_id, msg);
    assert_eq!(due[0].agent_id, agent);
    assert_eq!(due[0].state, DeliveryState::Retrying);
    assert_eq!(due[0].attempts, 1);
    assert_eq!(due[0].last_error.as_deref(), Some("temporary failure"));
    assert_eq!(due[0].next_at, next_at);

    // A second retry bumps attempts again and overwrites the error.
    let later = next_at + Duration::seconds(60);
    store
        .schedule_retry(&msg, &agent, "still down", later)
        .await
        .unwrap();
    let rows = store.deliveries_for(&msg).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, DeliveryState::Retrying);
    assert_eq!(rows[0].attempts, 2);
    assert_eq!(rows[0].last_error.as_deref(), Some("still down"));
    assert_eq!(rows[0].next_at, later);
}
