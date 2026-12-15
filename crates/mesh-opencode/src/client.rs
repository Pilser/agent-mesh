//! The V2 HTTP client: one POST, loopback only, no retries, no body parsing.

use mesh_domain::Envelope;
use reqwest::{Client, RequestBuilder, Url};
use serde::Serialize;
use serde_json::{json, Value};

use crate::{render_envelope, DeliveryTarget, Outcome};

/// Basic-auth username fallback used by callers; the client uses the target's
/// username verbatim and never synthesizes one.
const DEFAULT_USERNAME: &str = "opencode";
/// The only host the client will ever dial (D-1 at the client boundary).
pub(crate) const LOOPBACK_HOST: &str = "127.0.0.1";

/// A client for the local OpenCode V2 prompt endpoint.
pub struct DeliveryClient {
    pub(crate) http: Client,
}

/// The JSON body of `POST /api/session/{id}/prompt`.
///
/// `id` is derived from the envelope id and the target session id, used as
/// OpenCode's message idempotency key so at-least-once retries to the same
/// session return the original item instead of duplicating it, while different
/// recipient sessions get distinct ids (OpenCode message ids are globally unique).
#[derive(Debug, Serialize)]
pub(crate) struct PromptBody {
    id: String,
    text: String,
    delivery: &'static str,
}

/// Derive the per-recipient prompt id. Pure and stable across processes:
/// `<env_id>-<16 hex chars of FNV-1a 64 over session_id>`. Starts with `msg_`
/// because `env_id` does; same envelope + same session is identical (retry-safe),
/// same envelope + different session differs, and different envelopes differ.
pub(crate) fn prompt_id(env_id: &str, session_id: &str) -> String {
    format!("{env_id}-{:016x}", fnv1a_64(session_id.as_bytes()))
}

/// 64-bit FNV-1a: small, deterministic, not `DefaultHasher` (whose output is
/// not guaranteed stable across Rust releases or processes).
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Build the prompt body from one envelope and target session. Pure; retries to
/// the same session serialize the same `id`, different sessions get different ids.
pub(crate) fn prompt_body(env: &Envelope, session_id: &str) -> PromptBody {
    PromptBody {
        id: prompt_id(env.id.as_str(), session_id),
        text: DeliveryClient::render(env),
        delivery: delivery_mode(env.silent),
    }
}

impl DeliveryClient {
    /// Build a client. No I/O happens here.
    ///
    /// System proxies are disabled: a proxy would turn a loopback URL into a
    /// remote dial, which the loopback-only contract forbids.
    pub fn new() -> Self {
        let http = Client::builder()
            .no_proxy()
            .build()
            .unwrap_or_else(|_| Client::new());
        Self { http }
    }

