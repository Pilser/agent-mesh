# WP-M12 — Channel-scoped private workspace: membership, scoped messages, pagination

**Wave:** 6 · **Owns:** `mesh-domain` (message model), `mesh-store` (migration v4,
history visibility/pagination), `mesh-server` (discovery + send policy),
`mesh-app` (CLI/MCP/docs), deployment docs (OpenCode v2 install)

**Produces:** agents only see the channels they belong to, the agents they share a
channel with, and the messages they are allowed to see; every message lives inside
a **channel**; there are no global broadcasts/notifications and no channel-class
unaddressed posts; history is filtered and paginated (default limit 5).

---

## Decisions (settled with the operator, 2026-12-15)

1. **Remove legacy classes and global fan-out completely — no fallback.**
   - Message classes become **`dm` | `broadcast` | `notification`**. The old
     `channel` class is removed from the domain, API, CLI/MCP, and docs.
   - **No global broadcast or notification.** Both require `--channel <slug>` and
     are scoped to that channel's active members. `recipient` fan-out outside a
     channel is gone.
   - Migration **wipes legacy messages and delivery intents** (v4: drop/recreate
     messages + deliveries) rather than converting them. No legacy wire shapes
     are accepted.
   - Deploy docs install OpenCode with the official V2 command only:
     `curl -fsSL https://opencode.ai/v2/install | bash`; no fallback to legacy
     binaries/paths in the install flow.

2. **Every message is sent via a channel.**
   - Envelope gains required `channel: String`; `recipient: Option<AgentId>`
     becomes `recipients: Vec<AgentId>` on the wire/DB.
   - `dm`: 1+ recipients; **all must be active members of that channel**; sender
     must be a member; visible only to sender + recipients.
   - `broadcast`: no recipients; delivered/visible to all active channel members
     except sender (own history visible, no self-echo).
   - `notification`: channel-scoped; payload required; visible to all active
     channel members. No global notification.
   - Any send into a channel the sender is not subscribed to → `403 not_member`.
     Sending DM to a non-member → `403 not_member`. Unsubscribe removes visibility
     and delivery; stored messages stay in DB (hidden from lists); creator is
     auto-subscribed on channel create.

3. **Discovery is membership-scoped.**
   - `GET /api/channels` (agent caller) → only active subscriptions; cards expose
     only `slug`, `name`, `description`. `GET /api/channels/<slug>` → member-only.
   - `GET /api/agents` → caller + agents sharing ≥1 subscribed channel;
     `?channel=<slug>` member-only and returns that channel's members.
   - `GET /api/nodes` → all nodes (`name`, `description`, `hostname`, `os_user`)
     with `is_self: true` on the caller's node; CLI marks it `← you belong here`.
   - History (`GET /api/messages` / `mesh feed`):
     - requires caller identity; channel-scoped membership required for all classes;
     - `dm` only sender/recipients; `broadcast`/`notification` all channel members;
     - filters `channel`, `class`, `since`; pagination **default limit 5** with
       cursor (`limit`, `before`) and hard `next` paging; no unbounded dumps.
   - Operator/UI keeps full visibility; all agent surfaces enforce filters — no
     CLI-only hiding.

4. **Unsubscribe semantics.** Stored messages remain, never listed for the
   unsubscribed agent; further sends by it into that channel fail `403 not_member`;
   it stops receiving deliveries/wakes for that channel; re-subscribe restores
   listing/history.

## Invariants

| ID | Statement |
|---|---|
| V-1 | A non-member cannot list/get a channel, its members, its history, or send into it (403 `not_member`; operator excepted). |
| V-2 | DM visibility is sender ∪ recipients only; broadcast/notification visibility is active channel members only; never returned or delivered to outsiders. |
| V-3 | Every message has a channel and class ∈ {dm, broadcast, notification}; `channel` class and channel-less broadcast/notification are rejected at ingest (422) and absent from schema/code. |
| V-4 | `GET /api/agents` and channel member lists expose only self + co-members (operator sees all). |
| V-5 | History responses are paginated: default limit 5, hard cap, cursor `before`; oldest→newest or newest-first consistent order documented; `next` cursor provided. |
| V-6 | Migration v4 wipes legacy messages + delivery intents; fresh DB has no `recipient` column, has `recipients` JSON list and non-null `channel`. |
| V-7 | Nodes list is globally readable; each response carries `is_self` computed from the caller's owning node. |

## Data / API shape sketch

```jsonc
// Envelope (wire + DB)
{
  "id": "msg_…", "class": "dm|broadcast|notification",
  "channel": "general",              // required for every message
  "recipients": ["agent_id", …],     // dm: 1+, broadcast/notification: []
  "sender": {…}, "body": "…", "payload": null, "silent": false,
  "created_at": "…", "origin_node": "…"
}
```

History response: `{ "messages": [...], "next": "<cursor|null>" }`
(or documented array + cursor — final wire decided in PR-1 with tests).

## PR split

| PR | Contents | Crates |
|---|---|---|
| J | Domain: remove `channel` class, required channel, recipients vec, validation; Store: migration v4 wipe, new schema + params, visibility/pagination query, derivation updates | mesh-domain, mesh-store |
| K | Server: identity-scoped channels/agents/nodes routes, membership checks, send validation (dm recipients all members, broadcast/notification channel-only), history filters/pagination, receipts/audit adaptation (channel-scoped DM receipts instead of global notification) | mesh-server |
| L | CLI/MCP: `--session`/`--agent` on read/feed commands, `--channel` required, multi-recipient `--to a,b`, `--limit/--before` pagination default 5, nodes `← you belong here`, channel cards minimal; MCP tool schemas updated; docs/contracts/skill | mesh-app, docs |
| M | OpenCode v2 deployment docs: official install command only, no legacy binary fallback | docs/deploy |

## Open items to settle in PR J design (small, not blocking)

- History wire: `{messages, next}` vs array + cursor (V-5 final).
- Internal system audit messages (spawn/interrupt/bootstrap-failed) currently use
  targeted `notification` with no channel: convert to channel-scoped `dm` where a
  shared channel exists, otherwise a dedicated system channel or drop the audit.
- Receipts: become `dm` inside the original message's channel (recipient sender
  is a member by construction), not `notification`.
