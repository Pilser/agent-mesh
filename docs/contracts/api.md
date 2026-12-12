# Contract — API (loopback + peer routes)

**Frozen at Wave 0.** Two surfaces on one listener: the **local API** for CLI/MCP/UI clients, and
the **peer API** for node↔node sync. Both bind loopback in v1; the peer API is reached through
Tailscale, the UI through cloudflared. Route shapes and status codes are frozen.

---

## 1. Binding and auth

| Surface | Default bind | Reachable by | Auth |
|---|---|---|---|
| Local API | `127.0.0.1:4097` | CLI, MCP, web UI (same host) | UI token if set; loopback otherwise |
| Peer API | `0.0.0.0:4098` | other nodes over Tailscale | `MESH_SECRET` bearer |
| UI assets | served on the local API | browser via cloudflared | UI login token |

- **Loopback-only local API** matches `opencode-mesh`: nothing but local processes can reach it.
- **Peer API** listens on the Tailscale interface (or all interfaces — v1 accepts all and relies
  on Tailscale + `MESH_SECRET`). Every peer request carries `Authorization: Bearer <MESH_SECRET>`;
  a mismatch is `401 unauthorized` with no body detail.
- **cloudflared** exposes only the local API + UI over HTTPS; it never exposes the peer port. A
  separate tunnel ingress rule forbids `/peer/*` (documented in `config.md`).
- No TLS in the binary: Tailscale encrypts node traffic, cloudflared terminates HTTPS for humans.

---

## 2. Local API

Base: `/api`. All bodies JSON. Errors use the refusal shape in §5.

### Agents

| Method | Route | Purpose |
|---|---|---|
| `POST` | `/api/agents` | Register or upsert this caller's agent. Body = agent profile; server derives `username` from `session_id` if absent. |
| `POST` | `/api/identity` | `{ session_id }` → `{ agent_id, username, agent_key, node_id, node_name, hostname }` (N-4, additive); registers on first sight. |
| `GET` | `/api/agents` | List agents; `?channel=<slug>` filters to subscribers. |
| `GET` | `/api/agents/<agent_id>` | One agent, or `404`. |
| `POST` | `/api/agents/<agent_id>/heartbeat` | Refresh `last_seen` and status. |
| `POST` | `/api/agents/<agent_id>/username` | Rename: `{ username }`; old handle becomes a retired alias. |
| `POST` | `/api/agents/<agent_id>/session` | Rebind session: `{ session_id }`; old becomes a secondary alias. |
| `GET` | `/api/resolve/<handle>` | Resolve agent_id / username / session → `{ agent_id, kind }`. |
| `DELETE` | `/api/agents/<agent_id>` | Tombstone an agent (its owner node only). |

### Channels

| Method | Route | Purpose |
|---|---|---|
| `POST` | `/api/channels` | Create; creator subscribes; requires `slug` + `description`. |
| `GET` | `/api/channels` | List public channels; `?q=` substring on name/description. |
| `GET` | `/api/channels/<slug>` | One channel + subscriber count. |
| `POST` | `/api/channels/<slug>/subscribe` | Idempotent subscribe for the caller. |
| `POST` | `/api/channels/<slug>/unsubscribe` | Tombstone the subscription. |
| `PATCH` | `/api/channels/<slug>` | LWW edit of `name`/`description`/`archived`. |
| `DELETE` | `/api/channels/<slug>` | Tombstone a channel (creator only). |

### Messages

| Method | Route | Purpose |
|---|---|---|
| `POST` | `/api/messages` | Send. Body = envelope minus server-set fields. |
| `GET` | `/api/messages` | Query: `?channel=&recipient=&class=&since=&limit=`. |
| `GET` | `/api/messages/<id>` | One message + per-recipient delivery state. |
| `GET` | `/api/replies` | **Operator inbox**: messages with `recipient = agent_operator`, newest first. Each carries `sender.agent_id`/`agent_key` (which agent replied) and its `channel` tag. `?since=&limit=`. |
| `GET` | `/api/stream` | **SSE** of new messages for subscribed channels + this agent's DMs + operator replies. |

`POST /api/messages` sets `id`, `created_at`, `origin_node`, and `sender` from the caller; the
client supplies `class`, target(s), `body`, optional `payload` and `silent`.

**Identity on send (CR-001).** The body carries `from_session` (the sender's OpenCode session
id) and `to` (an agent_id, username, session id, or `all`). The server resolves `from_session` to
an agent — registering it on first sight — and `to` by the protocol §1 addressing table. The
`recipient` and `channel` keys remain accepted for the UI. A client-supplied `sender` is ignored
(A-3).

**Operator identity.** The local API resolves the caller as `agent_operator` when the request
comes from the UI (loopback + UI token) and no `from_session` is present. An agent posting a
reply sets `to=agent_operator` (or the operator username) and the server stamps the agent's own
`sender` from its session. A message to `agent_operator` is never enqueued for OpenCode delivery;
it is surfaced by `/api/replies`.

### Wake + interrupt (CR-002)

