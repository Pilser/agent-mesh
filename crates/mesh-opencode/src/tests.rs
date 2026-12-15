//! Unit + wire tests. The fake server is a raw std TCP listener, so no extra
//! dev-dependency is needed and no real OpenCode process is involved.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use chrono::Utc;
use mesh_domain::{AgentId, Envelope, MessageClass, MsgId, NodeId, Sender};
use serde_json::{json, Value};

use super::client::{delivery_mode, endpoint_url, prompt_id};
use super::{is_terminal, DeliveryClient, DeliveryTarget, Outcome};

pub(super) fn envelope(
    class: MessageClass,
    channel: &str,
    payload: Option<Value>,
    silent: bool,
    body: &str,
) -> Envelope {
    Envelope {
        id: MsgId::new("msg_1"),
        class,
        channel: channel.to_owned(),
        recipients: if class == MessageClass::Dm {
            vec![AgentId::new("agent_2")]
        } else {
            Vec::new()
        },
        sender: Sender {
            agent_id: AgentId::new("agent_1"),
            agent_key: "agent-key".to_owned(),
            node_id: NodeId::new("node_1"),
            username: String::new(),
            name: String::new(),
            repo: String::new(),
            node_name: String::new(),
        },
        body: body.to_owned(),
        payload,
        silent,
        created_at: Utc::now(),
        origin_node: NodeId::new("node_1"),
    }
}

fn target(port: u16) -> DeliveryTarget {
    DeliveryTarget {
        session_id: "sess_1".to_owned(),
        port,
        username: "opencode".to_owned(),
        password: None,
        directory: "/tmp/agent".to_owned(),
    }
}

