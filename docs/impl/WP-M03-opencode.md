# WP-M03 — OpenCode V2 delivery client

**Wave:** 2 · **Owns:** `crates/mesh-opencode/**` · **Depends on:** WP-M01

**Produces:** a `DeliveryClient` that renders an envelope and POSTs it to one local OpenCode V2
session; a typed outcome per attempt

---

## Mission

The only crate that speaks OpenCode. It takes an `Envelope` + a target agent's session/port/auth,
renders the delivery text per [`../contracts/delivery.md`](../contracts/delivery.md) §3, and POSTs
to loopback. It returns an outcome the store's delivery worker records. It never touches Turso,
never syncs, never mutates an envelope.

This crate can be built and tested against a fake HTTP server with no real OpenCode.

## Non-negotiables

1. **Loopback only.** Refuse any host that is not `127.0.0.1`/`localhost` before dialing (D-1
   shrinks to the client).
2. **`silent → delivery:"queue"`, otherwise `"wake"`.** No other mapping (`D-4`).
3. **Any 2xx = `Admitted`.** The response body is never parsed.
4. **No auth header when `OPENCODE_SERVER_PASSWORD` is unset** (`C-4`).
5. **The stored body is never modified.** Rendering is local and discarded.

## Dependencies

`mesh-domain`, `reqwest` (rustls-tls, json, no default features), `tokio`, `thiserror`, `chrono`.

## ADD

```rust
pub struct DeliveryTarget {
    pub session_id: String,
    pub port: u16,                 // default 4096
    pub username: String,          // default "opencode"
    pub password: Option<String>,  // None = no header
    pub directory: String,
}

pub enum Outcome {
    Admitted { status: u16 },
    Failed   { status: Option<u16>, error: String }, // retryable vs terminal judged by caller? No:
}

pub struct DeliveryClient { http: reqwest::Client }

impl DeliveryClient {
    pub fn new() -> Self;
    /// Render per delivery.md §3 and POST. Never panics; every failure is Outcome::Failed.
    pub async fn deliver(&self, env: &Envelope, t: &DeliveryTarget) -> Outcome;
    /// The exact text that will be sent — pure, unit-testable.
    pub fn render(env: &Envelope) -> String;
}
```

`Outcome::Failed` carries the HTTP status when there was one, so the worker can decide
`dead-letter` on `4xx` after attempts and `retry` on `5xx`/transport. Put that policy in a helper:

```rust
pub fn is_terminal(status: Option<u16>) -> bool; // 400..=499 except 408/429
```

## Render spec (must match delivery.md §3)

```
[mesh:<class> channel=<slug|-> from=<agent_key> msg=<msg_id>]
<body>
```

- `channel=<->` when the message has no channel tag.
- `notification` appends `\n\n--- payload ---\n<payload json>`.
- No trailing newline added to a body that has none; preserve the body byte-for-byte after the
  prefix line.

## DO NOT

- Do not write to the DB or call sync.
- Do not retry inside `deliver`. One attempt per call; the worker owns backoff.
- Do not send auth when the password is `None` or empty-after-trim.
- Do not add a V1 adapter here; that is a later WP with its own crate.
- Do not synthesize `sender`, `id`, or `created_at`.

## Tests

1. `// invariant: D-4` a `silent:true` notification yields a request with `delivery:"queue"`; a
   normal one yields `"wake"`.
2. `// invariant: C-4` with `password:None`, the recorded request has no `Authorization`; with a
   password it has `Basic` and the right base64.
3. `render` for each class produces the exact prefix; a `dm` with a channel tag renders the tag.
4. A fake server answering `200` → `Admitted{200}`; `429`/`503` → `Failed` non-terminal; `404` →
   `Failed` terminal by `is_terminal`.
5. `deliver` rejects a non-loopback target without making a request.

## Acceptance

- [ ] one POST per `deliver` call, verified against a fake server
- [ ] no auth header when password is unset
- [ ] `render` is pure and byte-checked
- [ ] non-loopback target refused before dialing

## Handoff note

_Appended by the implementing agent; the plan above is not rewritten._
