# STATUS — live ledger

Updated by the orchestrator after every WP handoff. **This is the only file that changes during
the build.** The WP docs are static once written; their handoff notes record what actually landed.

Legend: `todo` · `in flight` · `review` · `done` · `blocked`

---

## Wave 0 — contracts

| Item | Status | Notes |
|---|---|---|
| `protocol.md` | **done** | Ids, envelope, four classes, channel lifecycle, validation caps. |
| `sync.md` | **done** | Full-mesh topology, op-log, LWW + tombstones, watermarks, `/peer/ops` shape. |
| `delivery.md` | **done** | OpenCode V2 wire, rendering, delivery states, cross-node derivation. |
| `api.md` | **done** | Local + peer routes, auth, SSE, refusal shape. |
| `config.md` | **done** | Every env var/path, Tailscale + cloudflared posture, startup refusals. |

## Wave 1 — foundations (serial)

| WP | Invariants | Status | Owner | Notes |
|---|---|---|---|---|
| WP-M01 Domain | P-1, P-2, P-3 | done | hy4-flash-free · `ses_dbd45e6acffe4kJj504YaLb1qo` | 9 modules, 612 lines, largest 175. CI green (9 tests). Notification requires a payload; object-shape enforced at the API boundary. |
| WP-M02 Store | S-1, S-2, S-3 | done | Mercury 3 · `ses_dbd3af37dffeUmuGTGx13oEhc0` | 10 modules, 1660 lines, largest 273. Hy4 ran out at 4 files; Mercury finished open/repo/tests. CI green (10 tests). Fixed truncated fn sig, lock ergonomics, messages.updated_by, S-3 precision. |

**Wave 1 exit:** crate compiles; slug + envelope validation pass; store round-trips one agent,
one channel, one message; two opens are idempotent.

## Wave 2 — capability (parallel)

| WP | Invariants | Status | Owner | Notes |
|---|---|---|---|---|
| WP-M03 OpenCode | D-1, D-4, C-4 | done | hy4-flash-free · `ses_dbd41f2cfffevAw6oIU3Qxsnoh` | 6 modules, 566 lines, largest 317 (tests). CI green (6 tests). Loopback pinned, proxy disabled, session id escaped, 2xx=admitted. Fixed the double-slash URL. |
| WP-M04 Sync | S-4, S-5 | done | Mercury 3 · `ses_dbd1f5893ffesd0Exg51qJEQ5A` | 6 modules, largest 378. CI green. Transport trait + ReqwestTransport, drain pages of 500, per-peer backoff, fire-and-forget push. Watermark persistence is a TODO hook (in-memory). |
| WP-M06 UI | A-1 | done | hy4-flash-free · `ses_dbd45e6a7ffeNom3S5KXke8MzW` | 6 files, largest 255. ES modules, no build step, routes audited in one file. |

## Wave 3 — integration (serial)

| WP | Invariants | Status | Owner | Notes |
|---|---|---|---|---|
| WP-M05 Server | A-2, A-3, A-4, D-2, D-5 | done | Mercury 3 · `ses_dbd1558f3ffeLFVjAk0SW7PXsj` | 13 modules, largest 269. CI green: two listeners, peer auth, send path, delivery worker, SSE, operator inbox. |
| WP-M07 App | C-1, C-2, C-3, C-4 | done | Mercury 3 · `ses_dbd0e3801ffeqYxhnr5zYPdCtp` | 6 modules, largest 260. CLI + hand-rolled MCP (6 tools); serve is the only DB opener. CI green. |
| WP-M08 Verify | all | done | Mercury 3 · `ses_dbd0e37fdffetCmg4o70exHrl1` | mesh-verify binary + MUTATION.md; real loopback/store scenarios. CI green. |

**Wave 3 exit:** CI `task=all` green — release binary built and uploaded, workspace check clean,
46 tests passing (run `47438619685`).

---

## Wave 4 — node profiles + agent spawn (done)

