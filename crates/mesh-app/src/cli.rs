//! WP-M07 CLI subcommand implementations — thin clients of the local API.

use serde::Serialize;
use serde_json::{json, Value};

use crate::client::{ApiClient, CliError};

/// The frozen client-supplied send body. Server-set fields (`id`, `sender`,
/// `created_at`, `origin_node`) are intentionally absent (A-3).
#[derive(Debug, Serialize)]
pub struct SendRequest {
    pub class: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipient: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub silent: bool,
    /// The sender's OpenCode session id; the server resolves it to an agent and
    /// stamps `sender` from it (api.md §2 identity on send).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_session: Option<String>,
    /// Recipient form: agent_id, username, session id, or `all` (broadcast/
    /// notification only). Resolved by the protocol §1 addressing table.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

impl SendRequest {
    pub fn new(
        class: String,
        recipient: Option<String>,
        channel: Option<String>,
        body: String,
        payload: Option<Value>,
        silent: bool,
        from_session: Option<String>,
        to: Option<String>,
    ) -> Self {
        Self {
            class,
            recipient,
            channel,
            body,
            payload,
            silent,
            from_session,
            to,
        }
    }

    pub fn as_value(&self) -> Result<Value, CliError> {
        Ok(serde_json::to_value(self)?)
    }
}

fn print_json(v: &Value) -> Result<(), CliError> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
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

/// WP-M09: list all known node profiles (`GET /api/nodes`).
pub async fn nodes(client: &ApiClient) -> Result<(), CliError> {
    let v = client.get("/api/nodes").await?;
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

pub async fn agents(client: &ApiClient, channel: Option<&str>) -> Result<(), CliError> {
    let path = match channel {
        Some(c) => format!("/api/agents?channel={c}"),
        None => "/api/agents".to_string(),
    };
    let v = client.get(&path).await?;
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

pub async fn channels_list(client: &ApiClient) -> Result<(), CliError> {
    let v = client.get("/api/channels").await?;
    print_json(&v)
}

pub async fn channels_create(
    client: &ApiClient,
    slug: &str,
    description: &str,
) -> Result<(), CliError> {
    let v = client
        .post("/api/channels", json!({ "slug": slug, "description": description }))
        .await?;
    print_json(&v)
}

pub async fn channels_subscribe(client: &ApiClient, slug: &str) -> Result<(), CliError> {
    let v = client
        .post(&format!("/api/channels/{slug}/subscribe"), json!({}))
        .await?;
    print_json(&v)
}

pub async fn send(client: &ApiClient, req: &SendRequest) -> Result<(), CliError> {
    let v = client.post("/api/messages", req.as_value()?).await?;
    print_json(&v)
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

/// Resolve a session id to its agent, then rename. Used when the caller only
/// knows its session id (preferred over --agent).
pub async fn rename_by_session(
    client: &ApiClient,
    session: &str,
    username: &str,
) -> Result<(), CliError> {
    let ident = client
        .post("/api/identity", json!({ "session_id": session }))
        .await?;
    let agent_id = ident.get("agent_id").and_then(|a| a.as_str()).ok_or_else(|| {
        CliError::Msg(format!(
            "identity for session {session} returned no agent_id"
        ))
    })?;
    rename(client, agent_id, username).await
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

pub async fn feed(client: &ApiClient, channel: Option<&str>) -> Result<(), CliError> {
    let path = match channel {
        Some(c) => format!("/api/messages?channel={c}"),
        None => "/api/messages".to_string(),
    };
    let v = client.get(&path).await?;
    print_json(&v)
}

#[cfg(test)]
mod tests {
    use super::*;

    // invariant: A-3 — the send body carries only client-supplied fields; with
    // from_session+to present, exactly those keys appear and never server-minted
    // fields (id/sender/created_at/origin_node).
    #[test]
    fn send_body_from_session_to_no_server_minted_fields() {
        let req = SendRequest::new(
            "dm".into(),
            None,
            None,
            "hi".into(),
            None,
            false,
            Some("ses_abc".into()),
            Some("planner-3f2a".into()),
        );
        let obj = req.as_value().unwrap();
        let obj = obj.as_object().unwrap();
        for k in obj.keys() {
            assert!(
                ["class", "recipient", "channel", "body", "payload", "silent", "from_session", "to"]
                    .contains(&k.as_str()),
                "unexpected key {k}"
            );
            assert!(
                !matches!(k.as_str(), "id" | "sender" | "created_at" | "origin_node"),
                "server-minted field leaked: {k}"
            );
        }
        assert_eq!(obj["class"], "dm");
        assert_eq!(obj["from_session"], "ses_abc");
        assert_eq!(obj["to"], "planner-3f2a");
        assert_eq!(obj["body"], "hi");
        // silent:false is omitted; the server defaults to wake (silent=false).
        assert!(obj.get("silent").is_none());
    }

    #[test]
    fn send_body_omits_absent_from_session_and_to() {
        let req = SendRequest::new(
            "dm".into(),
            Some("ag_1".into()),
            None,
            "hi".into(),
            None,
            false,
            None,
            None,
        );
        let obj = req.as_value().unwrap();
        assert!(obj.get("from_session").is_none());
        assert!(obj.get("to").is_none());
        assert_eq!(obj["recipient"], "ag_1");
    }

    #[test]
    fn channel_send_shape() {
        let req = SendRequest::new(
            "channel".into(),
            None,
            Some("shop".into()),
            "hello".into(),
            Some(json!({"prio": 1})),
            true,
            None,
            None,
        );
        let v = req.as_value().unwrap();
        assert_eq!(v["class"], "channel");
        assert_eq!(v["channel"], "shop");
        assert_eq!(v["payload"]["prio"], 1);
        assert_eq!(v["silent"], serde_json::Value::Bool(true));
        assert!(v.get("recipient").is_none());
    }

    // WP-M10: spawn body carries the required fields; absent optionals are
    // omitted entirely (never null), present ones are sent verbatim.
    #[test]
    fn spawn_body_required_only_omits_optionals() {
        let v = spawn_body(
            Some("ses_src"),
            "reviewer",
            "review the api",
            "/data/workspace/api",
            None,
            None,
            None,
            None,
        );
        let obj = v.as_object().unwrap();
        assert_eq!(obj.len(), 4);
        assert_eq!(v["from_session"], "ses_src");
        assert_eq!(v["name"], "reviewer");
        assert_eq!(v["task"], "review the api");
        assert_eq!(v["directory"], "/data/workspace/api");
        for k in ["channel", "node", "agent", "model"] {
            assert!(obj.get(k).is_none(), "unexpected key {k}");
        }
    }

    #[test]
    fn spawn_body_sends_present_optionals() {
        let v = spawn_body(
            Some("ses_src"),
            "reviewer",
            "review the api",
            "/data/workspace/api",
            Some("general"),
            Some("n2"),
            Some("plan"),
            Some("provider/model"),
        );
        assert_eq!(v["channel"], "general");
        assert_eq!(v["node"], "n2");
        assert_eq!(v["agent"], "plan");
        assert_eq!(v["model"], "provider/model");
    }
}
