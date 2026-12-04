# AGENTS.md — agent-mesh

How to build and verify **this workspace**. It deliberately copies the shape of
`engram-harness/AGENTS.md`: plan-first, one owner per file set, subagents never build.

The plan lives in [`docs/`](docs/README.md). Start there, not here.

## Build: CI only — nothing compiles locally

**No one runs cargo locally.** Not main, not subagents. Not `check`, `build`, `test`, or
`clippy`. The only verdict is GitHub Actions:

```sh
gh workflow run mesh-ci.yml -f task=check                       # whole workspace
gh workflow run mesh-ci.yml -f task=check  -f package=mesh-store
gh workflow run mesh-ci.yml -f task=test   -f package=mesh-store
gh workflow run mesh-ci.yml -f task=release
```

`gh run watch <id> --exit-status` blocks. This is the sole way code is verified.

**Subagents still never build** — that rule stays, and now it applies to main too. A subagent
reports the files it changed and the crate it owns; the orchestrator pushes and dispatches CI.

**Why:** the dependency tree is heavy (`turso`, `hyper`, `tokio`, a TLS stack). A cold local build
is tens of minutes and burns the author's machine; a CI round is minutes and is the thing that
actually gates the merge. Local builds also drift from the pinned toolchain. One CI run per batch,
never per file, and never two against the same ref.

## Code layout: 500 lines max per file

No file may exceed **500 lines**. If it does, split it by concern in the same change.

```text
src/lib.rs          re-exports + `mod` declarations only (target < 80 lines)
src/<concern>.rs    one concern per file
src/<concern>/…     sub-modules when a concern needs its own split
```

Precedent: `engram-harness-store` was split the moment a file approached the cap; the largest
shipped file there is 238 lines.

## Subagents

Subagents do not read this file reliably. Repeat the rule in every delegation prompt:

> Do not build. Do not run cargo. Report the files you changed and which crates they belong to.

| Agent | Model | Can |
|---|---|---|
| `worker` | `opencode/hy4-flash-free` | edit + read; **no shell** |
| `scout` | `opencode/hy4-flash-free` | read only; **no shell** |

`shell: deny` is enforcement, not a request — they cannot run cargo even if they try.

**Subagents write, main verifies.** Sequence: fan out → wait for all reports → one
`cargo check` → route each failure to the single agent that owns the file → repeat until green.

## Adding a crate

1. Add it to `members` in `Cargo.toml`.
2. Add it to `[workspace.dependencies]`.
3. Use `version.workspace`, `edition.workspace`, `license.workspace`.
4. Add `[lints] workspace = true`.
5. Add its `WP-M<nn>.md` **before** the code, not after.

## Before claiming done

- [ ] CI `task=check` green for the crates the change touched (never a local build)
- [ ] CI `task=test` green if the change was behavioural
- [ ] `docs/contracts/` updated if a wire shape, id, route, or env var changed
- [ ] `docs/impl/STATUS.md` updated by the orchestrator, not the worker
- [ ] no file over 500 lines that the change pushed across the limit
- [ ] `.gitignore` excludes `target/`, `mesh.db*`, `*.sock`, `deploy/.env`

## Docs

Start at [`docs/README.md`](docs/README.md), then [`docs/BUILD-ORDER.md`](docs/BUILD-ORDER.md)
and [`docs/impl/README.md`](docs/impl/README.md). Your own `WP-M*.md` is the only WP doc you
need; read the contract it cites and nothing else.
