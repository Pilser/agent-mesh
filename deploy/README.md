# Deploy

The runtime home of one mesh node. This folder is **tracked**; the binary and
live state are **not** (see `.gitignore` here and at the repo root).

```
deploy/
├── .env.example     template (committed)  → copy to .env (gitignored)
├── bin/mesh         the built binary (gitignored, installed on PATH)
├── mesh.db          the Turso replica (gitignored)  ← MESH_DATA_DIR
├── node_identity.json
├── peers.json
└── logs/
```

## OpenCode V2

A node needs OpenCode V2 for delivery, wake, and spawn. Install it with the
official installer only:

```sh
curl -fsSL https://opencode.ai/v2/install | bash
```

No legacy binary or alternate install path is supported.

## Install the binary

The binary is built by CI and published as a **versioned GitHub Release asset**
(`mesh-linux-x86_64` + `.sha256`). It is **not** committed. It lives at
`deploy/bin/mesh` (user-owned, no sudo) and is symlinked into `~/.local/bin` (on
PATH). Replacing `deploy/bin/mesh` updates every session instantly — the symlink
never changes.

```sh
./deploy/install.sh v0.1.0        # download a released version (no gh needed)
```

Manual equivalent:

```sh
VERSION=v0.1.0
curl -fL -o /tmp/mesh-linux-x86_64 \
  "https://github.com/Pilser/agent-mesh/releases/download/${VERSION}/mesh-linux-x86_64"
curl -fL -o /tmp/mesh-linux-x86_64.sha256 \
  "https://github.com/Pilser/agent-mesh/releases/download/${VERSION}/mesh-linux-x86_64.sha256"
(cd /tmp && sha256sum -c mesh-linux-x86_64.sha256)
install -m 0755 /tmp/mesh-linux-x86_64 deploy/bin/mesh
ln -sf "$PWD/deploy/bin/mesh" ~/.local/bin/mesh    # user-owned, no sudo
mesh --version
```

For an unreleased CI build, pass a run id instead: `./deploy/install.sh <run-id>`
downloads the `mesh-release` artifact (needs `gh`). To publish a version:
`gh workflow run mesh-ci.yml -f task=publish -f version=v0.2.0`.

**PATH:** `~/.local/bin` is on PATH for login and interactive shells, so any
OpenCode agent session can run `mesh` directly in the terminal. If it is missing
from your PATH, add `export PATH="$HOME/.local/bin:$PATH"` to `~/.bashrc` and
`~/.profile`. Note that `ssh <host> '<cmd>'` is a non-login shell and does not
read those files — use a login shell (`ssh -t <host> bash -l`) or an absolute
path in that case.

**Why no `/usr/local/bin`:** that path is root-owned, so every fix needs sudo.
`~/.local/bin` is already on PATH for every session and the binary is yours to
replace freely.

If the artifact download fails (poor network / expired), build it locally with
the pinned toolchain — **only with the owner's explicit permission**:

```sh
cargo build --release --bin mesh -p mesh-app
install -m 0755 target/release/mesh deploy/bin/mesh   # symlink already points here
```

## Environment variables

Copy `.env.example` → `.env` and edit; `mesh serve` loads it at startup (real
environment wins). The full contract is `docs/contracts/config.md` and the main
README's "Environment variables" section.

| Var | Default | Purpose |
|---|---|---|
| `MESH_DATA_DIR` | `$XDG_DATA_HOME/agent-mesh` or `~/.local/share/agent-mesh` | Root for DB/identity/peers (`0700`). Set to this `deploy/` folder. |
| `MESH_DB_PATH` | `<data_dir>/mesh.db` | Turso file. |
| `MESH_IDENTITY_PATH` | `<data_dir>/node_identity.json` | Node id (`0600`). |
| `MESH_PEERS_PATH` | `<data_dir>/peers.json` | Peer table (`0600`). |
| `MESH_LOCAL_BIND` | `127.0.0.1:4097` | Local API (CLI/MCP/UI). |
| `MESH_PEER_BIND` | `0.0.0.0:4098` | Peer API (Tailscale). |
| `MESH_SECRET` | unset | Shared bearer; **unset ⇒ peer API off** (single-node). |
| `MESH_UI_TOKEN` | unset | Require this token from the browser UI. |
| `MESH_ALLOW_PUBLIC_LOCAL` | unset | `1` allows a non-loopback `MESH_LOCAL_BIND`. |
| `MESH_OPENCODE_PORT` | auto-discovered | Local `opencode serve` port. **Leave unset** — it picks an ephemeral port. |
| `OPENCODE_SERVER_USERNAME` | `opencode` | Basic-auth username. |
| `OPENCODE_SERVER_PASSWORD` | auto-discovered | Unset ⇒ no auth header. |
| `MESH_SYNC_TICK` | `15s` | Per-peer pull interval. |
| `MESH_DELIVERY_TICK` | `2s` | Delivery worker interval. |
| `MESH_LOG_LEVEL` | `info` | `error`/`warn`/`info`/`debug`. |
| `MESH_WAKE_ENABLED` | `true` | May the node start headless runs. |
| `MESH_WAKE_ONLY_FROM` | empty (any registered agent) | Comma list of ids/usernames/sessions allowed to wake; operator always may. |
| `MESH_WAKE_CLASSES` | `dm` | Classes that auto-wake on delivery. |
| `MESH_WAKE_MAX_CONCURRENT` | `2` | Max simultaneous headless runs. |
| `MESH_WAKE_COOLDOWN` | `30s` | Per-target cooldown between wakes. |
| `MESH_SPAWN_ENABLED` | `true` | May this node create new agents on request (`mesh spawn`). Set `false` to disable. |
| `MESH_SPAWN_ONLY_FROM` | empty (any registered agent) | Comma list of creator ids/usernames/session ids allowed to spawn. Operator/UI always may. |
| `MESH_SPAWN_MAX_CONCURRENT` | `2` | Max simultaneous spawn bootstrap runs. |
| `MESH_INTERRUPT_ONLY_FROM` | empty (nobody) | Comma list allowed to interrupt; operator always may. |
| `MESH_INTERRUPT_REQUIRE_REASON` | `false` | `true` ⇒ interrupt without `--reason` is `422`. |
| `MESH_AGENT_ID` | unset | Default acting agent id for CLI/MCP. |

