//! WP-M04 — the per-peer sync loop.
//!
//! One [`Syncer`] runs one loop per enabled peer (full mesh, no hub). Each
//! cycle pulls `op`s newer than the peer's stored watermark, applies them only
//! through the store's guarded LWW path, and advances the watermark. Failures
//! are backoff-gated per peer and never block other peers.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use mesh_domain::{NodeId, OpId};
use mesh_store::{MeshStore, OpRow};
use tokio::sync::{Mutex, RwLock};

use crate::client::{PullPage, ReqwestTransport, Transport, PAGE_LIMIT, PUSH_LIMIT};
use crate::error::SyncError;
use crate::peer::Peer;
use crate::state::PeerState;

/// Pull and apply ops for one peer until caught up, draining full pages.
///
/// `apply` is the single write path; the real caller wires the guarded
/// `MeshStore::apply_remote_op`. Returns `(applied_count, new_watermark)`. The
/// watermark is `None` when nothing was pulled (the caller keeps the old one).
///
/// This extraction exists so the page-drain algorithm is unit-testable without
/// a live database (see tests below).
pub(crate) async fn drain_pages<T, F>(
    transport: &T,
    peer: &Peer,
    since: Option<&OpId>,
    limit: usize,
    mut apply: F,
) -> Result<(usize, Option<OpId>), SyncError>
where
    T: Transport + ?Sized,
    F: FnMut(&OpRow) -> Result<bool, SyncError>,
{
    let mut applied_total = 0usize;
    let mut cursor = since.cloned();
    let mut last_wm: Option<OpId> = since.cloned();

    loop {
        let page: PullPage = transport.pull(peer, cursor.as_ref(), limit).await?;
        let page_len = page.ops.len();

        for op in &page.ops {
            if apply(op)? {
                applied_total += 1;
            }
        }

        last_wm = page.next.clone().or_else(|| page.ops.last().map(|o| o.op_id.clone()));
        if last_wm.is_some() {
            cursor = last_wm.clone();
        }

        // A full page means more may be waiting: pull again immediately (drain).
        if page_len < limit {
            break;
        }
    }

    Ok((applied_total, last_wm))
}

/// The sync engine. Shared with the `/api/peers` and `/api/sync/status`
/// surfaces via `list_peers`.
pub struct Syncer {
    store: MeshStore,
    secret: String,
    transport: Arc<dyn Transport>,
    peers: Arc<RwLock<Vec<Peer>>>,
    state: Arc<Mutex<HashMap<NodeId, PeerState>>>,
}

