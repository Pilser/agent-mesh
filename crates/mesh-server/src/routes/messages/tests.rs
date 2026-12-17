use super::*;

// invariant: A-3 — a client-supplied `id`/`sender`/`created_at` is ignored:
// the body parses, and only the server mints those fields. Legacy
// `recipient`/`to` keys are not part of the shape and are ignored.
#[test]
fn client_set_fields_are_ignored() {
    let j = r#"{
        "class": "dm",
        "channel": "general",
        "recipients": ["ag_1"],
        "body": "hi",
        "id": "msg_client-supplied",
        "sender": { "agent_id": "hack" },
        "created_at": "2020-01-01T00:00:00Z"
    }"#;
    let sb: SendBody = serde_json::from_str(j).unwrap();
    assert_eq!(sb.class, MessageClass::Dm);
    assert_eq!(sb.channel, "general");
    assert_eq!(sb.recipients, vec![AgentId::new("ag_1")]);
    assert_eq!(sb.body, "hi");
}

// invariant: P-4 — `from_session` is captured and proves the sender; a
// client-supplied `sender` is ignored (the shape has no such field, so
// serde drops it and the message still parses).
#[test]
fn sender_is_resolved_from_session_forged_sender_ignored() {
    let j = r#"{
        "class": "dm",
        "channel": "general",
        "recipients": ["planner-3f2a"],
        "from_session": "ses_abcd1234",
        "body": "hi",
        "sender": { "agent_id": "hack" }
    }"#;
    let sb: SendBody = serde_json::from_str(j).unwrap();
    assert_eq!(sb.from_session.as_deref(), Some("ses_abcd1234"));
    assert_eq!(sb.recipients, vec![AgentId::new("planner-3f2a")]);
}

// invariant: V-3 — a missing channel is rejected at deserialization (422).
#[test]
fn channel_is_required_and_legacy_class_is_gone() {
    assert!(serde_json::from_str::<SendBody>(
        r#"{"class":"broadcast","body":"x"}"#
    )
    .is_err());
    assert!(serde_json::from_str::<SendBody>(
        r#"{"class":"channel","channel":"general","body":"x"}"#
    )
    .is_err());
}

// invariant: D-2 / WP-M12 — no self-echo or self-wake for any class.
#[test]
fn self_echo_skipped_for_all_classes() {
    let sender = AgentId::new("ag_sender");
    let other = AgentId::new("ag_other");
    assert!(skip_self_echo(&sender, &sender));
    assert!(!skip_self_echo(&sender, &other));
}

// invariant: duplicate-wake fix — a local recipient successfully enqueued
// for steer delivery must NOT also get a headless wake (steer already
// wakes the session; the wake run would duplicate the message unlabeled).
// Recipients not enqueued (enqueue error / remote) still wake.
#[test]
fn wake_targets_skips_enqueued_recipients() {
    let a = AgentId::new("ag_a");
    let b = AgentId::new("ag_b");
    let c = AgentId::new("ag_c");
    let targets = vec![a.clone(), b.clone(), c.clone()];

    // None enqueued: everyone wakes (unchanged pre-fix behaviour).
    let none: HashSet<AgentId> = HashSet::new();
    assert_eq!(wake_targets(&targets, &none), vec![&a, &b, &c]);

    // `b` enqueued (steer): only a and c wake.
    let some: HashSet<AgentId> = [b.clone()].into_iter().collect();
    assert_eq!(wake_targets(&targets, &some), vec![&a, &c]);

    // All enqueued: nobody wakes.
    let all: HashSet<AgentId> = targets.iter().cloned().collect();
    assert!(wake_targets(&targets, &all).is_empty());

    // Empty targets stays empty.
    assert!(wake_targets(&[], &some).is_empty());
}

// invariant: V-5 — default limit 5, hard cap 100, invalid params 422.
#[test]
fn list_query_defaults_and_limits() {
    let empty = HashMap::new();
    let (filter, limit) = parse_list_query(&empty).unwrap();
    assert_eq!(limit, 5);
    assert_eq!(filter.limit, 6);

    let mut over = HashMap::new();
    over.insert("limit".to_owned(), "500".to_owned());
    let (filter, limit) = parse_list_query(&over).unwrap();
    assert_eq!(limit, 100);
    assert_eq!(filter.limit, 101);

    let mut bad = HashMap::new();
    bad.insert("limit".to_owned(), "nope".to_owned());
    assert!(parse_list_query(&bad).is_err());

    let mut bad_class = HashMap::new();
    bad_class.insert("class".to_owned(), "channel".to_owned());
    assert!(parse_list_query(&bad_class).is_err());

    let mut bad_ts = HashMap::new();
    bad_ts.insert("before".to_owned(), "yesterday".to_owned());
    assert!(parse_list_query(&bad_ts).is_err());
}