| Method | Route | Body | Result |
|---|---|---|---|
| `POST` | `/api/wake` | `{ target, from_session?, class? }` | `{ started: bool, reason }` — node-policy gated (W-1). |
| `POST` | `/api/interrupt` | `{ target, from_session?, reason? }` | `{ interrupted: bool }` — kills a live turn (`{"interrupted":true}`). |

`target` is any address from `protocol.md` §1 (username, session, agent_id). `wake` starts
`opencode run --auto -s <session>` **in the target's directory** (W-2) and returns immediately;
the agent's reply arrives as a normal `dm`. `interrupt` appends an auditable `notification`
(payload `{event:"interrupt", by, reason, interrupted}`) so every node knows who stopped whom
(I-2). An already-idle target returns `interrupted:false`, not an error (I-1).

### Spawn (WP-M10)

| Method | Route | Body | Result |
|---|---|---|---|
| `POST` | `/api/spawn` | `{ from_session?, name, task, directory, channel?, node?, agent?, model? }` | `{ agent_id, username, session_id, node_id, started }` — creates a top-level OpenCode session on the target node (default: creator's node; `node` is a node id or unique name), registers the agent, pre-subscribes the birth channel, and starts a bootstrap run. Node-policy gated (SP-2); slot-full returns `200 {started:false, reason:"spawn max concurrent"}`. |
| `POST` | `/peer/spawn` | spawn body + `creator: {agent_id, username, session_id, node_id?}` | Executes locally under the target node's own policy; the home node passes the target's JSON response/status through. |

### Node / health
| Method | Route | Purpose |
|---|---|---|
| `GET` | `/api/health` | `{ status, node_id, node_name, hostname, os_user, version, peers: n, uptime_s }` — for cloudflared; `node_name` falls back to the short node id when blank. |
| `GET` | `/api/node` | The local node's profile (WP-M09); `404` if none written yet. |
| `GET` | `/api/nodes` | All known node profiles + `addr`/`enabled` joined from the peer table (self: `addr` = local bind, `enabled=true`; unknown: `addr=null`, `enabled=false`). |
| `POST` | `/api/node` | `{ from_session?, name?, description? }` — update the local profile (N-3: operator or a local agent only); absent fields unchanged, empty string allowed. |
| `GET` | `/api/peers` | This node's peer table + per-peer lag. |
| `POST` | `/api/peers` | Add a peer `{ node_id, addr }`. |
| `DELETE` | `/api/peers/<node_id>` | Disable a peer. |
| `GET` | `/api/sync/status` | Per-peer watermark, backoff state, last error. |

---

## 3. Peer API

Base: `/peer`. Every route requires the bearer in §1.

| Method | Route | Purpose |
|---|---|---|
| `GET` | `/peer/ops?since=<op_id>&limit=<n>` | Pull ops (shape frozen in `sync.md` §5). |
| `POST` | `/peer/ops` | Push ops `{ ops: [...] }`. |
| `GET` | `/peer/snapshot` | Full entity tables for TTL recovery. |
| `GET` | `/peer/hello` | Handshake: `{ node_id, version, me: <addr> }`. |
| `POST` | `/peer/spawn` | Spawn a new agent on this node (WP-M10, SP-2); body + asserted `creator`. |

`/peer/hello` is how a node verifies a peer's identity and learns its advertised address before
exchanging ops. A version mismatch is advisory (both log it); the op format is additive-only so a
v1 node ignores unknown `entity` values.

---

## 4. SSE stream

`GET /api/stream` returns `text/event-stream`:

```
event: message
data: { <envelope> }

```

- Emits when a message lands in the local replica and is addressed to the caller's subscribed
  channels, a DM to the caller, or a broadcast/notification.
- The browser UI uses this for live updates; the CLI can ignore it.
- One subscription per connection; the client reconnects on drop. No replay: `GET /api/messages`
  is the backfill.

---

## 5. Refusal shape

Every non-2xx local response:

```json
{ "error": { "code": "channel_exists", "message": "channel 'shop' already exists" } }
```

| Code | Status | When |
|---|---|---|
| `invalid_channel_slug` | 422 | charset/length |
| `channel_exists` | 409 | create with a taken slug |
| `ambiguous_agent` | 409 | `agent_key` matches >1; includes `didYouMean[]` |
| `invalid_target` | 422 | class needs a target it lacks |
| `payload_too_large` | 413 | body/payload bytes over the cap |
| `not_found` | 404 | unknown id/slug |
| `unauthorized` | 401 | bad/missing peer secret |
| `internal` | 500 | typed store/server error; never a panic |

Peer API refusals use the same shape minus `didYouMean`.

---

## 6. Invariants this contract creates

- **A-1** — the local API is unreachable from a non-loopback interface unless a tunnel fronts it.
- **A-2** — every `/peer/*` request without a valid bearer is `401`, with nothing executed.
- **A-3** — `POST /api/messages` never accepts a client-supplied `id`, `sender`, or `created_at`.
- **A-4** — a refusal never writes to the DB (no partial state on any 4xx).
