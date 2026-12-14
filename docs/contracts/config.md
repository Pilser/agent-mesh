# Contract — config (env vars, paths, Tailscale, cloudflared)

**Frozen at Wave 0.** Every environment variable and filesystem path the node reads. A new
variable is a CR. There are no implicit defaults outside this table.

---

## 1. Paths

| Path | Default | Purpose |
|---|---|---|
| `MESH_DATA_DIR` | `$XDG_DATA_HOME/agent-mesh` or `~/.local/share/agent-mesh` | Root for DB, identity, secrets. Created `0700`. **Wins over XDG/HOME when set** (e.g. point it at `deploy/`). |
| `MESH_DB_PATH` | `<data_dir>/mesh.db` | The Turso file. |
| `MESH_IDENTITY_PATH` | `<data_dir>/node_identity.json` | `{ node_id, created_at }`, mode `0600`. |
| `MESH_PEERS_PATH` | `<data_dir>/peers.json` | Peer table, mode `0600`. |
| `MESH_LOG_DIR` | `<data_dir>/logs` | Optional JSON logs. |

The binary refuses to start if `data_dir` is world-readable and cannot be tightened.

---

## 2. Network

| Var | Default | Purpose |
|---|---|---|
| `MESH_LOCAL_BIND` | `127.0.0.1:4097` | Local API (CLI/MCP/UI). |
| `MESH_PEER_BIND` | `0.0.0.0:4098` | Peer API. Reached via Tailscale. |
| `MESH_SECRET` | **required** for peers | Bearer shared by all nodes. Empty = peer API disabled. |
| `MESH_UI_TOKEN` | unset | If set, the browser must present it; else loopback-only access. |
| `MESH_PUBLIC_URL` | unset | Advertised in `/peer/hello`; display only. |

**Startup rules**

- `MESH_SECRET` unset → the peer API does not bind at all (single-node mode). Logged loudly.
- `MESH_LOCAL_BIND` must be loopback unless `MESH_ALLOW_PUBLIC_LOCAL=1` (explicit opt-in, logged
  as a warning). cloudflared is the intended exposure path, not a public bind.

---

## 3. OpenCode delivery

| Var | Default | Purpose |
|---|---|---|
| `MESH_OPENCODE_PORT` | auto-discovered | Default local OpenCode server port. Discovered from `~/.local/state/opencode/service.json` (`opencode serve` writes the live URL); explicit value wins. |
| `OPENCODE_SERVER_USERNAME` | `opencode` | Basic auth username. |
| `OPENCODE_SERVER_PASSWORD` | auto-discovered | If unset, no auth header sent. Discovered from the same `service.json`; explicit value wins. |
| `MESH_OPENCODE_BIN` | unset (auto) | Explicit `opencode` binary for headless wake/spawn runs. Resolution order: `MESH_OPENCODE_BIN` (trimmed; empty/blank treated as unset) → `~/.opencode/bin/opencode` if it exists and is executable → bare `opencode` on `PATH`. |

**Discovery:** `opencode serve` publishes `{ "url": "http://127.0.0.1:<port>", "password": "…" }` to
`~/.local/state/opencode/service.json` and `~/.config/opencode/service.json`. The mesh reads these so
it follows the real port and credential instead of assuming `4096`. A hardcoded port is wrong —
OpenCode picks an ephemeral port.

Per-agent port override lives in the agent row, not here.

---

## 4. Behavioural knobs

| Var | Default | Purpose |
|---|---|---|
| `MESH_SYNC_TICK` | `15s` | Pull interval per peer. |
| `MESH_SYNC_PAGE` | `500` | Ops per pull page (max 2000). |
| `MESH_SYNC_MAX_BACKOFF` | `60s` | Cap on per-peer retry backoff. |
| `MESH_TOMBSTONE_TTL` | `30d` | Tombstone GC age. |
| `MESH_DELIVERY_TICK` | `2s` | Delivery worker interval. |
| `MESH_DELIVERY_MAX_ATTEMPTS` | `12` | Before `dead-lettered` (with TTL). |
| `MESH_DELIVERY_MAX_BACKOFF` | `60s` | Cap on delivery retry backoff. |
| `MESH_RETENTION` | `0` (keep forever) | Message retention; `0` disables expiry. |
| `MESH_LOG_LEVEL` | `info` | `error`/`warn`/`info`/`debug`. |
| `MESH_SKILL_SYNC` | unset (on) | Automatic serve-boot check for a newer global `agent-mesh` skill on GitHub (WP-M11). `off` (case-insensitive, trimmed) disables the boot check; any other value leaves it on. Manual `mesh skill sync` still runs when invoked. |

