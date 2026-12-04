# `mesh-server/ui` — static human control plane

Six files, served as-is by WP-M05 on the local API origin. Plain ES modules, no build step, no npm,
no framework, no bundler, no CDN, no external network calls. Serve the directory over HTTP (a local
stub is fine); ES modules are blocked on `file://` by browsers.

| File | Role |
|---|---|
| `index.html` | One page: top health strip, channels + agents rail, feed, composer. Loads `app.js` as `type="module"`. |
| `styles.css` | All styling. Solid colours, no gradients, no remote fonts. |
| `api.js` | Same-origin `fetch` wrapper, refusal decoding, sessionStorage token, `EventSource` setup/teardown. No DOM. |
| `render.js` | Formatting helpers, DOM builders, all pane renderers and toast. No network calls. |
| `app.js` | Shared state, loaders, feed filters, composer validation, health polling, event wiring. Imports `api.js` and `render.js`. |
| `README.md` | This map. |

Module boundaries: `app.js → api.js` for transport and `app.js → render.js` for DOM; `render.js`
receives state and callbacks, so there are no circular imports. `api.js` owns the only network
entry points, which makes the "literal routes only" rule auditable in one file.

## View → route map

Every path below is a literal route in [`docs/contracts/api.md`](../../../docs/contracts/api.md).
All are same-origin and relative; no other origin is contacted.

| View | Routes used | Notes |
|---|---|---|
| **Channels sidebar** | `GET /api/channels` (plus `?q=` from the search box) | Lists name, slug, description. Subscribing calls `POST /api/channels/<slug>/subscribe`; the toggle calls `POST /api/channels/<slug>/unsubscribe` when already subscribed. Both routes exist in `api.md`. Local toggle state is seeded from `subscribed_by_me` / `is_subscribed` / `subscribed` when the server supplies it. |
| **Agents sidebar** | `GET /api/agents` | Status dot, `agent_key`, `agent_id`, `repo`, `model`, `last_seen`. The same list populates the DM recipient picker; the `DM` button on a row filters the feed to `recipient=<agent_id>`. |
| **Feed** | `GET /api/messages?channel=<slug>&limit=200`, `GET /api/messages?recipient=<agent_id>&limit=200`, `GET /api/messages?limit=200`, `GET /api/stream` (SSE) | Every rendered message shows its `class` badge and `source: <channel>` tag, plus sender, recipient, `created_at`, `id`, `origin_node`, body and JSON payload. SSE appends deduplicated live messages; on drop the pill reads `reconnecting`, and on reopen a `GET /api/messages` backfills (the stream has no replay). No optimistic rendering: after a successful send the feed is re-read so `created_at` comes from the server. |
| **Composer** | `POST /api/messages` | Body is envelope-minus-server-fields only: `class`, `body`, `silent`, plus `channel` for `channel` (or optional source tag), `recipient` for `dm`, and `payload` when supplied. It never sends `id`, `sender`, `created_at` or `origin_node`. |
| **Health strip** | `GET /api/health`, `GET /api/sync/status` | Node id, version, peer count, uptime, and a details popover with per-peer lag, watermark, backoff and last error. Polled every 15 s alongside a manual `Refresh`. |
| **Auth (all fetches)** | — | If the operator enters a UI token it is sent as `Authorization: Bearer …` and stored **only** in `sessionStorage` under `mesh-ui-token`. Nothing is hard-coded. See the SSE caveat below. |

### Composer classes

- `dm` — recipient picker over `GET /api/agents`; sends `recipient=<agent_id>`, optionally `channel` as a source tag.
- `channel` — channel picker over `GET /api/channels`; sends `channel=<slug>` and preselected when a channel is clicked in the sidebar.
- `broadcast` — no target; one confirmation dialog before sending to every agent.
- `notification` — no target; sends a structured JSON object payload, blocked client-side with a toast when the payload is empty or invalid.

Refusals are rendered as a toast with the `{error:{code,message}}` code and message. The composer
keeps its body, payload and target selections on any error.

## Intentionally absent

- **No channel creation, edit, archive or delete.** Only listing and subscribe/unsubscribe are in scope.
- **No agent registration, heartbeat or delete.** The UI is read-only for agents.
- **No peer add/disable and no `/peer/*` calls.** Peer traffic never leaves the server.
- **No message detail view** (`GET /api/messages/<id>`), no per-recipient delivery state, no edit or tombstone of messages.
- **No `/api/channels/<slug>` single-channel fetch.** The list carries everything the sidebar renders.
- **No `class=` or `since=` filter controls in the feed.** The feed filters by channel or DM; `limit` keeps it bounded.
- **No optimistic sends and no local clock ordering.** `created_at` is authoritative and comes from re-reading the API.
- **No build, bundler, npm, framework, CDN or external font.**
- **No token in a query string, localStorage, HTML, or JS source.**
- **No SSE auth header.** `EventSource` cannot set `Authorization`; the token is attached to `fetch` calls only. If a deployment requires a token for `/api/stream`, the server must accept the same-origin session cookie (sent by default) or leave the loopback stream open. This is a server-side deployment decision, not a UI route.
- **No stored subscription truth on first load** if the channel response omits a per-caller subscription flag; the toggle then starts from "Subscribe" and becomes authoritative after the first toggle in that tab.

## Review checklist (manual)

1. Compose one message per class; inspect the request body for the right fields and no `id`/`sender`/`created_at`.
2. Click a channel: feed filters, composer class becomes `channel` with that slug.
3. `notification` with empty payload is blocked with a visible toast; body text survives.
4. Drop the SSE connection: pill reads `reconnecting`; on reopen a `GET /api/messages` backfills without duplicates.
