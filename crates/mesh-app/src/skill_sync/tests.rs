use super::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

// invariant: SK-1 — frontmatter parse rules.
fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut d = std::env::temp_dir();
    d.push(format!("mesh-skill-sync-test-{tag}-{}-{}", std::process::id(), n));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn skill(version: &str) -> String {
    format!("---\nname: agent-mesh\nversion: {version}\n---\n# skill\n")
}

#[test]
fn parse_version_present_and_quoted() {
    assert_eq!(parse_version(&skill("0.2.0")).unwrap().to_string(), "0.2.0");
    assert_eq!(parse_version(&skill("\"0.10.1\"")).unwrap().segments(), [0, 10, 1]);
    assert_eq!(parse_version(&skill("'1'")).unwrap().segments(), [1]);
    assert_eq!(parse_version(&skill(" 0.3 ")).unwrap().segments(), [0, 3]);
}

#[test]
fn parse_version_absent_malformed_and_body_ignored() {
    assert!(parse_version("---\nname: x\n---\nversion: 1.2.3\n").is_none());
    assert!(parse_version("# no frontmatter\nversion: 1.2.3\n").is_none());
    assert!(parse_version(&skill("0.2.x")).is_none());
    assert!(parse_version(&skill("")).is_none());
    assert!(parse_version(&skill("v1.2")).is_none());
    assert!(parse_version("---\nname: x\nversion: 1.0\n").is_none());
}

// invariant: SK-1 — numeric dotted compare, missing segments are 0.
#[test]
fn version_cmp_numeric_with_zero_padding() {
    assert_eq!(Version::parse("0.2").unwrap(), Version::parse("0.2.0").unwrap());
    assert!(Version::parse("0.10.0").unwrap() > Version::parse("0.2.0").unwrap());
    assert!(Version::parse("1").unwrap() > Version::parse("0.99.99").unwrap());
    assert!(Version::parse("0.2.1").unwrap() > Version::parse("0.2").unwrap());
}

// invariant: SK-1 — decide matrix.
#[test]
fn decide_matrix() {
    let remote = Version::parse("0.2.0").unwrap();
    assert_eq!(decide(None, &remote), Action::Install);
    assert_eq!(decide(Version::parse("0.1.0"), &remote), Action::Update);
    assert_eq!(decide(Version::parse("0.2.0"), &remote), Action::Keep);
    assert_eq!(decide(Version::parse("0.2"), &remote), Action::Keep);
    assert_eq!(decide(Version::parse("0.3.0"), &remote), Action::Keep);
}

// invariant: SK-3 — candidate paths; claude/agents only when present.
#[test]
fn candidate_paths_xdg_home_and_existing_only() {
    let none = candidate_paths_with(Some("/xdg"), Some("/home/u"), |_| false);
    assert_eq!(none, vec![PathBuf::from("/xdg/opencode/skills/agent-mesh/SKILL.md")]);
    let fallback = candidate_paths_with(None, Some("/home/u"), |_| false);
    assert_eq!(
        fallback,
        vec![PathBuf::from("/home/u/.config/opencode/skills/agent-mesh/SKILL.md")]
    );
    let some = candidate_paths_with(None, Some("/home/u"), |p| {
        p.to_string_lossy().contains(".claude")
    });
    assert!(some.iter().any(|p| p.to_string_lossy().contains(".claude/skills")));
    assert!(!some.iter().any(|p| p.to_string_lossy().contains(".agents")));
    assert!(candidate_paths_with(None, None, |_| true).is_empty());
}

