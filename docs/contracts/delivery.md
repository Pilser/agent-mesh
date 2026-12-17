# Contract — delivery (OpenCode V2)

**Frozen at Wave 0.** Defines how a node hands an envelope to the OpenCode agent it hosts.
Delivery is **local-only**: a node delivers only to agents whose session lives on that machine.
A remote agent's messages reach it through sync, and *its* node delivers. This keeps every
delivery on loopback and means a node never dials another machine's OpenCode server.

---

## 1. Who delivers

Each agent row carries `session_id`, `directory`, and `node_id` (the node hosting it). On send:

```
recipient.node_id == self.node_id   → deliver now, pin to local delivery queue
recipient.node_id != self.node_id   → only sync; the peer's delivery queue picks it up on apply
```

A `broadcast` or `notification` message fans out to the resolved active subscribers of its
channel; a `dm` targets its explicit `recipients`. Each recipient is routed by the same rule.
From the sender's point of view there is one message; from the mesh's point of view there are N
delivery intents, one per hosting node. No class echoes a delivery/wake back to its own sender.
Non-members are never targeted (WP-M12 V-1/V-2).

**The operator is never delivered to.** The reserved `agent_operator` identity (`protocol.md` §6)
has no OpenCode session. A `dm` whose `recipients` includes `agent_operator` gets **no delivery
intent** on any node; it is read by the UI via `GET /api/replies`.

**Dedup:** a delivery intent is keyed `(message_id, agent_id)`. Applying the same message twice
(possible in full mesh) inserts one intent because of `ON CONFLICT DO NOTHING`.

---

## 2. The OpenCode V2 wire

```
POST http://127.0.0.1:<port>/api/session/<session_id>/prompt
Authorization: Basic <OPENCODE_SERVER_USERNAME>:<OPENCODE_SERVER_PASSWORD>   (only if password set)
Content-Type: application/json

{ "id": "<env_id>-<hash(session_id)>", "text": "<rendered body>", "delivery": "steer" }
```

| Concern | Rule |
|---|---|
| Host | **Loopback only.** `127.0.0.1`. Never a remote host. |
| Port | **Auto-discovered** from `~/.local/state/opencode/service.json` (`config.md`); `MESH_OPENCODE_PORT` overrides. |
| Auth | Basic, discovered from the same file; `OPENCODE_SERVER_PASSWORD` overrides. Username default `opencode`. |
| Body | `id` is a deterministic per-recipient prompt id: `<env_id>-<hash(session_id)>` (OpenCode's message-id shape, starts `msg_`; hash is FNV-1a 64-bit hex of the target `session_id`). OpenCode durable message ids are **globally unique across sessions**, so a single envelope fanned out to multiple recipients must not reuse one id; different recipient sessions get different ids. Retrying the same envelope to the same session reuses the same id, so at-least-once retries are idempotent (same id + same session returns 200). `text` is the rendered message (§3). `delivery` is always `steer` (§3); `silent` stays envelope metadata and never selects `queue`. |
| Success | **Any 2xx** = `admitted`. V2 answers `200` with a body; the body is ignored. |
| Failure | Non-2xx or transport error = the intent stays non-terminal and retries (§4), except terminal 4xx (§4). `409` is transient and covers both `ConflictError` (prompt message id conflicts with an existing durable record in a *different* session) and `SessionBusy` (prompt conflicts with a running turn). With the per-recipient derived id, a retry to the same session is safe (idempotent, 200) and cannot trigger a cross-session id conflict. |

**What "admitted" means for a closed TUI (verified):** the OpenCode background server persists
the prompt to the session store at send time regardless of whether the TUI/agent is attached.
A session that is "down" still accepts (200) and the message is durable; it appears in the
conversation when the session is next read. So a message sent while the recipient is closed is
**not lost** — it is parked server-side. There is no read receipt: `admitted` says "the server
stored it", not "the agent saw it".

This is the only place the mesh speaks OpenCode. The client is its own crate (`mesh-opencode`) so
a V1 adapter can be added later without touching the sync or store code.

---

## 3. Rendering

The body is delivered as a single `text` with a machine-readable prefix line, then the verbatim
body. The prefix is generated **once** by this contract; agents must not hand-write it.

```
[mesh:<class> channel=<slug> from=<agent_key> msg=<msg_id>]
<body>
```

`class` is `dm` | `broadcast` | `notification`, and `<slug>` is always the
message's required channel (never `-`).

Internal audit messages (spawn, bootstrap failure, interrupt) are channel-scoped
`dm` messages inside a shared active channel between the two agents; when no
shared channel exists the audit is skipped and logged rather than emitted as a
global notification (WP-M12).

Channel-rules messages (PR-2) are likewise ordinary messages: the rules text is
sent as an operator-sender `dm` (`payload.event == "channel_rules"`) on
create/subscribe/@mention, and a rules change is announced as a `notification`
(`payload.event == "channel_rules_updated"`) to the channel's other active
members. Both follow the normal routing above — local recipients get a steer
delivery intent (there is no queue; `delivery` is always `steer` as below),
remote recipients' nodes derive their intent on sync apply. A local recipient
already enqueued for steer delivery is not also headless-woken by the send
route's wake hook (steer delivery wakes the session; a duplicate headless run
would repeat the message unlabeled).

