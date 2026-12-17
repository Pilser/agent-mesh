//! Channel-rules helpers (PR-2): the operator-sent `dm` that tells an agent
//! the rules of a channel it joined / was tagged in, and the `notification`
//! that tells members the rules text changed.
//!
//! All of these are best-effort: failures are warn-logged only and never
//! fail the triggering request (send / subscribe / create / patch already
//! succeeded by the time a rules message is emitted). Rules messages are
//! normal `dm`/`notification` envelopes — delivered like any other message
//! (steer delivery intent for local recipients, sync otherwise); there is
//! no separate queue.

use std::sync::Arc;

use chrono::Utc;

use mesh_domain::{AgentId, Channel, Envelope, MessageClass, MsgId, Sender};

use crate::auth::{is_operator, sender_operator};
use crate::state::AppState;

/// Send the channel-rules `dm` (from the reserved operator sender) to one
/// recipient. Skips silently when the channel has no rules (empty or
/// whitespace-only), the recipient is the operator, or the recipient is
/// unknown/deleted. Warn-logs insert/enqueue failures only.
pub(crate) async fn send_rules_dm(
    state: &Arc<AppState>,
    channel: &Channel,
    recipient: &AgentId,
    reason: &str,
    intro: &str,
) {
    if channel.rules.trim().is_empty() {
        return;
    }
    if is_operator(recipient) {
        return;
    }
    // `get_agent` returns tombstoned rows too, so a deleted recipient is
    // detected by absence from the live (deleted = 0) agent list.
    let profile = match state.store.get_agent(recipient).await {
        Ok(Some(p)) => p,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!(err=%e, %recipient, channel=%channel.slug, "rules dm: recipient lookup failed");
            return;
        }
    };
    match state.store.list_agents().await {
        Ok(live) if live.iter().any(|a| a.agent_id == *recipient) => {}
        Ok(_) => return,
        Err(e) => {
            tracing::warn!(err=%e, %recipient, channel=%channel.slug, "rules dm: live-agent check failed");
            return;
        }
    }
    let sender = sender_operator(&state.store).await;
    let env = Envelope {
        id: MsgId::mint(),
        class: MessageClass::Dm,
        channel: channel.slug.clone(),
        recipients: vec![recipient.clone()],
        sender,
        body: format!(
            "{intro}\n\nChannel rules for #{}:\n{}",
            channel.slug, channel.rules
        ),
        payload: Some(serde_json::json!({
            "event": "channel_rules",
            "channel": channel.slug,
            "rules": channel.rules,
            "reason": reason,
        })),
        silent: false,
        created_at: Utc::now(),
        origin_node: state.store.node_id(),
    };
    match state.store.insert_local_message(&env).await {
        Ok(_) => {
            if profile.node_id == state.store.node_id() {
                if let Err(e) = state.store.enqueue_delivery(&env.id, recipient).await {
                    tracing::warn!(err=%e, %recipient, "rules dm: enqueue failed");
                }
            }
            state.syncer.notify_local_write();
            let _ = state.broadcast.send(env);
        }
        Err(e) => {
            tracing::warn!(err=%e, channel=%channel.slug, %recipient, "rules dm: insert failed")
        }
    }
}

/// Scan `body` for `@username` mentions.
///
/// A mention is `@` at the start of the body or preceded by whitespace or
/// `(`, followed by a token starting `[a-z0-9]` and continuing
/// `[a-z0-9-]` (usernames are lowercase, so uppercase letters terminate /
/// invalidate a token). Trailing `-` characters are trimmed. Tokens
/// shorter than 3 or longer than 48 chars after trimming are ignored.
/// The `preceded-by` rule keeps email-like `a@b` from matching. Results
/// are deduped, preserving first-seen order; the caller excludes the
/// sender.
pub(crate) fn parse_mentions(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut chars = body.char_indices().peekable();
    // Previous character seen (for the @ boundary rule).
    let mut prev: Option<char> = None;
    while let Some((_, c)) = chars.next() {
        if c == '@'
            && (prev.is_none()
                || prev.map(|p| p.is_whitespace() || p == '(').unwrap_or(false))
        {
            // Consume [a-z0-9-] token; must start with [a-z0-9].
            let mut token = String::new();
            let mut first = true;
            while let Some(&(_, nc)) = chars.peek() {
                let ok = if first {
                    nc.is_ascii_lowercase() || nc.is_ascii_digit()
                } else {
                    nc.is_ascii_lowercase() || nc.is_ascii_digit() || nc == '-'
                };
                if !ok {
                    break;
                }
                first = false;
                token.push(nc);
                prev = Some(nc);
                chars.next();
            }
            let trimmed = token.trim_end_matches('-');
            if (3..=48).contains(&trimmed.len()) && !out.iter().any(|t| t == trimmed) {
                out.push(trimmed.to_owned());
            }
            continue;
        }
        prev = Some(c);
    }
    out
}

