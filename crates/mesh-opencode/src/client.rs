//! The V2 HTTP client: one POST, loopback only, no retries, no body parsing.

use mesh_domain::Envelope;
use reqwest::{Client, Url};
use serde::Serialize;

use crate::{render_envelope, DeliveryTarget, Outcome};

/// Basic-auth username fallback used by callers; the client uses the target's
/// username verbatim and never synthesizes one.
const DEFAULT_USERNAME: &str = "opencode";
/// The only host the client will ever dial (D-1 at the client boundary).
const LOOPBACK_HOST: &str = "127.0.0.1";

/// A client for the local OpenCode V2 prompt endpoint.
pub struct DeliveryClient {
    http: Client,
}

/// The JSON body of `POST /api/session/{id}/prompt`.
#[derive(Debug, Serialize)]
struct PromptBody<'a> {
    text: String,
    delivery: &'a str,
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
        let url = match endpoint_url(LOOPBACK_HOST, t.port, &t.session_id) {
            Ok(url) => url,
            Err(error) => return Outcome::Failed { status: None, error },
        };

        let body = PromptBody {
            text: Self::render(env),
            delivery: delivery_mode(env.silent),
        };

        let mut request = self.http.post(url).json(&body);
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
            request = request.basic_auth(username, Some(password));
        }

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

    /// The exact text that will be sent — pure and byte-checked by tests.
    pub fn render(env: &Envelope) -> String {
        render_envelope(env)
    }
}

impl Default for DeliveryClient {
    fn default() -> Self {
        Self::new()
    }
}

/// D-4: the only mapping from `silent` to the V2 `delivery` field.
///
/// The V2 enum is `steer` (insert into the conversation and wake the agent) or
/// `queue` (store only, no injection). `wake` is **not** a valid value — the
/// server rejects it with 400. Verified against a live OpenCode server.
pub(crate) fn delivery_mode(silent: bool) -> &'static str {
    if silent {
        "queue"
    } else {
        "steer"
    }
}

/// Refuse anything but loopback before a socket is opened (D-1).
fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("127.0.0.1") || host.eq_ignore_ascii_case("localhost")
}

/// Build the prompt URL. `host` is checked before parse/dial; the session id is
/// pushed as a single path segment so it cannot escape the path or change host.
pub(crate) fn endpoint_url(host: &str, port: u16, session_id: &str) -> Result<Url, String> {
    if !is_loopback_host(host) {
        return Err(format!("refusing non-loopback OpenCode host: {host}"));
    }
    let mut url = Url::parse(&format!("http://{host}:{port}/api/session"))
        .map_err(|err| format!("invalid OpenCode endpoint: {err}"))?;
    url.path_segments_mut()
        .map_err(|_| "OpenCode endpoint cannot be a base".to_owned())?
        .push(session_id)
        .push("prompt");
    Ok(url)
}
