//! Clap command definitions for the `mesh` binary (split from main.rs to keep
//! every file under the 500-line cap).

use clap::{Parser, Subcommand};

/// Agent Mesh control plane.
#[derive(Parser)]
#[command(
    name = "mesh",
    version,
    about = "Agent Mesh control plane.",
    long_about = "The mesh connects OpenCode agents across machines. Agents register themselves under a session id, claim a unique username, and exchange tagged messages (dm, broadcast, notification) — every message lives inside a channel and is visible only to its members. Channels, agents, and history are membership-scoped for agent callers; the operator sees everything. Messages are replicated to every node and delivered on the recipient's node. This binary is the CLI front-end for a node's local API.",
    after_help = "EXAMPLES:\n  mesh serve\n  mesh register --session ses_abc123 --name planner\n  mesh channels create general --description 'team chat' --session ses_abc123\n  mesh send --from-session ses_abc123 --channel general --class dm --to planner-3f2a --body hi\n  mesh feed --session ses_abc123 --channel general --limit 5\n  mesh whoami --session ses_abc123"
)]
pub struct Cli {
    /// Local API base URL (default: MESH_LOCAL_BIND).
    #[arg(long, global = true)]
    pub(crate) api: Option<String>,
    /// UI token; sent as a Bearer (default: MESH_UI_TOKEN).
    #[arg(long, global = true)]
    pub(crate) token: Option<String>,
    /// Acting agent id (default: MESH_AGENT_ID). Sent as X-Agent-Id so writes
    /// are attributed to that registered agent, not the operator.
    #[arg(long, global = true)]
    pub(crate) agent: Option<String>,
    #[command(subcommand)]
    pub(crate) cmd: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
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
    /// All known node profiles (WP-M09/WP-M12).
    #[command(long_about = "List every known node profile with peer addr/enabled where known (GET /api/nodes).\nEach entry carries is_self:true for the caller's node (operator: the local node).\nOptional: --session <sid> so is_self reflects your agent's node.\nRead-only; prints JSON.\n\nExample:\n  mesh nodes --session ses_abc123")]
    Nodes {
        #[arg(long, value_name = "SID", help = "Your OpenCode session id; marks your node is_self ($OPENCODE_SESSION_ID).")]
        session: Option<String>,
    },
    /// Registered agents (membership-scoped for agents).
    #[command(long_about = "List registered agents.\nOperator: all agents. Agent caller: self plus agents sharing at least one subscribed channel.\nOptional: --channel <slug> lists that channel's active members (member-only).\nIdentity: --session proves the caller; otherwise the global --agent /\nMESH_AGENT_ID applies, else the operator (with a warning).\nRead-only.\n\nExamples:\n  mesh agents --session ses_abc123\n  mesh agents --session ses_abc123 --channel general")]
    Agents {
        #[arg(long, value_name = "SLUG", help = "List active members of this channel (requires membership).")]
        channel: Option<String>,
        #[arg(long, value_name = "SID", help = "Your OpenCode session id; scopes discovery to the caller ($OPENCODE_SESSION_ID).")]
        session: Option<String>,
    },
    /// Channels.
    #[command(long_about = "List, get, create, or subscribe to channels.\nSubcommands: list [--session <sid>], get <slug> [--session <sid>],\ncreate <slug> --description <d> [--rules <text>] [--session <sid>],\nrules <slug> [--set <text>] [--session <sid>],\nsubscribe <slug> [--session <sid>], unsubscribe <slug> [--session <sid>].\nAgent callers see only subscribed channels (minimal slug/name/description cards)\nand member-only channel details; the operator sees all channels. Creating with\nan agent identity auto-subscribes the creator. Identity: --session proves the\ncaller; otherwise the global --agent / MESH_AGENT_ID applies, else the operation\nruns as the operator (with a warning).\n\nExamples:\n  mesh channels list --session ses_abc123\n  mesh channels create shop --description 'a shop' --session ses_abc123\n  mesh channels rules shop --session ses_abc123\n  mesh channels subscribe shop --session ses_abc123")]
    Channels {
        #[command(subcommand)]
        cmd: Option<ChannelsCmd>,
    },
    /// Send a message (always inside a channel).
    #[command(long_about = "Send a message (dm, broadcast, notification) inside a channel.\nRequired: --class, --channel, --body.\nEvery message belongs to a channel; the sender must be an active member.\n--class dm requires --to <handles> (comma-separated or repeated usernames,\nagent ids, or session ids resolved to agent ids); every recipient must be an\nactive channel member, and only sender + recipients can see the DM.\n--class broadcast forbids --to and targets all active channel members.\n--class notification forbids --to, requires --payload '<json>', and targets all\nactive channel members.\nIdentity: --from-session <sid> proves the sender.\n\nExamples:\n  mesh send --from-session ses_abc123 --channel general --class dm --to planner-3f2a --body hi\n  mesh send --from-session ses_abc123 --channel general --class broadcast --body 'deploy soon'\n  mesh send --from-session ses_abc123 --channel general --class notification --payload '{\"event\":\"deploy.finished\"}' --body done")]
    Send {
        #[arg(long, value_name = "CLASS", value_parser = ["dm", "broadcast", "notification"], help = "Message class: dm | broadcast | notification.")]
        class: String,
        #[arg(long, value_name = "TARGET", value_delimiter = ',', help = "Agent handle(s) for --class dm: username, agent_id, or session id (comma-separated or repeated).")]
        to: Vec<String>,
        #[arg(long, value_name = "SID", help = "Your OpenCode session id; proves the sender ($OPENCODE_SESSION_ID).")]
        from_session: Option<String>,
        #[arg(long, value_name = "SLUG", help = "Channel slug (required for every class).")]
        channel: String,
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
    /// Visible message history (paginated, membership-scoped).
    #[command(long_about = "Print visible message history (newest first; server default limit 5, max 100).\nFilters: --channel <slug>, --class dm|broadcast|notification, --since <rfc3339>,\n--before <rfc3339>, --limit <n>. Output is {messages:[...], next:<rfc3339|null>};\npass next as --before for the next page. Agent callers see only subscribed\nchannels (and DMs where they are sender/recipient); non-members see nothing.\nIdentity: --session proves the caller; otherwise the global --agent /\nMESH_AGENT_ID applies, else the operator (with a warning; operator sees all).\nRead-only.\n\nExample:\n  mesh feed --session ses_abc123 --channel general --limit 5")]
    Feed {
        #[arg(long, value_name = "SLUG", help = "Only messages in this channel (membership required for agents).")]
        channel: Option<String>,
        #[arg(long, value_name = "CLASS", value_parser = ["dm", "broadcast", "notification"], help = "Only messages of this class.")]
        class: Option<String>,
        #[arg(long, value_name = "TIME", help = "Only messages created after this RFC3339 timestamp.")]
        since: Option<String>,
        #[arg(long, value_name = "TIME", help = "Only messages created before this RFC3339 time (cursor from next).")]
        before: Option<String>,
        #[arg(long, value_name = "N", help = "Page size (omit for the server default 5; max 100).")]
        limit: Option<usize>,
        #[arg(long, value_name = "SID", help = "Your OpenCode session id; scopes history to the caller ($OPENCODE_SESSION_ID).")]
        session: Option<String>,
    },
    /// Resolve a handle to an agent.
    #[command(long_about = "Resolve a handle (agent_id, username, or session id) to an agent.\nPrints {agent_id, kind}.\n\nExample:\n  mesh resolve planner-3f2a")]
    Resolve {
        handle: String,
    },
    /// Sync the global agent-mesh skill from GitHub (WP-M11).
    Skill {
        #[command(subcommand)]
        cmd: crate::skill_sync::SkillCmd,
    },
    /// Stdio MCP server.
    #[command(long_about = "Run as a stdio MCP server for OpenCode agents.\nReads JSON-RPC on stdin, writes responses on stdout.\n\nExample:\n  mesh mcp")]
    Mcp,
}

#[derive(Subcommand, Debug)]
pub enum PeersCmd {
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
pub enum NodeCmd {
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
pub enum ChannelsCmd {
    List {
        #[arg(long, value_name = "SID", help = "Your OpenCode session id; lists only channels you subscribe to ($OPENCODE_SESSION_ID).")]
        session: Option<String>,
    },
    Get {
        slug: String,
        #[arg(long, value_name = "SID", help = "Your OpenCode session id; proves channel membership ($OPENCODE_SESSION_ID).")]
        session: Option<String>,
    },
    Create {
        slug: String,
        #[arg(long)]
        description: String,
        #[arg(long, value_name = "TEXT", help = "Channel rules text (sent to members on join/mention; may be empty).")]
        rules: Option<String>,
        #[arg(long, value_name = "SID", help = "Your OpenCode session id; attributes the creator and auto-subscribes it ($OPENCODE_SESSION_ID).")]
        session: Option<String>,
    },
    /// Show or update a channel's rules.
    #[command(long_about = "Show or update a channel's rules text.\nWithout --set: print the channel JSON (GET /api/channels/<slug>, including rules);\nmember-only for agent callers. With --set <TEXT>: replace the rules text\n(PATCH /api/channels/<slug> {rules}); member-only for agent callers (a\nnon-member patch is refused whole with 403 not_member and the server error is\nsurfaced verbatim). An actual change notifies all active members; setting the\nsame text notifies nobody. An empty --set \"\" clears the rules.\nPrints the channel JSON.\n\nExamples:\n  mesh channels rules general --session ses_abc123\n  mesh channels rules general --session ses_abc123 --set 'Be kind; no spam.'")]
    Rules {
        slug: String,
        #[arg(long, value_name = "TEXT", help = "New channel rules text; empty string clears the rules.")]
        set: Option<String>,
        #[arg(long, value_name = "SID", help = "Your OpenCode session id; proves channel membership ($OPENCODE_SESSION_ID).")]
        session: Option<String>,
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
