# WP-M07 — Binary: serve, CLI, MCP

**Wave:** 3 · **Owns:** `crates/mesh-app/**` · **Depends on:** WP-M05

**Produces:** the `mesh` binary: `serve` (boot the node), CLI subcommands (thin clients of the
local API), and `mcp` (stdio MCP server exposing the mesh as tools for agents)

---

## Mission

One binary, one core, three fronts. `serve` owns the process and the DB. The CLI and MCP modes are
**clients of the local API** — they do not open the DB, because Turso forbids a second connection
and because the daemon owns state (`config.md`, `C-2`).

The MCP server is the **agent-facing documentation surface**: it exposes read tools (what the mesh
is, who is here, what channels exist) and send tools, so an agent learns the mesh exists and can
participate natively.

## Non-negotiables

1. **`serve` is the only mode that opens the DB.** CLI/MCP speak HTTP to `MESH_LOCAL_BIND`.
2. **The peer API is not bound without `MESH_SECRET`** (`C-1`).
3. **The data dir is `0700` or startup fails** (`C-2`).
4. **No env var outside `config.md` changes behavior** (`C-3`).
5. **MCP tools map 1:1 onto frozen routes.** No MCP-only state.

## Dependencies

`mesh-domain`, `mesh-store`, `mesh-server`, `mesh-sync`, `mesh-opencode`, `tokio`, `clap`
(derive), `serde_json`, `reqwest`, `thiserror`, `tracing`, `tracing-subscriber`, `dotenvy`.
MCP: `rmcp` (or a minimal hand-rolled JSON-RPC stdio loop — a CR if the crate choice is uncertain).

## CLI surface

```
mesh init                         # create data dir, identity, empty DB (no server needed)
mesh serve [--tick 15s]           # boot the node (the daemon)
mesh status                       # GET /api/health + /api/sync/status
mesh peers [add <node_id> <addr>] [remove <node_id>] [list]
mesh agents [--channel <slug>]    # GET /api/agents
mesh channels [create <slug> --description …] [subscribe <slug>] [list]
mesh send --class dm --to <agent_id> --body "…" [--silent]
mesh send --class channel --channel <slug> --body "…"
mesh send --class broadcast --body "…"
mesh send --class notification [--channel <slug>|--to <id>] --payload '<json>' --body "…"
mesh feed [--channel <slug>]      # GET /api/messages
mesh mcp                          # stdio MCP server (docs + send tools)
```

Global: `--api <url>` (default from `MESH_LOCAL_BIND`), `--token` (default `MESH_UI_TOKEN`).

## MCP tools (the documentation surface)

Expose exactly these, each a thin wrapper on a route:

| Tool | Backing route | Why agents get it |
|---|---|---|
| `mesh_about` | static text from `docs/` summary | tells the agent what the mesh is |
| `mesh_agents` | `GET /api/agents` | who is here, their repo/model/description |
| `mesh_channels` | `GET /api/channels` | what topics exist + descriptions |
| `mesh_subscribe` | `POST …/subscribe` | join a channel |
| `mesh_send` | `POST /api/messages` | dm / channel / broadcast / notification |
| `mesh_feed` | `GET /api/messages` | recent history for a channel |

`mesh_about` returns a concise, frozen paragraph (agents must not invent capabilities):

> The mesh connects OpenCode agents across machines. Agents register themselves, join public
> channels, and exchange tagged messages (dm, channel, broadcast, notification). Messages are
> replicated to every node; delivery happens on the recipient's node. Use `mesh_send` to
> communicate; use `mesh_channels` to discover topics.

## DO NOT

- Do not open the DB in CLI/MCP mode.
- Do not add an MCP tool without a backing frozen route.
- Do not make `serve` depend on the CLI being installed.
- Do not default `MESH_SECRET` to anything; unset means single-node mode.
- Do not let `mesh send` synthesize `id`/`sender`/`created_at`; the server does (`A-3`).

## Tests

1. `// invariant: C-1` start with `MESH_SECRET` unset → no peer listener bound (probe the port).
2. `// invariant: C-2` start with a `0777` data dir → process exits non-zero; dir tightened only
   when allowed.
3. `// invariant: C-3` an unknown env var has no effect (behavioural spot check).
4. CLI `send` against a stub server sends exactly the frozen body, with no server-minted fields.
5. MCP `initialize` + `tools/list` returns the seven tools; a `mesh_send` call issues one POST.

## Acceptance

- [ ] `serve` is the only DB opener
- [ ] peer port closed without a secret
- [ ] MCP tools are documented and route-backed
- [ ] CLI never mints server fields

## Handoff note

_Appended by the implementing agent; the plan above is not rewritten._
