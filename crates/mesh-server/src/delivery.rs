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
//!
//! Delivery receipts notify remote senders on notable transitions; transport
//! failures also trigger a rate-limited best-effort OpenCode service start.

mod autostart;
mod receipt;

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
    let mut last_start: Option<Instant> = None;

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
                    match state
                        .store
                        .finish_delivery(&row.message_id, &row.agent_id, DeliveryState::Admitted, None)
                        .await
                    {
                        Ok(()) => {
                            receipt::maybe_send_receipt(
                                &state,
                                env,
                                &agent,
                                "admitted",
                                row.attempts + 1,
                                None,
                            )
                            .await;
                        }
                        Err(e) => tracing::warn!(err=%e, "finish(admitted) failed"),
                    }
                }
                mesh_opencode::Outcome::Failed { status, error } => {
                    // Transport error (no HTTP status): OpenCode is probably
                    // down. Try a detached `opencode service start` at most
                    // once per 30s unless the operator pinned the port.
                    if status.is_none()
                        && !state.cfg.opencode_port_explicit
                        && autostart::should_attempt_start(last_start, Instant::now())
                    {
                        let now = Instant::now();
                        autostart::maybe_autostart_opencode(&state);
                        last_start = Some(now);
                    }
                    if is_terminal(status) {
                        // 4xx except 408/409/429: terminal, dead-letter.
                        gate.remove(&key);
                        match state
                            .store
                            .finish_delivery(
                                &row.message_id,
                                &row.agent_id,
                                DeliveryState::DeadLettered,
                                Some(&error),
                            )
                            .await
                        {
                            Ok(()) => {
                                receipt::maybe_send_receipt(
                                    &state,
                                    env,
                                    &agent,
                                    "dead-lettered",
                                    row.attempts + 1,
                                    Some(&error),
                                )
                                .await;
                            }
                            Err(e) => tracing::warn!(err=%e, "finish(dead-lettered) failed"),
                        }
                    } else {
                        // Transient: retry forever with capped backoff.
                        // Persist `retrying` + next_at so restarts keep pacing.
                        let first_failure = row.attempts == 0;
                        let prev = gate.get(&key).map(|(_, b)| *b).unwrap_or_else(|| {
                            Duration::from_secs(1)
                        });
                        let backoff = (prev * 2).min(MAX_BACKOFF);
                        gate.insert(key.clone(), (Instant::now() + backoff, backoff));
                        let next_at = Utc::now()
                            + chrono::Duration::from_std(backoff)
                                .unwrap_or_else(|_| chrono::Duration::seconds(1));
                        match state
                            .store
                            .schedule_retry(
                                &row.message_id,
                                &row.agent_id,
                                &error,
                                next_at,
                            )
                            .await
                        {
                            Ok(()) if first_failure => {
                                receipt::maybe_send_receipt(
                                    &state,
                                    env,
                                    &agent,
                                    "retrying",
                                    row.attempts + 1,
                                    Some(&error),
                                )
                                .await;
                            }
                            Ok(()) => {}
                            Err(e) => tracing::warn!(err=%e, "schedule_retry failed"),
                        }
                    }
                }
            }
        }
    }
}
