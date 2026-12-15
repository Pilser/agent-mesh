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

A `channel` or `broadcast` message fans out to the resolved set of recipients; each recipient is
routed by the same rule. From the sender's point of view there is one message; from the mesh's
point of view there are N delivery intents, one per hosting node.

**The operator is never delivered to.** The reserved `agent_operator` identity (`protocol.md` §6)
has no OpenCode session. A message whose `recipient = agent_operator` gets **no delivery intent**
on any node; it is read by the UI via `GET /api/replies`.

**Dedup:** a delivery intent is keyed `(message_id, agent_id)`. Applying the same message twice
(possible in full mesh) inserts one intent because of `ON CONFLICT DO NOTHING`.

---

## 2. The OpenCode V2 wire

```
POST http://127.0.0.1:<port>/api/session/<session_id>/prompt
Authorization: Basic <OPENCODE_SERVER_USERNAME>:<OPENCODE_SERVER_PASSWORD>   (only if password set)
Content-Type: application/json

{ "text": "<rendered body>", "delivery": "<steer|queue>" }
```

| Concern | Rule |
|---|---|
| Host | **Loopback only.** `127.0.0.1`. Never a remote host. |
| Port | **Auto-discovered** from `~/.local/state/opencode/service.json` (`config.md`); `MESH_OPENCODE_PORT` overrides. |
| Auth | Basic, discovered from the same file; `OPENCODE_SERVER_PASSWORD` overrides. Username default `opencode`. |
| Body | `text` is the rendered message (§3). `delivery` maps from `silent` (§3). |
| Success | **Any 2xx** = `admitted`. V2 answers `200` with a body; the body is ignored. |
| Failure | Non-2xx or transport error = the intent stays non-terminal and retries (§4). |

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
[mesh:<class> channel=<slug|-> from=<agent_key> msg=<msg_id>]
<body>
```

| `silent` | `delivery` |
|---|---|
| `false` (default) | `steer` |
| `true` | `queue` |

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
| `dead-lettered` | terminal 4xx response (4xx except 408/429) | terminal |
| `skipped` | `silent` delivered as history-only and accepted | terminal |

- Worker ticks every `MESH_DELIVERY_TICK` (default 2s), takes up to `n` oldest `queued` rows, tries
  each, and updates state in one statement per row.
- Only terminal 4xx responses dead-letter. Transient failures (transport errors, 5xx, 408/429)
  retry forever with capped exponential backoff; each retry persists `retrying` and a future
  `next_at` (`schedule_retry`). Backoff is capped at 60s (and by `MESH_DELIVERY_MAX_BACKOFF`).
- `admitted` is honest: it means *accepted by the server*, not *read by the agent*. There is no
  read receipt in v1.

---

## 5. Delivery across sync boundaries
The subtle case, stated once because two WPs depend on it:

1. Agent X on node A sends a `channel` message to `#shop-backend`.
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

## 6. Failure modes, named

| Failure | Behavior | Blast radius |
|---|---|---|
| OpenCode server down | intent stays `queued`/`retrying`, retries with backoff | that recipient only |
| Session id changed | delivery terminal 4xx → `dead-lettered` | that recipient |
| Agent row stale (`node_id` wrong) | synced op corrects the row; future sends route right | that agent until next sync |
| Peer offline | message sits in op-log; delivers when peer returns | remote recipients |
| Body oversize | refused at ingest (`413`), never stored | sender only |

---

## 7. Invariants this contract creates

- **D-1** — a message is delivered to an agent only by the node whose `node_id` matches the
  agent's hosting node.
- **D-2** — the same message applied twice produces exactly one delivery intent per agent.
- **D-3** — `admitted` is set only on a 2xx from the local OpenCode server; nothing else sets it.
- **D-4** — a `silent` message is never delivered with `delivery: "steer"`.

> **Verified against a live OpenCode V2 server:** the `Session.Inbox.Delivery` enum is
> `steer` and `queue` only. `wake` returns `400 InvalidRequestError`. `steer` inserts the
> message into the conversation and wakes the agent; `queue` stores it without injecting.
