//! The delivery worker. Loop every `MESH_DELIVERY_TICK`: pull due intents,
//! re-check `node_id == self` (D-1), skip the operator (D-5), build a
//! `DeliveryTarget` from the agent row, deliver, and persist the outcome.
//!
//! The store's `finish_delivery` does not schedule a future `next_at`, so
//! exponential backoff is paced here, in memory, per `(msg, agent)` key. The
//! persisted state/attempts still advance via `finish_delivery`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;

use mesh_domain::{AgentId, DeliveryState, MsgId};
use mesh_opencode::is_terminal;
use mesh_opencode::DeliveryTarget;
use mesh_store::MsgFilter;

use crate::auth::is_operator;
use crate::state::AppState;

/// Defaults for the OpenCode session (M07 wires env auth; we default here).
const DEFAULT_OPENCODE_PORT: u16 = 4096;
const DEFAULT_USERNAME: &str = "opencode";
const MAX_BATCH: usize = 64;
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// Run the delivery loop until the task is cancelled (on shutdown).
pub async fn run(state: Arc<AppState>) {
    let tick = state.cfg.delivery_tick;
    let max_attempts = state.cfg.delivery_max_attempts.max(1);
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

            let target = DeliveryTarget {
                session_id: agent.session_id.clone(),
                port: DEFAULT_OPENCODE_PORT,
                username: DEFAULT_USERNAME.to_owned(),
                password: None,
                directory: agent.directory.clone(),
            };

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
                    } else if (row.attempts + 1) as u32 >= max_attempts {
                        // Safety bound: past max attempts, dead-letter.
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
                        // Transient: persist retrying, gate retry with backoff.
                        let prev = gate.get(&key).map(|(_, b)| *b).unwrap_or_else(|| {
                            Duration::from_secs(1)
                        });
                        let backoff = (prev * 2).min(MAX_BACKOFF);
                        gate.insert(key.clone(), (Instant::now() + backoff, backoff));
                        let _ = state
                            .store
                            .finish_delivery(
                                &row.message_id,
                                &row.agent_id,
                                DeliveryState::Retrying,
                                Some(&error),
                            )
                            .await;
                    }
                }
            }
        }
    }
}
