//! WP-M07/WP-M12 CLI subcommand implementations — thin clients of the local API.

mod feed;
mod send;

pub use feed::{feed, feed_path};
pub use send::{resolve_recipients, send, validate_send, SendRequest};

use serde_json::{json, Value};

use crate::client::{ApiClient, CliError};

pub(crate) fn print_json(v: &Value) -> Result<(), CliError> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

/// Resolve `--session` to an agent_id and return a client carrying that
/// `X-Agent-Id`. Without a session, fall back to the client's configured
/// agent (`--agent`/`MESH_AGENT_ID`); when neither exists and `gerund` is
/// given, warn on stderr that the operation runs as the operator.
pub(crate) async fn scoped_session(
    client: &ApiClient,
    session: Option<&str>,
    gerund: Option<&str>,
) -> Result<Option<ApiClient>, CliError> {
    if let Some(sid) = session {
        let agent_id = resolve_agent_id_by_session(client, sid).await?;
        return Ok(Some(client.with_agent_id(&agent_id)));
    }
    if let Some(gerund) = gerund {
        if !client.has_agent() {
            eprintln!(
                "warning: no agent identity given (--session/--agent); {gerund} as operator"
            );
        }
    }
    Ok(None)
}

pub async fn status(client: &ApiClient) -> Result<(), CliError> {
    let h = client.get("/api/health").await?;
    let s = client.get("/api/sync/status").await?;
    print_json(&json!({ "health": h, "sync": s }))
}

/// WP-M09: print the local node's profile (`GET /api/node`).
pub async fn node(client: &ApiClient) -> Result<(), CliError> {
    let v = client.get("/api/node").await?;
    print_json(&v)
}

/// WP-M09/WP-M12: list all known node profiles (`GET /api/nodes`). Optional
/// `--session` scopes the caller so the response marks their node `is_self`.
pub async fn nodes(client: &ApiClient, session: Option<&str>) -> Result<(), CliError> {
    let scoped = scoped_session(client, session, Some("listing nodes")).await?;
    let acting = scoped.as_ref().unwrap_or(client);
    let v = acting.get("/api/nodes").await?;
    print_json(&v)
}

/// WP-M09: update the local node's profile (`POST /api/node`). Any subset of
/// fields may be given; absent fields are omitted so the server leaves them
/// unchanged (empty string is allowed and sent verbatim). `from_session`
/// proves a local-agent caller; otherwise the header caller (or operator)
/// applies (N-3).
pub async fn node_update(
    client: &ApiClient,
    name: Option<&str>,
    description: Option<&str>,
    from_session: Option<&str>,
) -> Result<(), CliError> {
    let mut body = json!({});
    if let Some(n) = name {
        body["name"] = json!(n);
    }
    if let Some(d) = description {
        body["description"] = json!(d);
    }
    if let Some(s) = from_session {
        body["from_session"] = json!(s);
    }
    let v = client.post("/api/node", body).await?;
    print_json(&v)
}

/// WP-M12: list agents visible to the caller (self + co-members for an agent;
/// all for the operator). `--channel` lists that channel's active members and
/// requires membership.
pub async fn agents(
    client: &ApiClient,
    channel: Option<&str>,
    session: Option<&str>,
) -> Result<(), CliError> {
    let scoped = scoped_session(client, session, Some("listing agents")).await?;
    let acting = scoped.as_ref().unwrap_or(client);
    let path = match channel {
        Some(c) => format!("/api/agents?channel={c}"),
        None => "/api/agents".to_string(),
    };
    let v = acting.get(&path).await?;
    print_json(&v)
}

pub async fn peers_list(client: &ApiClient) -> Result<(), CliError> {
    let v = client.get("/api/peers").await?;
    print_json(&v)
}

pub async fn peers_add(
    client: &ApiClient,
    node_id: &str,
    addr: &str,
) -> Result<(), CliError> {
    let v = client
        .post("/api/peers", json!({ "node_id": node_id, "addr": addr }))
        .await?;
    print_json(&v)
}

pub async fn peers_remove(client: &ApiClient, id: &str) -> Result<(), CliError> {
    let v = client.delete(&format!("/api/peers/{id}")).await?;
    print_json(&v)
}

/// WP-M12: list channels visible to the caller (agent: subscribed minimal
/// cards; operator: full list).
pub async fn channels_list(client: &ApiClient, session: Option<&str>) -> Result<(), CliError> {
    let scoped = scoped_session(client, session, Some("listing channels")).await?;
    let acting = scoped.as_ref().unwrap_or(client);
    let v = acting.get("/api/channels").await?;
    print_json(&v)
}

/// WP-M12: one channel + subscriber_count (member-only for an agent).
pub async fn channels_get(
    client: &ApiClient,
    slug: &str,
    session: Option<&str>,
) -> Result<(), CliError> {
    let scoped = scoped_session(client, session, Some("reading a channel")).await?;
    let acting = scoped.as_ref().unwrap_or(client);
    let v = acting.get(&format!("/api/channels/{slug}")).await?;
    print_json(&v)
}

