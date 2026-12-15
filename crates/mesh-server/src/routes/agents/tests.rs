use super::*;
use chrono::DateTime;
use mesh_domain::{AgentStatus, NodeId};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

/// A unique scratch directory per invocation (mirrors mesh-store tests).
fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut d = std::env::temp_dir();
    d.push(format!(
        "mesh-server-agent-test-{tag}-{}-{}",
        std::process::id(),
        n
    ));
    d
}

#[test]
fn username_validation_matches_contract() {
    assert!(valid_username("planner-3f2a"));
    assert!(valid_username("abc"));
    assert!(!valid_username("ab")); // too short
    assert!(!valid_username("has space"));
    assert!(!valid_username("UPPER")); // must be lowercase
    assert!(!valid_username(&"x".repeat(49))); // too long
}

fn ts(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

fn base_profile() -> AgentProfile {
    let t = ts("2026-01-01T00:00:00Z");
    AgentProfile {
        agent_id: AgentId::new("ag_test"),
        agent_key: "key1".into(),
        username: "real-name".into(),
        node_id: NodeId::new("node1"),
        session_id: "ses_1".into(),
        directory: "/old".into(),
        repo: "old-repo".into(),
        name: "Real Name".into(),
        model: Some("old-model".into()),
        description: "old desc".into(),
        capabilities: vec![],
        status: AgentStatus::Active,
        last_seen: t,
        updated_at: t,
    }
}

fn body(
    name: Option<&str>,
    directory: Option<&str>,
    repo: Option<&str>,
    model: Option<&str>,
    description: Option<&str>,
) -> IdentityBody {
    IdentityBody {
        session_id: "ses_1".into(),
        name: name.map(str::to_owned),
        directory: directory.map(str::to_owned),
        repo: repo.map(str::to_owned),
        model: model.map(str::to_owned),
        description: description.map(str::to_owned),
    }
}

#[test]
fn merge_sets_directory_and_repo_and_preserves_when_absent_or_blank() {
    let now = ts("2026-01-02T00:00:00Z");
    let (m, changed) = merge_identity(
        &base_profile(),
        &body(None, Some("/new"), Some("new-repo"), None, None),
        now,
    );
    assert!(changed);
    assert_eq!(m.directory, "/new");
    assert_eq!(m.repo, "new-repo");
    assert_eq!(m.agent_key, "real-name@new-repo");
    assert_eq!(m.updated_at, now);

    let (m, changed) = merge_identity(
        &base_profile(),
        &body(None, None, Some("  "), None, None),
        now,
    );
    assert!(!changed);
    assert_eq!(m.directory, "/old");
    assert_eq!(m.repo, "old-repo");
    assert_eq!(m.agent_key, "key1");
}

#[test]
fn merge_name_agent_default_does_not_clobber_real_name_updates() {
    let now = ts("2026-01-02T00:00:00Z");
    // CLI register defaults name to "agent": must not clobber a real name.
    let (m, changed) = merge_identity(
        &base_profile(),
        &body(Some("agent"), None, None, None, None),
        now,
    );
    assert!(!changed);
    assert_eq!(m.name, "Real Name");

    let (m, changed) = merge_identity(
        &base_profile(),
        &body(Some(""), None, None, None, None),
        now,
    );
    assert!(!changed);
    assert_eq!(m.name, "Real Name");

    let (m, changed) = merge_identity(
        &base_profile(),
        &body(Some("New Name"), None, None, None, None),
        now,
    );
    assert!(changed);
    assert_eq!(m.name, "New Name");
    assert_eq!(m.agent_key, "new-name@old-repo");
}

#[test]
fn merge_recomputes_agent_key_on_name_or_repo_change() {
    let now = ts("2026-01-02T00:00:00Z");
    // Name and repo update: key becomes slug(name)@slug(repo).
    let (m, changed) = merge_identity(
        &base_profile(),
        &body(Some("Mesh Builder"), None, Some("agent-mesh"), None, None),
        now,
    );
    assert!(changed);
    assert_eq!(m.agent_key, "mesh-builder@agent-mesh");

    // Repo-only change re-derives from the current name and new repo.
    let (m, changed) = merge_identity(
        &base_profile(),
        &body(None, None, Some("New Repo"), None, None),
        now,
    );
    assert!(changed);
    assert_eq!(m.agent_key, "real-name@new-repo");

    // whoami-only (all profile fields absent) leaves the existing key alone.
    let existing = base_profile();
    let (m, changed) = merge_identity(&existing, &body(None, None, None, None, None), now);
    assert!(!changed);
    assert_eq!(m.agent_key, existing.agent_key);
}

#[test]
fn merge_description_and_model_rules() {
    let now = ts("2026-01-02T00:00:00Z");
    // description: Some (even empty) sets as-is; None preserves.
    let (m, changed) = merge_identity(
        &base_profile(),
        &body(None, None, None, None, Some("")),
        now,
    );
    assert!(changed);
    assert_eq!(m.description, "");
    let (m, changed) = merge_identity(
        &base_profile(),
        &body(None, None, None, None, Some("new desc")),
        now,
    );
    assert!(changed);
    assert_eq!(m.description, "new desc");
    // model: Some(non-empty) sets; Some("") is treated as None (preserves).
    let (m, changed) = merge_identity(
        &base_profile(),
        &body(None, None, None, Some("new-model"), None),
        now,
    );
    assert!(changed);
    assert_eq!(m.model.as_deref(), Some("new-model"));
    let (m, changed) = merge_identity(
        &base_profile(),
        &body(None, None, None, Some(""), None),
        now,
    );
    assert!(!changed);
    assert_eq!(m.model.as_deref(), Some("old-model"));
}

#[test]
fn merge_no_change_keeps_profile_and_updated_at_and_identity_fields() {
    let now = ts("2026-01-02T00:00:00Z");
    let existing = base_profile();
    // whoami-style body: only session_id, all other fields absent.
    let (m, changed) = merge_identity(&existing, &body(None, None, None, None, None), now);
    assert!(!changed);
    assert_eq!(m, existing);
    assert_eq!(m.updated_at, existing.updated_at);
    // Same values re-sent are also a no-change.
    let (m, changed) = merge_identity(
        &existing,
        &body(
            Some("Real Name"),
            Some("/old"),
            Some("old-repo"),
            Some("old-model"),
            Some("old desc"),
        ),
        now,
    );
    assert!(!changed);
    assert_eq!(m.updated_at, existing.updated_at);

    // When a field does change, identity fields stay put.
    let (m, _) = merge_identity(&existing, &body(None, Some("/new"), None, None, None), now);
    assert_eq!(m.username, existing.username);
    assert_eq!(m.agent_id, existing.agent_id);
    assert_eq!(m.agent_key, existing.agent_key);
    assert_eq!(m.node_id, existing.node_id);
    assert_eq!(m.session_id, existing.session_id);
}

// invariant: P-5/P-6 — a retired username still resolves to the same agent
// id (store-level invariant exercised through the `/api/resolve` backend).
#[tokio::test]
async fn retired_username_still_resolves() {
    let dir = temp_dir("p56");
    let store = mesh_store::MeshStore::open(&dir.join("db.sqlite"))
        .await
        .unwrap();

    let a = store
        .register_identity("Planner Bot", "ses_abcd1234", "d", "repo", None, "")
        .await
        .unwrap();
    let old_username = a.username.clone();

    let renamed = store
        .rename_agent(&a.agent_id, "fresh-handle")
        .await
        .unwrap();
    assert_eq!(renamed.username, "fresh-handle");

    let resolved = store.resolve_handle(&old_username).await.unwrap().unwrap();
    assert_eq!(resolved.agent_id, a.agent_id);
}