| WP | PRs | Invariants | Status | Notes |
|---|---|---|---|---|
| (pre) Alias replication — PR #2, fixes #1 | PR-A | P-5, P-6, S-2, S-3 | done | CI `task=all` green (run 48906231890), merged 2026-12-12. |
| [WP-M09](WP-M09-node-profile.md) Node profiles | PR-B (#12), PR-C (#14) | N-1…N-4 | done | Migration landed as v3 (v2 = CR-001). Detection: hostname/whoami crates + env fallbacks; name pre-fills from hostname. CI check + store/server/app tests green. |
| [WP-M10](WP-M10-spawn.md) Agent spawn | PR-D (#13), PR-E (#15), PR-F (#16), PR-G | SP-1…SP-4 | done | One CI fix round on PR-E (Result<bool> pattern). Release binary smoke-tested isolated node: init detection, rename by local agent, spawn → session visible in target dir, registered+subscribed, bootstrap attempted (provider free-quota 429 on this box, not mesh). Published **v0.2.0**; skill updated last (0.2.0). |
| Skill auto-install — issue #3 | — | — | blocked | Design questions open (auto vs explicit, version source). Deferred past this wave. → **settled 2026-12-12, see WP-M11 below.** |

## Wave 5 — skill sync (done)

| WP | PRs | Invariants | Status | Notes |
|---|---|---|---|---|
| [WP-M11](WP-M11-skill-sync.md) Skill auto-update | PR-H (#18) | SK-1…SK-3 | done | Auto at serve boot + `mesh skill sync [--check]`; frontmatter-version compare, update-only-if-newer, atomic writes, `MESH_SKILL_SYNC=off` opt-out. CI check + mesh-app tests green (one fix round: unterminated frontmatter → no version). Closes #3/#17. Shipped in **v0.3.0** (2026-12-12); **v0.3.1** fix release: spawn/wake are now on by default (previously spawn defaulted off/operator-only — dead on a stock node). Zero-env spawn smoke-verified. **v0.3.2**: remote-apply delivery derivation (cross-node messages now inject into recipient sessions — was missing entirely), alias backfill, skill-sync worktree guard, subscribe --session identity, spawn bootstrap-failure watcher. Reported by mesh-coordinator; deploy handoff posted in edu-harness-project-e2e. **v0.3.3**: identity directory merge + wake local-filter + MESH_OPENCODE_BIN resolution (reported by agent-ctfa); smoke-verified merge. **v0.3.4**: delivery retry-forever + persisted backoff, live XDG service.json discovery per attempt, no self-echo on fan-out; MESH_DELIVERY_MAX_ATTEMPTS removed. Deploy note: instabox daemon had stale deploy/bin/mesh 0.3.1. **v0.3.5**: prompt-id idempotency (retries dedupe in OpenCode), delivery receipts back to remote senders (admitted/dead-lettered/first retrying), auto-start OpenCode (`service start`, rate-limited 30s) on transport failure; isolated test: down→retrying→autostart→admitted with id. |

**Wave 4 exit:** met — A–F merged with CI `check`+`test` green per crate; `task=all` green on
main (48910216282); release binary tested; v0.2.0 published; skill updated last.

---

## Wave 6 — channel-scoped private workspace (done)

| WP | PRs | Invariants | Status | Notes |
|---|---|---|---|---|
| [WP-M12](WP-M12-private-membership.md) Private membership + channel-scoped messages | PR #25 (J/K/L/M) | V-1…V-7 | done | Operator decisions 2026-12-15: remove `channel` class + global broadcast/notification entirely; every message inside a channel; DM recipients list of channel members; migration v4 wipes legacy messages/deliveries; membership-scoped discovery/history, pagination default 5, nodes `is_self`; official OpenCode v2 install only. CI check + domain/store/opencode/server/app tests green; isolated smoke passed. Skill bumped to 0.4.0. **v0.4.1**: enriched Sender (username/name/repo/node_name + agent_key recompute), 409 SessionBusy transient, always steer (no queue), legacy pre-v4 message ops skipped on apply; skill 0.4.1; deploy notified. **v0.4.2**: per-recipient prompt ids (env_id-FNV1a(session_id)) fix broadcast cross-session 409 conflict; receipts terminal-only; skill 0.4.2. **v0.4.3**: channel rules (subscribe/mention/update auto-notify, migration v5) + duplicate-wake fix; smoke-verified subscribe/update/unsubscribe/resubscribe. **v0.4.4**: wake/spawn concurrency caps + wake cooldown removed end-to-end (allow-lists kept); skill 0.4.4. |

---

## Known risks to verify, not assume

Found while planning; each is checked by M08 rather than trusted.

| ID | Risk | Response |
|---|---|---|
| RSK-001 | Full mesh N² pushes look "instant" but a slow peer could stall a synchronous push. | Push is fire-and-forget; pull timer is the real drain (M04). |
| RSK-002 | Delivery intents accidentally synced would double-deliver. | `deliveries` has no sync path; M08 scenario 2 asserts one delivery per subscriber. |
| RSK-003 | LWW tiebreak needs the author `node_id` stored locally. | Add `updated_by` to every LWW entity table (M02). |
| RSK-004 | A node offline past tombstone TTL could resurrect a deleted channel. | `/peer/snapshot` recovery; M08 scenario 6 (S-5). |
| RSK-005 | Remote OpenCode version drift (V2 vs V1). | M03 is V2-only; a V1 adapter is a later crate, not a branch here. |
| RSK-006 | cloudflared could accidentally expose `/peer/*`. | Peer API is a separate port the tunnel never targets (`config.md` §6). |
| RSK-007 | `turso` toolchain pin (engram hit a 0.8.4 break on stable). | Pin the toolchain the reference builds green on; re-verify before floating. |
| RSK-008 | CR-001 identity v2 (session proof, username, aliases) is a schema change. | v2 adds `usernames` + `session_aliases`; `agents` gains `username`. Old `agent_id` addressing still resolves. |
| RSK-009 | `agent_key` shows `name@` with empty repo when registered without `--repo`. | Addressed by username addressing (stable, unique); `agent_key` is display-only. Consider deriving repo from directory. |

## How to update this file

After a WP handoff:

1. Set that WP's `Status` to `review` (or `done` once acceptance passes).
2. Fill `Owner` with the agent/model that did it.
3. Put the **result** in `Notes`, not a summary: "13 tests green; one delivery per subscriber".
4. If the WP raised a CR or found a risk, add it to the risk table.
5. If a downstream WP is unblocked, flip it from `blocked` to `todo`.

Do not rewrite WP docs during the build. Handoff notes go in the WP's own `## Handoff note`,
appended — never replacing the plan.
