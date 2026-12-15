use super::*;

// invariant: A-3 — a client-supplied `id`/`sender`/`created_at` is
// ignored: the body parses, and only the server mints those fields.
#[test]
fn client_set_fields_are_ignored() {
    let j = r#"{
        "class": "dm",
        "recipient": "ag_1",
        "body": "hi",
        "id": "msg_client-supplied",
        "sender": { "agent_id": "hack" },
        "created_at": "2020-01-01T00:00:00Z"
    }"#;
    let sb: SendBody = serde_json::from_str(j).unwrap();
    assert_eq!(sb.class, MessageClass::Dm);
    assert_eq!(sb.body, "hi");
    assert_eq!(sb.recipient, Some(AgentId::new("ag_1")));
}

// invariant: P-4 — `from_session` is captured and proves the sender; a
// client-supplied `sender` is ignored (the shape has no such field, so
// serde drops it and the message still parses).
#[test]
fn sender_is_resolved_from_session_forged_sender_ignored() {
    let j = r#"{
        "class": "dm",
        "from_session": "ses_abcd1234",
        "to": "planner-3f2a",
        "body": "hi",
        "sender": { "agent_id": "hack" }
    }"#;
    let sb: SendBody = serde_json::from_str(j).unwrap();
    assert_eq!(sb.from_session.as_deref(), Some("ses_abcd1234"));
    assert_eq!(sb.to.as_deref(), Some("planner-3f2a"));
    assert!(sb.recipient.is_none());
    // Parsing succeeded despite the forged `sender`: it is not part of the
    // accepted shape, so the server never reads it (P-3/P-4).
}

// invariant: CR-001 — `to=all` is rejected for `dm` (only broadcast and
// notification fan out to every agent).
#[test]
fn all_target_is_rejected_for_dm() {
    assert!(!all_target_allowed(MessageClass::Dm));
    assert!(all_target_allowed(MessageClass::Broadcast));
    assert!(all_target_allowed(MessageClass::Notification));
}

// invariant: D-2 — self-echo is skipped only for fan-out classes; explicit
// targets to self (DM, Notification with recipient) still deliver.
#[test]
fn self_echo_skipped_for_fanout_only() {
    let sender = AgentId::new("ag_sender");
    let other = AgentId::new("ag_other");
    assert!(skip_self_echo(MessageClass::Channel, None, &sender, &sender));
    assert!(skip_self_echo(MessageClass::Broadcast, None, &sender, &sender));
    assert!(skip_self_echo(MessageClass::Notification, None, &sender, &sender));
    assert!(!skip_self_echo(
        MessageClass::Notification,
        Some(&sender),
        &sender,
        &sender
    ));
    assert!(!skip_self_echo(MessageClass::Dm, Some(&sender), &sender, &sender));
    assert!(!skip_self_echo(MessageClass::Channel, None, &sender, &other));
    assert!(!skip_self_echo(MessageClass::Broadcast, None, &sender, &other));
}
