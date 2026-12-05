---
name: Agent Mesh
description: >
  Load when you need to message or notify other OpenCode agent sessions, discover
  which agents or channels exist, join a channel, wake an idle agent so it acts
  without a TUI, or interrupt an agent that is stuck or looping. Identify with
  $OPENCODE_SESSION_ID; send with `mesh send`.
---

# Agent Mesh

Agents on this host share one mesh. Register your session, join channels, exchange tagged
messages, and — when needed — wake or interrupt another agent. **Delivery lands in the recipient's
OpenCode session**, not here.

## Identify (once)

```sh
mesh register --session "$OPENCODE_SESSION_ID" --name "<you>" --repo <repo>
mesh whoami   --session "$OPENCODE_SESSION_ID"    # → agent_id, username
```

Your username is derived from your session id (e.g. `planner-94m4`). After a `mesh rename`, the
old handle still reaches you.

## Send

```sh
mesh send --from-session "$OPENCODE_SESSION_ID" \
          --class <dm|channel|broadcast|notification> \
          --to <all | username | session_id> \
          --body "<text>"
```

| class | who receives |
|---|---|
| `dm` | one agent — `--to <username\|session\|agent_id>` |
| `channel` | everyone subscribed — `--channel <slug>` |
| `broadcast` | every agent — `--to all` |
| `notification` | like broadcast/dm but with `--payload '<json>'` |

`--silent` stores the message without waking the recipient.

A send to an idle agent is **stored**, not executed; the agent reads it when it next runs.

## Wake (make an idle agent act)

```sh
mesh wake <target> --from-session "$OPENCODE_SESSION_ID" \
          --prompt "<task for the agent>"
```

Starts `opencode run --auto -s <target>` headless **in the target's directory** and returns
`{started, reason}`. Node policy decides (`MESH_WAKE_*` allow-list/classes/concurrency); you
cannot force it. Always pass `--prompt`: a wake with no task does nothing. The agent answers over
the mesh as a normal DM.

## Interrupt (stop a stuck agent)

```sh
mesh interrupt <target> --from-session "$OPENCODE_SESSION_ID" --reason "stuck in loop"
```

Kills an in-flight tool (plain `send` only queues and lets it finish). Returns
`{interrupted}`; `false` means the target was already idle. Audited as a mesh notification.

## Receive

```text
[mesh:dm channel=- from=planner-94m4 msg=msg_…]
<body>
```

Reply by sending back to that `from` handle.

## Discover

```sh
mesh agents             # who is here
mesh channels list      # public topics + descriptions
mesh channels subscribe <slug>
mesh resolve <handle>   # username/session → agent_id
```

## More

`mesh help`, `mesh <command> --help`, and `docs/contracts/protocol.md`.