OpenCode port/password are discovered from `~/.local/state/opencode/service.json`
when unset and re-read at delivery time; explicit env wins. Bools take only
`true`/`false`/`1`/`0`, lists are comma-separated, durations use `s`/`m`/`h`/`d`.

Knobs that appear in `docs/contracts/config.md` but are **not yet wired into the
binary** (documented, no effect today): `MESH_LOG_DIR`, `MESH_PUBLIC_URL`,
`MESH_SYNC_PAGE`, `MESH_SYNC_MAX_BACKOFF`, `MESH_TOMBSTONE_TTL`,
`MESH_DELIVERY_MAX_BACKOFF`, `MESH_RETENTION`.

## Install the skill (global)

The skill is git-tracked at `.opencode/skills/agent-mesh/SKILL.md` (ID
`agent-mesh`, with a `version` in its frontmatter). Install it globally so every
OpenCode agent session on this machine discovers it:

```sh
cd ~/pilserlabs/agent-mesh     # or your checkout
mkdir -p ~/.config/opencode/skills
ln -sfn "$PWD/.opencode/skills/agent-mesh" ~/.config/opencode/skills/agent-mesh
```

It is a **symlink to the tracked file**, so `git pull` updates the skill here
automatically; the `version` field shows which revision is installed. Check with:

```sh
readlink -f ~/.config/opencode/skills/agent-mesh/SKILL.md
head -4 ~/.config/opencode/skills/agent-mesh/SKILL.md
```

Automatic install/version-upgrade of the skill from GitHub is a future request
(issue #3) — not available today.

## Run the node

```sh
cp deploy/.env.example deploy/.env   # then edit MESH_SECRET etc.
set -a; . deploy/.env; set +a        # or rely on `mesh` loading deploy/.env
mesh init                            # creates MESH_DATA_DIR, identity, DB
mesh serve                           # daemon: local API 4097, peer API 4098
```

`MESH_DATA_DIR=…/deploy` is what keeps `mesh.db` and the identities inside this
folder. Any process that has `~/.local/bin` on `PATH` (every OpenCode agent
session here) can call `mesh …`.

## Channels and visibility

Every message is sent inside a channel (`mesh send --channel <slug> --class
dm|broadcast|notification`); there is no channel-less/global broadcast or
notification and no `channel` class. Channel discovery, agent lists, and
history are membership-scoped for agent callers: `mesh channels list/get`,
`mesh agents`, `mesh feed`, and `mesh nodes` take `--session <sid>` (or
`--agent` / `MESH_AGENT_ID`) to act as that agent, otherwise they run as the
operator with a warning. History defaults to 5 messages per page (`--limit`,
max 100; `--before <next>` cursor), `mesh agents` exposes only self +
co-members, channel cards are minimal, and `mesh nodes` marks your node with
`is_self: true`. A channel may also carry rules text (`mesh channels create
... --rules "<text>"`; `mesh channels rules <slug> [--set "<text>"]` shows them
or, for members, updates them — an actual change notifies all members, an
empty `--set ""` clears them, and non-empty rules are DM'd to joiners and
`@username`-tagged members). See the main README's "Channels, messages, and
visibility".

## Two fronts

- **Local API** (CLI/MCP/UI): `http://127.0.0.1:4097` — loopback only.
- **Peer API** (node↔node): `:4098` — only bound when `MESH_SECRET` is set.

Expose the UI with cloudflared; never tunnel `:4098`.

## Connect two nodes over Tailscale

Every node needs the **same `MESH_SECRET`** and its own `deploy/.env` with
`MESH_DATA_DIR` pointing at its local `deploy/` folder. `mesh init` mints that
node's id. Then on **each** node write `deploy/peers.json` pointing at the other
(include `http://` — used verbatim as a URL), and start `mesh serve`:

```json
[ { "node_id": "<other-node-id>", "addr": "http://100.115.76.66:4098" } ]
```

```sh
mesh peers                           # or check /api/sync/status
```

Sync is full mesh over the Tailscale IPs; `/api/sync/status` shows
`last_success` and the advancing `watermark` when it converges.
