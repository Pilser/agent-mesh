# WP-M11 — Skill auto-install/update from GitHub

**Wave:** 5 · **Owns:** `crates/mesh-app/**` only (new `skill_sync.rs`, `serve` hook, CLI)
**Depends on:** nothing (issue #3's design questions are settled below)

**Produces:** every `mesh` binary keeps the machine's global `agent-mesh` skill current —
automatically at `serve` startup, and on demand via `mesh skill sync` — by comparing the
installed skill's version against the version in the skill's own frontmatter on GitHub.

---

## Decisions (settled with the operator, 2026-12-12, closing issue #3's questions)

1. **Automatic *and* manual.** `mesh serve` checks at boot; `mesh skill sync` exists for
   updating an existing global skill on demand. Auto-check never blocks boot (detached,
   timeout-bounded, log-only on failure) and retries next start.
2. **Update only when GitHub is strictly newer.** Installed version < remote version →
   update. Equal or newer (local-ahead) → leave untouched. Never downgrade, never overwrite
   a locally-edited newer skill.
3. **Version source = the skill file's own frontmatter on GitHub.** Fetch
   `https://raw.githubusercontent.com/Pilser/agent-mesh/main/.opencode/skills/agent-mesh/SKILL.md`,
   parse `version:` from its frontmatter. No binary-embedded constant, no release catalog.
4. **Every binary updates its own global skill file.** Per node/machine: the OpenCode global
   skill dir (`~/.config/opencode/skills/agent-mesh/SKILL.md`), plus the documented
   compatibility dirs (`~/.claude/skills/…`, `~/.agents/skills/…`) **only where that skill
   already exists**. Project-local `.opencode/skills/` in a checkout is never a target.
   Missing skill → install the fetched file (create dirs). Opt-out for air-gapped/CI
   nodes: `MESH_SKILL_SYNC=off` (documented in `config.md`, per C-3).

## Invariants

| ID | Statement |
|---|---|
| SK-1 | Update iff `remote_version > installed_version` (dotted-numeric compare on frontmatter `version:`), or skill absent. Equal/newer/absent-remote-version → no write. |
| SK-2 | Offline/fetch/parse failure never fails boot or `init`; `skill sync` reports it and exits non-zero. No partial writes: fetch fully, parse, then write temp + rename in the same dir. |
| SK-3 | Only global skill locations are written (OpenCode global + existing claude/agents copies). A symlink at the global path is followed naturally (temp+rename replaces the link target's dir entry — write via the resolved path). |

## Design

`skill_sync.rs` (mesh-app):

- `parse_version(content) -> Option<Version>` — scan the first `---` frontmatter block for
  `version:`, parse dotted numerics (`0.2.0`); unparseable → `None` (treat as unknown).
- `decide(installed: Option<Version>, remote: Version) -> Action` — pure: `Install`
  (absent), `Update`, `Keep`.
- `fetch_remote() -> Result<String, String>` — reqwest GET (10s timeout), the constant URL.
- `sync_paths() -> Vec<PathBuf>` — global candidates where to write: OpenCode global always;
  claude/agents dirs only if `agent-mesh/SKILL.md` already exists there. `$XDG_CONFIG_HOME`
  honoured for the OpenCode path (match OpenCode's own discovery).
- `run_sync(client) -> SyncReport` — for each path: read installed version (absent →
  install), apply `decide`, write atomically. Report `{path, action, from, to}` lines.

Hooks: `serve` spawns it detached at boot (unless `MESH_SKILL_SYNC=off`); result logged at
info/warn. CLI: `mesh skill sync` (new `Skill` command group following the `node`/`peers`
pattern, with the standard long_about: summary, behaviour, Prints, Example) runs it
synchronously and prints the report; `--api` not needed (binary-local, like `init`).
`mesh skill sync --check` prints installed vs remote without writing (nice-to-have, include
if cheap).

## PR split

Single PR-H (mesh-app only; `config.md` gains the one env row in the same PR):

| PR | Contents | Crates |
|---|---|---|
| H | `skill_sync.rs` (parse/decide/fetch/write + tests), serve boot hook, `mesh skill sync [--check]` CLI with pattern-conformant help | mesh-app |

## Acceptance

- Unit: frontmatter parse (present/absent/malformed), version compare matrix, decide matrix
  (SK-1). Write path tested against temp dirs with a stubbed fetcher (no network in tests).
- Manual (documented on the PR): point a throwaway `XDG_CONFIG_HOME` at a fake global dir
  with `version: 0.1.0`, run `mesh skill sync` → file updated to current GitHub version;
  rerun → no-op; corrupt local version → untouched; offline (bogus URL via test build only)
  → clean error. `serve` with `MESH_SKILL_SYNC=off` writes nothing.
- CI: `task=check` + `task=test` mesh-app green. Contracts: `config.md` row in-PR.

## DO NOT

- Do not embed a skill version in the binary or compare against the release tag (decision 3).
- Do not write outside the global candidate dirs, and do not create claude/agents copies that
  don't already exist (decision 4).
- Do not fail boot on network problems (SK-2); do not add a server route — this is
  binary-local like `init` (no DB, no API).
- Do not bump the skill `version:` in this PR — that happens with the release that ships
  WP-M11 behaviour (the skill content describing `mesh skill sync` lands then).