    /// Render `env` and POST it once to the target's local session.
    ///
    /// Never panics: every failure — including a refused host — is an
    /// `Outcome::Failed`. The response body is never read or parsed; any 2xx is
    /// `Admitted` (D-3). The worker, not this method, owns retry/backoff.
    pub async fn deliver(&self, env: &Envelope, t: &DeliveryTarget) -> Outcome {
        let url = match endpoint_url(LOOPBACK_HOST, t.port, &t.session_id, "prompt") {
            Ok(url) => url,
            Err(error) => return Outcome::Failed { status: None, error },
        };

        let body = prompt_body(env, &t.session_id);

        let request = self.http.post(url).json(&body);
        let request = self.basic_auth_request(request, t);

        let response = match request.send().await {
            Ok(response) => response,
            Err(err) => {
                return Outcome::Failed {
                    status: err.status().map(|status| status.as_u16()),
                    error: format!("OpenCode request failed: {err}"),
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

    /// Interrupt a running turn: `POST /api/session/{id}/interrupt` with an empty
    /// `{}` JSON body. Exactly one request, never retried, never panics.
    ///
    /// A 2xx (the server answers `{"interrupted":true}`) is `Admitted`; anything
    /// else — non-2xx or transport error — is `Failed`. An already-idle session
    /// is not an error; it just reports `interrupted:false` (I-1).
    pub async fn interrupt(&self, t: &DeliveryTarget) -> Outcome {
        let url = match endpoint_url(LOOPBACK_HOST, t.port, &t.session_id, "interrupt") {
            Ok(url) => url,
            Err(error) => return Outcome::Failed { status: None, error },
        };

        let request = self.http.post(url).json(&json!({}));
        let request = self.basic_auth_request(request, t);

        let response = match request.send().await {
            Ok(response) => response,
            Err(err) => {
                return Outcome::Failed {
                    status: err.status().map(|status| status.as_u16()),
                    error: format!("OpenCode interrupt failed: {err}"),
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

    /// Ask whether a session is idle: `GET /api/session/{id}` and inspect
    /// `data.time.busy` / `data.time.idle`.
    ///
    /// Returns `Some(true)` when `idle > busy` or `busy` is null, `Some(false)`
    /// when `busy >= idle`, and `None` on any transport/parse error or a missing
    /// or non-numeric field. Used by the wake worker to avoid starting a second
    /// concurrent turn.
    pub async fn is_idle(&self, t: &DeliveryTarget) -> Option<bool> {
        let url = match endpoint_url(LOOPBACK_HOST, t.port, &t.session_id, "") {
            Ok(url) => url,
            Err(_) => return None,
        };

        let request = self.http.get(url);
        let request = self.basic_auth_request(request, t);

        let response = match request.send().await {
            Ok(response) => response,
            Err(_) => return None,
        };
        if !response.status().is_success() {
            return None;
        }

        let body: Value = match response.json().await {
            Ok(body) => body,
            Err(_) => return None,
        };

        let time = body.get("data")?.get("time")?;
        let busy = time.get("busy").and_then(Value::as_f64);
        let idle = time.get("idle").and_then(Value::as_f64);

        match (busy, idle) {
            (None, _) => Some(true),
            (_, None) => None,
            (Some(busy), Some(idle)) => Some(idle > busy),
        }
    }

    /// The recorded outcome of a session's last turn:
    /// `GET /api/session/{id}`, mirroring [`is_idle`](Self::is_idle)'s
    /// URL/auth, and reading `data.outcome` (`"succeeded"` / `"failed"` /
    /// `"interrupted"`, with a top-level `outcome` accepted as a fallback).
    ///
    /// Returns `None` on any transport/parse/non-2xx error or when the
    /// outcome is missing/empty — callers treat `None` as "not finished
    /// (or unknown) yet", never as failure.
    pub async fn session_outcome(&self, t: &DeliveryTarget) -> Option<String> {
        let url = match endpoint_url(LOOPBACK_HOST, t.port, &t.session_id, "") {
            Ok(url) => url,
            Err(_) => return None,
        };

        let request = self.http.get(url);
        let request = self.basic_auth_request(request, t);

        let response = match request.send().await {
            Ok(response) => response,
            Err(_) => return None,
        };
        if !response.status().is_success() {
            return None;
        }

        let body: Value = match response.json().await {
            Ok(body) => body,
            Err(_) => return None,
        };

        let outcome = body
            .get("data")
            .and_then(|data| data.get("outcome"))
            .and_then(Value::as_str)
            .or_else(|| body.get("outcome").and_then(Value::as_str))?;
        if outcome.is_empty() {
            return None;
        }
        Some(outcome.to_owned())
    }

    /// The exact text that will be sent — pure and byte-checked by tests.
    pub fn render(env: &Envelope) -> String {
        render_envelope(env)
    }

    /// Attach Basic auth from `t` only when a non-blank password is set (C-4).
    pub(crate) fn basic_auth_request(
        &self,
        request: RequestBuilder,
        t: &DeliveryTarget,
    ) -> RequestBuilder {
        if let Some(password) = t
            .password
            .as_deref()
            .filter(|password| !password.trim().is_empty())
        {
            let username = if t.username.trim().is_empty() {
                DEFAULT_USERNAME
            } else {
                t.username.as_str()
            };
            return request.basic_auth(username, Some(password));
        }
        request
    }
}

impl Default for DeliveryClient {
    fn default() -> Self {
        Self::new()
    }
}

/// Every delivered message is injected into the conversation ("no hidden
/// queue"), so the V2 `delivery` field is always `steer`, regardless of the
/// envelope's `silent` flag. `silent` remains envelope metadata only.
///
/// This supersedes the old D-4 mapping (`silent:true → queue`). The V2 enum is
/// `steer` (insert into the conversation and wake the agent) or `queue` (store
/// only, no injection); `wake` is **not** a valid value — the server rejects it
/// with 400. Verified against a live OpenCode server.
pub(crate) fn delivery_mode(_silent: bool) -> &'static str {
    "steer"
}

/// Refuse anything but loopback before a socket is opened (D-1).
fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("127.0.0.1") || host.eq_ignore_ascii_case("localhost")
}

/// Build a session URL. `host` is checked before parse/dial; the session id is
/// pushed as a single path segment so it cannot escape the path or change host.
/// `suffix` (`"prompt"`, `"interrupt"`, or `""` for the bare session) is the
/// final path segment, added only when non-empty.
pub(crate) fn endpoint_url(host: &str, port: u16, session_id: &str, suffix: &str) -> Result<Url, String> {
    if !is_loopback_host(host) {
        return Err(format!("refusing non-loopback OpenCode host: {host}"));
    }
    let mut url = Url::parse(&format!("http://{host}:{port}/api/session"))
        .map_err(|err| format!("invalid OpenCode endpoint: {err}"))?;
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| "OpenCode endpoint cannot be a base".to_owned())?;
        segments.push(session_id);
        if !suffix.is_empty() {
            segments.push(suffix);
        }
    }
    Ok(url)
}

/// Build the session-collection URL for `POST /api/session` (session create).
/// Same loopback guard as [`endpoint_url`]; there is no session path segment.
pub(crate) fn session_create_url(host: &str, port: u16) -> Result<Url, String> {
    if !is_loopback_host(host) {
        return Err(format!("refusing non-loopback OpenCode host: {host}"));
    }
    Url::parse(&format!("http://{host}:{port}/api/session"))
        .map_err(|err| format!("invalid OpenCode endpoint: {err}"))
}
