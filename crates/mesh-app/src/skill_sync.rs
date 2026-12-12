//! WP-M11 skill sync: keep the machine's global `agent-mesh` skill current by
//! fetching the skill file from GitHub and comparing its frontmatter
//! `version:` against the installed copy (SK-1..SK-3, docs/impl/WP-M11).

use std::cmp::Ordering;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::Subcommand;

mod worktree;

pub use worktree::{is_inside_worktree, resolve_destination, worktree_root};
#[cfg(test)]
use worktree::is_inside_worktree_with;

/// Dotted-numeric version (`0.2.0`). Missing segments compare as 0, so
/// `0.2 == 0.2.0`; segments compare numerically (`0.10.0 > 0.2.0`).
#[derive(Debug, Clone)]
pub struct Version {
    segments: Vec<u32>,
}

impl Version {
    #[allow(dead_code)]
    pub fn segments(&self) -> &[u32] {
        &self.segments
    }

    /// Parse dotted numerics only; any empty/non-numeric segment is `None`.
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        let mut segments = Vec::new();
        for seg in raw.split('.') {
            let seg = seg.trim();
            if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            segments.push(seg.parse::<u32>().ok()?);
        }
        Some(Self { segments })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: Vec<String> = self.segments.iter().map(u32::to_string).collect();
        write!(f, "{}", parts.join("."))
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Version {}
impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        let len = self.segments.len().max(other.segments.len());
        for i in 0..len {
            let a = self.segments.get(i).copied().unwrap_or(0);
            let b = other.segments.get(i).copied().unwrap_or(0);
            match a.cmp(&b) {
                Ordering::Equal => {}
                ord => return ord,
            }
        }
        Ordering::Equal
    }
}

/// Parse `version:` from the first `---` frontmatter block only. A `version:`
/// line in the body is ignored; absent/malformed/non-numeric → `None`.
pub fn parse_version(content: &str) -> Option<Version> {
    let mut lines = content.lines();
    let first = lines.next()?.trim_start_matches('\u{feff}');
    if first.trim() != "---" {
        return None;
    }
    // Hold the first `version:` parse until the block closes: an
    // unterminated block is not frontmatter, so EOF before `---` => None.
    let mut candidate: Option<Option<Version>> = None;
    for line in lines {
        let line = line.trim();
        if line == "---" || line == "..." {
            return candidate.flatten();
        }
        if candidate.is_none() {
            if let Some(rest) = line.strip_prefix("version:") {
                let value = rest.trim();
                let value = if value.len() >= 2
                    && ((value.starts_with('"') && value.ends_with('"'))
                        || (value.starts_with('\'') && value.ends_with('\'')))
                {
                    value[1..value.len() - 1].trim()
                } else {
                    value
                };
                candidate = Some(Version::parse(value));
            }
        }
    }
    None
}

/// Installed version of the skill file at `path` (`None` if unreadable/absent
/// or its frontmatter version is missing/malformed).
pub fn installed_version(path: &Path) -> Option<Version> {
    let content = std::fs::read_to_string(path).ok()?;
    parse_version(&content)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Update,
    Keep,
    /// Resolved destination is inside a git worktree; never written to
    /// (a symlinked global skill pointing into a checkout must not dirty it).
    SkipWorktree,
}

/// SK-1 (pure): install iff absent, update iff remote is strictly newer.
pub fn decide(installed: Option<Version>, remote: &Version) -> Action {
    match installed {
        None => Action::Install,
        Some(v) if remote > &v => Action::Update,
        Some(_) => Action::Keep,
    }
}

pub const REMOTE_URL: &str =
    "https://raw.githubusercontent.com/Pilser/agent-mesh/main/.opencode/skills/agent-mesh/SKILL.md";

pub fn remote_url() -> &'static str {
    REMOTE_URL
}

/// HTTP client for the GitHub fetch: normal proxy handling, 10s timeout.
pub fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("building HTTP client failed: {e}"))
}

