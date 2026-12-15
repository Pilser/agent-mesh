//! Live OpenCode service discovery. `opencode serve` publishes the running
//! server's URL and password to `~/.local/state/opencode/service.json` (and
//! `~/.config/opencode/service.json`). Reading it at delivery/wake/spawn time
//! lets the mesh follow OpenCode across restarts onto a new port/password.
//!
//! Precedence (config.md §3): explicit env (`MESH_OPENCODE_PORT` /
//! `OPENCODE_SERVER_PASSWORD`) > live discovery > boot-resolved config value.

use std::path::PathBuf;

use mesh_opencode::DeliveryTarget;

use crate::state::ServerConfig;

/// What we can learn from a running `opencode serve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredService {
    pub port: Option<u16>,
    pub password: Option<String>,
}

/// Parse the first usable service descriptor from `paths`, in order.
/// Malformed/missing files (or files with neither a valid port nor a
/// non-empty password) are skipped. Never fatal.
pub fn discover_from_paths(paths: &[PathBuf]) -> Option<DiscoveredService> {
    for path in paths {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let port = v
            .get("url")
            .and_then(|u| u.as_str())
            .and_then(|u| u.rsplit(':').next())
            .and_then(|p| p.trim_end_matches('/').parse::<u16>().ok());
        let password = v
            .get("password")
            .and_then(|p| p.as_str())
            .filter(|p| !p.trim().is_empty())
            .map(str::to_owned);
        if port.is_some() || password.is_some() {
            return Some(DiscoveredService { port, password });
        }
    }
    None
}

/// Discover the live OpenCode service from `$HOME` (`~/.local/state/opencode/
/// service.json`, then `~/.config/opencode/service.json`).
pub fn discover_live() -> Option<DiscoveredService> {
    let home = std::env::var("HOME").ok()?;
    let paths = [
        PathBuf::from(&home).join(".local/state/opencode/service.json"),
        PathBuf::from(&home).join(".config/opencode/service.json"),
    ];
    discover_from_paths(&paths)
}

/// Resolve `(port, password)` for the current attempt: explicit config values
/// win, otherwise live discovery, otherwise the boot-resolved config value.
pub fn resolve_opencode(cfg: &ServerConfig) -> (u16, Option<String>) {
    let live = discover_live();
    resolve_with(
        cfg.opencode_port,
        &cfg.opencode_password,
        cfg.opencode_port_explicit,
        cfg.opencode_password_explicit,
        live.as_ref(),
    )
}

/// Pure resolution core, separated from the filesystem for tests.
fn resolve_with(
    boot_port: u16,
    boot_password: &Option<String>,
    port_explicit: bool,
    password_explicit: bool,
    live: Option<&DiscoveredService>,
) -> (u16, Option<String>) {
    let port = if port_explicit {
        boot_port
    } else {
        live.and_then(|d| d.port).unwrap_or(boot_port)
    };
    let password = if password_explicit {
        boot_password.clone()
    } else {
        live.and_then(|d| d.password.clone())
            .or_else(|| boot_password.clone())
    };
    (port, password)
}

/// Build the `DeliveryTarget` for one session using freshly resolved port and
/// password. Callers invoke this per attempt so OpenCode restarts are picked up.
pub fn delivery_target(cfg: &ServerConfig, session_id: &str, directory: &str) -> DeliveryTarget {
    let (port, password) = resolve_opencode(cfg);
    DeliveryTarget {
        session_id: session_id.to_owned(),
        port,
        username: cfg.opencode_username.clone(),
        password,
        directory: directory.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "mesh-opencode-service-{}-{tag}.json",
            std::process::id()
        ));
        p
    }

    #[test]
    fn discovers_first_usable_json_descriptor_new_and_old_shapes() {
        let missing = temp_path("missing");
        let malformed = temp_path("malformed");
        let new_shape = temp_path("new");
        let old_shape = temp_path("old");
        std::fs::write(&malformed, "{ not json").unwrap();
        std::fs::write(
            &new_shape,
            r#"{"url":"http://127.0.0.1:4321/","password":"pw-new"}"#,
        )
        .unwrap();
        std::fs::write(
            &old_shape,
            r#"{"url":"http://127.0.0.1:5555","password":"pw-old"}"#,
        )
        .unwrap();

        let got = discover_from_paths(&[
            missing,
            malformed.clone(),
            new_shape.clone(),
            old_shape.clone(),
        ])
        .expect("first usable descriptor");
        assert_eq!(got.port, Some(4321));
        assert_eq!(got.password.as_deref(), Some("pw-new"));

        // Old shape without trailing slash works when earlier candidates fail.
        let got_old = discover_from_paths(&[malformed.clone(), old_shape.clone()]).unwrap();
        assert_eq!(got_old.port, Some(5555));
        assert_eq!(got_old.password.as_deref(), Some("pw-old"));

        // Blank password is ignored, port still usable.
        std::fs::write(
            &malformed,
            r#"{"url":"http://127.0.0.1:6000","password":"   "}"#,
        )
        .unwrap();
        let got_blank = discover_from_paths(&[malformed.clone()]).unwrap();
        assert_eq!(got_blank.port, Some(6000));
        assert_eq!(got_blank.password, None);

        let _ = std::fs::remove_file(malformed);
        let _ = std::fs::remove_file(new_shape);
        let _ = std::fs::remove_file(old_shape);
    }

    #[test]
    fn resolve_precedence_explicit_over_live_over_boot() {
        let live = DiscoveredService {
            port: Some(5000),
            password: Some("live-pw".into()),
        };
        let boot_pw = Some("boot-pw".to_string());

        // Explicit env wins over both live and boot values.
        assert_eq!(
            resolve_with(4096, &boot_pw, true, true, Some(&live)),
            (4096, Some("boot-pw".into()))
        );
        // Non-explicit follows the live descriptor over boot.
        assert_eq!(
            resolve_with(4096, &boot_pw, false, false, Some(&live)),
            (5000, Some("live-pw".into()))
        );
        // Partial live descriptor keeps boot values where live is absent.
        let port_only = DiscoveredService {
            port: Some(5100),
            password: None,
        };
        assert_eq!(
            resolve_with(4096, &boot_pw, false, false, Some(&port_only)),
            (5100, Some("boot-pw".into()))
        );
        // No live descriptor: boot fallback.
        assert_eq!(
            resolve_with(4096, &boot_pw, false, false, None),
            (4096, Some("boot-pw".into()))
        );
        // Explicit password still wins with non-explicit port following live.
        assert_eq!(
            resolve_with(4096, &boot_pw, false, true, Some(&live)),
            (5000, Some("boot-pw".into()))
        );
    }

    #[test]
    fn missing_file_falls_back_to_boot_values() {
        let missing = temp_path("absent");
        let live = discover_from_paths(&[missing]);
        assert!(live.is_none());
        let boot_pw = Some("boot-pw".to_string());
        assert_eq!(
            resolve_with(4096, &boot_pw, false, false, live.as_ref()),
            (4096, Some("boot-pw".into()))
        );
    }
}