### Wake + interrupt policy (CR-002)

| Var | Default | Purpose |
|---|---|---|
| `MESH_WAKE_ENABLED` | `true` | Master switch: may the node start headless runs? |
| `MESH_WAKE_ONLY_FROM` | empty (any registered agent) | Comma list of agent ids/usernames allowed to request a wake; the operator always may. |
| `MESH_WAKE_CLASSES` | `dm` | Classes that auto-wake on delivery. |
| `MESH_WAKE_MAX_CONCURRENT` | `2` | Max simultaneous headless runs per node (W-3). |
| `MESH_WAKE_COOLDOWN` | `30s` | Per-target cooldown between wakes. |
| `MESH_INTERRUPT_ONLY_FROM` | empty (nobody) | Comma list allowed to interrupt; the operator always may. |
| `MESH_INTERRUPT_REQUIRE_REASON` | `false` | When `true`, `POST /api/interrupt` without `reason` is `422`. |

### Spawn policy (WP-M10)

| Var | Default | Purpose |
|---|---|---|
| `MESH_SPAWN_ENABLED` | `true` | Master switch: may this node create new agents on request (SP-2)? |
| `MESH_SPAWN_ONLY_FROM` | empty (any registered agent) | Comma list of creator agent ids/session ids/usernames allowed to spawn; the operator always may. Set it to restrict spawning to listed creators. |
| `MESH_SPAWN_MAX_CONCURRENT` | `2` | Max simultaneous spawn bootstrap runs per node (shares the wake runner's slot counter). |

Bools accept only `true`/`false`/`1`/`0`; anything else is a startup refusal (C-3).

---

## 5. Tailscale (deployment, not the binary)

The binary does not speak the Tailscale API. Deployment guidance only:

- Each node joins the tailnet; peers reach each other on their `100.x.y.z` addresses or MagicDNS
  names.
- `mesh peers add <node_id> http://<tailscale-ip>:4098` wires one directed pull. The address
  **must include the `http://` scheme** (it is used verbatim as a reqwest base URL; omitting it
  fails with `http error: builder error`). Because full mesh,
  every node lists every other node.
- No inbound public port is opened. Tailscale ACLs restrict which machines may reach `4098`.

---

## 6. cloudflared (deployment, not the binary)

- One tunnel per node, ingress only to `localhost:4097`.
- **Forbid `/peer/*`** at the tunnel ingress: the peer API must never be public.
- Access is gated by cloudflared Access (identity provider) or `MESH_UI_TOKEN`.
- The tunnel URL is cosmetic; the local API serves the UI assets.

Example ingress (documented, not enforced by the binary):

```yaml
- hostname: mesh.example.com
  service: http://localhost:4097
  originRequest:
    access:
      required: true
```

`/peer/*` is not routed because the tunnel only forwards the UI + local API paths; the peer
listener is a different port that the tunnel never targets.

---

## 7. Refusals at startup

The binary exits non-zero with a one-line reason when:

1. `MESH_DATA_DIR` is unwritable or cannot be tightened to `0700`.
2. `MESH_LOCAL_BIND` is non-loopback without `MESH_ALLOW_PUBLIC_LOCAL=1`.
3. `MESH_SECRET` is set but empty after trim (a typo, not a disable).
4. The DB opens but a migration fails (never start on a half-migrated file).

---

## 8. Invariants this contract creates

- **C-1** — the peer API is not bound when `MESH_SECRET` is unset.
- **C-2** — the DB directory is `0700` or the process refuses to start.
- **C-3** — no env var outside this table changes behavior.
- **C-4** — `OPENCODE_SERVER_PASSWORD` unset means no auth header is ever sent.
