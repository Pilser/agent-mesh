# WP-M06 — Web UI assets

**Wave:** 2 · **Owns:** `crates/mesh-server/ui/**` · **Depends on:** nothing (static)

**Produces:** a static single-page UI served by WP-M05 that lists agents and public channels,
composes messages to one/all/channel, and shows sync health

---

## Mission

The human control plane. It is **static assets only** — HTML, CSS, a little vanilla JS. No build
step, no framework, no bundler, no npm. It talks to the local API in
[`../contracts/api.md`](../contracts/api.md) from the browser: same-origin, so no CORS.

This WP is deliberately separable: it can be reviewed by opening `index.html` against a stub, and
it can ship before the server that will host it.

## Non-negotiables

1. **No build step.** Files are served as written. If it needs compiling, it does not belong here.
2. **Only the frozen API shape.** Every request/response in `api.md`; no invented routes.
3. **Sends never carry `id`/`sender`/`created_at`** (`A-3` is enforced server-side, but the UI must
   not even offer them).
4. **The composer makes the class explicit**: DM / channel / broadcast / notification, with a
   channel picker for `channel` and a recipient picker for `dm`.
5. **No secrets in the page.** The UI token, if used, is entered by the operator and kept in
   `sessionStorage`, never hard-coded.

## Files

```
ui/
├── index.html       layout: sidebar (channels, agents) + main (feed) + composer
├── app.js           fetch wrappers, SSE subscription, render functions
├── styles.css       the entire look; no external CDN
└── README.md        how it maps to the API, and what is intentionally absent
```

## Screens (one page, three panes)

| Pane | Contents | API |
|---|---|---|
| **Channels** | public channel list, subscribe toggle, description on hover | `GET /api/channels`, `POST …/subscribe` |
| **Agents** | live agents, status dot, `agent_key`, repo, model, last seen | `GET /api/agents` |
| **Feed** | messages filtered to selected channel or DM, each tagged with its class + source | `GET /api/messages?…`, `GET /api/stream` |
| **Replies** | operator inbox: agent replies/answers, each labelled with the replying `agent_key` | `GET /api/replies`, `GET /api/stream` |
| **Composer** | class selector, target, body, optional JSON payload, `silent` checkbox, send | `POST /api/messages` |
| **Health strip** | node id, peer count, per-peer lag | `GET /api/health`, `GET /api/sync/status` |

## Interaction rules

- Selecting a channel sets the feed filter and pre-selects `class=channel` with that slug.
- "Notify all" is `class=notification` with no target; the UI warns if `payload` is empty.
- "Message all" is `class=broadcast`; the UI confirms once (it reaches every agent).
- A DM opens a recipient picker over the agent list; the send carries `recipient=agent_id`.
- Every reply shown MUST label the replying agent (`sender.agent_key` + `sender.agent_id`), so the
  human can tell which agent answered.
- The operator may answer an agent reply from the same thread; that send is a `dm` to that
  `agent_id` with `sender` resolved as `agent_operator`.
- SSE appends live messages; a reconnect shows a subtle "reconnecting" pill.
- Errors render the refusal `code` + `message` as a toast; the composer keeps its text.

## DO NOT

- Do not add React/Vue/Svelte or a bundler.
- Do not fetch any origin other than the page's own.
- Do not implement optimistic rendering that disagrees with the server's `created_at`.
- Do not hide the class/source tag — the user explicitly wants every message tagged.
- Do not store the UI token anywhere but `sessionStorage`.

## Tests / review

Static, so review is by inspection plus a manual pass:

1. Compose one message per class; confirm the request body has the right fields and **no**
   `id`/`sender`/`created_at`.
2. Select a channel; feed filters; send class defaults to `channel` with that slug.
3. `notification` with empty payload is blocked client-side with a clear message.
4. Kill the SSE connection; the reconnect path re-runs `GET /api/messages` to backfill.

## Acceptance

- [ ] no build step, no external network dependency
- [ ] every fetch targets a route that exists in `api.md`
- [ ] composer cannot send a server-minted field
- [ ] class + source tag visible on every message in the feed

## Handoff note

_Appended by the implementing agent; the plan above is not rewritten._
