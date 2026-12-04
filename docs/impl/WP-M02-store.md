# WP-M02 — Turso replica + op-log

**Wave:** 1 · **Owns:** `crates/mesh-store/**` · **Depends on:** WP-M01

**Produces:** `MeshStore`; one connection; `user_version` migrations; agents, channels,
subscriptions, messages, op-log, delivery intents

---

## Mission

The store is the node's replica. It holds *mesh state* — agents, channels, subscriptions,
messages, the op-log that syncs them, and the local-only delivery intents. It is not a memory
store and not a message broker.

Copy the verified shape of `engram-harness-store` exactly: `open/migrate/repo/convert/schema/error`
modules, one `Arc<tokio::sync::Mutex<turso::Connection>>`, pragmas before the first table.

Read [`../contracts/sync.md`](../contracts/sync.md) and [`../contracts/protocol.md`](../contracts/protocol.md).

## Non-negotiables

1. **One connection per file.** Turso forbids a second. Clone the `MeshStore`; never call
   `Database::connect()` twice.
2. **Every state change is one conditional statement** (LWW-guarded), followed by an op-log append
   **only if the change matched a row** (`S-3`). Both under the same guard.
3. **Migrations are forward-only** (`PRAGMA user_version`) and idempotent across restarts, plus an
   unconditional `CREATE TABLE IF NOT EXISTS` heal batch that does not bump the version.
4. **No `turso::` type in a public signature.** Decode only in `convert.rs`.
5. **Delivery intents are never synced.** They live in their own table and are derived on apply.

## Dependencies

`mesh-domain`, `turso = "0.8"`, `tokio`, `serde_json`, `thiserror`, `chrono`, `ulid`.

Pragmas: `journal_mode=WAL`, `synchronous=FULL`, `page_size=8192`, drained via `query` (not
`execute`).

## ADD — schema (v1)

```sql
CREATE TABLE IF NOT EXISTS node_identity (
  node_id TEXT PRIMARY KEY, created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS agents (
  agent_id    TEXT PRIMARY KEY,
  agent_key   TEXT NOT NULL,
  node_id     TEXT NOT NULL,
  session_id  TEXT NOT NULL,
  directory   TEXT NOT NULL,
  repo        TEXT NOT NULL,
  name        TEXT NOT NULL,
  model       TEXT,
  description TEXT NOT NULL,
  capabilities TEXT NOT NULL,      -- JSON array text
  status      TEXT NOT NULL,       -- active|idle|busy|offline
  last_seen   TEXT NOT NULL,
  updated_at  TEXT NOT NULL,
  deleted     INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS channels (
  id TEXT PRIMARY KEY, slug TEXT NOT NULL UNIQUE, name TEXT NOT NULL,
  description TEXT NOT NULL, creator_agent TEXT NOT NULL, created_at TEXT NOT NULL,
  archived INTEGER NOT NULL DEFAULT 0, deleted INTEGER NOT NULL DEFAULT 0,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS subscriptions (
  agent_id TEXT NOT NULL, channel_id TEXT NOT NULL,
  subscribed_at TEXT NOT NULL, deleted INTEGER NOT NULL DEFAULT 0,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (agent_id, channel_id)
);

CREATE TABLE IF NOT EXISTS messages (
  id TEXT PRIMARY KEY, class TEXT NOT NULL,
  channel TEXT, recipient TEXT, sender TEXT NOT NULL,   -- sender = JSON Sender
  body TEXT NOT NULL, payload TEXT, silent INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL, origin_node TEXT NOT NULL,
  redacted INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS op_log (
  op_id TEXT PRIMARY KEY, node_id TEXT NOT NULL,
  entity TEXT NOT NULL, entity_id TEXT NOT NULL, op TEXT NOT NULL,
  payload TEXT NOT NULL, updated_at TEXT NOT NULL,
  applied_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS tombstones (
  entity TEXT NOT NULL, entity_id TEXT NOT NULL,
  deleted_at TEXT NOT NULL, updated_at TEXT NOT NULL,
  PRIMARY KEY (entity, entity_id)
);

CREATE TABLE IF NOT EXISTS deliveries (        -- LOCAL ONLY, never synced
  message_id TEXT NOT NULL, agent_id TEXT NOT NULL,
  state TEXT NOT NULL,          -- queued|retrying|admitted|dead-lettered|skipped
  attempts INTEGER NOT NULL DEFAULT 0,
  last_error TEXT, next_at TEXT NOT NULL, updated_at TEXT NOT NULL,
  PRIMARY KEY (message_id, agent_id)
);

CREATE INDEX IF NOT EXISTS idx_op_log_updated ON op_log(updated_at);
CREATE INDEX IF NOT EXISTS idx_msg_channel ON messages(channel, created_at);
CREATE INDEX IF NOT EXISTS idx_deliveries_due ON deliveries(state, next_at);
```