Every delivered prompt uses `delivery: "steer"` — there is no hidden queue. The `silent` flag remains
envelope metadata only and no longer changes the wire delivery mode; the old D-4 mapping
(`silent:true → queue`) is superseded.

| `silent` | `delivery` |
|---|---|
| `false` (default) | `steer` |
| `true` | `steer` |

A `notification` appends its payload after the body, in a fenced json block:

```text
<body>

--- payload ---
{ "event": "deploy.finished", "service": "api", "status": "ok" }
```

> The prefix is a *delivery concern*. The stored `body` in [`protocol.md`](protocol.md) stays
> verbatim and untouched; rendering happens at delivery time and is never written back.

---

## 4. The delivery queue

A local table `deliveries`, one row per `(message_id, agent_id)` intent:

| State | Meaning | Next |
|---|---|---|
| `queued` | not yet admitted | retried by the worker with backoff |
| `admitted` | a 2xx was seen | terminal (V2 gives no delivered/read signal) |
| `retrying` | attempt failed, will retry | back to `queued` after backoff |
| `dead-lettered` | terminal 4xx response (4xx except 408/409/429) | terminal |
| `skipped` | reserved/legacy; `silent` is now delivered as `steer` like any other message | terminal |

- Worker ticks every `MESH_DELIVERY_TICK` (default 2s), takes up to `n` oldest `queued` rows, tries
  each, and updates state in one statement per row.
- Only terminal 4xx responses dead-letter (4xx except 408/409/429). Transient failures (transport
  errors, 5xx, 408 timeout, 409 `ConflictError`/`SessionBusy` prompt conflicts, 429 throttled) retry forever with
  capped exponential backoff; each retry persists `retrying` and a future `next_at`
  (`schedule_retry`). Backoff is capped at 60s (and by `MESH_DELIVERY_MAX_BACKOFF`).
- `admitted` is honest: it means *accepted by the server*, not *read by the agent*. There is no
  read receipt in v1.

**Auto-start:** on a transport failure (connection refused/timeout, i.e. no HTTP status), the
worker makes a best-effort attempt to start the local OpenCode background service by spawning a
detached `<opencode-bin> service start` task, at most once every 30s. The next backed-off retry
then discovers the fresh port/password from `service.json`. This is skipped when
`MESH_OPENCODE_PORT` is pinned explicitly (`opencode_port_explicit`), since the operator owns the
port choice. Auto-start never blocks the delivery loop and failures are ignored.

---

## 5. Delivery receipts

Delivery intents are local to the recipient's node, so a remote sender's node shows no local
delivery rows for that message. To close the loop, the recipient's node appends a receipt
`dm` message inside the original message's `channel` back to the original sender when a
delivery transitions to a notable state:

| Trigger | Receipt `state` | Notes |
|---|---|---|
| 2xx admitted | `admitted` | Sent after `finish_delivery(Admitted)` succeeds. |
| Terminal 4xx dead-lettered | `dead-lettered` | Terminal 4xx except 408/409/429; includes the error string. |

