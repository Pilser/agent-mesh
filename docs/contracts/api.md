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
| `GET` | `/api/agents` | `?channel=<slug>` lists that channel's active members (agent caller must be a member; `403 not_member`). Without it: operator sees all agents; an agent caller sees self + agents sharing ≥1 active channel (V-4). |
| `GET` | `/api/agents/<agent_id>` | One agent, or `404`. An agent caller sees itself or a co-member only; others `404`. |
| `POST` | `/api/agents/<agent_id>/heartbeat` | Refresh `last_seen` and status. |
| `POST` | `/api/agents/<agent_id>/username` | Rename: `{ username }`; old handle becomes a retired alias. |
| `POST` | `/api/agents/<agent_id>/session` | Rebind session: `{ session_id }`; old becomes a secondary alias. |
| `GET` | `/api/resolve/<handle>` | Resolve agent_id / username / session → `{ agent_id, kind }`. |
| `DELETE` | `/api/agents/<agent_id>` | Tombstone an agent (its owner node only). |

### Channels

| Method | Route | Purpose |
|---|---|---|
| `POST` | `/api/channels` | Create; creator (agent caller) is auto-subscribed; requires `slug` + `description`, optional `rules` (default `""`). `201` with the channel (including `rules`). A non-operator creator of a channel with non-empty `rules` receives a rules `dm` (below). |
| `GET` | `/api/channels` | Operator: all channels; `?q=` substring on name/description. Agent caller: only active subscriptions, each card `{slug, name, description}` only (V-1/V-4). |
| `GET` | `/api/channels/<slug>` | Member-only: `{channel, subscriber_count}`; non-member agent `403 not_member` (operator allowed). |
| `POST` | `/api/channels/<slug>/subscribe` | Idempotent subscribe for the caller. Every successful call (incl. already-subscribed no-op and resubscribe after unsubscribe) sends the caller a rules `dm` when the channel's `rules` are non-empty; operator caller skipped. |
| `POST` | `/api/channels/<slug>/unsubscribe` | Tombstone the subscription (history retained; hidden from that agent). |
| `PATCH` | `/api/channels/<slug>` | LWW edit of `name`/`description`/`archived`/`rules`. Changing `rules` (incl. `""` to clear) requires operator or active membership (`403 not_member` before any write otherwise; a patch touching `rules` is refused whole). Other fields are unchanged regardless of membership. On an actual rules change, members except the editor receive a `notification` (below). |
| `DELETE` | `/api/channels/<slug>` | Tombstone a channel (creator only). |

### Messages

| Method | Route | Purpose |
|---|---|---|
| `POST` | `/api/messages` | Send. Body `{class, channel, recipients?, body, payload?, silent?, from_session?}` (V-3). |
| `GET` | `/api/messages` | History for the caller: `?channel=&class=&since=&before=&limit=`. Response `{messages, next}` newest-first; default `limit=5`, max 100, cursor `before` + opaque `next` RFC3339 timestamp (V-5). |
| `GET` | `/api/messages/<id>` | One message + per-recipient delivery state; agent caller must be able to see it (else `404`). |
| `GET` | `/api/replies` | **Operator inbox**: DMs whose `recipients` include `agent_operator`, newest first. Each carries sender identity (`agent_id`, `agent_key`, plus enriched `username`/`name`/`repo`/`node_name`) and its `channel`. `?since=&limit=`. |
| `GET` | `/api/stream` | **SSE** of new messages visible to the caller: operator sees all; agent sees channel-scoped messages it is a member for (DM only as sender/recipient). |

`POST /api/messages` sets `id`, `created_at`, `origin_node`, and `sender` from the caller; the
client supplies `class`, required `channel` slug, optional `recipients: [agent_id...]` (dm only),
`body`, optional `payload` and `silent`. Legacy `recipient`/`to` keys are not part of the wire
shape.

