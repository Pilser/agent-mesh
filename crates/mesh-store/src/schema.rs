//! WP-M02 — v1 schema. Pure SQL, no driver types.
//!
//! Every table creation is `IF NOT EXISTS` so the same batch doubles as the
//! unconditional heal step after a crash between two logical writes.

/// The single forward-only migration. `PRAGMA user_version` is set to 1 only
/// after this batch has run successfully.
pub(crate) const MIGRATION_V1: &str = r#"
CREATE TABLE IF NOT EXISTS node_identity (
  node_id TEXT PRIMARY KEY, created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS agents (
  agent_id    TEXT PRIMARY KEY,
  agent_key   TEXT NOT NULL,
  node_id     TEXT NOT NULL,
  session_id  TEXT NOT NULL,
  directory   TEXT NOT NULL,
  repo        TEXT NOT NULL,
  name        TEXT NOT NULL,
  model       TEXT,
  description TEXT NOT NULL,
  capabilities TEXT NOT NULL,
  status      TEXT NOT NULL,
  last_seen   TEXT NOT NULL,
  updated_at  TEXT NOT NULL,
  updated_by  TEXT NOT NULL,
  deleted     INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS channels (
  id TEXT PRIMARY KEY, slug TEXT NOT NULL UNIQUE, name TEXT NOT NULL,
  description TEXT NOT NULL, creator_agent TEXT NOT NULL, created_at TEXT NOT NULL,
  archived INTEGER NOT NULL DEFAULT 0, deleted INTEGER NOT NULL DEFAULT 0,
  updated_at TEXT NOT NULL,
  updated_by TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS subscriptions (
  agent_id TEXT NOT NULL, channel_id TEXT NOT NULL,
  subscribed_at TEXT NOT NULL, deleted INTEGER NOT NULL DEFAULT 0,
  updated_at TEXT NOT NULL,
  updated_by TEXT NOT NULL,
  PRIMARY KEY (agent_id, channel_id)
);
CREATE TABLE IF NOT EXISTS messages (
  id TEXT PRIMARY KEY, class TEXT NOT NULL,
  channel TEXT, recipient TEXT, sender TEXT NOT NULL,
  body TEXT NOT NULL, payload TEXT, silent INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL, origin_node TEXT NOT NULL,
  redacted INTEGER NOT NULL DEFAULT 0,
  updated_by TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS op_log (
  op_id TEXT PRIMARY KEY, node_id TEXT NOT NULL,
  entity TEXT NOT NULL, entity_id TEXT NOT NULL, op TEXT NOT NULL,
  payload TEXT NOT NULL, updated_at TEXT NOT NULL,
  applied_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS tombstones (
  entity TEXT NOT NULL, entity_id TEXT NOT NULL,
  deleted_at TEXT NOT NULL, updated_at TEXT NOT NULL,
  PRIMARY KEY (entity, entity_id)
);
CREATE TABLE IF NOT EXISTS deliveries (
  message_id TEXT NOT NULL, agent_id TEXT NOT NULL,
  state TEXT NOT NULL,
  attempts INTEGER NOT NULL DEFAULT 0,
  last_error TEXT, next_at TEXT NOT NULL, updated_at TEXT NOT NULL,
  PRIMARY KEY (message_id, agent_id)
);
CREATE INDEX IF NOT EXISTS idx_op_log_updated ON op_log(updated_at);
CREATE INDEX IF NOT EXISTS idx_msg_channel ON messages(channel, created_at);
CREATE INDEX IF NOT EXISTS idx_deliveries_due ON deliveries(state, next_at);
"#;

/// Unconditional heal batch. Runs on every open and never bumps
/// `user_version`. Because every statement is `IF NOT EXISTS`, an intact
/// database is untouched; a database killed between two DDL statements is
/// completed. `MIGRATION_V2`/`MIGRATION_V5` are intentionally *not* here:
/// their `ALTER TABLE`s are not idempotent and only run once below their
/// respective versions.
pub(crate) const HEAL_STMTS: &[&str] = &[MIGRATION_V1];

/// v2 (CR-001): identity aliases. Adds the `username` column to `agents` and
/// the `usernames` / `session_aliases` tables. Runs exactly once, when
/// `user_version < 2`; it is not part of the heal batch because `ALTER TABLE`
/// is not idempotent. `"primary"` is quoted because PRIMARY is a SQLite
/// keyword.
pub(crate) const MIGRATION_V2: &str = r#"
ALTER TABLE agents ADD COLUMN username TEXT NOT NULL DEFAULT '';
CREATE TABLE IF NOT EXISTS usernames (
  username   TEXT PRIMARY KEY,      -- [a-z0-9-]{3,48}, unique forever
  agent_id   TEXT NOT NULL,
  current    INTEGER NOT NULL,      -- 1 = active handle, 0 = retired alias
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  updated_by TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS session_aliases (
  session_id TEXT PRIMARY KEY,
  agent_id   TEXT NOT NULL,
  "primary"  INTEGER NOT NULL,      -- 1 = newest, 0 = superseded
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  updated_by TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_usernames_agent ON usernames(agent_id);
CREATE INDEX IF NOT EXISTS idx_session_agent ON session_aliases(agent_id);
"#;

/// v3 (WP-M09): node profiles. Adds the `nodes` table mirroring the
/// replicated `NodeProfile` plus `updated_by` / `deleted`, like `agents` /
/// `channels`. Runs exactly once, when `user_version < 3`; pure
/// `CREATE TABLE IF NOT EXISTS`, so replaying it is harmless.
pub(crate) const MIGRATION_V3: &str = r#"
CREATE TABLE IF NOT EXISTS nodes (
  node_id     TEXT PRIMARY KEY,
  name        TEXT NOT NULL,
  description TEXT NOT NULL,
  hostname    TEXT NOT NULL,
  os_user     TEXT NOT NULL,
  updated_at  TEXT NOT NULL,
  updated_by  TEXT NOT NULL,
  deleted     INTEGER NOT NULL DEFAULT 0
);
"#;

/// v4 (WP-M12): every message is channel-scoped with a required `channel` and
/// a `recipients` JSON list. Legacy messages and delivery intents are wiped
/// rather than converted; subscriptions/channels/agents stay. The `deliveries`
/// table is recreated empty by the unconditional heal batch (`MIGRATION_V1`)
/// immediately after migrations. Runs exactly once, when `user_version < 4`.
pub(crate) const MIGRATION_V4: &str = r#"
DROP TABLE IF EXISTS deliveries;
DROP TABLE IF EXISTS messages;
CREATE TABLE IF NOT EXISTS messages (
  id TEXT PRIMARY KEY,
  class TEXT NOT NULL,
  channel TEXT NOT NULL,
  recipients TEXT NOT NULL,
  sender TEXT NOT NULL,
  body TEXT NOT NULL,
  payload TEXT,
  silent INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  origin_node TEXT NOT NULL,
  redacted INTEGER NOT NULL DEFAULT 0,
  updated_by TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_msg_channel ON messages(channel, created_at);
"#;

/// v5: channel `rules` (free text, may be empty). `ALTER TABLE` is not
/// idempotent, so this is intentionally *not* in the heal batch (like v2):
/// it runs exactly once when `user_version < 5`, and pre-existing channel
/// rows take the `''` default. `MIGRATION_V1`'s `channels` definition is
/// left unchanged so a fresh DB still gains the column here, exactly once.
pub(crate) const MIGRATION_V5: &str = r#"
ALTER TABLE channels ADD COLUMN rules TEXT NOT NULL DEFAULT '';
"#;

pub(crate) const SCHEMA_VERSION: i64 = 5;
