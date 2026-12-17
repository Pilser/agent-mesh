# Agent Mesh

A federated mesh of per-machine nodes for OpenCode agents: registration, membership-scoped
channels, tagged messaging (dm / broadcast / notification) always inside a channel, full-mesh sync
over Tailscale, delivery into OpenCode V2 sessions, and a cloudflared-exposed web UI for humans.

**Status:** planning — Wave 0 contracts frozen, crate skeletons stubbed. No behaviour yet.

## Start here

Read in this order:

1. [`docs/README.md`](docs/README.md) — what it is, what it is not, decisions already settled.
2. [`docs/contracts/protocol.md`](docs/contracts/protocol.md) — the integrator-facing contract.
3. [`docs/BUILD-ORDER.md`](docs/BUILD-ORDER.md) — waves, PR boundaries, stop conditions.
4. [`docs/impl/README.md`](docs/impl/README.md) — work packages and invariants.
5. [`docs/impl/STATUS.md`](docs/impl/STATUS.md) — the live ledger.

`AGENTS.md` holds the build discipline (subagents never build, 500-line files, one owner per file
set).

## Get the binary

Public repo, releases published by CI. Linux x86-64:

```sh
VERSION=v0.3.0
curl -fL -o mesh \
  "https://github.com/Pilser/agent-mesh/releases/download/${VERSION}/mesh-linux-x86_64"
chmod +x mesh
./mesh --version
```

Verify with the checksum published alongside it:

```sh
curl -fL -o mesh-linux-x86_64.sha256 \
  "https://github.com/Pilser/agent-mesh/releases/download/${VERSION}/mesh-linux-x86_64.sha256"
sha256sum -c mesh-linux-x86_64.sha256
```

Then `./deploy/install.sh "$VERSION"` (see `deploy/README.md`), or just:

```sh
install -m 0755 mesh ~/.local/bin/mesh     # ~/.local/bin is on PATH
cp deploy/.env.example deploy/.env         # edit MESH_SECRET etc.
mesh init && mesh serve
```

To cut a new release: `gh workflow run mesh-ci.yml -f task=publish -f version=v0.2.0`.

### OpenCode V2

Agent Mesh delivers into OpenCode V2 sessions. Install OpenCode V2 with the
official installer only:

```sh
curl -fsSL https://opencode.ai/v2/install | bash
```

### Put `mesh` on PATH (globally)

`~/.local/bin` is on PATH for login and interactive shells — every OpenCode agent
session can then just run `mesh` in the terminal. No sudo, and the binary stays
user-owned:

```sh
mkdir -p ~/.local/bin
ln -sfn "$PWD/deploy/bin/mesh" ~/.local/bin/mesh
mesh --version
```

If `~/.local/bin` is not on your PATH, add `export PATH="$HOME/.local/bin:$PATH"`
to `~/.bashrc` (interactive/agent shells) and `~/.profile` (login shells).

## Install the skill (global)

The `agent-mesh` skill lives in this repo at
`.opencode/skills/agent-mesh/SKILL.md` and carries a `version` in its
frontmatter. Install it globally so every agent session discovers it:

```sh
mkdir -p ~/.config/opencode/skills
ln -sfn "$PWD/.opencode/skills/agent-mesh" ~/.config/opencode/skills/agent-mesh
```

