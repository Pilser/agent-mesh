//! WP-M08 — fake OpenCode server on loopback.
//!
//! A `hyper`/`tokio` listener that records every prompt POST so a test can
//! assert the exact wire (`delivery.md` §2): one POST, the rendered body, and
//! the presence/absence of the Basic auth header. The HTTP status is
//! configurable so D-3 (admitted only on 2xx) can be exercised.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;

use bytes::Bytes;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use http_body_util::{BodyExt, Full};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

/// One recorded OpenCode prompt request.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    /// Raw `Authorization` header value, if any (C-4).
    pub auth: Option<String>,
    /// The raw JSON body.
    pub body: String,
}

/// A loopback OpenCode V2 prompt endpoint. Returns `status` for every prompt.
pub struct FakeOpenCode {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    handle: JoinHandle<()>,
}

impl FakeOpenCode {
    /// Start a fake OpenCode server on an ephemeral loopback port.
    pub async fn start(status: StatusCode) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake opencode");
        let addr = listener.local_addr().expect("fake opencode addr");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_for_spawn = requests.clone();

        let handle = tokio::spawn(async move {
            loop {
                let (stream, _) = match listener.accept().await {
                    Ok(x) => x,
                    Err(_) => continue,
                };
                let io = TokioIo::new(stream);
                let state = requests_for_spawn.clone();
                let sc = status;
                tokio::spawn(async move {
                    let service = service_fn(move |req: Request<Incoming>| {
                        let state = state.clone();
                        async move {
                            let (parts, body) = req.into_parts();
                            let bytes = body
                                .collect()
                                .await
                                .map(|c| c.to_bytes())
                                .unwrap_or_default();
                            let auth = parts
                                .headers
                                .get(hyper::header::AUTHORIZATION)
                                .and_then(|v| v.to_str().ok())
                                .map(|s| s.to_owned());
                            state.lock().await.push(RecordedRequest {
                                method: parts.method.as_str().to_owned(),
                                path: parts.uri.path().to_owned(),
                                auth,
                                body: String::from_utf8_lossy(&bytes).into_owned(),
                            });
                            let resp = Response::builder()
                                .status(sc)
                                .body(Full::new(Bytes::new()))
                                .expect("fake opencode response");
                            Ok::<_, Infallible>(resp)
                        }
                    });
                    let _ = http1::Builder::new().serve_connection(io, service).await;
                });
            }
        });

        crate::nodes::wait_tcp(addr).await;

        FakeOpenCode {
            addr,
            requests,
            handle,
        }
    }
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Requests recorded so far, oldest first.
    pub async fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().await.clone()
    }
}

impl Drop for FakeOpenCode {
    fn drop(&mut self) {
        self.handle.abort();
    }
}
