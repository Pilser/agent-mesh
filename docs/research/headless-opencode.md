# Research — headless OpenCode 2 and what "delivery" means for a mesh

**Question (owner):** a message reached an agent while its TUI was closed. Is anything actually
executed while down, does OpenCode 2 run long tasks headless, and can the mesh deliver to a
session that is "closed"?

All findings below were produced against a **live** OpenCode 2.4.1 server on this host, not read
from memory. Evidence is quoted inline.

---

## 1. There is a background service, separate from any TUI

`opencode serve --service` owns sessions, the DB, and tool execution. The TUI is only a client.
`~/.local/state/opencode/service.json` publishes its live `url` + `password` (this is what the
mesh discovers).

**Consequence:** "TUI closed" ≠ "agent down". The *server* is up; only the interactive client is
gone.

## 2. What happens to a prompt when no TUI is attached (measured)

Sent `POST /api/session/<sid>/prompt` with `delivery:"steer"` while the session had
`busy=null, idle=null` (no client):

- HTTP **200**, message **stored server-side** at `11:36:31Z`, ~1s after a `11:36:30Z` send.
- Then watched for **45s with the TUI down**: message count frozen at `n=50`, **zero assistant
  activity**.
- On opening the TUI: the agent ran, read the stored message, executed tools, replied.

**So:** *storage is immediate and durable; execution happens on wake.* Nothing runs while the
client is detached. The earlier "it responded while down" was the agent processing the queued
input the moment it was attached.

Delivery states the mesh records: `queued → retrying → admitted | dead-lettered`. `admitted` means
"the server stored it" (there is no read receipt in V2). A down client is `admitted`, not stuck —
we verified `queued/retrying = 0` with `admitted = 11`.

## 3. Headless execution — yes, this is the real answer

`opencode run` submits a prompt **without the TUI**, and it executes tools:

```sh
opencode run -s <session-id> --format json "count .rs files under crates/"
```

Observed live (`11:43:03Z`), with **no TUI attached to that session**:

```json
{"type":"tool_use","part":{"tool":"shell","state":{"status":"completed",
  "input":{"command":"find … -name '*.rs' | wc -l"},
  "output":"time_utc=2026-12-05 11:43:03\n65\n"}}}
{"type":"text","part":{"text":"**65 `.rs` files** … at 2026-12-05 11:43:03Z."}}
```

Flags that matter for automation:

| Flag | Use |
|---|---|
| `-s, --session <id>` | Continue a specific session, or create it if missing. |
| `--format json` | Machine-readable event stream (step/tool/text events with timestamps). |
| `--agent <name>` | Pick the agent for the run. |
| `-m, --model` | Pin the model. |
| `--auto` | Auto-approve permissions that are not explicitly denied. |
| `--archived` | Create the session archived, for scripted / CI runs. |
| `-c, --continue` | Continue the last session. |

**Limits / caution:** `run` is a foreground command — it holds the process for the duration of
the task. For *long* tasks, run it under a supervisor (`nohup`, a scheduler, or the mesh can spawn
it) and read the result from the session afterwards. Permissions may prompt; `--auto` (or a saved
permission rule) is required unattended. There is also a server-side `POST
/api/session/{id}/background` route to background blocking session tools, and experimental
`/api/experimental/automation` (server-side scheduled prompts) and `/api/experimental/job`
(background jobs) — all returned empty on this host, so treat them as available-but-unused, not
verified.

## 4. What this means for the mesh

- The mesh delivery path (`POST /api/session/:id/prompt`, `delivery:"steer"`) **persists** to the
  session whether or not a client is attached. That is the correct, durable behaviour: a message
  to an idle agent waits server-side and is shown on wake.
- The mesh **cannot** make a detached agent *do work* by prompting it — the prompt only executes
  when a client (TUI or `opencode run`) drives a turn.
- To trigger real execution from the mesh, spawn `opencode run -s <sid> …` (headless). This is the
  bridge between "message delivered" and "task executed".

## 5. Concurrency: does a mid-turn message kill the running task? (measured)

Started a headless run doing `sleep 90`, then injected `POST /prompt {delivery:"steer"}` while the
tool was running.

| time | event |
|---|---|
| 12:05:37 | `sleep 90` starts |
| 12:06:17 | inject `steer` → **200** |
| 12:06–12:07 | `sleep 90` **still alive** (pid present) |
| ~12:07:5x | tool **completed**, printed `LONG-TASK-FINISHED` |
| then | agent read the injected text, replied `A-PREEMPTED` |

**A mid-turn message never kills or mutates a running tool.** It is queued and consumed at the
next step boundary; the in-flight tool runs to completion. Same semantics as the TUI.

The actual kill switch is a separate route:

```sh
POST /api/session/{id}/interrupt  →  {"interrupted": true}
```

Verified: that terminated a live `sleep 120` immediately (tool event `status:error`, run exited
with `reason=error`, no `SHOULD-NOT-APPEAR` output). So **`interrupt` = destroy; `prompt` = queue**.

## 6. JSON output is ours, not the mesh's

`--format json` is a CLI convenience for the caller. The mesh never needs it: it receives the
agent's reply as a normal `dm` through `POST /api/session/:id/prompt`. A headless wake should
run with plain output (or json only for local logging), and **only the resulting mesh message is
kept** as the record.

## 7. Follow-ups this research implies
1. `mesh wake <session|username> --prompt "<task>"` that spawns `opencode run -s <sid>` headless,
   supervised, and records the outcome as a `notification` back into the mesh.
2. Decide whether the mesh should ever auto-wake, or only notify (current behaviour is notify).
3. `queued` intents only exist when the OpenCode *server* is unreachable — document that as the
   one real failure mode, distinct from "client detached".
