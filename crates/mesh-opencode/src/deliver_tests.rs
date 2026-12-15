//! Prompt-body wire tests split from `tests.rs` to keep every file ≤500 lines.

use mesh_domain::{MessageClass, MsgId};

use super::client::{prompt_body, prompt_id};
use super::tests::envelope;

#[test]
fn prompt_body_id_is_stable_for_retry_of_same_envelope_and_session() {
    // invariant: D-2 — the per-recipient prompt id is the idempotency key, so an
    // at-least-once retry to the same session re-sends the same `id` and OpenCode
    // deduplicates it (same id + same session = 200 idempotent).
    let msg = envelope(MessageClass::Dm, "general", None, false, "hello");
    let first = serde_json::to_value(prompt_body(&msg, "sess_1")).expect("serialize first prompt");
    let second =
        serde_json::to_value(prompt_body(&msg, "sess_1")).expect("serialize retry prompt");

    let expected = prompt_id("msg_1", "sess_1");
    assert_eq!(first["id"], expected);
    assert!(expected.starts_with("msg_"));
    assert_eq!(first["delivery"], "steer");
    assert_eq!(first, second);
}

#[test]
fn prompt_id_differs_across_recipient_sessions_for_same_envelope() {
    // OpenCode durable message ids are globally unique across sessions; a
    // channel broadcast / multi-recipient DM must not reuse one id across sessions.
    let first = prompt_id("msg_1", "sess_a");
    let second = prompt_id("msg_1", "sess_b");

    assert!(first.starts_with("msg_"));
    assert!(second.starts_with("msg_"));
    assert_ne!(first, second);
}

#[test]
fn prompt_id_differs_across_envelopes_for_same_session() {
    let first = prompt_id("msg_1", "sess_1");
    let second = prompt_id("msg_2", "sess_1");

    assert!(first.starts_with("msg_"));
    assert!(second.starts_with("msg_"));
    assert_ne!(first, second);
}

#[test]
fn prompt_id_is_deterministic_hex_format() {
    // Exact FNV-1a 64 vector: hash("sess_1") is stable across processes.
    assert_eq!(prompt_id("msg_1", "sess_1"), "msg_1-1d3bc977394044ff");
}

#[test]
fn silent_prompt_body_also_uses_steer() {
    let msg = envelope(
        MessageClass::Notification,
        "general",
        None,
        true,
        "hello",
    );
    let body = serde_json::to_value(prompt_body(&msg, "sess_1")).expect("serialize silent prompt");
    assert_eq!(body["delivery"], "steer");
}

#[test]
fn prompt_body_differs_across_targets_and_envelopes() {
    let msg = envelope(MessageClass::Dm, "general", None, false, "hello");
    let mut other = envelope(MessageClass::Dm, "general", None, false, "hello");
    other.id = MsgId::new("msg_2");

    let a = serde_json::to_value(prompt_body(&msg, "sess_a")).expect("serialize a");
    let b = serde_json::to_value(prompt_body(&msg, "sess_b")).expect("serialize b");
    let c = serde_json::to_value(prompt_body(&other, "sess_a")).expect("serialize c");

    assert_ne!(a["id"], b["id"]);
    assert_ne!(a["id"], c["id"]);
    assert_eq!(a["delivery"], "steer");
    assert_eq!(b["delivery"], "steer");
}
