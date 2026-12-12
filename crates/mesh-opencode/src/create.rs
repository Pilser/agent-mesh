//! Session creation: `POST /api/session` on loopback, one POST, no retries (SP-1).
//!
//! Unlike delivery, the response body *is* read here — the returned
//! `data.id` / `data.location.directory` are verified against the request
//! before the caller registers anything (WP-M10 flow). There is deliberately
//! no `parentID` field anywhere in this module: a spawned session is always a
//! normal top-level session, never a child (SP-1, decision 3).

use serde::Serialize;
use serde_json::Value;

use crate::client::{endpoint_url, session_create_url, DeliveryClient, LOOPBACK_HOST};
use crate::{DeliveryTarget, Outcome};

/// The `location` object of a create-session request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionLocation {
    /// Absolute working directory on the target node (the required `--directory`).
    pub directory: String,
}

/// A model reference: `{id, providerID, variant?}` on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionModelRef {
    /// Model id (e.g. after the `/` in `provider/model`).
    pub id: String,
    /// Provider id, sent as `providerID`.
    #[serde(rename = "providerID")]
    pub provider_id: String,
    /// Optional variant; omitted from the wire when `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
}

/// The JSON body of `POST /api/session`. Optional fields are skipped when
/// absent. Invariant SP-1: this type has no `parentID` field, ever.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CreateSessionRequest {
    /// Mesh-minted `ses_` id (see `mesh_domain::SessionId::mint`); the server
    /// returns the existing session unchanged when the id already exists.
    pub id: String,
    /// Session title (the spawned agent's name in WP-M10).
    pub title: String,
    /// OpenCode persona (`build`, `plan`, …); omitted when `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Model selection; omitted when `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<SessionModelRef>,
    /// Where the session lives; `directory` is required by WP-M10 decision 2.
    pub location: SessionLocation,
    /// Free-form mesh metadata (e.g. `mesh_spawn` provenance); omitted when `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

/// A session the server created (or returned for an already-existing id),
/// with its `id`/`location` already verified against the request (SP-1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedSession {
    /// The verified session id (`data.id`, equal to the requested id).
    pub session_id: String,
    /// The verified working directory (`data.location.directory`).
    pub directory: String,
    /// The server-reported title (`data.title`); falls back to the requested
    /// title when the server omits it.
    pub title: String,
}

impl DeliveryClient {
    /// Create a top-level session: exactly one `POST /api/session` to
    /// `http://127.0.0.1:{t.port}/api/session`, basic auth from `t` like the
    /// other methods, never retried, never panics.
    ///
    /// `t.session_id` / `t.directory` are not used: the requested id and
    /// directory come from `req`, and `t` carries only port + credentials.
    /// On a 2xx the response is parsed and the returned `data.id` and
    /// `data.location.directory` are verified against `req` (SP-1); any
    /// mismatch, a non-2xx status, an unparseable/missing field, or a
    /// transport error is `Outcome::Failed`.
    pub async fn create_session(
        &self,
        req: &CreateSessionRequest,
        t: &DeliveryTarget,
    ) -> Result<CreatedSession, Outcome> {
        let url = session_create_url(LOOPBACK_HOST, t.port).map_err(|error| Outcome::Failed {
            status: None,
            error,
        })?;

        let request = self.http.post(url).json(req);
        let request = self.basic_auth_request(request, t);

        let response = request.send().await.map_err(|err| Outcome::Failed {
            status: err.status().map(|status| status.as_u16()),
            error: format!("OpenCode session create failed: {err}"),
        })?;

        let status = response.status().as_u16();
        if !(200..=299).contains(&status) {
            return Err(Outcome::Failed {
                status: Some(status),
                error: format!("OpenCode returned HTTP {status}"),
            });
        }

        let body: Value = response.json().await.map_err(|err| Outcome::Failed {
            status: Some(status),
            error: format!("OpenCode session create returned unparseable JSON: {err}"),
        })?;

        let data = body.get("data").ok_or_else(|| Outcome::Failed {
            status: Some(status),
            error: "OpenCode session create response missing `data`".to_owned(),
        })?;
        let returned_id =
            data.get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| Outcome::Failed {
                    status: Some(status),
                    error: "OpenCode session create response missing `data.id`".to_owned(),
                })?;
        let returned_directory = data
            .get("location")
            .and_then(|location| location.get("directory"))
            .and_then(Value::as_str)
            .ok_or_else(|| Outcome::Failed {
                status: Some(status),
                error: "OpenCode session create response missing `data.location.directory`"
                    .to_owned(),
            })?;

