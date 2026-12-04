//! The local agent session a delivery is handed to.

/// One agent's hosting parameters, resolved by the caller (store/app).
///
/// The host is deliberately absent: every delivery is loopback-only, so the
/// client always dials `127.0.0.1`. There is no per-agent host override.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryTarget {
    /// OpenCode session id; used as one path segment under `/api/session/`.
    pub session_id: String,
    /// Local OpenCode port (`MESH_OPENCODE_PORT`, default 4096).
    pub port: u16,
    /// Basic-auth username (default `opencode`); used only when a password is set.
    pub username: String,
    /// Basic-auth password. `None` or blank-after-trim means no auth header (C-4).
    pub password: Option<String>,
    /// The agent's working directory; carried by the caller, never a URL host.
    pub directory: String,
}
