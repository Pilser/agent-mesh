//! WP-M07 `serve`: boot the node — the only mode that opens the DB.

use std::sync::Arc;
use std::time::Duration;

use mesh_domain::NodeId;
use mesh_opencode::DeliveryClient;
use mesh_server::{Server, ServerConfig};
use mesh_store::MeshStore;
use mesh_sync::{Peer, Syncer};

use crate::config::{self, MeshConfig};

/// Start the daemon and run until Ctrl-C.
pub async fn run(cfg: MeshConfig, tick_override: Option<Duration>) -> Result<(), crate::AppError> {
    // C-2: data dir must be 0700.
    config::ensure_data_dir_mode(&cfg.data_dir)?;

    // Refusal #4: a failed migration aborts boot; never start half-migrated.
    let store = MeshStore::open(&cfg.db_path).await?;
    let node_id = store.node_id();

    // Two clones: the syncer owns one, the server owns the other.
    let secret = cfg.secret.clone().unwrap_or_default();
    let syncer = Arc::new(Syncer::new(store.clone(), secret));

    load_peers(&syncer, &cfg).await;

    // Spawn the per-peer pull loop (detached; lives for the process lifetime).
    let tick = tick_override.unwrap_or(cfg.sync_tick);
    syncer.clone().spawn(tick);

    let client = DeliveryClient::new();
    let server_cfg = ServerConfig {
        local_bind: cfg.local_bind,
        peer_bind: cfg.peer_bind,
        secret: cfg.secret.clone(),
        ui_dir: cfg.data_dir.join("ui"),
        delivery_tick: cfg.delivery_tick,
        delivery_max_attempts: cfg.delivery_max_attempts,
        opencode_port: cfg.opencode_port,
        opencode_username: cfg.opencode_username,
        opencode_password: cfg.opencode_password,
    };

    tracing::info!(node = %node_id.as_str(), tick = ?tick, ui_token = cfg.ui_token.is_some(), "mesh node starting");

    let server = Server::new(store, syncer, client, server_cfg);
    tokio::select! {
        r = server.run() => r?,
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("shutdown requested");
        }
    }
    Ok(())
}

/// Load the peer table from MESH_PEERS_PATH if present (mode 0600). Malformed
/// files are logged and skipped rather than blocking boot.
async fn load_peers(syncer: &Arc<Syncer>, cfg: &MeshConfig) {
    let path = &cfg.peers_path;
    if !path.exists() {
        return;
    }
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(err=%e, path=?path, "could not read peers file; skipping");
            return;
        }
    };
    let peers: Vec<PeerFile> = match serde_json::from_str(&text) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(err=%e, path=?path, "malformed peers file; skipping");
            return;
        }
    };
    for p in peers {
        tracing::info!(peer = %p.node_id, addr = %p.addr, "loaded peer");
        let peer = Peer {
            node_id: NodeId::new(p.node_id),
            addr: p.addr,
            enabled: true,
        };
        syncer.add_peer(peer).await;
    }
}

#[derive(serde::Deserialize)]
struct PeerFile {
    node_id: String,
    addr: String,
}
