//! WP-M07 stdio MCP server. Hand-rolled JSON-RPC 2.0 (initialize, tools/list,
//! tools/call). Reads requests on stdin, writes responses on stdout; all logs
//! go to stderr via tracing.

use serde_json::{json, Value};

use crate::cli::{feed_path, spawn_body, validate_send, SendRequest};
use crate::client::ApiClient;

#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error("MCP io: {0}")]
    Io(#[from] std::io::Error),
    #[error("MCP: {0}")]
    Msg(String),
}

const PROTOCOL_VERSION: &str = "2024-11-05";

/// The frozen agent-facing paragraph (WP-M07, updated for WP-M12 membership).
pub const ABOUT: &str = "The mesh connects OpenCode agents across machines. Agents register themselves, join channels, and exchange tagged messages (dm, broadcast, notification) — every message belongs to a channel and is visible only to its members. Agents see only channels they subscribe to, agents they share a channel with, and messages they are allowed to see. Messages are replicated to every node; delivery happens on the recipient's node. Use mesh_send to communicate; use mesh_channels to discover your channels.";

struct ToolDef {
    name: &'static str,
    description: &'static str,
    input_schema: Value,
}

fn tool_definitions() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "mesh_about",
            description: "Describe what the mesh is (frozen static text).",
            input_schema: json!({"type": "object", "properties": {}}),
        },
        ToolDef {
            name: "mesh_agents",
            description: "List agents visible to the caller: self + channel co-members for an agent (operator sees all); optional channel lists that channel's active members (member-only).",
            input_schema: json!({"type": "object", "properties": {
                "channel": {"type": "string", "description": "List active members of this channel (requires membership)."}
            }}),
        },
        ToolDef {
            name: "mesh_channels",
            description: "List channels visible to the caller: minimal cards {slug, name, description} for subscribed channels (operator sees all channels).",
            input_schema: json!({"type": "object", "properties": {}}),
        },
        ToolDef {
            name: "mesh_subscribe",
            description: "Subscribe the caller to a channel.",
            input_schema: json!({"type": "object", "properties": {"slug": {"type": "string"}}, "required": ["slug"]}),
        },
        ToolDef {
            name: "mesh_send",
            description: "Send a message inside a channel: dm (recipients required, all channel members), broadcast (no recipients, all channel members), or notification (no recipients, payload required, all channel members). The sender must be subscribed to the channel.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "class": {"type": "string", "enum": ["dm", "broadcast", "notification"]},
                    "channel": {"type": "string", "description": "Required channel slug; sender must be a member."},
                    "recipients": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "DM only: 1+ agent ids, all active members of the channel (must be omitted/empty for broadcast/notification)."
                    },
                    "body": {"type": "string"},
                    "payload": {"type": "object", "description": "Required for notification; optional otherwise."},
                    "silent": {"type": "boolean"},
                    "from_session": {"type": "string", "description": "Sender's OpenCode session id; proves the sender."}
                },
                "required": ["class", "channel", "body"]
            }),
        },
        ToolDef {
            name: "mesh_feed",
            description: "Visible message history, newest first and paginated (server default limit 5, max 100). Returns {messages, next}; pass next as before for the next page. Agent callers see only subscribed channels (and DMs they participate in).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "channel": {"type": "string", "description": "Only this channel (membership required for agents)."},
                    "class": {"type": "string", "enum": ["dm", "broadcast", "notification"]},
                    "since": {"type": "string", "description": "Only messages created after this RFC3339 timestamp."},
                    "before": {"type": "string", "description": "Only messages created before this RFC3339 cursor (from next)."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100, "description": "Page size (omit for the server default 5)."}
                }
            }),
        },
        ToolDef {
            name: "mesh_spawn",
            description: "Create a new agent on a node (node-policy-gated, WP-M10).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "task": {"type": "string"},
                    "directory": {"type": "string"},
                    "channel": {"type": "string"},
                    "node": {"type": "string"},
                    "agent": {"type": "string"},
                    "model": {"type": "string"},
                    "from_session": {"type": "string"}
                },
                "required": ["name", "task", "directory"]
            }),
        },
    ]
}

pub async fn run(client: &ApiClient) -> Result<(), McpError> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut stdin = BufReader::new(tokio::io::stdin());
    let mut line = String::new();
    loop {
        line.clear();
        let n = stdin.read_line(&mut line).await?;
        if n == 0 {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        handle_line(client, &line).await?;
    }
    Ok(())
}

