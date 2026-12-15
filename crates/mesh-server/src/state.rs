//! `AppState` and `ServerConfig`: the shared runtime context handed to every
//! route, the delivery worker, and the static-file handler.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mesh_domain::Envelope;
use mesh_opencode::DeliveryClient;
use mesh_store::MeshStore;
use mesh_sync::Syncer;
use tokio::sync::broadcast;

/// Composite server configuration (WP-M05 `ServerConfig` plus behavioural
/// knobs from `config.md` §4).
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Loopback local API (CLI/MCP/UI).
    pub local_bind: SocketAddr,
    /// Peer API address; `None` when `MESH_SECRET` is unset (single-node).
    pub peer_bind: Option<SocketAddr>,
    /// `MESH_SECRET`: bearer shared by all nodes. `None` disables the peer API.
    pub secret: Option<String>,
    /// Directory holding the WP-M06 UI assets (index.html, css, js).
    pub ui_dir: PathBuf,
    /// Delivery worker tick (`MESH_DELIVERY_TICK`).
    pub delivery_tick: Duration,
    /// Local OpenCode V2 server port (`MESH_OPENCODE_PORT`).
    pub opencode_port: u16,
    /// Whether `MESH_OPENCODE_PORT` was set explicitly (wins over live
    /// discovery; otherwise boot/live values are followed).
    pub opencode_port_explicit: bool,
    /// OpenCode Basic-auth username (`OPENCODE_SERVER_USERNAME`).
    pub opencode_username: String,
    /// OpenCode Basic-auth password (`OPENCODE_SERVER_PASSWORD`); None = no header.
    pub opencode_password: Option<String>,
    /// Whether `OPENCODE_SERVER_PASSWORD` was set explicitly (wins over live
    /// discovery; otherwise boot/live values are followed).
    pub opencode_password_explicit: bool,
    /// Explicit `opencode` binary for headless wake/spawn runs
    /// (`MESH_OPENCODE_BIN`); None = auto-resolve
    /// (`~/.opencode/bin/opencode` if executable, else `opencode` on PATH).
    pub opencode_bin: Option<String>,

    // ---- CR-002: node-driven wake and interrupt (node policy, never
    // sender-set). All fields default to the "off" position; the node
    // operator enables them explicitly. ----
    /// Master switch for the wake capability.
    pub wake_enabled: bool,
    /// Allow-list of agent ids/usernames that may request a wake; `[]` =
    /// any registered agent (the operator/UI always may). W-1.
    pub wake_only_from: Vec<String>,
    /// Message classes that auto-wake on delivery (e.g. `["dm"]`).
    pub wake_classes: Vec<String>,
    /// Maximum simultaneous wakes on this node (W-3).
    pub wake_max_concurrent: usize,
    /// Per-target cooldown between wakes, in seconds.
    pub wake_cooldown: u64,
    /// Interrupt allow-list of agent ids/usernames; `[]` = nobody (the
    /// operator/UI always may).
    pub interrupt_only_from: Vec<String>,
    /// Require a `reason` on interrupt requests (422 when missing).
    pub interrupt_require_reason: bool,

    // ---- WP-M10: agent spawn policy (node policy, default on; SP-2). ----
    /// Master switch for the spawn capability on this node.
    pub spawn_enabled: bool,
    /// Creator allow-list (agent_id/session/username); `[]` = any identified
    /// creator.
    pub spawn_only_from: Vec<String>,
    /// Max simultaneous spawn bootstrap runs sharing the wake runner (SP-2).
    pub spawn_max_concurrent: usize,
}

/// Package version surfaced by `/api/health` and `/peer/hello`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Reserved operator identity (`protocol.md` §6). Never minted, never delivered
/// to; read via `/api/replies`.
pub const OPERATOR_AGENT_ID: &str = "agent_operator";

/// Shared, clone-safe runtime state. Routes get an `Arc<AppState>`.
pub struct AppState {
    pub store: MeshStore,
    pub syncer: Arc<Syncer>,
    pub client: DeliveryClient,
    pub cfg: ServerConfig,
    /// CR-002 headless wake/interrupt runner.
    pub wake: Arc<crate::wake::WakeManager>,
    /// SSE fan-out on every applied message; each connection filters.
    pub broadcast: broadcast::Sender<Envelope>,
    /// Process start instant for `/api/health` uptime.
    pub started_at: Instant,
}
