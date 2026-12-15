//! WP-M02 — delivery intents. Local only: never synced, no `node_id`.

use chrono::{DateTime, Utc};
use mesh_domain::{AgentId, DeliveryState, MsgId};
use tokio::sync::MutexGuard;
use turso::params::Params;
use turso::Connection;

use crate::open::{DeliveryRow, MeshStore};
use crate::{convert, StoreError};

const DELIVERY_SELECT: &str = r#"
SELECT message_id, agent_id, state, attempts, last_error, next_at
FROM deliveries
"#;

impl MeshStore {
    /// (Re)queue a delivery. Idempotent: a queued/retrying intent resets to
    /// queued at now.
    pub async fn enqueue_delivery(&self, msg: &MsgId, agent: &AgentId) -> Result<(), StoreError> {
        let guard = self.lock().await;
        enqueue_under_guard(&guard, msg, agent).await
    }

    /// Deliveries whose `next_at` is due, oldest first.
    pub async fn due_deliveries(
        &self,
        now: DateTime<Utc>,
        n: usize,
    ) -> Result<Vec<DeliveryRow>, StoreError> {
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                &format!(
                    "{DELIVERY_SELECT} WHERE next_at <= ?1 AND state IN ('queued','retrying') \
                     ORDER BY next_at ASC LIMIT ?2"
                ),
                Params::Positional(vec![convert::ts(now), convert::int(n as i64)]),
            )
            .await
            .map_err(StoreError::db)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(StoreError::db)? {
            out.push(convert::delivery(&row)?);
        }
        Ok(out)
    }

    /// Mark a delivery with exactly the given state and an optional error.
    /// Bumps attempts.
    pub async fn finish_delivery(
        &self,
        msg: &MsgId,
        agent: &AgentId,
        state: DeliveryState,
        err: Option<&str>,
    ) -> Result<(), StoreError> {
        let guard = self.lock().await;
        let now = Utc::now();
        guard
            .execute(
                "UPDATE deliveries \
                 SET state = ?1, attempts = attempts + 1, last_error = ?2, updated_at = ?3 \
                 WHERE message_id = ?4 AND agent_id = ?5",
                Params::Positional(vec![
                    convert::delivery_state(state),
                    convert::opt_txt(err),
                    convert::ts(now),
                    convert::txt(msg.as_str()),
                    convert::txt(agent.as_str()),
                ]),
            )
            .await
            .map_err(StoreError::db)?;
        Ok(())
    }

    /// Transient delivery failure: persist Retrying with next_at = when to
    /// retry. Bumps attempts and records the error; used for unbounded retries.
    pub async fn schedule_retry(
        &self,
        msg: &MsgId,
        agent: &AgentId,
        err: &str,
        next_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<(), StoreError> {
        let guard = self.lock().await;
        let now = Utc::now();
        guard
            .execute(
                "UPDATE deliveries \
                 SET state = 'retrying', attempts = attempts + 1, last_error = ?1, \
                     next_at = ?2, updated_at = ?3 \
                 WHERE message_id = ?4 AND agent_id = ?5",
                Params::Positional(vec![
                    convert::txt(err),
                    convert::ts(next_at),
                    convert::ts(now),
                    convert::txt(msg.as_str()),
                    convert::txt(agent.as_str()),
                ]),
            )
            .await
            .map_err(StoreError::db)?;
        Ok(())
    }

    /// All delivery intents for one message, so a sender can ask "did it land?".
    pub async fn deliveries_for(
        &self,
        msg: &MsgId,
    ) -> Result<Vec<DeliveryRow>, StoreError> {
        let guard = self.lock().await;
        let mut rows = guard
            .query(
                &format!("{DELIVERY_SELECT} WHERE message_id = ?1 ORDER BY agent_id"),
                Params::Positional(vec![convert::txt(msg.as_str())]),
            )
            .await
            .map_err(StoreError::db)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(StoreError::db)? {
            out.push(convert::delivery(&row)?);
        }
        Ok(out)
    }
}

/// (Re)queue a delivery under an already-held guard, so remote-apply
/// derivation (which holds the guard) can enqueue without re-locking. Same
/// statement and semantics as [`MeshStore::enqueue_delivery`].
pub(crate) async fn enqueue_under_guard(
    conn: &MutexGuard<'_, Connection>,
    msg: &MsgId,
    agent: &AgentId,
) -> Result<(), StoreError> {
    let now = Utc::now();
    conn.execute(
        "INSERT INTO deliveries (message_id, agent_id, state, attempts, last_error, next_at, updated_at) \
         VALUES (?1, ?2, 'queued', 0, NULL, ?3, ?3) \
         ON CONFLICT(message_id, agent_id) DO UPDATE SET \
           state = 'queued', \
           attempts = CASE WHEN deliveries.state IN ('queued','retrying') \
                           THEN deliveries.attempts ELSE 0 END, \
           last_error = NULL, next_at = ?3, updated_at = ?3",
        Params::Positional(vec![
            convert::txt(msg.as_str()),
            convert::txt(agent.as_str()),
            convert::ts(now),
        ]),
    )
    .await
    .map_err(StoreError::db)?;
    Ok(())
}
