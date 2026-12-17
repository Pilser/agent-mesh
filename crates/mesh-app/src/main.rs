//! WP-M07 `mesh` binary: serve + CLI + MCP fronts. One binary, one core, three
//! fronts. `serve` owns the process and the DB; the CLI and MCP modes are HTTP
//! clients of the local API and never open the DB (C-2).

mod args;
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

pub use args::{Cli, Command};
use args::{ChannelsCmd, NodeCmd, PeersCmd};

use std::time::Duration;

use clap::Parser;

use crate::client::{default_agent, default_api, default_token, ApiClient};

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
        Command::Nodes { session } => {
            let c = client(api.clone(), token.clone());
            cli::nodes(&c, session.as_deref()).await?;
            Ok(())
        }
        Command::Agents { channel, session } => {
            let c = client(api.clone(), token.clone());
            cli::agents(&c, channel.as_deref(), session.as_deref()).await?;
            Ok(())
        }
        Command::Channels { cmd } => {
            let c = client(api.clone(), token.clone());
            match cmd.unwrap_or(ChannelsCmd::List { session: None }) {
                ChannelsCmd::List { session } => {
                    cli::channels_list(&c, session.as_deref()).await?
                }
                ChannelsCmd::Get { slug, session } => {
                    cli::channels_get(&c, &slug, session.as_deref()).await?
                }
                ChannelsCmd::Create {
                    slug,
                    description,
                    rules,
                    session,
                } => {
                    cli::channels_create(
                        &c,
                        &slug,
                        &description,
                        rules.as_deref(),
                        session.as_deref(),
                    )
                    .await?
                }
                ChannelsCmd::Rules { slug, set, session } => {
                    cli::channels_rules(&c, &slug, set.as_deref(), session.as_deref())
                        .await?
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
            let payload = match payload {
                Some(p) => Some(
                    serde_json::from_str(&p).map_err(|e| {
                        AppError::Msg(format!("--payload is not valid JSON: {e}"))
                    })?,
                ),
                None => None,
            };
            cli::validate_send(&class, &to, payload.as_ref())?;
            let recipients = if class == "dm" {
                cli::resolve_recipients(&c, &to).await?
            } else {
                Vec::new()
            };
            let req = cli::SendRequest::new(
                class,
                channel,
                recipients,
                body,
                payload,
                silent,
                from_session,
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
        Command::Feed {
            channel,
            class,
            since,
            before,
            limit,
            session,
        } => {
            let c = client(api.clone(), token.clone());
            cli::feed(
                &c,
                channel.as_deref(),
                class.as_deref(),
                since.as_deref(),
                before.as_deref(),
                limit,
                session.as_deref(),
            )
            .await?;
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