/// Build the `POST /api/channels` body. `rules` is included only when
/// present (an explicit empty string is sent, matching server `Some("")`).
pub fn channels_create_body(slug: &str, description: &str, rules: Option<&str>) -> Value {
    let mut body = json!({ "slug": slug, "description": description });
    if let Some(r) = rules {
        body["rules"] = json!(r);
    }
    body
}

/// Create a channel. With an agent identity (session/--agent) the server
/// attributes `creator_agent` and auto-subscribes the creator; `--rules`, when
/// given, is sent by DM to the creator and later joiners/mentioned members.
pub async fn channels_create(
    client: &ApiClient,
    slug: &str,
    description: &str,
    rules: Option<&str>,
    session: Option<&str>,
) -> Result<(), CliError> {
    let scoped = scoped_session(client, session, Some("creating a channel")).await?;
    let acting = scoped.as_ref().unwrap_or(client);
    let v = acting
        .post("/api/channels", channels_create_body(slug, description, rules))
        .await?;
    print_json(&v)
}

/// Build the `PATCH /api/channels/<slug>` body for a rules change. An empty
/// string clears the rules server-side (`Some("")`).
pub fn channels_rules_patch_body(rules: &str) -> Value {
    json!({ "rules": rules })
}

/// Show (no `--set`) or update (`--set <text>`) a channel's rules. Show is the
/// member-only `GET /api/channels/<slug>` (full channel JSON incl. rules);
/// set is `PATCH` with `{rules}` — non-member agents get the server's 403
/// refusal verbatim via `CliError`, and an actual change notifies members.
pub async fn channels_rules(
    client: &ApiClient,
    slug: &str,
    set: Option<&str>,
    session: Option<&str>,
) -> Result<(), CliError> {
    let gerund = if set.is_some() {
        "updating channel rules"
    } else {
        "reading channel rules"
    };
    let scoped = scoped_session(client, session, Some(gerund)).await?;
    let acting = scoped.as_ref().unwrap_or(client);
    let path = format!("/api/channels/{slug}");
    let v = match set {
        Some(rules) => acting.patch(&path, channels_rules_patch_body(rules)).await?,
        None => acting.get(&path).await?,
    };
    print_json(&v)
}

/// POST `<slug>/<verb>` as the agent resolved from `session` when given
/// (via `POST /api/identity`, like `rename_by_session`), else as the
/// client's configured agent (`--agent`/`MESH_AGENT_ID`), else the
/// operator — with a stderr warning, since an agent that meant to
/// subscribe itself would otherwise silently subscribe the operator.
async fn channel_subscription(
    client: &ApiClient,
    slug: &str,
    session: Option<&str>,
    verb: &str,
) -> Result<(), CliError> {
    let gerund = if verb == "subscribe" {
        "subscribing"
    } else {
        "unsubscribing"
    };
    let scoped = scoped_session(client, session, Some(gerund)).await?;
    let acting = scoped.as_ref().unwrap_or(client);
    let v = acting
        .post(&format!("/api/channels/{slug}/{verb}"), json!({}))
        .await?;
    print_json(&v)
}

pub async fn channels_subscribe(
    client: &ApiClient,
    slug: &str,
    session: Option<&str>,
) -> Result<(), CliError> {
    channel_subscription(client, slug, session, "subscribe").await
}

pub async fn channels_unsubscribe(
    client: &ApiClient,
    slug: &str,
    session: Option<&str>,
) -> Result<(), CliError> {
    channel_subscription(client, slug, session, "unsubscribe").await
}

/// CR-002 A: request a node-policy-gated wake. Body `{ target, from_session,
/// class }`; prints the `{started, reason}` result.
pub async fn wake(
    client: &ApiClient,
    target: &str,
    from_session: Option<&str>,
    class: Option<&str>,
    prompt: Option<&str>,
) -> Result<(), CliError> {
    let mut body = json!({
        "target": target,
        "from_session": from_session,
        "class": class.unwrap_or("dm"),
    });
    if let Some(p) = prompt {
        body["prompt"] = json!(p);
    }
    let v = client.post_wake(body).await?;
    print_json(&v)
}

/// CR-002 B: request an interrupt. Body `{ target, from_session, reason? }`;
/// prints the `{interrupted}` result. When the node requires a reason and none
/// is given, the server refuses and that error surfaces unchanged.
pub async fn interrupt(
    client: &ApiClient,
    target: &str,
    from_session: Option<&str>,
    reason: Option<&str>,
) -> Result<(), CliError> {
    let body = json!({
        "target": target,
        "from_session": from_session,
        "reason": reason,
    });
    let v = client.post_interrupt(body).await?;
    print_json(&v)
}

