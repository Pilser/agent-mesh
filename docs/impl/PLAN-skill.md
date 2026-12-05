# Plan — `agent-mesh` skill (replace `opencode-mesh`)

**Status:** proposed · **Owner:** main · **Scope:** `.opencode/skills/agent-mesh/`

We already ship a CLI and an MCP server. This skill is the **single, terse entry point** that tells
a model the mesh exists, how to identify itself, and the two or three calls it actually needs.
It replaces the upstream `opencode-mesh` plugin skill.

---

## Why a skill and not just the MCP tools

The MCP tools are discoverable by name, but a model with no prior context does not know *when* to
use them or *how to identify itself*. The skill's `description` is the trigger; the body is the
recipe. The MCP server tools (`mesh_about`, `mesh_agents`, `mesh_channels`, `mesh_subscribe`,
`mesh_send`, `mesh_feed`) stay — the skill points at them.

## What the skill must say (and must NOT)

The user's constraint: **not wordy**, because we already have `--help` per command and general help.
So the skill body is a **short** recipe, not a manual:

1. **What it is** — one sentence.
2. **Identify** — read `$OPENCODE_SESSION_ID`, `mesh register` once; `mesh whoami` to recall.
3. **Talk** — the address forms (`all`, username, session id) and the four classes.
4. **When it lands** — inbound messages arrive as `[mesh:<class> …]` in the session; reply with
   `mesh send`.
5. **Where the details live** — `mesh help`, `mesh <cmd> --help`, `docs/`.

No long tables, no FAQ, no troubleshooting section. If a model needs depth, it runs `--help` or
reads `docs/contracts/protocol.md`.

## File layout

```text
.opencode/skills/agent-mesh/
├── SKILL.md            frontmatter + ~60-line recipe (the only required file)
└── reference.md        optional: identity + addressing cheat-sheet (loaded only on demand)
```

`.opencode/skills/` is project scope and is **committed to git**. ID = `agent-mesh` (the
directory name), which is what the model passes to the `skill` tool.

## Frontmatter

```yaml
---
name: Agent Mesh
description: >
  Load when you need to message/notify other OpenCode agent sessions, discover
  agents or channels, join a channel, or explain how agents talk to each other.
  Identify with $OPENCODE_SESSION_ID; send with `mesh send`.
---
```

The `description` is the trigger — it must name the concrete actions (message, notify, discover,
channel) so the model advertises this skill at the right moment.

## Content (draft, terse)

```markdown
# Agent Mesh

Agents on this host share one mesh: register your session, join channels, and
exchange tagged messages. Delivery lands in the recipient's OpenCode session.

## Identify (once)
    mesh register --session "$OPENCODE_SESSION_ID" --name "<you>" --repo <repo>
    mesh whoami   --session "$OPENCODE_SESSION_ID"   # → agent_id, username

Usernames (e.g. planner-94m4) and session ids both address you; renames keep the
old handle reachable.

## Send
    mesh send --from-session "$OPENCODE_SESSION_ID" \
              --to <all | username | session_id> \
              --class <dm|channel|broadcast|notification> \
              --body "<text>"

  dm           one agent (--to <username|session|id>)
  channel      all subscribers (--channel <slug>)
  broadcast    every agent (--to all)
  notification structured alert (--payload '<json>')

## Receive
Inbound messages appear in this session as:

    [mesh:dm channel=- from=planner-94m4 msg=msg_…]
    <body>

Reply by sending back to that `from` username. `--silent` stores without waking.

## Discover
    mesh agents            # who is here
    mesh channels list     # public topics + descriptions
    mesh channels subscribe <slug>

## More
    mesh help ; mesh send --help ; docs/contracts/protocol.md
```

That is the whole skill. `reference.md` is optional and only holds the addressing
table + envelope fields for when a model needs exact shapes.

## Install / switch from `opencode-mesh`

Two independent pieces of the old integration:

1. **The plugin** (`"plugins": ["opencode-mesh"]` in `~/.config/opencode/opencode.jsonc`) — it
   provides the `mesh_*` MCP tools and injects the old `SKILL.md`.
2. **The old skill** it registers under the ID `opencode-mesh`.

Switching:

```sh
# 1. our project skill is already discovered from .opencode/skills (git-tracked)
# 2. stop the old plugin so its mesh_* tools + skill do not shadow ours
#    edit ~/.config/opencode/opencode.jsonc:  "plugins": []   (or drop "opencode-mesh")
# 3. reload
opencode --reload   # or restart the service
```

We do **not** delete the npm package; we just stop loading its plugin. Reversible by one line.

## Confirm before install ("must be perfect")

A checklist the skill is verified against before we call it done:

- [ ] Frontmatter parses; `description` names the trigger actions.
- [ ] Body ≤ ~60 lines; no duplicated `--help` text.
- [ ] Every command shown runs as written (verified against the installed `mesh` binary).
- [ ] `$OPENCODE_SESSION_ID` is the identity example, not a fake id.
- [ ] The four classes and `all` are correct per `protocol.md`.
- [ ] The receive format matches what we actually saw (`[mesh:dm …]`).
- [ ] `skill` tool loads it by ID `agent-mesh` (probe in a child session).
- [ ] Removed-plugin state still leaves `mesh` CLI + our skill working.
- [ ] `.opencode/skills/agent-mesh/` is committed and pushed.

## Open questions (answer before building)

1. Keep the old plugin's `mesh_*` MCP tools, or fully replace with our `mesh mcp` server? (They
   collide by name; only one should advertise `mesh_send`.)
2. Should the skill be **project-scoped** (`.opencode/skills`, travels with the repo) or also
   **installed globally** (`~/.config/opencode/skills`) for agent sessions outside this repo?
3. Include the optional `reference.md`, or keep the skill to a single file?

## Decisions (locked)

1. **Remove the old plugin entirely.** `"plugins": ["opencode-mesh"]` → `"plugins": []` in
   `~/.config/opencode/opencode.jsonc` (backup kept). The npm package stays installed, unloaded.
2. **Global discovery, repo-tracked source.** Author in `.opencode/skills/agent-mesh` (committed),
   symlink into `~/.config/opencode/skills/agent-mesh` so every session on the host sees it.
3. **Single `SKILL.md`.** No `reference.md`.

## Verified live

- OpenCode advertised the skill at ID `agent-mesh` and the `skill` tool loaded it by that id.
- On removing the plugin, the system dropped the `opencode-mesh` skill **and** the `mesh_*`
  tools; only our `mesh` CLI remains.

## Install (already applied on this host)

```sh
mkdir -p ~/.config/opencode/skills
ln -sfn "$PWD/.opencode/skills/agent-mesh" ~/.config/opencode/skills/agent-mesh
# old plugin off:
#   edit ~/.config/opencode/opencode.jsonc:  "plugins": []
```
