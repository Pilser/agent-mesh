//! Result of one delivery attempt. No retry policy lives here.

/// A typed outcome for a single POST. `Failed` keeps the HTTP status when there
/// was one so the caller can apply backoff / dead-letter policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Any 2xx from the local OpenCode server (D-3). Body is never inspected.
    Admitted {
        /// The HTTP status that was admitted.
        status: u16,
    },
    /// Non-2xx status, or a transport/client error (status may be absent).
    Failed {
        /// `Some` when a response arrived, `None` for transport errors.
        status: Option<u16>,
        /// Human-readable cause; never parsed by the caller.
        error: String,
    },
}

impl Outcome {
    /// The response status, if one was seen.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Admitted { status } => Some(*status),
            Self::Failed { status, .. } => *status,
        }
    }
}

/// Terminal means "stop retrying": 4xx except 408 (timeout), 409 (busy) and
/// 429 (throttled).
///
/// OpenCode answers `409 SessionBusyErrorEncoded` when a prompt conflicts with
/// a turn already running in the session; that is transient, not a dead letter.
///
/// `None` (transport error) and all 5xx are non-terminal, so the worker retries.
pub fn is_terminal(status: Option<u16>) -> bool {
    matches!(
        status,
        Some(code)
            if (400..=499).contains(&code)
                && code != 408
                && code != 409
                && code != 429
    )
}
