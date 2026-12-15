//! Prompt-body wire tests split from `tests.rs` to keep every file ≤500 lines.

use mesh_domain::MessageClass;

use super::client::prompt_body;
use super::tests::envelope;

#[test]
fn prompt_body_id_is_stable_for_retry_of_same_envelope() {
    // invariant: D-2 — the envelope id is the prompt idempotency key, so an
    // at-least-once retry re-sends the same `id` and OpenCode deduplicates it.
    let msg = envelope(MessageClass::Dm, "general", None, false, "hello");
    let first = serde_json::to_value(prompt_body(&msg)).expect("serialize first prompt");
    let second = serde_json::to_value(prompt_body(&msg)).expect("serialize retry prompt");

    assert_eq!(first["id"], "msg_1");
    assert_eq!(first["delivery"], "steer");
    assert_eq!(first, second);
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
    let body = serde_json::to_value(prompt_body(&msg)).expect("serialize silent prompt");
    assert_eq!(body["delivery"], "steer");
}