        // invariant: SP-1 — verify the returned session is the one requested,
        // in the directory requested, before the caller registers anything.
        if returned_id != req.id {
            return Err(Outcome::Failed {
                status: Some(status),
                error: format!(
                    "OpenCode session create returned id {returned_id} but requested {}",
                    req.id
                ),
            });
        }
        if returned_directory != req.location.directory {
            return Err(Outcome::Failed {
                status: Some(status),
                error: format!(
                    "OpenCode session create returned location.directory {returned_directory} but requested {}",
                    req.location.directory
                ),
            });
        }

        let title = data
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(req.title.as_str());

        Ok(CreatedSession {
            session_id: returned_id.to_owned(),
            directory: returned_directory.to_owned(),
            title: title.to_owned(),
        })
    }

    /// Delete a session: exactly one `DELETE /api/session/{t.session_id}` on
    /// loopback, basic auth from `t` like the other methods, never retried,
    /// never panics. A 2xx is `Admitted`; anything else is `Failed`. Used only
    /// for SP-4 cleanup when a spawn fails after the session was created.
    pub async fn delete_session(&self, t: &DeliveryTarget) -> Outcome {
        let url = match endpoint_url(LOOPBACK_HOST, t.port, &t.session_id, "") {
            Ok(url) => url,
            Err(error) => {
                return Outcome::Failed {
                    status: None,
                    error,
                }
            }
        };

        let request = self.http.delete(url);
        let request = self.basic_auth_request(request, t);

        let response = match request.send().await {
            Ok(response) => response,
            Err(err) => {
                return Outcome::Failed {
                    status: err.status().map(|status| status.as_u16()),
                    error: format!("OpenCode session delete failed: {err}"),
                }
            }
        };

        let status = response.status().as_u16();
        if (200..=299).contains(&status) {
            Outcome::Admitted { status }
        } else {
            Outcome::Failed {
                status: Some(status),
                error: format!("OpenCode returned HTTP {status}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{self, Receiver};
    use std::thread;
    use std::time::Duration;

    use serde_json::{json, Value};

    use super::{CreateSessionRequest, SessionLocation};
    use crate::{DeliveryClient, DeliveryTarget, Outcome};

    #[derive(Debug)]
    struct Captured {
        request_line: String,
        body: String,
    }

    /// Serve one fixed JSON response, capturing the wire bytes (mirrors the
    /// fake server in `tests.rs`, kept local so this module stays the owner
    /// of its own tests without pushing `tests.rs` over the line cap).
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
                    if key.trim().eq_ignore_ascii_case("content-length") {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                }
            }

            let mut bytes = vec![0u8; content_length];
            if reader.read_exact(&mut bytes).is_err() {
                return;
            }
            let _ = tx.send(Captured {
                request_line: request_line.trim_end().to_owned(),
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

    fn request() -> CreateSessionRequest {
        CreateSessionRequest {
            id: "ses_01TEST".to_owned(),
            title: "reviewer".to_owned(),
            agent: None,
            model: None,
            location: SessionLocation {
                directory: "/data/workspace/api".to_owned(),
            },
            metadata: None,
        }
    }

    fn target(port: u16) -> DeliveryTarget {
        DeliveryTarget {
            // Unused by create_session (the request carries id + directory).
            session_id: "ses_01TEST".to_owned(),
            port,
            username: "opencode".to_owned(),
            password: None,
            directory: "/data/workspace/api".to_owned(),
        }
    }

    // invariant: SP-1 — no parentID on the wire; a matching 200 returns Ok.
    #[tokio::test]
    async fn invariant_sp1_create_session_wire_shape_and_matching_response() {
        let (port, rx) = spawn_fake_json(
            200,
            r#"{"data":{"id":"ses_01TEST","title":"reviewer","location":{"directory":"/data/workspace/api"}}}"#,
        );
        let client = DeliveryClient::new();

        let created = client
            .create_session(&request(), &target(port))
            .await
            .expect("matching 200 returns the created session");

        assert_eq!(created.session_id, "ses_01TEST");
        assert_eq!(created.directory, "/data/workspace/api");
        assert_eq!(created.title, "reviewer");

        let captured = capture(&rx);
        assert_eq!(captured.request_line, "POST /api/session HTTP/1.1");
        let body: Value = serde_json::from_str(&captured.body).expect("json body");
        assert_eq!(body["id"], "ses_01TEST");
        assert_eq!(body["title"], "reviewer");
        assert_eq!(body["location"]["directory"], "/data/workspace/api");
        // invariant: SP-1 — never a child session.
        assert!(
            body.get("parentID").is_none(),
            "parentID must never be sent: {body}"
        );
        // Absent optionals are skipped, not sent as null.
        assert!(body.get("agent").is_none(), "agent must be skipped: {body}");
        assert!(body.get("model").is_none(), "model must be skipped: {body}");
        assert!(
            body.get("metadata").is_none(),
            "metadata must be skipped: {body}"
        );

        // Exactly one POST: no retry, no extra request.
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn create_session_non_2xx_is_failed() {
        let (port, rx) = spawn_fake_json(500, r#"{"error":"boom"}"#);
        let client = DeliveryClient::new();

        match client.create_session(&request(), &target(port)).await {
            Err(Outcome::Failed {
                status: Some(500), ..
            }) => {}
            other => panic!("expected Failed 500, got {other:?}"),
        }
        capture(&rx);
    }

    // invariant: SP-1 — a returned id that is not the requested id is Failed.
    #[tokio::test]
    async fn invariant_sp1_create_session_mismatched_returned_id_is_failed() {
        let (port, rx) = spawn_fake_json(
            200,
            r#"{"data":{"id":"ses_OTHER","title":"reviewer","location":{"directory":"/data/workspace/api"}}}"#,
        );
        let client = DeliveryClient::new();

        match client.create_session(&request(), &target(port)).await {
            Err(Outcome::Failed {
                status: Some(200),
                error,
            }) => {
                assert!(
                    error.contains("ses_OTHER"),
                    "error names returned id: {error}"
                );
                assert!(
                    error.contains("ses_01TEST"),
                    "error names requested id: {error}"
                );
            }
            other => panic!("expected Failed on id mismatch, got {other:?}"),
        }
        capture(&rx);
    }

    // invariant: SP-1 — a returned location that is not the requested
    // directory is Failed.
    #[tokio::test]
    async fn invariant_sp1_create_session_mismatched_returned_directory_is_failed() {
        let (port, rx) = spawn_fake_json(
            200,
            r#"{"data":{"id":"ses_01TEST","title":"reviewer","location":{"directory":"/elsewhere"}}}"#,
        );
        let client = DeliveryClient::new();

        match client.create_session(&request(), &target(port)).await {
            Err(Outcome::Failed {
                status: Some(200),
                error,
            }) => {
                assert!(
                    error.contains("/elsewhere"),
                    "error names returned dir: {error}"
                );
                assert!(
                    error.contains("/data/workspace/api"),
                    "error names requested dir: {error}"
                );
            }
            other => panic!("expected Failed on directory mismatch, got {other:?}"),
        }
        capture(&rx);
    }

    #[tokio::test]
    async fn create_session_serializes_agent_model_and_metadata_when_present() {
        let (port, rx) = spawn_fake_json(
            201,
            r#"{"data":{"id":"ses_01TEST","title":"reviewer","location":{"directory":"/data/workspace/api"}}}"#,
        );
        let client = DeliveryClient::new();
        let mut req = request();
        req.agent = Some("plan".to_owned());
        req.model = Some(super::SessionModelRef {
            id: "gpt-x".to_owned(),
            provider_id: "openai".to_owned(),
            variant: None,
        });
        req.metadata = Some(json!({"mesh_spawn": {"by": "agent_1"}}));

        assert!(client.create_session(&req, &target(port)).await.is_ok());

        let captured = capture(&rx);
        let body: Value = serde_json::from_str(&captured.body).expect("json body");
        assert_eq!(body["agent"], "plan");
        assert_eq!(
            body["model"],
            json!({"id": "gpt-x", "providerID": "openai"})
        );
        assert!(body["model"].get("parentID").is_none());
        assert!(body.get("parentID").is_none());
        assert_eq!(body["metadata"]["mesh_spawn"]["by"], "agent_1");
    }

    // invariant: SP-4 — cleanup deletes the just-created session by id.
    #[tokio::test]
    async fn invariant_sp4_delete_session_wire_shape() {
        let (port, rx) = spawn_fake_json(200, r#"{"data":{}}"#);
        let client = DeliveryClient::new();

        let outcome = client.delete_session(&target(port)).await;
        assert_eq!(outcome, Outcome::Admitted { status: 200 });

        let captured = capture(&rx);
        assert_eq!(
            captured.request_line,
            "DELETE /api/session/ses_01TEST HTTP/1.1"
        );
    }
}
