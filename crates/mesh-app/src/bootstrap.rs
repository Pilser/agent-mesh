//! `mesh init` bootstrap + tracing setup (split out of `main.rs` to keep it
//! under the 500-line cap). `init` is the one allowed pre-serve DB open (C-2).

use mesh_domain::NodeProfile;
use mesh_store::MeshStore;

use crate::config::{self, MeshConfig};
use crate::host;
use crate::AppError;

pub async fn init_cmd() -> Result<(), AppError> {
    let cfg = config::load()?;
    config::ensure_data_dir_mode(&cfg.data_dir)?;
    // Bootstrap: opening the store mints the node identity and an empty DB.
    // This is the one allowed pre-serve open.
    let store = MeshStore::open(&cfg.db_path).await?;
    // WP-M09 (N-2): seed/refresh the local node profile on the same open.
    // Best-effort: a profile write failure must not block bootstrap, so fall
    // back to a purely detected profile for the identity mirror.
    let profile = match host::ensure_node_profile(&store).await {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(err=%e, "node profile ensure failed during init; using detected profile");
            host::local_profile(store.node_id(), None, chrono::Utc::now())
        }
    };
    write_identity(&cfg, &store, &profile).await?;
    println!("{}", store.node_id().as_str());
    Ok(())
}

/// Mirror the DB's node identity into the informational identity file (0600),
/// including the WP-M09 profile fields (`name`/`hostname`/`os_user`).
async fn write_identity(
    cfg: &MeshConfig,
    store: &MeshStore,
    profile: &NodeProfile,
) -> Result<(), AppError> {
    let ident = serde_json::json!({
        "node_id": store.node_id().as_str(),
        "created_at": chrono::Utc::now().to_rfc3339(),
        "name": profile.name,
        "hostname": profile.hostname,
        "os_user": profile.os_user,
    });
    std::fs::write(&cfg.identity_path, serde_json::to_string_pretty(&ident)?)?;
    set_0600(&cfg.identity_path);
    Ok(())
}

#[cfg(unix)]
fn set_0600(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn set_0600(_: &std::path::Path) {}

pub fn init_tracing() {
    let level = std::env::var("MESH_LOG_LEVEL").unwrap_or_else(|_| "info".into());
    let filter = tracing_subscriber::filter::EnvFilter::try_new(&level)
        .unwrap_or_else(|_| tracing_subscriber::filter::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(filter)
        .init();
}
