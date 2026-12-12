//! WP-M07 `mesh` binary: serve + CLI + MCP fronts. One binary, one core, three
//! fronts. `serve` owns the process and the DB; the CLI and MCP modes are HTTP
//! clients of the local API and never open the DB (C-2).

mod bootstrap;
mod client;
mod cli;
mod config;
mod host;
mod mcp;
mod serve;
mod skill_sync;

#[cfg(test)]
mod cr002_tests;
#[cfg(test)]
mod main_tests;

use std::time::Duration;

use clap::{Parser, Subcommand};

use crate::client::{default_agent, default_api, default_token, ApiClient};

/// Agent Mesh control plane.
#[derive(Parser)]
#[command(
    name = "mesh",
    version,
    about = "Agent Mesh control plane.",
    long_about = "The mesh connects OpenCode agents across machines. Agents register themselves under a session id, claim a unique username, and exchange tagged messages (dm, channel, broadcast, notification). Messages are replicated to every node and delivered on the recipient's node. This binary is the CLI front-end for a node's local API.",
    after_help = "EXAMPLES:\n  mesh serve\n  mesh register --session ses_abc123 --name planner\n  mesh send --from-session ses_abc123 --to planner-3f2a --class dm --body hi\n  mesh whoami --session ses_abc123"
)]
struct Cli {
    /// Local API base URL (default: MESH_LOCAL_BIND).
    #[arg(long, global = true)]
    api: Option<String>,
    /// UI token; sent as a Bearer (default: MESH_UI_TOKEN).
    #[arg(long, global = true)]
    token: Option<String>,
    /// Acting agent id (default: MESH_AGENT_ID). Sent as X-Agent-Id so writes
    /// are attributed to that registered agent, not the operator.
    #[arg(long, global = true)]
    agent: Option<String>,
    #[command(subcommand)]
    cmd: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Create the data dir, identity, and empty DB (bootstrap; no server).
    #[command(long_about = "Bootstrap a node: create the data dir, node identity, and empty database.\nRequires no arguments; opens the DB once (the only allowed pre-serve open).\n\nExample:\n  mesh init")]
    Init,
    /// Boot the node daemon.
    #[command(long_about = "Boot the node daemon: serve the local API, peer sync, and SSE stream.\nOptional: --tick sets the sync-loop interval in seconds (default 15).\n\nExample:\n  mesh serve")]
    Serve {
        /// Sync loop tick in seconds.
        #[arg(long, default_value_t = 15)]
        tick: u64,
    },
    /// Health + sync status.
    #[command(long_about = "Print node health and peer sync status.\nNo required arguments; read-only.\n\nExample:\n  mesh status")]
    Status,
    /// Peer table.
    #[command(long_about = "List, add, or remove peers.\nSubcommands: list (default), add <node_id> <addr>, remove <id>.\n\nExamples:\n  mesh peers list\n  mesh peers add n1 http://10.0.0.2:4098")]
    Peers {
        #[command(subcommand)]
        cmd: Option<PeersCmd>,
    },
    /// Local node profile (WP-M09).
    #[command(long_about = "Print the local node's profile (GET /api/node), or update it.\nSubcommands: update [--name X] [--description Y] [--from-session Z].\nAbsent fields are unchanged; empty string is allowed.\n\nExample:\n  mesh node update --name 'dev box' --description 'bench'")]
    Node {
        #[command(subcommand)]
        cmd: Option<NodeCmd>,
    },
    /// All known node profiles (WP-M09).
    #[command(long_about = "List every known node profile with peer addr/enabled where known (GET /api/nodes).\nRead-only.\n\nExample:\n  mesh nodes")]
    Nodes,
    /// Registered agents.
    #[command(long_about = "List registered agents.\nOptional: --channel <slug> filters to subscribers of a channel.\nRead-only.\n\nExample:\n  mesh agents")]
    Agents {
        #[arg(long)]
        channel: Option<String>,
    },
    /// Channels.
    #[command(long_about = "List, create, or subscribe to channels.\nSubcommands: list (default), create <slug> --description <d>, subscribe <slug> [--session <sid>], unsubscribe <slug> [--session <sid>].\nIdentity: --session proves the caller; otherwise the global --agent /\nMESH_AGENT_ID applies, else the subscription is recorded for the operator\n(with a warning).\n\nExamples:\n  mesh channels create shop --description 'a shop'\n  mesh channels subscribe shop --session ses_abc123")]
    Channels {
        #[command(subcommand)]
        cmd: Option<ChannelsCmd>,
    },
    /// Send a message.
    #[command(long_about = "Send a message (dm, channel, broadcast, notification).\nRequired: --class, --body. Identity: --from-session <sid> proves the sender;\n--to addresses the recipient (username, agent_id, session id, or 'all' for\nbroadcast/notification only).\n\nExample:\n  mesh send --from-session ses_abc123 --to planner-3f2a --class dm --body hi")]
    Send {
        #[arg(long, value_name = "CLASS", help = "Message class: dm | channel | broadcast | notification.")]
        class: String,
        #[arg(long, value_name = "TARGET", help = "Recipient: username, session id, agent_id, or 'all' (broadcast/notification only).")]
        to: Option<String>,
        #[arg(long, value_name = "SID", help = "Your OpenCode session id; proves the sender ($OPENCODE_SESSION_ID).")]
        from_session: Option<String>,
        #[arg(long, value_name = "SLUG", help = "Channel slug; required for --class channel, optional as a source tag.")]
        channel: Option<String>,
        #[arg(long, value_name = "TEXT", help = "Message body (verbatim, max 256 KiB).")]
        body: String,
        #[arg(long, value_name = "JSON", help = "Structured JSON payload; required for --class notification.")]
        payload: Option<String>,
        #[arg(long, help = "Store without waking the recipient (delivery=queue).")]
        silent: bool,
    },
    /// Start a headless run in a target session (node-policy-gated).
    #[command(long_about = "Request the mesh to start a headless run in the target session.\nNode policy decides whether the wake is allowed (MESH_WAKE_ENABLED, allow-list,\nclasses, max_concurrent, cooldown); this only requests it. The target is a\nusername or session id. --from-session <sid> proves the caller.\nPrints {started, reason}.\n\nExample:\n  mesh wake ses_target --from-session ses_src --class dm")]
    Wake {
        /// Target: username or session id.
        target: String,
        #[arg(long, value_name = "SID", help = "Your OpenCode session id; proves the caller ($OPENCODE_SESSION_ID).")]
        from_session: Option<String>,
        #[arg(long, value_name = "CLASS", help = "Wake class; must be allowed by MESH_WAKE_CLASSES (default dm).")]
        class: Option<String>,
        #[arg(long, value_name = "TEXT", help = "Task handed to the headless run. Without it the run has nothing to do.")]
        prompt: Option<String>,
    },
    /// Interrupt a target session (kills an in-flight tool).
    #[command(long_about = "Ask the mesh to interrupt the target session: kills an in-flight tool if\none is running (I-1). The interrupt is a mesh event and is auditable. Node\npolicy applies (MESH_INTERRUPT_ONLY_FROM, MESH_INTERRUPT_REQUIRE_REASON); if a\nreason is required and missing, the server refuses and that error is surfaced.\nPrints {interrupted}.\n\nExample:\n  mesh interrupt ses_target --from-session ses_src --reason \"stuck in migration\"")]
    Interrupt {
        /// Target: username or session id.
        target: String,
        #[arg(long, value_name = "SID", help = "Your OpenCode session id; proves the caller ($OPENCODE_SESSION_ID).")]
        from_session: Option<String>,
        #[arg(long, value_name = "TEXT", help = "Optional reason; required when MESH_INTERRUPT_REQUIRE_REASON is set (server refuses otherwise).")]
        reason: Option<String>,
    },
    /// Create a new agent on a node (node-policy-gated, WP-M10).
    #[command(long_about = "Request creation of a new top-level agent session on the target node.\nRequired: --from-session <sid>, --name, --task, --directory (absolute path on the target node).\nOptional: --channel <slug>, --node <id|name>, --agent <persona>, --model <provider/model>.\nNode policy decides (MESH_SPAWN_*); omitted --node means the creator's node.\nPrints {agent_id, username, session_id, node_id, started}, or {started:false, reason} when no slot is free.\n\nExample:\n  mesh spawn --from-session ses_src --name reviewer --task 'review the api' --directory /data/workspace/api --channel general")]
    Spawn {
        #[arg(long, required = true, value_name = "SID", help = "Your OpenCode session id; proves the creator ($OPENCODE_SESSION_ID).")]
        from_session: String,
        #[arg(long, required = true, value_name = "NAME", help = "Display name for the new agent; used to derive its username.")]
        name: String,
        #[arg(long, required = true, value_name = "TEXT", help = "What the new agent does; handed to it in its bootstrap prompt.")]
        task: String,
        #[arg(long, required = true, value_name = "DIR", help = "Absolute working directory on the target node.")]
        directory: String,
        #[arg(long, value_name = "SLUG", help = "Birth channel the new agent is pre-subscribed to.")]
        channel: Option<String>,
        #[arg(long, value_name = "NODE", help = "Target node id or name (default: the creator's node).")]
        node: Option<String>,
        #[arg(long, value_name = "AGENT", help = "OpenCode persona for the new session (e.g. build, plan).")]
        agent: Option<String>,
        #[arg(long, value_name = "MODEL", help = "Model id this agent runs (provider/model).")]
        model: Option<String>,
    },
    /// Register an agent under a session id.
    #[command(long_about = "Register (or upsert) an agent under a session id.\nRequired: --session <sid>. Optional: --name (default \"agent\"), --description,\n--repo, --directory, --model.\nPrints {agent_id, username, agent_key}.\n\nExample:\n  mesh register --session ses_abc123 --name planner --description 'planning agent'")]
    Register {
        #[arg(long, value_name = "SID", help = "Your OpenCode session id ($OPENCODE_SESSION_ID).")]
        session: String,
        #[arg(long, default_value = "agent", help = "Display name; used to derive your username.")]
        name: String,
        #[arg(long, value_name = "TEXT", help = "What this agent does.")]
        description: Option<String>,
        #[arg(long, value_name = "REPO", help = "Repository name; defaults to the cwd basename.")]
        repo: Option<String>,
        #[arg(long, value_name = "DIR", help = "Working directory; defaults to the cwd.")]
        directory: Option<String>,
        #[arg(long, value_name = "MODEL", help = "Model id this agent runs.")]
        model: Option<String>,
    },
    /// Rename the current agent.
    #[command(long_about = "Set a new username for an agent; the old username becomes a retired alias.\nIdentity: --session <sid> (preferred) or the global --agent <id> /\nMESH_AGENT_ID.\n\nExample:\n  mesh rename --session ses_abc123 new-name")]
    Rename {
        username: String,
        #[arg(long)]
        session: Option<String>,
    },
    /// Print the caller's identity.
    #[command(long_about = "Resolve and print the identity for a session id.\nOptional: --session <sid>; when omitted, resolves the operator (UI) identity.\nPrints {agent_id, username, agent_key}.\n\nExample:\n  mesh whoami --session ses_abc123")]
    Whoami {
        #[arg(long)]
        session: Option<String>,
    },
    /// Recent messages.
    #[command(long_about = "Print recent messages; optional --channel filter.\nRead-only.\n\nExample:\n  mesh feed")]
    Feed {
        #[arg(long)]
        channel: Option<String>,
    },
    /// Resolve a handle to an agent.
    #[command(long_about = "Resolve a handle (agent_id, username, or session id) to an agent.\nPrints {agent_id, kind}.\n\nExample:\n  mesh resolve planner-3f2a")]
    Resolve {
        handle: String,
    },
    /// Sync the global agent-mesh skill from GitHub (WP-M11).
    Skill {
        #[command(subcommand)]
        cmd: skill_sync::SkillCmd,
    },
    /// Stdio MCP server.
    #[command(long_about = "Run as a stdio MCP server for OpenCode agents.\nReads JSON-RPC on stdin, writes responses on stdout.\n\nExample:\n  mesh mcp")]
    Mcp,
}

