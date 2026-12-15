//! Live OpenCode service discovery. `opencode serve` publishes the running
//! server's URL and password to `<state>/opencode/service.json`; like
//! OpenCode itself, the state dir is `$XDG_STATE_HOME` when non-empty, else
//! `$HOME/.local/state` (the config/legacy dir is `$XDG_CONFIG_HOME` when
//! non-empty, else `$HOME/.config`). Versioned channel files
//! `service-<channel>.json` in the state dir are later fallbacks.
//!
//! On this machine `XDG_STATE_HOME` is unset, so the path resolves to
//! `/data/home/.local/state/opencode/service.json` (verified to exist).
//!
//! Reading it at delivery/wake/spawn time lets the mesh follow OpenCode across
//! restarts onto a new port/password.
//!
//! Precedence (config.md §3): explicit env (`MESH_OPENCODE_PORT` /
//! `OPENCODE_SERVER_PASSWORD`) > live discovery > boot-resolved config value.

use std::path::{Path, PathBuf};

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

/// Build the ordered candidate paths for live discovery. The state dir comes
/// from `XDG_STATE_HOME` (non-empty) or `$HOME/.local/state`; its `service.json`
/// is first, followed by any `service-*.json` channel files sorted by filename.
/// The config dir (`XDG_CONFIG_HOME` or `$HOME/.config`) is the last fallback.
/// Empty/whitespace env values are ignored. Pure apart from the injected
/// directory lister, so tests need no real filesystem.
pub fn service_paths_with(
    xdg_state: Option<&str>,
    xdg_config: Option<&str>,
    home: Option<&str>,
    list_dir: impl Fn(&Path) -> Vec<PathBuf>,
) -> Vec<PathBuf> {
    fn nonempty(v: &str) -> bool {
        !v.trim().is_empty()
    }
    let home = home.filter(|h| nonempty(h)).map(PathBuf::from);
    let state_base = xdg_state
        .filter(|s| nonempty(s))
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".local").join("state")));

    let mut paths = Vec::new();
    if let Some(base) = state_base {
        let dir = base.join("opencode");
        paths.push(dir.join("service.json"));
        let mut channels: Vec<PathBuf> = list_dir(&dir)
            .into_iter()
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.starts_with("service-") && n.ends_with(".json"))
                    .unwrap_or(false)
            })
            .collect();
        channels.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        paths.extend(channels);
    }

    if let Some(base) = xdg_config
        .filter(|c| nonempty(c))
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".config")))
    {
        paths.push(base.join("opencode").join("service.json"));
    }
    paths
}

fn list_dir_paths(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default()
}

/// Discover the live OpenCode service using OpenCode's own path rule:
/// `$XDG_STATE_HOME/opencode/service.json` (else `$HOME/.local/state/...`),
/// then sorted `service-*.json` channel files in that dir, then
/// `$XDG_CONFIG_HOME/opencode/service.json` (else `$HOME/.config/...`).
pub fn discover_live() -> Option<DiscoveredService> {
    let xdg_state = std::env::var("XDG_STATE_HOME").ok();
    let xdg_config = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    let paths = service_paths_with(
        xdg_state.as_deref(),
        xdg_config.as_deref(),
        home.as_deref(),
        list_dir_paths,
    );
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

    #[test]
    fn xdg_state_home_wins_over_home() {
        let paths = service_paths_with(
            Some("/xdg/state"),
            None,
            Some("/home/u"),
            |_| Vec::new(),
        );
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/xdg/state/opencode/service.json"),
                PathBuf::from("/home/u/.config/opencode/service.json"),
            ]
        );
    }

    #[test]
    fn xdg_config_home_wins_over_home() {
        let paths = service_paths_with(
            Some("/xdg/state"),
            Some("/xdg/config"),
            Some("/home/u"),
            |_| Vec::new(),
        );
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/xdg/state/opencode/service.json"),
                PathBuf::from("/xdg/config/opencode/service.json"),
            ]
        );
    }

    #[test]
    fn no_xdg_falls_back_to_home() {
        let paths = service_paths_with(None, None, Some("/home/u"), |_| Vec::new());
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/home/u/.local/state/opencode/service.json"),
                PathBuf::from("/home/u/.config/opencode/service.json"),
            ]
        );
    }

    #[test]
    fn channel_files_appended_after_service_json_sorted() {
        let paths = service_paths_with(
            Some("/xdg/state"),
            Some("/xdg/config"),
            None,
            |dir: &Path| {
                assert_eq!(dir, Path::new("/xdg/state/opencode"));
                vec![
                    dir.join("service-zeta.json"),
                    dir.join("service.json"),
                    dir.join("service-alpha.json"),
                    dir.join("other.json"),
                    dir.join("service-beta.json"),
                ]
            },
        );
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/xdg/state/opencode/service.json"),
                PathBuf::from("/xdg/state/opencode/service-alpha.json"),
                PathBuf::from("/xdg/state/opencode/service-beta.json"),
                PathBuf::from("/xdg/state/opencode/service-zeta.json"),
                PathBuf::from("/xdg/config/opencode/service.json"),
            ]
        );
    }

    #[test]
    fn empty_env_strings_are_ignored() {
        let paths = service_paths_with(
            Some(""),
            Some("   "),
            Some("/home/u"),
            |_| Vec::new(),
        );
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/home/u/.local/state/opencode/service.json"),
                PathBuf::from("/home/u/.config/opencode/service.json"),
            ]
        );
        // All unusable: no candidates at all, lister never called.
        let paths = service_paths_with(
            Some(" "),
            Some(""),
            None,
            |_| panic!("lister must not run without a state dir"),
        );
        assert!(paths.is_empty());
    }
}
