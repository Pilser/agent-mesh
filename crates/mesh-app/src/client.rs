//! WP-M07 HTTP client for CLI/MCP (loopback local API only). Never opens the DB.

use reqwest::Method;
use serde_json::Value;

#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error("request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("API returned {status}: {body}")]
    Api { status: u16, body: String },
    #[error("response decode: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Msg(String),
}

/// Thin client for the local API. `base` is e.g. `http://127.0.0.1:4097`;
/// `token` is the UI token, sent as a Bearer when set (C-4 for the OpenCode
/// side; here it is the UI auth).
pub struct ApiClient {
    http: reqwest::Client,
    base: String,
    token: Option<String>,
    /// Acting agent id, sent as `X-Agent-Id` so the server attributes writes to
    /// a registered agent instead of the operator (api.md §2, protocol §6).
    agent_id: Option<String>,
}

impl ApiClient {
    pub fn new(base: String, token: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            base: base.trim_end_matches('/').to_string(),
            token,
            agent_id: None,
        }
    }

    /// Set the acting agent id (from `--agent` or `MESH_AGENT_ID`).
    pub fn with_agent(mut self, agent_id: Option<String>) -> Self {
        self.agent_id = agent_id.filter(|s| !s.trim().is_empty());
        self
    }

    /// True when an acting agent id is set (`--agent` / `MESH_AGENT_ID` as
    /// applied by `main`); otherwise calls fall back to the operator.
    pub fn has_agent(&self) -> bool {
        self.agent_id.as_deref().is_some_and(|s| !s.trim().is_empty())
    }

    /// A copy of this client acting as `agent_id` (`X-Agent-Id`), leaving
    /// this client's identity untouched. Used when `--session` resolves to
    /// an agent mid-command (cli.rs channels subscribe/unsubscribe).
    pub fn with_agent_id(&self, agent_id: &str) -> Self {
        Self {
            http: self.http.clone(),
            base: self.base.clone(),
            token: self.token.clone(),
            agent_id: Some(agent_id.to_string()),
        }
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, CliError> {
        let url = format!("{}{}", self.base, path);
        let mut rb = self.http.request(method, url);
        if let Some(t) = &self.token {
            rb = rb.bearer_auth(t);
        }
        if let Some(a) = &self.agent_id {
            rb = rb.header("x-agent-id", a);
        }
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let resp = rb.send().await?;
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        if (200..=299).contains(&status) {
            if text.trim().is_empty() {
                return Ok(Value::Null);
            }
            Ok(serde_json::from_str(&text)?)
        } else {
            Err(CliError::Api { status, body: text })
        }
    }

    pub async fn get(&self, path: &str) -> Result<Value, CliError> {
        self.send(Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Result<Value, CliError> {
        self.send(Method::POST, path, Some(body)).await
    }

    pub async fn patch(&self, path: &str, body: Value) -> Result<Value, CliError> {
        self.send(Method::PATCH, path, Some(body)).await
    }

    pub async fn delete(&self, path: &str) -> Result<Value, CliError> {
        self.send(Method::DELETE, path, None).await
    }

    /// CR-002 A: request a node-policy-gated wake. Body (client-supplied):
    /// `{ target, from_session, class }`.
    pub async fn post_wake(&self, body: Value) -> Result<Value, CliError> {
        self.post("/api/wake", body).await
    }

    /// CR-002 B: request an interrupt. Body (client-supplied):
    /// `{ target, from_session, reason? }`.
    pub async fn post_interrupt(&self, body: Value) -> Result<Value, CliError> {
        self.post("/api/interrupt", body).await
    }
}

/// Default local API base from MESH_LOCAL_BIND (config.md §2).
pub fn default_api() -> String {
    match std::env::var("MESH_LOCAL_BIND") {
        Ok(b) => {
            let b = b.trim();
            if b.contains("://") {
                b.to_string()
            } else {
                format!("http://{b}")
            }
        }
        Err(_) => "http://127.0.0.1:4097".to_string(),
    }
}

/// Default UI token from MESH_UI_TOKEN (unset => no auth header).
pub fn default_token() -> Option<String> {
    std::env::var("MESH_UI_TOKEN").ok()
}

/// Default acting agent id from MESH_AGENT_ID (unset => operator).
pub fn default_agent() -> Option<String> {
    std::env::var("MESH_AGENT_ID").ok()
}
