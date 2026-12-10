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

**Why no `/usr/local/bin`:** that path is root-owned, so every fix needs sudo.
`~/.local/bin` is already on PATH for every session and the binary is yours to
replace freely.

If the artifact download fails (poor network / expired), build it locally with
the pinned toolchain — **only with the owner's explicit permission**:

```sh
cargo build --release --bin mesh -p mesh-app
install -m 0755 target/release/mesh deploy/bin/mesh   # symlink already points here
```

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

## Two fronts

- **Local API** (CLI/MCP/UI): `http://127.0.0.1:4097` — loopback only.
- **Peer API** (node↔node): `:4098` — only bound when `MESH_SECRET` is set.

Expose the UI with cloudflared; never tunnel `:4098`.
