//! The exact wire text of a delivery (`docs/contracts/delivery.md` §3).
//!
//! Pure: the envelope is borrowed and never changed. The stored body stays
//! verbatim; the prefix and payload fence exist only in the returned string.

use mesh_domain::{Envelope, MessageClass};

/// The lowercase serde word for a class, used verbatim in the prefix.
fn class_word(class: MessageClass) -> &'static str {
    match class {
        MessageClass::Dm => "dm",
        MessageClass::Channel => "channel",
        MessageClass::Broadcast => "broadcast",
        MessageClass::Notification => "notification",
    }
}

/// Render the delivery text: prefix line, then the body byte-for-byte.
///
/// A `notification` with a payload appends `\n\n--- payload ---\n<json>`.
/// No trailing newline is added to a body that does not have one.
pub fn render_envelope(env: &Envelope) -> String {
    let channel = env.channel.as_deref().unwrap_or("-");
    let mut text = format!(
        "[mesh:{} channel={} from={} msg={}]\n{}",
        class_word(env.class),
        channel,
        env.sender.agent_key,
        env.id,
        env.body
    );

    if env.class == MessageClass::Notification {
        if let Some(payload) = env.payload.as_ref() {
            // Serializing a serde_json::Value is infallible in practice; keep the
            // fallback so render() can never panic on a malformed envelope.
            let json = serde_json::to_string(payload).unwrap_or_else(|_| "null".to_owned());
            text.push_str("\n\n--- payload ---\n");
            text.push_str(&json);
        }
    }

    text
}
