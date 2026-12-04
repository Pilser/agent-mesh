# WP-M01 — Domain: ids, envelope, classes, channels

**Wave:** 1 · **Owns:** `crates/mesh-domain/**` · **Depends on:** nothing

**Produces:** every public type, the envelope, the class enum, channel/subscription types, id
validation and minting, rendering-independent validation

---

## Mission

The domain crate is the contract in Rust. It holds **no I/O, no SQL, no HTTP**. Every other crate
depends on it; it depends on nobody. If a type is stored, sent, synced, or delivered, it is
declared here.

Read [`../contracts/protocol.md`](../contracts/protocol.md) before writing a line. This WP
implements it and adds nothing.

## Non-negotiables

1. **No `turso::`, `hyper::`, or `reqwest::` type may appear.** Domain is pure.
2. **Validation lives here**, once: `validate_slug`, `validate_body_size`, `validate_class_target`.
   Other crates call these; none re-implement them.
3. **Ids are opaque newtypes**, not bare `String` in signatures: `NodeId`, `AgentId`, `MsgId`,
   `OpId`, `ChannelId`.
4. **Serde shape matches the contract exactly.** Field names, nullability, and the class enum's
   wire words are frozen.

## Dependencies

`serde`, `serde_json`, `thiserror`, `chrono`, `uuid` (v4). A ULID impl: use `ulid = "1"` (or a
local Crockford-base32 encoder; a CR if you prefer to avoid it).

## ADD — ids

```rust
pub struct NodeId(String);   // uuid v4
pub struct AgentId(String);  // uuid v4, minted at registration
pub struct MsgId(String);    // "msg_" + ULID
pub struct OpId(String);     // "op_"  + ULID
pub struct ChannelId(String);// "chan_" + ULID

impl MsgId { pub fn mint() -> Self; }   // time-sortable
impl OpId  { pub fn mint() -> Self; }
impl ChannelId { pub fn mint() -> Self; }
```

`agent_key`: `pub fn agent_key(name: &str, repo: &str) -> String` — `slug(name)@slug(repo)`, both
lowercased; the **single** derivation function (no second `format!` anywhere).

## ADD — classes and envelope

```rust
pub enum MessageClass { Dm, Channel, Broadcast, Notification }  // serde: "dm","channel",...

pub struct Sender { pub agent_id: AgentId, pub agent_key: String, pub node_id: NodeId }

pub struct Envelope {
    pub id: MsgId,
    pub class: MessageClass,
    pub channel: Option<String>,       // slug
    pub recipient: Option<AgentId>,
    pub sender: Sender,
    pub body: String,
    pub payload: Option<serde_json::Value>,
    pub silent: bool,
    pub created_at: DateTime<Utc>,
    pub origin_node: NodeId,
}
```

`Envelope::validate(&self) -> Result<(), DomainError>` enforces:

- `class == Dm` → `recipient.is_some()` and `channel.is_none()`? — **no**: a DM may carry a source
  channel tag; enforce only `recipient.is_some()`.
- `class == Channel` → `channel.is_some()` and `recipient.is_none()`.
- `class == Notification` → `payload.is_some()`.
- body bytes ≤ 262144; payload bytes ≤ 65536.

## ADD — channels and agents

```rust
pub struct Channel {
    pub id: ChannelId, pub slug: String, pub name: String, pub description: String,
    pub creator_agent: AgentId, pub created_at: DateTime<Utc>,
    pub archived: bool, pub deleted: bool, pub updated_at: DateTime<Utc>,
}

pub struct AgentProfile {
    pub agent_id: AgentId, pub agent_key: String, pub node_id: NodeId,
    pub session_id: String, pub directory: String, pub repo: String,
    pub name: String, pub model: Option<String>, pub description: String,
    pub capabilities: Vec<String>, pub status: AgentStatus,
    pub last_seen: DateTime<Utc>, pub updated_at: DateTime<Utc>,
}

pub enum AgentStatus { Active, Idle, Busy, Offline }
```

## ADD — validation

```rust
pub fn validate_slug(slug: &str) -> Result<(), DomainError>;      // [a-z0-9-]{1,48}
pub fn validate_body_size(body: &str) -> Result<(), DomainError>; // UTF-8 bytes <= 262144
pub fn validate_payload_size(v: &serde_json::Value) -> Result<(), DomainError>;
pub fn validate_class_target(c: MessageClass, ch: Option<&str>, r: Option<&AgentId>, p: Option<&Value>) -> Result<(), DomainError>;
```

## DO NOT

- Do not add `async`. Nothing here awaits.
- Do not read env vars, files, or clocks except `Utc::now()` inside the two mint functions.
- Do not put rendering (the delivery prefix) here. That is `WP-M03`.
- Do not let a second module format an `agent_key` or a `msg_` id.

## Tests

1. `// invariant: P-1` a slug with `_`, uppercase, or 49 chars is `Err`; a valid one is `Ok`; the
   input is never normalized.
2. `// invariant: P-2` each class with a missing/extra target per the table is `Err`; the legal
   shapes are `Ok`.
3. `msg_`/`op_` ids sort lexicographically in mint order within one millisecond.
4. `agent_key("Planner Bot","Agent-Mesh")` is `planner-bot@agent-mesh` and is the only path.
5. serde round-trip of a full `Envelope` is byte-identical, including `null` vs absent rules.

## Acceptance

- [ ] no I/O dependency in `Cargo.toml`
- [ ] one validation function per rule, no duplicates
- [ ] envelope serde matches `protocol.md` §3 exactly
- [ ] `cargo check -p mesh-domain` green (main runs it)

## Handoff note

_Appended by the implementing agent; the plan above is not rewritten._
