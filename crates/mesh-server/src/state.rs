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
    /// Max attempts before dead-lettering (`MESH_DELIVERY_MAX_ATTEMPTS`).
    pub delivery_max_attempts: u32,
    /// Local OpenCode V2 server port (`MESH_OPENCODE_PORT`).
    pub opencode_port: u16,
    /// OpenCode Basic-auth username (`OPENCODE_SERVER_USERNAME`).
    pub opencode_username: String,
    /// OpenCode Basic-auth password (`OPENCODE_SERVER_PASSWORD`); None = no header.
    pub opencode_password: Option<String>,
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
    /// SSE fan-out on every applied message; each connection filters.
    pub broadcast: broadcast::Sender<Envelope>,
    /// Process start instant for `/api/health` uptime.
    pub started_at: Instant,
}