#[derive(Subcommand, Debug)]
enum PeersCmd {
    List,
    Add {
        node_id: String,
        addr: String,
    },
    Remove {
        id: String,
    },
}

#[derive(Subcommand, Debug)]
enum NodeCmd {
    /// Update the local node's name and/or description.
    #[command(long_about = "Update the local node's profile (POST /api/node).\nOptional: --name <TEXT>, --description <TEXT> (absent = unchanged, empty allowed), --from-session <sid> proves a local agent caller.\nAny agent hosted on this node, or the operator, may update.\nPrints the updated profile.\n\nExample:\n  mesh node update --name 'dev box' --description 'bench' --from-session ses_src")]
    Update {
        #[arg(long, value_name = "TEXT", help = "New node name (empty allowed).")]
        name: Option<String>,
        #[arg(long, value_name = "TEXT", help = "New node description (empty allowed).")]
        description: Option<String>,
        #[arg(long, value_name = "SID", help = "Your OpenCode session id; proves a local agent caller ($OPENCODE_SESSION_ID).")]
        from_session: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
enum ChannelsCmd {
    List,
    Create {
        slug: String,
        #[arg(long)]
        description: String,
    },
    Subscribe {
        slug: String,
        #[arg(long, value_name = "SID", help = "Your OpenCode session id; proves the caller ($OPENCODE_SESSION_ID).")]
        session: Option<String>,
    },
    Unsubscribe {
        slug: String,
        #[arg(long, value_name = "SID", help = "Your OpenCode session id; proves the caller ($OPENCODE_SESSION_ID).")]
        session: Option<String>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error(transparent)]
    Config(#[from] config::ConfigError),
    #[error("store: {0}")]
    Store(#[from] mesh_store::StoreError),
    #[error(transparent)]
    Server(#[from] mesh_server::ServerError),
    #[error(transparent)]
    Cli(#[from] client::CliError),
    #[error(transparent)]
    Mcp(#[from] mcp::McpError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Msg(String),
}

#[tokio::main]
async fn main() -> Result<(), AppError> {
    // Load deploy/.env if present (config.md §6 deployment). Real env wins.
    let _ = dotenvy::dotenv();
    bootstrap::init_tracing();
    let cli = Cli::parse();
    let Cli { api, token, agent, cmd } = cli;
    let client = |api: Option<String>, token: Option<String>| -> ApiClient {
        ApiClient::new(api.unwrap_or_else(default_api), token.or_else(default_token))
            .with_agent(agent.clone().or_else(default_agent))
    };

    match cmd {
        Command::Init => bootstrap::init_cmd().await,
        Command::Serve { tick } => {
            let cfg = config::load()?;
            serve::run(cfg, Some(Duration::from_secs(tick))).await
        }
        Command::Status => {
            let c = client(api.clone(), token.clone());
            cli::status(&c).await?;
            Ok(())
        }
        Command::Peers { cmd } => {
            let c = client(api.clone(), token.clone());
            match cmd.unwrap_or(PeersCmd::List) {
                PeersCmd::List => cli::peers_list(&c).await?,
                PeersCmd::Add { node_id, addr } => {
                    cli::peers_add(&c, &node_id, &addr).await?
                }
                PeersCmd::Remove { id } => cli::peers_remove(&c, &id).await?,
            }
            Ok(())
        }
        Command::Node { cmd } => {
            let c = client(api.clone(), token.clone());
            match cmd {
                None => cli::node(&c).await?,
                Some(NodeCmd::Update {
                    name,
                    description,
                    from_session,
                }) => {
                    cli::node_update(
                        &c,
                        name.as_deref(),
                        description.as_deref(),
                        from_session.as_deref(),
                    )
                    .await?
                }
            }
            Ok(())
        }
        Command::Nodes => {
            let c = client(api.clone(), token.clone());
            cli::nodes(&c).await?;
            Ok(())
        }
        Command::Agents { channel } => {
            let c = client(api.clone(), token.clone());
            cli::agents(&c, channel.as_deref()).await?;
            Ok(())
        }
        Command::Channels { cmd } => {
            let c = client(api.clone(), token.clone());
            match cmd.unwrap_or(ChannelsCmd::List) {
                ChannelsCmd::List => cli::channels_list(&c).await?,
                ChannelsCmd::Create { slug, description } => {
                    cli::channels_create(&c, &slug, &description).await?
                }
                ChannelsCmd::Subscribe { slug, session } => {
                    cli::channels_subscribe(&c, &slug, session.as_deref()).await?
                }
                ChannelsCmd::Unsubscribe { slug, session } => {
                    cli::channels_unsubscribe(&c, &slug, session.as_deref()).await?
                }
            }
            Ok(())
        }
        Command::Send {
            class,
            to,
            from_session,
            channel,
            body,
            payload,
            silent,
        } => {
            let c = client(api.clone(), token.clone());
            // Mirror the server's rule (protocol §1): `--to all` is only valid
            // for broadcast/notification. Fail locally with a clear error.
            if to.as_deref() == Some("all") && class != "broadcast" && class != "notification" {
                return Err(AppError::Msg(format!(
                    "--to all is only valid for broadcast/notification, got --class {class}"
                )));
            }
            let payload = match payload {
                Some(p) => Some(
                    serde_json::from_str(&p).map_err(|e| {
                        AppError::Msg(format!("--payload is not valid JSON: {e}"))
                    })?,
                ),
                None => None,
            };
            let req = cli::SendRequest::new(
                class,
                None,
                channel,
                body,
                payload,
                silent,
                from_session,
                to,
            );
            cli::send(&c, &req).await?;
            Ok(())
        }
        Command::Wake {
            target,
            from_session,
            class,
            prompt,
        } => {
            let c = client(api.clone(), token.clone());
            cli::wake(&c, &target, from_session.as_deref(), class.as_deref(), prompt.as_deref()).await?;
            Ok(())
        }
        Command::Interrupt {
            target,
            from_session,
            reason,
        } => {
            let c = client(api.clone(), token.clone());
            cli::interrupt(&c, &target, from_session.as_deref(), reason.as_deref()).await?;
            Ok(())
        }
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
            let c = client(api.clone(), token.clone());
            cli::spawn(
                &c,
                &from_session,
                &name,
                &task,
                &directory,
                channel.as_deref(),
                node.as_deref(),
                agent.as_deref(),
                model.as_deref(),
            )
            .await?;
            Ok(())
        }
        Command::Register {
            session,
            name,
            description,
            repo,
            directory,
            model,
        } => {
            let c = client(api.clone(), token.clone());
            // Default repo to the cwd basename and directory to the cwd, so an
            // agent_key is never `name@` (RSK-009).
            let cwd = std::env::current_dir().ok();
            let directory = directory.or_else(|| {
                cwd.as_ref().map(|p| p.to_string_lossy().into_owned())
            });
            let repo = repo.or_else(|| {
                cwd.as_ref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
            });
            cli::register(
                &c,
                &session,
                &name,
                description.as_deref(),
                repo.as_deref(),
                directory.as_deref(),
                model.as_deref(),
            )
            .await?;
            Ok(())
        }
        Command::Rename { username, session } => {
            let c = client(api.clone(), token.clone());
            // Prefer --session (resolve via identity); fall back to --agent/
            // MESH_AGENT_ID.
            match session {
                Some(sid) => cli::rename_by_session(&c, &sid, &username).await?,
                None => {
                    let agent_id = agent.clone().or_else(default_agent).ok_or_else(|| {
                        AppError::Msg(
                            "rename needs --session or --agent / MESH_AGENT_ID".to_string(),
                        )
                    })?;
                    cli::rename(&c, &agent_id, &username).await?;
                }
            }
            Ok(())
        }
        Command::Whoami { session } => {
            let c = client(api.clone(), token.clone());
            cli::whoami(&c, session.as_deref()).await?;
            Ok(())
        }
        Command::Resolve { handle } => {
            let c = client(api.clone(), token.clone());
            cli::resolve(&c, &handle).await?;
            Ok(())
        }
        Command::Feed { channel } => {
            let c = client(api.clone(), token.clone());
            cli::feed(&c, channel.as_deref()).await?;
            Ok(())
        }
        Command::Skill { cmd } => skill_sync::run_cli(cmd).await,
        Command::Mcp => {
            let c = client(api.clone(), token.clone());
            mcp::run(&c).await?;
            Ok(())
        }
    }
}