**Identity on send.** The body may carry `from_session` (the sender's OpenCode session id),
which resolves to an agent — registering it on first sight. Otherwise the local caller from
`X-Agent-Id` (or the operator when absent) is the sender. A client-supplied `sender`, `id`, or
`created_at` is ignored (A-3). The resolved `sender` is enriched with `username`, `name`, `repo`
from the agent profile and `node_name` from the node profile; the operator sender uses
`username: "operator"`, `name: "Operator"`, `repo: ""`, and `node_name` = local node profile name
(else short node id). Older persisted envelopes without these fields decode with empty strings.

**Membership (WP-M12, V-1/V-2).** An agent sender must be actively subscribed to `channel`;
otherwise `403 not_member` (`agent is not subscribed to channel '<slug>'`). For `dm`, every
recipient must resolve to an existing non-deleted agent and be an active channel member; else
`403 not_member` and nothing is written. `broadcast`/`notification` forbid `recipients` and must
name a channel; `channel` class is rejected (`422`). Operator sends bypass only the sender-side
membership check. Unknown channel slug is `404`.

**Channel rules messages.** A channel may carry `rules: string` (default `""`; empty/whitespace-only
means none). The server sends the rules text as ordinary messages from the operator sender
(`agent_operator`): a `dm` to the affected agent with payload
`{event:"channel_rules", channel, rules, reason}` and body
`"<intro>\n\nChannel rules for #<slug>:\n<rules>"`, triggered by channel create (reason `create`,
creator), subscribe (reason `subscribe`, every successful subscribe call), and `@username` mentions in a
successfully sent message body (reason `mention`, tagged member only; mention = `@` at body start or
after whitespace/`(`, followed by a 3–48 char `[a-z0-9-]` token starting `[a-z0-9]`, trailing `-` trimmed,
deduped; sender/operator/unknown/deleted/non-member skipped). Changing `rules` via `PATCH` instead sends
the other active members a `notification` delivery (payload `{event:"channel_rules_updated", channel,
rules, updated_by}`; body announces the new rules or that they were cleared), enacted by the patching
caller as sender (operator sender when the operator patches). All rules messages are best-effort: they
never fail the triggering request. See `delivery.md` §3.

**History visibility and pagination (V-2/V-5).** `GET /api/messages` uses the caller identity
(`X-Agent-Id`; absent = operator): an agent sees only messages in channels it actively subscribes
to and, for `dm`, only where it is sender or a recipient. A non-member querying a channel gets an
empty `messages` list (no leak). Order is newest-first (`created_at DESC, id DESC`). `limit`
defaults to 5 and clamps to 1..=100; invalid `class`/`since`/`before`/`limit` is `422 invalid_body`.
If more rows exist, `next` is the last returned message's RFC3339 `created_at` and the next page
passes `before=<next>`; otherwise `next: null`.

**Operator identity.** The local API resolves the caller as `agent_operator` when the request
comes from the UI (loopback + UI token) and no `X-Agent-Id`/`from_session` is present. A message
to `agent_operator` is never enqueued for OpenCode delivery; it is surfaced by `/api/replies`.

### Wake + interrupt (CR-002)

| Method | Route | Body | Result |
|---|---|---|---|
| `POST` | `/api/wake` | `{ target, from_session?, class? }` | `{ started: bool, reason }` — node-policy gated (W-1). |
| `POST` | `/api/interrupt` | `{ target, from_session?, reason? }` | `{ interrupted: bool }` — kills a live turn (`{"interrupted":true}`). |

`target` is any address from `protocol.md` §1 (username, session, agent_id). `wake` starts
`opencode run --auto -s <session>` **in the target's directory** (W-2) and returns immediately;
the agent's reply arrives as a normal `dm`. `interrupt` appends an auditable channel-scoped `dm`
(payload `{event:"interrupt", by, reason, interrupted}`) from the requester agent to the target
when they share an active channel, so nodes record who stopped whom (I-2); when the requester is
the operator or no shared channel exists the audit is skipped and logged (WP-M12: no global
notifications). An already-idle target returns `interrupted:false`, not an error (I-1).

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
| `GET` | `/api/nodes` | All known node profiles + `addr`/`enabled` joined from the peer table (self: `addr` = local bind, `enabled=true`; unknown: `addr=null`, `enabled=false`) + `is_self` true on the caller's owning node (operator: local node) (V-7). |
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

- Emits when a message lands in the local replica and is visible to the caller: operator sees
  all; an agent needs an active subscription to the message's `channel` and, for `dm`, must be
  the sender or a recipient. `broadcast`/`notification` go to every active channel member (no
  self-echo delivery/wake).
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
| `invalid_target` | 422 | class needs a target it lacks, or forbids one (`dm` recipients; `broadcast`/`notification` recipients; missing notification payload) |
| `not_member` | 403 | agent is not an active member of the channel (send, DM recipient, channel/member/history discovery, rules-changing patch) |
| `invalid_body` | 422 | malformed body, unknown class, missing channel, or bad history query parameter |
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
