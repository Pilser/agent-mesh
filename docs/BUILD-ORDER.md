# Build Order — waves, slots, PR boundaries

The WP map is [`impl/README.md`](impl/README.md). The live state is
[`impl/STATUS.md`](impl/STATUS.md). This file is the **shape of the work**.

---

## Wave 0 — contracts (done)

`contracts/*.md` are frozen. Every later doc cites them; they are not rewritten.

```
protocol.md → sync.md → delivery.md → api.md → config.md
```

## Wave 1 — foundations (serial, blocks everything)

```text
WP-M01 domain ──► WP-M02 store
```

One agent, in order. `M01` declares every type: ids, the envelope, the class enum, channel types,
delivery states, and the naming/validation functions. Nothing may persist before it lands. `M02`
is the Turso replica: agents, channels, subscriptions, messages, op-log, deliveries.

**Checkpoint:** the crate compiles; `slug` and envelope validation tests pass; the store
round-trips one agent, one channel, one message; opening twice is idempotent.

## Wave 2 — capability (parallel, 3 slots)

```text
slot 1  WP-M03 opencode   needs M01 — independent of store and sync
slot 2  WP-M04 sync       needs M01, M02 — op-log exchange, LWW, backoff
slot 3  WP-M06 ui         independent — static assets only, no Rust
```

`M03` is the only crate that speaks OpenCode; it can be built and unit-tested against a fake
server. `M04` must not invent an op shape `M02` cannot store — read the `sync.md` contract first.
`M06` is plain HTML/CSS/JS served later by `M05`; it talks to the local API shape in `api.md`.

## Wave 3 — integration (serial)

```text
WP-M05 server ──► WP-M07 app ──► WP-M08 verify
```

`M05` is wiring: it composes M02 + M03 + M04 behind the routes in `api.md` and serves M06's
assets. `M07` is the binary: `serve`, the CLI subcommands, and the MCP stdio mode. `M08` proves
the whole mesh, and it is the WP most likely to be faked — see the stop conditions.

---

## Suggested PR boundaries

Each row is one reviewable PR. Bigger than this and review collapses.

| PR | Contents | Rough size |
|---|---|---|
| 1 | WP-M01 types, ids, envelope, validation | ~450 |
| 2 | WP-M02 turso replica, migrations, op-log | ~750 |
| 3 | WP-M03 OpenCode V2 client, rendering | ~350 |
| 4 | WP-M04 sync exchange, LWW, watermarks, backoff | ~700 |
| 5 | WP-M06 web UI assets | ~600 |
| 6 | WP-M05 server routes, SSE, static serving | ~750 |
| 7 | WP-M07 CLI + MCP | ~650 |
| 8 | WP-M08 verification harness | ~600 |

**Do not merge WP-M02 with anything.** It owns the single-writer invariant and the op-log
correctness; a regression hidden inside a 1200-line PR is the most likely way this plan goes wrong.

---

## What to verify after each PR

CI only — never a local build:

```sh
gh workflow run mesh-ci.yml -f task=check
gh workflow run mesh-ci.yml -f task=test  -f package=<crate>
```

| After | Prove |
|---|---|
| M01 | an invalid slug/envelope is rejected, never rewritten; class↔target rules hold |
| M02 | one row per id; duplicate insert is refused; migration idempotent across two opens |
| M03 | a fake server sees exactly one V2 POST per delivery, with the right `delivery` and prefix |
| M04 | two files converge; a replayed op changes nothing; a losing write is never logged |
| M06 | the page renders and can address one/all/channel against the API shape |
| M05 | `/peer/*` is 401 without the secret; a 4xx writes nothing |
| M07 | CLI and MCP drive the same core; MCP advertises the documentation tools |
| M08 | every check can fail — see below |

---

## Stop conditions

Flag these rather than pushing through.

1. **A check that cannot fail.** Every assertion in `M08` must be shown red at least once by
   breaking the thing it tests.
2. **A second connection to the DB file.** Turso forbids it. One `Arc<Mutex<Connection>>`, period.
3. **Delivery to a remote host.** A node delivers only to agents whose `node_id` equals its own.
   Any loopback bypass is a release blocker (`D-1`).
4. **A write that loses LWW still logging an op.** That is how divergence starts (`S-3`).
5. **A client-supplied `id`/`sender`/`created_at`.** The server mints all three (`A-3`).
6. **`unwrap()` on a request path.** Promote to a typed error before merge.
7. **A file crosses 500 lines.** Split in the same change.
8. **Delivery intents synced between nodes.** They are derived on apply; syncing them double-
   delivers.

---

## Agent slots

Same roster as the engram harness:

| Agent | Can | Cannot |
|---|---|---|
| `worker` | edit + read | **no shell** |
| `scout` | read only | **no shell** |

`shell: deny` is enforcement. Subagents **do not build**; they report files changed and the crates
they belong to. Main runs one check and routes the failure to a single owner.

**Sequence:** fan out → wait for all reports → one `cargo check` → route each error to one owner →
repeat until green.
