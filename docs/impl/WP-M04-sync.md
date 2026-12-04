# WP-M04 — Sync exchange, LWW, backoff

**Wave:** 2 · **Owns:** `crates/mesh-sync/**` · **Depends on:** WP-M01, WP-M02

**Produces:** the peer loop that pulls and pushes ops, applies them through the store's LWW path,
tracks per-peer watermarks, and resumes after any outage

---

## Mission

Convergence. Every node runs one sync loop that, per peer, pulls `ops_since(watermark)`, applies
each through `MeshStore::apply_remote_op`, and records the new watermark; and pushes locally-logged
ops on write. It never invents state; it only moves and applies what the store already models.

Read [`../contracts/sync.md`](../contracts/sync.md) in full — this WP is that contract in code.

## Non-negotiables

1. **Apply only through the store's guarded path.** Sync does not write SQL. It hands `OpRow`s to
   `apply_remote_op`.
2. **Idempotent by `op_id`.** A replayed op changes nothing (`S-2`).
3. **A losing op is never re-logged or re-pushed** (`S-3`).
4. **Watermark is persisted before the next pull** so a crash resumes, never replays from zero.
5. **Full mesh.** The loop runs once per peer; there is no hub and no relay.
6. **Backoff is per peer and jittered**, reset on success, and never blocks another peer.

## Dependencies

`mesh-domain`, `mesh-store`, `reqwest` (rustls, json), `tokio`, `thiserror`, `chrono`, `tracing`.

## ADD

```rust
pub struct Peer { pub node_id: NodeId, pub addr: String, pub enabled: bool }

pub struct PeerState {
    pub watermark: Option<OpId>,
    pub backoff_ms: u64,
    pub last_error: Option<String>,
    pub last_success: Option<DateTime<Utc>>,
}

pub struct Syncer {
    store: MeshStore,
    secret: String,
    http: reqwest::Client,
    peers: Arc<tokio::sync::RwLock<Vec<Peer>>>,   // shared with /api/peers
    state: Arc<tokio::sync::Mutex<HashMap<NodeId, PeerState>>>,
}

impl Syncer {
    pub fn new(store: MeshStore, secret: String) -> Self;
    pub async fn add_peer(&self, p: Peer);
    pub async fn remove_peer(&self, id: &NodeId);

    /// One pull+apply cycle for one peer. Public for tests.
    pub async fn sync_once(&self, peer: &Peer) -> Result<usize, SyncError>;

    /// Spawn the timer loop; returns a shutdown handle.
    pub fn spawn(self: Arc<Self>, tick: Duration) -> tokio::task::JoinHandle<()>;

    /// Best-effort push after a local write. Not awaited by the write path.
    pub fn notify_local_write(self: &Arc<Self>);
}
```

Pull route (shape frozen in sync.md §5):

```rust
// GET {addr}/peer/ops?since={wm}&limit={page}
// header Authorization: Bearer {secret}
// -> { ops: [OpRow], next: Option<OpId> }
```

## The loop, precisely

```
for peer in peers (enabled):
    if state[peer].backoff not elapsed: skip
    page = GET /peer/ops?since=state.watermark&limit=500
    on transport/5xx:
        state.backoff = min(60s, backoff*2) + jitter; continue
    for op in page.ops:
        store.apply_remote_op(op)        // false on dedup or LWW-lost; either is fine
    state.watermark = page.next or last op_id; persist
    if page.full: immediately pull again (drain backlog)
    state.backoff = 0
```

`notify_local_write` triggers a `POST /peer/ops` to every peer with the newest ops; failures are
ignored (the pull timer will catch up). This is what makes sends feel instant on a healthy mesh
without making the send path depend on the network.

## DO NOT

- Do not apply an op outside the store.
- Do not push delivery intents — they are local only.
- Do not block `notify_local_write` on network; it is fire-and-forget.
- Do not let one slow peer stall the loop for others; the loop is concurrent per peer.
- Do not trust a peer's clock; LWW uses `updated_at` + `node_id`, not arrival time.

## Tests

1. `// invariant: S-2` feed the same page twice → second `sync_once` applies 0 net changes and the
   table is byte-identical.
2. `// invariant: S-3` feed a page whose channel op is older → channel unchanged, no new op.
3. `// invariant: S-4` a fake peer serves a backlog after a simulated 10-minute gap → one drain
   converges; assert table equality.
4. `// invariant: S-5` a tombstone past TTL is not GC'd while a known peer's watermark is behind
   it.
5. Backoff: a failing peer doubles its delay with jitter and resets to 0 after one success.
6. Two independent `Syncer`s over one fake transport converge to identical tables (S-1, with M08
   extending it end-to-end).

## Acceptance

- [ ] the loop applies only via the store
- [ ] watermark persisted per peer, survives restart
- [ ] a page that is `full` triggers an immediate next pull
- [ ] no unbounded memory: pages are streamed/applied, not accumulated

## Handoff note

_Appended by the implementing agent; the plan above is not rewritten._
