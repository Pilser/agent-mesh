use chrono::Utc;

use super::execute::bootstrap_prompt;
use super::*;

fn node(id: &str, name: &str) -> NodeProfile {
    NodeProfile {
        node_id: NodeId::new(id),
        name: name.to_owned(),
        description: String::new(),
        hostname: String::new(),
        os_user: String::new(),
        updated_at: Utc::now(),
    }
}

// invariant: SP-2 — operator always; empty list allows any identified
// creator but denies one with no identity at all; agent_id / session id /
// username each match a non-empty list.
#[test]
fn sp2_allow_list_matrix() {
    let empty: Vec<String> = vec![];
    assert!(spawn_requester_allowed(
        &empty,
        Some("ag_1"),
        Some("ses_1"),
        Some("alice"),
        true
    ));
    // Empty list: any identified creator passes, by any one identifier.
    assert!(spawn_requester_allowed(
        &empty,
        Some("ag_1"),
        Some("ses_1"),
        Some("alice"),
        false
    ));
    assert!(spawn_requester_allowed(
        &empty,
        None,
        Some("ses_1"),
        None,
        false
    ));
    assert!(spawn_requester_allowed(
        &empty,
        None,
        None,
        Some("alice"),
        false
    ));
    // No identity at all (and not the operator) is denied even then.
    assert!(!spawn_requester_allowed(&empty, None, None, None, false));
    let by_agent = vec!["ag_1".to_owned()];
    assert!(spawn_requester_allowed(
        &by_agent,
        Some("ag_1"),
        Some("ses_x"),
        Some("bob"),
        false
    ));
    let by_session = vec!["ses_1".to_owned()];
    assert!(spawn_requester_allowed(
        &by_session,
        Some("ag_x"),
        Some("ses_1"),
        Some("bob"),
        false
    ));
    let by_name = vec!["alice".to_owned()];
    assert!(spawn_requester_allowed(
        &by_name,
        Some("ag_x"),
        Some("ses_x"),
        Some("alice"),
        false
    ));
    assert!(!spawn_requester_allowed(
        &by_name,
        Some("ag_x"),
        Some("ses_x"),
        Some("bob"),
        false
    ));
}

#[test]
fn model_ref_splits_on_first_slash() {
    let m = parse_model_ref("openai/gpt-x").unwrap();
    assert_eq!(m.provider_id, "openai");
    assert_eq!(m.id, "gpt-x");
    assert!(m.variant.is_none());
    assert!(
        parse_model_ref("gpt-x").is_none(),
        "no slash -> None for opencode"
    );
    assert!(parse_model_ref("openai/").is_none());
    assert!(parse_model_ref("/gpt-x").is_none());
    let m2 = parse_model_ref("a/b/c").unwrap();
    assert_eq!(m2.id, "b/c", "split on the first slash only");
}

#[test]
fn resolve_node_by_id_unique_name_ambiguous_unknown() {
    let nodes = vec![node("n1", "alpha"), node("n2", "beta"), node("n3", "beta")];
    assert_eq!(resolve_node(&nodes, "n1"), Ok(NodeId::new("n1")));
    assert_eq!(resolve_node(&nodes, "alpha"), Ok(NodeId::new("n1")));
    assert_eq!(
        resolve_node(&nodes, "beta"),
        Err(ResolveErr::Ambiguous(vec!["n2".into(), "n3".into()]))
    );
    assert_eq!(
        resolve_node(&nodes, "gamma"),
        Err(ResolveErr::Unknown("gamma".into()))
    );
}

#[test]
fn validate_directory_rejects_relative_and_missing() {
    assert!(validate_directory("relative/path")
        .unwrap_err()
        .contains("absolute"));
    assert!(validate_directory("").unwrap_err().contains("absolute"));
    assert!(validate_directory("/definitely/not/a/mesh-test-dir").is_err());
    let tmp = std::env::temp_dir();
    assert_eq!(validate_directory(tmp.to_str().unwrap()), Ok(tmp));
}

// invariant: A-4 — empty/whitespace-only name or task is refused before
// anything is created (execute_spawn checks this before the slot check).
#[test]
fn a4_validate_spawn_fields_rejects_blank_name_or_task() {
    assert!(validate_spawn_fields("", "review the API").is_err());
    assert!(validate_spawn_fields("   ", "review the API").is_err());
    assert!(validate_spawn_fields("reviewer", "").is_err());
    assert!(validate_spawn_fields("reviewer", " \t\n").is_err());
    assert!(validate_spawn_fields("reviewer", "review the API").is_ok());
}

// invariant: SP-3 — the prompt carries the literal session id + channel.
#[test]
fn sp3_bootstrap_prompt_contents() {
    let p = bootstrap_prompt(
        "reviewer",
        "reviewer-2",
        "box-a",
        "@alice",
        Some("general"),
        "review the API",
        "ses_123",
    );
    assert!(p.contains("ses_123"), "{p}");
    assert!(p.contains("#general"), "{p}");
    assert!(p.contains("review the API"), "{p}");
    assert!(p.contains("mesh whoami --session ses_123"), "{p}");
    let p2 = bootstrap_prompt(
        "ops",
        "ops",
        "box-a",
        "the operator",
        None,
        "watch things",
        "ses_9",
    );
    assert!(
        p2.contains("ses_9") && p2.contains("no birth channel"),
        "{p2}"
    );
    assert!(p2.contains("--class dm"), "{p2}");
    assert!(!p.contains("--class channel"), "{p}");
}
