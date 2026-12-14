//! CR-002 — the headless runner. `WakeManager` owns the node-policy gates
//! for **wake** (spawn a detached `opencode run --auto` in the target's
//! directory) and relays **interrupt** to the OpenCode client. All policy
//! lives in `ServerConfig` (node policy, never sender-set); the manager never
//! touches the store, so routes resolve profiles and pass them in.
//!
//! Invariants enforced here: W-1 (sender+class policy before any run),
//! W-2 (run executes in the target's directory via `current_dir`), W-3 (at
//! most `wake_max_concurrent` simultaneous runs; excess is `Skipped`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mesh_domain::{AgentId, AgentProfile};
use mesh_opencode::{DeliveryClient, DeliveryTarget, Outcome};

use crate::auth::is_operator;
use crate::state::ServerConfig;

/// Result of trying to start a wake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeDecision {
    /// The run was spawned.
    Started,
    /// The run was refused for a policy reason.
    Skipped(&'static str),
}

/// The node-policy headless runner.
pub struct WakeManager {
    cfg: ServerConfig,
    /// Client used for interrupts (separate instance; `DeliveryClient` is not
    /// `Clone`, and this manager is independent of `AppState.client`).
    client: DeliveryClient,
    /// Live wakes on this node (W-3 gate).
    active: Arc<AtomicUsize>,
    /// Last start time per target (cooldown gate).
    last_run: Mutex<HashMap<AgentId, Instant>>,
}

impl WakeManager {
    pub fn new(cfg: ServerConfig) -> Self {
        Self {
            cfg,
            client: DeliveryClient::new(),
            active: Arc::new(AtomicUsize::new(0)),
            last_run: Mutex::new(HashMap::new()),
        }
    }

    /// Try to start a wake for `target`, requested by `requested_by`. Policy
    /// gating first (W-1/W-3/cooldown), then increment counters and spawn the
    /// detached run (W-2).
    pub fn try_start(&self, target: &AgentProfile, requested_by: &AgentId) -> WakeDecision {
        self.try_start_with(target, requested_by, None)
    }

    /// Like [`try_start`] but carries `prompt` into the headless run.
    pub fn try_start_with(
        &self,
        target: &AgentProfile,
        requested_by: &AgentId,
        prompt: Option<&str>,
    ) -> WakeDecision {
        match self.decide(target, requested_by) {
            WakeDecision::Started => {
                let dir = run_directory(target).expect("decide ensured a directory");
                self.active.fetch_add(1, Ordering::SeqCst);
                if let Ok(mut m) = self.last_run.lock() {
                    m.insert(target.agent_id.clone(), Instant::now());
                }
                self.spawn_run(target, &dir, prompt);
                WakeDecision::Started
            }
            d => d,
        }
    }

    /// WP-M10 (SP-2): whether a spawn bootstrap run may start, by the spawn
    /// cap alone. The caller checks this *before* creating a session; the
    /// wake gates (enabled/cooldown/class) do not apply to spawn.
    pub fn spawn_slot_available(&self) -> bool {
        self.active.load(Ordering::SeqCst) < self.cfg.spawn_max_concurrent
    }

