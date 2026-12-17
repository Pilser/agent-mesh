//! `mesh` CLI parse tests. Kept out of `main.rs` so that file stays under
//! the 500-line cap (as with `cr002_tests.rs`).

use clap::Parser;

use crate::{Cli, Command};

#[test]
fn cli_parses_send_dm_with_channel_and_multi_recipients() {
    let cli = Cli::try_parse_from([
        "mesh",
        "send",
        "--from-session",
        "ses_abc",
        "--class",
        "dm",
        "--channel",
        "general",
        "--to",
        "alice,bob",
        "--body",
        "hi",
    ])
    .unwrap();
    match cli.cmd {
        Command::Send {
            class,
            to,
            from_session,
            channel,
            body,
            ..
        } => {
            assert_eq!(class, "dm");
            assert_eq!(to, vec!["alice".to_owned(), "bob".to_owned()]);
            assert_eq!(from_session.as_deref(), Some("ses_abc"));
            assert_eq!(channel, "general");
            assert_eq!(body, "hi");
        }
        other => panic!("expected send, got {other:?}"),
    }
}

#[test]
fn send_requires_channel_and_rejects_removed_channel_class() {
    assert!(Cli::try_parse_from([
        "mesh", "send", "--class", "dm", "--to", "alice", "--body", "hi",
    ])
    .is_err());
    assert!(Cli::try_parse_from([
        "mesh", "send", "--class", "channel", "--channel", "general", "--body", "hi",
    ])
    .is_err());
}

#[test]
fn cli_parses_feed_filters_and_pagination() {
    let cli = Cli::try_parse_from([
        "mesh",
        "feed",
        "--session",
        "ses_abc",
        "--channel",
        "general",
        "--class",
        "broadcast",
        "--limit",
        "10",
        "--before",
        "2026-12-15T10:00:00Z",
        "--since",
        "2026-12-15T09:00:00Z",
    ])
    .unwrap();
    match cli.cmd {
        Command::Feed {
            channel,
            class,
            since,
            before,
            limit,
            session,
        } => {
            assert_eq!(channel.as_deref(), Some("general"));
            assert_eq!(class.as_deref(), Some("broadcast"));
            assert_eq!(since.as_deref(), Some("2026-12-15T09:00:00Z"));
            assert_eq!(before.as_deref(), Some("2026-12-15T10:00:00Z"));
            assert_eq!(limit, Some(10));
            assert_eq!(session.as_deref(), Some("ses_abc"));
        }
        other => panic!("expected feed, got {other:?}"),
    }
    let plain = Cli::try_parse_from(["mesh", "feed"]).unwrap();
    match plain.cmd {
        Command::Feed {
            channel,
            class,
            limit,
            session,
            ..
        } => {
            assert!(channel.is_none());
            assert!(class.is_none());
            assert!(limit.is_none());
            assert!(session.is_none());
        }
        other => panic!("expected feed, got {other:?}"),
    }
}

#[test]
fn read_commands_accept_session() {
    let nodes = Cli::try_parse_from(["mesh", "nodes", "--session", "ses_abc"]).unwrap();
    match nodes.cmd {
        Command::Nodes { session } => assert_eq!(session.as_deref(), Some("ses_abc")),
        other => panic!("expected nodes, got {other:?}"),
    }
    let agents = Cli::try_parse_from([
        "mesh", "agents", "--channel", "general", "--session", "ses_abc",
    ])
    .unwrap();
    match agents.cmd {
        Command::Agents { channel, session } => {
            assert_eq!(channel.as_deref(), Some("general"));
            assert_eq!(session.as_deref(), Some("ses_abc"));
        }
        other => panic!("expected agents, got {other:?}"),
    }
    let list = Cli::try_parse_from(["mesh", "channels", "list", "--session", "ses_abc"]).unwrap();
    match list.cmd {
        Command::Channels { cmd: Some(crate::args::ChannelsCmd::List { session }) } => {
            assert_eq!(session.as_deref(), Some("ses_abc"));
        }
        other => panic!("expected channels list, got {other:?}"),
    }
    let get = Cli::try_parse_from([
        "mesh", "channels", "get", "general", "--session", "ses_abc",
    ])
    .unwrap();
    match get.cmd {
        Command::Channels { cmd: Some(crate::args::ChannelsCmd::Get { slug, session }) } => {
            assert_eq!(slug, "general");
            assert_eq!(session.as_deref(), Some("ses_abc"));
        }
        other => panic!("expected channels get, got {other:?}"),
    }
    let create = Cli::try_parse_from([
        "mesh",
        "channels",
        "create",
        "shop",
        "--description",
        "a shop",
        "--session",
        "ses_abc",
    ])
    .unwrap();
    match create.cmd {
        Command::Channels { cmd: Some(crate::args::ChannelsCmd::Create { slug, rules, session, .. }) } => {
            assert_eq!(slug, "shop");
            assert!(rules.is_none());
            assert_eq!(session.as_deref(), Some("ses_abc"));
        }
        other => panic!("expected channels create, got {other:?}"),
    }
    let create_rules = Cli::try_parse_from([
        "mesh",
        "channels",
        "create",
        "shop",
        "--description",
        "a shop",
        "--rules",
        "Be kind.",
        "--session",
        "ses_abc",
    ])
    .unwrap();
    match create_rules.cmd {
        Command::Channels { cmd: Some(crate::args::ChannelsCmd::Create { rules, .. }) } => {
            assert_eq!(rules.as_deref(), Some("Be kind."));
        }
        other => panic!("expected channels create --rules, got {other:?}"),
    }
}

// channel-rules: `channels rules <slug>` shows rules (no --set);
// `--set <text>` updates them (empty clears); the slug is required.
#[test]
fn cli_parses_channels_rules_show_and_set() {
    let show = Cli::try_parse_from([
        "mesh", "channels", "rules", "general", "--session", "ses_abc",
    ])
    .unwrap();
    match show.cmd {
        Command::Channels { cmd: Some(crate::args::ChannelsCmd::Rules { slug, set, session }) } => {
            assert_eq!(slug, "general");
            assert!(set.is_none());
            assert_eq!(session.as_deref(), Some("ses_abc"));
        }
        other => panic!("expected channels rules show, got {other:?}"),
    }
    let set = Cli::try_parse_from([
        "mesh",
        "channels",
        "rules",
        "general",
        "--session",
        "ses_abc",
        "--set",
        "Be kind; no spam.",
    ])
    .unwrap();
    match set.cmd {
        Command::Channels { cmd: Some(crate::args::ChannelsCmd::Rules { slug, set, session }) } => {
            assert_eq!(slug, "general");
            assert_eq!(set.as_deref(), Some("Be kind; no spam."));
            assert_eq!(session.as_deref(), Some("ses_abc"));
        }
        other => panic!("expected channels rules set, got {other:?}"),
    }
    let clear = Cli::try_parse_from(["mesh", "channels", "rules", "general", "--set", ""]).unwrap();
    match clear.cmd {
        Command::Channels { cmd: Some(crate::args::ChannelsCmd::Rules { set, .. }) } => {
            assert_eq!(set.as_deref(), Some(""));
        }
        other => panic!("expected channels rules clear, got {other:?}"),
    }
    assert!(Cli::try_parse_from(["mesh", "channels", "rules"]).is_err());
    assert!(Cli::try_parse_from(["mesh", "channels", "rules", "--set", "x"]).is_err());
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
