# WP-M10 — Agent spawn: create a mesh agent on a node

**Wave:** 4 · **Owns:** `mesh-opencode` (session-create client), `mesh-server` (spawn routes,
policy, peer forward), `mesh-app` (config, CLI, MCP)
**Depends on:** WP-M09 (node directory for `--node` name resolution), PR #2 merged.
The `mesh-opencode` create-session client (PR-D) is independent and can run parallel to WP-M09.

**Produces:** an agent on the mesh can ask for a **new agent** to be created on a chosen node
(default: its own node), with a name, a job description, a birth channel, and a required
working **directory**. The new agent is a normal top-level OpenCode session in that directory
— visible when a human opens OpenCode there — pre-registered in the mesh and pre-subscribed
to its birth channel before its first prompt.

---

## Mission

Today `wake` (CR-002) can only start a headless run in an *existing* session. There is no way
for an agent to grow the mesh: creating a worker agent still takes a human opening OpenCode
in a directory and registering by hand. Spawn closes that loop, under node policy.

## Decisions (settled with the operator, 2026-12-12)

1. **Target node selectable, default = creator's node.** `mesh spawn --node <node_id|name>`
   (WP-M09 directory). Omitted → the node the creator is hosted on. The creator's home node
   forwards the request to the target node's peer API; the **target node executes under its
   own policy** and creates everything locally (so D-1 loopback delivery is untouched).
2. **`--directory` is required** — absolute path, must exist on the *target* node. It becomes
   the OpenCode `location.directory` and the agent profile's `directory`/`repo`. No silent
   default to the creator's directory.
3. **Normal session, never a child.** No `parentID` (no subagent `<background-result>` noise,
   no inherited location). The persona is selected with OpenCode's existing `agent` field
   (`build`, `plan`, …); "what it does" goes in the profile `description` + bootstrap prompt.
   There is no API to define a new OpenCode agent per session, and none is invented here.
4. **Mesh mints the session ID.** Verified against live V2 (server 2.5.1): `POST /api/session`
   accepts a caller-supplied `id` matching `^ses`, returns it, and returns the existing
   session unchanged if the ID already exists (retries safe). Mesh mints `ses_` + ULID
   (`mesh-domain` `MsgId` style). Benefit: known ID before the call → idempotent retries,
   pre-registration, and post-call verification of returned `id`/`location`.

## Invariants

| ID | Statement |
|---|---|
| SP-1 | Spawn creates a top-level session: `parentID` is never sent; `location.directory` is the required `--directory`; the returned session `id`/`location` are verified against the request before registration. |
| SP-2 | Spawn is node policy, default off: `MESH_SPAWN_ENABLED`, `MESH_SPAWN_ONLY_FROM` (agent_id/session/username, empty = operator only), `MESH_SPAWN_MAX_CONCURRENT` reusing the wake runner's gates. On a peer forward, the **target** node re-checks its own policy against the asserted creator. |
| SP-3 | Before the bootstrap prompt runs, the spawned agent is registered (`register_identity(name, session_id, directory, repo, model, description=task)`) and pre-subscribed to the birth channel if one was given. Channel delivery then follows the existing owner-node path (D-1). |
| SP-4 | A spawn that fails after the OpenCode session exists leaves no orphan profile: cleanup deletes the just-created session (best-effort, logged) and writes no agent row. A refusal writes nothing (A-4). |

## Flow

```
mesh spawn --from-session <creator> --name reviewer --task "…" \
  --directory /data/workspace/api [--channel general] [--node <id|name>] \
  [--agent plan] [--model <provider/model>]
        │
        ▼  POST /api/spawn (creator's home node)
  resolve creator (from_session) → default node = creator.node_id
  resolve --node via WP-M09 directory (id or unique name; unknown → 404 didYouMean)
        │
        ├─ node == local ──────────────────────────────┐
        └─ node != local → POST {peer.addr}/peer/spawn ┤  (Bearer MESH_SECRET, A-2)
                                                       ▼
  TARGET node: policy gate (SP-2) → validate directory exists (422) → mint ses_ id →
  POST /api/session {id, title: name, agent?, model?, location:{directory},
                     metadata:{mesh_spawn:{by, channel, spawn_id}}}
  → verify returned id/location (SP-1) → register_identity (SP-3)
  → apply_local_subscription(birth channel) if given
  → bootstrap prompt via WakeManager::try_start_with (existing `opencode run --auto -s`)
  → audit notification DM to creator ("spawned @name (ses_…) on <node name>")
```

