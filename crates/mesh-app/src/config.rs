//! WP-M07 config: env/path resolution and the four startup refusals
//! (docs/contracts/config.md §7). Pure parsing only; no DB access.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Configuration errors — the startup refusals surface here as one-line reasons.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("config: {0}")]
    Msg(String),
    #[error("IO preparing config: {0}")]
    Io(#[from] std::io::Error),
}

/// Fully-resolved node configuration (config.md defaults). Every field mirrors a
/// line of the config table; not every field is consumed by every mode, so the
/// dead-code lint is relaxed here on purpose.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct MeshConfig {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub identity_path: PathBuf,
    pub peers_path: PathBuf,
    pub local_bind: SocketAddr,
    pub peer_bind: Option<SocketAddr>,
    pub secret: Option<String>,
    pub ui_token: Option<String>,
    pub opencode_port: u16,
    pub opencode_port_explicit: bool,
    pub opencode_username: String,
    pub opencode_password: Option<String>,
    pub opencode_password_explicit: bool,
    pub opencode_bin: Option<String>,
    pub sync_tick: Duration,
    pub delivery_tick: Duration,
    pub log_level: String,
    // Wake policy (CR-002 A): node-policy, never sender-set.
    pub wake_enabled: bool,
    pub wake_only_from: Vec<String>,
    pub wake_classes: Vec<String>,
    pub wake_max_concurrent: u32,
    pub wake_cooldown: Duration,
    // Interrupt policy (CR-002 B).
    pub interrupt_only_from: Vec<String>,
    pub interrupt_require_reason: bool,
    // Spawn policy (WP-M10, SP-2): node-policy, default on.
    pub spawn_enabled: bool,
    pub spawn_only_from: Vec<String>,
    pub spawn_max_concurrent: u32,
    // Skill sync (WP-M11): automatic serve-boot check, default on.
    pub skill_sync_enabled: bool,
}

const DEFAULT_LOCAL_BIND: &str = "127.0.0.1:4097";
const DEFAULT_PEER_BIND: &str = "0.0.0.0:4098";
const DEFAULT_OPENCODE_PORT: u16 = 4096;

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

