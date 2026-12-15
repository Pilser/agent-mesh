//! WP-M12 send request shaping, validation, and recipient resolution.

use serde::Serialize;
use serde_json::Value;

use crate::client::{ApiClient, CliError};

use super::print_json;

/// The frozen client-supplied send body (WP-M12). Every message names a
/// required `channel`; `dm` carries `recipients` (agent ids), while
/// `broadcast`/`notification` omit the empty list. Server-set fields (`id`,
/// `sender`, `created_at`, `origin_node`) are intentionally absent (A-3).
#[derive(Debug, Serialize)]
pub struct SendRequest {
    pub class: String,
    pub channel: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recipients: Vec<String>,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub silent: bool,
    /// The sender's OpenCode session id; the server resolves it to an agent and
    /// stamps `sender` from it (api.md §2 identity on send).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_session: Option<String>,
}

impl SendRequest {
    pub fn new(
        class: String,
        channel: String,
        recipients: Vec<String>,
        body: String,
        payload: Option<Value>,
        silent: bool,
        from_session: Option<String>,
    ) -> Self {
        Self {
            class,
            channel,
            recipients,
            body,
            payload,
            silent,
            from_session,
        }
    }

    pub fn as_value(&self) -> Result<Value, CliError> {
        Ok(serde_json::to_value(self)?)
    }
}

/// WP-M12 local send-shape checks (protocol §2): classes are `dm`,
/// `broadcast`, `notification`; `dm` needs 1+ `--to`; broadcast/notification
/// forbid `--to`; notification requires a payload. `--channel` is clap-required.
pub fn validate_send(class: &str, to: &[String], payload: Option<&Value>) -> Result<(), CliError> {
    if !matches!(class, "dm" | "broadcast" | "notification") {
        return Err(CliError::Msg(format!(
            "invalid --class '{class}' (expected dm, broadcast, or notification)"
        )));
    }
    if class == "dm" {
        if to.iter().all(|h| h.trim().is_empty()) {
            return Err(CliError::Msg(
                "--class dm requires --to <agent_id|username|session>".to_owned(),
            ));
        }
    } else if !to.is_empty() {
        return Err(CliError::Msg(format!(
            "--to is only valid for --class dm, got --class {class}"
        )));
    }
    if class == "notification" && payload.is_none() {
        return Err(CliError::Msg(
            "--class notification requires --payload '<json>'".to_owned(),
        ));
    }
    Ok(())
}

/// Resolve each `--to` handle (agent_id, username, or session id) to an
/// agent_id via `GET /api/resolve/<handle>`; deduplicate in first-seen order.
pub async fn resolve_recipients(
    client: &ApiClient,
    handles: &[String],
) -> Result<Vec<String>, CliError> {
    let mut out: Vec<String> = Vec::new();
    for handle in handles {
        let handle = handle.trim();
        if handle.is_empty() {
            continue;
        }
        let v = client.get(&format!("/api/resolve/{handle}")).await?;
        let agent_id = v
            .get("agent_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                CliError::Msg(format!("resolve returned no agent_id for '{handle}'"))
            })?;
        if !out.iter().any(|id| id == agent_id) {
            out.push(agent_id.to_owned());
        }
    }
    if out.is_empty() {
        return Err(CliError::Msg("no recipients resolved from --to".to_owned()));
    }
    Ok(out)
}

pub async fn send(client: &ApiClient, req: &SendRequest) -> Result<(), CliError> {
    let v = client.post("/api/messages", req.as_value()?).await?;
    print_json(&v)
}
