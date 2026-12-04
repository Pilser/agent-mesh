//! WP-M07 `mesh` binary: serve + CLI + MCP fronts. One binary, one core, three
//! fronts. `serve` owns the process and the DB; the CLI and MCP modes are HTTP
//! clients of the local API and never open the DB (C-2).

mod client;
mod cli;
mod config;
mod mcp;
mod serve;

use std::time::Duration;

use clap::{Parser, Subcommand};
use mesh_store::MeshStore;

use crate::client::{default_agent, default_api, default_token, ApiClient};
use crate::config::MeshConfig;

/// Agent Mesh control plane.
#[derive(Parser)]
#[command(name = "mesh", version, about)]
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

#[derive(Subcommand)]
enum Command {
    /// Create the data dir, identity, and empty DB (bootstrap; no server).
    Init,
    /// Boot the node daemon.
    Serve {
        /// Sync loop tick in seconds.
        #[arg(long, default_value_t = 15)]
        tick: u64,
    },
    /// Health + sync status.
    Status,
    /// Peer table.
    Peers {
        #[command(subcommand)]
        cmd: Option<PeersCmd>,
    },
    /// Registered agents.
    Agents {
        #[arg(long)]
        channel: Option<String>,
    },
    /// Channels.
    Channels {
        #[command(subcommand)]
        cmd: Option<ChannelsCmd>,
    },
    /// Send a message.
    Send {
        #[arg(long)]
        class: String,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        channel: Option<String>,
        #[arg(long)]
        body: String,
        #[arg(long)]
        payload: Option<String>,
        #[arg(long)]
        silent: bool,
    },
    /// Recent messages.
    Feed {
        #[arg(long)]
        channel: Option<String>,
    },
    /// Stdio MCP server.
    Mcp,
}

#[derive(Subcommand)]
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

#[derive(Subcommand)]
enum ChannelsCmd {
    List,
    Create {
        slug: String,
        #[arg(long)]
        description: String,
    },
    Subscribe {
        slug: String,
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
    init_tracing();
    let cli = Cli::parse();
    let Cli { api, token, agent, cmd } = cli;
    let client = |api: Option<String>, token: Option<String>| -> ApiClient {
        ApiClient::new(api.unwrap_or_else(default_api), token.or_else(default_token))
            .with_agent(agent.clone().or_else(default_agent))
    };

    match cmd {
        Command::Init => init_cmd().await,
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
                ChannelsCmd::Subscribe { slug } => {
                    cli::channels_subscribe(&c, &slug).await?
                }
            }
            Ok(())
        }
        Command::Send {
            class,
            to,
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
            let req = cli::SendRequest::new(
                class,
                to,
                channel,
                body,
                payload,
                silent,
            );
            cli::send(&c, &req).await?;
            Ok(())
        }
        Command::Feed { channel } => {
            let c = client(api.clone(), token.clone());
            cli::feed(&c, channel.as_deref()).await?;
            Ok(())
        }
        Command::Mcp => {
            let c = client(api.clone(), token.clone());
            mcp::run(&c).await?;
            Ok(())
        }
    }
}


async fn init_cmd() -> Result<(), AppError> {
    let cfg = config::load()?;
    config::ensure_data_dir_mode(&cfg.data_dir)?;
    // Bootstrap: opening the store mints the node identity and an empty DB.
    // This is the one allowed pre-serve open.
    let store = MeshStore::open(&cfg.db_path).await?;
    write_identity(&cfg, &store).await?;
    println!("{}", store.node_id().as_str());
    Ok(())
}

/// Mirror the DB's node identity into the informational identity file (0600).
async fn write_identity(cfg: &MeshConfig, store: &MeshStore) -> Result<(), AppError> {
    let ident = serde_json::json!({
        "node_id": store.node_id().as_str(),
        "created_at": chrono::Utc::now().to_rfc3339(),
    });
    std::fs::write(&cfg.identity_path, serde_json::to_string_pretty(&ident)?)?;
    set_0600(&cfg.identity_path);
    Ok(())
}

#[cfg(unix)]
fn set_0600(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn set_0600(_: &std::path::Path) {}

fn init_tracing() {
    let level = std::env::var("MESH_LOG_LEVEL").unwrap_or_else(|_| "info".into());
    let filter = tracing_subscriber::filter::EnvFilter::try_new(&level)
        .unwrap_or_else(|_| tracing_subscriber::filter::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(filter)
        .init();
}
