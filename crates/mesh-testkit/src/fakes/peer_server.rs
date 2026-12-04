//! WP-M08 — fake peer server on loopback.
//!
//! Serves the frozen `/peer/ops` pull wire (`sync.md` §5) from a real
//! `MeshStore`. It lets a real `mesh-sync` `ReqwestTransport` + `Syncer`
//! drain ops across the real HTTP wire between two stores, so convergence
//! scenarios (S-1..S-5) exercise the production sync path end to end.
//!
//! The bearer check mirrors `auth::peer_authorized` so the fake honours A-2.

use std::convert::Infallible;
use std::net::SocketAddr;

use bytes::Bytes;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use http_body_util::Full;
use mesh_domain::OpId;
use mesh_store::MeshStore;
use tokio::task::JoinHandle;

type ResBody = Full<Bytes>;

fn json(status: StatusCode, value: &serde_json::Value) -> Response<ResBody> {
    let bytes = serde_json::to_vec(value).expect("fake peer json");
    Response::builder()
        .status(status)
        .header(hyper::header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(bytes)))
        .expect("fake peer response")
}

fn unauthorized() -> Response<ResBody> {
    json(
        StatusCode::UNAUTHORIZED,
        &serde_json::json!({ "error": { "code": "unauthorized", "message": "bad bearer" } }),
    )
}

fn not_found() -> Response<ResBody> {
    json(
        StatusCode::NOT_FOUND,
        &serde_json::json!({ "error": { "code": "not_found", "message": "route" } }),
    )
}

fn authorized(req: &Request<Incoming>, secret: &str) -> bool {
    req.headers()
        .get(hyper::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(|v| v == format!("Bearer {secret}"))
        .unwrap_or(false)
}

fn query_param(query: Option<&str>, key: &str) -> Option<String> {
    query?.split('&').find_map(|kv| kv.strip_prefix(key).and_then(|rest| rest.strip_prefix('=')).map(|v| v.to_owned()))
}

async fn ops_get(store: MeshStore, req: Request<Incoming>) -> Response<ResBody> {
    let query = req.uri().query();
    let since: Option<OpId> = query_param(query, "since").map(OpId::new);
    let limit: usize = query_param(query, "limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(500)
        .min(2000);
    let ops = store.ops_since(since.as_ref(), limit).await.unwrap_or_default();
    let next = ops.last().map(|o| o.op_id.clone());
    json(StatusCode::OK, &serde_json::json!({ "ops": ops, "next": next }))
}

/// A loopback endpoint that serves one store's op log over `/peer/ops`.
pub struct FakePeerServer {
    addr: SocketAddr,
    handle: JoinHandle<()>,
}

impl FakePeerServer {
    pub async fn start(store: MeshStore, secret: &str) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake peer");
        let addr = listener.local_addr().expect("fake peer addr");
        let sec = secret.to_owned();
        let handle = tokio::spawn(async move {
            loop {
                let (stream, _) = match listener.accept().await {
                    Ok(x) => x,
                    Err(_) => continue,
                };
                let io = TokioIo::new(stream);
                let st = store.clone();
                let sc = sec.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |req: Request<Incoming>| {
                        let st = st.clone();
                        let sc = sc.clone();
                        async move {
                            if !authorized(&req, &sc) {
                                return Ok::<_, Infallible>(unauthorized());
                            }
                            let resp = match (req.method(), req.uri().path()) {
                                (&Method::GET, "/peer/ops") => ops_get(st, req).await,
                                _ => not_found(),
                            };
                            Ok(resp)
                        }
                    });
                    let _ = http1::Builder::new().serve_connection(io, service).await;
                });
            }
        });
        crate::nodes::wait_tcp(addr).await;
        FakePeerServer { addr, handle }
    }

    /// Base URL, e.g. `http://127.0.0.1:port`.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

impl Drop for FakePeerServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}
