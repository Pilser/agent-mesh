//! WP-M02 — forward-only migrations and pragma draining.
//!
//! Pragmas are drained with `query` (never `execute`): turso returns a row for
//! `journal_mode`, `page_size`, and `user_version`, and an undrained statement
//! leaves the connection in a bad state.

use turso::Connection;

use crate::{convert, schema, StoreError};

/// Run a SQL statement that may return rows, draining them all.
pub(crate) async fn drain_query(conn: &Connection, sql: &str) -> Result<(), StoreError> {
    let mut rows = conn.query(sql, ()).await.map_err(StoreError::db)?;
    while rows.next().await.map_err(StoreError::db)?.is_some() {}
    Ok(())
}

async fn user_version(conn: &Connection) -> Result<i64, StoreError> {
    let mut rows = conn.query("PRAGMA user_version", ()).await.map_err(StoreError::db)?;
    let mut version = 0;
    while let Some(row) = rows.next().await.map_err(StoreError::db)? {
        version = convert::i64_value(&row.get_value(0).map_err(StoreError::db)?)?;
    }
    Ok(version)
}

/// Open-time migration. Forward-only:
///
/// - `version < 1` runs v1 (everything `CREATE TABLE IF NOT EXISTS`), then
///   falls through to v2 without prematurely bumping `user_version`.
/// - `version < 2` runs v2 (the `ALTER TABLE` + alias tables).
/// - `version < 3` runs v3 (the `nodes` table).
/// - `version < 4` runs v4 (wipe legacy messages/deliveries and recreate
///   `messages` with required `channel` + `recipients`).
/// - `version < 5` runs v5 (`ALTER TABLE channels ADD COLUMN rules ...`),
///   then sets `user_version = 5`.
///
/// After the versioned steps, the unconditional heal batch is replayed without
/// bumping `user_version`.
pub(crate) async fn migrate(conn: &Connection) -> Result<(), StoreError> {
    let version = user_version(conn).await?;
    if version < 1 {
        conn.execute_batch(schema::MIGRATION_V1)
            .await
            .map_err(StoreError::db)?;
    }
    if version < 2 {
        conn.execute_batch(schema::MIGRATION_V2)
            .await
            .map_err(StoreError::db)?;
    }
    if version < 3 {
        conn.execute_batch(schema::MIGRATION_V3)
            .await
            .map_err(StoreError::db)?;
    }
    if version < 4 {
        conn.execute_batch(schema::MIGRATION_V4)
            .await
            .map_err(StoreError::db)?;
    }
    if version < 5 {
        conn.execute_batch(schema::MIGRATION_V5)
            .await
            .map_err(StoreError::db)?;
        let sql = format!("PRAGMA user_version = {}", schema::SCHEMA_VERSION);
        drain_query(conn, &sql).await?;
    }
    for stmt in schema::HEAL_STMTS {
        conn.execute_batch(stmt).await.map_err(StoreError::db)?;
    }
    Ok(())
}

#[allow(dead_code)]
pub(crate) async fn current_version(conn: &Connection) -> Result<i64, StoreError> {
    user_version(conn).await
}
