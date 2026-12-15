# Agent Mesh — Implementation Plan

**Status:** planned · **Scope:** the `Agent-mesh/` workspace only.

This folder is the **executable plan**. It is written to be:

- **Ordered** — every WP declares what it depends on and what it blocks.
- **Self-contained** — an agent reads its own WP plus the contract it cites.
- **Verifiable** — each WP has acceptance tests that map to a named invariant.
- **Parallelizable** — owned files and frozen contracts, so several subagents work at once
  without collisions.

---

## How to use this plan

| You are | Start here | Then |
|---|---|---|
| Orchestrator / reviewer | this file | [`../BUILD-ORDER.md`](../BUILD-ORDER.md), [`STATUS.md`](STATUS.md) |
| Build agent (foundation) | `WP-M01` → `WP-M02` | — |
| Build agent (your WP) | your `WP-M*.md` | the contract it cites |
| Bug reporter | `changes/BUG-<nnn>.md` | — |
| Contract change | `changes/CR-<nnn>.md` | — |

**Rule:** an implementation agent reads only (a) this file, (b) its own `WP-M*.md`, (c) the
contract that WP cites. It does not invent cross-crate APIs. If a contract is missing, it raises
a change request.

**Build rule:** subagents never build, and main does not build locally either. Code is verified
only by dispatching CI (`task=check` / `task=test` / `task=release`).

---

## Document map

| Doc | Holds |
|---|---|
| [`../README.md`](../README.md) | what the mesh is, and is not |
| [`../BUILD-ORDER.md`](../BUILD-ORDER.md) | waves, slots, PR boundaries, stop conditions |
| [`../contracts/protocol.md`](../contracts/protocol.md) | ids, envelope, classes, channels — **integrator-facing** |
| [`../contracts/sync.md`](../contracts/sync.md) | op-log, LWW, tombstones, full-mesh topology |
| [`../contracts/delivery.md`](../contracts/delivery.md) | OpenCode V2 wire, delivery states, rendering |
| [`../contracts/api.md`](../contracts/api.md) | local + peer routes, auth, SSE, refusals |
| [`../contracts/config.md`](../contracts/config.md) | every env var, path, Tailscale/cloudflared |
| [`STATUS.md`](STATUS.md) | **live**: what is done, in flight, blocked |
| [`changes/README.md`](changes/README.md) | CR / BUG templates |

## Work packages

| WP | Title | Wave | Owns | Invariants |
|---|---|---|---|---|
| [WP-M01](WP-M01-domain.md) | Domain: ids, envelope, classes, channels | 1 | `mesh-domain` | P-1, P-2, P-3 |
| [WP-M02](WP-M02-store.md) | Turso replica + op-log | 1 | `mesh-store` | S-1, S-2, S-3 |
| [WP-M03](WP-M03-opencode.md) | OpenCode V2 delivery client | 2 | `mesh-opencode` | D-1, D-4 |
| [WP-M04](WP-M04-sync.md) | Sync exchange, LWW, backoff | 2 | `mesh-sync` | S-4, S-5 |
| [WP-M06](WP-M06-ui.md) | Web UI assets | 2 | `mesh-server/ui` | A-1 (display) |
| [WP-M05](WP-M05-server.md) | Local + peer HTTP API, SSE | 3 | `mesh-server` | A-2, A-3, A-4, D-2, D-5 |
| [WP-M07](WP-M07-app.md) | Binary: serve, CLI, MCP | 3 | `mesh-app` | C-1, C-2, C-3, C-4 |
| [WP-M08](WP-M08-verify.md) | Verification harness | 3 | `mesh-testkit` | all |
| [WP-M09](WP-M09-node-profile.md) | Node profiles: directory + rename | 4 | `mesh-domain`, `mesh-store`, `mesh-server`, `mesh-app` | N-1…N-4 |
| [WP-M10](WP-M10-spawn.md) | Agent spawn: create a mesh agent on a node | 4 | `mesh-opencode`, `mesh-server`, `mesh-app` | SP-1…SP-4 |
| [WP-M11](WP-M11-skill-sync.md) | Skill auto-install/update from GitHub | 5 | `mesh-app` | SK-1…SK-3 |
| [WP-M12](WP-M12-private-membership.md) | Channel-scoped private workspace (V-1…V-7) | 6 | all | V-1…V-7 |

## Invariants

Tests carry `// invariant: <id>`. A test that does not name an invariant is not acceptance.

