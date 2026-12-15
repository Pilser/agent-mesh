//! The delivery worker. Loop every `MESH_DELIVERY_TICK`: pull due intents,
//! re-check `node_id == self` (D-1), skip the operator (D-5), resolve the live
//! OpenCode service descriptor, build a `DeliveryTarget` from the agent row,
//! deliver, and persist the outcome.
//!
//! Transient failures (transport errors, 5xx, 408/429) never dead-letter: they
//! always persist `retrying` with a future `next_at` via `schedule_retry`.
//! Exponential backoff is paced in memory, per `(msg, agent)` key, capped at
//! `MAX_BACKOFF`; the persisted `next_at` is respected by `due_deliveries`
//! (including after a daemon restart). Only terminal 4xx responses dead-letter.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;

use mesh_domain::{AgentId, DeliveryState, MsgId};
use mesh_opencode::is_terminal;
use mesh_store::MsgFilter;

use crate::auth::is_operator;
use crate::state::AppState;

/// Batching and backoff defaults for the delivery worker.
const MAX_BATCH: usize = 64;
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// Run the delivery loop until the task is cancelled (on shutdown).
pub async fn run(state: Arc<AppState>) {
    let tick = state.cfg.delivery_tick;
    let mut interval = tokio::time::interval(tick);
    // (msg, agent) -> (not-before, current backoff). In-memory pacing only.
    let mut gate: HashMap<(MsgId, AgentId), (Instant, Duration)> = HashMap::new();
    let self_node = state.store.node_id();

    loop {
        interval.tick().await;

        let rows = match state.store.due_deliveries(Utc::now(), MAX_BATCH).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(err=%e, "due_deliveries failed");
                continue;
            }
        };
        if rows.is_empty() {
            continue;
        }

        // Index messages once per tick so each intent finds its envelope.
        let msgs = match state.store.messages(MsgFilter::default()).await {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(err=%e, "message lookup failed");
                continue;
            }
        };

        for row in rows {
            // D-5: the operator has no session and is never delivered to.
            if is_operator(&row.agent_id) {
                continue;
            }

            let key = (row.message_id.clone(), row.agent_id.clone());
            if let Some((until, _)) = gate.get(&key) {
                if *until > Instant::now() {
                    continue;
                }
            }

            let Some(agent) = state.store.get_agent(&row.agent_id).await.ok().flatten() else {
                continue;
            };
            // D-1 belt and braces: only deliver to agents hosted on this node.
            if agent.node_id != self_node {
                continue;
            }
            let Some(env) = msgs.iter().find(|e| e.id == row.message_id) else {
                continue;
            };

            let target = crate::opencode_service::delivery_target(
                &state.cfg,
                &agent.session_id,
                &agent.directory,
            );

            match state.client.deliver(env, &target).await {
                mesh_opencode::Outcome::Admitted { .. } => {
                    gate.remove(&key);
                    if let Err(e) = state
                        .store
                        .finish_delivery(&row.message_id, &row.agent_id, DeliveryState::Admitted, None)
                        .await
                    {
                        tracing::warn!(err=%e, "finish(admitted) failed");
                    }
                }
                mesh_opencode::Outcome::Failed { status, error } => {
                    if is_terminal(status) {
                        // 4xx except 408/429: terminal, dead-letter.
                        gate.remove(&key);
                        let _ = state
                            .store
                            .finish_delivery(
                                &row.message_id,
                                &row.agent_id,
                                DeliveryState::DeadLettered,
                                Some(&error),
                            )
                            .await;
                    } else {
                        // Transient: retry forever with capped backoff.
                        // Persist `retrying` + next_at so restarts keep pacing.
                        let prev = gate.get(&key).map(|(_, b)| *b).unwrap_or_else(|| {
                            Duration::from_secs(1)
                        });
                        let backoff = (prev * 2).min(MAX_BACKOFF);
                        gate.insert(key.clone(), (Instant::now() + backoff, backoff));
                        let next_at = Utc::now()
                            + chrono::Duration::from_std(backoff)
                                .unwrap_or_else(|_| chrono::Duration::seconds(1));
                        if let Err(e) = state
                            .store
                            .schedule_retry(
                                &row.message_id,
                                &row.agent_id,
                                &error,
                                next_at,
                            )
                            .await
                        {
                            tracing::warn!(err=%e, "schedule_retry failed");
                        }
                    }
                }
            }
        }
    }
}