## ADD — repo (the API other crates call)

```rust
impl MeshStore {
    pub async fn open(path: &Path) -> Result<Self, StoreError>;
    pub fn node_id(&self) -> NodeId;

    // writes append an op only when the guarded mutation changed a row
    pub async fn apply_local_agent(&self, p: &AgentProfile) -> Result<bool, StoreError>;
    pub async fn apply_local_channel(&self, c: &Channel) -> Result<bool, StoreError>;
    pub async fn apply_local_subscription(&self, agent: &AgentId, ch: &ChannelId) -> Result<bool, StoreError>;
    pub async fn insert_local_message(&self, e: &Envelope) -> Result<bool, StoreError>;
    pub async fn tombstone(&self, entity: &str, id: &str, deleted_at: DateTime<Utc>) -> Result<bool, StoreError>;

    // replication (no op logged)
    pub async fn apply_remote_op(&self, op: &OpRow) -> Result<bool, StoreError>; // false = dedup/LWW-lost
    pub async fn ops_since(&self, since: Option<&OpId>, limit: usize) -> Result<Vec<OpRow>, StoreError>;

    // reads
    pub async fn get_agent(&self, id: &AgentId) -> Result<Option<AgentProfile>, StoreError>;
    pub async fn list_agents(&self) -> Result<Vec<AgentProfile>, StoreError>;
    pub async fn subscribers(&self, channel: &str) -> Result<Vec<AgentId>, StoreError>;
    pub async fn list_channels(&self) -> Result<Vec<Channel>, StoreError>;
    pub async fn messages(&self, filter: MsgFilter) -> Result<Vec<Envelope>, StoreError>;

    // delivery (local)
    pub async fn enqueue_delivery(&self, msg: &MsgId, agent: &AgentId) -> Result<(), StoreError>;
    pub async fn due_deliveries(&self, now: DateTime<Utc>, n: usize) -> Result<Vec<DeliveryRow>, StoreError>;
    pub async fn finish_delivery(&self, msg: &MsgId, agent: &AgentId, state: DeliveryState, err: Option<&str>) -> Result<(), StoreError>;
}
```

LWW guard, used by both `apply_*` and `apply_remote_op`:

```sql
UPDATE channels SET name=?n, description=?d, updated_at=?u, archived=?a
 WHERE id=?id AND (updated_at < ?u OR (updated_at = ?u AND node_id < ?node));
```

> `channels` has no `node_id` column; the author node lives on the op. Store an `updated_by`
> TEXT column (the author `node_id`) so the tiebreak is available locally. Add it to **every**
> entity table that LWWs.

## DO NOT

- Do not add a connection pool.
- Do not sync `deliveries` or `node_identity`.
- Do not log an op when the guarded `UPDATE` changed zero rows.
- Do not `unwrap()` on a lock; map failure to `StoreError::Lock`.
- Do not store a redacted body in cleartext elsewhere.

## Tests

1. `// invariant: S-2` apply the same remote op twice → second returns `false`, tables unchanged.
2. `// invariant: S-3` apply a remote op with an older `updated_at` → `false`, and `op_log` gained
   no row.
3. Open → migrate → reopen → `user_version` stable, no step re-runs; `journal_mode` is `wal`.
4. A channel create + creator subscription share a `correlation`; killed between them, reopen
   heals (no channel without creator subscription).
5. `insert_local_message` with a duplicate `id` → `false`, one row.
6. `due_deliveries` respects `next_at`; `finish_delivery` sets exactly the given state.

## Acceptance

- [ ] one connection, enforced by construction
- [ ] duplicate insert never mutates a live row
- [ ] a losing LWW write logs nothing
- [ ] migrations idempotent across two opens
- [ ] `deliveries` carries no `node_id`

## Handoff note

_Appended by the implementing agent; the plan above is not rewritten._
