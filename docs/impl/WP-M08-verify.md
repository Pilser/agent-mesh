# WP-M08 — Verification harness

**Wave:** 3 · **Owns:** `crates/mesh-testkit/**` · **Depends on:** all

**Produces:** an end-to-end harness that boots N in-process nodes against fake OpenCode servers,
breaks each invariant on purpose, and proves every check can fail

---

## Mission

Prove behaviour, not shape. The harness spins up multiple `Server`s (or full `mesh` binaries on
test ports) sharing no state, exchanges sync over loopback, delivers to fake OpenCode endpoints
that record requests, and asserts the convergence and delivery invariants. It is a **binary
crate**; nothing depends on it.

The hardest rule from the engram plan applies here verbatim: **a check that cannot fail is worse
than no check.** Every assertion is demonstrated red at least once by breaking the code it tests,
and the break is recorded in the handoff.

## Non-negotiables

1. **No Docker, no network beyond loopback.** Fake OpenCode servers are `hyper`/`tokio` listeners.
2. **Each test owns a temp dir**, removed on drop (std-only helper, no `tempfile` dependency).
3. **Every test names an invariant** (`// invariant: <id>`), or it is not acceptance.
4. **The harness itself is checked**: a "mutation" list shows each check going red when its target
   is broken.

## Dependencies

`mesh-domain`, `mesh-store`, `mesh-sync`, `mesh-opencode`, `mesh-server`, `tokio`, `hyper`,
`hyper-util`, `serde_json`, `chrono`, `assert_cmd` (optional, only for the binary tests).

## Scenarios

| # | Scenario | Invariants | Assert |
|---|---|---|---|
| 1 | One node, one agent, one channel, one message | P-2, D-2 | one delivery intent; feed shows the message |
| 2 | Two nodes, A posts to a shared channel | S-1, D-1 | B holds the message; B delivers to its local agent; A delivers to neither of B's agents |
| 3 | Replay an op page twice | S-2 | tables byte-identical; zero net applies |
| 4 | Older LWW op arrives after newer | S-3 | newer wins; no op logged for the loser |
| 5 | Node offline 10 minutes, then reconnect | S-4 | one drain converges; no loss, no dup delivery |
| 6 | Tombstone past TTL with a behind peer | S-5 | entity not GC'd while that peer is behind |
| 7 | `/peer/*` with bad bearer | A-2 | 401, spy store sees nothing |
| 8 | Client-supplied `id`/`sender` | A-3 | ignored; server values stored |
| 9 | Invalid class/target | A-4, P-2 | 4xx, DB unchanged |
| 10 | `silent` notification delivery | D-4, C-4 | `delivery:"queue"`; no auth header when password unset |
| 11 | Non-loopback delivery target | D-1 | refused before dialing |
| 12 | Undefined env var | C-3 | no behaviour change |

## The mutation list (do this, do not skip it)

For each check, state the one-line break that made it red, e.g.:

- `A-3` red when the server copies the client `id` instead of minting one.
- `S-2` red when `apply_remote_op` ignores `op_id` dedup.
- `D-1` red when the worker drops the `node_id == self` re-check.
- `D-4` red when `silent` maps to `"wake"`.

If you cannot make a check red, the check is not testing what it claims.

## DO NOT

- Do not gate checks behind an early return (the `edu-harness` "all 32 passed while proving
  nothing" failure).
- Do not assert on a payload key nobody emits without capturing the payload first.
- Do not use a real clock sleep where a fake time can be injected; a 10-minute scenario must not
  take 10 minutes.
- Do not depend on a shared global; each test isolates its dirs and ports.

## Acceptance

- [ ] every invariant above has at least one named test
- [ ] every check shown red by a recorded mutation
- [ ] `cargo test -p mesh-testkit` green (main runs it)
- [ ] no network beyond loopback, no Docker

## Handoff note

_Appended by the implementing agent; the plan above is not rewritten._
