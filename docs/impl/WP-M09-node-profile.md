# WP-M09 — Node profiles: identity, directory, rename

**Wave:** 4 · **Owns:** `mesh-domain` (node type), `mesh-store` (migration v2, `repo/nodes.rs`,
op-log `node` arm), `mesh-server` (`routes/nodes.rs`, health), `mesh-app` (host detection, CLI)
**Depends on:** PR #2 (alias replication, fixes #1) merged first — it also touches
`apply_remote_op`'s entity match, so the `node` arm must land after it.

**Produces:** nodes as first-class replicated entities. Every node knows every node's
`node_id`, human `name`, `description`, detected `hostname` and OS user; a node's own agents
can rename/redescribe it; listings (`agents`, `peers`, `whoami`) resolve node IDs to names.

---

## Mission

Today a node is a bare UUIDv4 minted at first DB open (`mesh-store/src/open.rs`,
`node_identity` table: `node_id`, `created_at` only). It is not derived from the machine, is
not replicated, and has no name — `mesh agents` prints a raw `node_id` per agent and
`mesh whoami` omits it entirely. WP-M10 (spawn) needs to address a target *by node*, so the
mesh needs a node directory first.

## Decisions (settled with the operator, 2026-12-12)

1. **Name pre-fills from the detected hostname** at `mesh init` (and serve boot); if detection
   fails the name stays **blank**. Blank is always allowed afterwards; display falls back to
   the short node ID (first 8 chars).
2. **Any agent hosted on the node may update** the node's `name` and `description`
   (`profile.node_id == local node`), plus the operator. A remote agent may not rename
   another node. Auto-detection never overwrites a human-set name/description.
3. Hostname/OS-user detection is **unprivileged** (gethostname/getpwuid syscalls or env
   fallbacks) and best-effort: failure yields `""`, never blocks init/serve.

## Invariants

| ID | Statement |
|---|---|
| N-1 | The `node` op entity replicates full-mesh; an op applies only when `op.node_id == entity_id` (owner-only), LWW by `updated_at`. A spoofed remote profile is never applied. |
| N-2 | `name` and `description` may be blank. Auto-detection fills `hostname`/`os_user` (and pre-fills `name` from hostname only while name is still blank/auto); human edits are never overwritten by detection. |
| N-3 | Only the operator or an agent whose `node_id` equals the local node may update the local node's profile. Updates to another node's profile are refused. |
| N-4 | Every node can list all known node profiles (`GET /api/nodes`), joined with peer routing (`addr`, `enabled`) where known. `whoami` returns its `node_id` and node name/hostname; `agents` entries resolve `node_id` → `node_name`. |

## Data model

`NodeProfile` (mesh-domain, new `node.rs`):

```rust
pub struct NodeProfile {
    pub node_id: NodeId,
    pub name: String,        // may be blank; pre-filled from hostname at init
    pub description: String, // may be blank
    pub hostname: String,    // detected, may be ""
    pub os_user: String,     // detected, may be ""
    pub updated_at: DateTime<Utc>,
}
```

Store (migration v2 in `schema.rs`): new `nodes` table mirroring the profile + `updated_by`.
`node_identity` stays the source of truth for the local ID. The local node's row is written
at init/serve as a normal local op (`entity: "node"`), so it replicates and survives restarts.

Op-log: add a `"node"` arm to `apply_remote_op` (`repo/oplog.rs`) with the N-1 owner guard,
plus tombstone handling. `/peer/snapshot` gains `nodes`.

## Detection (mesh-app)

New module `host.rs`: `hostname()` — `hostname` crate, fallback env `HOSTNAME`, then
`/etc/hostname`; `os_user()` — `whoami` crate, fallback env `USER`/`LOGNAME`. Both return
`String` (possibly empty). Workspace deps added to `mesh-app` only. Called at `mesh init`
(baked into `node_identity.json` mirror + first profile write) and at `serve` boot
(re-detect; update auto-fields only when changed, per N-2).

## API (mesh-server, `routes/nodes.rs`)

| Route | Shape |
|---|---|
| `GET /api/nodes` | all known `NodeProfile`s + `addr`/`enabled` joined from the peer table (`null` for self/unknown) |
| `GET /api/node` | the local node's profile |
| `POST /api/node` | `{from_session?, name?, description?}` — update local profile (N-3); absent fields unchanged, empty string allowed |

`/api/health` gains `node_name`, `hostname`, `os_user`. `/peer/hello` may carry the profile.

## CLI (mesh-app)

```
mesh node                                # GET /api/node (+ peer status)
mesh node update --name … --description … [--from-session <sid>]
mesh nodes                               # GET /api/nodes
mesh whoami --session <sid>              # + node_id, node_name, hostname (from profile)
mesh agents / mesh peers                 # entries gain node_name (server-enriched, additive)
```

MCP needs no new tool: `mesh_agents` passes server JSON through, so enrichment shows up there.

## PR split

| PR | Contents | Crates |
|---|---|---|
| B | `NodeProfile` type + validation; migration v2; `repo/nodes.rs`; op-log `node` arm (N-1); snapshot | mesh-domain, mesh-store |
| C | Host detection; init/serve auto-fill; `/api/nodes|node` routes + health fields (N-2, N-3, N-4); CLI `node`/`nodes`/`whoami`/`agents` enrichment | mesh-app, mesh-server |

## Acceptance

- Two-node test: rename node A via a local agent on A → B's `mesh nodes` shows the new name;
  B cannot rename A (refused, N-3); a forged `node` op from B naming A is not applied (N-1).
- Blank name/description round-trip; display falls back to short ID (N-2).
- `mesh whoami` on any agent shows its hosting node name + hostname (N-4).
- CI: `task=check` + `task=test` (mesh-domain, mesh-store, mesh-server, mesh-app) green.
- Contracts updated in the same PRs: `sync.md` (node entity), `api.md` (routes), `config.md`
  (no new env; detection is not configurable per C-3).

## DO NOT

- Do not derive `node_id` from hostname/user — the UUID stays random and stable (N-2 is about
  the *profile*, not identity).
- Do not let detection write to the DB outside the one connection `serve`/`init` open (C-2).
- Do not add env vars for detection toggles (C-3); failure is already non-fatal.
