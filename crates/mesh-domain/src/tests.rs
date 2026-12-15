//! WP-M01 invariant tests. Written by the implementer; run by main.

use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde_json::json;

use crate::{
    agent_key, derive_username, slug, validate_agent_key, validate_body_size, validate_class_target,
    validate_payload_size, validate_slug, validate_username, AgentId, DeliveryState, DomainError,
    Envelope, MessageClass, MsgId, NodeId, OpId, Sender,
};

fn sample_envelope() -> Envelope {
    Envelope {
        id: MsgId::new("msg_01J00000000000000000000000"),
        class: MessageClass::Broadcast,
        channel: "shop-backend".to_owned(),
        recipients: Vec::new(),
        sender: Sender {
            agent_id: AgentId::new("3f2a0000-0000-4000-8000-000000000000"),
            agent_key: "planner@agent-mesh".to_owned(),
            node_id: NodeId::new("9c1e0000-0000-4000-8000-000000000000"),
            username: "planner-3f2a".to_owned(),
            name: "Planner Bot".to_owned(),
            repo: "agent-mesh".to_owned(),
            node_name: "workstation".to_owned(),
        },
        body: "schema migration is on staging".to_owned(),
        payload: None,
        silent: false,
        created_at: DateTime::parse_from_rfc3339("2026-12-04T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc),
        origin_node: NodeId::new("9c1e0000-0000-4000-8000-000000000000"),
    }
}

// invariant: P-1 — an invalid slug is rejected, never rewritten.
#[test]
fn p1_invalid_slug_is_rejected_not_rewritten() {
    let too_long = "a".repeat(49);
    assert_eq!(validate_slug(""), Err(DomainError::InvalidSlug(String::new())));
    assert_eq!(
        validate_slug(&too_long),
        Err(DomainError::InvalidSlug(too_long.clone()))
    );
    for bad in ["has_underscore", "HasUpper", "dot.name", "has space"] {
        assert_eq!(
            validate_slug(bad),
            Err(DomainError::InvalidSlug(bad.to_owned()))
        );
    }
    assert_eq!(validate_slug("good-slug-123"), Ok(()));
    assert_eq!(validate_slug(&"a".repeat(48)), Ok(()));

    // `slug` is the derivation; `validate_slug` reports the untouched input.
    assert_eq!(slug("Bad_Name"), "bad-name");
    assert_eq!(validate_slug("Bad_Name"), Err(DomainError::InvalidSlug("Bad_Name".to_owned())));
    assert_eq!(validate_slug(&slug("Bad_Name")), Ok(()));
}

// invariant: P-2 — class↔target table.
#[test]
fn p2_class_target_table() {
    let agent = AgentId::new("3f2a0000-0000-4000-8000-000000000000");
    let payload = json!({"event": "deploy.finished"});

    // Legal shapes.
    assert!(validate_class_target(MessageClass::Dm, "shop-backend", &[agent.clone()], None).is_ok());
    assert!(validate_class_target(MessageClass::Broadcast, "shop-backend", &[], None).is_ok());
    assert!(validate_class_target(MessageClass::Notification, "shop-backend", &[], Some(&payload)).is_ok());

    // Missing or extra targets.
    assert!(validate_class_target(MessageClass::Dm, "shop-backend", &[], None).is_err());
    assert!(
        validate_class_target(MessageClass::Dm, "shop-backend", &[agent.clone(), agent.clone()], None)
            .is_err()
    );
    assert!(validate_class_target(MessageClass::Broadcast, "shop-backend", &[agent.clone()], None).is_err());
    assert!(validate_class_target(MessageClass::Notification, "shop-backend", &[], None).is_err());
    assert!(validate_class_target(MessageClass::Notification, "shop-backend", &[agent.clone()], Some(&payload)).is_err());

    // Channel is required and must be a valid slug for every class.
    assert!(matches!(
        validate_class_target(MessageClass::Broadcast, "", &[], None),
        Err(DomainError::InvalidSlug(_))
    ));
    assert!(matches!(
        validate_class_target(MessageClass::Dm, "Bad_Slug", &[agent], None),
        Err(DomainError::InvalidSlug(_))
    ));
}

#[test]
fn ulid_ids_sort_in_mint_order_within_one_millisecond() {
    let msgs: Vec<MsgId> = (0..64).map(|_| MsgId::mint()).collect();
    let mut order: Vec<&str> = msgs.iter().map(|id| id.as_str()).collect();
    let minted = order.clone();
    order.sort_unstable();
    assert_eq!(order, minted, "msg_ ids must sort in mint order");
    assert!(msgs.iter().all(|id| id.as_str().starts_with("msg_")));

    let ops: Vec<OpId> = (0..64).map(|_| OpId::mint()).collect();
    let mut order: Vec<&str> = ops.iter().map(|id| id.as_str()).collect();
    let minted = order.clone();
    order.sort_unstable();
    assert_eq!(order, minted, "op_ ids must sort in mint order");
    assert!(ops.iter().all(|id| id.as_str().starts_with("op_")));
}

#[test]
fn agent_key_is_derived_once() {
    assert_eq!(agent_key("Planner Bot", "Agent-Mesh"), "planner-bot@agent-mesh");
    assert_eq!(validate_agent_key(&agent_key("Planner Bot", "Agent-Mesh")), Ok(()));
    assert!(validate_agent_key(&"x".repeat(121)).is_err());
}

#[test]
fn username_derive_uses_last_4_alnum_of_session_and_validates() {
    // The suffix is the *last 4 alphanumeric* chars of the session id,
    // lowercased — not the raw first 4 (raw first 4 of "ses_..." is "ses_",
    // which is useless).
    let session = "ses_01M91NBDXY48M4";
    let alnum: Vec<char> = session.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let tail: String = alnum[alnum.len() - 4..].iter().collect::<String>().to_lowercase();
    let u = derive_username("Planner Bot", session).unwrap();
    assert!(u.starts_with("planner-bot-"), "slug(name) prefix");
    assert!(u.ends_with(&format!("-{tail}")), "suffix must be last-4 alnum: {u}");
    assert_eq!(validate_username(&u), Ok(()));
}

#[test]
fn username_derive_rejects_short_session_and_invalid_names() {
    // Fewer than 4 alphanumeric characters => rejection.
    assert!(matches!(
        derive_username("Planner Bot", "ses_"),
        Err(DomainError::InvalidKey(_))
    ));
    assert!(matches!(
        derive_username("Planner Bot", "a"),
        Err(DomainError::InvalidKey(_))
    ));
    // update 4 alnum, but the full derived username is valid.
    assert!(derive_username("Planner Bot", "ses_01M").is_ok());
}

#[test]
fn validate_username_rules() {
    assert_eq!(validate_username("planner-3f2a"), Ok(()));
    assert_eq!(validate_username("ab"), Err(DomainError::InvalidKey("ab".into())));
    assert_eq!(validate_username(&"a".repeat(49)), Err(DomainError::InvalidKey("a".repeat(49))));
    for bad in ["Planner", "under_score", "dot.name", "has space"] {
        assert!(validate_username(bad).is_err());
    }
}

#[test]
fn size_caps_are_measured_in_utf8_bytes() {
    assert!(validate_body_size(&"x".repeat(262_144)).is_ok());
    assert!(validate_body_size(&"x".repeat(262_145)).is_err());
    assert!(validate_body_size(&"é".repeat(131_073)).is_err());
    assert!(validate_payload_size(&json!({"a": "x"})).is_ok());
    assert!(validate_payload_size(&json!({"a": "x".repeat(65_537)})).is_err());
}

#[test]
fn envelope_validate_uses_domain_rules() {
    let mut envelope = sample_envelope();
    assert_eq!(envelope.validate(), Ok(()));

    envelope.channel = "Bad_Slug".to_owned();
    assert!(matches!(envelope.validate(), Err(DomainError::InvalidSlug(_))));
    envelope.channel = "shop-backend".to_owned();

    let agent = AgentId::new("3f2a0000-0000-4000-8000-000000000000");
    envelope.class = MessageClass::Dm;
    envelope.recipients = Vec::new();
    assert!(matches!(envelope.validate(), Err(DomainError::InvalidTarget(_))));

    envelope.recipients = vec![agent.clone(), agent.clone()];
    assert!(matches!(envelope.validate(), Err(DomainError::InvalidTarget(_))));

    envelope.recipients = vec![agent.clone()];
    envelope.body = "x".repeat(262_145);
    assert!(matches!(envelope.validate(), Err(DomainError::TooLarge { .. })));
    envelope.body = "schema migration is on staging".to_owned();
    assert_eq!(envelope.validate(), Ok(()));

    let mut notification = sample_envelope();
    notification.class = MessageClass::Notification;
    assert!(matches!(notification.validate(), Err(DomainError::InvalidTarget(_))));
    notification.payload = Some(json!({"event": "deploy.finished"}));
    assert_eq!(notification.validate(), Ok(()));
    notification.recipients = vec![agent];
    assert!(matches!(notification.validate(), Err(DomainError::InvalidTarget(_))));
}

#[test]
fn envelope_serde_round_trip_is_byte_identical() {
    let expected = r#"{"id":"msg_01J00000000000000000000000","class":"broadcast","channel":"shop-backend","recipients":[],"sender":{"agent_id":"3f2a0000-0000-4000-8000-000000000000","agent_key":"planner@agent-mesh","node_id":"9c1e0000-0000-4000-8000-000000000000","username":"planner-3f2a","name":"Planner Bot","repo":"agent-mesh","node_name":"workstation"},"body":"schema migration is on staging","payload":null,"silent":false,"created_at":"2026-12-04T10:00:00Z","origin_node":"9c1e0000-0000-4000-8000-000000000000"}"#;

    let first = serde_json::to_string(&sample_envelope()).unwrap();
    assert_eq!(first, expected, "all fields present; nulls are explicit");
    let back: Envelope = serde_json::from_str(&first).unwrap();
    let second = serde_json::to_string(&back).unwrap();
    assert_eq!(first, second, "round-trip must be byte-identical");
    assert_eq!(back, sample_envelope());

    // Present recipients and payload must survive a round-trip too.
    let mut dm = sample_envelope();
    dm.class = MessageClass::Dm;
    dm.recipients = vec![AgentId::new("3f2a0000-0000-4000-8000-000000000000")];
    dm.payload = Some(json!({"event": "build.failed", "ok": false}));
    let first = serde_json::to_string(&dm).unwrap();
    assert!(first.contains("\"class\":\"dm\""));
    assert!(first.contains("\"channel\":\"shop-backend\""));
    assert!(first.contains("\"recipients\":[\"3f2a0000-0000-4000-8000-000000000000\"]"));
    assert!(first.contains("\"payload\":{\"event\":\"build.failed\",\"ok\":false}"));
    let back: Envelope = serde_json::from_str(&first).unwrap();
    assert_eq!(serde_json::to_string(&back).unwrap(), first);
}

#[test]
fn sender_enrichment_fields_default_to_empty_for_old_envelopes() {
    let old = r#"{"id":"msg_01J00000000000000000000000","class":"broadcast","channel":"shop-backend","recipients":[],"sender":{"agent_id":"3f2a0000-0000-4000-8000-000000000000","agent_key":"planner@agent-mesh","node_id":"9c1e0000-0000-4000-8000-000000000000"},"body":"schema migration is on staging","payload":null,"silent":false,"created_at":"2026-12-04T10:00:00Z","origin_node":"9c1e0000-0000-4000-8000-000000000000"}"#;
    let env: Envelope = serde_json::from_str(old).unwrap();
    assert_eq!(env.sender.username, "");
    assert_eq!(env.sender.name, "");
    assert_eq!(env.sender.repo, "");
    assert_eq!(env.sender.node_name, "");
    // New envelopes always serialize the fields, even when empty.
    let encoded = serde_json::to_string(&env).unwrap();
    assert!(encoded.contains(r#""username":"","name":"","repo":"","node_name":"""#));
}

#[test]
fn ids_serialize_as_bare_strings_and_parse_back() {
    let id = MsgId::new("msg_01J00000000000000000000000");
    assert_eq!(serde_json::to_string(&id).unwrap(), r#""msg_01J00000000000000000000000""#);
    assert_eq!(format!("{id}"), id.as_str());
    assert_eq!(MsgId::from_str(id.as_str()).unwrap(), id);
    assert_eq!(id.as_str().parse::<MsgId>().unwrap(), id);
}

#[test]
fn delivery_state_wire_words_round_trip() {
    for word in ["queued", "retrying", "admitted", "dead-lettered", "skipped"] {
        let state = DeliveryState::from_str(word).unwrap();
        assert_eq!(state.as_str(), word);
        assert_eq!(serde_json::to_string(&state).unwrap(), format!("\"{word}\""));
    }
    assert!(DeliveryState::from_str("dead_lettered").is_err());
}
