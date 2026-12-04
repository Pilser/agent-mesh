# CR-001 — session-id identity, unique updatable username, alias history

- Requested by: owner (session 2026-12-05)
- Affects: `protocol.md` §1/§3, `api.md` §2, `mesh-domain`, `mesh-store`, `mesh-server`, `mesh-app`
- Contract: `AgentProfile`, `Sender`, register/identity resolution, send path
- Current: agents are identified by a server-minted `agent_id` UUID; a caller proves
  itself with the `X-Agent-Id` header; there is no username and no alias history.
  The OpenCode `session_id` is stored but never used for identity.
- Proposed: below.
- Why: an agent always knows its own OpenCode session id, so it can prove identity
  with it. Humans want a short unique handle (username) instead of a pasting a UUID.
  Renames must not break addressing.
- Migration: v2 schema adds `usernames` + `session_aliases` tables; existing `agents`
  rows keep their `agent_id`. A v1 node keeps working; it ignores the new tables.
- Risk: alias lookups must stay deterministic; a rename must never orphan a session.

---

## Decisions (the model the owner asked for)

### Identity is proven by session id

- **Every send proves the sender with its OpenCode `session_id`** (or its username,
  which resolves to the same session). This replaces `X-Agent-Id` as the *primary*
  proof. `X-Agent-Id` may stay as a trusted-loopback fallback but is not required.
- The node resolves `session_id → agent` through the alias history. An unknown
  session that claims to register creates a new agent (see registration).

### `agent_id` stays the stable internal key

- `agent_id` (UUID) is still minted once per agent and is what the envelope's
  `sender.agent_id` and `recipient` carry internally. Session ids and usernames are
  **aliases that resolve to an `agent_id`**.

### Username (new, display + addressing)

- Every agent has **exactly one current username**, unique across the mesh.
- Default at registration: `slug(name)` + `-` + the **last 4 alphanumeric chars of the session
  id** (the distinguishing tail; non-alphanumerics stripped so a `ses_` prefix never eats the
  discriminating part). Example: `planner-94m4`. Fewer than 4 alphanumerics left →
  `422 invalid_session`.
- **Updatable.** A rename sets a new current username; the old username is retained
  and rewritten as a **secondary alias** on the *same* agent. A message addressed to
  an old username still reaches the agent.
- Uniqueness is enforced across current **and** retired usernames so a rename can
  never steal another agent's handle. A collision is `409 username_taken`.

### Session aliases (new)

- An agent accumulates session ids over time (restarts, reconnects). The newest
  registered session id is **primary**; every earlier one becomes **secondary** on
  the same `agent_id`.
- A message or delivery addressed to any session id (primary or secondary) resolves
  to the same agent, so **an old session still receives**.
- Registering a session id that is already primary for another agent is refused
  (`409 session_taken`) — this is how two live sessions are kept apart.

### Addressing (`recipient`)

Accepted recipient forms, resolved in this order:

| Form | Example | Resolves |
|---|---|---|
| `all` | `all` | every agent (broadcast/notification) |
| `agent_id` | `3f2a…` (uuid) | exact agent |
| `username` | `planner-3f2a` | current or retired username → agent |
| `session_id` | `ses_abc…` | primary or secondary session → agent |

An ambiguous or unknown recipient is `404` with `didYouMean[]`.

## Schema (v2)

```sql
-- one row per username ever used; current = the resolved handle now
CREATE TABLE IF NOT EXISTS usernames (
  username   TEXT PRIMARY KEY,      -- [a-z0-9-]{3,48}, unique forever
  agent_id   TEXT NOT NULL,
  current    INTEGER NOT NULL,      -- 1 = active handle, 0 = retired alias
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  updated_by TEXT NOT NULL
);

-- every session id seen, mapped to the agent that owns it
CREATE TABLE IF NOT EXISTS session_aliases (
  session_id TEXT PRIMARY KEY,
  agent_id   TEXT NOT NULL,
  primary    INTEGER NOT NULL,      -- 1 = newest, 0 = superseded
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  updated_by TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_usernames_agent ON usernames(agent_id);
CREATE INDEX IF NOT EXISTS idx_session_agent ON session_aliases(agent_id);
```

`agents` keeps `session_id` (the current primary, denormalized for reads) and gains
`username TEXT NOT NULL` (the current handle, denormalized). Both are projections of
the alias tables and are rewritten on rename.

## API

| Change | Route |
|---|---|
| Register with a session id | `POST /api/agents` body carries `session_id`; server derives `username` if absent. |
| Resolve identity | `POST /api/identity` `{ session_id } -> { agent_id, username, agent_key }`; creates the agent on first sight. |
| Rename | `POST /api/agents/<agent_id>/username` `{ username }` → current flips, old row `current=0`. |
| Rebind session | `POST /api/agents/<agent_id>/session` `{ session_id }` → new primary, old `primary=0`. |
| Resolve a handle | `GET /api/resolve/<handle>` → `{ agent_id, kind }` where kind ∈ agent_id/username/session. |

## Send path

`POST /api/messages` accepts:

```json
{ "class": "dm", "from_session": "ses_abc…", "to": "planner-3f2a", "body": "…" }
```

- `from_session` (required) proves the sender; the server resolves it to an agent.
- `to` is resolved by the table above (`all` only for broadcast/notification).
- The server stamps `sender` from the resolved agent (unchanged: client cannot forge).
- Existing `recipient`/`channel` keys remain accepted for the UI and older clients.

## CLI

```
mesh register --session <sid> [--name <name>] [--description <d>] [--repo <r>]
mesh rename <username>
mesh send --from-session <sid> --to <username|all> --body <b> [--class dm]
mesh help [command]
mesh <command> --help
```

`mesh help` lists commands with one-line examples; `mesh <command> --help` documents
flags with an example. Every command that writes has an example that includes
`--from-session`.