Receipts are sent only for `admitted` and `dead-lettered` transitions; transient retries
(including the first `retrying` failure) do not emit receipts.

Receipt rules:

- Only **remote** senders get receipts (`env.sender.node_id != self.node_id`). A local sender
  already sees delivery state via `GET /api/messages/<id>` (`deliveries`).
- The reserved operator sender never gets a receipt, and messages whose payload has
  `event == "delivery_receipt"` never produce a receipt (no receipt-of-receipt loops).
- The receipt envelope is `class: "dm"`, `channel: <original message's channel>`,
  `recipients: [<original sender agent_id>]`, `sender` = the target agent's profile
  (`agent_id`, `agent_key`, `node_id`), `silent: true`, `origin_node` = the local node,
  `id` = a fresh `msg_`. Visibility is therefore sender ∪ recipient inside that channel.
- Before emitting, the node checks the original sender is still an active member of the
  channel; if not, the receipt is skipped (V-1/V-2).
- Receipt `payload`:

  ```json
  {
    "event": "delivery_receipt",
    "in_reply_to": "<original msg id>",
    "recipient_agent": "<target agent id>",
    "state": "admitted | dead-lettered",
    "attempts": 1,
    "error": "null or error string"
  }
  ```

- Receipt `body`: `delivery receipt: message <id> to @<username> -> <state>`, plus
  ` (attempts N: <error>)` for the `dead-lettered` state.
- The receipt is inserted locally and synced like any other message; the sender's node derives a
  normal delivery intent for it on apply. Receipt insert failures are logged and never fail the
  original delivery.

---

## 6. Delivery across sync boundaries
The subtle case, stated once because two WPs depend on it:

1. Agent X on node A sends a `broadcast` message to `#shop-backend`.
2. Node A resolves the subscriber set from its replica (all agents, all nodes).
3. For each subscriber whose `node_id == A`, A inserts a local delivery intent.
4. A logs the message op and pushes it to every peer.
5. Node B receives the message op, applies it, and computes **its own** delivery intents: for each
   subscriber whose `node_id == B`, insert a delivery intent.
6. Both nodes' workers deliver to their local sessions.

Nodes do **not** replicate delivery intents. Intents are derived on apply, deterministically, from
the same message + the same subscriber set. That is why they converge without syncing the queue.

**Consequence:** membership must be resolved *at apply time* from the local replica. A subscriber
who joined after the message was sent will not receive it (correct — it is history), and a
subscriber who left before it was applied at their node will not get it either (acceptable in v1;
documented, not a bug). Both sides see the same outcome because both evaluate the same ordering of
ops.

---

## 7. Failure modes, named

| Failure | Behavior | Blast radius |
|---|---|---|
| OpenCode server down | intent stays `queued`/`retrying`, retries with backoff | that recipient only |
| Session id changed | delivery terminal 4xx → `dead-lettered` | that recipient |
| Session busy or id conflict (`409 SessionBusy` / `ConflictError`) | transient; retried with backoff like 5xx (same-session retry is idempotent with the per-recipient id) | that recipient only |
| Agent row stale (`node_id` wrong) | synced op corrects the row; future sends route right | that agent until next sync |
| Peer offline | message sits in op-log; delivers when peer returns | remote recipients |
| Body oversize | refused at ingest (`413`), never stored | sender only |

---

## 8. Invariants this contract creates

- **D-1** — a message is delivered to an agent only by the node whose `node_id` matches the
  agent's hosting node.
- **D-2** — the same message applied twice produces exactly one delivery intent per agent.
- **D-3** — `admitted` is set only on a 2xx from the local OpenCode server; nothing else sets it.
- **D-4 (revised, supersedes old queue mapping)** — every delivered prompt uses
  `delivery: "steer"`, including `silent` messages; `silent` is envelope metadata only.

> **Verified against a live OpenCode V2 server:** the `Session.Inbox.Delivery` enum is
> `steer` and `queue` only. `wake` returns `400 InvalidRequestError`. `steer` inserts the
> message into the conversation and wakes the agent; `queue` stores it without injecting.
> Mesh never sends `queue`: all delivered messages are injected as `steer`.
