# Contract — sync (op-log, LWW, tombstones, full mesh)

**Frozen at Wave 0.** Defines how two nodes converge. The envelope in
[`protocol.md`](protocol.md) is the *unit of state*; this contract defines how units move and how
conflicts resolve.

---

## 1. Topology: full mesh

Every node pairs with every other node. No primary, no hierarchy, no relay.

```
   A ◄────► B
   ▲ ╲      ▲
   │  ╲     │
   │   ╲    │
   ▼    ╲   ▼
   C ◄────► D
```

- A node holds a **peer table**: `node_id → { tailscale_addr, last_seen, last_watermark, enabled }`.
- Each node dials each peer on a schedule and on change (push on write, poll on a timer).
- **Any pair of nodes converges directly**; there is no "through the hub" path to reason about.
- Adding a node is one `mesh peer add` on the new node plus the same on each existing node (or a
  discovery helper later). v1 is manual peer entry; no gossip.

**Why full mesh is safe here:** the state is small (agents, channels, messages, op-log rows), the
node count is human-scale (a team, not a fleet), and LWW makes the merge order irrelevant. The
cost of full mesh — N² link count — is irrelevant at this scale.

---

## 2. The op-log

Every state change appends one immutable row. The op-log **is** the sync transport.

| Column | Type | Notes |
|---|---|---|
| `op_id` | `op_<ULID>` | Globally unique; the idempotency key. |
| `node_id` | string | Which node authored the op. |
| `entity` | enum | `agent` · `channel` · `subscription` · `message` · `tombstone`. |
| `entity_id` | string | The entity's id. |
| `op` | enum | `upsert` · `delete` · `redact`. |
| `payload` | JSON | The full entity after the change (for `upsert`), or the tombstone record. |
| `updated_at` | RFC3339 | LWW timestamp, set by the author at write. |
| `applied_at` | RFC3339 | Local apply time; **not synced**, for diagnostics only. |

### Write path (local)

1. Validate against [`protocol.md`](protocol.md).
2. In **one** conditional statement, apply the change to the entity table (LWW-guarded, §3).
3. Append the op-log row — only if step 2 changed a row. If LWW rejected the write (an older
   `updated_at` arrived), **no op is logged**, so stale writes never propagate.

Steps 2 and 3 run under the single connection guard (one `Arc<Mutex<Connection>>`, exactly as
`engram-harness-store` does), so no other task interleaves between them. This is the one place a
two-statement sequence is allowed, because both statements are under the same guard and the second
is skipped when the first changes nothing.

### Replication path (inbound)

1. Receive ops from a peer, ordered by the peer's `op_id` stream.
2. For each op, **skip if `op_id` already exists** (idempotency).
3. Apply with the same LWW guard as a local write.
4. Record the peer's `last_watermark = max(op_id seen)` once the batch applies.
5. Do **not** re-log a replicated op. It is already in the op-log (fetched), so it is not appended
   again — re-logging would double the log on every hop.

> Replicated ops already sit in the `op_log` we received; we store them tagged with their
> `node_id`, not re-minted. The dedup check in step 2 is what makes full-mesh convergence safe
> when the same op arrives from two peers.

---

## 3. Conflict resolution: LWW + tombstones

### Last-write-wins per entity

On any apply (local or replicated):

```sql
UPDATE channel
   SET name = ?new, description = ?new, updated_at = ?new_ts
 WHERE id = ?id
   AND (updated_at < ?new_ts
        OR (updated_at = ?new_ts AND node_id < ?new_node));
```

- **Winner:** larger `updated_at`; tie broken by larger `node_id` (deterministic, no clock trust).
- A write that loses changes zero rows → no op logged, no propagation.
- `updated_at` is stamped by the **author** at write time. Clock skew is absorbed by the
  `node_id` tiebreak; it can reorder concurrent edits between two nodes that are both "now", but
  never causes divergence, which is what matters.

**Per-entity, not per-field.** v1 resolves a whole row at once (a concurrent description edit and
archive on the same channel → one full row wins). Per-field LWW is a later WP if needed.

### Tombstones