async fn handle_line(client: &ApiClient, line: &str) -> Result<(), McpError> {
    let msg: Value = serde_json::from_str(line)
        .map_err(|e| McpError::Msg(format!("bad request: {e}")))?;
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(json!({}));

    let id = match msg.get("id").cloned() {
        Some(id) => id, // has response
        None => return Ok(()), // notification: no response expected
    };

    let response = dispatch(client, method, &params, id).await;
    println!(
        "{}",
        serde_json::to_string(&response)
            .map_err(|e| McpError::Msg(format!("encode: {e}")))?,
    );
    use std::io::Write;
    let _ = std::io::stdout().flush();
    Ok(())
}

type RpcResult = Result<Value, (i64, String)>;

async fn dispatch(client: &ApiClient, method: &str, params: &Value, id: Value) -> Value {
    let res: RpcResult = match method {
        "initialize" => Ok(init_result()),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(tools_list()),
        "tools/call" => tools_call(client, params).await,
        _ => Err((-32601, format!("method not found: {method}"))),
    };
    match res {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, message)) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
    }
}

fn init_result() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": "mesh", "version": env!("CARGO_PKG_VERSION")},
    })
}

fn tools_list() -> Value {
    let tools: Vec<Value> = tool_definitions()
        .into_iter()
        .map(|t| {
            json!({"name": t.name, "description": t.description, "inputSchema": t.input_schema})
        })
        .collect();
    json!({"tools": tools})
}

async fn tools_call(client: &ApiClient, params: &Value) -> RpcResult {
    let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    if !tool_definitions().iter().any(|t| t.name == name) {
        return Err((-32602, format!("unknown tool: {name}")));
    }
    let (text, is_error) = call_tool(client, name, &args).await;
    Ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
}

async fn call_tool(client: &ApiClient, name: &str, args: &Value) -> (String, bool) {
    let r: Result<String, String> = match name {
        "mesh_about" => Ok(ABOUT.to_string()),
        "mesh_agents" => {
            let path = channel_path("/api/agents", args);
            get_text(client, &path).await
        }
        "mesh_channels" => get_text(client, "/api/channels").await,
        "mesh_subscribe" => {
            let slug = match args.get("slug").and_then(|s| s.as_str()) {
                Some(s) => s,
                None => return ("missing slug".to_string(), true),
            };
            post_text(client, &format!("/api/channels/{slug}/subscribe"), json!({})).await
        }
        "mesh_send" => send_tool(client, args).await,
        "mesh_feed" => feed_tool(client, args).await,
        "mesh_spawn" => spawn_tool(client, args).await,
        _ => Err(format!("unknown tool: {name}")),
    };
    match r {
        Ok(text) => (text, false),
        Err(e) => (e, true),
    }
}

fn channel_path(base: &str, args: &Value) -> String {
    match args.get("channel").and_then(|c| c.as_str()) {
        Some(c) => format!("{base}?channel={c}"),
        None => base.to_string(),
    }
}