/// Pull the whole config from the environment (C-3: no var outside config.md).
pub fn load() -> Result<MeshConfig, ConfigError> {
    let xdg = env("XDG_DATA_HOME");
    let home = env("HOME");
    // config.md §1: MESH_DATA_DIR wins; otherwise XDG/HOME default.
    let data_dir = match env("MESH_DATA_DIR").filter(|v| !v.trim().is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => data_dir(xdg.as_deref(), home.as_deref()),
    };

    let db_path = path_env("MESH_DB_PATH", data_dir.join("mesh.db"));
    let identity_path = path_env("MESH_IDENTITY_PATH", data_dir.join("node_identity.json"));
    let peers_path = path_env("MESH_PEERS_PATH", data_dir.join("peers.json"));

    let secret = secret(env("MESH_SECRET"))?;
    let peer_bind = match &secret {
        Some(_) => Some(parse_addr(
            env("MESH_PEER_BIND"),
            DEFAULT_PEER_BIND,
            "MESH_PEER_BIND",
        )?),
        None => None, // C-1: no secret => no peer listener
    };

    let local_bind = parse_local_bind(env("MESH_LOCAL_BIND"), allow_public_local())?;

    // OpenCode discovery: the running `opencode serve` writes its live URL and
    // password to ~/.local/state/opencode/service.json (and ~/.config/opencode/
    // service.json). Prefer that over a hardcoded port so the mesh follows the
    // server across restarts. Explicit env vars still win.
    let discovered = discover_opencode();
    let opencode_port_env = env("MESH_OPENCODE_PORT");
    let opencode_port_explicit = opencode_port_env.is_some();
    let opencode_port = match opencode_port_env {
        Some(v) => parse_num(&v, "MESH_OPENCODE_PORT")?,
        None => discovered
            .as_ref()
            .and_then(|d| d.port)
            .unwrap_or(DEFAULT_OPENCODE_PORT),
    };
    let opencode_username =
        env("OPENCODE_SERVER_USERNAME").unwrap_or_else(|| "opencode".to_owned());
    let opencode_password_env = env("OPENCODE_SERVER_PASSWORD").filter(|p| !p.trim().is_empty());
    let opencode_password_explicit = opencode_password_env.is_some();
    let opencode_password =
        opencode_password_env.or_else(|| discovered.and_then(|d| d.password));
    // Explicit headless-run binary; unset/blank = auto-resolve in wake.rs.
    let opencode_bin = opencode_bin_env(env("MESH_OPENCODE_BIN"));
    let sync_tick = duration_env("MESH_SYNC_TICK", Duration::from_secs(15))?;
    let delivery_tick = duration_env("MESH_DELIVERY_TICK", Duration::from_secs(2))?;

    // CR-002 A: wake policy.
    let wake_enabled = bool_env("MESH_WAKE_ENABLED", true)?;
    let wake_only_from = list_env("MESH_WAKE_ONLY_FROM", Vec::new());
    let wake_classes = list_env("MESH_WAKE_CLASSES", vec!["dm".to_string()]);
    let wake_max_concurrent = env("MESH_WAKE_MAX_CONCURRENT")
        .map(|v| parse_num(&v, "MESH_WAKE_MAX_CONCURRENT"))
        .transpose()?
        .unwrap_or(2);
    let wake_cooldown = duration_env("MESH_WAKE_COOLDOWN", Duration::from_secs(30))?;
    // CR-002 B: interrupt policy.
    let interrupt_only_from = list_env("MESH_INTERRUPT_ONLY_FROM", Vec::new());
    let interrupt_require_reason = bool_env("MESH_INTERRUPT_REQUIRE_REASON", false)?;
    // WP-M10: spawn policy (SP-2), parsed like the wake ones.
    let spawn_enabled = bool_env("MESH_SPAWN_ENABLED", true)?;
    let spawn_only_from = list_env("MESH_SPAWN_ONLY_FROM", Vec::new());
    let spawn_max_concurrent = env("MESH_SPAWN_MAX_CONCURRENT")
        .map(|v| parse_num(&v, "MESH_SPAWN_MAX_CONCURRENT"))
        .transpose()?
        .unwrap_or(2);
    // WP-M11: skill sync opt-out. Not a strict bool: only `off`
    // (case-insensitive) disables; anything else (incl. unset) is on.
    let skill_sync_enabled = skill_sync_enabled(env("MESH_SKILL_SYNC"));

    Ok(MeshConfig {
        data_dir,
        db_path,
        identity_path,
        peers_path,
        local_bind,
        peer_bind,
        secret,
        ui_token: env("MESH_UI_TOKEN"),
        opencode_port,
        opencode_port_explicit,
        opencode_username,
        opencode_password,
        opencode_password_explicit,
        opencode_bin,
        sync_tick,
        delivery_tick,
        log_level: env("MESH_LOG_LEVEL").unwrap_or_else(|| "info".into()),
        wake_enabled,
        wake_only_from,
        wake_classes,
        wake_max_concurrent,
        wake_cooldown,
        interrupt_only_from,
        interrupt_require_reason,
        spawn_enabled,
        spawn_only_from,
        spawn_max_concurrent,
        skill_sync_enabled,
    })
}

fn data_dir(xdg: Option<&str>, home: Option<&str>) -> PathBuf {
    if let Some(x) = xdg.filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(x).join("agent-mesh");
    }
    home.map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".local/share/agent-mesh")
}

fn path_env(key: &str, default: PathBuf) -> PathBuf {
    env(key).map(PathBuf::from).unwrap_or(default)
}

/// What we can learn from a running `opencode serve`.
#[derive(Debug, Default, Clone)]
struct OpenCodeService {
    port: Option<u16>,
    password: Option<String>,
}

/// Read the live OpenCode service descriptor. `opencode serve` writes
/// `~/.local/state/opencode/service.json` (and `~/.config/opencode/service.json`)
/// with `{ "url": "http://127.0.0.1:<port>", "password": "…" }`. We parse the
/// port from `url` and take the password. Any miss is `None` — never fatal.
fn discover_opencode() -> Option<OpenCodeService> {
    let home = env("HOME")?;
    let candidates = [
        PathBuf::from(&home).join(".local/state/opencode/service.json"),
        PathBuf::from(&home).join(".config/opencode/service.json"),
    ];
    for path in candidates {
        let Ok(text) = std::fs::read_to_string(&path) else {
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
            return Some(OpenCodeService { port, password });
        }
    }
    None
}