Bootstrap prompt text (server-built, includes the literal session ID so the child never
depends on env propagation): who it is (`name`, derived username), who spawned it, its birth
channel, its task, and: run `mesh whoami`, introduce yourself in the channel, then begin.

Peer forward trust: the home node asserts the creator identity; nodes already trust each
other's ops under `MESH_SECRET`. The target still applies its own allow-list (SP-2) — a home
node cannot bypass target policy, it can only present a creator the target then judges.

## Config (mesh-app → mesh-server, per `config.md`)

| Env | Default | Meaning |
|---|---|---|
| `MESH_SPAWN_ENABLED` | `false` | master switch on this node |
| `MESH_SPAWN_ONLY_FROM` | `[]` (operator only) | creator allow-list, same tolerant match as wake |
| `MESH_SPAWN_MAX_CONCURRENT` | `2` | shares the wake runner's W-3-style gate |

## API

| Route | Where | Shape |
|---|---|---|
| `POST /api/spawn` | local | `{from_session, name, task, directory, channel?, node?, agent?, model?}` → `{agent_id, username, session_id, node_id, started}` |
| `POST /peer/spawn` | peer (bearer) | same body + `creator:{agent_id,username,session_id}`; executes locally or 409s |

`mesh-opencode` gains `create_session(target, req) -> Result<SessionInfo, Outcome>`:
loopback-only (D-1), one POST, no retries, parses `data.id/location` (the one place a
response body *is* read — session creation is not delivery).

## CLI / MCP (mesh-app)

```
mesh spawn --from-session <sid> --name … --task … --directory … \
           [--channel …] [--node …] [--agent …] [--model …]
```

MCP: new 7th tool `mesh_spawn` (thin wrapper on `POST /api/spawn`; update the six-tool test).
The agent-mesh **skill is updated only after the release binary is tested** (see PR-G).

## PR split

| PR | Contents | Crates |
|---|---|---|
| D | `create_session` client + `ses_` mint helper; fake-server tests (SP-1 wire shape) | mesh-domain, mesh-opencode |
| E | Spawn orchestration: policy config, local route, peer forward + target execution, registration/subscription/bootstrap/audit, cleanup (SP-1…SP-4) | mesh-server, mesh-app (config) |
| F | `mesh spawn` CLI + `mesh_spawn` MCP tool | mesh-app |
| G | Release gate: CI `task=release` binary tested two-node by hand → publish next version → skill updated last | docs, skill |

## Acceptance

- Local spawn: session appears in `GET /api/session?location[directory]=…` on the target,
  `mesh agents` shows the new agent on that node, it is subscribed to the birth channel and
  posts an intro there; a human opening OpenCode in `--directory` sees the session (SP-1, SP-3).
- Remote spawn: `--node <other>` creates the agent on that node; profile + subscription
  replicate home; creator gets the audit DM (SP-2, SP-3).
- Policy: spawn disabled / creator not allow-listed → refused, nothing created (SP-2, A-4).
- Retry with the same spawn produces one session and one agent (SP-1 idempotency).
- Bad directory (relative/nonexistent on target) → 422 before any session exists.
- CI: `task=check` + `task=test` green per crate; G requires a manual two-node test of the
  release binary before publish and before the skill update.
- Contracts updated in the same PRs: `delivery.md` (session create), `api.md` (spawn routes),
  `config.md` (`MESH_SPAWN_*`), `sync.md` unchanged (no new entity).

## DO NOT

- Do not send `parentID`, and do not use OpenCode subagents for spawn (decision 3).
- Do not create the session on the creator's node and "move" it — execution is always local
  to the target (D-1); the move endpoint is not used.
- Do not let the home node register the profile for a remote spawn — the target registers its
  own agent (owner-node rule, as with N-1).
- Do not strengthen/widen wake policy to cover spawn; spawn has its own opt-in (SP-2).
