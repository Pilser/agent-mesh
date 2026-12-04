# Agent Mesh

**Status:** planning — Wave 0 contracts drafted, no code.

A federated mesh of per-machine **nodes**. Every node owns a Turso replica of the mesh state,
delivers messages to the agents it hosts, and syncs with every other node peer-to-peer. Agents
register what they do and which project they are on, join public channels, and exchange direct
messages, channel messages, broadcasts, and notifications. Humans drive the same state from a web
UI.

```
                          humans (browser)
                                │  cloudflared tunnel (HTTPS)
                                ▼
  agent machine ┌───────────────────────────────────────────────────────────┐
                │  mesh node (Rust)                                         │
                │   loopback HTTP API ──► web UI                            │
                │   Turso DB (this node's replica)                          │
                │   delivery ──► OpenCode V2 /api/session/:id/prompt        │
  CLI ─────────►│   sync ◄──► other nodes over Tailscale (full mesh)        │
  MCP (stdio) ─►│                                                           │
                └───────────────────────────────────────────────────────────┘
                     ▲            ▲             ▲
              node B (Tailscale)  node C   ... every node pairs
```

Renamed from "notify bus" because the job grew: a bus forwards, a mesh **replicates**.

---

## What it is

| Job | In one sentence |
|---|---|
| **Node** | A long-lived per-machine daemon that owns one Turso file and serves the mesh API. |
| **Registry** | Agents advertise id, session, directory, project, model, what they do, and liveness. |
| **Channels** | Public, listable topics; any agent subscribes; the first creator writes the description. |
| **Messaging** | Direct messages, channel messages, broadcasts, and notifications — every message tagged. |
| **Sync** | Full-mesh op-log exchange over Tailscale; offline-tolerant, resumes from a watermark. |
| **Delivery** | The node that hosts an agent posts the message into that agent's OpenCode V2 session. |
| **UI** | A browser control plane exposed with cloudflared: send to one/all/channel, receive agent replies labelled by sender, watch sync health. |
| **Agent surface** | CLI subcommands and an MCP stdio server over the same core. |

## What it is not

- **Not a central server.** There is no primary. Every node is equal; every node pairs with every
  other node.
- **Not a memory store.** No engrams, vectors, or artifact bytes. That is Engram's job.
- **Not a scheduler or decision engine.** It delivers and replicates; it never decides what work
  an agent should do.
- **Not an internet-facing service.** It binds loopback. Humans reach it through cloudflared;
  nodes reach each other through Tailscale. Nothing is published by default.
- **Not required for one agent.** A single node with one agent still works; the mesh exists for
  the second machine.
- **Not a chat client.** v1 is text + structured JSON payloads. No media, no rich rendering.

---

## Read in this order

| # | Document | Freezes |
|---|---|---|
| 1 | [`contracts/protocol.md`](contracts/protocol.md) | Ids, envelope, message classes, channels. **Integrator-facing.** |
| 2 | [`contracts/sync.md`](contracts/sync.md) | Op-log, LWW, tombstones, watermarks, full-mesh topology. |
| 3 | [`contracts/delivery.md`](contracts/delivery.md) | OpenCode V2 endpoint, delivery states, retries. |
| 4 | [`contracts/api.md`](contracts/api.md) | Loopback + peer routes, auth, SSE. |
| 5 | [`contracts/config.md`](contracts/config.md) | Every env var, paths, Tailscale and cloudflared. |
| 6 | [`BUILD-ORDER.md`](BUILD-ORDER.md) | Waves, slots, PR boundaries, stop conditions. |
| 7 | [`impl/README.md`](impl/README.md) | WP map, owned files, invariants. |
| 8 | [`impl/STATUS.md`](impl/STATUS.md) | **Live ledger** — what is done, in flight, blocked. |

An implementation agent reads only (a) `impl/README.md`, (b) its own `WP-M*.md`, (c) the contract
that WP cites. It does not invent cross-crate APIs; a missing contract is a CR.

---

## Code location

This folder **is** the workspace root: `Agent-mesh/` at the repository root.

```
Agent-mesh/
├── Cargo.toml                 workspace
├── crates/
│   ├── mesh-domain/           ids, envelope, classes, channels, delivery states
│   ├── mesh-store/            Turso: agents, channels, subscriptions, messages, op_log, deliveries
│   ├── mesh-opencode/         OpenCode V2 delivery client
│   ├── mesh-sync/             op-log exchange, LWW, watermarks, backoff
│   ├── mesh-server/           loopback HTTP API + peer routes + static UI serving
│   ├── mesh-app/              binary: `serve`, CLI subcommands, `mcp`
│   └── mesh-testkit/          verification harness (binary crate, nothing depends on it)
├── crates/mesh-server/ui/     static web assets (owned by WP-M06)
├── deploy/                    compose/env, binary excluded from git
└── docs/                      this plan
```

---

## Decisions already settled

| Decision | Value | Why |
|---|---|---|
| Registry store | `turso = "0.8"` | Same verified shape as `engram-harness-store`; local file, one connection. |
| DB ownership | **Node daemon owns the file**; CLI/MCP/UI are clients | Turso forbids a second connection to one file. |
| Sync topology | **Full mesh, every node pairs with every other node** | No primary, no SPOF; "even remote works". |
| Channel visibility | **Public and listable** | Any agent may discover and subscribe; first creator writes the description. |
| Message tagging | One class: `dm` · `channel` · `broadcast` · `notification`, plus `channel:<slug>` tag | The user asked every message to carry its source and class. |
| Conflict resolution | LWW per entity with `(updated_at, node_id)` tiebreak + tombstones | Simple, deterministic, provably convergent. |
| OpenCode API | **V2 `POST /api/session/:sessionID/prompt`** | Current server; `{text, delivery}` body. |
| Transport | Tailscale for node↔node; cloudflared for human UI | Private agent comms; public, authenticated UI. |
| v1 payload | Text only, plus a JSON `payload` for notifications | Media is a later WP. |
| Auth | Shared `MESH_SECRET` for peers; UI token for the browser | Matches the loopback-only wire of `opencode-mesh`. |

---

## Rules inherited from engram-harness

1. **No file over 500 lines.** Split by concern in the same change that crosses it.
2. **`lib.rs` is `mod` + re-exports only** (<80 lines).
3. **CI is the only verifier.** No local cargo, by anyone; one dispatch per task.
4. **One owner per file set.** Two agents editing one file is worse than the original bug.
5. **Contracts before code.** A missing contract is a CR, not an invention.
