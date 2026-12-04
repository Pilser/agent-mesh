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
}

impl SendRequest {
    pub fn new(
        class: String,
        recipient: Option<String>,
        channel: Option<String>,
        body: String,
        payload: Option<Value>,
        silent: bool,
    ) -> Self {
        Self {
            class,
            recipient,
            channel,
            body,
            payload,
            silent,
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

    // invariant: A-3 — the send body carries only client-supplied fields.
    #[test]
    fn send_body_has_no_server_minted_fields() {
        let req = SendRequest::new(
            "dm".into(),
            Some("ag_1".into()),
            None,
            "hi".into(),
            None,
            false,
        );
        let v = req.as_value().unwrap();
        let obj = v.as_object().unwrap();
        for k in obj.keys() {
            assert!(["class", "recipient", "channel", "body", "payload", "silent"]
                .contains(&k.as_str()));
        }
        assert_eq!(obj["class"], "dm");
        assert_eq!(obj["recipient"], "ag_1");
        assert_eq!(obj["body"], "hi");
        // silent:false is omitted; the server defaults to wake (silent=false).
        assert!(obj.get("silent").is_none());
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
        );
        let v = req.as_value().unwrap();
        assert_eq!(v["class"], "channel");
        assert_eq!(v["channel"], "shop");
        assert_eq!(v["payload"]["prio"], 1);
        assert_eq!(v["silent"], serde_json::Value::Bool(true));
        assert!(v.get("recipient").is_none());
    }
}
