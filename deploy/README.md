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

The binary is built by CI and published as the `mesh-release` artifact. It is
**not** committed.

```sh
# from the repo root, after a green `task=release` or `task=all` run:
gh run download <run-id> -n mesh-release -D /tmp/mesh-rel
install -m 0755 /tmp/mesh-rel/mesh deploy/bin/mesh
ln -sf "$PWD/deploy/bin/mesh" ~/.local/bin/mesh   # ~/.local/bin is on PATH
mesh --version
```

If the artifact download fails (poor network / expired), build it locally with
the pinned toolchain — **only with the owner's explicit permission**:

```sh
cargo build --release --bin mesh -p mesh-app
install -m 0755 target/release/mesh deploy/bin/mesh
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
