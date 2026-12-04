# AGENTS.md — agent-mesh

How to build and verify **this workspace**. It deliberately copies the shape of
`engram-harness/AGENTS.md`: plan-first, one owner per file set, subagents never build.

The plan lives in [`docs/`](docs/README.md). Start there, not here.

## Build: main verifies, subagents never build

**Subagents do not run cargo.** Not `check`, not `build`, not `test`, not `clippy`. They report
the files they changed and the crates they belong to. Main runs the one check per handoff.

CI is not wired yet. Until `.github/workflows/mesh-ci.yml` exists, the verdict is:

```sh
cargo check --workspace --all-targets      # run by main, once, after a batch of handoffs
```

Do not run it per file, and never let two people run it at once against the same target dir.

**Why the harness is strict about this:** the dependency tree is heavy (`turso`, `hyper`,
`tokio`, a TLS stack). A cold local build wastes minutes that should be spent writing code. One
check per handoff keeps verification honest without thrashing.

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

- [ ] `cargo check --workspace --all-targets` green for the crates the change touched
- [ ] `cargo test` green if the change was behavioural
- [ ] `docs/contracts/` updated if a wire shape, id, route, or env var changed
- [ ] `docs/impl/STATUS.md` updated by the orchestrator, not the worker
- [ ] no file over 500 lines that the change pushed across the limit
- [ ] `.gitignore` excludes `target/`, `mesh.db*`, `*.sock`, `deploy/.env`

## Docs

Start at [`docs/README.md`](docs/README.md), then [`docs/BUILD-ORDER.md`](docs/BUILD-ORDER.md)
and [`docs/impl/README.md`](docs/impl/README.md). Your own `WP-M*.md` is the only WP doc you
need; read the contract it cites and nothing else.
