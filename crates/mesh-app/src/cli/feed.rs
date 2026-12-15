//! WP-M12 feed query building and history read.

use crate::client::{ApiClient, CliError};

use super::{print_json, scoped_session};

/// Build `/api/messages` with optional filters. Omitted fields stay off the
/// URL so the server applies its own default page size (5) and order.
pub fn feed_path(
    channel: Option<&str>,
    class: Option<&str>,
    since: Option<&str>,
    before: Option<&str>,
    limit: Option<usize>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(c) = channel {
        parts.push(format!("channel={c}"));
    }
    if let Some(c) = class {
        parts.push(format!("class={c}"));
    }
    if let Some(s) = since {
        parts.push(format!("since={s}"));
    }
    if let Some(b) = before {
        parts.push(format!("before={b}"));
    }
    if let Some(n) = limit {
        parts.push(format!("limit={n}"));
    }
    if parts.is_empty() {
        "/api/messages".to_string()
    } else {
        format!("/api/messages?{}", parts.join("&"))
    }
}

/// Print `{messages, next}` for the caller's visible history. `--session`
/// resolves to an agent (X-Agent-Id); otherwise global `--agent` /
/// `MESH_AGENT_ID` applies, else operator with a stderr warning.
pub async fn feed(
    client: &ApiClient,
    channel: Option<&str>,
    class: Option<&str>,
    since: Option<&str>,
    before: Option<&str>,
    limit: Option<usize>,
    session: Option<&str>,
) -> Result<(), CliError> {
    let scoped = scoped_session(client, session, Some("reading history")).await?;
    let acting = scoped.as_ref().unwrap_or(client);
    let path = feed_path(channel, class, since, before, limit);
    let v = acting.get(&path).await?;
    print_json(&v)
}