| ID | Statement | WP |
|---|---|---|
| **P-1** | An invalid channel slug is rejected with a named refusal, never rewritten | M01 |
| **P-2** | Every message has exactly one class, and its class↔target rule holds | M01 |
| **P-3** | The server mints `id`, `sender`, `created_at`; a client value is ignored | M01, M05 |
| **P-4** | A sender is proven by `from_session`; the server resolves it to one agent | M05 |
| **P-5** | A rename retires the old username as an alias; messages to it still reach the agent | M02, M05 |
| **P-6** | A rebound session retires the old session as an alias; it still receives | M02, M05 |
| **P-7** | Usernames are unique across current *and* retired handles (`409 username_taken`) | M02 |
| **S-1** | Two nodes that have exchanged all ops hold identical entity tables | M02, M08 |
| **S-2** | Applying the same op twice changes nothing the second time | M02 |
| **S-3** | A write that loses LWW is never logged and never propagated | M02, M04 |
| **S-4** | A node disconnected for N minutes converges after one reconnect drain | M04, M08 |
| **S-5** | A tombstone older than the TTL is never the only reason a live entity dies | M04 |
| **D-1** | A node delivers only to agents whose `node_id` equals its own | M03, M05 |
| **D-2** | The same message applied twice yields one delivery intent per agent | M05 |
| **D-3** | `admitted` is set only on a 2xx from the local OpenCode server | M03 |
| **D-4** | A `silent` message is never delivered with `delivery: "wake"` | M03 |
| **D-5** | A message to `agent_operator` produces no delivery intent and is read only via `/api/replies` | M05 |
| **A-1** | The local API is unreachable off-loopback unless a tunnel fronts it | M06, M05 |
| **A-2** | Every `/peer/*` request without a valid bearer is 401, nothing executed | M05 |
| **A-3** | `POST /api/messages` never accepts a client `id`/`sender`/`created_at` | M05 |
| **A-4** | A refusal never writes to the DB | M05 |
| **C-1** | The peer API is not bound when `MESH_SECRET` is unset | M07 |
| **C-2** | The DB directory is `0700` or the process refuses to start | M07 |
| **C-3** | No env var outside `config.md` changes behavior | M07 |
| **C-4** | `OPENCODE_SERVER_PASSWORD` unset means no auth header is sent | M03, M07 |
| **N-1** | A `node` op applies only when `op.node_id == entity_id` (owner-only), LWW | M09 |
| **N-2** | Node `name`/`description` may be blank; detection never overwrites human edits | M09 |
| **N-3** | Only the operator or an agent hosted on the local node may update its profile | M09 |
| **N-4** | Every node lists all known node profiles; `whoami`/`agents` resolve node names | M09 |
| **SP-1** | Spawn is a top-level session (no `parentID`), `--directory` required, mesh-minted `ses_` id, verified | M10 |
| **SP-2** | Spawn is default-off node policy (`MESH_SPAWN_*`); the target node re-checks on forward | M10 |
| **SP-3** | Spawned agent is registered + pre-subscribed to its birth channel before its first prompt | M10 |
| **SP-4** | A failed spawn after session creation leaves no orphan profile (cleanup, A-4) | M10 |
| **SK-1** | Skill updates iff GitHub frontmatter version > installed (or absent); never downgrade | M11 |
| **SK-2** | Fetch failure never fails boot; writes are atomic (temp + rename) | M11 |
| **SK-3** | Only global skill locations are written; claude/agents copies only if pre-existing | M11 |

## Waves

```
Wave 0 (done)         contracts/*.md frozen
Wave 1 (serial)       WP-M01 → WP-M02
Wave 2 (parallel)     WP-M03   WP-M04 (after M02)   WP-M06 (independent)
Wave 3 (serial)       WP-M05 → WP-M07 → WP-M08
```

- **Wave 1 is serial.** `M01` declares every type; `M02` persists them.
- **`M03` is independent** of store and sync — it consumes the envelope type and returns a
  delivery outcome.
- **`M04` must read `M02`'s op schema first.** A sync engine that invents an op shape the store
  cannot hold is the second state machine this plan exists to prevent.
- **`M06` is static** and can ship before the server that serves it.
- **`M08` last, always.** It is the only WP that proves behaviour rather than shape.

## Naming and IDs

- **Work packages:** `WP-M<nn>` — one parallel unit, one owner, one file set.
- **Invariants:** one prefix per contract — `P`, `S`, `D`, `A`, `C`. Tests reference them by id.
- **Change requests:** `CR-<nnn>`. **Bugs:** `BUG-<nnn>`.

Never renumber a shipped invariant. Append new ones.

## Contracts

- Change requests: [`changes/README.md`](changes/README.md) — template inside.
- Bugs against another WP: same file.
- Nothing else is shared between WPs.