/// GET the remote skill file. Any transport/status/body failure is `Err`.
pub async fn fetch_remote(http: &reqwest::Client) -> Result<String, String> {
    let resp = http
        .get(remote_url())
        .send()
        .await
        .map_err(|e| format!("fetching remote skill failed: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("fetching remote skill returned {status}"));
    }
    resp.text()
        .await
        .map_err(|e| format!("reading remote skill failed: {e}"))
}

/// Fetch with a fresh timeout-bounded client (CLI / serve boot).
pub async fn fetch_remote_default() -> Result<String, String> {
    let http = http_client()?;
    fetch_remote(&http).await
}

/// Global skill candidates (SK-3): OpenCode global always (when a config/home
/// dir is known); claude/agents copies only where the skill already exists.
/// Project-local checkouts are never targets.
pub fn candidate_paths_with(
    xdg_config_home: Option<&str>,
    home: Option<&str>,
    exists: impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let nonempty = |s: Option<&str>| s.filter(|v| !v.trim().is_empty()).map(PathBuf::from);
    if let Some(xdg) = nonempty(xdg_config_home) {
        paths.push(xdg.join("opencode/skills/agent-mesh/SKILL.md"));
    } else if let Some(home_dir) = nonempty(home) {
        paths.push(home_dir.join(".config/opencode/skills/agent-mesh/SKILL.md"));
    }
    if let Some(home_dir) = nonempty(home) {
        for rel in [
            ".claude/skills/agent-mesh/SKILL.md",
            ".agents/skills/agent-mesh/SKILL.md",
        ] {
            let p = home_dir.join(rel);
            if exists(&p) {
                paths.push(p);
            }
        }
    }
    paths
}

/// Real candidate paths from the environment.
pub fn candidate_paths() -> Vec<PathBuf> {
    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    candidate_paths_with(xdg.as_deref(), home.as_deref(), |p| p.exists())
}

/// Write `content` atomically: temp sibling in the same dir, then rename over
/// the destination (SK-2: no partial files). A symlink at `path` is followed
/// to its target so the link itself is preserved (SK-3). Refuses when the
/// resolved destination is inside a git worktree. Mode 0644 on unix.
pub fn atomic_write(path: &Path, content: &str) -> Result<(), String> {
    let dest = resolve_destination(path);
    if let Some(root) = worktree_root(&dest) {
        return Err(format!(
            "refusing to write {}: inside git worktree {} (left untouched)",
            dest.display(),
            root.display()
        ));
    }
    let parent = dest.parent().ok_or_else(|| {
        format!("skill path has no parent directory: {}", dest.display())
    })?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("creating {} failed: {e}", parent.display()))?;
    let tmp = PathBuf::from(format!("{}.tmp-{}", dest.display(), std::process::id()));
    let write = (|| -> Result<(), String> {
        std::fs::write(&tmp, content)
            .map_err(|e| format!("writing {} failed: {e}", tmp.display()))?;
        set_0644(&tmp);
        std::fs::rename(&tmp, &dest)
            .map_err(|e| format!("renaming {} over {} failed: {e}", tmp.display(), dest.display()))
    })();
    if write.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    write
}

#[cfg(unix)]
fn set_0644(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644));
}

#[cfg(not(unix))]
fn set_0644(_path: &Path) {}

#[derive(Debug, Clone)]
pub struct SyncEntry {
    pub path: PathBuf,
    pub action: Action,
    pub from: Option<Version>,
    pub to: Version,
}

#[derive(Debug, Clone)]
pub struct SyncReport {
    pub entries: Vec<SyncEntry>,
    pub error: Option<String>,
}

impl SyncReport {
    fn failed(error: String) -> Self {
        Self {
            entries: Vec::new(),
            error: Some(error),
        }
    }
}

/// One report line per candidate: path, action, installed vs remote version.
pub fn render_lines(report: &SyncReport) -> Vec<String> {
    report
        .entries
        .iter()
        .map(|e| {
            let from = match &e.from {
                Some(v) => v.to_string(),
                None => "absent".to_string(),
            };
            let suffix = format!("installed {from}, remote {}", e.to);
            match e.action {
                Action::Install => format!("{}: install ({suffix})", e.path.display()),
                Action::Update => format!("{}: update ({suffix})", e.path.display()),
                Action::Keep => format!("{}: keep ({suffix})", e.path.display()),
                Action::SkipWorktree => {
                    let resolved = resolve_destination(&e.path);
                    match worktree_root(&resolved) {
                        Some(root) => format!(
                            "{}: skip-worktree (inside git worktree {}; resolved {}; {suffix})",
                            e.path.display(),
                            root.display(),
                            resolved.display()
                        ),
                        None => format!(
                            "{}: skip-worktree (inside a git worktree; {suffix})",
                            e.path.display()
                        ),
                    }
                }
            }
        })
        .collect()
}

/// Fetch once, parse, then (when `write`) apply writes. Fetch/parse failure
/// yields an error report with no writes at all (SK-1/SK-2 by construction).
fn run_inner(
    fetch: &dyn Fn() -> Result<String, String>,
    paths: &[PathBuf],
    write: bool,
) -> SyncReport {
    let content = match fetch() {
        Ok(c) => c,
        Err(e) => return SyncReport::failed(e),
    };
    let Some(remote) = parse_version(&content) else {
        return SyncReport::failed(
            "remote skill has no parseable frontmatter version; not writing".to_string(),
        );
    };
    let mut report = SyncReport {
        entries: Vec::new(),
        error: None,
    };
    for path in paths {
        // Worktree guard first (before decide/write): a candidate (or a
        // symlink target) inside a git checkout is never written to, in
        // write and check mode alike (`--check` reports would-skip).
        let in_worktree = is_inside_worktree(&resolve_destination(path));
        let present = path.exists();
        let installed = if present {
            installed_version(path)
        } else {
            None
        };
        // Present but unparseable (corrupt/locally edited): leave untouched.
        let action = if in_worktree {
            Action::SkipWorktree
        } else if present && installed.is_none() {
            Action::Keep
        } else {
            decide(installed.clone(), &remote)
        };
        if write && matches!(action, Action::Install | Action::Update) {
            if let Err(e) = atomic_write(path, &content) {
                if report.error.is_none() {
                    report.error = Some(format!("{}: {e}", path.display()));
                }
            }
        }
        report.entries.push(SyncEntry {
            path: path.clone(),
            action,
            from: installed,
            to: remote.clone(),
        });
    }
    report
}

