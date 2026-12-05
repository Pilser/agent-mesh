//! CR-002 clap surface tests: `mesh wake` and `mesh interrupt` subcommands.
//! Kept out of main.rs so that file stays under the 500-line cap.

use clap::Parser;

use crate::{Cli, Command};

// CR-002: `mesh wake <target> --from-session <sid> [--class dm]`.
#[test]
fn cli_parses_wake() {
    let cli = Cli::try_parse_from([
        "mesh", "wake", "ses_target", "--from-session", "ses_src", "--class", "dm",
    ])
    .unwrap();
    match cli.cmd {
        Command::Wake {
            target,
            from_session,
            class,
            prompt: _,
        } => {
            assert_eq!(target, "ses_target");
            assert_eq!(from_session.as_deref(), Some("ses_src"));
            assert_eq!(class.as_deref(), Some("dm"));
        }
        other => panic!("expected wake, got {other:?}"),
    }
}

// CR-002: wake's class defaults to dm (client-side, None); interrupt's reason is
// optional client-side (the server refuses when MESH_INTERRUPT_REQUIRE_REASON).
#[test]
fn cli_parses_wake_and_interrupt_defaults() {
    let wake = Cli::try_parse_from(["mesh", "wake", "ses_target", "--from-session", "ses_src"])
        .unwrap();
    match wake.cmd {
        Command::Wake { class, .. } => assert!(class.is_none()),
        other => panic!("expected wake, got {other:?}"),
    }

    let interrupt = Cli::try_parse_from([
        "mesh",
        "interrupt",
        "ses_target",
        "--from-session",
        "ses_src",
        "--reason",
        "stuck",
    ])
    .unwrap();
    match interrupt.cmd {
        Command::Interrupt {
            target,
            from_session,
            reason,
        } => {
            assert_eq!(target, "ses_target");
            assert_eq!(from_session.as_deref(), Some("ses_src"));
            assert_eq!(reason.as_deref(), Some("stuck"));
        }
        other => panic!("expected interrupt, got {other:?}"),
    }

    let no_reason =
        Cli::try_parse_from(["mesh", "interrupt", "ses_target", "--from-session", "ses_src"])
            .unwrap();
    match no_reason.cmd {
        Command::Interrupt { reason, .. } => assert!(reason.is_none()),
        other => panic!("expected interrupt, got {other:?}"),
    }
}