/// After a successful send: for each `@username` mentioned in `env.body`,
/// send that agent the rules `dm` for `env.channel` (when it has rules).
/// Best-effort and warn-only. Skips the sender, the operator, unknown or
/// deleted handles, and agents who are not members of the channel (a
/// rules `dm` to a non-member would leak rules and violate V-2). Also
/// skips the generated rules messages themselves (no chains).
pub(crate) async fn send_rules_to_mentions(state: &Arc<AppState>, env: &Envelope) {
    if let Some(event) = env
        .payload
        .as_ref()
        .and_then(|p| p.get("event"))
        .and_then(|v| v.as_str())
    {
        if event == "channel_rules" || event == "channel_rules_updated" {
            return;
        }
    }
    let mentions = parse_mentions(&env.body);
    if mentions.is_empty() {
        return;
    }
    let channel = match state.store.channel_by_slug(&env.channel).await {
        Ok(Some(ch)) => ch,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!(err=%e, channel=%env.channel, "rules mentions: channel lookup failed");
            return;
        }
    };
    if channel.rules.trim().is_empty() {
        return;
    }
    for token in &mentions {
        let agent = match state.store.agent_by_username(token).await {
            Ok(Some(a)) => a,
            Ok(None) => continue,
            Err(e) => {
                tracing::warn!(err=%e, username=%token, "rules mentions: username lookup failed");
                continue;
            }
        };
        if agent.agent_id == env.sender.agent_id || is_operator(&agent.agent_id) {
            continue;
        }
        match state
            .store
            .is_subscribed(&agent.agent_id, &env.channel)
            .await
        {
            Ok(true) => {}
            Ok(false) => continue,
            Err(e) => {
                tracing::warn!(err=%e, username=%token, "rules mentions: membership check failed");
                continue;
            }
        }
        let intro = format!(
            "You were tagged by @{} in #{}:",
            env.sender.username, env.channel
        );
        send_rules_dm(state, &channel, &agent.agent_id, "mention", &intro).await;
    }
}

/// Notify active subscribers (except `sender`) that the channel rules
/// text changed: insert a channel-scoped `notification`, enqueue delivery
/// intents for local subscribers, then sync-notify + broadcast.
/// Warn-only; the patch that triggered it already succeeded.
pub(crate) async fn notify_rules_updated(
    state: &Arc<AppState>,
    channel: &Channel,
    sender: &Sender,
    new_rules: &str,
) {
    let body = if new_rules.trim().is_empty() {
        format!(
            "Channel rules for #{} were cleared by @{}",
            channel.slug, sender.username
        )
    } else {
        format!(
            "Channel rules updated for #{}:\n{}",
            channel.slug, new_rules
        )
    };
    let env = Envelope {
        id: MsgId::mint(),
        class: MessageClass::Notification,
        channel: channel.slug.clone(),
        recipients: Vec::new(),
        sender: sender.clone(),
        body,
        payload: Some(serde_json::json!({
            "event": "channel_rules_updated",
            "channel": channel.slug,
            "rules": new_rules,
            "updated_by": sender.username,
        })),
        silent: false,
        created_at: Utc::now(),
        origin_node: state.store.node_id(),
    };
    if let Err(e) = state.store.insert_local_message(&env).await {
        tracing::warn!(err=%e, channel=%channel.slug, "rules updated notification: insert failed");
        return;
    }
    let self_node = state.store.node_id();
    match state.store.subscribers(channel.id.as_str()).await {
        Ok(subs) => {
            for agent_id in &subs {
                if is_operator(agent_id) || agent_id == &sender.agent_id {
                    continue;
                }
                if let Ok(Some(agent)) = state.store.get_agent(agent_id).await {
                    if agent.node_id == self_node {
                        if let Err(e) = state.store.enqueue_delivery(&env.id, agent_id).await {
                            tracing::warn!(err=%e, %agent_id, "rules updated notification: enqueue failed");
                        }
                    }
                }
            }
        }
        Err(e) => {
            tracing::warn!(err=%e, channel=%channel.slug, "rules updated notification: subscribers lookup failed");
        }
    }
    state.syncer.notify_local_write();
    let _ = state.broadcast.send(env);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_mentions_multiple_and_order() {
        assert_eq!(
            parse_mentions("hi @alice-1 and @bob22, also (@carol) ok"),
            vec!["alice-1".to_owned(), "bob22".to_owned(), "carol".to_owned()]
        );
        assert_eq!(parse_mentions("@alice"), vec!["alice".to_owned()]);
    }

    #[test]
    fn parse_mentions_dedupes_preserving_order() {
        assert_eq!(
            parse_mentions("@bob22 @alice-1 @bob22 @alice-1"),
            vec!["bob22".to_owned(), "alice-1".to_owned()]
        );
    }

    #[test]
    fn parse_mentions_ignores_short_and_trailing_dash() {
        // Too short (< 3) ignored; trailing '-' trimmed before length check.
        assert_eq!(parse_mentions("@ab @a1 hi"), Vec::<String>::new());
        assert_eq!(parse_mentions("@abc- @ab-"), vec!["abc".to_owned()]);
        assert_eq!(parse_mentions("@abc--"), vec!["abc".to_owned()]);
    }

    #[test]
    fn parse_mentions_ignores_email_like_and_embedded() {
        // '@' must be at start or preceded by whitespace / '('.
        assert!(parse_mentions("mail me at a@bob22 please").is_empty());
        assert!(parse_mentions("x@alice-1").is_empty());
        assert!(parse_mentions("(@alice-1)").contains(&"alice-1".to_owned()));
    }

    #[test]
    fn parse_mentions_lowercase_only_and_bounds() {
        // Uppercase first letter invalidates; uppercase later terminates.
        assert!(parse_mentions("@Alice").is_empty());
        assert_eq!(parse_mentions("@aliceXyz"), vec!["alice".to_owned()]);
        let long = format!("@{}", "a".repeat(49));
        assert!(parse_mentions(&long).is_empty());
        let max = format!("@{}", "a".repeat(48));
        assert_eq!(parse_mentions(&max), vec!["a".repeat(48)]);
    }
}
