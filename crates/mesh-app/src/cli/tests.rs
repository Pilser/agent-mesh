use super::*;

// invariant: A-3 — the send body carries only client-supplied fields; with
// from_session+to present, exactly those keys appear and never server-minted
// fields (id/sender/created_at/origin_node).
#[test]
fn send_body_from_session_to_no_server_minted_fields() {
    let req = SendRequest::new(
        "dm".into(),
        None,
        None,
        "hi".into(),
        None,
        false,
        Some("ses_abc".into()),
        Some("planner-3f2a".into()),
    );
    let obj = req.as_value().unwrap();
    let obj = obj.as_object().unwrap();
    for k in obj.keys() {
        assert!(
            ["class", "recipient", "channel", "body", "payload", "silent", "from_session", "to"]
                .contains(&k.as_str()),
            "unexpected key {k}"
        );
        assert!(
            !matches!(k.as_str(), "id" | "sender" | "created_at" | "origin_node"),
            "server-minted field leaked: {k}"
        );
    }
    assert_eq!(obj["class"], "dm");
    assert_eq!(obj["from_session"], "ses_abc");
    assert_eq!(obj["to"], "planner-3f2a");
    assert_eq!(obj["body"], "hi");
    // silent:false is omitted; the server defaults to wake (silent=false).
    assert!(obj.get("silent").is_none());
}

#[test]
fn send_body_omits_absent_from_session_and_to() {
    let req = SendRequest::new(
        "dm".into(),
        Some("ag_1".into()),
        None,
        "hi".into(),
        None,
        false,
        None,
        None,
    );
    let obj = req.as_value().unwrap();
    assert!(obj.get("from_session").is_none());
    assert!(obj.get("to").is_none());
    assert_eq!(obj["recipient"], "ag_1");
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
        None,
        None,
    );
    let v = req.as_value().unwrap();
    assert_eq!(v["class"], "channel");
    assert_eq!(v["channel"], "shop");
    assert_eq!(v["payload"]["prio"], 1);
    assert_eq!(v["silent"], serde_json::Value::Bool(true));
    assert!(v.get("recipient").is_none());
}

// WP-M10: spawn body carries the required fields; absent optionals are
// omitted entirely (never null), present ones are sent verbatim.
#[test]
fn spawn_body_required_only_omits_optionals() {
    let v = spawn_body(
        Some("ses_src"),
        "reviewer",
        "review the api",
        "/data/workspace/api",
        None,
        None,
        None,
        None,
    );
    let obj = v.as_object().unwrap();
    assert_eq!(obj.len(), 4);
    assert_eq!(v["from_session"], "ses_src");
    assert_eq!(v["name"], "reviewer");
    assert_eq!(v["task"], "review the api");
    assert_eq!(v["directory"], "/data/workspace/api");
    for k in ["channel", "node", "agent", "model"] {
        assert!(obj.get(k).is_none(), "unexpected key {k}");
    }
}

#[test]
fn spawn_body_sends_present_optionals() {
    let v = spawn_body(
        Some("ses_src"),
        "reviewer",
        "review the api",
        "/data/workspace/api",
        Some("general"),
        Some("n2"),
        Some("plan"),
        Some("provider/model"),
    );
    assert_eq!(v["channel"], "general");
    assert_eq!(v["node"], "n2");
    assert_eq!(v["agent"], "plan");
    assert_eq!(v["model"], "provider/model");
}