/// WP-M10: build the `POST /api/spawn` body. Required fields are always
/// present; absent optionals are omitted entirely (not sent as null), so the
/// server applies its defaults (creator's node, no birth channel, …).
/// Shared by the CLI and the MCP `mesh_spawn` tool.
pub fn spawn_body(
    from_session: Option<&str>,
    name: &str,
    task: &str,
    directory: &str,
    channel: Option<&str>,
    node: Option<&str>,
    agent: Option<&str>,
    model: Option<&str>,
) -> Value {
    let mut body = json!({
        "name": name,
        "task": task,
        "directory": directory,
    });
    if let Some(s) = from_session {
        body["from_session"] = json!(s);
    }
    if let Some(c) = channel {
        body["channel"] = json!(c);
    }
    if let Some(n) = node {
        body["node"] = json!(n);
    }
    if let Some(a) = agent {
        body["agent"] = json!(a);
    }
    if let Some(m) = model {
        body["model"] = json!(m);
    }
    body
}

/// WP-M10: request creation of a new agent on a node. POSTs `/api/spawn` and
/// prints the result verbatim: `{agent_id, username, session_id, node_id,
/// started}` on success, `{started:false, reason}` when no slot is free
/// (a 200, distinct from a refusal). Refusals (`{error:{code,message}}`)
/// surface as `CliError::Api` carrying the server body, like `wake`.
#[allow(clippy::too_many_arguments)]
pub async fn spawn(
    client: &ApiClient,
    from_session: &str,
    name: &str,
    task: &str,
    directory: &str,
    channel: Option<&str>,
    node: Option<&str>,
    agent: Option<&str>,
    model: Option<&str>,
) -> Result<(), CliError> {
    let body = spawn_body(
        Some(from_session),
        name,
        task,
        directory,
        channel,
        node,
        agent,
        model,
    );
    let v = client.post("/api/spawn", body).await?;
    print_json(&v)
}

/// Register (or upsert) an agent under a session id. POSTs to `/api/identity`
/// (registers on first sight) and prints the returned {agent_id, username,
/// agent_key}.
pub async fn register(
    client: &ApiClient,
    session: &str,
    name: &str,
    description: Option<&str>,
    repo: Option<&str>,
    directory: Option<&str>,
    model: Option<&str>,
) -> Result<(), CliError> {
    let mut body = json!({ "session_id": session, "name": name });
    if let Some(d) = description {
        body["description"] = json!(d);
    }
    if let Some(r) = repo {
        body["repo"] = json!(r);
    }
    if let Some(dir) = directory {
        body["directory"] = json!(dir);
    }
    if let Some(m) = model {
        body["model"] = json!(m);
    }
    let v = client.post("/api/identity", body).await?;
    let agent_id = v.get("agent_id").cloned().unwrap_or(Value::Null);
    let username = v.get("username").cloned().unwrap_or(Value::Null);
    let agent_key = v.get("agent_key").cloned().unwrap_or(Value::Null);
    print_json(&json!({
        "agent_id": agent_id,
        "username": username,
        "agent_key": agent_key,
    }))
}

/// Rename an agent (agent_id → new username). Old username becomes a retired
/// alias (api.md §2).
pub async fn rename(
    client: &ApiClient,
    agent_id: &str,
    username: &str,
) -> Result<(), CliError> {
    let v = client
        .post(
            &format!("/api/agents/{agent_id}/username"),
            json!({ "username": username }),
        )
        .await?;
    print_json(&v)
}

/// Resolve a session id to an agent_id via `POST /api/identity`.
pub async fn resolve_agent_id_by_session(
    client: &ApiClient,
    session: &str,
) -> Result<String, CliError> {
    let ident = client
        .post("/api/identity", json!({ "session_id": session }))
        .await?;
    ident
        .get("agent_id")
        .and_then(|a| a.as_str())
        .map(str::to_string)
        .ok_or_else(|| {
            CliError::Msg(format!(
                "identity for session {session} returned no agent_id"
            ))
        })
}

/// Resolve a session id to its agent, then rename. Used when the caller only
/// knows its session id (preferred over --agent).
pub async fn rename_by_session(
    client: &ApiClient,
    session: &str,
    username: &str,
) -> Result<(), CliError> {
    let agent_id = resolve_agent_id_by_session(client, session).await?;
    rename(client, &agent_id, username).await
}

/// Resolve and print identity for a session (or the operator when omitted).
pub async fn whoami(client: &ApiClient, session: Option<&str>) -> Result<(), CliError> {
    let body = match session {
        Some(s) => json!({ "session_id": s }),
        None => json!({}),
    };
    let v = client.post("/api/identity", body).await?;
    print_json(&v)
}

/// Resolve a handle (agent_id / username / session) to {agent_id, kind}.
pub async fn resolve(client: &ApiClient, handle: &str) -> Result<(), CliError> {
    let v = client.get(&format!("/api/resolve/{handle}")).await?;
    print_json(&v)
}

#[cfg(test)]
mod tests;