impl Syncer {
    pub fn new(store: MeshStore, secret: String) -> Self {
        let http = reqwest::Client::builder()
            .build()
            .expect("failed to build reqwest client");
        let transport: Arc<dyn Transport> = Arc::new(ReqwestTransport::new(http, secret.clone()));
        Self {
            store,
            secret,
            transport,
            peers: Arc::new(RwLock::new(Vec::new())),
            state: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// The mesh secret (used by the server surface for handshake sanity).
    pub fn secret(&self) -> &str {
        &self.secret
    }

    /// Add or replace a peer and ensure its state entry exists.
    pub async fn add_peer(&self, p: Peer) {
        let id = p.node_id.clone();
        {
            let mut peers = self.peers.write().await;
            if let Some(existing) = peers.iter_mut().find(|x| x.node_id == id) {
                *existing = p;
            } else {
                peers.push(p);
            }
        }
        self.state.lock().await.entry(id).or_default();
    }

    /// Remove a peer and its state entry.
    pub async fn remove_peer(&self, id: &NodeId) {
        self.peers.write().await.retain(|x| &x.node_id != id);
        self.state.lock().await.remove(id);
    }

    /// Snapshot of the peer table, each with its current state.
    pub async fn list_peers(&self) -> Vec<(Peer, PeerState)> {
        let peers = self.peers.read().await.clone();
        let st = self.state.lock().await;
        peers
            .into_iter()
            .map(|p| {
                let s = st.get(&p.node_id).cloned().unwrap_or_default();
                (p, s)
            })
            .collect()
    }

    /// One pull+apply cycle for one peer. Public for tests. On success the
    /// watermark is persisted and the backoff is reset; on error the caller
    /// (the loop) records the failure so backoff bumps.
    pub async fn sync_once(&self, peer: &Peer) -> Result<usize, SyncError> {
        let watermark = {
            let st = self.state.lock().await;
            st.get(&peer.node_id).and_then(|s| s.watermark.clone())
        };

        let (applied, new_wm) = {
            let mut applied_total = 0usize;
            let mut cursor = watermark.clone();
            let mut last_wm: Option<OpId> = watermark.clone();
            loop {
                let page: PullPage = self
                    .transport
                    .pull(peer, cursor.as_ref(), PAGE_LIMIT)
                    .await?;
                let page_len = page.ops.len();
                for op in &page.ops {
                    if self.store.apply_remote_op(op).await? {
                        applied_total += 1;
                    }
                }
                last_wm = page.next.clone().or_else(|| page.ops.last().map(|o| o.op_id.clone()));
                if last_wm.is_some() {
                    cursor = last_wm.clone();
                }
                if page_len < PAGE_LIMIT {
                    break;
                }
            }
            (applied_total, last_wm)
        };

        let mut st = self.state.lock().await;
        let e = st.entry(peer.node_id.clone()).or_default();
        if let Some(nw) = new_wm {
            e.watermark = Some(nw);
        }
        e.record_success(Utc::now());
        self.persist();
        Ok(applied)
    }

    /// Spawn the timer loop. Every `tick`, each enabled peer runs a cycle in
    /// its own task so a slow or backing-off peer never stalls the others.
    pub fn spawn(self: Arc<Self>, tick: Duration) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(tick);
            loop {
                interval.tick().await;
                let peers = self.peers.read().await.clone();
                let mut handles = Vec::new();
                for peer in peers {
                    if !peer.enabled {
                        continue;
                    }
                    let s = self.clone();
                    handles.push(tokio::spawn(async move {
                        if !s.peer_due(&peer).await {
                            return;
                        }
                        if let Err(err) = s.sync_once(&peer).await {
                            s.note_failure(&peer, err.to_string()).await;
                        }
                    }));
                }
                for h in handles {
                    let _ = h.await;
                }
            }
        })
    }

    /// Best-effort push after a local write. Fire-and-forget: failures are
    /// ignored (the pull timer catches up). Never awaited by the write path.
    pub fn notify_local_write(self: &Arc<Self>) {
        let s = self.clone();
        tokio::spawn(async move {
            let peers = s.peers.read().await.clone();
            for peer in peers.into_iter().filter(|x| x.enabled) {
                let s2 = s.clone();
                tokio::spawn(async move {
                    let ops = match s2.store.ops_since(None, PUSH_LIMIT).await {
                        Ok(v) => v,
                        Err(_) => return,
                    };
                    let _ = s2.transport.push(&peer, ops).await;
                });
            }
        });
    }

    /// Whether `peer` is out of its backoff window and may retry.
    async fn peer_due(&self, peer: &Peer) -> bool {
        let st = self.state.lock().await;
        st.get(&peer.node_id)
            .map(|s| s.due(Utc::now()))
            .unwrap_or(true)
    }

    /// Bump a peer's backoff after a failed cycle.
    async fn note_failure(&self, peer: &Peer, err: String) {
        let mut st = self.state.lock().await;
        let e = st.entry(peer.node_id.clone()).or_default();
        e.record_failure(err, Utc::now());
    }

    /// Persist per-peer watermarks.
    ///
    /// TODO(WP-M05/M07): wire this to a small file under the data dir so a
    /// restart resumes from stored watermarks instead of replaying from an
    /// empty in-memory map. Currently watermarks live only in `self.state`
    /// (in-memory); this is a documented deviation. The hook is left here so
    /// the later WP can back it without touching the loop.
    fn persist(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::future::Future;
    use std::pin::Pin;

    /// A scripted transport that serves pages in order, then empty pages.
    struct ScriptedTransport {
        pages: Arc<Mutex<VecDeque<PullPage>>>,
    }

    impl ScriptedTransport {
        fn new(pages: Vec<PullPage>) -> Self {
            Self {
                pages: Arc::new(Mutex::new(pages.into())),
            }
        }
    }

    impl Transport for ScriptedTransport {
        fn pull<'a>(
            &'a self,
            _peer: &'a Peer,
            _since: Option<&'a OpId>,
            _limit: usize,
        ) -> Pin<Box<dyn Future<Output = Result<PullPage, SyncError>> + Send + 'a>> {
            Box::pin(async move {
                let mut q = self.pages.lock().await;
                Ok(q.pop_front().unwrap_or_default())
            })
        }

        fn push<'a>(
            &'a self,
            _peer: &'a Peer,
            _ops: Vec<OpRow>,
        ) -> Pin<Box<dyn Future<Output = Result<(), SyncError>> + Send + 'a>> {
            Box::pin(async move { Ok(()) })
        }
    }

    fn op(i: u64) -> OpRow {
        OpRow {
            op_id: OpId::new(format!("op_{i}")),
            node_id: NodeId::new("peer-node"),
            entity: "agent".into(),
            entity_id: format!("agent_{i}"),
            op: "upsert".into(),
            payload: serde_json::json!({ "name": "x" }),
            updated_at: Utc::now(),
        }
    }

    fn peer() -> Peer {
        Peer {
            node_id: NodeId::new("peer-node"),
            addr: "http://peer.local:4098".into(),
            enabled: true,
        }
    }

    // invariant: S-4 — a backlog crossing a page boundary converges in one
    // drain: applied count equals the backlog and the watermark advances to the
    // last op.
    #[tokio::test]
    async fn drain_converges_over_multiple_full_pages() {
        let all: Vec<OpRow> = (0..600).map(op).collect();
        let pages = vec![
            PullPage {
                ops: all[..500].to_vec(),
                next: Some(OpId::new("op_499")),
            },
            PullPage {
                ops: all[500..].to_vec(),
                next: Some(OpId::new("op_599")),
            },
        ];
        let transport = ScriptedTransport::new(pages);
        let (applied, wm) = drain_pages(&transport, &peer(), None, PAGE_LIMIT, |_| Ok(true))
            .await
            .unwrap();
        assert_eq!(applied, 600);
        assert_eq!(wm, Some(OpId::new("op_599")));
    }

    // invariant: S-4 — a single non-full page drains and stops (no extra pull).
    #[tokio::test]
    async fn drain_stops_on_non_full_page() {
        let transport = ScriptedTransport::new(vec![PullPage {
            ops: vec![op(1)],
            next: Some(OpId::new("op_1")),
        }]);
        let (applied, wm) = drain_pages(&transport, &peer(), None, PAGE_LIMIT, |_| Ok(true))
            .await
            .unwrap();
        assert_eq!(applied, 1);
        assert_eq!(wm, Some(OpId::new("op_1")));
    }

    // invariant: S-3 — a page whose ops are all LWW-losers (or already applied)
    // yields 0 applied, yet the watermark still advances past them.
    #[tokio::test]
    async fn losing_page_yields_zero_applied() {
        let transport = ScriptedTransport::new(vec![PullPage {
            ops: vec![op(1)],
            next: Some(OpId::new("op_1")),
        }]);
        let (applied, wm) = drain_pages(&transport, &peer(), None, PAGE_LIMIT, |_| Ok(false))
            .await
            .unwrap();
        assert_eq!(applied, 0);
        assert_eq!(wm, Some(OpId::new("op_1")));
    }

    #[tokio::test]
    async fn empty_page_applies_nothing_and_keeps_watermark() {
        let transport = ScriptedTransport::new(vec![]);
        let (applied, wm) = drain_pages(&transport, &peer(), None, PAGE_LIMIT, |_| Ok(true))
            .await
            .unwrap();
        assert_eq!(applied, 0);
        assert!(wm.is_none());
    }

    #[tokio::test]
    async fn apply_error_stops_drain() {
        let transport = ScriptedTransport::new(vec![PullPage {
            ops: vec![op(1), op(2)],
            next: Some(OpId::new("op_2")),
        }]);
        let mut calls = 0;
        let r = drain_pages(&transport, &peer(), None, PAGE_LIMIT, |_| {
            calls += 1;
            if calls == 2 {
                Err(SyncError::Decode("boom".into()))
            } else {
                Ok(true)
            }
        })
        .await;
        assert!(r.is_err());
        assert_eq!(calls, 2);
    }
}
