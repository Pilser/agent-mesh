//! Best-effort OpenCode background service auto-start. When a delivery fails
//! at the transport layer (connection refused/timeout), OpenCode is likely
//! not running; spawn `<opencode-bin> service start` detached so the next
//! backed-off retry discovers the fresh port/password from `service.json`.
//! Rate-limited by the caller and skipped when `MESH_OPENCODE_PORT` is pinned.

use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::state::AppState;

/// Minimum spacing between auto-start attempts.
pub(crate) const AUTOSTART_MIN_INTERVAL: Duration = Duration::from_secs(30);

/// Whether an auto-start attempt is allowed at `now` given `last` attempt.
/// Pure; unit-tested.
pub(crate) fn should_attempt_start(last: Option<Instant>, now: Instant) -> bool {
    match last {
        None => true,
        Some(t) => now.saturating_duration_since(t) >= AUTOSTART_MIN_INTERVAL,
    }
}

/// Spawn a detached `opencode service start` task. Returns true when an
/// attempt was spawned. Never blocks the delivery loop and never panics.
pub(crate) fn maybe_autostart_opencode(state: &Arc<AppState>) -> bool {
    if state.cfg.opencode_port_explicit {
        tracing::debug!("skipping OpenCode auto-start: MESH_OPENCODE_PORT is pinned");
        return false;
    }
    let home = std::env::var("HOME").ok();
    let bin = crate::wake::resolve_opencode_bin(
        &state.cfg.opencode_bin,
        home.as_deref(),
        crate::wake::is_executable_file,
    );
    tracing::info!(bin = %bin, "attempting OpenCode background service auto-start");
    tokio::spawn(async move {
        let mut cmd = tokio::process::Command::new(&bin);
        cmd.args(["service", "start"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match cmd.status().await {
            Ok(status) => tracing::debug!(bin = %bin, ?status, "OpenCode service start exited"),
            Err(e) => tracing::debug!(bin = %bin, err = %e, "OpenCode service start spawn failed"),
        }
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_attempt_is_allowed() {
        let now = Instant::now();
        assert!(should_attempt_start(None, now));
    }

    #[test]
    fn rate_limit_is_at_least_30s() {
        let base = Instant::now();
        assert!(!should_attempt_start(
            Some(base),
            base + Duration::from_secs(29)
        ));
        assert!(should_attempt_start(Some(base), base + AUTOSTART_MIN_INTERVAL));
        assert!(should_attempt_start(
            Some(base),
            base + Duration::from_secs(31)
        ));
    }
}