async fn get_text(client: &ApiClient, path: &str) -> Result<String, String> {
    match client.get(path).await {
        Ok(v) => serde_json::to_string_pretty(&v).map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

async fn post_text(client: &ApiClient, path: &str, body: Value) -> Result<String, String> {
    match client.post(path, body).await {
        Ok(v) => serde_json::to_string_pretty(&v).map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(|v| v.as_str())
}

fn parse_recipients(args: &Value) -> Result<Vec<String>, String> {
    match args.get("recipients") {
        None => Ok(Vec::new()),
        Some(v) if v.is_null() => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item.as_str() {
                    Some(s) => out.push(s.to_owned()),
                    None => return Err("recipients must be an array of agent_id strings".to_string()),
                }
            }
            Ok(out)
        }
        Some(_) => Err("recipients must be an array of agent_id strings".to_string()),
    }
}

async fn feed_tool(client: &ApiClient, args: &Value) -> Result<String, String> {
    let limit = match args.get("limit").filter(|v| !v.is_null()) {
        None => None,
        Some(v) => {
            let n = v
                .as_u64()
                .ok_or_else(|| "limit must be a positive integer".to_string())?;
            Some(n as usize)
        }
    };
    let path = feed_path(
        opt_str(args, "channel"),
        opt_str(args, "class"),
        opt_str(args, "since"),
        opt_str(args, "before"),
        limit,
    );
    get_text(client, &path).await
}

async fn send_tool(client: &ApiClient, args: &Value) -> Result<String, String> {
    let class = args
        .get("class")
        .and_then(|c| c.as_str())
        .ok_or_else(|| "missing class".to_string())?
        .to_string();
    let channel = args
        .get("channel")
        .and_then(|c| c.as_str())
        .ok_or_else(|| "missing channel".to_string())?
        .to_string();
    let recipients = parse_recipients(args)?;
    let body = args
        .get("body")
        .and_then(|b| b.as_str())
        .ok_or_else(|| "missing body".to_string())?
        .to_string();
    let payload = args.get("payload").cloned().filter(|v| !v.is_null());
    let silent = args.get("silent").and_then(|s| s.as_bool()).unwrap_or(false);
    let from_session = opt_str(args, "from_session").map(String::from);

    validate_send(&class, &recipients, payload.as_ref()).map_err(|e| e.to_string())?;
    let req = SendRequest::new(
        class,
        channel,
        recipients,
        body,
        payload,
        silent,
        from_session,
    );
    let body = req.as_value().map_err(|e| e.to_string())?;
    post_text(client, "/api/messages", body).await
}

// WP-M10: `mesh_spawn` — thin wrapper on `POST /api/spawn`. Required fields
// are checked here (like `send_tool`); absent optionals are omitted from the
// body by `cli::spawn_body`. A slot-full `{started:false, reason}` is a 200
// and is returned as text like any other success; refusals surface as errors.
async fn spawn_tool(client: &ApiClient, args: &Value) -> Result<String, String> {
    let name = args
        .get("name")
        .and_then(|n| n.as_str())
        .ok_or_else(|| "missing name".to_string())?;
    let task = args
        .get("task")
        .and_then(|t| t.as_str())
        .ok_or_else(|| "missing task".to_string())?;
    let directory = args
        .get("directory")
        .and_then(|d| d.as_str())
        .ok_or_else(|| "missing directory".to_string())?;
    let opt = |key: &str| args.get(key).and_then(|v| v.as_str());
    let body = spawn_body(
        opt("from_session"),
        name,
        task,
        directory,
        opt("channel"),
        opt("node"),
        opt("agent"),
        opt("model"),
    );
    post_text(client, "/api/spawn", body).await
}

#[cfg(test)]
mod tests {
    use super::*;

    // invariant: the tool list is exactly the known set — a tool added or
    // dropped without updating this test is a silent surface change.
    #[test]
    fn tool_list_contains_all_seven() {
        let defs = tool_definitions();
        let names: Vec<&str> = defs.iter().map(|t| t.name).collect();
        for want in [
            "mesh_about",
            "mesh_agents",
            "mesh_channels",
            "mesh_subscribe",
            "mesh_send",
            "mesh_feed",
            "mesh_spawn",
        ] {
            assert!(names.contains(&want), "missing {want}");
        }
        assert_eq!(names.len(), 7);
        // WP-M10: mesh_spawn requires name/task/directory; the rest optional.
        let spawn = defs.iter().find(|t| t.name == "mesh_spawn").unwrap();
        let required = spawn.input_schema["required"]
            .as_array()
            .expect("mesh_spawn required must be an array");
        let required: Vec<&str> = required.iter().filter_map(|r| r.as_str()).collect();
        assert_eq!(required, ["name", "task", "directory"]);
    }

    #[test]
    fn send_schema_uses_channel_class_and_recipients_array() {
        let defs = tool_definitions();
        let send = defs.iter().find(|t| t.name == "mesh_send").unwrap();
        let required: Vec<&str> = send.input_schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r.as_str())
            .collect();
        assert_eq!(required, ["class", "channel", "body"]);
        let classes: Vec<&str> = send.input_schema["properties"]["class"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(classes, ["dm", "broadcast", "notification"]);
        let props = send.input_schema["properties"].as_object().unwrap();
        assert!(props.contains_key("recipients"));
        assert!(!props.contains_key("recipient"));
        assert!(props.contains_key("from_session"));
    }

    #[test]
    fn feed_schema_has_filters_and_pagination() {
        let defs = tool_definitions();
        let feed = defs.iter().find(|t| t.name == "mesh_feed").unwrap();
        let props = feed.input_schema["properties"].as_object().unwrap();
        for key in ["channel", "class", "since", "before", "limit"] {
            assert!(props.contains_key(key), "missing {key}");
        }
    }
}