- A delete is an `op=delete` with `entity=tombstone`, carrying `{ entity, entity_id, deleted_at }`.
- Deletes win over any `upsert` whose `updated_at` is older than `deleted_at`.
- A resurrect (upsert newer than the tombstone) is allowed and tombstones the tombstone.
- **GC:** tombstones older than `MESH_TOMBSTONE_TTL` (default 30 days) and already seen by every
  *known* peer may be dropped. Dropping one early risks resurrection; the TTL is deliberately
  long. A node that has been offline longer than the TTL must **full-refetch** on reconnect (see
  `sync` route `snapshot`).

### Messages are append-only

- A message has no LWW; its `id` is its identity. Its op payload is the full WP-M12 envelope
  (`protocol.md` §3): required `channel`, `recipients` list, class `dm`/`broadcast`/`notification`.
- Migration v4 wipes legacy messages and delivery intents; no legacy `recipient`/channel-less shape
  is accepted or converted.
- Legacy pre-v4 message ops (old `channel` class/shape) replayed from older peers' retained
  `op_log` are skipped at apply (`Ok(false)`): nothing is inserted or logged, and the op-log rows
  remain on the peers for watermarks/paging, so sync drain continues. Malformed message payloads
  are skipped the same way.
- An inbound message whose `id` already exists is skipped (dedup).
- Redaction/retention is `op=redact`, which nulls `body` under a tombstone-like record; it is
  LWW against a future un-redact, which does not exist — so redaction is terminal.

---

## 4. Watermarks, pull, push

| Concept | Meaning |
|---|---|
| `last_watermark[peer]` | Highest `op_id` this node has applied **from** that peer. |
| `snapshot_from[peer]` | Set when a peer needed a full refetch after a TTL gap. |
| Push | On local write, best-effort `POST /peer/ops` to every enabled peer. Failure is ignored. |
| Pull | Timer (default 15s) `GET /peer/ops?since=<last_watermark>` per peer. |
| Backoff | Per peer, exponential 1s→60s with jitter on connection failure; reset on success. |
| Resume | `since` is persisted; a reconnect resumes from the stored watermark, not from zero. |

**Poor-network behavior** (the user's requirement):

- A write always lands locally first, so nothing is lost when offline.
- Push failures change nothing on the author; the op sits in the local log.
- The pull timer keeps trying with backoff; the moment the link returns, the next pull drains the
  backlog and the peer's writes flow the other way.
- Because every node stores the full log it has seen, a link that was down for hours catches up
  in one drain (bounded by the page size, §5).

---

## 5. Wire: the ops route

Frozen here because two WPs (store, sync) and the peer API all depend on it. Route details live in
[`api.md`](api.md); the **payload shape** lives here.

`GET /peer/ops?since=<op_id>&limit=<n>` →

```json
{
  "ops": [ { "op_id": "op_…", "node_id": "…", "entity": "message",
             "entity_id": "msg_…", "op": "upsert", "payload": {…},
             "updated_at": "2026-12-04T10:00:00Z" } ],
  "next": "op_…"
}
```

- Ordered by `op_id` ascending; `limit` default 500, max 2000.
- `next` is the last `op_id` in the page; `null` when the page is empty (caught up).
- `since` is exclusive. Omitting `since` returns from the start (only used by `snapshot`).

`POST /peer/ops` accepts the same `ops` array; response is `{ "applied": n, "skipped": m }`.

`GET /peer/snapshot` returns the full current entity tables (agents, channels, subscriptions,
messages, tombstones) as JSON, for a node that fell past the tombstone TTL. It is a recovery
path, not the steady state.

---

## 6. Invariants this contract creates

Named so tests can cite them (see `impl/README.md`):

- **S-1** — two nodes that have exchanged all ops hold byte-identical entity tables.
- **S-2** — applying the same op twice changes nothing the second time.
- **S-3** — a write that loses LWW is never logged and never propagated.
- **S-4** — a node disconnected for N minutes converges after one reconnect drain with no data
  loss and no manual step.
- **S-5** — a tombstone older than the TTL is never the *only* reason a live entity is deleted on
  a peer that has never seen the tombstone's author (i.e. no premature GC).
