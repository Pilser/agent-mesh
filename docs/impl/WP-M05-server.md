# WP-M05 — Local + peer HTTP API, SSE

**Wave:** 3 · **Owns:** `crates/mesh-server/**` (except `ui/`) · **Depends on:** WP-M02, WP-M03, WP-M04

**Produces:** the hyper server exposing the local API and the peer API; the delivery worker; SSE;
static serving of WP-M06's assets; auth on both surfaces

---

## Mission

Composition and I/O. This crate wires the store, the OpenCode client, and the syncer behind the
routes frozen in [`../contracts/api.md`](../contracts/api.md). It owns the delivery worker loop and
the SSE fan-out. It contains no SQL and no OpenCode wire code — it calls M02 and M03.

## Non-negotiables

1. **Two surfaces, two bind addresses.** Local on `MESH_LOCAL_BIND`, peer on `MESH_PEER_BIND`. The
   peer router is never mounted on the local listener.
2. **`/peer/*` requires the bearer, checked first**; a bad secret is `401` and nothing runs
   (`A-2`).
3. **Server mints `id`/`sender`/`created_at`** on send; a client value is ignored (`A-3`).
4. **A 4xx writes nothing** (`A-4`): validate fully before the first store call.
5. **Delivery intents derived on apply, one per `(msg,agent)`** (`D-2`), never synced.
6. **Delivery worker only delivers to local agents** (`D-1`).

## Dependencies

`mesh-domain`, `mesh-store`, `mesh-opencode`, `mesh-sync`, `hyper`, `hyper-util`,
`http-body-util`, `bytes`, `tokio`, `serde_json`, `tower` (optional, only if it earns its keep),
`thiserror`, `chrono`, `tracing`.

## ADD — server

```rust
pub struct ServerConfig {
    pub local_bind: SocketAddr,
    pub peer_bind: Option<SocketAddr>, // None when MESH_SECRET unset
    pub secret: Option<String>,
    pub ui_dir: PathBuf,
}

pub struct Server { /* store, syncer, client, config */ }

impl Server {
    pub fn new(store: MeshStore, syncer: Arc<Syncer>, client: DeliveryClient, cfg: ServerConfig) -> Self;
    /// Binds both listeners and runs until shutdown. Returns on signal.
    pub async fn run(self) -> Result<(), ServerError>;
}
```

Route modules mirror `api.md`: `agents.rs`, `channels.rs`, `messages.rs`, `peers.rs`, `stream.rs`,
`auth.rs`, `respond.rs`, `static_files.rs` — one concern per file, each well under 500 lines.

## ADD — send path (the important one)

```
POST /api/messages  (local, authenticated)
 1. decode + validate (class↔target, sizes)        -> 4xx before any write (A-4)
 2. sender = caller's agent; id, created_at, origin_node = server   (A-3)
 3. store.insert_local_message(env)                -> bool
 4. resolve recipients by class:
      dm          -> [recipient]
      channel     -> store.subscribers(slug)
      broadcast   -> all agents
      notification-> per its target(s) or all
 5. for each recipient with node_id == self: store.enqueue_delivery
    skip agent_operator entirely — it has no session and is read via /api/replies
 6. syncer.notify_local_write()                    // fire-and-forget
 7. 201 + envelope
```

**Operator calls (§6 of `protocol.md`).** A request from the UI resolves `sender = agent_operator`.
`GET /api/replies` returns messages where `recipient = agent_operator`, newest first, each with its
`sender.agent_id`/`agent_key` so the UI shows *which agent replied*. The SSE stream also fans
operator-replies to the UI.

## ADD — delivery worker

```
loop every MESH_DELIVERY_TICK:
  rows = store.due_deliveries(now, n)
  for (msg, agent) in rows where agent.node_id == self.node_id:
      target = from agent row (session_id, port, dir) + env auth
      outcome = client.deliver(&env, &target)
      store.finish_delivery(msg, agent, state, err)   // admitted | retrying/dead-lettered
```

`node_id == self` is re-checked here too, not only at enqueue (`D-1` belt and braces).

## ADD — SSE

`/api/stream`: a `tokio::sync::broadcast` channel fed on every applied message; each connection
filters to the caller's subscribed channels, DMs, broadcasts, and notifications. No replay.

## DO NOT

- Do not mount `/peer/*` on the local listener, ever.
- Do not parse the OpenCode response body (M03 owns that).
- Do not write SQL here.
- Do not enqueue a delivery for a remote agent.
- Do not echo a refusal body different from `api.md` §5.

## Tests

1. `// invariant: A-2` each `/peer/*` route with no/!bad bearer → 401; a spy store records zero
   calls.
2. `// invariant: A-3` POST with client `id`/`sender`/`created_at` → they are ignored; the stored
   row has server values.
3. `// invariant: A-4` a 422 (bad class/target) leaves the DB byte-identical.
4. `// invariant: D-2` apply one channel message twice → exactly one delivery row per local
   subscriber.
5. `// invariant: D-1` a message for a remote agent enqueues nothing locally.
6. `// invariant: D-5` a `dm` to `agent_operator` enqueues no delivery and appears in
   `GET /api/replies` with its `sender.agent_key`.
7. SSE delivers a live message to a subscribed client and not to a non-subscriber.

## Acceptance

- [ ] peer router unreachable from the local bind
- [ ] every 4xx path proven write-free
- [ ] delivery worker re-checks `node_id`
- [ ] SSE filters by subscription, DM, broadcast/notification

## Handoff note

_Appended by the implementing agent; the plan above is not rewritten._