// invariant: SK-1/SK-2 — stubbed fetch against temp dirs.
#[test]
fn run_sync_installs_updates_and_keeps() {
    let dir = temp_dir("run");
    let target = dir.join("opencode/skills/agent-mesh/SKILL.md");
    let fetch = || Ok(skill("0.2.0"));

    let report = run_sync_paths(&fetch, &[target.clone()]);
    assert!(report.error.is_none());
    assert_eq!(report.entries[0].action, Action::Install);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), skill("0.2.0"));

    std::fs::write(&target, skill("0.1.0")).unwrap();
    let report = run_sync_paths(&fetch, &[target.clone()]);
    assert_eq!(report.entries[0].action, Action::Update);
    assert_eq!(report.entries[0].from, Version::parse("0.1.0"));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), skill("0.2.0"));

    // Locally newer: untouched.
    std::fs::write(&target, skill("9.9.9") + "local edits\n").unwrap();
    let report = run_sync_paths(&fetch, &[target.clone()]);
    assert_eq!(report.entries[0].action, Action::Keep);
    assert!(std::fs::read_to_string(&target).unwrap().contains("local edits"));

    // Corrupt local version: untouched (SK-2/acceptance).
    std::fs::write(&target, "not frontmatter at all\n").unwrap();
    let report = run_sync_paths(&fetch, &[target.clone()]);
    assert_eq!(report.entries[0].action, Action::Keep);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "not frontmatter at all\n");

    // Check mode writes nothing.
    let fresh = dir.join("skills/agent-mesh/SKILL.md");
    let report = run_check_paths(&fetch, &[fresh.clone()]);
    assert_eq!(report.entries[0].action, Action::Install);
    assert!(!fresh.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

// invariant: SK-2 — fetch failure: error report, no files written.
#[test]
fn run_sync_fetch_error_writes_nothing() {
    let dir = temp_dir("err");
    let target = dir.join("skills/agent-mesh/SKILL.md");
    let fetch = || Err("offline".to_string());
    let report = run_sync_paths(&fetch, &[target.clone()]);
    assert_eq!(report.error.as_deref(), Some("offline"));
    assert!(report.entries.is_empty());
    assert!(!target.exists());

    let bad = || Ok("no version here\n".to_string());
    let report = run_sync_paths(&bad, &[target.clone()]);
    assert!(report.error.is_some());
    assert!(!target.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

// invariant: SK-3 strengthening — never write into a git worktree.
#[test]
fn is_inside_worktree_with_fake_exists() {
    let p = Path::new("/x/repo/sub/SKILL.md");
    assert!(is_inside_worktree_with(p, |q| q == Path::new("/x/repo/.git")));
    assert!(!is_inside_worktree_with(p, |_| false));
    // `.git` at the file's own level is not an ancestor entry.
    assert!(!is_inside_worktree_with(p, |q| q == Path::new("/x/repo/sub/SKILL.md/.git")));
}

#[test]
fn run_sync_skips_direct_file_inside_worktree() {
    let dir = temp_dir("wt-direct");
    let repo = dir.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let target = repo.join("skills/agent-mesh/SKILL.md");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, skill("0.1.0")).unwrap();
    let fetch = || Ok(skill("0.2.0"));

    let report = run_sync_paths(&fetch, &[target.clone()]);
    assert_eq!(report.entries[0].action, Action::SkipWorktree);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), skill("0.1.0"));

    // --check reports would-skip distinctly too, writing nothing.
    let report = run_check_paths(&fetch, &[target.clone()]);
    assert_eq!(report.entries[0].action, Action::SkipWorktree);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), skill("0.1.0"));

    // Absent (would-Install) path inside the worktree is also skipped.
    let fresh = repo.join("skills/agent-mesh/OTHER.md");
    let report = run_sync_paths(&fetch, &[fresh.clone()]);
    assert_eq!(report.entries[0].action, Action::SkipWorktree);
    assert!(!fresh.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn run_sync_skips_when_git_is_a_file() {
    let dir = temp_dir("wt-gitfile");
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join(".git"), "gitdir: /elsewhere/.git/worktrees/repo\n").unwrap();
    let target = repo.join("SKILL.md");
    std::fs::write(&target, skill("0.1.0")).unwrap();
    let fetch = || Ok(skill("0.2.0"));
    let report = run_sync_paths(&fetch, &[target.clone()]);
    assert_eq!(report.entries[0].action, Action::SkipWorktree);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), skill("0.1.0"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn run_sync_skips_symlink_into_worktree_and_writes_outside() {
    let dir = temp_dir("wt-symlink");
    let repo = dir.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let checkout_target = repo.join("skills/agent-mesh/SKILL.md");
    std::fs::create_dir_all(checkout_target.parent().unwrap()).unwrap();
    let original = skill("0.1.0");
    std::fs::write(&checkout_target, &original).unwrap();

    // Global-like path symlinked into the checkout (the reported harm).
    let global_dir = dir.join("global/opencode/skills/agent-mesh");
    std::fs::create_dir_all(&global_dir).unwrap();
    let link = global_dir.join("SKILL.md");
    std::os::unix::fs::symlink(&checkout_target, &link).unwrap();
    assert!(is_inside_worktree(&resolve_destination(&link)));

    let fetch = || Ok(skill("0.2.0"));
    let report = run_sync_paths(&fetch, &[link.clone()]);
    assert_eq!(report.entries[0].action, Action::SkipWorktree);
    assert_eq!(std::fs::read_to_string(&checkout_target).unwrap(), original);
    assert!(link.is_symlink());
    // Direct atomic_write refuses too (defence in depth).
    assert!(atomic_write(&link, &skill("0.2.0")).is_err());
    assert_eq!(std::fs::read_to_string(&checkout_target).unwrap(), original);

    // Rendered line names the worktree skip.
    let line = &render_lines(&report)[0];
    assert!(line.contains("skip-worktree"), "{line}");
    assert!(line.contains("inside git worktree"), "{line}");

    // A normal path outside any worktree still writes.
    let outside = dir.join("plain/SKILL.md");
    let report = run_sync_paths(&fetch, &[outside.clone()]);
    assert_eq!(report.entries[0].action, Action::Install);
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), skill("0.2.0"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn render_lines_show_installed_vs_remote() {
    let report = SyncReport {
        entries: vec![SyncEntry {
            path: PathBuf::from("/x/SKILL.md"),
            action: Action::Update,
            from: Version::parse("0.1.0"),
            to: Version::parse("0.2.0").unwrap(),
        }],
        error: None,
    };
    assert_eq!(
        render_lines(&report),
        vec!["/x/SKILL.md: update (installed 0.1.0, remote 0.2.0)".to_string()]
    );
}
