use serde_json::json;

use super::*;

// invariant: A-3 — the send body carries only client-supplied fields; with
// from_session + recipients present, exactly those keys appear and never
// server-minted fields (id/sender/created_at/origin_node). WP-M12: channel is
// required and recipients is a list.
#[test]
fn send_body_dm_multi_recipients_no_server_minted_fields() {
    let req = SendRequest::new(
        "dm".into(),
        "shop".into(),
        vec!["ag_1".into(), "ag_2".into()],
        "hi".into(),
        None,
        false,
        Some("ses_abc".into()),
    );
    let obj = req.as_value().unwrap();
    let obj = obj.as_object().unwrap();
    for k in obj.keys() {
        assert!(
            [
                "class",
                "channel",
                "recipients",
                "body",
                "payload",
                "silent",
                "from_session"
            ]
            .contains(&k.as_str()),
            "unexpected key {k}"
        );
        assert!(
            !matches!(k.as_str(), "id" | "sender" | "created_at" | "origin_node"),
            "server-minted field leaked: {k}"
        );
    }
    assert_eq!(obj["class"], "dm");
    assert_eq!(obj["channel"], "shop");
    assert_eq!(obj["recipients"], json!(["ag_1", "ag_2"]));
    assert_eq!(obj["from_session"], "ses_abc");
    assert_eq!(obj["body"], "hi");
    assert!(!obj.contains_key("recipient"));
    assert!(!obj.contains_key("to"));
    // silent:false is omitted; the server defaults to wake (silent=false).
    assert!(obj.get("silent").is_none());
}

#[test]
fn send_body_broadcast_omits_empty_recipients_and_optionals() {
    let req = SendRequest::new(
        "broadcast".into(),
        "general".into(),
        Vec::new(),
        "hello".into(),
        None,
        false,
        None,
    );
    let obj = req.as_value().unwrap();
    assert_eq!(obj["class"], "broadcast");
    assert_eq!(obj["channel"], "general");
    assert!(obj.get("recipients").is_none());
    assert!(obj.get("from_session").is_none());
    assert!(obj.get("payload").is_none());
}

#[test]
fn send_body_notification_carries_payload_and_silent() {
    let req = SendRequest::new(
        "notification".into(),
        "shop".into(),
        Vec::new(),
        "deploy".into(),
        Some(json!({"prio": 1})),
        true,
        None,
    );
    let v = req.as_value().unwrap();
    assert_eq!(v["class"], "notification");
    assert_eq!(v["channel"], "shop");
    assert_eq!(v["payload"]["prio"], 1);
    assert_eq!(v["silent"], serde_json::Value::Bool(true));
    assert!(v.get("recipients").is_none());
}

#[test]
fn validate_send_enforces_class_channel_target_rules() {
    let to = vec!["alice".to_string()];
    assert!(validate_send("channel", &to, None).is_err());
    assert!(validate_send("dm", &[], None).is_err());
    assert!(validate_send("dm", &to, None).is_ok());
    assert!(validate_send("broadcast", &to, None).is_err());
    assert!(validate_send("broadcast", &[], None).is_ok());
    assert!(validate_send("notification", &[], None).is_err());
    assert!(validate_send("notification", &[], Some(&json!({"event": "x"}))).is_ok());
    assert!(validate_send("notification", &to, Some(&json!({"event": "x"}))).is_err());
}

#[tokio::test]
async fn no_identity_falls_back_to_operator() {
    let c = crate::client::ApiClient::new("http://127.0.0.1:4097".into(), None);
    let scoped = scoped_session(&c, None, Some("listing nodes")).await.unwrap();
    assert!(scoped.is_none());
    assert!(!c.has_agent());
}

#[test]
fn feed_path_omits_default_limit_and_builds_filters() {
    assert_eq!(feed_path(None, None, None, None, None), "/api/messages");
    assert_eq!(
        feed_path(
            Some("general"),
            Some("dm"),
            Some("2026-12-15T09:00:00Z"),
            Some("2026-12-15T10:00:00Z"),
            Some(5)
        ),
        "/api/messages?channel=general&class=dm&since=2026-12-15T09:00:00Z&before=2026-12-15T10:00:00Z&limit=5"
    );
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

// channel-rules: create body carries `rules` only when --rules is present
// (an explicit empty string is present and sent, clearing/none semantics are
// the server's); the rules patch body is exactly {rules: <text>}.
#[test]
fn channels_create_body_rules_only_when_present() {
    let without = channels_create_body("shop", "a shop", None);
    assert_eq!(without["slug"], "shop");
    assert_eq!(without["description"], "a shop");
    assert!(without.get("rules").is_none());

    let with = channels_create_body("shop", "a shop", Some("Be kind."));
    assert_eq!(with["rules"], "Be kind.");

    let empty = channels_create_body("shop", "a shop", Some(""));
    assert_eq!(empty["rules"], "");
}

#[test]
fn channels_rules_patch_body_sets_and_clears() {
    assert_eq!(channels_rules_patch_body("Be kind."), json!({"rules": "Be kind."}));
    assert_eq!(channels_rules_patch_body(""), json!({"rules": ""}));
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
