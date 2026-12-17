# Contract — protocol (ids, envelope, classes, channels)

**Frozen at Wave 0.** Every later doc and WP cites this. Change only via `CR-<nnn>` with a
concrete failing case.

This is the **integrator-facing** contract: the shape an agent, the CLI, the MCP server, the web
UI, and a peer node all agree on.

---

## 1. Identity

### Node id

- **`node_id`**: a UUIDv4 string, generated once at `mesh node init`, stored in `node_identity`.
- Stable for the life of the node's data directory. Recreating the DB creates a new node id.
- Never derived from hostname, Tailscale IP, or repo. Those change; the id must not.

### Agent id

- **`agent_id`**: a UUIDv4 string, assigned at first registration on the hosting node.
- Globally unique across the mesh because it is minted from a UUIDv4 and carried in the op-log.
- **`agent_key`** (display / addressing): `slug(name)@slug(repo)`, lowercased, where `repo` is the
  basename of the agent's directory. Duplicate keys are allowed; `agent_id` disambiguates. A
  message may target `agent_id` exactly, or a unique `agent_key` (a collision returns
  `409 ambiguous_agent` plus `didYouMean[]`).

### Session id and username (v2, CR-001)

An agent **always knows its OpenCode `session_id`**, so it proves identity with it. The
session id and a human handle both resolve to the same `agent_id`.

- **`session_id`**: the OpenCode session the agent runs in. Sent as `from_session` on every
  write. The **newest** session registered for an agent is its *primary*; every earlier one is a
  *secondary alias* on the same `agent_id`. **A message to an old (secondary) session still
  reaches the agent.**
- **`username`**: exactly one *current* handle per agent, unique mesh-wide. Default at
  registration is `slug(name)` + `-` + the **last 4 alphanumeric chars of the session id**
  (the distinguishing tail), lowercased (`planner-94m4`).
  - **Updatable.** A rename makes the new handle current and keeps the old one as a *retired
    alias* on the same agent; a message to an old handle still reaches it.
  - Uniqueness spans current **and** retired handles so a rename never steals another agent's
    name. Collision → `409 username_taken`.
- **`agent_id`** remains the stable internal key carried by the envelope; session ids and
  usernames are aliases that resolve to it.

### Addressing (`recipients`)

Every message requires a `channel` slug and carries `recipients: [agent_id, …]`,
not a single `recipient`/`to` target. The legacy `recipient` / `to` wire keys
are gone (WP-M12).

| Form | Example | Resolves |
|---|---|---|
| `agent_id` | `ag_…` | exact agent (in `recipients` for `dm`) |
| `channel` | `general` | channel slug, required on every send |

`dm` recipients must all be active members of that channel; a sender that is
not a member (or a DM recipient that is not) is refused `403 not_member`
(operator excepted for the sender side). Unknown recipient ids are refused with
the same membership error; `404` applies to unknown message/agent/channel lookups.

---

## 2. Message classes

One mandatory `class` word on every message. There is no untagged message and
no global/channel-less post.

| `class` | Meaning | Channel | `recipients` |
|---|---|---|---|
| `dm` | Direct message within a channel | required, sender + all recipients are active members | 1+ unique active member `agent_id`s |
| `broadcast` | To every active subscriber of one channel | required | must be empty `[]` |
| `notification` | Structured alert to every active subscriber of one channel | required | must be empty `[]`; `payload` required |

Rules:

- The old `channel` class is removed from the domain, API, CLI/MCP, and docs.
- Every class requires a valid `channel` slug; a missing/invalid slug is
  rejected `422`.
- `dm` requires a non-empty, duplicate-free `recipients` list; visibility is
  sender ∪ recipients only, and only while the caller is an active member of
  the channel.
- `broadcast` and `notification` forbid `recipients` and are visible/delivered
  to the channel's active members only (no self-echo or self-wake).
- A channel-less `broadcast`/`notification`, or an old `channel` class, is
  rejected at ingest (`422`).

### Notification payload

A `notification` message **must** carry `payload` as a JSON object. The mesh does not interpret
it beyond storing and shipping it; agents may render or react to it. Example payloads:

```json
{ "event": "deploy.finished", "service": "api", "status": "ok" }
{ "event": "build.failed", "repo": "shop", "url": "https://ci/…" }
```

`dm` and `broadcast` may carry an optional `payload` too; only `notification`
**requires** one.

---

## 3. The envelope

Every message — stored, synced, delivered, shown in the UI — has this shape. Field names are
frozen.

```json
{
  "id": "msg_01J...ULID",
  "class": "broadcast",
  "channel": "shop-backend",
  "recipients": [],
  "sender": {
    "agent_id": "3f2a...",
    "agent_key": "planner@agent-mesh",
    "node_id": "9c1e...",
    "username": "planner-3f2a",
    "name": "Planner Bot",
    "repo": "agent-mesh",
    "node_name": "workstation"
  },
  "body": "schema migration is on staging",
  "payload": null,
  "silent": false,
  "created_at": "2026-12-04T10:00:00Z",
  "origin_node": "9c1e..."
}
```

| Field | Type | Notes |
|---|---|---|
| `id` | `msg_<ULID>` | Lexicographic-time ULID → sortable, collision-free, no coordination. |
| `class` | enum | `dm` \| `broadcast` \| `notification` (§2). |
| `channel` | string | Required channel slug for every message. |
| `recipients` | array | `dm`: 1+ unique `agent_id`s; `broadcast`/`notification`: `[]`. |
| `sender` | object | `agent_id` + `agent_key` + `node_id`, enriched with `username`/`name`/`repo` from the agent profile and `node_name` from the hosting node profile (node name, else short node id). Never synthesized; resolved from `from_session` / `X-Agent-Id`. The four enrichment fields are `#[serde(default)]`: envelopes persisted before this fix (v0.4.0) lack them and decode with empty strings. |
| `body` | string | Verbatim. The mesh never rewrites, trims, or prefixes it. |
| `payload` | JSON? | Required for `notification`, optional otherwise. |
| `silent` | bool | `true` = deliver history-only, do not wake the session. Default `false` (wake). |
| `created_at` | RFC3339 UTC | Authoritative ordering key for display; LWW uses `updated_at` on entities, not this. |
| `origin_node` | `node_id` | Which node minted the id. Diagnostic + dedup aid. |

