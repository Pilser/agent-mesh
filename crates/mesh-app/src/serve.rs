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

    // WP-M09 (N-2): seed/refresh the local node profile on this boot's open.
    // Best-effort detection (never blocks boot); ensure_node_profile applies
    // only on an actual change, so a routine restart writes no op churn.
    if let Err(e) = crate::host::ensure_node_profile(&store).await {
        tracing::warn!(err=%e, "node profile ensure failed; continuing");
    }

    // Two clones: the syncer owns one, the server owns the other.
    let secret = cfg.secret.clone().unwrap_or_default();
    let syncer = Arc::new(Syncer::new(store.clone(), secret));

    load_peers(&syncer, &cfg).await;

    // Spawn the per-peer pull loop (detached; lives for the process lifetime).
    let tick = tick_override.unwrap_or(cfg.sync_tick);
    syncer.clone().spawn(tick);

    let client = DeliveryClient::new();
    let server_cfg = build_server_config(&cfg);

    tracing::info!(node = %node_id.as_str(), tick = ?tick, ui_token = cfg.ui_token.is_some(), "mesh node starting");

    let server = Server::new(store, syncer, client, server_cfg);

    // WP-M11 (SK-2): detached skill sync at boot; log-only, never blocks.
    if cfg.skill_sync_enabled {
        crate::skill_sync::spawn_boot_sync();
    }

    tokio::select! {
        r = server.run() => r?,
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("shutdown requested");
        }
    }
    Ok(())
}

/// Map the resolved `MeshConfig` onto the server's `ServerConfig`, including
/// the CR-002 wake/interrupt policy. Kept as a pure function so the mapping is
/// testable without booting a node.
fn build_server_config(cfg: &MeshConfig) -> ServerConfig {
    ServerConfig {
        local_bind: cfg.local_bind,
        peer_bind: cfg.peer_bind,
        secret: cfg.secret.clone(),
        ui_dir: cfg.data_dir.join("ui"),
        delivery_tick: cfg.delivery_tick,
        opencode_port: cfg.opencode_port,
        opencode_port_explicit: cfg.opencode_port_explicit,
        opencode_username: cfg.opencode_username.clone(),
        opencode_password: cfg.opencode_password.clone(),
        opencode_password_explicit: cfg.opencode_password_explicit,
        opencode_bin: cfg.opencode_bin.clone(),
        wake_enabled: cfg.wake_enabled,
        wake_only_from: cfg.wake_only_from.clone(),
        wake_classes: cfg.wake_classes.clone(),
        wake_max_concurrent: cfg.wake_max_concurrent as usize,
        wake_cooldown: cfg.wake_cooldown.as_secs(),
        interrupt_only_from: cfg.interrupt_only_from.clone(),
        interrupt_require_reason: cfg.interrupt_require_reason,
        spawn_enabled: cfg.spawn_enabled,
        spawn_only_from: cfg.spawn_only_from.clone(),
        spawn_max_concurrent: cfg.spawn_max_concurrent as usize,
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::path::PathBuf;

    fn dummy_cfg() -> MeshConfig {
        MeshConfig {
            data_dir: PathBuf::from("/tmp/mesh-test"),
            db_path: PathBuf::from("/tmp/mesh-test/mesh.db"),
            identity_path: PathBuf::from("/tmp/mesh-test/node_identity.json"),
            peers_path: PathBuf::from("/tmp/mesh-test/peers.json"),
            local_bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 4097),
            peer_bind: None,
            secret: None,
            ui_token: None,
            opencode_port: 4096,
            opencode_port_explicit: false,
            opencode_username: "opencode".into(),
            opencode_password: None,
            opencode_password_explicit: false,
            opencode_bin: Some("/opt/opencode".into()),
            sync_tick: Duration::from_secs(15),
            delivery_tick: Duration::from_secs(2),
            log_level: "info".into(),
            wake_enabled: true,
            wake_only_from: vec!["alice".into()],
            wake_classes: vec!["dm".into()],
            wake_max_concurrent: 3,
            wake_cooldown: Duration::from_secs(30),
            interrupt_only_from: vec!["bob".into()],
            interrupt_require_reason: true,
            spawn_enabled: true,
            spawn_only_from: vec!["carol".into()],
            spawn_max_concurrent: 4,
            skill_sync_enabled: true,
        }
    }

    // CR-002: the config's wake/interrupt policy is carried over verbatim to
    // the server config (field names match the server's).
    #[test]
    fn config_maps_wake_and_interrupt_policy_to_server_config() {
        let sc = build_server_config(&dummy_cfg());
        assert!(sc.wake_enabled);
        assert_eq!(sc.wake_only_from, vec!["alice"]);
        assert_eq!(sc.wake_classes, vec!["dm"]);
        assert_eq!(sc.wake_max_concurrent, 3);
        assert_eq!(sc.wake_cooldown, 30);
        assert_eq!(sc.interrupt_only_from, vec!["bob"]);
        assert!(sc.interrupt_require_reason);
        assert!(sc.spawn_enabled);
        assert_eq!(sc.spawn_only_from, vec!["carol"]);
        assert_eq!(sc.spawn_max_concurrent, 4);
        assert_eq!(sc.opencode_bin.as_deref(), Some("/opt/opencode"));
    }
}