#[derive(Debug)]
struct Captured {
    request_line: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Captured {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Serve `statuses.len()` requests, one connection each, capturing the wire bytes.
fn spawn_fake(statuses: &[u16]) -> (u16, Receiver<Captured>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback fake server");
    let port = listener.local_addr().expect("local_addr").port();
    let statuses = statuses.to_vec();
    let (tx, rx) = mpsc::channel();

    thread::spawn(move || {
        for status in statuses {
            let (mut stream, _) = match listener.accept() {
                Ok(accepted) => accepted,
                Err(_) => break,
            };
            let mut reader = BufReader::new(match stream.try_clone() {
                Ok(clone) => clone,
                Err(_) => break,
            });

            let mut request_line = String::new();
            if reader.read_line(&mut request_line).is_err() {
                break;
            }

            let mut headers = Vec::new();
            let mut content_length = 0usize;
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                if line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((key, value)) = line.trim_end().split_once(':') {
                    let key = key.trim().to_owned();
                    let value = value.trim().to_owned();
                    if key.eq_ignore_ascii_case("content-length") {
                        content_length = value.parse().unwrap_or(0);
                    }
                    headers.push((key, value));
                }
            }

            let mut bytes = vec![0u8; content_length];
            if reader.read_exact(&mut bytes).is_err() {
                break;
            }
            let _ = tx.send(Captured {
                request_line: request_line.trim_end().to_owned(),
                headers,
                body: String::from_utf8_lossy(&bytes).into_owned(),
            });

            let response = format!(
                "HTTP/1.1 {status} Test\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });

    (port, rx)
}

/// Serve one fixed JSON response, capturing the wire bytes on the channel.
fn spawn_fake_json(status: u16, body: &str) -> (u16, Receiver<Captured>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback fake server");
    let port = listener.local_addr().expect("local_addr").port();
    let body = body.to_owned();
    let (tx, rx) = mpsc::channel();

    thread::spawn(move || {
        let (mut stream, _) = match listener.accept() {
            Ok(accepted) => accepted,
            Err(_) => return,
        };
        let mut reader = BufReader::new(match stream.try_clone() {
            Ok(clone) => clone,
            Err(_) => return,
        });

        let mut request_line = String::new();
        if reader.read_line(&mut request_line).is_err() {
            return;
        }

        let mut headers = Vec::new();
        let mut content_length = 0usize;
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((key, value)) = line.trim_end().split_once(':') {
                let key = key.trim().to_owned();
                let value = value.trim().to_owned();
                if key.eq_ignore_ascii_case("content-length") {
                    content_length = value.parse().unwrap_or(0);
                }
                headers.push((key, value));
            }
        }

        let mut bytes = vec![0u8; content_length];
        if reader.read_exact(&mut bytes).is_err() {
            return;
        }
        let _ = tx.send(Captured {
            request_line: request_line.trim_end().to_owned(),
            headers,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        });

        let response = format!(
            "HTTP/1.1 {0} Test\r\nContent-Type: application/json\r\nContent-Length: {1}\r\nConnection: close\r\n\r\n{2}",
            status, body.len(), body
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    });

    (port, rx)
}

fn capture(rx: &Receiver<Captured>) -> Captured {
    rx.recv_timeout(Duration::from_secs(5))
        .expect("fake server saw the request")
}

#[test]
fn render_is_exact_per_class_including_channel_and_notification_payload() {
    let dm = envelope(MessageClass::Dm, "general", None, false, "hello");
    assert_eq!(
        DeliveryClient::render(&dm),
        "[mesh:dm channel=general from=agent-key msg=msg_1]\nhello"
    );

    let dm_channel = envelope(MessageClass::Dm, "shop-backend", None, false, "hello");
    assert_eq!(
        DeliveryClient::render(&dm_channel),
        "[mesh:dm channel=shop-backend from=agent-key msg=msg_1]\nhello"
    );

    let broadcast = envelope(MessageClass::Broadcast, "general", None, false, "hello");
    assert_eq!(
        DeliveryClient::render(&broadcast),
        "[mesh:broadcast channel=general from=agent-key msg=msg_1]\nhello"
    );

    let note = envelope(
        MessageClass::Notification,
        "general",
        Some(json!({"event": "deploy.finished", "service": "api"})),
        true,
        "hello",
    );
    assert_eq!(
        DeliveryClient::render(&note),
        "[mesh:notification channel=general from=agent-key msg=msg_1]\nhello\n\n--- payload ---\n{\"event\":\"deploy.finished\",\"service\":\"api\"}"
    );

    // No trailing newline is added; an existing one is preserved verbatim.
    let plain = envelope(MessageClass::Broadcast, "general", None, false, "line\n");
    assert_eq!(
        DeliveryClient::render(&plain),
        "[mesh:broadcast channel=general from=agent-key msg=msg_1]\nline\n"
    );
}

#[test]
fn terminal_policy_excludes_timeouts_busy_throttling_and_transport_errors() {
    assert!(is_terminal(Some(400)));
    assert!(is_terminal(Some(404)));
    assert!(is_terminal(Some(499)));
    assert!(!is_terminal(Some(408)));
    assert!(!is_terminal(Some(409)));
    assert!(!is_terminal(Some(429)));
    assert!(!is_terminal(Some(500)));
    assert!(!is_terminal(Some(503)));
    assert!(!is_terminal(None));
}

#[test]
fn non_loopback_host_is_refused_without_dialing() {
    assert!(endpoint_url("example.com", 4096, "sess_1", "interrupt").is_err());
    assert!(endpoint_url("127.0.0.2", 4096, "sess_1", "interrupt").is_err());
    assert!(endpoint_url("::1", 4096, "sess_1", "interrupt").is_err());
    assert!(endpoint_url("127.0.0.1.evil.test", 4096, "sess_1", "").is_err());

    let ok = endpoint_url("localhost", 4096, "sess_1", "prompt").expect("loopback host");
    assert_eq!(ok.as_str(), "http://localhost:4096/api/session/sess_1/prompt");

    let interrupt = endpoint_url("127.0.0.1", 4096, "sess_1", "interrupt").expect("loopback host");
    assert_eq!(interrupt.as_str(), "http://127.0.0.1:4096/api/session/sess_1/interrupt");

    let session = endpoint_url("127.0.0.1", 4096, "sess_1", "").expect("loopback host");
    assert_eq!(session.as_str(), "http://127.0.0.1:4096/api/session/sess_1");

    // Even a hostile session id cannot move the request off loopback.
    let hostile = endpoint_url("127.0.0.1", 4096, "evil.example/x", "interrupt").expect("loopback host");
    assert_eq!(hostile.host_str(), Some("127.0.0.1"));
}

#[tokio::test]
async fn every_prompt_is_steer_regardless_of_silent() {
    let (port, rx) = spawn_fake(&[200, 200]);
    let client = DeliveryClient::new();

    let silent = envelope(
        MessageClass::Notification,
        "general",
        Some(json!({"event": "x"})),
        true,
        "hi",
    );
    assert!(matches!(
        client.deliver(&silent, &target(port)).await,
        Outcome::Admitted { status: 200 }
    ));
    let first = capture(&rx);
    assert_eq!(first.request_line, "POST /api/session/sess_1/prompt HTTP/1.1");
    assert_eq!(first.header("content-type"), Some("application/json"));
    let first_json: Value = serde_json::from_str(&first.body).expect("json body");
    assert_eq!(first_json["id"], prompt_id("msg_1", "sess_1"));
    // No hidden queue: even a silent envelope is injected as `steer`.
    assert_eq!(first_json["delivery"], "steer");
    assert_eq!(first_json["text"], DeliveryClient::render(&silent));
    assert_eq!(delivery_mode(true), "steer");

    let loud = envelope(
        MessageClass::Notification,
        "general",
        Some(json!({"event": "x"})),
        false,
        "hi",
    );
    assert!(matches!(
        client.deliver(&loud, &target(port)).await,
        Outcome::Admitted { status: 200 }
    ));
    let second = capture(&rx);
    let second_json: Value = serde_json::from_str(&second.body).expect("json body");
    assert_eq!(second_json["id"], prompt_id("msg_1", "sess_1"));
    assert_eq!(second_json["delivery"], "steer");
    assert_eq!(second_json["text"], DeliveryClient::render(&loud));
    assert_eq!(delivery_mode(false), "steer");

    // Exactly one POST per deliver call: no retry, no extra request.
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn invariant_c4_no_auth_header_without_a_password() {
    let (port, rx) = spawn_fake(&[200, 200, 200]);
    let client = DeliveryClient::new();
    let note = || {
        envelope(
            MessageClass::Broadcast,
            "general",
            None,
            false,
            "hello",
        )
    };

    client.deliver(&note(), &target(port)).await;
    assert!(capture(&rx).header("authorization").is_none());

    let mut blank = target(port);
    blank.password = Some("   ".to_owned());
    client.deliver(&note(), &blank).await;
    assert!(capture(&rx).header("authorization").is_none());

    let mut with_password = target(port);
    with_password.password = Some("secret".to_owned());
    assert!(matches!(
        client.deliver(&note(), &with_password).await,
        Outcome::Admitted { status: 200 }
    ));
    assert_eq!(
        capture(&rx).header("authorization"),
        // base64("opencode:secret")
        Some("Basic b3BlbmNvZGU6c2VjcmV0")
    );
}

#[tokio::test]
async fn status_mapping_2xx_admitted_and_terminal_policy() {
    let (port, rx) = spawn_fake(&[200, 409, 429, 503, 404]);
    let client = DeliveryClient::new();
    let msg = envelope(MessageClass::Dm, "general", None, false, "hello");

    let admitted = client.deliver(&msg, &target(port)).await;
    assert_eq!(admitted, Outcome::Admitted { status: 200 });
    capture(&rx);

    for (status, terminal) in [(409u16, false), (429, false), (503, false), (404, true)] {
        let outcome = client.deliver(&msg, &target(port)).await;
        match &outcome {
            Outcome::Failed {
                status: Some(seen),
                error,
            } => {
                assert_eq!(*seen, status);
                assert!(!error.is_empty());
            }
            other => panic!("expected Failed with status, got {other:?}"),
        }
        assert_eq!(is_terminal(outcome.status()), terminal);
        capture(&rx);
    }
}

#[tokio::test]
async fn interrupt_posts_exactly_once_to_interrupt_with_basic_auth_when_password_set() {
    let (port, rx) = spawn_fake(&[200]);
    let client = DeliveryClient::new();
    let mut t = target(port);
    t.password = Some("secret".to_owned());

    assert_eq!(client.interrupt(&t).await, Outcome::Admitted { status: 200 });

    let captured = capture(&rx);
    assert_eq!(captured.request_line, "POST /api/session/sess_1/interrupt HTTP/1.1");
    assert_eq!(
        captured.header("authorization"),
        // base64("opencode:secret")
        Some("Basic b3BlbmNvZGU6c2VjcmV0")
    );
    let body: Value = serde_json::from_str(&captured.body).expect("json body");
    assert_eq!(body, json!({}));

    // Exactly one POST: no retry, no extra request.
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn interrupt_non_2xx_is_failed_and_no_auth_without_password() {
    let (port, rx) = spawn_fake(&[500]);
    let client = DeliveryClient::new();

    match client.interrupt(&target(port)).await {
        Outcome::Failed { status: Some(500), .. } => {}
        other => panic!("expected Failed 500, got {other:?}"),
    }
    let captured = capture(&rx);
    assert!(captured.header("authorization").is_none());
}

#[tokio::test]
async fn is_idle_parses_busy_idle() {
    let client = DeliveryClient::new();

    // idle 5 > busy 2 -> Some(true)
    let (port, rx) = spawn_fake_json(200, r#"{"data":{"time":{"busy":2,"idle":5}}}"#);
    assert_eq!(client.is_idle(&target(port)).await, Some(true));
    let captured = capture(&rx);
    assert_eq!(captured.request_line, "GET /api/session/sess_1 HTTP/1.1");
    assert!(captured.header("authorization").is_none());

    // busy 5 >= idle 2 -> Some(false)
    let (port, rx) = spawn_fake_json(200, r#"{"data":{"time":{"busy":5,"idle":2}}}"#);
    assert_eq!(client.is_idle(&target(port)).await, Some(false));
    capture(&rx);

    // busy is null -> Some(true), even when idle is also null
    let (port, rx) = spawn_fake_json(200, r#"{"data":{"time":{"busy":null,"idle":null}}}"#);
    assert_eq!(client.is_idle(&target(port)).await, Some(true));
    capture(&rx);

    // busy present but idle non-numeric -> None (unparseable)
    let (port, rx) = spawn_fake_json(200, r#"{"data":{"time":{"busy":1,"idle":"?"}}}"#);
    assert_eq!(client.is_idle(&target(port)).await, None);
    capture(&rx);

    // non-2xx -> None
    let (port, rx) = spawn_fake_json(500, "");
    assert_eq!(client.is_idle(&target(port)).await, None);
    capture(&rx);

    // unparseable response body -> None
    let (port, rx) = spawn_fake_json(200, "not json");
    assert_eq!(client.is_idle(&target(port)).await, None);
    capture(&rx);

    // missing data.time -> None
    let (port, rx) = spawn_fake_json(200, r#"{"data":{}}"#);
    assert_eq!(client.is_idle(&target(port)).await, None);
    capture(&rx);
}

#[tokio::test]
async fn session_outcome_parses_data_outcome_and_none_on_404() {
    let client = DeliveryClient::new();

    let (port, rx) = spawn_fake_json(200, r#"{"data":{"outcome":"failed"}}"#);
    assert_eq!(
        client.session_outcome(&target(port)).await,
        Some("failed".to_owned())
    );
    let captured = capture(&rx);
    assert_eq!(captured.request_line, "GET /api/session/sess_1 HTTP/1.1");

    let (port, rx) = spawn_fake_json(404, r#"{"error":"not found"}"#);
    assert_eq!(client.session_outcome(&target(port)).await, None);
    capture(&rx);

    // Missing/empty outcome is None ("not finished yet"), never a failure.
    let (port, rx) = spawn_fake_json(200, r#"{"data":{}}"#);
    assert_eq!(client.session_outcome(&target(port)).await, None);
    capture(&rx);
}