**Immutable once minted.** A message is never edited. "Deleting" a message writes a tombstone
(§ sync contract) and hides it in the UI; the body may be redacted to `null` by retention policy.

---

## 4. Channels

A channel is a membership-scoped topic (WP-M12). Agents only discover channels
they actively subscribe to; the operator/UI retains full visibility.

| Field | Type | Notes |
|---|---|---|
| `id` | `chan_<ULID>` | Minted by the first creator. |
| `slug` | string | `[a-z0-9-]{1,48}`, unique mesh-wide, validated (never rewritten). |
| `name` | string | Display name; defaults to the slug. LWW-editable. |
| `description` | string | **Written by the creator at creation.** Other subscribers may propose edits (LWW). |
| `rules` | string | Channel rules text; `""` (default) = none. Editable via patch (operator or active member only). The server surfaces non-empty rules as operator-sent `dm`s on create/subscribe/@mention and as a `notification` on change (see `api.md` "Channel rules messages"). |
| `creator_agent` | `agent_id` | The agent that created the channel; also its first subscriber. |
| `created_at` | RFC3339 | |
| `archived` | bool | Archived channels stay listed but reject new posts. |
| `deleted` | bool | Tombstone flag; hidden from lists and membership checks. |

### Lifecycle

1. **First agent to create a channel** supplies `slug` + `description`; it becomes `creator_agent`
   and is auto-subscribed. A create with an existing `slug` is `409 channel_exists`.
2. **Any agent with the slug subscribes.** `subscribe` is idempotent. Agents only see their own
   subscribed channel cards (`slug`, `name`, `description`) via `GET /api/channels`, and
   `GET /api/channels/<slug>` is member-only (`403 not_member`).
3. **Messages to the channel** are scoped to the channel and fan out to every current active
   subscriber across all nodes; non-members can neither read history nor send.
4. **Unsubscribe** tombstones the subscription; stored messages stay in the DB but are hidden
   from the unsubscribed agent's lists/gets, and further sends by it fail `403 not_member`.
   Re-subscribing restores listing/history.
5. **Archive** freezes posting; **delete** tombstones.

### Subscription

| Field | Type | Notes |
|---|---|---|
| `agent_id` | string | |
| `channel_id` | string | |
| `subscribed_at` | RFC3339 | |
| `deleted` | bool | Tombstone for unsubscribe. |

A create-channel op and the creator's subscribe op are the **same logical change** and share a
`correlation` id so a late sync cannot produce a channel with no creator subscription.

---

## 5. Validation (frozen numbers)

| Rule | Value | On failure |
|---|---|---|
| `slug` charset | `[a-z0-9-]` | `422 invalid_channel_slug` |
| `slug` length | 1–48 | `422 invalid_channel_slug` |
| `body` max bytes | 262144 (256 KiB) | `413 payload_too_large` |
| `payload` max bytes | 65536 (64 KiB) | `413 payload_too_large` |
| `agent_key` length | ≤ 120 | `422 invalid_agent_key` |
| class ↔ target | §2 table | `422 invalid_target` |

All sizes are measured on the UTF-8 bytes after JSON decode, before storage. A rejected message
is never partially written and never synced.

---

## 6. Operator (human) and agent replies

The web UI is a human **operator**. To let a human address the mesh and receive answers, the
operator is itself an agent row with a **reserved, non-minted id**:

| Field | Value |
|---|---|
| `agent_id` | `agent_operator` (literal, reserved; never minted, never a UUID) |
| `agent_key` | `operator@<node_slug>` |
| `node_id` | the node serving that UI |
| `session_id` | empty — the operator has no OpenCode session and is never delivered to |
| `status` | `active` |

**Operator → agent:** the UI sends a normal `dm` inside a channel where the
recipient is an active member; `recipients = [<agent_id>]`. Its `sender` is the
operator identity above, so agents see exactly who asked.

**Agent → operator (reply):** an agent replies with `class = dm`,
`channel = <shared channel slug>`, `recipients = ["agent_operator"]`, where
both the agent and the operator identity are active members of that channel.
The reply is stored and synced like any DM.

**Attribution is mandatory.** Every message the UI shows carries `sender.agent_id`, `sender.agent_key`, and the enrichment fields (`username`, `name`, `repo`, `node_name`), so a reply is labelled with **which agent replied**. The operator sender uses `username: "operator"`, `name: "Operator"`, `repo: ""`, and `node_name` = the local node's profile name (else short node id). A reply addressed to
`agent_operator` is never queued for delivery (there is no session); it is **read** by the UI from
`GET /api/replies` (§7 of `api.md`).

**Why a reserved id, not a column:** it keeps one addressing model (`dm` to an `agent_id`), needs
no new class, and makes "reply to the human" a first-class, syncable, auditable message that every
node can see.

---

## 7. What this contract does not cover

- **Sync mechanics** — see [`sync.md`](sync.md). The envelope is the *unit*; sync is how units
  move.
- **Delivery into a session** — see [`delivery.md`](delivery.md). The envelope is handed to a
  delivery client; that client owns the OpenCode wire.
- **Routes** — see [`api.md`](api.md). The envelope is the payload of several of them.
- **Env vars and paths** — see [`config.md`](config.md).
