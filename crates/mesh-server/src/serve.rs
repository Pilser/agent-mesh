//! Bind + accept loop for the two listeners (local, peer) and the public
//! `Server` type. The peer listener only exists when `ServerConfig.secret` is
//! `Some` (C-1); the peer router is never mounted on the local listener.

use std::convert::Infallible;
use std::sync::Arc;

use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::Request;
use hyper_util::rt::TokioIo;

use crate::respond::HttpResponse;
use crate::routes::{route_local, route_peer};
use crate::state::{AppState, ServerConfig};

/// The mesh HTTP server. Compose the pieces, then `run`.
pub struct Server {
    state: Arc<AppState>,
}

/// Typed errors surfaced from `Server::run`.
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("bind failed: {0}")]
    Bind(#[from] std::io::Error),
}

impl Server {
    /// Build a server from the store, the syncer, the delivery client, and
    /// the configuration.
    pub fn new(
        store: mesh_store::MeshStore,
        syncer: Arc<mesh_sync::Syncer>,
        client: mesh_opencode::DeliveryClient,
        cfg: ServerConfig,
    ) -> Self {
        let (tx, _rx) = tokio::sync::broadcast::channel(256);
        let state = Arc::new(AppState {
            store,
            syncer,
            client,
            cfg: cfg.clone(),
            wake: Arc::new(crate::wake::WakeManager::new(cfg)),
            broadcast: tx,
            started_at: std::time::Instant::now(),
        });
        Self { state }
    }

    /// Start the delivery worker, bind both listeners (peer only if a secret
    /// is configured), and run the local accept loop until it fails or the
    /// task is cancelled.
    pub async fn run(self) -> Result<(), ServerError> {
        let state = self.state.clone();

        // Delivery worker.
        tokio::spawn(crate::delivery::run(state.clone()));

        // Peer listener — only when a secret is set (C-1).
        if let Some(addr) = state.cfg.peer_bind {
            let peer = tokio::net::TcpListener::bind(addr).await?;
            tracing::info!(bind = %addr, "peer API listening");
            tokio::spawn(accept_loop(peer, state.clone(), true));
        }

        let local = tokio::net::TcpListener::bind(state.cfg.local_bind).await?;
        tracing::info!(bind = %state.cfg.local_bind, "local API listening");
        accept_loop(local, state, false).await;
        Ok(())
    }
}

async fn accept_loop(
    listener: tokio::net::TcpListener,
    state: Arc<AppState>,
    is_peer: bool,
) {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                tracing::warn!(err=%e, "accept error");
                continue;
            }
        };
        let io = TokioIo::new(stream);
        let st = state.clone();
        tokio::spawn(async move {
            let service = service_fn(move |req: Request<Incoming>| {
                let st = st.clone();
                async move {
                    let resp: HttpResponse = if is_peer {
                        route_peer(&st, req).await
                    } else {
                        route_local(&st, req).await
                    };
                    Ok::<_, Infallible>(resp)
                }
            });
            if let Err(err) = http1::Builder::new().serve_connection(io, service).await {
                tracing::debug!(err = %err, ?peer, "connection closed");
            }
        });
    }
}
