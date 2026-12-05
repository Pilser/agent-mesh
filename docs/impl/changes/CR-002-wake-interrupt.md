# CR-002 — node-driven wake and interrupt

- Requested by: owner (session 2026-12-05)
- Affects: `protocol.md` (new classes/actions), `api.md` (new routes), `mesh-server`, `mesh-app`
- Current: the mesh only *stores* a message into the target session (`POST /prompt`,
  `delivery:"steer"`). It never makes a detached agent run, and one agent cannot stop another
  that is stuck.
- Why (measured, see `docs/research/headless-opencode.md`):
  1. A detached agent stores but does not execute; only a client turn executes.
  2. `opencode run -s <sid> --auto` executes headless, tools included.
  3. A mid-turn `prompt` **queues**; it does not kill a running tool.
     `POST /api/session/{id}/interrupt` **does** kill it (`{"interrupted":true}`).

Two capabilities, both **node-policy**, never sender-set:

---

## A. Wake — the mesh starts a headless run

The mesh decides, per message, whether to also execute a headless turn.

**Policy lives in node config, not in the request:**

```jsonc
"wake": {
  "enabled": false,
  "only_from": [],          // allow-list of agent ids/usernames; [] = nobody
  "classes": ["dm"],        // classes that may wake
  "max_concurrent": 2,
  "cooldown": "30s"
}
```

**Trigger signal (optional, sender-side):** a `dm`/`notification` whose `payload.wake` is `true`
*requests* a wake. The node still requires the policy to allow it. Absence of `payload.wake` =
notify only (today's behaviour).

**Execution:** spawn `opencode run --auto -s <target_session>` via **the target agent's project
directory** (never the sender's cwd — measured: `-s` keeps the session's own project). Plain
output; the JSON stream is not stored. The agent's reply arrives back through the normal mesh DM;
**only that mesh message is the record.**

**Concurrency guard:** `max_concurrent` per node, `cooldown` per target. A wake that cannot start
is recorded as a `notification` with `payload.wake.status = "skipped"`.

## B. Interrupt — one agent stops another

Any permitted agent (or the operator/UI) may interrupt a target that is stuck:

```sh
mesh interrupt --to <username|session_id> [--reason "…"]
# → POST /api/interrupt  { target, from_session, reason? }
# → node → POST http://127.0.0.1:<port>/api/session/<sid>/interrupt  {}  → {"interrupted":true}
```

Semantics, measured:

| Action | Effect on an in-flight tool |
|---|---|
| `mesh send` (any class) | **none** — queued, consumed at the next step |
| `mesh interrupt` | **kills it** — tool event `error`, run exits `reason=error` |

The interrupt is itself a mesh event: it appends a `notification` addressed to the target (and to
the operator) with `payload` `{ "event": "interrupt", "by": "<agent_key>", "reason": "…",
"interrupted": true|false }`, so the kill is auditable and every node converges on "who stopped
whom".

**Permissions:** `interrupt` obeys node policy too — `interrupt.only_from` (allow-list) and an
optional `interrupt.require_reason`. The operator/UI may always interrupt.

## Invariants

- **W-1** — a wake runs only when node policy allows that sender+class; a sender cannot force it.
- **W-2** — a wake runs in the **target** agent's directory, never the sender's cwd.
- **W-3** — at most `max_concurrent` wakes per node; excess is `skipped` and logged.
- **I-1** — `interrupt` reaching a live turn yields `interrupted:true`; an already-idle session
  yields `false` and is not an error.
- **I-2** — every interrupt appends an auditable `notification` in the mesh.

## Routes (api.md)

| Method | Route | Body | Result |
|---|---|---|---|
| `POST` | `/api/wake` | `{ target, from_session, class }` | `{ started: bool, reason }` (policy-gated) |
| `POST` | `/api/interrupt` | `{ target, from_session, reason? }` | `{ interrupted: bool }` |

## CLI (mesh-app)

```sh
mesh wake <target> --from-session <sid> [--class dm]
mesh interrupt <target> --from-session <sid> [--reason "stuck in migration"]
```

## Open questions

1. Interrupt allow-list: any agent, or only the operator + the target's own node?
2. Should `mesh send` ever auto-wake by default, or always require `payload.wake` + policy?
3. Do we surface `interrupt` to the web UI as a button on stuck agents?