/// Sync the real global candidates. `fetch` is injectable for tests.
pub fn run_sync(fetch: &dyn Fn() -> Result<String, String>) -> SyncReport {
    run_inner(fetch, &candidate_paths(), true)
}

/// Sync explicit `paths` (tests).
pub fn run_sync_paths(
    fetch: &dyn Fn() -> Result<String, String>,
    paths: &[PathBuf],
) -> SyncReport {
    run_inner(fetch, paths, true)
}

/// `--check`: report installed vs remote per path, writing nothing.
pub fn run_check(fetch: &dyn Fn() -> Result<String, String>) -> SyncReport {
    run_inner(fetch, &candidate_paths(), false)
}

/// Check explicit `paths` (tests).
#[allow(dead_code)]
pub fn run_check_paths(
    fetch: &dyn Fn() -> Result<String, String>,
    paths: &[PathBuf],
) -> SyncReport {
    run_inner(fetch, paths, false)
}

/// Serve-boot hook (SK-2): detached, timeout-bounded, log-only on failure.
/// Never panics into boot; the next start retries.
pub fn spawn_boot_sync() {
    tokio::spawn(async move {
        let content = match fetch_remote_default().await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(err = %e, "skill sync at boot failed; will retry next start");
                return;
            }
        };
        let joined =
            tokio::task::spawn_blocking(move || {
                let fetch = move || Ok(content.clone());
                run_sync(&fetch)
            })
            .await;
        let report = match joined {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(err = %e, "skill sync at boot failed; will retry next start");
                return;
            }
        };
        if let Some(e) = &report.error {
            tracing::warn!(err = %e, "skill sync at boot reported an error");
        }
        for line in render_lines(&report) {
            tracing::info!("skill sync: {line}");
        }
    });
}

#[derive(Subcommand, Debug)]
pub enum SkillCmd {
    /// Fetch the global agent-mesh skill from GitHub and update it if newer.
    #[command(long_about = "Fetch the global agent-mesh skill (SKILL.md) from GitHub and update\nthe machine's global copies when the remote frontmatter version is\nstrictly newer (SK-1). Also runs automatically, detached and\nlog-only, at `mesh serve` boot unless MESH_SKILL_SYNC=off.\nVersion source is the remote file's own frontmatter `version:`;\nno binary-embedded version is compared. Targets: the OpenCode\nglobal skill dir ($XDG_CONFIG_HOME/opencode/skills/agent-mesh or\n~/.config/opencode/skills/agent-mesh), plus ~/.claude/skills/… and\n~/.agents/skills/… only where that skill already exists (SK-3).\nBinary-local: no --api/--token needed (like `mesh init`). A\npresent-but-unparseable local version is left untouched.\n--check prints installed vs remote per path and writes nothing.\nPrints one report line per path: <path>: install|update|keep|skip-worktree\n(installed <version|absent>, remote <version>). A candidate whose\nresolved (symlink-followed) path is inside a git worktree is reported\nskip-worktree and never written, so sync cannot dirty a checkout.\nFetch/parse failure exits non-zero and writes nothing (SK-2).\n\nExamples:\n  mesh skill sync\n  mesh skill sync --check")]
    Sync {
        /// Report installed vs remote versions without writing.
        #[arg(long, help = "Print installed vs remote per path; write nothing.")]
        check: bool,
    },
}

/// `mesh skill sync [--check]` dispatch. Binary-local (no API client touched).
pub async fn run_cli(cmd: SkillCmd) -> Result<(), crate::AppError> {
    let SkillCmd::Sync { check } = cmd;
    let content = fetch_remote_default().await.map_err(|e| {
        crate::AppError::Msg(format!("skill sync: fetch failed: {e}"))
    })?;
    let fetch = move || Ok(content.clone());
    let report = if check {
        run_check(&fetch)
    } else {
        run_sync(&fetch)
    };
    for line in render_lines(&report) {
        println!("{line}");
    }
    if check {
        println!("check only: no files written");
    }
    if let Some(e) = &report.error {
        return Err(crate::AppError::Msg(format!("skill sync: {e}")));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
