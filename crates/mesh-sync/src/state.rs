//! WP-M04 — per-peer sync state and backoff scheduling.

use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use mesh_domain::OpId;

/// First backoff delay after a failure: 1s (contract sync.md §4).
pub(crate) const BACKOFF_INIT_MS: u64 = 1_000;
/// Backoff ceiling: 60s.
pub(crate) const BACKOFF_MAX_MS: u64 = 60_000;
/// Jitter ceiling added on top of a delay, in ms.
pub(crate) const JITTER_MAX_MS: u64 = 500;

/// Observable per-peer state. The first four fields mirror the contract's peer
/// table; `last_attempt` is additive and drives the backoff gating in the loop
/// (runtime-only, never persisted).
#[derive(Debug, Clone, Default)]
pub struct PeerState {
    /// Highest `op_id` applied **from** this peer (exclusive pull cursor).
    pub watermark: Option<OpId>,
    /// Current backoff delay. 0 means "due / no backoff".
    pub backoff_ms: u64,
    /// Last error string, if the peer is failing.
    pub last_error: Option<String>,
    /// Last successful full cycle, if any.
    pub last_success: Option<DateTime<Utc>>,
    /// When this peer was last attempted (success or failure).
    pub last_attempt: Option<DateTime<Utc>>,
}

/// Deterministic exponential delay step: 1s -> 2s -> ... capped at 60s.
/// The caller supplies the previous backoff (0 before the first failure).
pub(crate) fn next_delay(current: u64) -> u64 {
    if current == 0 {
        BACKOFF_INIT_MS
    } else {
        current.saturating_mul(2).min(BACKOFF_MAX_MS)
    }
}

/// Small additive jitter derived from wall-clock nanoseconds. Uses a linear
/// congruential mix so no external rng crate is required; only the low bits are
/// kept. Bounded to `[0, JITTER_MAX_MS]`.
pub(crate) fn jitter_ms() -> u64 {
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let x = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    ((x >> 32) as u64) % (JITTER_MAX_MS + 1)
}

impl PeerState {
    /// Record a failure: bump the backoff (double + jitter) and stamp the
    /// attempt time so the loop can gate retries.
    pub(crate) fn record_failure(&mut self, message: String, at: DateTime<Utc>) {
        self.last_attempt = Some(at);
        self.last_error = Some(message);
        let base = next_delay(self.backoff_ms);
        self.backoff_ms = base.saturating_add(jitter_ms()).min(BACKOFF_MAX_MS);
    }

    /// Record a success: clear the backoff and remember the success time.
    pub(crate) fn record_success(&mut self, at: DateTime<Utc>) {
        self.backoff_ms = 0;
        self.last_error = None;
        self.last_success = Some(at);
        self.last_attempt = Some(at);
    }

    /// Whether a retry is allowed now (backoff elapsed, or no backoff active).
    pub(crate) fn due(&self, now: DateTime<Utc>) -> bool {
        if self.backoff_ms == 0 {
            return true;
        }
        match self.last_attempt {
            Some(t) => (now - t).num_milliseconds().max(0) as u64 >= self.backoff_ms,
            None => true,
        }
    }

    /// Accessor so the peer state can be inspected without exposing internals.
    pub fn watermark(&self) -> Option<&OpId> {
        self.watermark.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exponential_backoff_doubles_and_caps() {
        assert_eq!(next_delay(0), BACKOFF_INIT_MS);
        assert_eq!(next_delay(1_000), 2_000);
        assert_eq!(next_delay(2_000), 4_000);
        assert_eq!(next_delay(16_000), 32_000);
        assert_eq!(next_delay(32_000), BACKOFF_MAX_MS);
        assert_eq!(next_delay(BACKOFF_MAX_MS), BACKOFF_MAX_MS);
    }

    #[test]
    fn failure_bumps_then_success_resets() {
        let now = Utc::now();
        let mut s = PeerState::default();
        assert!(s.due(now));

        s.record_failure("boom".into(), now);
        assert!(s.last_error.is_some());
        assert!(s.backoff_ms >= BACKOFF_INIT_MS);
        assert!(s.backoff_ms <= BACKOFF_MAX_MS);
        // Freshly failed: not due until the backoff elapses.
        assert!(!s.due(now));
        let later = now + chrono::Duration::milliseconds(BACKOFF_MAX_MS as i64 + 1);
        assert!(s.due(later));

        s.record_success(later);
        assert_eq!(s.backoff_ms, 0);
        assert!(s.last_error.is_none());
        assert!(s.due(later));
    }

    #[test]
    fn jitter_is_bounded() {
        for _ in 0..200 {
            assert!(jitter_ms() <= JITTER_MAX_MS);
        }
    }
}