    /// WP-M10: start the bootstrap run for a freshly spawned agent. Like the
    /// `Started` arm of [`try_start_with`] (count, last-run, spawn) but
    /// without the wake enabled/max/cooldown gates — spawn policy and the
    /// slot check are the caller's job (`spawn_slot_available`).
    pub fn start_prompt(&self, target: &AgentProfile, prompt: &str) -> WakeDecision {
        let Some(dir) = run_directory(target) else {
            return WakeDecision::Skipped("no directory");
        };
        self.active.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut m) = self.last_run.lock() {
            m.insert(target.agent_id.clone(), Instant::now());
        }
        self.spawn_run(target, &dir, Some(prompt));
        WakeDecision::Started
    }

    /// The pure decision function — unit-tested, no side effects.
    fn decide(&self, target: &AgentProfile, requested_by: &AgentId) -> WakeDecision {
        if !self.cfg.wake_enabled {
            return WakeDecision::Skipped("wake disabled");
        }
        // W-1 is enforced by the route with a tolerant allow-list (agent_id,
        // session id, or username). `decide` only has the agent_id, so it must
        // not re-check and reject a legitimate session-id/username entry.
        if run_directory(target).is_none() {
            return WakeDecision::Skipped("no directory");
        }
        if self.active.load(Ordering::SeqCst) >= self.cfg.wake_max_concurrent {
            return WakeDecision::Skipped("max concurrent");
        }
        if let Ok(m) = self.last_run.lock() {
            if let Some(last) = m.get(&target.agent_id) {
                let cool = Duration::from_secs(self.cfg.wake_cooldown);
                if last.elapsed() < cool {
                    return WakeDecision::Skipped("cooldown");
                }
            }
        }
        WakeDecision::Started
    }

    /// W-1: the sender must be the operator or in the allow-list. An empty
    /// allow-list allows any registered agent. Entries may be an agent_id,
    /// a session id, or a username — whichever the operator wrote.
    fn sender_allowed(&self, requested_by: &AgentId) -> bool {
        if is_operator(requested_by) {
            return true;
        }
        let list = &self.cfg.wake_only_from;
        if list.is_empty() {
            return true;
        }
        list.iter().any(|id| id == requested_by.as_str())
    }

    /// Whether the resolved sender may wake; used by the route. `None` =
    /// operator (always allowed); an empty allow-list allows any registered
    /// agent (`Some` profile).
    pub fn requester_allowed(&self, requester: Option<&mesh_domain::AgentProfile>) -> bool {
        match requester {
            None => true,
            Some(a) => {
                let list = &self.cfg.wake_only_from;
                if list.is_empty() {
                    return true;
                }
                list.iter()
                    .any(|e| e == a.agent_id.as_str() || e == &a.session_id || e == &a.username)
            }
        }
    }

    /// Spawn `opencode run --auto -s <session>` in the target's directory with
    /// plain output discarded. Releases the W-3 slot on exit.
    fn spawn_run(&self, agent: &AgentProfile, dir: &str, prompt: Option<&str>) {
        let session_id = agent.session_id.clone();
        let dir = dir.to_owned();
        let prompt = prompt.map(str::to_owned);
        let active = Arc::clone(&self.active);
        let home = std::env::var("HOME").ok();
        let bin = resolve_opencode_bin(&self.cfg.opencode_bin, home.as_deref(), is_executable_file);
        tracing::debug!(bin = %bin, session = %session_id, "spawning headless opencode run");
        tokio::spawn(async move {
            let mut cmd = tokio::process::Command::new(&bin);
            cmd.args(["run", "--auto", "-s", &session_id]);
            if let Some(p) = &prompt {
                cmd.arg(p);
            }
            cmd.current_dir(&dir)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            let _ = cmd.status().await;
            active.fetch_sub(1, Ordering::SeqCst);
        });
    }

    /// Interrupt the target session. The route decides the idle case (I-1);
    /// this thin wrapper builds the `DeliveryTarget` and relays to the OpenCode
    /// client.
    pub async fn interrupt(&self, target: &AgentProfile) -> Outcome {
        let t = self.delivery_target(target);
        self.client.interrupt(&t).await
    }

    /// Build the `DeliveryTarget` for an agent from node config.
    pub fn delivery_target(&self, agent: &AgentProfile) -> DeliveryTarget {
        DeliveryTarget {
            session_id: agent.session_id.clone(),
            port: self.cfg.opencode_port,
            username: self.cfg.opencode_username.clone(),
            password: self.cfg.opencode_password.clone(),
            directory: agent.directory.clone(),
        }
    }
}

