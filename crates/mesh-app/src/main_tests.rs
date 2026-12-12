//! `mesh` CLI parse tests. Kept out of `main.rs` so that file stays under
//! the 500-line cap (as with `cr002_tests.rs`).

use clap::Parser;

use crate::{Cli, Command};

#[test]
fn cli_parses_send_with_from_session_and_to() {
    let cli = Cli::try_parse_from([
        "mesh",
        "send",
        "--from-session",
        "ses_abc",
        "--to",
        "all",
        "--class",
        "broadcast",
        "--body",
        "hi",
    ])
    .unwrap();
    match cli.cmd {
        Command::Send {
            class, to, from_session, body, ..
        } => {
            assert_eq!(class, "broadcast");
            assert_eq!(to.as_deref(), Some("all"));
            assert_eq!(from_session.as_deref(), Some("ses_abc"));
            assert_eq!(body, "hi");
        }
        other => panic!("expected send, got {other:?}"),
    }
}
#[test]
fn register_defaults_name_to_agent() {
    let cli = Cli::try_parse_from(["mesh", "register", "--session", "ses_abc"]).unwrap();
    match cli.cmd {
        Command::Register { session, name, .. } => {
            assert_eq!(session, "ses_abc");
            assert_eq!(name, "agent");
        }
        other => panic!("expected register, got {other:?}"),
    }
}
#[test]
fn rename_accepts_agent_or_session() {
    let by_agent =
        Cli::try_parse_from(["mesh", "rename", "--agent", "ag_1", "new-name"]).unwrap();
    match by_agent.cmd {
        Command::Rename { username, session } => {
            assert_eq!(username, "new-name");
            assert!(session.is_none());
        }
        other => panic!("expected rename, got {other:?}"),
    }
    let by_session =
        Cli::try_parse_from(["mesh", "rename", "--session", "ses_abc", "new-name"]).unwrap();
    match by_session.cmd {
        Command::Rename { username, session } => {
            assert_eq!(username, "new-name");
            assert_eq!(session.as_deref(), Some("ses_abc"));
        }
        other => panic!("expected rename, got {other:?}"),
    }
}

// WP-M10: `mesh spawn` requires --from-session, --name, --task, --directory;
// --channel/--node/--agent/--model are optional.
#[test]
fn cli_parses_spawn() {
    let cli = Cli::try_parse_from([
        "mesh",
        "spawn",
        "--from-session",
        "ses_src",
        "--name",
        "reviewer",
        "--task",
        "review the api",
        "--directory",
        "/data/workspace/api",
        "--channel",
        "general",
        "--node",
        "n2",
        "--agent",
        "plan",
        "--model",
        "provider/model",
    ])
    .unwrap();
    match cli.cmd {
        Command::Spawn {
            from_session,
            name,
            task,
            directory,
            channel,
            node,
            agent,
            model,
        } => {
            assert_eq!(from_session, "ses_src");
            assert_eq!(name, "reviewer");
            assert_eq!(task, "review the api");
            assert_eq!(directory, "/data/workspace/api");
            assert_eq!(channel.as_deref(), Some("general"));
            assert_eq!(node.as_deref(), Some("n2"));
            assert_eq!(agent.as_deref(), Some("plan"));
            assert_eq!(model.as_deref(), Some("provider/model"));
        }
        other => panic!("expected spawn, got {other:?}"),
    }

    let minimal = Cli::try_parse_from([
        "mesh",
        "spawn",
        "--from-session",
        "ses_src",
        "--name",
        "reviewer",
        "--task",
        "review the api",
        "--directory",
        "/data/workspace/api",
    ])
    .unwrap();
    match minimal.cmd {
        Command::Spawn {
            channel,
            node,
            agent,
            model,
            ..
        } => {
            assert!(channel.is_none());
            assert!(node.is_none());
            assert!(agent.is_none());
            assert!(model.is_none());
        }
        other => panic!("expected spawn, got {other:?}"),
    }

    // --directory (and the other required flags) are clap-required.
    assert!(
        Cli::try_parse_from([
            "mesh",
            "spawn",
            "--from-session",
            "ses_src",
            "--name",
            "reviewer",
            "--task",
            "review the api",
        ])
        .is_err()
    );
}