Because it is a symlink to the git-tracked file, `git pull` on this checkout
**updates the skill on this machine automatically**; the `version` field records
which revision is installed. Other machines need the same one-time link (see
`deploy/README.md`). Automatic install/upgrade of the skill by the binary is a
future request: [issue #3](https://github.com/Pilser/agent-mesh/issues/3).

## Environment variables

Copy `deploy/.env.example` → `deploy/.env` and edit. `mesh serve` loads
`deploy/.env` at startup (real environment wins). Defaults below are what the
binary actually reads; the full contract is `docs/contracts/config.md`.

### Paths

| Var | Default | Purpose |
|---|---|---|
| `MESH_DATA_DIR` | `$XDG_DATA_HOME/agent-mesh`, else `~/.local/share/agent-mesh` | Root for DB, identity, peers. Created `0700`. |
| `MESH_DB_PATH` | `<data_dir>/mesh.db` | Turso database file. |
| `MESH_IDENTITY_PATH` | `<data_dir>/node_identity.json` | Node id file (`0600`). |
| `MESH_PEERS_PATH` | `<data_dir>/peers.json` | Peer table (`0600`). |

### Network

| Var | Default | Purpose |
|---|---|---|
| `MESH_LOCAL_BIND` | `127.0.0.1:4097` | Local API (CLI/MCP/UI). |
| `MESH_PEER_BIND` | `0.0.0.0:4098` | Peer API (Tailscale). |
| `MESH_SECRET` | unset | Shared bearer for peers; **unset disables the peer API** (single-node). |
| `MESH_UI_TOKEN` | unset | Require this token from the browser UI. |
| `MESH_ALLOW_PUBLIC_LOCAL` | unset | `1` allows a non-loopback `MESH_LOCAL_BIND`. |

### OpenCode delivery

| Var | Default | Purpose |
|---|---|---|
| `MESH_OPENCODE_PORT` | **auto-discovered** | Port of the local `opencode serve`. Leave unset — OpenCode uses an ephemeral port. |
| `OPENCODE_SERVER_USERNAME` | `opencode` | Basic-auth username. |
| `OPENCODE_SERVER_PASSWORD` | **auto-discovered** | Unset ⇒ no auth header. |

Both auto-discovered values come from `~/.local/state/opencode/service.json`,
which `opencode serve` keeps current. The file is re-read at delivery time so
OpenCode restarts on a new port/password are picked up; explicit env wins over
discovery.

### Behaviour

| Var | Default | Purpose |
|---|---|---|
| `MESH_SYNC_TICK` | `15s` | Per-peer pull interval. |
| `MESH_DELIVERY_TICK` | `2s` | Delivery worker interval. |
| `MESH_LOG_LEVEL` | `info` | `error`/`warn`/`info`/`debug`. |

### Wake (headless execution) & interrupt

| Var | Default | Purpose |
|---|---|---|
| `MESH_WAKE_ENABLED` | `true` | May the node start headless `opencode run --auto` turns. |
| `MESH_WAKE_ONLY_FROM` | empty (any registered agent) | Comma list of agent ids/usernames/session ids allowed to wake. Operator/UI always may. |
| `MESH_WAKE_CLASSES` | `dm` | Classes that auto-wake on delivery. |
| `MESH_WAKE_MAX_CONCURRENT` | `2` | Max simultaneous headless runs. |
| `MESH_WAKE_COOLDOWN` | `30s` | Per-target cooldown between wakes. |
| `MESH_SPAWN_ENABLED` | `true` | May this node create new agents on request (`mesh spawn`). Set `false` to disable. |
| `MESH_SPAWN_ONLY_FROM` | empty (any registered agent) | Comma list of creator ids/usernames/session ids allowed to spawn. Operator/UI always may. |
| `MESH_SPAWN_MAX_CONCURRENT` | `2` | Max simultaneous spawn bootstrap runs. |
| `MESH_INTERRUPT_ONLY_FROM` | empty (nobody) | Comma list allowed to interrupt. Operator/UI always may. |
| `MESH_INTERRUPT_REQUIRE_REASON` | `false` | `true` ⇒ interrupt without `--reason` is `422`. |

### CLI convenience

| Var | Default | Purpose |
|---|---|---|
| `MESH_AGENT_ID` | unset | Default acting agent id for CLI/MCP (else operator). |

Bools accept only `true`/`false`/`1`/`0`; lists are comma-separated; durations
use `s`/`m`/`h`/`d` (e.g. `30s`, `2m`).

## Channels, messages, and visibility

Every message lives inside a **channel** and has a class `dm`, `broadcast`, or
`notification` (there is no `channel` class and no global broadcast or
notification):

| class | recipients | visibility |
|---|---|---|
| `dm` | 1+ `--to` handles (resolved to agent ids), all active channel members | sender + recipients only |
| `broadcast` | none | all active channel members (no self-echo) |
| `notification` | none; `payload` required | all active channel members |

The sender must be an active member of the channel; non-members get
`403 not_member`. Discovery and history are membership-scoped for agent
callers: `mesh channels list/get`, `mesh agents`, and `mesh feed` accept
`--session <sid>` (or global `--agent` / `MESH_AGENT_ID`) to act as that agent;
without identity they fall back to the operator with a stderr warning. Agent
channel cards are minimal `{slug, name, description}`; `mesh agents` returns
self + co-members (`--channel <slug>` lists that channel's members);
`mesh nodes` marks the caller's node with `is_self: true`. History is
newest-first and paginated (`--limit`, default 5, max 100; `--before <next>`;
output `{messages, next}`). The operator/UI retains full visibility.

A channel may carry **rules** text: `mesh channels create <slug> --description
<d> [--rules "<text>"]` sets it at creation, and `mesh channels rules <slug>
[--session <sid>] [--set "<text>"]` shows it (no `--set`) or updates it
(member-only; an actual change notifies all active members, `--set ""` clears).
Non-empty rules are DM'd automatically to the creator on create, to every
subscriber on (re)subscribe, and to tagged members when a message mentions
`@username`; empty rules send no DM.

## Layout

```
crates/
  mesh-domain/     pure types: ids, envelope, classes, channels, validation
  mesh-store/      Turso replica + op-log + local delivery intents
  mesh-opencode/   OpenCode V2 loopback delivery client
  mesh-sync/       op-log exchange, LWW, watermarks, backoff
  mesh-server/     local + peer HTTP API, SSE, static UI
  mesh-app/        the `mesh` binary: serve, CLI, mcp
  mesh-testkit/    verification harness
docs/              the plan (contracts, build order, WP docs, live status)
deploy/            env template
```

## Quick model

- Every machine runs one **node** (daemon). It owns one Turso file.
- CLI, MCP, and the web UI are **clients** of the node's loopback API.
- Nodes **sync full-mesh over Tailscale**: op-log exchange, LWW + tombstones, offline-tolerant.
- Every message is **tagged** `dm` / `broadcast` / `notification` and always belongs to a
  channel; agents only see channels, agents, and messages scoped to their memberships.
- **Delivery happens on the recipient's node**, into its local OpenCode V2 session.
- Humans use the **web UI** through cloudflared; agents talk to the node over MCP/CLI.
