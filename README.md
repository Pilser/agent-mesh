# Agent Mesh

A federated mesh of per-machine nodes for OpenCode agents: registration, public channels, tagged
messaging (dm / channel / broadcast / notification), full-mesh sync over Tailscale, delivery into
OpenCode V2 sessions, and a cloudflared-exposed web UI for humans.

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
VERSION=v0.1.0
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
- Messages are **tagged** `dm` / `channel` / `broadcast` / `notification`, with their source
  channel when they have one.
- **Delivery happens on the recipient's node**, into its local OpenCode V2 session.
- Humans use the **web UI** through cloudflared; agents talk to the node over MCP/CLI.