/// C-3 refusal #3: `MESH_SECRET` set-but-empty after trim is a typo, not a
/// disable. Unset => `None` (single-node mode).
fn secret(raw: Option<String>) -> Result<Option<String>, ConfigError> {
    match raw {
        None => Ok(None),
        Some(s) => {
            let t = s.trim();
            if t.is_empty() {
                Err(ConfigError::Msg(
                    "MESH_SECRET is set but empty after trim".into(),
                ))
            } else {
                Ok(Some(t.to_string()))
            }
        }
    }
}

fn allow_public_local() -> bool {
    env("MESH_ALLOW_PUBLIC_LOCAL").as_deref() == Some("1")
}

/// Refusal #2: the local bind must be loopback unless explicitly opted in.
fn parse_local_bind(raw: Option<String>, allow_public: bool) -> Result<SocketAddr, ConfigError> {
    let addr = parse_addr(raw, DEFAULT_LOCAL_BIND, "MESH_LOCAL_BIND")?;
    if !allow_public && !addr.ip().is_loopback() {
        return Err(ConfigError::Msg(format!(
            "MESH_LOCAL_BIND {addr} is not loopback; set MESH_ALLOW_PUBLIC_LOCAL=1 to allow"
        )));
    }
    Ok(addr)
}

fn parse_addr(raw: Option<String>, default: &str, what: &str) -> Result<SocketAddr, ConfigError> {
    let s = raw
        .unwrap_or_else(|| default.to_string())
        .trim()
        .to_string();
    s.parse::<SocketAddr>()
        .map_err(|_| ConfigError::Msg(format!("{what} has invalid socket address: {s}")))
}

fn parse_num<T: std::str::FromStr>(raw: &str, what: &str) -> Result<T, ConfigError> {
    raw.trim()
        .parse::<T>()
        .map_err(|_| ConfigError::Msg(format!("{what} has invalid number: {raw}")))
}

fn duration_env(key: &str, default: Duration) -> Result<Duration, ConfigError> {
    match env(key) {
        None => Ok(default),
        Some(v) => parse_duration(&v)
            .ok_or_else(|| ConfigError::Msg(format!("{key} has invalid duration: {v}"))),
    }
}

fn parse_duration(s: &str) -> Option<Duration> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (num, unit) = match s.chars().last() {
        Some('s') => (&s[..s.len() - 1], 1u64),
        Some('m') => (&s[..s.len() - 1], 60u64),
        Some('h') => (&s[..s.len() - 1], 3600u64),
        Some('d') => (&s[..s.len() - 1], 86400u64),
        _ => (s, 1u64),
    };
    let n: u64 = num.trim().parse().ok()?;
    Some(Duration::from_secs(n.saturating_mul(unit)))
}

/// Strict boolean parse (CR-002): only `true`/`false`/`1`/`0` are accepted;
/// anything else is a typed ConfigError, never silently coerced.
fn parse_bool(raw: &str, what: &str) -> Result<bool, ConfigError> {
    match raw.trim() {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(ConfigError::Msg(format!(
            "{what} has invalid boolean: {raw}"
        ))),
    }
}

fn bool_env(key: &str, default: bool) -> Result<bool, ConfigError> {
    match env(key) {
        None => Ok(default),
        Some(v) => parse_bool(&v, key),
    }
}

/// Comma-separated list, entries trimmed, empties dropped. An empty string is
/// an empty list (meaning depends on the allow-list: any registered agent for
/// wake/spawn; nobody but the operator for interrupt).
fn parse_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(str::to_owned)
        .collect()
}

/// WP-M11 opt-out: disabled iff the value is `off` ignoring case/space.
fn skill_sync_enabled(raw: Option<String>) -> bool {
    match raw {
        None => true,
        Some(v) => !v.trim().eq_ignore_ascii_case("off"),
    }
}