/// Resolve the `opencode` binary for a headless run, in order:
///
/// 1. `cfg_value` (from `MESH_OPENCODE_BIN`) when set and non-empty after
///    trim — an empty/whitespace value is treated as unset;
/// 2. `$HOME/.opencode/bin/opencode` when `home` is present (non-empty
///    after trim) and `exists` accepts that candidate;
/// 3. bare `"opencode"` (resolved via `PATH`).
///
/// Pure apart from the injected `exists` probe, so tests need no real fs.
pub(crate) fn resolve_opencode_bin(
    cfg_value: &Option<String>,
    home: Option<&str>,
    exists: impl Fn(&Path) -> bool,
) -> String {
    if let Some(v) = cfg_value {
        let t = v.trim();
        if !t.is_empty() {
            return t.to_owned();
        }
    }
    if let Some(h) = home.map(str::trim).filter(|h| !h.is_empty()) {
        let candidate = PathBuf::from(h)
            .join(".opencode")
            .join("bin")
            .join("opencode");
        if exists(&candidate) {
            return candidate.to_string_lossy().into_owned();
        }
    }
    "opencode".to_owned()
}

/// Real-fs probe for the `~/.opencode/bin/opencode` candidate: the path
/// exists and (on Unix) has at least one execute bit set.
fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match std::fs::metadata(path) {
            Ok(m) => m.is_file() && m.permissions().mode() & 0o111 != 0,
            Err(_) => false,
        }
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// The directory a detached run executes in (W-2): the target's directory,
/// falling back to its repo path; `None` when neither is present → skip with
/// "no directory".
fn run_directory(agent: &AgentProfile) -> Option<String> {
    if !agent.directory.trim().is_empty() {
        return Some(agent.directory.clone());
    }
    if !agent.repo.trim().is_empty() {
        return Some(agent.repo.clone());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use mesh_domain::{AgentStatus, NodeId};

    fn cfg() -> ServerConfig {
        ServerConfig {
            local_bind: "127.0.0.1:4097".parse().unwrap(),
            peer_bind: Some("127.0.0.1:4098".parse().unwrap()),
            secret: Some("s".into()),
            ui_dir: "/nonexistent-ui".into(),
            delivery_tick: Duration::from_secs(3600),
            delivery_max_attempts: 100,
            opencode_port: 4096,
            opencode_username: "opencode".into(),
            opencode_password: None,
            opencode_bin: None,
            wake_enabled: true,
            wake_only_from: vec!["agent_ok".into()],
            wake_classes: vec!["dm".into()],
            wake_max_concurrent: 10,
            wake_cooldown: 0,
            interrupt_only_from: vec![],
            interrupt_require_reason: false,
            spawn_enabled: false,
            spawn_only_from: vec![],
            spawn_max_concurrent: 2,
        }
    }

    fn agent(directory: &str, repo: &str) -> AgentProfile {
        AgentProfile {
            agent_id: AgentId::new("agent_target"),
            agent_key: "k".into(),
            username: "u".into(),
            node_id: NodeId::new("n"),
            session_id: "ses_target".into(),
            directory: directory.into(),
            repo: repo.into(),
            name: "t".into(),
            model: None,
            description: String::new(),
            capabilities: vec![],
            status: AgentStatus::Active,
            last_seen: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    // invariant: W-1 — the route enforces the allow-list with a tolerant match
    // (agent_id OR session_id OR username); an empty list allows any
    // registered agent, and the operator (None) always may.
    #[test]
    fn w1_requester_allowed_matches_any_identifier() {
        let m = WakeManager::new(cfg()); // wake_only_from = ["agent_ok"]
        // Operator (None) always allowed.
        assert!(m.requester_allowed(None));
        // A registered agent matches by agent_id, session_id, or username.
        let mut a = agent("/proj/t", "/repo/t");
        a.agent_id = AgentId::new("agent_ok");
        assert!(m.requester_allowed(Some(&a)));
        a.agent_id = AgentId::new("agent_other");
        a.session_id = "ses_ok".into();
        assert!(!m.requester_allowed(Some(&a)));
        let m2 = WakeManager::new({
            let mut c = cfg();
            c.wake_only_from = vec!["ses_ok".into()];
            c
        });
        assert!(
            m2.requester_allowed(Some(&a)),
            "session id entry must match"
        );
        // Empty list: any registered agent may wake.
        let m3 = WakeManager::new({
            let mut c = cfg();
            c.wake_only_from = vec![];
            c
        });
        assert!(
            m3.requester_allowed(Some(&a)),
            "empty list must allow any registered agent"
        );
        assert!(m3.requester_allowed(None), "operator still always allowed");
    }

    // invariant: W-2 — the run executes in the target's directory, never the
    // sender's cwd; `run_directory` returns the profile directory first,
    // falls back to the repo path, and `None` when both are absent.
    #[test]
    fn w2_run_directory_uses_target_directory() {
        assert_eq!(
            run_directory(&agent("/proj/t", "/repo/t")),
            Some("/proj/t".into())
        );
        assert_eq!(run_directory(&agent("", "/repo/t")), Some("/repo/t".into()));
        assert_eq!(run_directory(&agent("", "")), None);
        let m = WakeManager::new(cfg());
        assert_eq!(
            m.decide(&agent("", ""), &AgentId::new("agent_ok")),
            WakeDecision::Skipped("no directory")
        );
    }

    // invariant: W-3 — at most `max_concurrent` wakes; excess is Skipped.
    #[test]
    fn w3_max_concurrent_rejects_extra_wakes() {
        let mut c = cfg();
        c.wake_max_concurrent = 0;
        let m = WakeManager::new(c);
        assert_eq!(
            m.decide(&agent("/proj/t", ""), &AgentId::new("agent_ok")),
            WakeDecision::Skipped("max concurrent")
        );
    }

    #[test]
    fn cooldown_blocks_repeated_wake() {
        let mut c = cfg();
        c.wake_cooldown = 60;
        let m = WakeManager::new(c);
        let t = agent("/proj/t", "");
        assert_eq!(
            m.decide(&t, &AgentId::new("agent_ok")),
            WakeDecision::Started
        );
        m.last_run
            .lock()
            .unwrap()
            .insert(t.agent_id.clone(), Instant::now());
        assert_eq!(
            m.decide(&t, &AgentId::new("agent_ok")),
            WakeDecision::Skipped("cooldown")
        );
    }

    // Binary resolution: explicit cfg wins over the home candidate, even
    // when the candidate exists; surrounding whitespace is trimmed.
    #[test]
    fn resolve_explicit_cfg_wins() {
        let v = Some("  /opt/custom/opencode  ".into());
        assert_eq!(
            resolve_opencode_bin(&v, Some("/home/u"), |_| true),
            "/opt/custom/opencode"
        );
        assert_eq!(
            resolve_opencode_bin(&Some("my-opencode".into()), None, |_| false),
            "my-opencode"
        );
    }

    #[test]
    fn resolve_home_candidate_when_exists() {
        assert_eq!(
            resolve_opencode_bin(&None, Some("/home/u"), |p: &Path| {
                p == Path::new("/home/u/.opencode/bin/opencode")
            }),
            "/home/u/.opencode/bin/opencode"
        );
    }

    #[test]
    fn resolve_falls_back_to_bare_opencode() {
        // Home present but candidate does not exist.
        assert_eq!(
            resolve_opencode_bin(&None, Some("/home/u"), |_| false),
            "opencode"
        );
        // No home at all.
        assert_eq!(resolve_opencode_bin(&None, None, |_| true), "opencode");
        // Blank home is treated as missing.
        assert_eq!(
            resolve_opencode_bin(&None, Some("  "), |_| true),
            "opencode"
        );
    }

    // Empty/whitespace cfg is treated as unset and falls through.
    #[test]
    fn resolve_empty_cfg_is_unset() {
        assert_eq!(
            resolve_opencode_bin(&Some("".into()), Some("/home/u"), |_| true),
            "/home/u/.opencode/bin/opencode"
        );
        assert_eq!(
            resolve_opencode_bin(&Some("   ".into()), None, |_| true),
            "opencode"
        );
    }
}
