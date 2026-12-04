//! WP-M04 — the peer wire transport.
//!
//! The transport is abstracted behind [`Transport`] so the drain logic can be
//! unit-tested against a fake handler; [`ReqwestTransport`] is the real
//! reqwest-backed implementation used in production.

use std::future::Future;
use std::pin::Pin;

use mesh_domain::OpId;
use mesh_store::OpRow;
use serde::Deserialize;

use crate::error::SyncError;
use crate::peer::Peer;

/// Max ops per pull page (contract sync.md §5: default 500, max 2000).
pub const PAGE_LIMIT: usize = 500;
/// Cap for the best-effort push batch.
pub const PUSH_LIMIT: usize = 500;

/// One page pulled from a peer. `next` is the last `op_id` in the page; `None`
/// when the page is empty (the peer is caught up).
#[derive(Debug, Clone, Default)]
pub struct PullPage {
    pub ops: Vec<OpRow>,
    pub next: Option<OpId>,
}

/// The frozen wire shape of the pull response (sync.md §5).
#[derive(Debug, Deserialize)]
struct WirePage {
    ops: Vec<OpRow>,
    #[serde(default)]
    next: Option<OpId>,
}

/// The real HTTP transport. `Authorization: Bearer <MESH_SECRET>` is attached
/// to every peer request.
pub struct ReqwestTransport {
    http: reqwest::Client,
    secret: String,
}

impl ReqwestTransport {
    pub fn new(http: reqwest::Client, secret: String) -> Self {
        Self { http, secret }
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.secret)
    }
}

/// Abstraction over the peer `/peer/ops` surface. Implemented by
/// [`ReqwestTransport`] in production and by a scripted fake in tests.
pub trait Transport: Send + Sync {
    fn pull<'a>(
        &'a self,
        peer: &'a Peer,
        since: Option<&'a OpId>,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = Result<PullPage, SyncError>> + Send + 'a>>;

    fn push<'a>(
        &'a self,
        peer: &'a Peer,
        ops: Vec<OpRow>,
    ) -> Pin<Box<dyn Future<Output = Result<(), SyncError>> + Send + 'a>>;
}

impl Transport for ReqwestTransport {
    fn pull<'a>(
        &'a self,
        peer: &'a Peer,
        since: Option<&'a OpId>,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = Result<PullPage, SyncError>> + Send + 'a>> {
        Box::pin(async move {
            let mut url = format!("{}/peer/ops?limit={}", peer.base_url(), limit);
            if let Some(wm) = since {
                url.push_str(&format!("&since={}", wm.as_str()));
            }
            let resp = self
                .http
                .get(&url)
                .header("Authorization", self.bearer())
                .send()
                .await
                .map_err(|e| SyncError::Http(e.to_string()))?;
            if !resp.status().is_success() {
                return Err(SyncError::Http(format!("status {}", resp.status())));
            }
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| SyncError::Http(e.to_string()))?;
            let page: WirePage =
                serde_json::from_slice(&bytes).map_err(|e| SyncError::Decode(e.to_string()))?;
            Ok(PullPage {
                ops: page.ops,
                next: page.next,
            })
        })
    }

    fn push<'a>(
        &'a self,
        peer: &'a Peer,
        ops: Vec<OpRow>,
    ) -> Pin<Box<dyn Future<Output = Result<(), SyncError>> + Send + 'a>> {
        Box::pin(async move {
            let url = format!("{}/peer/ops", peer.base_url());
            let body = serde_json::json!({ "ops": ops });
            let resp = self
                .http
                .post(&url)
                .header("Authorization", self.bearer())
                .json(&body)
                .send()
                .await
                .map_err(|e| SyncError::Http(e.to_string()))?;
            if !resp.status().is_success() {
                return Err(SyncError::Http(format!("status {}", resp.status())));
            }
            Ok(())
        })
    }
}