/// `MESH_OPENCODE_BIN`: trimmed; unset or blank-after-trim is `None`
/// (auto-resolve in `mesh-server` wake: `~/.opencode/bin/opencode` if
/// executable, else bare `opencode` on PATH).
fn opencode_bin_env(raw: Option<String>) -> Option<String> {
    raw.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

fn list_env(key: &str, default: Vec<String>) -> Vec<String> {
    match env(key) {
        None => default,
        Some(v) => parse_list(&v),
    }
}

/// C-2: the data dir must be 0700 or startup fails. Tighten when possible.
#[cfg(unix)]
pub fn ensure_data_dir_mode(dir: &Path) -> Result<(), ConfigError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir)?;
    let mode = std::fs::metadata(dir)?.permissions().mode();
    const WANT: u32 = 0o700;
    if mode & 0o777 != WANT {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(WANT))?;
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn ensure_data_dir_mode(dir: &Path) -> Result<(), ConfigError> {
    std::fs::create_dir_all(dir)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // invariant: C-3 — secret unset => single-node; set-but-empty after trim fails.
    #[test]
    fn secret_unset_is_single_node() {
        assert!(secret(None).unwrap().is_none());
        assert_eq!(secret(Some(" ab ".into())).unwrap().as_deref(), Some("ab"));
        assert!(secret(Some("   ".into())).is_err());
        assert!(secret(Some("".into())).is_err());
    }

    // invariant: refusal #2 — non-loopback local bind refused unless opted in.
    #[test]
    fn non_loopback_local_bind_refused() {
        assert!(parse_local_bind(Some("0.0.0.0:4097".into()), false).is_err());
        assert!(parse_local_bind(Some("0.0.0.0:4097".into()), true).is_ok());
        assert!(parse_local_bind(Some("127.0.0.1:4097".into()), false).is_ok());
    }

    // invariant: C-2 — a 0777 data dir is tightened to 0700.
    #[cfg(unix)]
    #[test]
    fn data_dir_tightened() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mesh-config-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        ensure_data_dir_mode(&dir).unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duration_parsing() {
        assert_eq!(parse_duration("15s"), Some(Duration::from_secs(15)));
        assert_eq!(parse_duration("2m"), Some(Duration::from_secs(120)));
        assert_eq!(parse_duration("1h"), Some(Duration::from_secs(3600)));
        assert_eq!(parse_duration("0"), Some(Duration::ZERO));
        assert_eq!(parse_duration("x"), None);
    }

    // CR-002: strict bool — true/false/1/0 accepted, everything else is a
    // typed ConfigError.
    #[test]
    fn bool_parsing_is_strict() {
        assert!(parse_bool("true", "K").unwrap());
        assert!(parse_bool("1", "K").unwrap());
        assert!(!parse_bool("false", "K").unwrap());
        assert!(!parse_bool("0", "K").unwrap());
        assert!(parse_bool("yes", "K").is_err());
        assert!(parse_bool("TRUE", "K").is_err());
        assert!(parse_bool("", "K").is_err());
        assert!(parse_bool("on", "K").is_err());
    }

    // WP-M11: skill sync — default on; only `off` (any case) disables.
    #[test]
    fn skill_sync_opt_out_is_off_only() {
        assert!(skill_sync_enabled(None));
        assert!(!skill_sync_enabled(Some("off".into())));
        assert!(!skill_sync_enabled(Some(" OFF ".into())));
        assert!(!skill_sync_enabled(Some("Off".into())));
        assert!(skill_sync_enabled(Some("on".into())));
        assert!(skill_sync_enabled(Some("false".into())));
        assert!(skill_sync_enabled(Some("".into())));
    }

    #[test]
    fn opencode_bin_env_trims_and_treats_blank_as_unset() {
        assert_eq!(opencode_bin_env(None), None);
        assert_eq!(opencode_bin_env(Some("".into())), None);
        assert_eq!(opencode_bin_env(Some("   ".into())), None);
        assert_eq!(
            opencode_bin_env(Some("  /opt/opencode  ".into())),
            Some("/opt/opencode".into())
        );
    }

    // CR-002: list parse — trims, drops empties; empty/blank -> empty list.
    #[test]
    fn list_parsing_trims_and_drops_empties() {
        assert_eq!(parse_list(""), Vec::<String>::new());
        assert_eq!(parse_list("   "), Vec::<String>::new());
        let ab: Vec<String> = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        assert_eq!(parse_list("a,b,c"), ab);
        assert_eq!(parse_list(" a , b ,c "), ab);
        let ab2: Vec<String> = vec!["a".to_string(), "b".to_string()];
        assert_eq!(parse_list("a,,b"), ab2);
        assert_eq!(parse_list("dm"), vec!["dm".to_string()]);
    }
}
